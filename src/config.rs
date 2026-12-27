//! Configuration model, validation and normalisation.
//!
//! The whole application is configured by a single TOML document. The file is
//! deliberately plain data so it can be edited by hand or through the web UI.

use crate::i18n::{L10n, Text};
use anyhow::{anyhow, bail, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::Path;

/// `User-Agent` sent to GitHub, Modrinth, CurseForge and Spiget.
pub fn user_agent() -> String {
    format!(
        "MCSM-Auto-Deployer/{} (+https://github.com/Sparkpixel-MC/MCSM-Auto-Deployer)",
        env!("CARGO_PKG_VERSION")
    )
}

/// Update channel represented by a task. The category is optional in the
/// config; when omitted it is inferred from the destination path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TaskCategory {
    Core,
    Plugin,
    Mod,
    #[default]
    Other,
}

impl TaskCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Plugin => "plugin",
            Self::Mod => "mod",
            Self::Other => "other",
        }
    }
}

/// Where a task obtains its artifacts. GitHub remains the default so existing
/// configurations keep working; the other providers are opt-in per task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SourceType {
    #[default]
    Github,
    Modrinth,
    Curseforge,
    Spigot,
}

impl SourceType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Github => "github",
            Self::Modrinth => "modrinth",
            Self::Curseforge => "curseforge",
            Self::Spigot => "spigot",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Github => "GitHub Releases",
            Self::Modrinth => "Modrinth",
            Self::Curseforge => "CurseForge",
            Self::Spigot => "SpigotMC",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RestartMode {
    /// Call the MCSManager restart endpoint directly.
    #[default]
    Restart,
    /// Stop the instance, wait until it is stopped, then start it again.
    StopThenOpen,
}

impl RestartMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Restart => "restart",
            Self::StopThenOpen => "stop_then_open",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub bind: String,
    pub poll_interval_secs: u64,
    pub state_file: String,
    pub log_history: usize,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0:8080".to_string(),
            poll_interval_secs: 600,
            state_file: "data/state.json".to_string(),
            log_history: 500,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct McsmConfig {
    pub base_url: String,
    pub api_key: String,
    pub timeout_secs: u64,
    pub restart_mode: RestartMode,
    /// Optional override for the daemon scheme. When unset the scheme of
    /// base_url is used. Useful when the panel is behind HTTPS but the
    /// daemon is reached over plain HTTP on a private network.
    pub daemon_scheme: Option<String>,
    pub accept_invalid_certs: bool,
    /// Minimum spacing between MCSM panel API calls. This reduces collisions
    /// with the panel's per-operation cooldown limits.
    #[serde(default = "default_api_min_interval_ms")]
    pub api_min_interval_ms: u64,
    /// Number of attempts for panel operations that report a cooldown.
    #[serde(default = "default_api_retry_attempts")]
    pub api_retry_attempts: u32,
    /// Files at or above this size use MCSM's URL download API instead of
    /// streaming the body through the panel/daemon upload path. 0 disables it.
    #[serde(default = "default_url_download_threshold_mb")]
    pub url_download_threshold_mb: u64,
    /// Optional allowlist of Daemon hostnames/IPs accepted from passports.
    /// Empty keeps the historical behaviour for existing deployments.
    #[serde(default)]
    pub allowed_daemon_hosts: Vec<String>,
    #[serde(default = "default_cleanup_max_files")]
    pub cleanup_max_files: u64,
}

impl Default for McsmConfig {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:23333".to_string(),
            api_key: String::new(),
            timeout_secs: 180,
            restart_mode: RestartMode::Restart,
            daemon_scheme: None,
            accept_invalid_certs: false,
            api_min_interval_ms: default_api_min_interval_ms(),
            api_retry_attempts: default_api_retry_attempts(),
            url_download_threshold_mb: default_url_download_threshold_mb(),
            allowed_daemon_hosts: Vec::new(),
            cleanup_max_files: default_cleanup_max_files(),
        }
    }
}

fn default_api_min_interval_ms() -> u64 {
    800
}

fn default_api_retry_attempts() -> u32 {
    4
}

fn default_url_download_threshold_mb() -> u64 {
    8
}

fn default_cleanup_max_files() -> u64 {
    5
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GithubConfig {
    /// API origin; change it for GitHub Enterprise or a mirror.
    pub api_base: String,
    /// Optional; raises the API rate limit from 60 to 5 000 requests per hour.
    pub token: String,
    /// Not configurable; filled in by [`Config::normalize`].
    #[serde(skip)]
    pub user_agent: String,
}

/// Settings shared by the non-GitHub artifact providers.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProvidersConfig {
    pub modrinth_base: String,
    pub curseforge_base: String,
    /// Required by CurseForge tasks.
    pub curseforge_api_key: String,
    pub spiget_base: String,
    /// Not configurable; filled in by [`Config::normalize`].
    #[serde(skip)]
    pub user_agent: String,
}

