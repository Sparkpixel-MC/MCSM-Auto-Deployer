//! GitHub Releases client with conditional requests (ETag) and asset selection.
//! Streaming downloads live in crate::sources so every provider shares them.

use crate::config::GithubConfig;
use crate::i18n::{LocalizeErr, Text};
use crate::logs::LogBus;
use anyhow::{anyhow, bail, Context, Result};
use parking_lot::Mutex;
use regex::Regex;
use reqwest::{header, Client, Response, StatusCode, Url};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitHubAsset {
    #[serde(default)]
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub content_type: String,
    #[serde(default)]
    pub browser_download_url: String,
    #[serde(default)]
    pub url: String,
    /// GitHub may expose a digest such as "sha256:...". We still compute our
    /// own digest and cross-check when this field is present.
    #[serde(default)]
    pub digest: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitHubRelease {
    #[serde(default)]
    pub id: u64,
    pub tag_name: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub assets: Vec<GitHubAsset>,
}

#[derive(Debug, Clone)]
struct CacheEntry {
    etag: Option<String>,
    releases: Vec<GitHubRelease>,
}

#[derive(Debug, Clone)]
pub struct PollResult {
    pub releases: Vec<GitHubRelease>,
    pub from_cache: bool,
    pub rate_limit_remaining: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct SelectedRelease<'a> {
    pub release: &'a GitHubRelease,
    pub asset: &'a GitHubAsset,
}

pub struct GithubClient {
    api: Client,
    cache: Mutex<HashMap<String, CacheEntry>>,
    logs: Option<Arc<LogBus>>,
}

/// Releases requested per page; a full page may be followed by the next one.
pub const PAGE_SIZE: usize = 30;
/// Upper bound of pages fetched for one poll.
pub const MAX_PAGES: u32 = 3;
/// Upper bound for error bodies kept in memory.
const MAX_ERROR_BODY_BYTES: usize = 8 * 1024;

impl GithubClient {
    pub fn new() -> Result<Self> {
        let api = Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(60))
            // The bearer token must never follow a redirect off the API
            // origin (reqwest already drops `Authorization` cross-origin;
            // this keeps same-host port/scheme changes out as well).
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                let same_origin = attempt
                    .previous()
                    .last()
                    .zip(Some(attempt.url()))
                    .is_some_and(|(from, to)| {
                        from.scheme() == to.scheme()
                            && from.host_str() == to.host_str()
                            && from.port_or_known_default() == to.port_or_known_default()
                    });
                if same_origin && attempt.previous().len() <= 3 {
                    attempt.follow()
                } else {
                    attempt.error(std::io::Error::new(
                        std::io::ErrorKind::Other,
                        "cross-origin GitHub redirect refused",
                    ))
                }
            }))
            .build()
            .context("构建 GitHub API HTTP 客户端失败")?;
        Ok(Self {
            api,
            cache: Mutex::new(HashMap::new()),
            logs: None,
        })
    }

    /// Attaches the dashboard log stream.
    pub fn with_logs(mut self, logs: Arc<LogBus>) -> Self {
        self.logs = Some(logs);
        self
    }

    fn log(&self, text: Text) {
        if let Some(logs) = &self.logs {
            logs.emit(tracing::Level::DEBUG, module_path!(), None, text);
        }
    }

    /// Poll one page of releases with If-None-Match when an ETag is cached. A
    /// 304 response reuses the previous body and does not consume additional
    /// API payload. The list is in the API's order (creation date); version
    /// ordering is applied by `select_asset`.
    pub async fn fetch_releases(
        &self,
        repo: &str,
        config: &GithubConfig,
        page: u32,
    ) -> Result<PollResult> {
        let cache_key = format!("{}|{repo}|{page}", config.api_base);
        let cached = self.cache.lock().get(&cache_key).cloned();
        let base = config.api_base.trim_end_matches('/');
        let mut url = Url::parse(&format!("{base}/repos/{repo}/releases")).map_err(|error| {
            anyhow!(Text::new(
                "err.source.github_base_invalid",
                &[
                    ("base", base.to_string().into()),
                    ("error", error.to_string().into()),
                ],
            ))
        })?;
        url.query_pairs_mut()
            .append_pair("per_page", &PAGE_SIZE.to_string())
            .append_pair("page", &page.to_string());

        let mut request = self
            .api
            .get(url)
            .header(header::ACCEPT, "application/vnd.github+json")
            .header(header::USER_AGENT, &config.user_agent)
            .header("X-GitHub-Api-Version", "2022-11-28");
        if !config.token.trim().is_empty() {
            request = request.bearer_auth(config.token.trim());
        }
        if let Some(entry) = &cached {
            if let Some(etag) = &entry.etag {
                request = request.header(header::IF_NONE_MATCH, etag);
            }
        }

        let response = request.send().await.map_err(|error| {
            anyhow!(Text::new(
                "err.source.github_request_failed",
                &[("error", error.without_url().to_string().into())],
            ))
        })?;
        let status = response.status();
        let remaining = header_u64(&response, "x-ratelimit-remaining");

        if status == StatusCode::NOT_MODIFIED {
            if let Some(entry) = cached {
                self.log(Text::new(
                    "log.github.cache_hit",
                    &[
                        ("repo", repo.to_string().into()),
                        ("page", page.to_string().into()),
                    ],
                ));
                return Ok(PollResult {
                    releases: entry.releases,
                    from_cache: true,
                    rate_limit_remaining: remaining,
                });
            }
            bail!(Text::new("err.source.github_304_without_cache", &[]));
        }

        if status == StatusCode::FORBIDDEN || status == StatusCode::TOO_MANY_REQUESTS {
            let reset = header_u64(&response, "x-ratelimit-reset");
            let retry_after = response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string);
            // Only a spent quota (or a Retry-After from a secondary limit) is
            // rate limiting; a fine-grained token without the needed
            // permission or an SSO-only organisation also answers 403.
            let rate_limited = remaining == Some(0) || retry_after.is_some();
            let detail = read_error_body(response).await;
            if rate_limited {
                let hint = if config.token.trim().is_empty() {
                    Text::new("err.source.github_rate_limit_hint_token", &[])
                } else {
                    Text::new("err.source.github_rate_limit_hint_exhausted", &[])
                };
                bail!(Text::new(
                    "err.source.github_rate_limited",
                    &[
                        ("status", status.to_string().into()),
                        ("remaining", missing_as_dash(remaining).into()),
                        ("reset", missing_as_dash(reset).into()),
                        ("hint", hint.into()),
                        ("detail", detail.into()),
                    ],
                ));
            }
            bail!(Text::new(
                "err.source.github_forbidden",
                &[
                    ("status", status.to_string().into()),
                    ("detail", detail.into()),
                ],
            ));
        }

        if !status.is_success() {
            let hint = match status {
                StatusCode::NOT_FOUND => Text::new("err.source.github_hint_not_found", &[]),
                StatusCode::UNAUTHORIZED => Text::new("err.source.github_hint_unauthorized", &[]),
                _ => Text::new("err.source.github_hint_generic", &[]),
            };
            let detail = read_error_body(response).await;
            bail!(Text::new(
                "err.source.github_http_error",
                &[
                    ("status", status.to_string().into()),
                    ("hint", hint.into()),
                    ("detail", detail.into()),
                ],
            ));
        }

        let etag = response
            .headers()
            .get(header::ETAG)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let body = response
            .text()
            .await
            .context_text("err.source.github_read_body", &[])?;
        let releases: Vec<GitHubRelease> =
            serde_json::from_str(&body).context_text("err.source.github_parse_json", &[])?;
        self.cache.lock().insert(
            cache_key,
            CacheEntry {
                etag,
                releases: releases.clone(),
            },
        );
        self.log(Text::new(
            "log.github.releases_refreshed",
            &[
                ("repo", repo.to_string().into()),
                ("page", page.to_string().into()),
                ("count", releases.len().to_string().into()),
                ("remaining", missing_as_dash(remaining).into()),
            ],
        ));
        Ok(PollResult {
            releases,
            from_cache: false,
            rate_limit_remaining: remaining,
        })
    }
}

