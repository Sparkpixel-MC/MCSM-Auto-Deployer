//! Artifact provider abstraction.
//!
//! GitHub, Modrinth, CurseForge and Spigot return different JSON shapes but
//! all ultimately resolve to one downloadable file. The deployment engine only
//! deals with ResolvedArtifact, so adding a provider does not change the
//! upload/cleanup/restart pipeline.

pub mod curseforge;
pub mod modrinth;
pub mod spigot;

use crate::config::{Config, SourceType, TaskConfig};
use crate::github::{select_asset, GithubClient, MAX_PAGES, PAGE_SIZE};
use crate::i18n::{LocalizeErr, Text};
use crate::logs::LogBus;
use anyhow::{anyhow, bail, Context, Result};
use futures_util::StreamExt;
use reqwest::{header, Client, StatusCode};
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha512};
use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Debug, Clone)]
pub struct ResolvedArtifact {
    pub provider: SourceType,
    /// Version shown in the dashboard (a tag or a free-text version string).
    pub version: String,
    /// Provider-side identity of this exact file or release. Unlike `version`
    /// it never repeats, so a re-upload that keeps the same version string is
    /// still detected as a new deployment.
    pub version_key: String,
    pub release_name: String,
    pub release_url: Option<String>,
    pub published_at: Option<String>,
    pub asset_name: String,
    /// URL used by this service for authenticated/local downloading.
    pub download_url: String,
    /// Public URL that the MCSM daemon can fetch itself. None when the
    /// provider only exposes an authenticated URL.
    pub url_download: Option<String>,
    pub size: u64,
    pub expected_sha256: Option<String>,
    pub expected_sha512: Option<String>,
    pub expected_sha1: Option<String>,
    pub from_cache: bool,
    pub rate_limit_remaining: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct DownloadOutcome {
    pub bytes: u64,
    pub sha256: String,
    /// Whether a provider-published checksum was actually compared. Without
    /// one the SHA-256 is merely recorded, not verified.
    pub verified: bool,
}

pub struct SourceManager {
    github: GithubClient,
    api: Client,
    download: Client,
}

/// Upper bound for error and API bodies kept in memory is applied per call
/// site of `read_body_limited`.

impl SourceManager {
    pub fn new(logs: std::sync::Arc<LogBus>) -> Result<Self> {
        let api = Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(60))
            // The CurseForge key travels in a header that reqwest would
            // forward to any redirect target; only stay on the same origin.
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                let same_origin = attempt
                    .previous()
                    .last()
                    .zip(Some(attempt.url()))
                    .is_some_and(|(from, to)| same_origin(from, to));
                if same_origin && attempt.previous().len() <= 3 {
                    attempt.follow()
                } else {
                    attempt.error(std::io::Error::new(
                        std::io::ErrorKind::Other,
                        "cross-origin redirect refused",
                    ))
                }
            }))
            .build()
            .context("构建内容平台 API HTTP 客户端失败")?;
        let download = Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(900))
            .read_timeout(Duration::from_secs(60))
            .build()
            .context("构建资产下载 HTTP 客户端失败")?;
        Ok(Self {
            github: GithubClient::new()
                .context("无法初始化 GitHub HTTP 客户端")?
                .with_logs(logs),
            api,
            download,
        })
    }

    pub async fn resolve(&self, task: &TaskConfig, config: &Config) -> Result<ResolvedArtifact> {
        match task.source_type {
            SourceType::Github => self.resolve_github(task, config).await,
            SourceType::Modrinth => modrinth::resolve(&self.api, &config.providers, task).await,
            SourceType::Curseforge => curseforge::resolve(&self.api, &config.providers, task).await,
            SourceType::Spigot => spigot::resolve(&self.api, &config.providers, task).await,
        }
    }

    async fn resolve_github(&self, task: &TaskConfig, config: &Config) -> Result<ResolvedArtifact> {
        let repo = task.source_id();
        let regex = task.compiled_asset_regex()?;
        // Page 1 covers almost every project; further pages are only fetched
        // when nothing eligible was on it (e.g. a long run of prereleases).
        let mut releases = Vec::new();
        let mut from_cache = false;
        let mut rate_limit_remaining = None;
        let mut matched = false;
        for page in 1..=MAX_PAGES {
            let poll = self
                .github
                .fetch_releases(repo, &config.github, page)
                .await
                .context_text("err.source.poll_github", &[("repo", repo.into())])?;
            from_cache = poll.from_cache;
            rate_limit_remaining = poll.rate_limit_remaining;
            let page_was_full = poll.releases.len() >= PAGE_SIZE;
            releases.extend(poll.releases);
            match select_asset(&releases, &regex, task.include_prerelease) {
                Ok(_) => {
                    matched = true;
                    break;
                }
                Err(_) if page_was_full => continue,
                Err(error) => {
                    return Err(anyhow!(Text::new(
                        "err.source.select_github_asset",
                        &[
                            ("task", task.name.clone().into()),
                            ("error", Text::from_error(&error).into()),
                        ],
                    )))
                }
            }
        }
        let selected = match matched {
            true => select_asset(&releases, &regex, task.include_prerelease)?,
            false => {
                return Err(anyhow!(Text::new(
                    "err.source.no_matching_github_asset",
                    &[
                        ("count", releases.len().to_string().into()),
                        ("pattern", regex.as_str().into()),
                    ],
                )))
            }
        };
        let release_url = if selected.release.html_url.trim().is_empty() {
            Some(format!(
                "https://github.com/{repo}/releases/tag/{}",
                selected.release.tag_name
            ))
        } else {
            Some(selected.release.html_url.clone())
        };
        let download_url = if selected.asset.url.trim().is_empty() {
            selected.asset.browser_download_url.clone()
        } else {
            selected.asset.url.clone()
        };
        if download_url.is_empty() {
            bail!(Text::new("err.source.github_no_download_url", &[]));
        }
        Ok(ResolvedArtifact {
            provider: SourceType::Github,
            version: selected.release.tag_name.clone(),
            version_key: format!("{}:{}", selected.release.id, selected.asset.id),
            release_name: selected
                .release
                .name
                .clone()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| selected.release.tag_name.clone()),
            release_url,
            published_at: selected.release.published_at.clone(),
            asset_name: selected.asset.name.clone(),
            url_download: if selected.asset.browser_download_url.trim().is_empty() {
                None
            } else {
                Some(selected.asset.browser_download_url.clone())
            },
            download_url,
            size: selected.asset.size,
            expected_sha256: selected
                .asset
                .digest
                .as_deref()
                .and_then(|digest| digest.strip_prefix("sha256:"))
                .map(str::to_string),
            expected_sha512: None,
            expected_sha1: None,
            from_cache,
            rate_limit_remaining,
        })
    }

    /// Stream a provider artifact to disk while computing SHA-256. GitHub
    /// tokens are attached only for GitHub downloads; direct CDN downloads from
    /// Modrinth/CurseForge/Spiget stay token-free.
    pub async fn download<F>(
        &self,
        artifact: &ResolvedArtifact,
        config: &Config,
        destination: &Path,
        mut progress: F,
    ) -> Result<DownloadOutcome>
    where
        F: FnMut(u64, Option<u64>),
    {
        const MAX_ARTIFACT_BYTES: u64 = 2 * 1024 * 1024 * 1024;
        if artifact.size > MAX_ARTIFACT_BYTES {
            bail!(Text::new(
                "err.source.artifact_too_large",
                &[
                    ("provider", artifact.provider.label().into()),
                    ("size", artifact.size.to_string().into()),
                ],
            ));
        }
        let user_agent = match artifact.provider {
            SourceType::Github => &config.github.user_agent,
            _ => &config.providers.user_agent,
        };
        let mut request = self
            .download
            .get(&artifact.download_url)
            .header(header::ACCEPT, "application/octet-stream")
            .header(header::USER_AGENT, user_agent);
        if artifact.provider == SourceType::Github && !config.github.token.trim().is_empty() {
            request = request.bearer_auth(config.github.token.trim());
        }
        if artifact.provider == SourceType::Spigot {
            request = request.header(header::REFERER, "https://www.spigotmc.org/");
        }
        let response = request.send().await.map_err(|error| {
            anyhow!(Text::new(
                "err.source.download_failed",
                &[
                    ("provider", artifact.provider.label().into()),
                    ("error", error.without_url().to_string().into()),
                ],
            ))
        })?;
        if !response.status().is_success() {
            let status = response.status();
            // Bounded read: an error body may be arbitrarily large.
            let body = read_body_limited(response, 2 * 1024)
                .await
                .unwrap_or_default();
            bail!(Text::new(
                "err.source.download_status",
                &[
                    ("provider", artifact.provider.label().into()),
                    ("status", status.to_string().into()),
                    ("body", truncate(&body, 260).into()),
                ],
            ));
        }
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if content_type.contains("text/html") {
            bail!(Text::new(
                "err.source.download_html",
                &[("provider", artifact.provider.label().into())],
            ));
        }
        let total = response.content_length().or({
            if artifact.size > 0 {
                Some(artifact.size)
            } else {
                None
            }
        });
        if let Some(parent) = destination.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|error| {
                anyhow!(Text::new(
                    "err.source.create_dir",
                    &[
                        ("path", parent.display().to_string().into()),
                        ("error", error.to_string().into()),
                    ],
                ))
            })?;
        }
        let mut file = tokio::fs::File::create(destination)
            .await
            .map_err(|error| {
                anyhow!(Text::new(
                    "err.source.create_file",
                    &[
                        ("path", destination.display().to_string().into()),
                        ("error", error.to_string().into()),
                    ],
                ))
            })?;
        let mut stream = response.bytes_stream();
        let mut hasher = Sha256::new();
        let mut hasher_sha512 = Sha512::new();
        let mut hasher_sha1 = Sha1::new();
        let mut downloaded = 0_u64;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| {
                anyhow!(Text::new(
                    "err.source.stream_interrupted",
                    &[("error", error.without_url().to_string().into())],
                ))
            })?;
            file.write_all(&chunk).await.map_err(|error| {
                anyhow!(Text::new(
                    "err.source.write_temp",
                    &[
                        ("path", destination.display().to_string().into()),
                        ("error", error.to_string().into()),
                    ],
                ))
            })?;
            hasher.update(&chunk);
            hasher_sha512.update(&chunk);
            hasher_sha1.update(&chunk);
            downloaded = downloaded.saturating_add(chunk.len() as u64);
            if downloaded > MAX_ARTIFACT_BYTES {
                let _ = tokio::fs::remove_file(destination).await;
                bail!(Text::new("err.source.download_too_large", &[]));
            }
            progress(downloaded, total);
        }
        file.flush().await.map_err(|error| {
            anyhow!(Text::new(
                "err.source.flush_temp",
                &[("error", error.to_string().into())],
            ))
        })?;
        file.sync_all().await.map_err(|error| {
            anyhow!(Text::new(
                "err.source.sync_temp",
                &[("error", error.to_string().into())],
            ))
        })?;
        if let Some(expected) = total {
            if downloaded != expected {
                let _ = tokio::fs::remove_file(destination).await;
                bail!(Text::new(
                    "err.source.incomplete",
                    &[
                        ("expected", expected.to_string().into()),
                        ("downloaded", downloaded.to_string().into()),
                    ],
                ));
            }
        }
        let name = artifact.asset_name.to_ascii_lowercase();
        if name.ends_with(".jar") || name.ends_with(".zip") {
            let mut handle = tokio::fs::File::open(destination).await.map_err(|error| {
                anyhow!(Text::new(
                    "err.source.reopen",
                    &[
                        ("path", destination.display().to_string().into()),
                        ("error", error.to_string().into()),
                    ],
                ))
            })?;
            let mut magic = [0_u8; 4];
            let valid = match handle.read_exact(&mut magic).await {
                Ok(_) => matches!(&magic, b"PK\x03\x04" | b"PK\x05\x06"),
                Err(_) => false,
            };
            if !valid {
                let _ = tokio::fs::remove_file(destination).await;
                bail!(Text::new("err.source.invalid_zip", &[]));
            }
        }
        let digest = hex_digest(hasher.finalize().as_slice());
        let mut verified = false;
        if let Some(expected) = &artifact.expected_sha256 {
            if !digest.eq_ignore_ascii_case(expected) {
                let _ = tokio::fs::remove_file(destination).await;
                bail!(Text::new("err.source.checksum_sha256", &[]));
            }
            verified = true;
        }
        if let Some(expected) = &artifact.expected_sha512 {
            let actual = hex_digest(hasher_sha512.finalize().as_slice());
            if !actual.eq_ignore_ascii_case(expected) {
                let _ = tokio::fs::remove_file(destination).await;
                bail!(Text::new("err.source.checksum_sha512", &[]));
            }
            verified = true;
        }
        if let Some(expected) = &artifact.expected_sha1 {
            let actual = hex_digest(hasher_sha1.finalize().as_slice());
            if !actual.eq_ignore_ascii_case(expected) {
                let _ = tokio::fs::remove_file(destination).await;
                bail!(Text::new("err.source.checksum_sha1", &[]));
            }
            verified = true;
        }
        Ok(DownloadOutcome {
            bytes: downloaded,
            sha256: digest,
            verified,
        })
    }
}