impl Default for ProvidersConfig {
    fn default() -> Self {
        Self {
            modrinth_base: "https://api.modrinth.com/v2".to_string(),
            curseforge_base: "https://api.curseforge.com/v1".to_string(),
            curseforge_api_key: String::new(),
            spiget_base: "https://api.spiget.org/v2".to_string(),
            user_agent: user_agent(),
        }
    }
}

impl Default for GithubConfig {
    fn default() -> Self {
        Self {
            api_base: "https://api.github.com".to_string(),
            token: String::new(),
            user_agent: user_agent(),
        }
    }
}

/// A single auto-deployment task. The id is normally generated from the name;
/// it is persisted so that API calls and deployment history stay stable when
/// the display name changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TaskConfig {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<TaskCategory>,
    pub enabled: bool,
    /// github | modrinth | curseforge | spigot
    #[serde(default)]
    pub source_type: SourceType,
    /// GitHub owner/repo, Modrinth slug/ID, CurseForge mod ID or Spigot resource ID.
    #[serde(default, alias = "github_repo")]
    pub source: String,
    #[serde(default)]
    pub asset_regex: String,
    pub include_prerelease: bool,
    /// Optional platform filters (Modrinth / CurseForge).
    #[serde(default)]
    pub game_versions: Vec<String>,
    #[serde(default)]
    pub loaders: Vec<String>,
    pub mcsm_daemon_id: String,
    pub mcsm_instance_uuid: String,
    pub mcsm_target_path: String,
    pub restart: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restart_mode: Option<RestartMode>,
    /// Delete the previously deployed remote file before uploading the new one.
    #[serde(default)]
    pub cleanup_old: bool,
    /// Optional remote-filename regex. This is what makes cleanup work even
    /// after a file was renamed manually on the server.
    #[serde(default)]
    pub cleanup_regex: String,
}

impl Default for TaskConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            category: None,
            enabled: true,
            source_type: SourceType::Github,
            source: String::new(),
            asset_regex: String::new(),
            include_prerelease: false,
            game_versions: Vec::new(),
            loaders: Vec::new(),
            mcsm_daemon_id: String::new(),
            mcsm_instance_uuid: String::new(),
            mcsm_target_path: String::new(),
            restart: true,
            restart_mode: None,
            cleanup_old: false,
            cleanup_regex: String::new(),
        }
    }
}

impl TaskConfig {
    /// The explicit category, or a sensible guess based on the upload target.
    pub fn effective_category(&self) -> TaskCategory {
        if let Some(category) = self.category {
            return category;
        }
        let path = self.mcsm_target_path.to_ascii_lowercase();
        if path.ends_with(".jar") && !path.contains("/plugins/") && !path.contains("/mods/") {
            TaskCategory::Core
        } else if path.contains("/plugins/") || path.ends_with("/plugins") {
            TaskCategory::Plugin
        } else if path.contains("/mods/") || path.ends_with("/mods") {
            TaskCategory::Mod
        } else {
            TaskCategory::Other
        }
    }

    /// A target ending in /, or whose final segment has no extension, is a
    /// directory. MCSM stores instance paths with a leading slash.
    pub fn target_is_dir(&self) -> bool {
        if self.mcsm_target_path.ends_with('/') {
            return true;
        }
        let last = self.mcsm_target_path.rsplit('/').next().unwrap_or_default();
        !last.contains('.')
    }

    pub fn compiled_asset_regex(&self) -> Result<Regex> {
        let pattern = if self.asset_regex.trim().is_empty() {
            ".*"
        } else {
            self.asset_regex.trim()
        };
        Regex::new(pattern).map_err(|error| {
            anyhow!(Text::new(
                "err.config.asset_regex_invalid",
                &[
                    ("name", self.name.clone().into()),
                    ("error", error.to_string().into()),
                ],
            ))
        })
    }

    pub fn compiled_cleanup_regex(&self) -> Result<Option<Regex>> {
        let pattern = self.cleanup_regex.trim();
        if pattern.is_empty() {
            return Ok(None);
        }
        Regex::new(pattern).map(Some).map_err(|error| {
            anyhow!(Text::new(
                "err.config.cleanup_regex_invalid",
                &[
                    ("name", self.name.clone().into()),
                    ("error", error.to_string().into()),
                ],
            ))
        })
    }

    pub fn restart_mode(&self, fallback: RestartMode) -> RestartMode {
        self.restart_mode.unwrap_or(fallback)
    }

    pub fn source_id(&self) -> &str {
        self.source.trim()
    }
}

