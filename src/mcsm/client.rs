//! MCSManager client.
//!
//! The file upload deliberately uses the daemon passport flow. The panel is
//! only used to sign a one-time upload passport; file bytes never pass through
//! the panel API.

use crate::config::{McsmConfig, RestartMode, TaskConfig};
use crate::i18n::Text;
use crate::logs::LogBus;
use crate::mcsm::types::{
    ApiEnvelope, DeleteFilesRequest, FileEntry, FileListData, FileStatusData, InstanceDetail,
    InstanceOperationData, MoveFilesRequest, UploadOutcome, UploadPassport, UploadTarget,
    UrlDownloadRequest,
};
use reqwest::{Client, Method, Response, Url};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tracing::Level;

/// Errors of the MCSM client. Every message that we wrote ourselves is a
/// [`Text`], so it can be rendered in the reader's language wherever it is
/// shown (deployment steps, `last_error`, log lines).
#[derive(Debug)]
pub enum McsmError {
    Config(Text),
    Network(reqwest::Error),
    Api { status: i64, message: Text },
    Decode(serde_json::Error),
    File(Text),
    Upload { status: u16, message: String },
    StopTimeout,
    MissingUploadAddress,
}

impl McsmError {
    /// The localisable message of this error.
    pub fn to_text(&self) -> Text {
        match self {
            Self::Config(detail) => {
                Text::new("err.mcsm.config", &[("detail", detail.clone().into())])
            }
            Self::Network(error) => {
                Text::new("err.mcsm.network", &[("detail", error.to_string().into())])
            }
            Self::Api { status, message } => Text::new(
                "err.mcsm.api",
                &[
                    ("status", status.to_string().into()),
                    ("message", message.clone().into()),
                ],
            ),
            Self::Decode(error) => {
                Text::new("err.mcsm.decode", &[("detail", error.to_string().into())])
            }
            Self::File(detail) => Text::new("err.mcsm.file", &[("detail", detail.clone().into())]),
            Self::Upload { status, message } => Text::new(
                "err.mcsm.upload",
                &[
                    ("status", status.to_string().into()),
                    ("message", message.clone().into()),
                ],
            ),
            Self::StopTimeout => Text::new("err.mcsm.stop_timeout", &[]),
            Self::MissingUploadAddress => Text::new("err.mcsm.missing_upload_address", &[]),
        }
    }
}

impl fmt::Display for McsmError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.to_text().text())
    }
}

impl std::error::Error for McsmError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Network(error) => Some(error),
            Self::Decode(error) => Some(error),
            _ => None,
        }
    }
}

/// Internal progress events emitted by the MCSM client. The engine uses these
/// to render the per-task deployment timeline without coupling the client to
/// the web layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McsmEventKind {
    Started,
    Finished,
    Failed,
    Retry,
    Info,
}

#[derive(Debug, Clone)]
pub struct McsmEvent {
    pub step: &'static str,
    pub kind: McsmEventKind,
    pub message: Text,
    pub attempt: u32,
}

pub type McsmEventSink = Arc<dyn Fn(McsmEvent) + Send + Sync>;

#[derive(Clone)]
pub struct McsmClient {
    http: Client,
    base: Url,
    api_key: String,
    daemon_scheme: String,
    timeout: Duration,
    api_min_interval: Duration,
    api_retry_attempts: u32,
    allowed_daemon_hosts: Vec<String>,
    events: Option<McsmEventSink>,
    /// Panels before v10.4 only accept the API key as a query parameter. It
    /// is switched on by the first rejection of the header form.
    legacy_auth: Arc<AtomicBool>,
    /// Dashboard log stream; absent in unit tests.
    logs: Option<Arc<LogBus>>,
}

/// How long `stop_then_open` waits for the instance to report "stopped". It
/// must not depend on `timeout_secs`: that value is tuned for single API
/// calls, while a Minecraft server may need a minute or more to save and
/// exit, and giving up here would leave the instance offline.
const STOP_DEADLINE: Duration = Duration::from_secs(120);
/// Floor for the upload of one file, on top of `timeout_secs`: 100 KiB/s.
const UPLOAD_SECONDS_PER_MIB: u64 = 10;