/// The API's `message` field from an error body, bounded in size. The raw
/// body is not echoed because GitHub includes the caller's public IP in its
/// anonymous rate-limit message, which every dashboard viewer would see.
async fn read_error_body(response: Response) -> String {
    let Ok(body) = response.text().await else {
        return String::new();
    };
    let message = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|value| {
            value
                .get("message")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| truncate(&body, MAX_ERROR_BODY_BYTES));
    truncate(&message, 240)
}

/// Numeric components of a tag such as `v1.2.3`, `5.13.2` or `2026.1.2`;
/// `None` when the tag carries no version information.
fn version_numbers(tag: &str) -> Option<Vec<u64>> {
    let mut numbers = Vec::new();
    for part in tag.split(|character: char| !character.is_ascii_digit()) {
        if part.is_empty() {
            continue;
        }
        numbers.push(part.parse::<u64>().ok()?);
        if numbers.len() == 5 {
            break;
        }
    }
    (!numbers.is_empty()).then_some(numbers)
}

/// Orders two releases newest first: by the numbers in the tag, then by
/// publication time. The API returns releases by creation date instead, so
/// a hotfix backport created later would otherwise be taken as the latest
/// version and a deployment would downgrade the server.
fn newest_first(left: &GitHubRelease, right: &GitHubRelease) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (
        version_numbers(&left.tag_name),
        version_numbers(&right.tag_name),
    ) {
        (Some(left_numbers), Some(right_numbers)) => {
            let width = left_numbers.len().max(right_numbers.len());
            for index in 0..width {
                let a = left_numbers.get(index).copied().unwrap_or(0);
                let b = right_numbers.get(index).copied().unwrap_or(0);
                match b.cmp(&a) {
                    Ordering::Equal => continue,
                    other => return other,
                }
            }
        }
        (None, Some(_)) => return Ordering::Greater,
        (Some(_), None) => return Ordering::Less,
        (None, None) => {}
    }
    right
        .published_at
        .cmp(&left.published_at)
        .then_with(|| right.id.cmp(&left.id))
}

