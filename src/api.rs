//! Axum JSON API and the SSE log stream.

use crate::auth::{session_id_from_headers, SessionLookup};
use crate::config::{Config, RestartMode, Role};
use crate::engine::Engine;
use crate::i18n::{L10n, Locale, Text};
use crate::logs::{now_ms, LogBus, LogEntry};
use crate::state::{AppState, ScheduledRestartView};
use anyhow::{Context, Result};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::Stream;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::convert::Infallible;
use std::fmt;
use std::path::Path as FsPath;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::broadcast;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/health", get(health))
        .route("/status", get(status))
        .route("/session", get(session_info).post(session_info))
        .route("/config", get(get_config).post(post_config))
        .route("/check-all", post(check_all))
        .route("/batch/update", post(batch_update))
        .route("/restarts", get(list_restarts).post(schedule_restart))
        .route("/restarts/{id}", delete(cancel_restart))
        .route("/tasks/{id}/check", post(check_task))
        .route("/tasks/{id}/update", post(update_task))
        .route("/logs/stream", get(log_stream))
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    code: &'static str,
    /// Text shown to the user, in the request language.
    message: String,
    /// Internal cause, written to the log for server errors instead of the
    /// generic text that is returned.
    detail: Option<String>,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: String) -> Self {
        Self {
            status,
            code,
            message,
            detail: None,
        }
    }

    fn tr(status: StatusCode, code: &'static str, l10n: &L10n, key: &str) -> Self {
        Self::new(status, code, l10n.tr(key))
    }

    fn trf(
        status: StatusCode,
        code: &'static str,
        l10n: &L10n,
        key: &str,
        params: &[(&str, &str)],
    ) -> Self {
        Self::new(status, code, l10n.trf(key, params))
    }

    fn bad_request(l10n: &L10n, key: &str) -> Self {
        Self::tr(StatusCode::BAD_REQUEST, "bad_request", l10n, key)
    }

    fn not_found(l10n: &L10n, key: &str) -> Self {
        Self::tr(StatusCode::NOT_FOUND, "not_found", l10n, key)
    }

    fn conflict(l10n: &L10n, key: &str) -> Self {
        Self::tr(StatusCode::CONFLICT, "conflict", l10n, key)
    }

    fn unauthorized(l10n: &L10n, key: &str) -> Self {
        Self::tr(StatusCode::UNAUTHORIZED, "sso_required", l10n, key)
    }

    /// A server error: the generic text goes to the browser, the detail to
    /// the log, so internal paths and causes are never leaked.
    fn internal(l10n: &L10n, detail: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "internal_error",
            message: l10n.tr("api.internal"),
            detail: Some(detail.into()),
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.detail {
            Some(detail) => write!(formatter, "{} ({}): {}", self.code, self.status, detail),
            None => write!(
                formatter,
                "{} ({}): {}",
                self.code, self.status, self.message
            ),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if self.status.is_server_error() {
            tracing::error!(
                "{}",
                format!(
                    "API 内部错误 ({}): {}",
                    self.code,
                    self.detail.as_deref().unwrap_or(&self.message)
                )
            );
            return (
                self.status,
                Json(json!({
                    "error": self.message,
                    "code": self.code,
                })),
            )
                .into_response();
        }
        (
            self.status,
            Json(json!({
                "error": self.message,
                "code": self.code,
            })),
        )
            .into_response()
    }
}

#[derive(Serialize)]
struct ActionResponse {
    accepted: bool,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    task_count: Option<usize>,
}

#[derive(Serialize)]
struct ConfigMeta {
    config_path: String,
    state_path: String,
    /// Fingerprint of the configuration as returned. The next write must
    /// send it back so a stale copy cannot overwrite a newer one.
    revision: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    restart_required_for: Vec<&'static str>,
}

#[derive(Serialize)]
struct ConfigResponse {
    config: Value,
    meta: ConfigMeta,
}

async fn health() -> Json<Value> {
    Json(json!({
        "status": "ok",
        "service": "MCSM-Auto-Deployer",
        "time": now_ms(),
    }))
}

async fn status(
    State(state): State<Arc<AppState>>,
    Locale(l10n): Locale,
) -> Json<crate::state::StatusResponse> {
    Json(state.build_status(&l10n))
}