pub(crate) async fn get_json<T: serde::de::DeserializeOwned>(
    client: &Client,
    url: reqwest::Url,
    user_agent: &str,
    provider: &str,
    headers: &[(&str, &str)],
) -> Result<T> {
    let mut request = client
        .get(url)
        .header(header::ACCEPT, "application/json")
        .header(header::USER_AGENT, user_agent);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = request.send().await.map_err(|error| {
        anyhow!(Text::new(
            "err.source.api_request",
            &[
                ("provider", provider.into()),
                ("error", error.without_url().to_string().into()),
            ],
        ))
    })?;
    let status = response.status();
    if status == StatusCode::NOT_FOUND {
        bail!(Text::new(
            "err.source.api_not_found",
            &[("provider", provider.into())],
        ));
    }
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        bail!(Text::new(
            "err.source.api_denied",
            &[
                ("provider", provider.into()),
                ("status", status.to_string().into()),
            ],
        ));
    }
    if !status.is_success() {
        let body = read_body_limited(response, 2 * 1024)
            .await
            .unwrap_or_default();
        bail!(Text::new(
            "err.source.api_status",
            &[
                ("provider", provider.into()),
                ("status", status.to_string().into()),
                ("body", truncate(&body, 300).into()),
            ],
        ));
    }
    let body = read_body_limited(response, 8 * 1024 * 1024)
        .await
        .context_text("err.source.read_body", &[("provider", provider.into())])?;
    serde_json::from_str(&body).context_text(
        "err.source.parse_json",
        &[
            ("provider", provider.into()),
            ("body", truncate(&body, 200).into()),
        ],
    )
}