pub fn select_asset<'a>(
    releases: &'a [GitHubRelease],
    pattern: &Regex,
    include_prerelease: bool,
) -> Result<SelectedRelease<'a>> {
    let mut ordered: Vec<&GitHubRelease> = releases
        .iter()
        .filter(|release| !release.draft && (include_prerelease || !release.prerelease))
        .collect();
    let prereleases_skipped = releases
        .iter()
        .filter(|release| release.prerelease && !include_prerelease && !release.draft)
        .count();
    ordered.sort_by(|left, right| newest_first(left, right));
    let inspected = ordered.len();
    for release in ordered {
        for asset in &release.assets {
            if pattern.is_match(&asset.name) {
                return Ok(SelectedRelease { release, asset });
            }
        }
    }
    if inspected == 0 && prereleases_skipped > 0 {
        bail!(Text::new(
            "err.source.github_only_prerelease",
            &[("skipped", prereleases_skipped.to_string().into())],
        ));
    }
    bail!(Text::new(
        "err.source.no_matching_github_asset",
        &[
            ("count", inspected.to_string().into()),
            ("pattern", pattern.as_str().into()),
        ],
    ))
}

fn missing_as_dash<T: std::fmt::Display>(value: Option<T>) -> String {
    value
        .map(|value| value.to_string())
        .unwrap_or_else(|| "—".to_string())
}