/// The signed-in user and the session policy. The dashboard uses it to show
/// who is signed in and to time its activity pings.
#[derive(Serialize)]
struct SessionInfo {
    subject: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    display_name: Option<String>,
    role: Role,
    role_label: String,
    can_write: bool,
    can_configure: bool,
    expires_at: u64,
    /// Seconds without activity before the session ends; 0 when disabled.
    idle_timeout_seconds: u64,
    /// Server time at which the idle timeout ends, so the dashboard can warn
    /// before it happens. Absent when the timeout is disabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    idle_expires_at: Option<u64>,
    now: u64,
}

async fn session_info(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Locale(l10n): Locale,
) -> Result<Json<SessionInfo>, ApiError> {
    let config = state.config_snapshot();
    let idle_timeout_seconds = config.sso.idle_timeout_seconds;
    let Some(session_id) = session_id_from_headers(&headers) else {
        return Err(ApiError::unauthorized(&l10n, "api.sso_required"));
    };
    match state.auth.lookup(&session_id, idle_timeout_seconds) {
        SessionLookup::Active(session) => Ok(Json(SessionInfo {
            idle_expires_at: (idle_timeout_seconds > 0).then(|| {
                session
                    .last_active_at
                    .saturating_add(idle_timeout_seconds.saturating_mul(1_000))
            }),
            role_label: l10n.tr(session.role.i18n_key()),
            subject: session.subject,
            display_name: session.display_name,
            can_write: session.role.can_write(),
            can_configure: session.role.can_configure(),
            role: session.role,
            expires_at: session.expires_at,
            idle_timeout_seconds,
            now: now_ms(),
        })),
        SessionLookup::Idle => Err(ApiError::unauthorized(&l10n, "api.session_idle")),
        _ => Err(ApiError::unauthorized(&l10n, "api.sso_required")),
    }
}

async fn get_config(
    State(state): State<Arc<AppState>>,
    Locale(l10n): Locale,
) -> Result<Json<ConfigResponse>, ApiError> {
    let config = state.config_snapshot();
    build_config_response(&state, &config, &l10n).map(Json)
}

/// Shape of a configuration write. `revision` is optional for API clients;
/// the dashboard always sends the value it read with the configuration.
#[derive(Deserialize)]
struct ConfigPayload {
    #[serde(default)]
    revision: Option<String>,
    #[serde(flatten)]
    config: Config,
}

async fn post_config(
    State(state): State<Arc<AppState>>,
    Locale(l10n): Locale,
    Json(payload): Json<Value>,
) -> Result<Json<ConfigResponse>, ApiError> {
    // Every section has to be present: the request replaces the whole
    // configuration, and a partial body must never reset the rest to
    // defaults.
    for (section, is_object) in [
        ("server", true),
        ("mcsm", true),
        ("github", true),
        ("providers", true),
        ("sso", true),
        ("tasks", false),
    ] {
        let present = payload.get(section).is_some_and(|value| {
            if is_object {
                value.is_object()
            } else {
                value.is_array()
            }
        });
        if !present {
            return Err(ApiError::bad_request(&l10n, "api.config_incomplete"));
        }
    }
    let invalid = |error: String| {
        ApiError::trf(
            StatusCode::BAD_REQUEST,
            "bad_request",
            &l10n,
            "api.config_invalid",
            &[("error", &error)],
        )
    };
    let parsed: ConfigPayload =
        serde_json::from_value(payload).map_err(|error| invalid(error.to_string()))?;
    let ConfigPayload {
        revision,
        config: mut updated,
    } = parsed;

    let _guard = state.config_save_lock.lock().await;
    let old = state.config_snapshot();
    if let Some(revision) = revision.as_deref() {
        if revision != config_revision(&old) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "config_stale",
                l10n.tr("api.config_stale"),
            ));
        }
    }

    // Empty secret fields mean "keep the existing secret". The browser never
    // receives actual keys, so it cannot round-trip them accidentally.
    if updated.mcsm.api_key.trim().is_empty() {
        updated.mcsm.api_key = old.mcsm.api_key.clone();
    }
    if updated.github.token.trim().is_empty() {
        updated.github.token = old.github.token.clone();
    }
    if updated.providers.curseforge_api_key.trim().is_empty() {
        updated.providers.curseforge_api_key = old.providers.curseforge_api_key.clone();
    }
    if updated.sso.client_secret.trim().is_empty() {
        updated.sso.client_secret = old.sso.client_secret.clone();
    }
    updated.normalize();
    updated
        .validate(&l10n)
        .map_err(|error| invalid(format!("{error:#}")))?;

    let toml = updated
        .to_toml()
        .map_err(|error| ApiError::internal(&l10n, format!("无法序列化配置: {error}")))?;
    write_config_file(&state.config_path, toml.as_bytes())
        .await
        .map_err(|error| ApiError::internal(&l10n, format!("无法保存配置: {error:#}")))?;

    let restart_required_for = if updated.server.bind != old.server.bind {
        vec!["server.bind"]
    } else {
        Vec::new()
    };
    let task_count = updated.tasks.len();
    *state.config.write() = updated.clone();
    state.sync_runtime_with_config();
    state.notify_config_changed();
    state.logs.emit(
        tracing::Level::INFO,
        module_path!(),
        None,
        Text::new(
            "log.config.updated",
            &[
                ("tasks", task_count.to_string().into()),
                (
                    "interval",
                    updated.server.poll_interval_secs.to_string().into(),
                ),
            ],
        ),
    );

    let mut response = build_config_response(&state, &updated, &l10n)?;
    response.meta.restart_required_for = restart_required_for;
    Ok(Json(response))
}

