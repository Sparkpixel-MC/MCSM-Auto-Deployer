//! SpigotMC resources via the community Spiget API.
//!
//! Spigot has no official public API. Spiget can redirect to files hosted on
//! Spigot's CDN; externally hosted resources only expose a page URL, which we
//! deliberately refuse instead of downloading HTML.
//!
//! Important limitation: Spiget's download redirect may require cookies or
//! Cloudflare clearance for some resources. In that case use the GitHub or
//! Modrinth source for the same project.

use crate::config::{ProvidersConfig, SourceType, TaskConfig};
use crate::i18n::{LocalizeErr, Text};
use crate::sources::{ensure_public_url, get_json, safe_asset_name, ResolvedArtifact};
use anyhow::{anyhow, bail, Result};
use reqwest::{Client, Url};
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpigotResource {
    #[serde(default)]
    name: String,
    #[serde(default)]
    external: bool,
    #[serde(default)]
    file: Option<SpigotFile>,
    #[serde(default)]
    premium: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpigotFile {
    #[serde(default)]
    external: bool,
    /// Spiget reports a human-readable number (often fractional, e.g. `1.1`)
    /// together with `size_unit`, not a byte count.
    #[serde(default)]
    size: Option<f64>,
    #[serde(default)]
    size_unit: Option<String>,
    #[serde(default)]
    external_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpigotVersion {
    #[serde(default)]
    name: String,
    /// Stable id of this exact upload; used to detect re-uploads.
    #[serde(default)]
    id: u64,
}

pub async fn resolve(
    client: &Client,
    config: &ProvidersConfig,
    task: &TaskConfig,
) -> Result<ResolvedArtifact> {
    let resource_id: u64 = task.source_id().parse().map_err(|_| {
        anyhow!(Text::new(
            "err.source.spigot_invalid_id",
            &[("source", task.source_id().to_string().into())],
        ))
    })?;
    let base = config.spiget_base.trim_end_matches('/');
    let resource_url = Url::parse(&format!("{base}/resources/{resource_id}")).map_err(|error| {
        anyhow!(Text::new(
            "err.source.spiget_base_invalid",
            &[
                ("base", base.to_string().into()),
                ("error", error.to_string().into()),
            ],
        ))
    })?;
    let resource: SpigotResource =
        get_json(client, resource_url, &config.user_agent, "Spiget", &[]).await?;
    if resource.premium {
        bail!(Text::new(
            "err.source.spigot_premium",
            &[("id", resource_id.to_string().into())],
        ));
    }
    let latest_url = Url::parse(&format!("{base}/resources/{resource_id}/versions/latest"))
        .map_err(|error| {
            anyhow!(Text::new(
                "err.source.spiget_base_invalid",
                &[
                    ("base", base.to_string().into()),
                    ("error", error.to_string().into()),
                ],
            ))
        })?;
    let latest: SpigotVersion =
        get_json(client, latest_url, &config.user_agent, "Spiget", &[]).await?;
    let file = resource.file.as_ref();
    let external = resource.external || file.map(|value| value.external).unwrap_or(false);
    let download_url = if external {
        let external_url = file
            .and_then(|value| value.external_url.as_deref())
            .unwrap_or("")
            .trim();
        if !looks_like_archive(external_url) {
            bail!(Text::new(
                "err.source.spigot_external_hosted",
                &[("id", resource_id.to_string().into())],
            ));
        }
        // The link is chosen by the resource author, not by Spiget.
        ensure_public_url(external_url).await.context_text(
            "err.source.spigot_external_url_rejected",
            &[("id", resource_id.to_string().into())],
        )?;
        external_url.to_string()
    } else {
        format!("{base}/resources/{resource_id}/versions/latest/download")
    };
    let asset_name = safe_asset_name(&resource.name);
    let named = !latest.name.trim().is_empty();
    Ok(ResolvedArtifact {
        provider: SourceType::Spigot,
        version: if named {
            latest.name.clone()
        } else {
            format!("v{resource_id}")
        },
        version_key: if latest.id > 0 {
            format!("spigot:{resource_id}:{id}", id = latest.id)
        } else {
            format!("spigot:{resource_id}:{}", latest.name.trim())
        },
        release_name: if named {
            format!("{} {}", resource.name, latest.name)
        } else {
            resource.name.clone()
        },
        release_url: Some(format!("https://www.spigotmc.org/resources/{resource_id}/")),
        published_at: None,
        asset_name,
        url_download: Some(download_url.clone()),
        download_url,
        size: file.map(|value| value.size_bytes()).unwrap_or(0),
        expected_sha256: None,
        expected_sha512: None,
        expected_sha1: None,
        from_cache: false,
        rate_limit_remaining: None,
    })
}

impl SpigotFile {
    /// `size` converted to bytes using Spiget's `sizeUnit`.
    fn size_bytes(&self) -> u64 {
        let Some(size) = self.size else {
            return 0;
        };
        let factor: f64 = match self
            .size_unit
            .as_deref()
            .map(|unit| unit.trim().to_ascii_uppercase())
            .as_deref()
        {
            Some("B") | Some("") | None => 1.0,
            Some("KB") | Some("KIB") => 1024.0,
            Some("MB") | Some("MIB") => 1024.0 * 1024.0,
            Some("GB") | Some("GIB") => 1024.0 * 1024.0 * 1024.0,
            Some("TB") => 1024.0 * 1024.0 * 1024.0 * 1024.0,
            // Unknown unit: Spiget's documented default is bytes.
            Some(_) => 1.0,
        };
        (size.max(0.0) * factor).round() as u64
    }
}

fn looks_like_archive(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.ends_with(".jar")
        || lower.ends_with(".zip")
        || lower.contains(".jar?")
        || lower.contains(".zip?")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_archive_detection() {
        assert!(looks_like_archive("https://example.com/plugin.jar"));
        assert!(looks_like_archive(
            "https://example.com/plugin.jar?download=1"
        ));
        assert!(!looks_like_archive(
            "https://github.com/example/plugin/releases/tag/v1"
        ));
    }

    #[test]
    fn fractional_sizes_with_units_are_converted_to_bytes() {
        // Shape returned by the live API for resource 6245.
        let parsed: SpigotResource = serde_json::from_str(
            r#"{"name":"PlaceholderAPI","external":false,"file":{"type":".jar","size":1.1,"sizeUnit":"MB","url":"resources/placeholderapi.6245/download?version=644618"}}"#,
        )
        .expect("fractional size must parse");
        assert_eq!(
            parsed.file.as_ref().map(SpigotFile::size_bytes),
            Some(1_153_434)
        );
        let kb: SpigotFile = serde_json::from_str(r#"{"size": 30.3, "sizeUnit": "KB"}"#).unwrap();
        assert_eq!(kb.size_bytes(), 31_027);
        let bytes: SpigotFile = serde_json::from_str(r#"{"size": 5, "sizeUnit": "B"}"#).unwrap();
        assert_eq!(bytes.size_bytes(), 5);
        let missing: SpigotFile = serde_json::from_str("{}").unwrap();
        assert_eq!(missing.size_bytes(), 0);
    }

    #[tokio::test]
    async fn private_and_plain_external_urls_are_refused() {
        for url in [
            "http://example.com/plugin.jar",
            "https://127.0.0.1/plugin.jar",
            "https://10.0.0.5/admin?x=.jar",
            "https://169.254.169.254/latest/meta-data",
            "https://[::1]/plugin.jar",
            "https://user:pass@example.com/plugin.jar",
            "https://192.168.1.10/plugin.jar",
        ] {
            assert!(
                ensure_public_url(url).await.is_err(),
                "{url} must be refused"
            );
        }
        assert!(ensure_public_url("https://8.8.8.8/plugin.jar")
            .await
            .is_ok());
    }
}