/// Dashboard permission level derived from a signed-in user's CasDoor roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Read-only: status and logs only.
    #[default]
    Viewer,
    /// May check, deploy and restart, but cannot change tasks or settings.
    Operator,
    /// Full access.
    Admin,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Operator => "operator",
            Self::Admin => "admin",
        }
    }

    /// Catalogue key of the human-readable role name.
    pub fn i18n_key(self) -> &'static str {
        match self {
            Self::Viewer => "role.viewer",
            Self::Operator => "role.operator",
            Self::Admin => "role.admin",
        }
    }

    /// Whether the role may perform any state-changing request.
    pub fn can_write(self) -> bool {
        matches!(self, Self::Operator | Self::Admin)
    }

    /// Changing tasks and settings is reserved for admins.
    pub fn can_configure(self) -> bool {
        matches!(self, Self::Admin)
    }
}

/// CasDoor single sign-on configuration. All fields are intentionally plain
/// values so a missing or placeholder value can be reported without making the
/// whole configuration invalid at startup.
///
/// CasDoor exposes one fixed set of OAuth 2.0 / OIDC endpoints relative to its
/// origin, so only `endpoint` is configured and the rest is derived. Access is
/// granted through CasDoor roles: a user must hold at least one of the roles
/// listed in `admin_roles`, `operator_roles` or `viewer_roles`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SsoConfig {
    /// CasDoor server origin, without a trailing slash.
    pub endpoint: String,
    /// Client ID of the CasDoor application.
    pub client_id: String,
    /// Client secret of the CasDoor application.
    pub client_secret: String,
    /// Must exactly match a Redirect URL registered on the CasDoor application.
    pub redirect_uri: String,
    /// Where CasDoor sends the browser after sign-out. Must also be registered
    /// as a Redirect URL. Empty derives `<origin>/auth/logged-out`.
    pub post_logout_redirect_uri: String,
    /// CasDoor only returns the user's roles when this contains `profile`.
    pub scope: String,
    /// CasDoor roles that grant full access.
    pub admin_roles: Vec<String>,
    /// CasDoor roles that may check, deploy and restart, but not change tasks
    /// or settings.
    pub operator_roles: Vec<String>,
    /// CasDoor roles with read-only access.
    pub viewer_roles: Vec<String>,
    /// Absolute session lifetime.
    pub session_ttl_seconds: u64,
    /// Sign the session out after this many seconds without user interaction.
    /// 0 disables the idle timeout.
    pub idle_timeout_seconds: u64,
    /// Also end the CasDoor session when the idle timeout fires, so the user
    /// has to sign in to CasDoor again instead of being let straight back in.
    pub idle_logout_from_casdoor: bool,
}

impl Default for SsoConfig {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            client_id: String::new(),
            client_secret: String::new(),
            redirect_uri: String::new(),
            post_logout_redirect_uri: String::new(),
            scope: "openid profile email".to_string(),
            admin_roles: Vec::new(),
            operator_roles: Vec::new(),
            viewer_roles: Vec::new(),
            session_ttl_seconds: 3600,
            idle_timeout_seconds: 1800,
            idle_logout_from_casdoor: true,
        }
    }
}

impl SsoConfig {
    /// Single sign-on is the only way in, so the dashboard stays locked until
    /// every value below is present and no placeholder is left.
    pub fn is_configured(&self) -> bool {
        self.missing_fields().is_empty()
    }

    /// Return field names only. Never return a configured value because this
    /// list is rendered into the unauthenticated diagnostics page.
    pub fn missing_fields(&self) -> Vec<&'static str> {
        let mut missing = Vec::new();
        for (name, value) in [
            ("endpoint", &self.endpoint),
            ("client_id", &self.client_id),
            ("client_secret", &self.client_secret),
            ("redirect_uri", &self.redirect_uri),
            ("scope", &self.scope),
        ] {
            if value.trim().is_empty() || is_placeholder(value) {
                missing.push(name);
            }
        }
        for (name, value) in [
            ("endpoint", &self.endpoint),
            ("redirect_uri", &self.redirect_uri),
        ] {
            if !missing.contains(&name) && !is_http_url(value) {
                missing.push(name);
            }
        }
        if !self.post_logout_redirect_uri.trim().is_empty()
            && !is_http_url(&self.post_logout_redirect_uri)
        {
            missing.push("post_logout_redirect_uri");
        }
        if self.admin_roles.is_empty()
            && self.operator_roles.is_empty()
            && self.viewer_roles.is_empty()
        {
            missing.push("roles");
        }
        missing
    }

    pub fn normalized(mut self) -> Self {
        self.endpoint = self.endpoint.trim().trim_end_matches('/').to_string();
        self.client_id = self.client_id.trim().to_string();
        self.client_secret = self.client_secret.trim().to_string();
        self.redirect_uri = self.redirect_uri.trim().to_string();
        self.post_logout_redirect_uri = self.post_logout_redirect_uri.trim().to_string();
        self.scope = self.scope.split_whitespace().collect::<Vec<_>>().join(" ");
        if self.scope.is_empty() {
            self.scope = Self::default().scope;
        }
        self.admin_roles = normalise_list(&self.admin_roles);
        self.operator_roles = normalise_list(&self.operator_roles);
        self.viewer_roles = normalise_list(&self.viewer_roles);
        if self.session_ttl_seconds == 0 {
            self.session_ttl_seconds = 3600;
        }
        self.session_ttl_seconds = self.session_ttl_seconds.clamp(60, 604_800);
        if self.idle_timeout_seconds != 0 {
            self.idle_timeout_seconds = self.idle_timeout_seconds.clamp(60, 2_592_000);
        }
        self
    }

    /// The sign-out landing page, derived from the callback origin when not
    /// configured explicitly.
    pub fn effective_post_logout_redirect_uri(&self) -> String {
        let configured = self.post_logout_redirect_uri.trim();
        if !configured.is_empty() {
            return configured.to_string();
        }
        reqwest::Url::parse(&self.redirect_uri)
            .map(|mut url| {
                url.set_path("/auth/logged-out");
                url.set_query(None);
                url.set_fragment(None);
                url.to_string()
            })
            .unwrap_or_else(|_| "/auth/logged-out".to_string())
    }

    /// Role lists in descending order of privilege.
    pub fn role_lists(&self) -> [(Role, &[String]); 3] {
        [
            (Role::Admin, &self.admin_roles),
            (Role::Operator, &self.operator_roles),
            (Role::Viewer, &self.viewer_roles),
        ]
    }
}