/// The configuration as the browser may see it: secrets replaced by
/// "is set" flags.
fn masked_config_value(config: &Config) -> Result<Value, String> {
    let mut value = serde_json::to_value(config).map_err(|error| error.to_string())?;
    for (section, field) in [
        ("mcsm", "api_key"),
        ("github", "token"),
        ("providers", "curseforge_api_key"),
        ("sso", "client_secret"),
    ] {
        let Some(object) = value.get_mut(section).and_then(Value::as_object_mut) else {
            continue;
        };
        let configured = object
            .get(field)
            .and_then(Value::as_str)
            .is_some_and(|secret| !secret.trim().is_empty());
        object.insert(format!("{field}_set"), Value::Bool(configured));
        object.insert(field.to_string(), Value::String(String::new()));
    }
    Ok(value)
}

/// Short fingerprint of the masked configuration. Used for optimistic
/// concurrency between the editor and the stored file.
fn config_revision(config: &Config) -> String {
    let Ok(value) = masked_config_value(config) else {
        return String::new();
    };
    let json = value.to_string();
    let digest = Sha256::digest(json.as_bytes());
    digest
        .iter()
        .take(12)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn build_config_response(
    state: &AppState,
    config: &Config,
    l10n: &L10n,
) -> Result<ConfigResponse, ApiError> {
    let value = masked_config_value(config)
        .map_err(|error| ApiError::internal(l10n, format!("无法序列化配置: {error}")))?;
    Ok(ConfigResponse {
        config: value,
        meta: ConfigMeta {
            config_path: state.config_path.display().to_string(),
            state_path: state.state_path.display().to_string(),
            revision: config_revision(config),
            restart_required_for: Vec::new(),
        },
    })
}

async fn write_config_file(path: &FsPath, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent)
                .await
                .with_context(|| format!("无法创建配置目录 {}", parent.display()))?;
        }
    }
    let temp_path = path.with_extension("toml.tmp");
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options
        .open(&temp_path)
        .await
        .with_context(|| format!("无法创建临时配置 {}", temp_path.display()))?;
    file.write_all(bytes)
        .await
        .with_context(|| format!("无法写入临时配置 {}", temp_path.display()))?;
    file.sync_all().await.context("同步临时配置失败")?;
    replace_with_backup(&temp_path, path)
        .await
        .with_context(|| format!("无法替换配置文件 {}", path.display()))
}