impl McsmClient {
    pub fn new(config: &McsmConfig) -> Result<Self, McsmError> {
        let key = config.api_key.trim();
        if key.is_empty() || key.starts_with("YOUR_") {
            return Err(McsmError::Config(Text::new(
                "err.mcsm.api_key_missing",
                &[],
            )));
        }
        let base = Url::parse(&config.base_url).map_err(|error| {
            McsmError::Config(Text::new(
                "err.mcsm.base_url_invalid",
                &[("error", error.to_string().into())],
            ))
        })?;
        if base.scheme() != "http" && base.scheme() != "https" {
            return Err(McsmError::Config(Text::new(
                "err.mcsm.base_url_scheme",
                &[],
            )));
        }
        let daemon_scheme = config
            .daemon_scheme
            .clone()
            .unwrap_or_else(|| base.scheme().to_string());
        let timeout = Duration::from_secs(config.timeout_secs.clamp(10, 1_800));
        let api_min_interval = Duration::from_millis(config.api_min_interval_ms.min(5_000));
        let api_retry_attempts = config.api_retry_attempts.clamp(1, 10);
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                // reqwest has already pushed the current URL; allow three hops.
                if attempt.previous().len() > 3 {
                    return attempt.error(std::io::Error::new(
                        std::io::ErrorKind::Other,
                        "MCSM redirect limit exceeded",
                    ));
                }
                // Only stay on the very same origin: the API key header must
                // never travel to another host, port or a downgraded scheme.
                let same_origin = attempt
                    .previous()
                    .last()
                    .zip(Some(attempt.url()))
                    .is_some_and(|(from, to)| {
                        from.scheme() == to.scheme()
                            && from.host_str() == to.host_str()
                            && from.port_or_known_default() == to.port_or_known_default()
                    });
                if same_origin {
                    attempt.follow()
                } else {
                    attempt.error(std::io::Error::new(
                        std::io::ErrorKind::Other,
                        "cross-origin MCSM redirect refused",
                    ))
                }
            }))
            .danger_accept_invalid_certs(config.accept_invalid_certs)
            .build()
            .map_err(sanitize_network_error)?;
        Ok(Self {
            http,
            base,
            api_key: key.to_string(),
            daemon_scheme,
            timeout,
            api_min_interval,
            api_retry_attempts,
            allowed_daemon_hosts: config.allowed_daemon_hosts.clone(),
            events: None,
            legacy_auth: Arc::new(AtomicBool::new(false)),
            logs: None,
        })
    }

    pub fn with_events(mut self, sink: McsmEventSink) -> Self {
        self.events = Some(sink);
        self
    }

    /// Attaches the dashboard log stream.
    pub fn with_logs(mut self, logs: Arc<LogBus>) -> Self {
        self.logs = Some(logs);
        self
    }

    fn log(&self, level: Level, text: Text) {
        if let Some(logs) = &self.logs {
            logs.emit(level, module_path!(), None, text);
        }
    }

    /// Timeout for uploading `size` bytes: the general API timeout or the
    /// time needed at 100 KiB/s, whichever is longer (capped at 30 minutes).
    fn upload_timeout(&self, size: u64) -> Duration {
        let mib = size / (1024 * 1024);
        let needed = Duration::from_secs(mib.saturating_mul(UPLOAD_SECONDS_PER_MIB).max(60));
        self.timeout.max(needed).min(Duration::from_secs(1_800))
    }

    fn emit(&self, step: &'static str, kind: McsmEventKind, message: impl Into<Text>) {
        let message = message.into();
        if let Some(sink) = &self.events {
            sink(McsmEvent {
                step,
                kind,
                message,
                attempt: 0,
            });
        }
    }

    fn emit_retry(&self, step: &'static str, attempt: u32, _wait: Duration, message: Text) {
        if let Some(sink) = &self.events {
            sink(McsmEvent {
                step,
                kind: McsmEventKind::Retry,
                message,
                attempt,
            });
        }
    }

    /// `key_in_query` is only for panels older than v10.4, which do not read
    /// the `X-Requested-Api-Key` header.
    fn panel_url(
        &self,
        path: &str,
        query: &[(&str, &str)],
        key_in_query: bool,
    ) -> Result<Url, McsmError> {
        let raw = format!(
            "{}/{}",
            self.base.as_str().trim_end_matches('/'),
            path.trim_start_matches('/')
        );
        let mut url = Url::parse(&raw).map_err(|error| {
            McsmError::Config(Text::new(
                "err.mcsm.url_build",
                &[("error", error.to_string().into())],
            ))
        })?;
        {
            let mut pairs = url.query_pairs_mut();
            if key_in_query {
                pairs.append_pair("apikey", &self.api_key);
            }
            for (key, value) in query {
                pairs.append_pair(key, value);
            }
        }
        Ok(url)
    }

    fn panel_request(
        &self,
        method: Method,
        url: Url,
        key_in_header: bool,
    ) -> reqwest::RequestBuilder {
        let request = self
            .http
            .request(method, url)
            .header("X-Requested-With", "XMLHttpRequest")
            .header("Content-Type", "application/json; charset=utf-8")
            .header("Accept", "application/json");
        // The key travels in a header so it stays out of URLs, proxy access
        // logs and redirect echoes.
        if key_in_header {
            request.header("X-Requested-Api-Key", &self.api_key)
        } else {
            request
        }
    }

    async fn request_json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<T, McsmError> {
        self.request_json_inner(method, path, query, body, true)
            .await
    }

    /// `paced = false` skips the global panel gate for cheap polling routes
    /// that MCSManager does not subject to an operation cooldown.
    async fn request_json_inner<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<Value>,
        paced: bool,
    ) -> Result<T, McsmError> {
        let attempts = self.api_retry_attempts.max(1);
        let mut attempt = 1_u32;
        loop {
            if paced {
                wait_for_panel_slot(self.api_min_interval).await;
            }
            let legacy = self.legacy_auth.load(Ordering::Relaxed);
            let url = self.panel_url(path, query, legacy)?;
            let mut request = self.panel_request(method.clone(), url, !legacy);
            if let Some(body) = body.as_ref() {
                request = request.json(body);
            }
            self.log(
                Level::DEBUG,
                Text::new(
                    "log.mcsm.api_call",
                    &[
                        ("method", method.to_string().into()),
                        ("operation", path.to_string().into()),
                        ("attempt", attempt.to_string().into()),
                    ],
                ),
            );
            let response = request.send().await.map_err(sanitize_network_error)?;
            match self.parse_envelope(response, path).await {
                Ok(value) => {
                    if attempt > 1 {
                        self.log(
                            Level::INFO,
                            Text::new(
                                "log.mcsm.api_retry_ok",
                                &[
                                    ("operation", path.to_string().into()),
                                    ("attempt", attempt.to_string().into()),
                                ],
                            ),
                        );
                    }
                    return Ok(value);
                }
                Err(error) => {
                    // A rejection of the header form on the very first call
                    // means an old panel; switch once and repeat the attempt.
                    if !legacy
                        && matches!(error, McsmError::Api { status: 403, .. })
                        && self
                            .legacy_auth
                            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                            .is_ok()
                    {
                        self.log(Level::INFO, Text::new("log.mcsm.legacy_auth", &[]));
                        attempt -= 1;
                    } else if let Some(wait) = cooldown_delay(&error) {
                        if attempt >= attempts {
                            return Err(error);
                        }
                        let step = step_for_operation(path);
                        let message = Text::new(
                            "step.mcsm.cooldown_retry",
                            &[
                                ("wait_ms", wait.as_millis().to_string().into()),
                                ("attempt", attempt.to_string().into()),
                                ("attempts", attempts.to_string().into()),
                            ],
                        );
                        self.emit_retry(step, attempt, wait, message);
                        self.log(
                            Level::WARN,
                            Text::new(
                                "log.mcsm.cooldown_wait",
                                &[
                                    ("operation", path.to_string().into()),
                                    ("attempt", attempt.to_string().into()),
                                    ("attempts", attempts.to_string().into()),
                                    ("wait_ms", wait.as_millis().to_string().into()),
                                ],
                            ),
                        );
                        tokio::time::sleep(wait).await;
                    } else {
                        return Err(error);
                    }
                }
            }
            attempt += 1;
        }
    }

    async fn parse_envelope<T: DeserializeOwned>(
        &self,
        response: Response,
        action: &str,
    ) -> Result<T, McsmError> {
        let http_status = response.status();
        let text = response.text().await.map_err(sanitize_network_error)?;
        let envelope: ApiEnvelope<Value> =
            serde_json::from_str(&text).map_err(|error| McsmError::Api {
                status: http_status.as_u16() as i64,
                message: Text::new(
                    "err.mcsm.api_not_json",
                    &[
                        ("action", action.to_string().into()),
                        ("error", error.to_string().into()),
                        ("body", truncate(&text, 240).into()),
                    ],
                ),
            })?;
        let envelope_status = envelope.status;
        if !http_status.is_success() || envelope_status != 200 {
            let data = envelope.data.unwrap_or(Value::Null);
            return Err(McsmError::Api {
                status: envelope_status,
                message: Text::new(
                    "err.mcsm.api_detail",
                    &[
                        ("action", action.to_string().into()),
                        ("detail", describe_payload(&data).into()),
                    ],
                ),
            });
        }
        let data = envelope.data.ok_or_else(|| McsmError::Api {
            status: envelope_status,
            message: Text::new(
                "err.mcsm.api_missing_data",
                &[("action", action.to_string().into())],
            ),
        })?;
        serde_json::from_value(data).map_err(McsmError::Decode)
    }

    /// Compute the destination layout without touching the network. This is
    /// shared by the uploader and unit tests.
    pub fn resolve_target(task: &TaskConfig, asset_name: &str) -> Result<UploadTarget, McsmError> {
        let safe_name = safe_file_name(asset_name)?;
        let target = task.mcsm_target_path.trim();
        if target.is_empty() {
            return Err(McsmError::Config(Text::new(
                "err.mcsm.target_path_empty",
                &[],
            )));
        }
        if task.target_is_dir() {
            let dir = target.trim_end_matches('/');
            let dir = if dir.is_empty() { "/" } else { dir };
            let uploaded_path = join_posix(dir, &safe_name);
            return Ok(UploadTarget {
                upload_dir: dir.to_string(),
                final_path: uploaded_path.clone(),
                uploaded_path,
                needs_move: false,
            });
        }
        if !target.starts_with('/') {
            return Err(McsmError::Config(Text::new(
                "err.mcsm.target_path_absolute",
                &[],
            )));
        }
        let parent = match target.rfind('/') {
            Some(0) => "/",
            Some(index) => &target[..index],
            None => "/",
        };
        let uploaded_path = join_posix(parent, &safe_name);
        Ok(UploadTarget {
            upload_dir: parent.to_string(),
            needs_move: uploaded_path != target,
            final_path: target.to_string(),
            uploaded_path,
        })
    }

    async fn fetch_upload_passport(
        &self,
        target: &UploadTarget,
        daemon_id: &str,
        instance_uuid: &str,
    ) -> Result<UploadPassport, McsmError> {
        // ────────────────────────────────────────────────────────────────────
        // MCSM 两步上传 · 边界 1/2
        // 面板只负责签发一次性传输凭证，不接收文件字节。查询参数和
        // X-Requested-With 头都是 MCSM 文档要求的认证组成部分。
        // ────────────────────────────────────────────────────────────────────
        self.emit(
            "credential",
            McsmEventKind::Started,
            Text::new(
                "step.mcsm.credential_request",
                &[("dir", target.upload_dir.clone().into())],
            ),
        );
        let result = self
            .request_json::<UploadPassport>(
                Method::POST,
                "api/files/upload",
                &[
                    ("upload_dir", &target.upload_dir),
                    ("daemonId", daemon_id),
                    ("uuid", instance_uuid),
                ],
                None,
            )
            .await;
        match &result {
            Ok(_) => self.emit(
                "credential",
                McsmEventKind::Finished,
                Text::new("step.mcsm.credential_ready", &[]),
            ),
            Err(error) => self.emit(
                "credential",
                McsmEventKind::Failed,
                Text::new(
                    "step.mcsm.credential_failed",
                    &[("error", error.to_text().into())],
                ),
            ),
        }
        result
    }

    /// Build the direct daemon endpoint from either modern (addr/password) or
    /// legacy (uploadAddress/password) passports.
    fn daemon_upload_url(&self, passport: &UploadPassport) -> Result<Url, McsmError> {
        let raw = if let Some(address) = passport
            .upload_address
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            address.to_string()
        } else if let Some(addr) = passport
            .addr
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            addr.to_string()
        } else {
            return Err(McsmError::MissingUploadAddress);
        };

        // MCSM stores the daemon address as a WebSocket origin (ws:// or
        // wss://). File transfer itself is still an HTTP(S) endpoint, and the
        // official panel frontend converts wss -> https and ws -> http before
        // POSTing to /upload/{password}. Mirror that conversion here, keeping
        // any daemon URL prefix intact.
        let absolute = normalize_daemon_http_origin(&raw, &self.daemon_scheme)?;
        let mut url = Url::parse(&absolute).map_err(|error| {
            McsmError::Config(Text::new(
                "err.mcsm.daemon_upload_url_invalid",
                &[("error", error.to_string().into())],
            ))
        })?;
        if !self.allowed_daemon_hosts.is_empty() {
            // `host_str()` keeps the brackets around IPv6 literals.
            let host = url
                .host_str()
                .unwrap_or_default()
                .trim_start_matches('[')
                .trim_end_matches(']');
            let allowed = self.allowed_daemon_hosts.iter().any(|entry| {
                let entry = entry.trim_start_matches('[').trim_end_matches(']');
                entry == "*" || entry.eq_ignore_ascii_case(host)
            });
            if !allowed {
                return Err(McsmError::Config(Text::new(
                    "err.mcsm.daemon_host_not_allowed",
                    &[("host", host.to_string().into())],
                )));
            }
        }
        let password = passport.password.as_str();
        let mut path = url.path().trim_end_matches('/').to_string();
        if path.contains("{password}") {
            path = path.replace("{password}", password);
        } else if !path.contains(password) {
            if path.is_empty() || path == "/" {
                path = format!("/upload/{password}");
            } else if path.ends_with("/upload") {
                path = format!("{path}/{password}");
            } else {
                path = format!("{path}/upload/{password}");
            }
        }
        url.set_path(&path);
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("overwrite", "true");
            // Never send the panel administrator API key to the Daemon host.
            // The one-time passport password is the only credential needed.
        }
        Ok(url)
    }

    // ────────────────────────────────────────────────────────────────────────
    // MCSM 两步上传 · 边界 2/2
    // 这一部分必须直接 POST 到 Daemon 的 /upload/{password}，绝不能改成
    // 面板的 /api/files/upload。multipart 中只有文件字段；目标目录已在第
    // 一步通过 upload_dir 绑定到一次性凭证。
    // ────────────────────────────────────────────────────────────────────────
    async fn upload_bytes_to_daemon(
        &self,
        url: &Url,
        local_path: &Path,
        file_name: &str,
    ) -> Result<u64, McsmError> {
        let file = tokio::fs::File::open(local_path).await.map_err(|error| {
            McsmError::File(Text::new(
                "err.mcsm.open_upload_file",
                &[
                    ("path", local_path.display().to_string().into()),
                    ("error", error.to_string().into()),
                ],
            ))
        })?;
        let size = file
            .metadata()
            .await
            .map_err(|error| {
                McsmError::File(Text::new(
                    "err.mcsm.upload_file_size",
                    &[("error", error.to_string().into())],
                ))
            })?
            .len();
        let part = reqwest::multipart::Part::stream_with_length(file, size)
            .file_name(file_name.to_string())
            .mime_str("application/octet-stream")
            .map_err(|error| {
                McsmError::File(Text::new(
                    "err.mcsm.multipart_field",
                    &[("error", error.to_string().into())],
                ))
            })?;
        let form = reqwest::multipart::Form::new().part("file", part);

        self.emit(
            "daemon_upload",
            McsmEventKind::Started,
            Text::new(
                "step.mcsm.daemon_upload_start",
                &[
                    ("file", file_name.to_string().into()),
                    ("size", format_bytes(size).into()),
                ],
            ),
        );
        self.log(
            Level::INFO,
            Text::new(
                "log.mcsm.daemon_upload_start",
                &[
                    ("file", file_name.to_string().into()),
                    ("size", format_bytes(size).into()),
                ],
            ),
        );
        let response = match self
            .http
            .post(url.clone())
            .header("X-Requested-With", "XMLHttpRequest")
            .header("Accept", "*/*")
            // A whole-file upload gets its own budget; the client-wide
            // timeout is tuned for single API calls and would cut large
            // files off on every retry.
            .timeout(self.upload_timeout(size))
            .multipart(form)
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) => {
                let error = sanitize_network_error(error);
                self.emit(
                    "daemon_upload",
                    McsmEventKind::Failed,
                    Text::new(
                        "step.mcsm.daemon_upload_failed",
                        &[("error", error.to_text().into())],
                    ),
                );
                return Err(error);
            }
        };
        let status = response.status();
        let body = match response.text().await {
            Ok(body) => body,
            Err(error) => {
                let error = sanitize_network_error(error);
                self.emit(
                    "daemon_upload",
                    McsmEventKind::Failed,
                    Text::new(
                        "step.mcsm.daemon_response_failed",
                        &[("error", error.to_text().into())],
                    ),
                );
                return Err(error);
            }
        };
        if !status.is_success() {
            let error = McsmError::Upload {
                status: status.as_u16(),
                message: truncate(&body, 300),
            };
            self.emit(
                "daemon_upload",
                McsmEventKind::Failed,
                Text::new(
                    "step.mcsm.daemon_upload_failed",
                    &[("error", error.to_text().into())],
                ),
            );
            return Err(error);
        }
        // Some daemon versions answer with a JSON envelope even on 200.
        if body.trim_start().starts_with('{') {
            if let Ok(value) = serde_json::from_str::<Value>(&body) {
                if let Some(inner_status) = value.get("status").and_then(Value::as_i64) {
                    if inner_status != 200 {
                        let error = McsmError::Upload {
                            status: status.as_u16(),
                            message: truncate(&body, 300),
                        };
                        self.emit(
                            "daemon_upload",
                            McsmEventKind::Failed,
                            Text::new(
                                "step.mcsm.daemon_upload_failed",
                                &[("error", error.to_text().into())],
                            ),
                        );
                        return Err(error);
                    }
                }
            }
        }
        self.emit(
            "daemon_upload",
            McsmEventKind::Finished,
            Text::new(
                "step.mcsm.daemon_upload_done",
                &[("size", format_bytes(size).into())],
            ),
        );
        Ok(size)
    }

    /// Ask the daemon to download a public URL directly into the instance.
    /// This bypasses the panel/direct upload data plane and therefore the
    /// 8 MiB piece forwarding limit that can produce HTTP 502 responses.
    pub async fn download_from_url_and_wait<F>(
        &self,
        task: &TaskConfig,
        url: &str,
        file_name: &str,
        expected_size: u64,
        mut progress: F,
    ) -> Result<u64, McsmError>
    where
        F: FnMut(u64, Option<u64>),
    {
        self.emit(
            "url_download",
            McsmEventKind::Started,
            Text::new(
                "step.mcsm.url_download_request",
                &[("file", file_name.to_string().into())],
            ),
        );
        let body = serde_json::to_value(UrlDownloadRequest { url, file_name })
            .map_err(McsmError::Decode)?;
        let result = self
            .request_json::<Value>(
                Method::POST,
                "api/files/download_from_url",
                &[
                    ("daemonId", &task.mcsm_daemon_id),
                    ("uuid", &task.mcsm_instance_uuid),
                ],
                Some(body),
            )
            .await;
        if let Err(error) = result {
            self.emit(
                "url_download",
                McsmEventKind::Failed,
                Text::new(
                    "step.mcsm.url_download_start_failed",
                    &[("error", error.to_text().into())],
                ),
            );
            return Err(error);
        }

        let download_timeout = self
            .timeout
            .max(Duration::from_secs(300))
            .min(Duration::from_secs(900));
        let deadline = tokio::time::Instant::now() + download_timeout;
        let target = file_name.trim_start_matches('/');
        let mut seen = false;
        let mut last_progress = 0_u64;
        loop {
            // The daemon drops a finished task about one second after it
            // completes, so poll faster than that. This route has no
            // operation cooldown on the panel and must not occupy the
            // pacing gate needed by the real operations.
            let status: FileStatusData = self
                .request_json_inner(
                    Method::GET,
                    "api/files/status",
                    &[
                        ("daemonId", &task.mcsm_daemon_id),
                        ("uuid", &task.mcsm_instance_uuid),
                    ],
                    None,
                    false,
                )
                .await?;
            if let Some(download) = status
                .download_tasks
                .iter()
                .find(|download| download.path.trim_start_matches('/') == target)
            {
                if !seen {
                    self.log(
                        Level::INFO,
                        Text::new(
                            "log.mcsm.url_download_found",
                            &[
                                ("task_id", download.task_id.clone().into()),
                                ("path", download.path.clone().into()),
                            ],
                        ),
                    );
                }
                seen = true;
                let total = if download.total > 0 {
                    download.total
                } else {
                    expected_size
                };
                match download.status {
                    0 => {
                        if download.current != last_progress {
                            last_progress = download.current;
                            progress(download.current, Some(total));
                            self.log(
                                Level::DEBUG,
                                Text::new(
                                    "log.mcsm.url_download_progress",
                                    &[
                                        ("path", file_name.to_string().into()),
                                        ("current", download.current.to_string().into()),
                                        ("total", total.to_string().into()),
                                    ],
                                ),
                            );
                        }
                    }
                    1 => {
                        progress(total, Some(total));
                        self.emit(
                            "url_download",
                            McsmEventKind::Finished,
                            Text::new(
                                "step.mcsm.url_download_done",
                                &[("bytes", total.to_string().into())],
                            ),
                        );
                        return Ok(total);
                    }
                    2 => {
                        let detail = match download.error.clone() {
                            Some(detail) if !detail.trim().is_empty() => Text::raw(detail),
                            _ => Text::new("err.mcsm.no_download_detail", &[]),
                        };
                        self.emit(
                            "url_download",
                            McsmEventKind::Failed,
                            Text::new(
                                "step.mcsm.url_download_failed",
                                &[("detail", detail.clone().into())],
                            ),
                        );
                        return Err(McsmError::File(Text::new(
                            "err.mcsm.url_download_failed",
                            &[("detail", detail.into())],
                        )));
                    }
                    other => {
                        self.log(
                            Level::DEBUG,
                            Text::new(
                                "log.mcsm.url_download_unknown_status",
                                &[("status", other.to_string().into())],
                            ),
                        );
                    }
                }
            } else if seen {
                // A task that was visible and then vanished between two polls
                // usually finished (successfully or not) inside that one
                // second. Check the file instead of waiting for the deadline
                // and uploading everything again.
                if self
                    .remote_file_matches(task, file_name, expected_size)
                    .await
                {
                    self.log(
                        Level::INFO,
                        Text::new(
                            "log.mcsm.url_download_settled",
                            &[
                                ("path", file_name.to_string().into()),
                                ("bytes", expected_size.to_string().into()),
                            ],
                        ),
                    );
                    progress(expected_size, Some(expected_size));
                    self.emit(
                        "url_download",
                        McsmEventKind::Finished,
                        Text::new(
                            "step.mcsm.url_download_done",
                            &[("bytes", expected_size.to_string().into())],
                        ),
                    );
                    return Ok(expected_size);
                }
                self.log(
                    Level::DEBUG,
                    Text::new(
                        "log.mcsm.url_download_missing",
                        &[("path", file_name.to_string().into())],
                    ),
                );
            }
            if tokio::time::Instant::now() >= deadline {
                self.emit(
                    "url_download",
                    McsmEventKind::Failed,
                    Text::new("step.mcsm.url_download_timeout", &[]),
                );
                return Err(McsmError::File(Text::new(
                    "err.mcsm.url_download_timeout",
                    &[],
                )));
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    /// Whether `file_name` exists on the instance with the expected size.
    /// Used to confirm a daemon download whose task entry has already been
    /// removed.
    async fn remote_file_matches(
        &self,
        task: &TaskConfig,
        file_name: &str,
        expected_size: u64,
    ) -> bool {
        let trimmed = file_name.trim_end_matches('/');
        let (dir, name) = match trimmed.rfind('/') {
            Some(0) => ("/", &trimmed[1..]),
            Some(index) => (&trimmed[..index], &trimmed[index + 1..]),
            None => ("", trimmed),
        };
        // MCSManager resolves a bare name against the instance root.
        let dir = if dir.is_empty() { "/" } else { dir };
        let Ok(entries) = self
            .list_directory(&task.mcsm_daemon_id, &task.mcsm_instance_uuid, dir)
            .await
        else {
            return false;
        };
        entries.iter().any(|entry| {
            entry.kind == 1
                && entry.name == name
                && entry
                    .size
                    .map_or(true, |size| expected_size == 0 || size == expected_size)
        })
    }

    async fn move_file(
        &self,
        daemon_id: &str,
        instance_uuid: &str,
        source: &str,
        target: &str,
    ) -> Result<(), McsmError> {
        let request = MoveFilesRequest {
            targets: vec![(source, target)],
        };
        self.emit(
            "rename",
            McsmEventKind::Started,
            Text::new(
                "step.mcsm.rename_move",
                &[("target", target.to_string().into())],
            ),
        );
        let result = self
            .request_json::<Value>(
                Method::PUT,
                "api/files/move",
                &[("daemonId", daemon_id), ("uuid", instance_uuid)],
                Some(serde_json::to_value(request).map_err(McsmError::Decode)?),
            )
            .await;
        match &result {
            Ok(_) => self.emit(
                "rename",
                McsmEventKind::Finished,
                Text::new(
                    "step.mcsm.rename_done",
                    &[("target", target.to_string().into())],
                ),
            ),
            Err(error) => self.emit(
                "rename",
                McsmEventKind::Failed,
                Text::new(
                    "step.mcsm.rename_failed",
                    &[("error", error.to_text().into())],
                ),
            ),
        }
        result.map(|_| ())
    }

    /// Full upload flow: passport → direct daemon upload → optional atomic
    /// rename so a core target such as /server.jar receives the right name.
    ///
    /// A fresh passport is requested for every attempt because the daemon may
    /// consume a password even when an upstream proxy returns 502 after
    /// receiving a partial body.
    pub async fn upload_and_place(
        &self,
        task: &TaskConfig,
        local_path: &Path,
        asset_name: &str,
    ) -> Result<UploadOutcome, McsmError> {
        let target = Self::resolve_target(task, asset_name)?;
        let safe_name = safe_file_name(asset_name)?;
        let attempts = self.api_retry_attempts.max(1);
        let mut attempt = 1_u32;
        loop {
            let passport = match self
                .fetch_upload_passport(&target, &task.mcsm_daemon_id, &task.mcsm_instance_uuid)
                .await
            {
                Ok(passport) => passport,
                Err(error) if attempt < attempts && is_retryable_upload_error(&error) => {
                    let wait = upload_retry_delay(attempt);
                    self.emit_retry(
                        "credential",
                        attempt,
                        wait,
                        Text::new(
                            "step.mcsm.credential_retry",
                            &[
                                ("wait_ms", wait.as_millis().to_string().into()),
                                ("attempt", attempt.to_string().into()),
                                ("attempts", attempts.to_string().into()),
                                ("error", error.to_text().into()),
                            ],
                        ),
                    );
                    self.log(
                        Level::WARN,
                        Text::new(
                            "log.mcsm.credential_retry",
                            &[
                                ("attempt", attempt.to_string().into()),
                                ("attempts", attempts.to_string().into()),
                                ("wait_ms", wait.as_millis().to_string().into()),
                                ("error", error.to_text().into()),
                            ],
                        ),
                    );
                    tokio::time::sleep(wait).await;
                    attempt += 1;
                    continue;
                }
                Err(error) => return Err(error),
            };
            let upload_url = self.daemon_upload_url(&passport)?;
            match self
                .upload_bytes_to_daemon(&upload_url, local_path, &safe_name)
                .await
            {
                Ok(bytes) => {
                    if target.needs_move {
                        self.log(
                            Level::INFO,
                            Text::new(
                                "log.mcsm.rename",
                                &[
                                    ("from", target.uploaded_path.clone().into()),
                                    ("to", target.final_path.clone().into()),
                                ],
                            ),
                        );
                        if let Err(error) = self
                            .move_file(
                                &task.mcsm_daemon_id,
                                &task.mcsm_instance_uuid,
                                &target.uploaded_path,
                                &target.final_path,
                            )
                            .await
                        {
                            // Do not leave the renamed-from file behind as an
                            // orphan next to the target.
                            let orphan = target.uploaded_path.clone();
                            let _ = self
                                .delete_files(
                                    &task.mcsm_daemon_id,
                                    &task.mcsm_instance_uuid,
                                    &[orphan],
                                )
                                .await;
                            return Err(error);
                        }
                    }
                    return Ok(UploadOutcome {
                        uploaded_path: target.uploaded_path,
                        final_path: target.final_path,
                        bytes,
                    });
                }
                Err(error) if attempt < attempts && is_retryable_upload_error(&error) => {
                    let wait = upload_retry_delay(attempt);
                    self.emit_retry(
                        "daemon_upload",
                        attempt,
                        wait,
                        Text::new(
                            "step.mcsm.daemon_upload_retry",
                            &[
                                ("wait_ms", wait.as_millis().to_string().into()),
                                ("attempt", attempt.to_string().into()),
                                ("attempts", attempts.to_string().into()),
                                ("error", error.to_text().into()),
                            ],
                        ),
                    );
                    self.log(
                        Level::WARN,
                        Text::new(
                            "log.mcsm.daemon_upload_retry",
                            &[
                                ("attempt", attempt.to_string().into()),
                                ("attempts", attempts.to_string().into()),
                                ("wait_ms", wait.as_millis().to_string().into()),
                                ("error", error.to_text().into()),
                            ],
                        ),
                    );
                    tokio::time::sleep(wait).await;
                    attempt += 1;
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
    }

    async fn instance_status(
        &self,
        daemon_id: &str,
        instance_uuid: &str,
    ) -> Result<Option<i64>, McsmError> {
        let detail: InstanceDetail = self
            .request_json(
                Method::GET,
                "api/instance",
                &[("daemonId", daemon_id), ("uuid", instance_uuid)],
                None,
            )
            .await?;
        Ok(detail.status)
    }

    async fn instance_action(
        &self,
        action: &str,
        daemon_id: &str,
        instance_uuid: &str,
    ) -> Result<(), McsmError> {
        let path = format!("api/protected_instance/{action}");
        let data: InstanceOperationData = self
            .request_json(
                Method::GET,
                &path,
                &[("daemonId", daemon_id), ("uuid", instance_uuid)],
                None,
            )
            .await?;
        self.log(
            Level::DEBUG,
            Text::new(
                "log.mcsm.instance_action",
                &[
                    ("action", action.to_string().into()),
                    (
                        "instance",
                        data.instance_uuid
                            .clone()
                            .unwrap_or_else(|| instance_uuid.to_string())
                            .into(),
                    ),
                ],
            ),
        );
        Ok(())
    }

    pub async fn restart_instance(
        &self,
        task: &TaskConfig,
        mode: RestartMode,
    ) -> Result<(), McsmError> {
        self.restart_instance_by(&task.mcsm_daemon_id, &task.mcsm_instance_uuid, mode)
            .await
    }

    /// Restart an instance by identifiers so scheduled restarts do not need a
    /// synthetic TaskConfig.
    pub async fn restart_instance_by(
        &self,
        daemon_id: &str,
        instance_uuid: &str,
        mode: RestartMode,
    ) -> Result<(), McsmError> {
        match mode {
            RestartMode::Restart => {
                self.emit(
                    "restart",
                    McsmEventKind::Started,
                    Text::new("step.mcsm.restart_call", &[]),
                );
                self.log(Level::INFO, Text::new("log.mcsm.restart_call", &[]));
                let result = self
                    .instance_action("restart", daemon_id, instance_uuid)
                    .await;
                match &result {
                    Ok(()) => self.emit(
                        "restart",
                        McsmEventKind::Finished,
                        Text::new("step.mcsm.restart_accepted", &[]),
                    ),
                    Err(error) => self.emit(
                        "restart",
                        McsmEventKind::Failed,
                        Text::new(
                            "step.mcsm.restart_failed",
                            &[("error", error.to_text().into())],
                        ),
                    ),
                }
                result
            }
            RestartMode::StopThenOpen => {
                self.emit(
                    "restart",
                    McsmEventKind::Started,
                    Text::new("step.mcsm.stop_then_open_call", &[]),
                );
                self.log(Level::INFO, Text::new("log.mcsm.stop_then_open_call", &[]));
                if let Err(error) = self.instance_action("stop", daemon_id, instance_uuid).await {
                    self.emit(
                        "restart",
                        McsmEventKind::Failed,
                        Text::new(
                            "step.mcsm.stop_failed",
                            &[("error", error.to_text().into())],
                        ),
                    );
                    return Err(error);
                }
                let deadline = tokio::time::Instant::now() + STOP_DEADLINE;
                loop {
                    match self.instance_status(daemon_id, instance_uuid).await {
                        Ok(Some(0)) => break,
                        Ok(_) => {}
                        Err(error) => {
                            self.log(
                                Level::WARN,
                                Text::new(
                                    "log.mcsm.instance_status_failed",
                                    &[("error", error.to_text().into())],
                                ),
                            );
                        }
                    }
                    if tokio::time::Instant::now() >= deadline {
                        // Leaving the instance stopped is worse than asking
                        // the panel to start it: the request is simply
                        // refused while the instance is still stopping.
                        self.emit(
                            "restart",
                            McsmEventKind::Info,
                            Text::new("step.mcsm.stop_timeout_open", &[]),
                        );
                        self.log(Level::WARN, Text::new("log.mcsm.stop_timeout_open", &[]));
                        let result = self.instance_action("open", daemon_id, instance_uuid).await;
                        return match result {
                            Ok(()) => Err(McsmError::StopTimeout),
                            Err(error) => Err(McsmError::File(Text::new(
                                "err.mcsm.stop_timeout_open_rejected",
                                &[("error", error.to_text().into())],
                            ))),
                        };
                    }
                    tokio::time::sleep(Duration::from_millis(1_500)).await;
                }
                self.log(
                    Level::INFO,
                    Text::new("log.mcsm.instance_stopped_open", &[]),
                );
                self.emit(
                    "restart",
                    McsmEventKind::Info,
                    Text::new("step.mcsm.instance_stopped_open", &[]),
                );
                let result = self.instance_action("open", daemon_id, instance_uuid).await;
                match &result {
                    Ok(()) => self.emit(
                        "restart",
                        McsmEventKind::Finished,
                        Text::new("step.mcsm.instance_reopened", &[]),
                    ),
                    Err(error) => self.emit(
                        "restart",
                        McsmEventKind::Failed,
                        Text::new(
                            "step.mcsm.open_failed",
                            &[("error", error.to_text().into())],
                        ),
                    ),
                }
                result
            }
        }
    }

    /// List all entries of one remote directory (paginated, max 100 per page).
    pub async fn list_directory(
        &self,
        daemon_id: &str,
        instance_uuid: &str,
        dir: &str,
    ) -> Result<Vec<FileEntry>, McsmError> {
        let mut entries = Vec::new();
        let mut page = 0_u64;
        loop {
            let page_string = page.to_string();
            let data: FileListData = self
                .request_json(
                    Method::GET,
                    "api/files/list",
                    &[
                        ("daemonId", daemon_id),
                        ("uuid", instance_uuid),
                        ("target", dir),
                        ("page", &page_string),
                        ("page_size", "100"),
                    ],
                    None,
                )
                .await?;
            let total = data.total;
            let count = data.items.len();
            entries.extend(data.items);
            if count == 0 || entries.len() as u64 >= total {
                break;
            }
            if page >= 200 {
                return Err(McsmError::File(Text::new(
                    "err.mcsm.directory_too_large",
                    &[],
                )));
            }
            page = page.saturating_add(1);
        }
        Ok(entries)
    }

    pub async fn delete_files(
        &self,
        daemon_id: &str,
        instance_uuid: &str,
        targets: &[String],
    ) -> Result<(), McsmError> {
        if targets.is_empty() {
            return Ok(());
        }
        let request = DeleteFilesRequest {
            targets: targets.to_vec(),
        };
        let _: Value = self
            .request_json(
                Method::DELETE,
                "api/files",
                &[("daemonId", daemon_id), ("uuid", instance_uuid)],
                Some(serde_json::to_value(request).map_err(McsmError::Decode)?),
            )
            .await?;
        Ok(())
    }
}

/// MCSM's file routes use per-operation cooldowns. All panel calls share a
/// single pacing gate inside this process so concurrent tasks cannot burst the
/// same endpoint at once.
static PANEL_GATE: LazyLock<tokio::sync::Mutex<Instant>> =
    LazyLock::new(|| tokio::sync::Mutex::new(Instant::now()));

async fn wait_for_panel_slot(interval: Duration) {
    let now = Instant::now();
    let slot = {
        let mut next = PANEL_GATE.lock().await;
        let slot = (*next).max(now);
        *next = slot + interval;
        slot
    };
    if slot > now {
        let wait = slot - now;
        tokio::time::sleep(wait).await;
    }
}

fn is_retryable_upload_error(error: &McsmError) -> bool {
    match error {
        McsmError::Upload { status, message } => {
            // The daemon answers every failure with HTTP 500, including
            // permanent ones such as a consumed passport or a refused path.
            if message.trim_start().starts_with("Access denied") {
                return false;
            }
            matches!(*status, 408 | 429 | 500 | 502 | 503 | 504)
        }
        McsmError::Network(error) => error.is_timeout() || error.is_connect() || error.is_request(),
        _ => false,
    }
}

fn upload_retry_delay(attempt: u32) -> Duration {
    let exponent = attempt.saturating_sub(1).min(3);
    Duration::from_millis(1_000_u64 << exponent)
}

fn cooldown_delay(error: &McsmError) -> Option<Duration> {
    let McsmError::Api { status, message } = error else {
        return None;
    };
    if *status != 500 && *status != 429 {
        return None;
    }
    // The raw panel text always survives in the Chinese rendering.
    let message = message.text();
    let lower = message.to_ascii_lowercase();
    if !message.contains("冷却") && !lower.contains("cooldown") && !message.contains("请稍后")
    {
        return None;
    }
    // Cap the panel-provided value so a bogus number can neither overflow
    // nor park the task for hours.
    let seconds = cooldown_seconds(message).unwrap_or(1).min(60);
    Some(Duration::from_millis(
        seconds.saturating_add(1).saturating_mul(1_000),
    ))
}

fn cooldown_seconds(message: &str) -> Option<u64> {
    let after = message.split('约').nth(1)?;
    let mut digits = String::new();
    let mut started = false;
    for character in after.chars() {
        if character.is_ascii_digit() {
            started = true;
            digits.push(character);
        } else if started {
            if character == '秒' {
                return digits.parse().ok();
            }
            if !character.is_whitespace() {
                return None;
            }
        }
    }
    None
}

fn step_for_operation(path: &str) -> &'static str {
    if path.starts_with("api/files/upload") {
        "credential"
    } else if path.starts_with("api/files/move") {
        "rename"
    } else if path.starts_with("api/files") {
        "cleanup"
    } else if path.contains("protected_instance") || path.starts_with("api/instance") {
        "restart"
    } else {
        "api"
    }
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn normalize_daemon_http_origin(raw: &str, fallback_scheme: &str) -> Result<String, McsmError> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(McsmError::MissingUploadAddress);
    }
    let lower = value.to_ascii_lowercase();
    let normalized = if lower.starts_with("wss://") {
        format!("https://{}", &value[6..])
    } else if lower.starts_with("ws://") {
        format!("http://{}", &value[5..])
    } else if lower.starts_with("https://") || lower.starts_with("http://") {
        value.to_string()
    } else {
        format!("{}://{}", fallback_scheme, value)
    };
    Ok(normalized)
}

fn sanitize_network_error(error: reqwest::Error) -> McsmError {
    // Strip the URL so a query-string API key can never leak into logs.
    McsmError::Network(error.without_url())
}

fn describe_payload(value: &Value) -> Text {
    match value {
        Value::String(text) => Text::raw(truncate(text, 300)),
        Value::Null => Text::new("err.mcsm.no_error_detail", &[]),
        other => Text::raw(truncate(&other.to_string(), 300)),
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let shortened: String = text.chars().take(max).collect();
    format!("{shortened}…")
}

fn safe_file_name(name: &str) -> Result<String, McsmError> {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    if last.is_empty() || last == "." || last == ".." {
        return Err(McsmError::Config(Text::new(
            "err.mcsm.asset_name_invalid",
            &[("name", name.to_string().into())],
        )));
    }
    let sanitized: String = last
        .chars()
        .map(|character| match character {
            '\0' | '/' | '\\' => '_',
            other => other,
        })
        .collect();
    Ok(sanitized)
}

pub(crate) fn join_posix(dir: &str, name: &str) -> String {
    if dir == "/" {
        format!("/{name}")
    } else {
        format!("{}/{}", dir.trim_end_matches('/'), name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> McsmConfig {
        McsmConfig {
            base_url: "https://panel.example.com".to_string(),
            api_key: "test-key".to_string(),
            timeout_secs: 60,
            restart_mode: RestartMode::Restart,
            daemon_scheme: Some("http".to_string()),
            accept_invalid_certs: false,
            api_min_interval_ms: 0,
            api_retry_attempts: 4,
            url_download_threshold_mb: 8,
            allowed_daemon_hosts: Vec::new(),
            cleanup_max_files: 5,
        }
    }

    #[test]
    fn directory_target_keeps_asset_name() {
        let task = TaskConfig {
            mcsm_target_path: "/plugins/".to_string(),
            ..TaskConfig::default()
        };
        match McsmClient::resolve_target(&task, "Example-1.2.jar") {
            Ok(target) => {
                assert_eq!(target.upload_dir, "/plugins");
                assert_eq!(target.uploaded_path, "/plugins/Example-1.2.jar");
                assert!(!target.needs_move);
            }
            Err(error) => assert!(false, "resolve failed: {error}"),
        }
    }

    #[test]
    fn file_target_is_renamed_after_upload() {
        let task = TaskConfig {
            mcsm_target_path: "/server.jar".to_string(),
            ..TaskConfig::default()
        };
        match McsmClient::resolve_target(&task, "lophine-42.jar") {
            Ok(target) => {
                assert_eq!(target.upload_dir, "/");
                assert_eq!(target.uploaded_path, "/lophine-42.jar");
                assert_eq!(target.final_path, "/server.jar");
                assert!(target.needs_move);
            }
            Err(error) => assert!(false, "resolve failed: {error}"),
        }
    }

    #[test]
    fn legacy_and_modern_passports_build_daemon_urls() {
        let Ok(client) = McsmClient::new(&test_config()) else {
            assert!(false, "test client construction failed");
            return;
        };
        let modern = UploadPassport {
            password: "abc123".to_string(),
            addr: Some("10.0.0.5:24444".to_string()),
            upload_address: None,
            remote_mappings: None,
        };
        match client.daemon_upload_url(&modern) {
            Ok(url) => {
                assert_eq!(url.path(), "/upload/abc123");
                assert_eq!(url.host_str(), Some("10.0.0.5"));
            }
            Err(error) => assert!(false, "modern URL failed: {error}"),
        }

        let legacy = UploadPassport {
            password: "secret".to_string(),
            addr: None,
            upload_address: Some("https://daemon.example.com/upload".to_string()),
            remote_mappings: None,
        };
        match client.daemon_upload_url(&legacy) {
            Ok(url) => assert_eq!(url.path(), "/upload/secret"),
            Err(error) => assert!(false, "legacy URL failed: {error}"),
        }

        let websocket_tls = UploadPassport {
            password: "wsspass".to_string(),
            addr: Some("wss://node.example.com:443".to_string()),
            upload_address: None,
            remote_mappings: None,
        };
        match client.daemon_upload_url(&websocket_tls) {
            Ok(url) => {
                assert_eq!(url.scheme(), "https");
                assert_eq!(url.host_str(), Some("node.example.com"));
                assert_eq!(url.port_or_known_default(), Some(443));
                assert_eq!(url.path(), "/upload/wsspass");
            }
            Err(error) => assert!(false, "wss URL failed: {error}"),
        }
    }

    #[tokio::test]
    async fn url_download_waits_for_daemon_task_completion() {
        use axum::{
            extract::State,
            routing::{get, post},
            Json, Router,
        };
        use serde_json::json;
        use std::sync::atomic::{AtomicUsize, Ordering};

        #[derive(Clone)]
        struct MockState {
            posts: Arc<AtomicUsize>,
            statuses: Arc<AtomicUsize>,
        }

        async fn start(State(state): State<MockState>, _body: axum::body::Bytes) -> Json<Value> {
            state.posts.fetch_add(1, Ordering::SeqCst);
            Json(json!({ "status": 200, "data": "task-1" }))
        }

        async fn status(State(state): State<MockState>) -> Json<Value> {
            let number = state.statuses.fetch_add(1, Ordering::SeqCst);
            let (current, task_status) = if number == 0 { (25, 0) } else { (100, 1) };
            Json(json!({
                "status": 200,
                "data": {
                    "downloadTasks": [{
                        "taskId": "task-1",
                        "path": "/plugins/url.jar",
                        "total": 100,
                        "current": current,
                        "status": task_status
                    }]
                }
            }))
        }

        let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
            Ok(listener) => listener,
            Err(error) => {
                assert!(false, "bind URL mock failed: {error}");
                return;
            }
        };
        let address = match listener.local_addr() {
            Ok(address) => address,
            Err(error) => {
                assert!(false, "mock address failed: {error}");
                return;
            }
        };
        let posts = Arc::new(AtomicUsize::new(0));
        let statuses = Arc::new(AtomicUsize::new(0));
        let state = MockState {
            posts: Arc::clone(&posts),
            statuses: Arc::clone(&statuses),
        };
        let app = Router::new()
            .route("/api/files/download_from_url", post(start))
            .route("/api/files/status", get(status))
            .with_state(state);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut config = test_config();
        config.base_url = format!("http://{address}");
        config.api_min_interval_ms = 0;
        let client = match McsmClient::new(&config) {
            Ok(client) => client,
            Err(error) => {
                assert!(false, "test client construction failed: {error}");
                return;
            }
        };
        let task = TaskConfig {
            mcsm_daemon_id: "daemon".to_string(),
            mcsm_instance_uuid: "instance".to_string(),
            ..TaskConfig::default()
        };
        let mut last = (0_u64, None);
        let result = client
            .download_from_url_and_wait(
                &task,
                "https://example.com/url.jar",
                "/plugins/url.jar",
                100,
                |current, total| last = (current, total),
            )
            .await;
        match result {
            Ok(bytes) => assert_eq!(bytes, 100),
            Err(error) => {
                assert!(false, "URL download should complete: {error}");
                return;
            }
        }
        assert_eq!(last, (100, Some(100)));
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        assert_eq!(statuses.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn classifies_retryable_upload_failures() {
        assert!(is_retryable_upload_error(&McsmError::Upload {
            status: 502,
            message: "piece at 8388608 failed on all targets".to_string(),
        }));
        assert!(is_retryable_upload_error(&McsmError::Upload {
            status: 504,
            message: "gateway timeout".to_string(),
        }));
        assert!(!is_retryable_upload_error(&McsmError::Upload {
            status: 403,
            message: "forbidden".to_string(),
        }));
        // The daemon reports permanent failures as HTTP 500 too.
        assert!(!is_retryable_upload_error(&McsmError::Upload {
            status: 500,
            message: "Access denied: No task found".to_string(),
        }));
        assert_eq!(upload_retry_delay(1), Duration::from_secs(1));
        assert_eq!(upload_retry_delay(3), Duration::from_secs(4));
        assert_eq!(
            cooldown_delay(&McsmError::Api {
                status: 500,
                message: Text::raw("此操作冷却中，约 99999999999 秒后可继续操作"),
            }),
            Some(Duration::from_secs(61))
        );
        assert_eq!(
            cooldown_delay(&McsmError::Api {
                status: 500,
                message: Text::raw("此操作冷却中，约 900 秒后可继续操作"),
            }),
            Some(Duration::from_secs(61))
        );
        let client = McsmClient::new(&test_config()).expect("client");
        assert_eq!(client.upload_timeout(1_000), Duration::from_secs(60));
        assert_eq!(
            client.upload_timeout(30 * 1024 * 1024),
            Duration::from_secs(300)
        );
        // Capped at 30 minutes.
        assert_eq!(
            client.upload_timeout(300 * 1024 * 1024),
            Duration::from_secs(1_800)
        );
    }

    #[tokio::test]
    async fn url_download_completes_when_the_daemon_forgets_the_task() {
        use axum::{
            extract::{Query, State},
            routing::{get, post},
            Json, Router,
        };
        use serde_json::json;
        use std::collections::HashMap;
        use std::sync::atomic::AtomicUsize;

        #[derive(Clone, Default)]
        struct MockState {
            statuses: Arc<AtomicUsize>,
            lists: Arc<AtomicUsize>,
        }

        async fn start() -> Json<Value> {
            Json(json!({ "status": 200, "data": "task-1" }))
        }

        // The task shows as running once, then the daemon removes it.
        async fn status(State(state): State<MockState>) -> Json<Value> {
            let tasks = if state.statuses.fetch_add(1, Ordering::SeqCst) == 0 {
                json!([{ "taskId": "task-1", "path": "/plugins/url.jar", "total": 100, "current": 40, "status": 0 }])
            } else {
                json!([])
            };
            Json(json!({ "status": 200, "data": { "downloadTasks": tasks } }))
        }

        async fn list(
            State(state): State<MockState>,
            Query(query): Query<HashMap<String, String>>,
        ) -> Json<Value> {
            state.lists.fetch_add(1, Ordering::SeqCst);
            assert_eq!(query.get("target").map(String::as_str), Some("/plugins"));
            Json(json!({
                "status": 200,
                "data": { "items": [
                    { "name": "url.jar", "type": 1, "size": 100 },
                    { "name": "other.jar", "type": 1, "size": 5 }
                ], "total": 2 }
            }))
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock");
        let address = listener.local_addr().expect("mock address");
        let state = MockState::default();
        let statuses = Arc::clone(&state.statuses);
        let lists = Arc::clone(&state.lists);
        let app = Router::new()
            .route("/api/files/download_from_url", post(start))
            .route("/api/files/status", get(status))
            .route("/api/files/list", get(list))
            .with_state(state);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut config = test_config();
        config.base_url = format!("http://{address}");
        config.api_min_interval_ms = 0;
        let client = McsmClient::new(&config).expect("client");
        let task = TaskConfig {
            mcsm_daemon_id: "daemon".to_string(),
            mcsm_instance_uuid: "instance".to_string(),
            ..TaskConfig::default()
        };
        let started = Instant::now();
        let result = client
            .download_from_url_and_wait(
                &task,
                "https://example.com/url.jar",
                "/plugins/url.jar",
                100,
                |_, _| {},
            )
            .await;
        assert_eq!(result.expect("disappearing task must complete"), 100);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(statuses.load(Ordering::SeqCst), 2);
        assert_eq!(lists.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn legacy_panels_get_the_api_key_as_a_query_parameter() {
        use axum::response::IntoResponse;
        use axum::{extract::State, routing::get, Json, Router};
        use serde_json::json;
        use std::collections::HashMap;
        use std::sync::Mutex;

        type Seen = Arc<Mutex<Vec<(bool, Option<String>)>>>;
        async fn instance(
            State(seen): State<Seen>,
            axum::extract::Query(query): axum::extract::Query<HashMap<String, String>>,
            headers: axum::http::HeaderMap,
        ) -> axum::response::Response {
            let in_header = headers.get("x-requested-api-key").is_some();
            seen.lock()
                .unwrap()
                .push((in_header, query.get("apikey").cloned()));
            if in_header {
                (axum::http::StatusCode::FORBIDDEN, Json(json!("forbidden"))).into_response()
            } else {
                Json(json!({ "status": 200, "data": { "instanceUuid": "x", "status": 0 } }))
                    .into_response()
            }
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock");
        let address = listener.local_addr().expect("mock address");
        let seen: Seen = Arc::default();
        let app = Router::new()
            .route("/api/instance", get(instance))
            .with_state(Arc::clone(&seen));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut config = test_config();
        config.base_url = format!("http://{address}");
        let client = McsmClient::new(&config).expect("client");
        let detail: InstanceDetail = client
            .request_json(Method::GET, "api/instance", &[], None)
            .await
            .expect("legacy fallback succeeds");
        assert_eq!(detail.status, Some(0));
        let calls = seen.lock().unwrap().clone();
        assert_eq!(
            calls,
            vec![(true, None), (false, Some("test-key".to_string()))]
        );
        // The second call goes straight to the legacy form.
        client
            .request_json::<InstanceDetail>(Method::GET, "api/instance", &[], None)
            .await
            .expect("legacy form is remembered");
        let calls = seen.lock().unwrap().clone();
        assert_eq!(calls.len(), 3);
        assert!(!calls[2].0);
    }

    #[tokio::test]
    async fn daemon_upload_retries_with_a_fresh_passport() {
        use axum::{
            extract::State,
            response::{IntoResponse, Response},
            routing::post,
            Json, Router,
        };
        use serde_json::json;
        use std::io::Write as _;
        use std::sync::atomic::{AtomicUsize, Ordering};

        #[derive(Clone)]
        struct MockState {
            addr: String,
            passports: Arc<AtomicUsize>,
            uploads: Arc<AtomicUsize>,
        }

        async fn passport(State(state): State<MockState>) -> Json<Value> {
            let number = state.passports.fetch_add(1, Ordering::SeqCst) + 1;
            Json(json!({
                "status": 200,
                "data": {
                    "password": format!("p{number}"),
                    "addr": format!("http://{}", state.addr)
                }
            }))
        }

        async fn upload(State(state): State<MockState>, _body: axum::body::Bytes) -> Response {
            let number = state.uploads.fetch_add(1, Ordering::SeqCst) + 1;
            if number == 1 {
                (
                    axum::http::StatusCode::BAD_GATEWAY,
                    "piece at 8388608 failed on all targets",
                )
                    .into_response()
            } else {
                Json(json!({ "status": 200 })).into_response()
            }
        }

        let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
            Ok(listener) => listener,
            Err(error) => {
                assert!(false, "bind upload mock failed: {error}");
                return;
            }
        };
        let address = match listener.local_addr() {
            Ok(address) => address,
            Err(error) => {
                assert!(false, "mock address failed: {error}");
                return;
            }
        };
        let state = MockState {
            addr: address.to_string(),
            passports: Arc::new(AtomicUsize::new(0)),
            uploads: Arc::new(AtomicUsize::new(0)),
        };
        let passport_count = Arc::clone(&state.passports);
        let upload_count = Arc::clone(&state.uploads);
        let app = Router::new()
            .route("/api/files/upload", post(passport))
            .route("/upload/{password}", post(upload))
            .with_state(state);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut config = test_config();
        config.base_url = format!("http://{address}");
        config.api_min_interval_ms = 0;
        config.api_retry_attempts = 3;
        let client = match McsmClient::new(&config) {
            Ok(client) => client,
            Err(error) => {
                assert!(false, "test client construction failed: {error}");
                return;
            }
        };
        let mut temp = match tempfile::NamedTempFile::new() {
            Ok(file) => file,
            Err(error) => {
                assert!(false, "temp file failed: {error}");
                return;
            }
        };
        if let Err(error) = temp.write_all(b"test artifact") {
            assert!(false, "temp write failed: {error}");
            return;
        }
        if let Err(error) = temp.flush() {
            assert!(false, "temp flush failed: {error}");
            return;
        }
        let task = TaskConfig {
            mcsm_daemon_id: "daemon".to_string(),
            mcsm_instance_uuid: "instance".to_string(),
            mcsm_target_path: "/plugins/".to_string(),
            ..TaskConfig::default()
        };
        let result = client
            .upload_and_place(&task, temp.path(), "retry-test.jar")
            .await;
        assert!(result.is_ok(), "upload retry should succeed: {result:?}");
        assert_eq!(passport_count.load(Ordering::SeqCst), 2);
        assert_eq!(upload_count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn cooldown_error_waits_until_operation_is_available() {
        let error = McsmError::Api {
            status: 500,
            message: Text::raw("api/files/move: 此操作冷却中，约 0 秒后可继续操作！"),
        };
        assert_eq!(cooldown_delay(&error), Some(Duration::from_secs(1)));
        assert_eq!(cooldown_seconds("约 3 秒后可继续操作"), Some(3));
    }

    #[tokio::test]
    async fn panel_request_retries_after_cooldown_response() {
        use axum::{extract::State, routing::put, Json, Router};
        use serde_json::json;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let attempts = Arc::new(AtomicUsize::new(0));
        let state = Arc::clone(&attempts);
        let app = Router::new()
            .route(
                "/api/files/move",
                put(|State(attempts): State<Arc<AtomicUsize>>| async move {
                    let attempt = attempts.fetch_add(1, Ordering::SeqCst);
                    if attempt == 0 {
                        Json(json!({
                            "status": 500,
                            "data": "api/files/move: 此操作冷却中，约 0 秒后可继续操作！"
                        }))
                    } else {
                        Json(json!({ "status": 200, "data": { "ok": true } }))
                    }
                }),
            )
            .with_state(state);
        let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
            Ok(listener) => listener,
            Err(error) => {
                assert!(false, "bind test listener failed: {error}");
                return;
            }
        };
        let address = match listener.local_addr() {
            Ok(address) => address,
            Err(error) => {
                assert!(false, "listener address failed: {error}");
                return;
            }
        };
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut config = test_config();
        config.base_url = format!("http://{address}");
        config.api_min_interval_ms = 0;
        let client = match McsmClient::new(&config) {
            Ok(client) => client,
            Err(error) => {
                assert!(false, "test client construction failed: {error}");
                return;
            }
        };
        let result = client
            .request_json::<Value>(
                Method::PUT,
                "api/files/move",
                &[],
                Some(json!({ "targets": [] })),
            )
            .await;
        assert!(result.is_ok(), "retry should succeed: {result:?}");
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
    }
}