fn is_http_url(value: &str) -> bool {
    reqwest::Url::parse(value.trim())
        .map(|url| url.scheme() == "http" || url.scheme() == "https")
        .unwrap_or(false)
}

fn is_placeholder(value: &str) -> bool {
    let value = value.trim().to_ascii_lowercase();
    value.is_empty()
        || value.starts_with("your_")
        || value.contains("your_")
        || value.contains("your-host")
        || value.contains("example.com")
        || matches!(
            value.as_str(),
            "11111" | "changeme" | "change-me" | "test" | "placeholder"
        )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub server: ServerConfig,
    pub mcsm: McsmConfig,
    pub github: GithubConfig,
    #[serde(default)]
    pub providers: ProvidersConfig,
    #[serde(default)]
    pub sso: SsoConfig,
    pub tasks: Vec<TaskConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            server: ServerConfig::default(),
            mcsm: McsmConfig::default(),
            github: GithubConfig::default(),
            providers: ProvidersConfig::default(),
            sso: SsoConfig::default(),
            tasks: Vec::new(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("无法读取配置文件 {}", path.display()))?;
        Self::parse(&raw, &L10n::default())
            .with_context(|| format!("配置文件 {} 无效", path.display()))
    }

    /// Parses a TOML document, then normalises and validates it.
    pub fn parse(raw: &str, l10n: &L10n) -> Result<Self> {
        let mut config: Self = toml::from_str(raw).context("配置文件的 TOML 格式无效")?;
        config.normalize();
        config.validate(l10n)?;
        Ok(config)
    }

    /// Trim user input, slugify ids and normalise destination paths. This is
    /// idempotent and safe to call after every web edit.
    pub fn normalize(&mut self) {
        self.server.bind = self.server.bind.trim().to_string();
        if self.server.poll_interval_secs == 0 {
            self.server.poll_interval_secs = 600;
        }
        if self.server.log_history == 0 {
            self.server.log_history = 500;
        }
        self.server.state_file = self.server.state_file.trim().to_string();
        if self.server.state_file.is_empty() {
            self.server.state_file = "data/state.json".to_string();
        }

        self.mcsm.base_url = self.mcsm.base_url.trim().trim_end_matches('/').to_string();
        self.mcsm.api_key = self.mcsm.api_key.trim().to_string();
        self.mcsm.daemon_scheme = self
            .mcsm
            .daemon_scheme
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| value.trim_end_matches("://").to_ascii_lowercase());
        self.mcsm.api_min_interval_ms = self.mcsm.api_min_interval_ms.min(5_000);
        self.mcsm.api_retry_attempts = self.mcsm.api_retry_attempts.clamp(1, 10);
        self.mcsm.url_download_threshold_mb = self.mcsm.url_download_threshold_mb.min(4_096);
        self.mcsm.cleanup_max_files = self.mcsm.cleanup_max_files.clamp(1, 100);
        self.mcsm.allowed_daemon_hosts = self
            .mcsm
            .allowed_daemon_hosts
            .iter()
            .map(|value| value.trim().to_ascii_lowercase())
            .filter(|value| !value.is_empty())
            .collect();

        self.github.api_base = self
            .github
            .api_base
            .trim()
            .trim_end_matches('/')
            .to_string();
        if self.github.api_base.is_empty() {
            self.github.api_base = "https://api.github.com".to_string();
        }
        self.github.token = self.github.token.trim().to_string();
        self.github.user_agent = user_agent();

        self.providers.modrinth_base = self
            .providers
            .modrinth_base
            .trim()
            .trim_end_matches('/')
            .to_string();
        if self.providers.modrinth_base.is_empty() {
            self.providers.modrinth_base = "https://api.modrinth.com/v2".to_string();
        }
        self.providers.curseforge_base = self
            .providers
            .curseforge_base
            .trim()
            .trim_end_matches('/')
            .to_string();
        if self.providers.curseforge_base.is_empty() {
            self.providers.curseforge_base = "https://api.curseforge.com/v1".to_string();
        }
        self.providers.spiget_base = self
            .providers
            .spiget_base
            .trim()
            .trim_end_matches('/')
            .to_string();
        if self.providers.spiget_base.is_empty() {
            self.providers.spiget_base = "https://api.spiget.org/v2".to_string();
        }
        self.providers.curseforge_api_key = self.providers.curseforge_api_key.trim().to_string();
        self.providers.user_agent = user_agent();
        self.sso = self.sso.clone().normalized();

        let mut used_ids = std::collections::HashSet::new();
        for task in &mut self.tasks {
            task.name = task.name.trim().to_string();
            task.source = normalise_source(task.source_type, &task.source);
            task.asset_regex = task.asset_regex.trim().to_string();
            task.game_versions = normalise_list(&task.game_versions);
            task.loaders = normalise_list(&task.loaders);
            task.cleanup_regex = task.cleanup_regex.trim().to_string();
            task.mcsm_daemon_id = task.mcsm_daemon_id.trim().to_string();
            task.mcsm_instance_uuid = task.mcsm_instance_uuid.trim().to_string();
            task.mcsm_target_path = normalize_target_path(&task.mcsm_target_path);
            if task.id.trim().is_empty() {
                task.id = slugify(&task.name);
            } else {
                task.id = slugify(&task.id);
            }
            if task.id.is_empty() {
                task.id = "task".to_string();
            }
            let base = task.id.clone();
            let mut candidate = base.clone();
            let mut suffix = 2_u32;
            while used_ids.contains(&candidate) {
                candidate = format!("{base}-{suffix}");
                suffix = suffix.saturating_add(1);
            }
            task.id = candidate.clone();
            used_ids.insert(candidate);
        }
    }

    pub fn validate(&self, l10n: &L10n) -> Result<()> {
        let _: SocketAddr = self
            .server
            .bind
            .parse()
            .with_context(|| l10n.trf("config.bind", &[("value", &self.server.bind)]))?;
        if self.server.poll_interval_secs < 30 {
            bail!("{}", l10n.tr("config.poll_min"));
        }
        if self.server.poll_interval_secs > 86_400 {
            bail!("{}", l10n.tr("config.poll_max"));
        }
        let state_path = std::path::Path::new(&self.server.state_file);
        if state_path.is_absolute()
            || state_path
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            bail!("{}", l10n.tr("config.state_file"));
        }
        if self.mcsm.timeout_secs < 10 {
            bail!("{}", l10n.tr("config.mcsm_timeout"));
        }
        let base = reqwest::Url::parse(&self.mcsm.base_url)
            .with_context(|| l10n.trf("config.mcsm_base_url", &[("value", &self.mcsm.base_url)]))?;
        if base.scheme() != "http" && base.scheme() != "https" {
            bail!("{}", l10n.tr("config.http_only"));
        }
        if let Some(scheme) = &self.mcsm.daemon_scheme {
            if scheme != "http" && scheme != "https" {
                bail!("{}", l10n.tr("config.daemon_scheme"));
            }
        }
        let github_base = reqwest::Url::parse(&self.github.api_base).with_context(|| {
            l10n.trf(
                "config.github_base_url",
                &[("value", &self.github.api_base)],
            )
        })?;
        if github_base.scheme() != "http" && github_base.scheme() != "https" {
            bail!("{}", l10n.tr("config.http_only"));
        }
        for (name, value) in [
            ("providers.modrinth_base", &self.providers.modrinth_base),
            ("providers.curseforge_base", &self.providers.curseforge_base),
            ("providers.spiget_base", &self.providers.spiget_base),
        ] {
            let parsed = reqwest::Url::parse(value).with_context(|| {
                l10n.trf("config.provider_url", &[("name", name), ("value", value)])
            })?;
            if parsed.scheme() != "http" && parsed.scheme() != "https" {
                bail!("{}", l10n.tr("config.http_only"));
            }
        }

        let mut ids = std::collections::HashSet::new();
        for (index, task) in self.tasks.iter().enumerate() {
            let number = (index + 1).to_string();
            let unnamed = task.name.is_empty();
            let label = if unnamed {
                l10n.trf("config.task_number", &[("n", &number)])
            } else {
                task.name.clone()
            };
            let named = |key: &str| l10n.trf(key, &[("name", &label)]);
            if unnamed {
                bail!(
                    "{}",
                    l10n.trf("config.task_missing_name", &[("n", &number)])
                );
            }
            if task.id.is_empty() {
                bail!("{}", named("config.task_missing_id"));
            }
            if !ids.insert(task.id.clone()) {
                bail!(
                    "{}",
                    l10n.trf("config.task_duplicate_id", &[("id", &task.id)])
                );
            }
            validate_source(task.source_type, &task.source, l10n)
                .with_context(|| l10n.trf("config.task_source_invalid", &[("name", &label)]))?;
            if task.source_type == SourceType::Github && task.asset_regex.is_empty() {
                bail!("{}", named("config.task_asset_regex_required"));
            }
            Regex::new(task.asset_regex.trim())
                .map_err(|_| anyhow!("{}", named("config.task_asset_regex_invalid")))?;
            if !task.cleanup_regex.trim().is_empty() {
                Regex::new(task.cleanup_regex.trim())
                    .map_err(|_| anyhow!("{}", named("config.task_cleanup_regex_invalid")))?;
            }
            if task.cleanup_old && !task.target_is_dir() {
                bail!("{}", named("config.task_cleanup_dir"));
            }
            if task.mcsm_daemon_id.is_empty() {
                bail!("{}", named("config.task_daemon_required"));
            }
            if task.mcsm_instance_uuid.is_empty() {
                bail!("{}", named("config.task_instance_required"));
            }
            if task.mcsm_target_path.is_empty() || task.mcsm_target_path == "/" {
                bail!("{}", named("config.task_target_empty"));
            }
            if task.mcsm_target_path.contains("..") {
                bail!("{}", named("config.task_target_dotdot"));
            }
        }
        Ok(())
    }

    /// Serialises the configuration for its file, leaving out every value that
    /// equals its default so the file only shows what was actually chosen.
    /// Reading the result back yields the same configuration because the
    /// defaults are filled in again.
    pub fn to_toml(&self) -> Result<String> {
        let mut value = toml::Value::try_from(self).context("配置无法序列化为 TOML")?;
        let defaults =
            toml::Value::try_from(Self::default()).context("默认配置无法序列化为 TOML")?;
        let task_defaults =
            toml::Value::try_from(TaskConfig::default()).context("默认任务无法序列化为 TOML")?;
        prune_defaults(&mut value, &defaults);
        if let Some(tasks) = value.get_mut("tasks").and_then(toml::Value::as_array_mut) {
            for task in tasks {
                prune_defaults(task, &task_defaults);
            }
        }
        remove_empty_tables(&mut value);
        toml::to_string_pretty(&value).context("配置无法序列化为 TOML")
    }
}