/// Reads at most `limit` bytes of a response body. Never buffers more, so a
/// hostile or broken endpoint cannot exhaust memory.
pub(crate) async fn read_body_limited(response: reqwest::Response, limit: usize) -> Result<String> {
    use futures_util::TryStreamExt;
    let mut stream = response
        .bytes_stream()
        .map_err(|error| anyhow!("{}", error.without_url().to_string()));
    let mut bytes = Vec::new();
    while bytes.len() < limit {
        match stream.try_next().await {
            Ok(Some(chunk)) => {
                let room = limit - bytes.len();
                bytes.extend_from_slice(&chunk[..chunk.len().min(room)]);
            }
            Ok(None) => break,
            Err(error) => return Err(error),
        }
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn same_origin(from: &reqwest::Url, to: &reqwest::Url) -> bool {
    from.scheme() == to.scheme()
        && from.host_str() == to.host_str()
        && from.port_or_known_default() == to.port_or_known_default()
}

/// Validates a download URL that came from an untrusted party (e.g. the
/// external download link a Spigot resource author filled in): https only,
/// no embedded credentials, and a host that resolves exclusively to public
/// addresses. Prevents the deployer and the daemon from being pointed at
/// internal services.
pub(crate) async fn ensure_public_url(raw: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(raw.trim())
        .map_err(|_| anyhow!(Text::new("err.source.external_url_invalid", &[])))?;
    if url.scheme() != "https" {
        bail!(Text::new("err.source.external_url_https", &[]));
    }
    if !url.username().is_empty() || url.password().is_some() {
        bail!(Text::new("err.source.external_url_userinfo", &[]));
    }
    let Some(host) = url.host_str().map(|host| host.trim_matches(['[', ']'])) else {
        bail!(Text::new("err.source.external_url_no_host", &[]));
    };
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if !is_public_ip(&ip) {
            bail!(Text::new("err.source.external_url_private", &[]));
        }
        return Ok(url);
    }
    let port = url.port_or_known_default().unwrap_or(443);
    let addresses: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| anyhow!(Text::new("err.source.external_url_dns", &[])))?
        .collect();
    if addresses.is_empty() {
        bail!(Text::new("err.source.external_url_dns", &[]));
    }
    if addresses.iter().any(|address| !is_public_ip(&address.ip())) {
        bail!(Text::new("err.source.external_url_private", &[]));
    }
    Ok(url)
}