async fn replace_with_backup(temp: &FsPath, target: &FsPath) -> Result<()> {
    let backup = target.with_extension("bak");
    if target.exists() {
        if backup.exists() {
            tokio::fs::remove_file(&backup)
                .await
                .with_context(|| format!("无法清理旧备份 {}", backup.display()))?;
        }
        tokio::fs::rename(target, &backup)
            .await
            .with_context(|| format!("无法备份 {}", target.display()))?;
    }
    if let Err(error) = tokio::fs::rename(temp, target).await {
        if backup.exists() {
            let _ = tokio::fs::rename(&backup, target).await;
        }
        return Err(error).with_context(|| format!("无法替换 {}", target.display()));
    }
    if backup.exists() {
        let _ = tokio::fs::remove_file(&backup).await;
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct BatchUpdateRequest {
    task_ids: Vec<String>,
    restart_at: u64,
    #[serde(default)]
    restart_mode: Option<RestartMode>,
}

/// The restart must lie far enough in the future to be scheduled, and not
/// so far that it outlives the retention of the queue.
fn restart_time_is_valid(restart_at: u64, now: u64) -> bool {
    restart_at >= now.saturating_add(5_000)
        && restart_at <= now.saturating_add(7 * 24 * 60 * 60 * 1_000)
}

async fn batch_update(
    State(state): State<Arc<AppState>>,
    Locale(l10n): Locale,
    Json(payload): Json<BatchUpdateRequest>,
) -> Result<Json<ActionResponse>, ApiError> {
    let mut seen = std::collections::HashSet::new();
    let task_ids: Vec<String> = payload
        .task_ids
        .into_iter()
        .filter(|id| !id.trim().is_empty() && seen.insert(id.clone()))
        .collect();
    if task_ids.is_empty() {
        return Err(ApiError::bad_request(&l10n, "api.batch.no_tasks"));
    }
    let mut valid = Vec::new();
    for id in &task_ids {
        match state.task_config(id) {
            Some(task) if task.enabled => valid.push(id.clone()),
            Some(_) => {
                return Err(ApiError::trf(
                    StatusCode::CONFLICT,
                    "conflict",
                    &l10n,
                    "api.batch.task_disabled",
                    &[("id", id)],
                ))
            }
            None => {
                return Err(ApiError::trf(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    &l10n,
                    "api.task_not_found",
                    &[("id", id)],
                ))
            }
        }
    }
    if !restart_time_is_valid(payload.restart_at, now_ms()) {
        return Err(ApiError::bad_request(&l10n, "api.restart_time_range"));
    }
    let mode = payload
        .restart_mode
        .unwrap_or(state.config_snapshot().mcsm.restart_mode);
    let engine = Engine::new(Arc::clone(&state));
    if !engine.spawn_batch(valid.clone(), Some(payload.restart_at), mode) {
        return Err(ApiError::conflict(&l10n, "api.batch_in_progress"));
    }
    Ok(Json(ActionResponse {
        accepted: true,
        message: l10n.trf("api.batch_started", &[("n", &valid.len().to_string())]),
        task_id: None,
        task_count: Some(valid.len()),
    }))
}

#[derive(Debug, Deserialize)]
struct ScheduleRestartRequest {
    daemon_id: String,
    instance_uuid: String,
    #[serde(default)]
    instance_label: Option<String>,
    restart_at: u64,
    #[serde(default)]
    restart_mode: Option<RestartMode>,
    #[serde(default)]
    task_ids: Vec<String>,
}

async fn list_restarts(
    State(state): State<Arc<AppState>>,
    Locale(l10n): Locale,
) -> Json<Vec<ScheduledRestartView>> {
    Json(
        state
            .restarts_snapshot()
            .iter()
            .map(|restart| restart.view(&l10n))
            .collect(),
    )
}

async fn schedule_restart(
    State(state): State<Arc<AppState>>,
    Locale(l10n): Locale,
    Json(payload): Json<ScheduleRestartRequest>,
) -> Result<Json<ScheduledRestartView>, ApiError> {
    if payload.daemon_id.trim().is_empty() || payload.instance_uuid.trim().is_empty() {
        return Err(ApiError::bad_request(&l10n, "api.restart_missing_ids"));
    }
    let config = state.config_snapshot();
    let mode = payload.restart_mode.unwrap_or(config.mcsm.restart_mode);
    let belongs_to_task = config.tasks.iter().any(|task| {
        task.mcsm_daemon_id == payload.daemon_id && task.mcsm_instance_uuid == payload.instance_uuid
    });
    if !belongs_to_task {
        return Err(ApiError::bad_request(&l10n, "api.restart_not_in_config"));
    }
    if !restart_time_is_valid(payload.restart_at, now_ms()) {
        return Err(ApiError::bad_request(&l10n, "api.restart_time_range"));
    }
    let mut task_names = Vec::new();
    for id in &payload.task_ids {
        if let Some(task) = state.task_config(id) {
            task_names.push(task.name);
        }
    }
    let restart = state
        .schedule_restart(
            &payload.daemon_id,
            &payload.instance_uuid,
            payload.instance_label.as_deref().unwrap_or_default(),
            payload.restart_at,
            mode,
            payload.task_ids,
            task_names,
        )
        .map_err(|error| {
            ApiError::trf(
                StatusCode::BAD_REQUEST,
                "bad_request",
                &l10n,
                "api.config_invalid",
                &[("error", &format!("{error:#}"))],
            )
        })?;
    state
        .persist()
        .await
        .map_err(|error| ApiError::internal(&l10n, format!("保存重启计划失败: {error:#}")))?;
    state.logs.emit(
        tracing::Level::INFO,
        module_path!(),
        None,
        Text::new(
            "log.restart.scheduled",
            &[
                ("restart_id", restart.id.clone().into()),
                ("instance", restart.instance_uuid.clone().into()),
            ],
        ),
    );
    Ok(Json(restart.view(&l10n)))
}

async fn cancel_restart(
    State(state): State<Arc<AppState>>,
    Locale(l10n): Locale,
    Path(id): Path<String>,
) -> Result<Json<ActionResponse>, ApiError> {
    if !state.cancel_restart(&id) {
        return Err(ApiError::not_found(&l10n, "api.restart_not_found"));
    }
    state
        .persist()
        .await
        .map_err(|error| ApiError::internal(&l10n, format!("保存重启计划失败: {error:#}")))?;
    state.logs.emit(
        tracing::Level::INFO,
        module_path!(),
        None,
        Text::new(
            "log.restart.cancelled",
            &[("restart_id", id.clone().into())],
        ),
    );
    Ok(Json(ActionResponse {
        accepted: true,
        message: l10n.tr("batch.cancelled"),
        task_id: None,
        task_count: None,
    }))
}

/// A manual check or deployment of one task: it must exist, be enabled and
/// be idle.
fn runnable_task(
    state: &AppState,
    l10n: &L10n,
    id: &str,
) -> Result<crate::config::TaskConfig, ApiError> {
    let task = state
        .task_config(id)
        .ok_or_else(|| ApiError::not_found(l10n, "api.task_not_found_short"))?;
    if !task.enabled {
        return Err(ApiError::conflict(l10n, "api.task_disabled_short"));
    }
    if state.is_task_busy(id) {
        return Err(ApiError::conflict(l10n, "api.task_busy"));
    }
    Ok(task)
}

async fn check_task(
    State(state): State<Arc<AppState>>,
    Locale(l10n): Locale,
    Path(id): Path<String>,
) -> Result<Json<ActionResponse>, ApiError> {
    let task = runnable_task(&state, &l10n, &id)?;
    Engine::new(Arc::clone(&state)).spawn_task(id.clone(), false);
    Ok(Json(ActionResponse {
        accepted: true,
        message: l10n.trf("api.check_started", &[("name", &task.name)]),
        task_id: Some(id),
        task_count: None,
    }))
}

async fn update_task(
    State(state): State<Arc<AppState>>,
    Locale(l10n): Locale,
    Path(id): Path<String>,
) -> Result<Json<ActionResponse>, ApiError> {
    let task = runnable_task(&state, &l10n, &id)?;
    Engine::new(Arc::clone(&state)).spawn_task(id.clone(), true);
    Ok(Json(ActionResponse {
        accepted: true,
        message: l10n.trf("api.deploy_started", &[("name", &task.name)]),
        task_id: Some(id),
        task_count: None,
    }))
}

async fn check_all(
    State(state): State<Arc<AppState>>,
    Locale(l10n): Locale,
) -> Result<Json<ActionResponse>, ApiError> {
    let engine = Engine::new(Arc::clone(&state));
    if !engine.spawn_check_all() {
        return Err(ApiError::conflict(&l10n, "api.check_all_in_progress"));
    }
    let task_count = state
        .config_snapshot()
        .tasks
        .iter()
        .filter(|task| task.enabled)
        .count();
    Ok(Json(ActionResponse {
        accepted: true,
        message: l10n.trf("api.check_all_started", &[("n", &task_count.to_string())]),
        task_id: None,
        task_count: Some(task_count),
    }))
}

async fn log_stream(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Locale(l10n): Locale,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    // The middleware already validated the session; remember it so the stream
    // can be closed when the session later expires or times out.
    let session_id = session_id_from_headers(&headers);
    let mut receiver = state.logs.subscribe();
    let history = state.logs.snapshot();
    let newest_seq = history.last().map(|entry| entry.seq).unwrap_or(0);
    let stream = async_stream::stream! {
        for entry in history {
            if let Some(event) = log_event(&entry, &l10n, &state.logs) {
                yield Ok(event);
            }
        }
        let mut ticker = tokio::time::interval(Duration::from_secs(15));
        loop {
            tokio::select! {
                received = receiver.recv() => match received {
                    Ok(entry) if entry.seq > newest_seq => {
                        if let Some(event) = log_event(&entry, &l10n, &state.logs) {
                            yield Ok(event);
                        }
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        let entry = LogEntry::structured(
                            tracing::Level::WARN,
                            "mcsm_auto_deployer::logs",
                            None,
                            Text::new(
                                "log.stream.lagged",
                                &[("skipped", skipped.to_string().into())],
                            ),
                        );
                        if let Some(event) = log_event(&entry, &l10n, &state.logs) {
                            yield Ok(event);
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                _ = ticker.tick() => {
                    let alive = session_id.as_deref().is_some_and(|id| {
                        let idle = state.config_snapshot().sso.idle_timeout_seconds;
                        matches!(state.auth.lookup(id, idle), SessionLookup::Active(_))
                    });
                    if !alive {
                        break;
                    }
                },
                // Without this an open dashboard tab would keep the process
                // alive forever after SIGTERM: the stream never ends by itself.
                _ = state.wait_for_shutdown() => break,
            }
        }
    };
    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    )
}

fn log_event(entry: &LogEntry, l10n: &L10n, logs: &LogBus) -> Option<Event> {
    let mut payload = entry.clone();
    payload.localize(l10n);
    match Event::default().json_data(&payload) {
        Ok(event) => Some(event),
        Err(error) => {
            logs.emit(
                tracing::Level::WARN,
                module_path!(),
                None,
                Text::new(
                    "log.api.sse_serialize_failed",
                    &[("error", error.to_string().into())],
                ),
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn secrets_are_masked_in_config_payload() {
        let mut config = Config::default();
        config.mcsm.api_key = "panel-secret".to_string();
        config.github.token = String::new();
        let value = masked_config_value(&config).expect("masked value");
        let serialized = value.to_string();
        assert!(
            !serialized.contains("panel-secret"),
            "secret leaked: {serialized}"
        );
        assert_eq!(value["mcsm"]["api_key_set"], Value::Bool(true));
        assert_eq!(value["mcsm"]["api_key"], Value::String(String::new()));
        assert_eq!(value["github"]["token_set"], Value::Bool(false));
    }

    #[test]
    fn config_revision_tracks_changes() {
        let mut config = Config::default();
        let first = config_revision(&config);
        assert_eq!(first.len(), 24);
        assert_eq!(config_revision(&config), first);
        config.server.poll_interval_secs = 900;
        assert_ne!(config_revision(&config), first);
        let before = config_revision(&config);
        config.mcsm.api_key = "another-secret".to_string();
        assert_ne!(config_revision(&config), before);
    }

    #[test]
    fn restart_times_must_be_scheduled_soon_but_not_too_far_ahead() {
        let now = 1_000_000;
        assert!(!restart_time_is_valid(now + 4_999, now));
        assert!(restart_time_is_valid(now + 5_000, now));
        assert!(restart_time_is_valid(now + 7 * 24 * 60 * 60 * 1_000, now));
        assert!(!restart_time_is_valid(
            now + 7 * 24 * 60 * 60 * 1_000 + 1,
            now
        ));
    }
}