/// Removes every table entry that equals the matching entry of `defaults` and
/// recurses into the tables that differ.
fn prune_defaults(value: &mut toml::Value, defaults: &toml::Value) {
    let (Some(table), Some(default_table)) = (value.as_table_mut(), defaults.as_table()) else {
        return;
    };
    table.retain(|key, entry| match default_table.get(key) {
        Some(default) if default == entry => false,
        Some(default) => {
            prune_defaults(entry, default);
            true
        }
        None => true,
    });
}

/// A section whose every key was pruned would otherwise be written as an
/// empty `[section]` header. Returns whether `value` is such a table; arrays
/// and scalars are always kept.
fn remove_empty_tables(value: &mut toml::Value) -> bool {
    let Some(table) = value.as_table_mut() else {
        return false;
    };
    table.retain(|_, entry| !remove_empty_tables(entry));
    table.is_empty()
}

fn normalise_source(source_type: SourceType, source: &str) -> String {
    let value = source.trim().to_string();
    match source_type {
        SourceType::Github => normalise_repo(&value),
        _ => value.trim_end_matches('/').to_string(),
    }
}

fn normalise_list(values: &[String]) -> Vec<String> {
    let mut output = Vec::new();
    for value in values {
        let trimmed = value.trim();
        if !trimmed.is_empty()
            && !output
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(trimmed))
        {
            output.push(trimmed.to_string());
        }
    }
    output
}