fn is_public_ip(ip: &std::net::IpAddr) -> bool {
    // IPv4-mapped IPv6 such as ::ffff:10.0.0.1 must be judged as IPv4.
    let mapped = match ip.to_canonical() {
        canonical if &canonical != ip => Some(canonical),
        _ => None,
    };
    if let Some(canonical) = mapped {
        return is_public_ip(&canonical);
    }
    match ip {
        std::net::IpAddr::V4(v4) => {
            let octets = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.is_unspecified()
                || v4.is_documentation()
                // Shared address space (CGNAT), benchmarking, reserved.
                || octets[0] == 100 && (octets[1] & 0xc0) == 64
                || octets[0] == 198 && (octets[1] & 0xfe) == 18
                || octets[0] >= 240)
        }
        std::net::IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            // Unique local (fc00::/7), link-local (fe80::/10), loopback,
            // multicast. (Written by hand: `is_unicast_link_local` needs a
            // newer compiler than the project's minimum.)
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xffc0) == 0xfe80
                || (first & 0xfe00) == 0xfc00)
        }
    }
}

pub(crate) fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let shortened: String = text.chars().take(max).collect();
    format!("{shortened}…")
}

fn hex_digest(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

pub(crate) fn safe_asset_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("artifact").trim();
    let base = if base.is_empty() { "artifact" } else { base };
    let sanitized: String = base
        .chars()
        .map(|character| match character {
            '\0' | '/' | '\\' => '_',
            other => other,
        })
        .collect();
    if sanitized.ends_with(".jar") || sanitized.ends_with(".zip") {
        sanitized
    } else {
        format!("{sanitized}.jar")
    }
}
