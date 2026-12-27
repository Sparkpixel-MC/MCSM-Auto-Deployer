//! CurseForge for Studios API: https://docs.curseforge.com/rest-api/

use crate::config::{ProvidersConfig, SourceType, TaskConfig};
use crate::i18n::Text;
use crate::sources::{get_json, ResolvedArtifact};
use anyhow::{anyhow, bail, Result};
use reqwest::{Client, Url};
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CurseResponse {
    #[serde(default)]
    data: Vec<CurseFile>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CurseFile {
    id: u64,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    file_name: String,
    #[serde(default)]
    release_type: u8,
    #[serde(default)]
    file_date: Option<String>,
    #[serde(default)]
    file_length: u64,
    #[serde(default)]
    download_url: Option<String>,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    hashes: Vec<CurseHash>,
}

#[derive(Debug, Clone, Deserialize)]
struct CurseHash {
    algo: u32,
    value: String,
}

pub async fn resolve(
    client: &Client,
    config: &ProvidersConfig,
    task: &TaskConfig,
) -> Result<ResolvedArtifact> {
    if config.curseforge_api_key.trim().is_empty() || config.curseforge_api_key.starts_with("YOUR_")
    {
        bail!(Text::new("err.source.curseforge_api_key_missing", &[]));
    }
    let project = task.source_id();
    let mod_id: u64 = project.parse().map_err(|_| {
        anyhow!(Text::new(
            "err.source.curseforge_invalid_id",
            &[("project", project.to_string().into())],
        ))
    })?;
    let base = config.curseforge_base.trim_end_matches('/');
    // The API takes one game version and one loader per request, so every
    // combination the task asks for is queried separately and merged.
    let game_versions: Vec<&str> = if task.game_versions.is_empty() {
        vec![""]
    } else {
        task.game_versions.iter().map(String::as_str).collect()
    };
    let mut loaders: Vec<Option<u8>> = if task.loaders.is_empty() {
        vec![None]
    } else {
        Vec::new()
    };
    for loader in &task.loaders {
        let loader_type = loader_type(loader).ok_or_else(|| {
            anyhow!(Text::new(
                "err.source.curseforge_unsupported_loader",
                &[("loader", loader.clone().into())],
            ))
        })?;
        if !loaders.contains(&Some(loader_type)) {
            loaders.push(Some(loader_type));
        }
    }
    let mut files: Vec<CurseFile> = Vec::new();
    for game_version in &game_versions {
        for loader in &loaders {
            // Newest first is requested explicitly, and up to three pages
            // are read so a long-lived project still exposes the file that
            // matches the filters.
            for index in 0..3_u32 {
                let mut url =
                    Url::parse(&format!("{base}/mods/{mod_id}/files")).map_err(|error| {
                        anyhow!(Text::new(
                            "err.source.curseforge_base_invalid",
                            &[
                                ("base", base.to_string().into()),
                                ("error", error.to_string().into()),
                            ],
                        ))
                    })?;
                {
                    let mut query = url.query_pairs_mut();
                    query.append_pair("pageSize", "50");
                    query.append_pair("index", &index.to_string());
                    query.append_pair("sortField", "dateCreated");
                    query.append_pair("sortOrder", "desc");
                    if !game_version.is_empty() {
                        query.append_pair("gameVersion", game_version);
                    }
                    if let Some(loader_type) = loader {
                        query.append_pair("modLoaderType", &loader_type.to_string());
                    }
                }
                let response: CurseResponse = get_json(
                    client,
                    url,
                    &config.user_agent,
                    "CurseForge",
                    &[("x-api-key", config.curseforge_api_key.trim())],
                )
                .await?;
                let page_was_full = response.data.len() >= 50;
                for file in response.data {
                    if !files.iter().any(|known: &CurseFile| known.id == file.id) {
                        files.push(file);
                    }
                }
                if !page_was_full {
                    break;
                }
            }
        }
    }
    let regex = task.compiled_asset_regex()?;
    files.sort_by(|left, right| right.file_date.cmp(&left.file_date));
    let mut inspected = 0_usize;
    let mut skipped_prerelease = 0_usize;
    for file in files {
        if !task.include_prerelease && file.release_type != 1 {
            skipped_prerelease = skipped_prerelease.saturating_add(1);
            continue;
        }
        if !game_versions_match(task, &file) {
            continue;
        }
        inspected = inspected.saturating_add(1);
        if !regex.is_match(&file.file_name) {
            continue;
        }
        let Some(download_url) = file
            .download_url
            .clone()
            .filter(|url| !url.trim().is_empty())
        else {
            bail!(Text::new(
                "err.source.curseforge_no_download_url",
                &[
                    ("file", file.file_name.clone().into()),
                    ("id", file.id.to_string().into()),
                ],
            ));
        };
        return Ok(ResolvedArtifact {
            provider: SourceType::Curseforge,
            version: if file.display_name.trim().is_empty() {
                file.file_name.clone()
            } else {
                file.display_name.clone()
            },
            version_key: format!("curseforge:{}", file.id),
            release_name: if file.display_name.trim().is_empty() {
                file.file_name.clone()
            } else {
                file.display_name.clone()
            },
            release_url: Some(format!("https://www.curseforge.com/projects/{mod_id}")),
            published_at: file.file_date.clone(),
            asset_name: file.file_name,
            url_download: Some(download_url.clone()),
            download_url,
            size: file.file_length,
            expected_sha256: None,
            expected_sha512: None,
            expected_sha1: file
                .hashes
                .iter()
                .find(|hash| hash.algo == 1)
                .map(|hash| hash.value.clone()),
            from_cache: false,
            rate_limit_remaining: None,
        });
    }
    if inspected == 0 && skipped_prerelease > 0 {
        bail!(Text::new(
            "err.source.curseforge_only_prerelease",
            &[("skipped", skipped_prerelease.to_string().into())],
        ));
    }
    bail!(Text::new(
        "err.source.curseforge_no_match",
        &[
            ("pattern", regex.as_str().into()),
            ("project", mod_id.to_string().into()),
        ],
    ))
}

fn game_versions_match(task: &TaskConfig, file: &CurseFile) -> bool {
    if task.game_versions.is_empty() {
        return true;
    }
    task.game_versions.iter().any(|wanted| {
        file.game_versions
            .iter()
            .any(|actual| actual.eq_ignore_ascii_case(wanted))
    })
}

fn loader_type(loader: &str) -> Option<u8> {
    match loader.trim().to_ascii_lowercase().as_str() {
        "forge" => Some(1),
        "liteloader" => Some(3),
        "fabric" => Some(4),
        "quilt" => Some(5),
        "neoforge" => Some(6),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_common_loaders() {
        assert_eq!(loader_type("fabric"), Some(4));
        assert_eq!(loader_type("NeoForge"), Some(6));
        assert_eq!(loader_type("unknown"), None);
    }
}