fn validate_source(source_type: SourceType, source: &str, l10n: &L10n) -> Result<()> {
    let source = source.trim();
    if source.is_empty() {
        return Err(anyhow!("{}", l10n.tr("config.source_empty")));
    }
    match source_type {
        SourceType::Github => validate_repo(source, l10n),
        SourceType::Modrinth => {
            if source.chars().any(char::is_whitespace) || source.contains('/') {
                return Err(anyhow!("{}", l10n.tr("config.source_modrinth")));
            }
            Ok(())
        }
        SourceType::Curseforge => {
            source
                .parse::<u64>()
                .map_err(|_| anyhow!("{}", l10n.tr("config.source_curseforge")))?;
            Ok(())
        }
        SourceType::Spigot => {
            source
                .parse::<u64>()
                .map_err(|_| anyhow!("{}", l10n.tr("config.source_spigot")))?;
            Ok(())
        }
    }
}

fn normalise_repo(repo: &str) -> String {
    let mut value = repo.trim().to_string();
    for prefix in [
        "https://github.com/",
        "http://github.com/",
        "https://www.github.com/",
    ] {
        if let Some(rest) = value.strip_prefix(prefix) {
            value = rest.trim_end_matches('/').to_string();
            break;
        }
    }
    value
}

fn validate_repo(repo: &str, l10n: &L10n) -> Result<()> {
    let mut parts = repo.split('/');
    let owner = parts.next().unwrap_or_default();
    let name = parts.next().unwrap_or_default();
    if owner.is_empty() || name.is_empty() || parts.next().is_some() {
        return Err(anyhow!("{}", l10n.tr("config.repo_format")));
    }
    if owner.chars().any(char::is_whitespace) || name.chars().any(char::is_whitespace) {
        return Err(anyhow!("{}", l10n.tr("config.repo_whitespace")));
    }
    Ok(())
}