fn header_u64(response: &Response, name: &str) -> Option<u64> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let shortened: String = text.chars().take(max).collect();
    format!("{shortened}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, prerelease: bool, assets: &[&str]) -> GitHubRelease {
        GitHubRelease {
            id: 1,
            tag_name: tag.to_string(),
            name: Some(tag.to_string()),
            body: None,
            draft: false,
            prerelease,
            html_url: format!("https://github.com/example/repo/releases/tag/{tag}"),
            published_at: None,
            assets: assets
                .iter()
                .map(|name| GitHubAsset {
                    id: 1,
                    name: (*name).to_string(),
                    size: 10,
                    content_type: "application/java-archive".to_string(),
                    browser_download_url: "https://example.com/file.jar".to_string(),
                    url: String::new(),
                    digest: None,
                })
                .collect(),
        }
    }

    #[test]
    fn selects_newest_matching_asset() {
        let releases = vec![
            release("v2", false, &["readme.md", "server-v2.jar"]),
            release("v1", false, &["server-v1.jar"]),
        ];
        let Ok(regex) = Regex::new(r"^server-.*\.jar$") else {
            assert!(false, "test regex failed to compile");
            return;
        };
        match select_asset(&releases, &regex, false) {
            Ok(selected) => {
                assert_eq!(selected.release.tag_name, "v2");
                assert_eq!(selected.asset.name, "server-v2.jar");
            }
            Err(error) => assert!(false, "selection failed: {error}"),
        }
    }

    #[test]
    fn skips_prerelease_by_default() {
        let releases = vec![
            release("v3-beta", true, &["server-v3.jar"]),
            release("v2", false, &["server-v2.jar"]),
        ];
        let Ok(regex) = Regex::new(r"^server-.*\.jar$") else {
            assert!(false, "test regex failed to compile");
            return;
        };
        match select_asset(&releases, &regex, false) {
            Ok(selected) => assert_eq!(selected.release.tag_name, "v2"),
            Err(error) => assert!(false, "selection failed: {error}"),
        }
    }

    #[test]
    fn a_later_backport_does_not_outrank_the_newer_version() {
        // API order (newest created first): the 4.x hotfix was created last.
        let mut backport = release("v4.5.1", false, &["server.jar"]);
        backport.published_at = Some("2026-12-20T10:00:00Z".to_string());
        backport.id = 30;
        let mut newest = release("v5.13.2", false, &["server.jar"]);
        newest.published_at = Some("2026-12-16T10:00:00Z".to_string());
        newest.id = 20;
        let Ok(regex) = Regex::new(r"^server\.jar$") else {
            assert!(false, "test regex failed to compile");
            return;
        };
        let releases = [backport, newest];
        let selected = select_asset(&releases, &regex, false).expect("selection");
        assert_eq!(selected.release.tag_name, "v5.13.2");
    }

    #[test]
    fn version_order_uses_tag_numbers_then_publication_time() {
        assert_eq!(version_numbers("v1.2.3"), Some(vec![1, 2, 3]));
        assert_eq!(version_numbers("5.13.2"), Some(vec![5, 13, 2]));
        assert_eq!(version_numbers("stable"), None);
        let mut older = release("stable", false, &["a.jar"]);
        older.published_at = Some("2026-01-01T00:00:00Z".to_string());
        let mut newer = release("beta", false, &["a.jar"]);
        newer.published_at = Some("2026-02-01T00:00:00Z".to_string());
        assert_eq!(newest_first(&newer, &older), std::cmp::Ordering::Less);
        assert_eq!(newest_first(&older, &newer), std::cmp::Ordering::Greater);
        // 1.10 is newer than 1.9.
        let one_nine = release("1.9", false, &["a.jar"]);
        let one_ten = release("1.10", false, &["a.jar"]);
        assert_eq!(newest_first(&one_ten, &one_nine), std::cmp::Ordering::Less);
    }
}