/// Convert a user supplied instance path to an absolute POSIX path. Both
/// plugins and /plugins/ refer to the same directory level; the trailing
/// slash is preserved because it distinguishes a directory from a file target.
pub fn normalize_target_path(input: &str) -> String {
    let trimmed = input.trim().replace('\\', "/");
    if trimmed.is_empty() {
        return String::new();
    }
    let wants_dir = trimmed.ends_with('/');
    let mut segments = Vec::new();
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        segments.push(segment);
    }
    let joined = segments.join("/");
    let mut result = if joined.is_empty() {
        "/".to_string()
    } else {
        format!("/{joined}")
    };
    if wants_dir && result != "/" && !result.ends_with('/') {
        result.push('/');
    }
    result
}

pub fn slugify(input: &str) -> String {
    let lower = input.to_lowercase();
    let mut out = String::with_capacity(lower.len());
    let mut last_dash = false;
    for ch in lower.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_paths_are_normalised() {
        assert_eq!(normalize_target_path("plugins/"), "/plugins/");
        assert_eq!(normalize_target_path(" /mods "), "/mods");
        assert_eq!(normalize_target_path("server.jar"), "/server.jar");
        assert_eq!(normalize_target_path("/"), "/");
        assert_eq!(normalize_target_path("a//b/../c"), "/a/b/../c");
    }

    #[test]
    fn category_inference() {
        let mut task = TaskConfig::default();
        task.mcsm_target_path = "/server.jar".into();
        assert_eq!(task.effective_category(), TaskCategory::Core);
        task.mcsm_target_path = "/plugins/".into();
        assert_eq!(task.effective_category(), TaskCategory::Plugin);
        task.mcsm_target_path = "/mods/".into();
        assert_eq!(task.effective_category(), TaskCategory::Mod);
    }

    #[test]
    fn legacy_github_repo_is_migrated_to_source() {
        let raw = r#"
[[tasks]]
id = "legacy"
name = "Legacy"
enabled = true
github_repo = "Owner/Repo"
asset_regex = '^Legacy-.*\\.jar$'
mcsm_daemon_id = "daemon"
mcsm_instance_uuid = "instance"
mcsm_target_path = "/plugins/"
restart = true
"#;
        match toml::from_str::<Config>(raw) {
            Ok(mut config) => {
                config.normalize();
                assert_eq!(config.tasks[0].source, "Owner/Repo");
                assert_eq!(config.tasks[0].source_type, SourceType::Github);
                assert!(config.validate(&L10n::default()).is_ok());
            }
            Err(error) => assert!(false, "legacy config parse failed: {error}"),
        }
    }

    #[test]
    fn sso_configuration_detects_placeholders_and_missing_fields() {
        let mut sso = SsoConfig::default();
        assert!(!sso.is_configured());
        assert!(sso.missing_fields().contains(&"endpoint"));
        assert!(sso.missing_fields().contains(&"roles"));

        sso.endpoint = "https://casdoor.example.com".to_string();
        sso.client_id = "client-id".to_string();
        sso.client_secret = "client-secret".to_string();
        sso.redirect_uri = "https://app.example.org/auth/callback".to_string();
        // Without any role mapping nobody could sign in, so it counts as missing.
        assert!(!sso.is_configured());
        assert!(sso.missing_fields().contains(&"endpoint"));
        assert!(sso.missing_fields().contains(&"roles"));

        sso.endpoint = "https://sso.example.org/".to_string();
        sso.viewer_roles = vec![" mcsm-viewer ".to_string()];
        sso = sso.normalized();
        assert!(sso.is_configured(), "{:?}", sso.missing_fields());
        assert_eq!(sso.endpoint, "https://sso.example.org");
        assert_eq!(sso.viewer_roles, vec!["mcsm-viewer".to_string()]);

        sso.client_id = "YOUR_CLIENT_ID".to_string();
        assert!(!sso.is_configured());
        assert!(sso.missing_fields().contains(&"client_id"));
        sso.client_id = "client-id".to_string();
        sso.redirect_uri = "ftp://app.example.org/auth/callback".to_string();
        assert!(sso.missing_fields().contains(&"redirect_uri"));
    }

    #[test]
    fn sso_idle_timeout_and_post_logout_uri_are_normalised() {
        let mut sso = SsoConfig {
            redirect_uri: "https://app.example.org/auth/callback?x=1#frag".to_string(),
            idle_timeout_seconds: 10,
            session_ttl_seconds: 5,
            ..SsoConfig::default()
        };
        sso = sso.normalized();
        assert_eq!(sso.idle_timeout_seconds, 60);
        assert_eq!(sso.session_ttl_seconds, 60);
        assert_eq!(
            sso.effective_post_logout_redirect_uri(),
            "https://app.example.org/auth/logged-out"
        );

        sso.post_logout_redirect_uri = "https://app.example.org/bye".to_string();
        assert_eq!(
            sso.effective_post_logout_redirect_uri(),
            "https://app.example.org/bye"
        );

        sso.idle_timeout_seconds = 0;
        assert_eq!(sso.normalized().idle_timeout_seconds, 0);
    }

    #[test]
    fn sso_partial_config_gets_defaults_and_deduplicated_roles() {
        let raw = r#"
[sso]
endpoint = "https://sso.example.org"
admin_roles = ["org/mcsm-admin", "mcsm-admin", "Org/MCsm-admin"]
"#;
        let mut config: Config = toml::from_str(raw)
            .unwrap_or_else(|error| panic!("sso defaults parse failed: {error}"));
        config.normalize();
        assert_eq!(config.sso.scope, "openid profile email");
        assert_eq!(config.sso.idle_timeout_seconds, 1800);
        assert!(config.sso.idle_logout_from_casdoor);
        // "org/mcsm-admin" and the bare "mcsm-admin" are distinct entries;
        // the differently-cased duplicate is dropped.
        assert_eq!(config.sso.admin_roles.len(), 2);
        let lists = config.sso.role_lists();
        assert_eq!(lists[0].0, Role::Admin);
        assert_eq!(lists[1].0, Role::Operator);
        assert_eq!(lists[2].0, Role::Viewer);
        assert!(Role::Operator.can_write());
        assert!(!Role::Viewer.can_write());
    }

    #[test]
    fn slugify_is_stable() {
        assert_eq!(slugify("EssentialsX · Plugins"), "essentialsx-plugins");
        assert_eq!(slugify("服务端 核心"), "");
        let mut config = Config {
            tasks: vec![TaskConfig {
                name: "服务端 核心".to_string(),
                ..TaskConfig::default()
            }],
            ..Config::default()
        };
        config.normalize();
        assert_eq!(config.tasks[0].id, "task");
    }

    #[test]
    fn written_config_keeps_only_what_differs_from_the_defaults() {
        let mut config = Config::default();
        config.mcsm.api_key = "secret".to_string();
        config.mcsm.daemon_scheme = Some("http".to_string());
        config.github.token = "ghp_token".to_string();
        config.sso.endpoint = "https://sso.example.org".to_string();
        config.tasks = vec![TaskConfig {
            name: "Core".to_string(),
            source: "Owner/Repo".to_string(),
            asset_regex: r"^core-.*\.jar$".to_string(),
            mcsm_daemon_id: "daemon".to_string(),
            mcsm_instance_uuid: "instance".to_string(),
            mcsm_target_path: "/server.jar".to_string(),
            ..TaskConfig::default()
        }];
        config.normalize();

        let written = config.to_toml().expect("toml");
        assert!(written.contains("api_key = \"secret\""));
        assert!(written.contains("daemon_scheme = \"http\""));
        assert!(written.contains("token = \"ghp_token\""));
        assert!(written.contains("endpoint = \"https://sso.example.org\""));
        assert!(written.contains("[[tasks]]"));
        assert!(written.contains("mcsm_target_path = \"/server.jar\""));
        // Values equal to their defaults, and the sections left empty by that,
        // are not written.
        for absent in [
            "timeout_secs",
            "base_url",
            "api_base",
            "user_agent",
            "[providers]",
            "session_ttl_seconds",
            "idle_timeout_seconds",
            "include_prerelease",
            "game_versions",
            "loaders",
            "cleanup_old",
        ] {
            assert!(
                !written.contains(absent),
                "{absent} should be pruned:\n{written}"
            );
        }

        // Reading the file back yields the same configuration.
        let reloaded = Config::parse(&written, &L10n::default()).expect("round trip");
        assert_eq!(reloaded.to_toml().unwrap(), written);
        assert_eq!(reloaded.mcsm.daemon_scheme.as_deref(), Some("http"));
        assert_eq!(reloaded.github.user_agent, user_agent());
    }

    #[test]
    fn the_sample_configuration_ships_valid() {
        let raw = include_str!("../config.toml");
        let mut config: Config = toml::from_str(raw).expect("sample config parses");
        config.normalize();
        config
            .validate(&L10n::default())
            .expect("sample config validates");
        // The sample deliberately keeps SSO unfilled, so the dashboard stays
        // locked until the operator edits it.
        assert!(!config.sso.is_configured());
    }
}
