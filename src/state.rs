//! Shared application state. All API handlers and background jobs receive an
//! Arc<AppState>; mutable sections are protected by RwLocks.

use crate::auth::AuthState;
use crate::config::{Config, RestartMode, TaskConfig};
use crate::i18n::{L10n, Text};
use crate::logs::{now_ms, LogBus};
use crate::sources::SourceManager;
use anyhow::{Context, Result};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::io::AsyncWriteExt;
use tokio::sync::{watch, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TaskPhase {
    #[default]
    Idle,
    Checking,
    Downloading,
    Verifying,
    Cleaning,
    UrlDownloading,
    Uploading,
    Restarting,
    UpToDate,
    UpdateAvailable,
    Success,
    Error,
    Disabled,
}

impl TaskPhase {
    pub fn is_busy(self) -> bool {
        matches!(
            self,
            Self::Checking
                | Self::Downloading
                | Self::Verifying
                | Self::Cleaning
                | Self::UrlDownloading
                | Self::Uploading
                | Self::Restarting
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DownloadProgress {
    pub downloaded: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    pub percent: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TaskStepStatus {
    #[default]
    Pending,
    Active,
    Done,
    Failed,
    Skipped,
}

#[derive(Debug, Clone)]
pub struct TaskStep {
    pub key: String,
    pub label: String,
    pub status: TaskStepStatus,
    pub detail: Option<Text>,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    pub attempts: u32,
}

impl TaskStep {
    fn new(key: &str, label: &str) -> Self {
        Self {
            key: key.to_string(),
            label: label.to_string(),
            status: TaskStepStatus::Pending,
            detail: None,
            started_at: None,
            finished_at: None,
            attempts: 0,
        }
    }
}

/// Serialisable form of a step with its detail rendered for one request.
#[derive(Debug, Clone, Serialize)]
pub struct TaskStepView {
    pub key: String,
    pub label: String,
    pub status: TaskStepStatus,
    pub detail: Option<String>,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    pub attempts: u32,
}

#[derive(Debug, Clone, Default)]
pub struct TaskRuntime {
    pub phase: TaskPhase,
    pub current_version: Option<String>,
    /// Provider-side identity of the deployed file (see `ResolvedArtifact`).
    pub version_key: Option<String>,
    pub deployed_asset: Option<String>,
    pub deployed_remote_path: Option<String>,
    pub latest_version: Option<String>,
    pub latest_asset: Option<String>,
    pub latest_release_name: Option<String>,
    pub latest_release_url: Option<String>,
    pub latest_published_at: Option<String>,
    pub update_available: bool,
    pub last_checked_at: Option<u64>,
    pub last_updated_at: Option<u64>,
    pub last_error: Option<Text>,
    pub progress: Option<DownloadProgress>,
    pub rate_limit_remaining: Option<u64>,
    pub used_cache: bool,
    pub sha256: Option<String>,
    /// Set when a batch deployment intentionally deferred the instance restart.
    pub restart_deferred: bool,
    /// Text for the currently executing sub-operation.
    pub current_detail: Option<Text>,
    /// Number of MCSM cooldown retries seen during the current deployment.
    pub retry_count: u32,
    /// Internal deployment timeline shown by the task process dialog.
    pub steps: Vec<TaskStep>,
}

/// Serialisable form of a task runtime with the localisable texts rendered in
/// the language of the request that asked for the status.
#[derive(Debug, Clone, Serialize)]
pub struct TaskRuntimeView {
    pub phase: TaskPhase,
    pub current_version: Option<String>,
    pub version_key: Option<String>,
    pub deployed_asset: Option<String>,
    pub deployed_remote_path: Option<String>,
    pub latest_version: Option<String>,
    pub latest_asset: Option<String>,
    pub latest_release_name: Option<String>,
    pub latest_release_url: Option<String>,
    pub latest_published_at: Option<String>,
    pub update_available: bool,
    pub last_checked_at: Option<u64>,
    pub last_updated_at: Option<u64>,
    pub last_error: Option<String>,
    pub progress: Option<DownloadProgress>,
    pub rate_limit_remaining: Option<u64>,
    pub used_cache: bool,
    pub sha256: Option<String>,
    pub restart_deferred: bool,
    pub current_detail: Option<String>,
    pub retry_count: u32,
    pub steps: Vec<TaskStepView>,
}

impl TaskRuntime {
    pub fn view(&self, l10n: &L10n) -> TaskRuntimeView {
        TaskRuntimeView {
            phase: self.phase,
            current_version: self.current_version.clone(),
            version_key: self.version_key.clone(),
            deployed_asset: self.deployed_asset.clone(),
            deployed_remote_path: self.deployed_remote_path.clone(),
            latest_version: self.latest_version.clone(),
            latest_asset: self.latest_asset.clone(),
            latest_release_name: self.latest_release_name.clone(),
            latest_release_url: self.latest_release_url.clone(),
            latest_published_at: self.latest_published_at.clone(),
            update_available: self.update_available,
            last_checked_at: self.last_checked_at,
            last_updated_at: self.last_updated_at,
            last_error: self.last_error.as_ref().map(|text| text.render(l10n)),
            progress: self.progress.clone(),
            rate_limit_remaining: self.rate_limit_remaining,
            used_cache: self.used_cache,
            sha256: self.sha256.clone(),
            restart_deferred: self.restart_deferred,
            current_detail: self.current_detail.as_ref().map(|text| text.render(l10n)),
            retry_count: self.retry_count,
            steps: self
                .steps
                .iter()
                .map(|step| TaskStepView {
                    key: step.key.clone(),
                    label: step.label.clone(),
                    status: step.status,
                    detail: step.detail.as_ref().map(|text| text.render(l10n)),
                    started_at: step.started_at,
                    finished_at: step.finished_at,
                    attempts: step.attempts,
                })
                .collect(),
        }
    }
}

impl TaskRuntime {
    /// Reset the timeline at the beginning of a deployment.
    pub fn prepare_steps(&mut self) {
        self.steps = vec![
            TaskStep::new("check", "检查来源"),
            TaskStep::new("download", "下载资产"),
            TaskStep::new("verify", "SHA-256 校验"),
            TaskStep::new("cleanup", "清理旧版"),
            TaskStep::new("url_download", "Daemon URL 下载"),
            TaskStep::new("credential", "申请上传凭证"),
            TaskStep::new("daemon_upload", "直传 Daemon"),
            TaskStep::new("rename", "重命名文件"),
            TaskStep::new("restart", "重启实例"),
        ];
        self.current_detail = Some(Text::new("step.prepare", &[]));
        self.retry_count = 0;
    }

    pub fn start_step(&mut self, key: &str, detail: impl Into<Text>) {
        let detail = detail.into();
        self.current_detail = Some(detail.clone());
        if let Some(step) = self.steps.iter_mut().find(|step| step.key == key) {
            if step.status != TaskStepStatus::Skipped {
                step.status = TaskStepStatus::Active;
                if step.started_at.is_none() {
                    step.started_at = Some(now_ms());
                }
            }
            step.detail = Some(detail);
        }
    }

    pub fn finish_step(&mut self, key: &str, detail: impl Into<Text>) {
        let detail = detail.into();
        self.current_detail = Some(detail.clone());
        if let Some(step) = self.steps.iter_mut().find(|step| step.key == key) {
            step.status = TaskStepStatus::Done;
            if step.started_at.is_none() {
                step.started_at = Some(now_ms());
            }
            step.finished_at = Some(now_ms());
            step.detail = Some(detail);
        }
    }

    pub fn fail_step(&mut self, key: &str, detail: impl Into<Text>) {
        let detail = detail.into();
        self.current_detail = Some(detail.clone());
        if let Some(step) = self.steps.iter_mut().find(|step| step.key == key) {
            step.status = TaskStepStatus::Failed;
            if step.started_at.is_none() {
                step.started_at = Some(now_ms());
            }
            step.finished_at = Some(now_ms());
            step.detail = Some(detail);
        }
    }

    pub fn skip_step(&mut self, key: &str, detail: impl Into<Text>) {
        let detail = detail.into();
        self.current_detail = Some(detail.clone());
        if let Some(step) = self.steps.iter_mut().find(|step| step.key == key) {
            step.status = TaskStepStatus::Skipped;
            step.finished_at = Some(now_ms());
            step.detail = Some(detail);
        }
    }

    pub fn retry_step(&mut self, key: &str, detail: impl Into<Text>, attempt: u32) {
        let detail = detail.into();
        self.current_detail = Some(detail.clone());
        self.retry_count = self.retry_count.saturating_add(1);
        if let Some(step) = self.steps.iter_mut().find(|step| step.key == key) {
            if step.status == TaskStepStatus::Pending {
                step.status = TaskStepStatus::Active;
                step.started_at = Some(now_ms());
            }
            step.attempts = step.attempts.max(attempt);
            step.detail = Some(detail);
        }
    }

    /// Mark whichever step is currently active as failed. Used by the outer
    /// error handler so a failure is always visible in the process timeline.
    pub fn fail_active_step(&mut self, detail: impl Into<Text>) {
        let detail = detail.into();
        self.current_detail = Some(detail.clone());
        if let Some(step) = self
            .steps
            .iter_mut()
            .find(|step| step.status == TaskStepStatus::Active)
        {
            step.status = TaskStepStatus::Failed;
            step.finished_at = Some(now_ms());
            step.detail = Some(detail);
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskView {
    pub id: String,
    pub name: String,
    pub category: String,
    pub enabled: bool,
    pub source_type: String,
    pub source: String,
    pub asset_regex: String,
    pub game_versions: Vec<String>,
    pub loaders: Vec<String>,
    pub cleanup_old: bool,
    pub cleanup_regex: String,
    pub mcsm_daemon_id: String,
    pub mcsm_instance_uuid: String,
    pub mcsm_target_path: String,
    pub restart: bool,
    #[serde(flatten)]
    pub runtime: TaskRuntimeView,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScheduledRestartStatus {
    #[default]
    Pending,
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledRestart {
    pub id: String,
    pub daemon_id: String,
    pub instance_uuid: String,
    pub instance_label: String,
    pub restart_at: u64,
    pub restart_mode: RestartMode,
    pub created_at: u64,
    pub status: ScheduledRestartStatus,
    #[serde(default)]
    pub task_ids: Vec<String>,
    #[serde(default)]
    pub task_names: Vec<String>,
    #[serde(default)]
    pub last_error: Option<Text>,
    #[serde(default)]
    pub executed_at: Option<u64>,
}

impl ScheduledRestart {
    pub fn view(&self, l10n: &L10n) -> ScheduledRestartView {
        ScheduledRestartView {
            id: self.id.clone(),
            daemon_id: self.daemon_id.clone(),
            instance_uuid: self.instance_uuid.clone(),
            instance_label: self.instance_label.clone(),
            restart_at: self.restart_at,
            restart_mode: self.restart_mode,
            created_at: self.created_at,
            status: self.status,
            task_ids: self.task_ids.clone(),
            task_names: self.task_names.clone(),
            last_error: self.last_error.as_ref().map(|text| text.render(l10n)),
            executed_at: self.executed_at,
        }
    }
}

/// Serialisable form of a scheduled restart with its error rendered for one
/// request.
#[derive(Debug, Clone, Serialize)]
pub struct ScheduledRestartView {
    pub id: String,
    pub daemon_id: String,
    pub instance_uuid: String,
    pub instance_label: String,
    pub restart_at: u64,
    pub restart_mode: RestartMode,
    pub created_at: u64,
    pub status: ScheduledRestartStatus,
    pub task_ids: Vec<String>,
    pub task_names: Vec<String>,
    pub last_error: Option<String>,
    pub executed_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SystemStatus {
    pub version: &'static str,
    pub started_at: u64,
    pub uptime_secs: u64,
    pub now: u64,
    pub poll_interval_secs: u64,
    pub next_check_at: Option<u64>,
    pub last_check_at: Option<u64>,
    pub checking_all: bool,
    pub batch_active: bool,
    pub scheduled_restart_count: usize,
    pub task_count: usize,
    pub enabled_count: usize,
    pub update_count: usize,
    pub busy_count: usize,
    pub mcsm_configured: bool,
    pub github_authenticated: bool,
    pub config_path: String,
    pub state_path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatusResponse {
    pub system: SystemStatus,
    pub tasks: Vec<TaskView>,
    pub scheduled_restarts: Vec<ScheduledRestartView>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedState {
    #[serde(default)]
    tasks: HashMap<String, PersistedTask>,
    #[serde(default)]
    restarts: Vec<ScheduledRestart>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedTask {
    current_version: Option<String>,
    #[serde(default)]
    version_key: Option<String>,
    deployed_asset: Option<String>,
    #[serde(default)]
    deployed_remote_path: Option<String>,
    updated_at: Option<u64>,
    #[serde(default)]
    sha256: Option<String>,
}

pub struct AppState {
    pub config: RwLock<Config>,
    pub runtime: RwLock<HashMap<String, TaskRuntime>>,
    pub config_path: PathBuf,
    pub state_path: PathBuf,
    pub logs: Arc<LogBus>,
    pub auth: AuthState,
    pub sources: SourceManager,
    pub started_at: Instant,
    pub started_at_ms: u64,
    pub next_check_at: RwLock<Option<u64>>,
    pub last_check_at: RwLock<Option<u64>>,
    pub check_all_active: AtomicBool,
    pub batch_active: AtomicBool,
    pub scheduled_restarts: RwLock<Vec<ScheduledRestart>>,
    restart_sequence: AtomicU64,
    config_changed: watch::Sender<u64>,
    shutdown: watch::Sender<bool>,
    pub config_save_lock: Mutex<()>,
    state_save_lock: Mutex<()>,
    task_locks: parking_lot::Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

/// A scheduled restart whose time passed more than this long ago while the
/// process was down is expired instead of being executed late.
const MISSED_RESTART_GRACE_MS: u64 = 10 * 60 * 1_000;

impl AppState {
    pub fn new(config: Config, config_path: PathBuf, logs: Arc<LogBus>) -> Result<Arc<Self>> {
        let state_path = PathBuf::from(&config.server.state_file);
        if let Some(parent) = state_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("无法创建状态文件目录 {}", parent.display()))?;
            }
        }
        let persisted = load_persisted(&state_path, &logs);
        let runtime = build_runtime_map(&config, &persisted);
        let scheduled_restarts = build_restart_list(&persisted);
        let (config_changed, _) = watch::channel(0_u64);
        let (shutdown, _) = watch::channel(false);
        let sources = SourceManager::new(Arc::clone(&logs)).context("无法初始化内容平台客户端")?;
        let now = now_ms();
        Ok(Arc::new(Self {
            config: RwLock::new(config),
            runtime: RwLock::new(runtime),
            config_path,
            state_path,
            logs,
            auth: AuthState::default(),
            sources,
            started_at: Instant::now(),
            started_at_ms: now,
            next_check_at: RwLock::new(None),
            last_check_at: RwLock::new(None),
            check_all_active: AtomicBool::new(false),
            batch_active: AtomicBool::new(false),
            scheduled_restarts: RwLock::new(scheduled_restarts),
            restart_sequence: AtomicU64::new(1),
            config_changed,
            shutdown,
            config_save_lock: Mutex::new(()),
            state_save_lock: Mutex::new(()),
            task_locks: parking_lot::Mutex::new(HashMap::new()),
        }))
    }

    pub fn config_snapshot(&self) -> Config {
        self.config.read().clone()
    }

    /// Asks every background loop and stream to end; completes immediately
    /// again once it has been triggered.
    pub fn begin_shutdown(&self) {
        let _ = self.shutdown.send(true);
    }

    pub async fn wait_for_shutdown(&self) {
        let mut receiver = self.shutdown.subscribe();
        let _ = receiver.wait_for(|stopped| *stopped).await;
    }

    pub fn task_config(&self, id: &str) -> Option<TaskConfig> {
        self.config
            .read()
            .tasks
            .iter()
            .find(|task| task.id == id)
            .cloned()
    }

    pub fn task_lock(&self, id: &str) -> Arc<Mutex<()>> {
        let mut locks = self.task_locks.lock();
        locks
            .entry(id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn update_runtime<F>(&self, id: &str, update: F)
    where
        F: FnOnce(&mut TaskRuntime),
    {
        let mut runtimes = self.runtime.write();
        let runtime = runtimes.entry(id.to_string()).or_default();
        update(runtime);
    }

    pub fn runtime_snapshot(&self, id: &str) -> Option<TaskRuntime> {
        self.runtime.read().get(id).cloned()
    }

    pub fn is_task_busy(&self, id: &str) -> bool {
        self.runtime
            .read()
            .get(id)
            .map(|runtime| runtime.phase.is_busy())
            .unwrap_or(false)
    }

    /// Number of tasks currently in a deployment or check.
    pub fn busy_task_count(&self) -> usize {
        self.runtime
            .read()
            .values()
            .filter(|runtime| runtime.phase.is_busy())
            .count()
    }

    pub fn config_changed(&self) -> watch::Receiver<u64> {
        self.config_changed.subscribe()
    }

    pub fn notify_config_changed(&self) {
        let _ = self.config_changed.send(now_ms());
    }

    /// Add runtimes for new tasks and drop removed ones, preserving deployment
    /// history across hot reloads.
    pub fn sync_runtime_with_config(&self) {
        let config = self.config.read().clone();
        let mut runtimes = self.runtime.write();
        let mut seen = std::collections::HashSet::new();
        for task in &config.tasks {
            seen.insert(task.id.clone());
            let runtime = runtimes.entry(task.id.clone()).or_default();
            if !task.enabled && !runtime.phase.is_busy() {
                runtime.phase = TaskPhase::Disabled;
            } else if task.enabled && runtime.phase == TaskPhase::Disabled {
                runtime.phase = TaskPhase::Idle;
            }
        }
        runtimes.retain(|id, _| seen.contains(id));
    }

    pub fn build_status(&self, l10n: &L10n) -> StatusResponse {
        let config = self.config.read();
        let runtimes = self.runtime.read();
        let now = now_ms();
        let mut tasks = Vec::with_capacity(config.tasks.len());
        let mut update_count = 0_usize;
        let mut enabled_count = 0_usize;
        let mut busy_count = 0_usize;

        for task in &config.tasks {
            let runtime = runtimes.get(&task.id).cloned().unwrap_or_default();
            if task.enabled {
                enabled_count = enabled_count.saturating_add(1);
            }
            if runtime.update_available && task.enabled {
                update_count = update_count.saturating_add(1);
            }
            if runtime.phase.is_busy() {
                busy_count = busy_count.saturating_add(1);
            }
            let category = task.effective_category();
            tasks.push(TaskView {
                id: task.id.clone(),
                name: task.name.clone(),
                category: category.as_str().to_string(),
                enabled: task.enabled,
                source_type: task.source_type.as_str().to_string(),
                source: task.source_id().to_string(),
                asset_regex: task.asset_regex.clone(),
                game_versions: task.game_versions.clone(),
                loaders: task.loaders.clone(),
                cleanup_old: task.cleanup_old,
                cleanup_regex: task.cleanup_regex.clone(),
                mcsm_daemon_id: task.mcsm_daemon_id.clone(),
                mcsm_instance_uuid: task.mcsm_instance_uuid.clone(),
                mcsm_target_path: task.mcsm_target_path.clone(),
                restart: task.restart,
                runtime: runtime.view(l10n),
            });
        }

        let scheduled = self.scheduled_restarts.read().clone();
        let scheduled_restart_count = scheduled
            .iter()
            .filter(|restart| restart.status == ScheduledRestartStatus::Pending)
            .count();
        let status = SystemStatus {
            version: env!("CARGO_PKG_VERSION"),
            started_at: self.started_at_ms,
            uptime_secs: self.started_at.elapsed().as_secs(),
            now,
            poll_interval_secs: config.server.poll_interval_secs,
            next_check_at: *self.next_check_at.read(),
            last_check_at: *self.last_check_at.read(),
            checking_all: self.check_all_active.load(Ordering::Relaxed),
            batch_active: self.batch_active.load(Ordering::Relaxed),
            scheduled_restart_count,
            task_count: config.tasks.len(),
            enabled_count,
            update_count,
            busy_count,
            mcsm_configured: is_real_secret(&config.mcsm.api_key),
            github_authenticated: is_real_secret(&config.github.token),
            config_path: self.config_path.display().to_string(),
            state_path: self.state_path.display().to_string(),
        };

        StatusResponse {
            system: status,
            tasks,
            scheduled_restarts: scheduled.iter().map(|restart| restart.view(l10n)).collect(),
        }
    }

    pub fn schedule_restart(
        &self,
        daemon_id: &str,
        instance_uuid: &str,
        instance_label: &str,
        restart_at: u64,
        restart_mode: RestartMode,
        task_ids: Vec<String>,
        task_names: Vec<String>,
    ) -> Result<ScheduledRestart> {
        if daemon_id.trim().is_empty() || instance_uuid.trim().is_empty() {
            return Err(anyhow::anyhow!("daemon_id 和 instance_uuid 不能为空"));
        }
        if restart_at <= now_ms().saturating_add(2_000) {
            return Err(anyhow::anyhow!("重启时间必须至少晚于当前时间 2 秒"));
        }
        let now = now_ms();
        let seq = self.restart_sequence.fetch_add(1, Ordering::Relaxed);
        let mut restart = ScheduledRestart {
            id: format!("rst-{now}-{seq}"),
            daemon_id: daemon_id.trim().to_string(),
            instance_uuid: instance_uuid.trim().to_string(),
            instance_label: if instance_label.trim().is_empty() {
                instance_uuid.trim().to_string()
            } else {
                instance_label.trim().to_string()
            },
            restart_at,
            restart_mode,
            created_at: now,
            status: ScheduledRestartStatus::Pending,
            // Filled in below, after merging with the entry this one replaces.
            task_ids: Vec::new(),
            task_names: Vec::new(),
            last_error: None,
            executed_at: None,
        };
        {
            let mut restarts = self.scheduled_restarts.write();
            // One pending restart per instance: repeated batch deployments or
            // manual scheduling coalesce into a single unified restart. The
            // tasks of the replaced entry are carried over so their
            // "waiting for restart" badge is cleared by the same restart.
            let mut merged_ids = task_ids;
            let mut merged_names = task_names;
            restarts.retain(|existing| {
                if existing.status == ScheduledRestartStatus::Pending
                    && existing.daemon_id == restart.daemon_id
                    && existing.instance_uuid == restart.instance_uuid
                {
                    for (id, name) in existing.task_ids.iter().zip(&existing.task_names) {
                        if !merged_ids.iter().any(|known| known == id) {
                            merged_ids.push(id.clone());
                            merged_names.push(name.clone());
                        }
                    }
                    for id in existing.task_ids.iter().skip(existing.task_names.len()) {
                        if !merged_ids.iter().any(|known| known == id) {
                            merged_ids.push(id.clone());
                        }
                    }
                    false
                } else {
                    true
                }
            });
            restart.task_ids = merged_ids;
            restart.task_names = merged_names;
            restarts.push(restart.clone());
            prune_restart_history(&mut restarts);
        }
        Ok(restart)
    }

    pub fn cancel_restart(&self, id: &str) -> bool {
        let mut affected = None;
        {
            let mut restarts = self.scheduled_restarts.write();
            for restart in restarts.iter_mut() {
                if restart.id == id && restart.status == ScheduledRestartStatus::Pending {
                    restart.status = ScheduledRestartStatus::Cancelled;
                    restart.executed_at = Some(now_ms());
                    affected = Some(restart.task_ids.clone());
                    break;
                }
            }
        }
        let Some(affected) = affected else {
            return false;
        };
        for task_id in affected {
            self.update_runtime(&task_id, |runtime| {
                runtime.restart_deferred = false;
            });
        }
        true
    }

    pub fn restarts_snapshot(&self) -> Vec<ScheduledRestart> {
        self.scheduled_restarts.read().clone()
    }

    /// Mark due restarts as Running atomically and return them. This prevents a
    /// second scheduler tick from executing the same restart twice.
    pub fn take_due_restarts(&self, now: u64) -> Vec<ScheduledRestart> {
        let mut restarts = self.scheduled_restarts.write();
        let mut due = Vec::new();
        for restart in restarts.iter_mut() {
            if restart.status == ScheduledRestartStatus::Pending && restart.restart_at <= now {
                restart.status = ScheduledRestartStatus::Running;
                due.push(restart.clone());
            }
        }
        due
    }

    /// Ends a scheduled restart. Every outcome clears the `restart_deferred`
    /// badge of the affected tasks: a failed restart is not retried, so the
    /// badge would otherwise stay forever.
    pub fn finish_restart(&self, id: &str, error: Option<Text>) {
        let mut task_ids = Vec::new();
        {
            let mut restarts = self.scheduled_restarts.write();
            for restart in restarts.iter_mut() {
                if restart.id != id {
                    continue;
                }
                restart.executed_at = Some(now_ms());
                match &error {
                    Some(message) => {
                        restart.status = ScheduledRestartStatus::Failed;
                        restart.last_error = Some(message.clone());
                    }
                    None => {
                        restart.status = ScheduledRestartStatus::Done;
                        restart.last_error = None;
                    }
                }
                task_ids = restart.task_ids.clone();
                break;
            }
        }
        for task_id in task_ids {
            self.update_runtime(&task_id, |runtime| {
                runtime.restart_deferred = false;
            });
        }
    }

    pub async fn persist(&self) -> Result<()> {
        let _guard = self.state_save_lock.lock().await;
        let runtimes = self.runtime.read().clone();
        let mut persisted = PersistedState {
            restarts: self.scheduled_restarts.read().clone(),
            ..PersistedState::default()
        };
        for (id, runtime) in runtimes {
            if runtime.current_version.is_some() {
                persisted.tasks.insert(
                    id,
                    PersistedTask {
                        current_version: runtime.current_version,
                        version_key: runtime.version_key,
                        deployed_asset: runtime.deployed_asset,
                        deployed_remote_path: runtime.deployed_remote_path,
                        updated_at: runtime.last_updated_at,
                        sha256: runtime.sha256,
                    },
                );
            }
        }
        let serialized = serde_json::to_vec_pretty(&persisted).context("无法序列化部署状态")?;
        if let Some(parent) = self.state_path.parent() {
            if !parent.as_os_str().is_empty() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .with_context(|| format!("无法创建状态文件目录 {}", parent.display()))?;
            }
        }
        let temp_path = self.state_path.with_extension("json.tmp");
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options
            .open(&temp_path)
            .await
            .with_context(|| format!("无法创建状态文件 {}", temp_path.display()))?;
        file.write_all(&serialized)
            .await
            .with_context(|| format!("无法写入状态文件 {}", temp_path.display()))?;
        file.sync_all().await.context("同步状态文件失败")?;
        replace_state_with_backup(&temp_path, &self.state_path)
            .await
            .with_context(|| format!("无法替换状态文件 {}", self.state_path.display()))?;
        Ok(())
    }
}

async fn replace_state_with_backup(temp: &Path, target: &Path) -> Result<()> {
    let backup = target.with_extension("bak");
    if target.exists() {
        if backup.exists() {
            tokio::fs::remove_file(&backup)
                .await
                .with_context(|| format!("无法清理旧状态备份 {}", backup.display()))?;
        }
        tokio::fs::rename(target, &backup)
            .await
            .with_context(|| format!("无法备份状态文件 {}", target.display()))?;
    }
    if let Err(error) = tokio::fs::rename(temp, target).await {
        if backup.exists() {
            let _ = tokio::fs::rename(&backup, target).await;
        }
        return Err(error).with_context(|| format!("无法替换状态文件 {}", target.display()));
    }
    if backup.exists() {
        let _ = tokio::fs::remove_file(&backup).await;
    }
    Ok(())
}

fn build_restart_list(persisted: &PersistedState) -> Vec<ScheduledRestart> {
    let mut restarts = persisted.restarts.clone();
    // A crash may have left a restart in Running state. Put it back in the
    // queue so it is retried by the restart scheduler, unless it is so old
    // that retrying it no longer makes sense.
    let now = now_ms();
    for restart in &mut restarts {
        let stale = restart.restart_at.saturating_add(MISSED_RESTART_GRACE_MS) < now;
        match restart.status {
            ScheduledRestartStatus::Running if stale => {
                restart.status = ScheduledRestartStatus::Failed;
                restart.last_error = Some(Text::new("restart.error.missed_at_startup", &[]));
            }
            ScheduledRestartStatus::Running => restart.status = ScheduledRestartStatus::Pending,
            // A restart whose time passed while the process was down must not
            // fire unexpectedly on the next start (possibly during play time).
            ScheduledRestartStatus::Pending if stale => {
                restart.status = ScheduledRestartStatus::Failed;
                restart.last_error = Some(Text::new(
                    "restart.error.missed_while_down",
                    &[("time", format_restart_time(restart.restart_at).into())],
                ));
            }
            _ => {}
        }
    }
    prune_restart_history(&mut restarts);
    restarts
}

/// UTC `YYYY-MM-DD HH:MM` for an absolute timestamp in log messages.
fn format_restart_time(timestamp_ms: u64) -> String {
    let seconds = timestamp_ms / 1_000;
    let days = seconds / 86_400;
    let rest = seconds % 86_400;
    let (year, month, day) = civil_from_days(days as i64);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rest / 3_600,
        rest % 3_600 / 60
    )
}

/// Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn prune_restart_history(restarts: &mut Vec<ScheduledRestart>) {
    let terminal = restarts
        .iter()
        .filter(|restart| {
            !matches!(
                restart.status,
                ScheduledRestartStatus::Pending | ScheduledRestartStatus::Running
            )
        })
        .count();
    if terminal <= 30 {
        return;
    }
    let mut to_remove = terminal.saturating_sub(30);
    let mut index = 0_usize;
    while index < restarts.len() && to_remove > 0 {
        if matches!(
            restarts[index].status,
            ScheduledRestartStatus::Pending | ScheduledRestartStatus::Running
        ) {
            index += 1;
            continue;
        }
        restarts.remove(index);
        to_remove -= 1;
    }
}

fn load_persisted(path: &Path, logs: &LogBus) -> PersistedState {
    // The state file is replaced through a `.bak` file; a crash in between
    // leaves only the backup behind, which is better than starting empty.
    let backup = path.with_extension("bak");
    for candidate in [path, backup.as_path()] {
        let Ok(raw) = std::fs::read(candidate) else {
            continue;
        };
        match serde_json::from_slice(&raw) {
            Ok(state) => return state,
            Err(error) => {
                logs.emit(
                    tracing::Level::WARN,
                    module_path!(),
                    None,
                    Text::new(
                        "log.state.unreadable",
                        &[
                            ("file", candidate.display().to_string().into()),
                            ("error", error.to_string().into()),
                        ],
                    ),
                );
            }
        }
    }
    PersistedState::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn restart(status: ScheduledRestartStatus, restart_at: u64) -> ScheduledRestart {
        ScheduledRestart {
            id: "rst-test".to_string(),
            daemon_id: "daemon".to_string(),
            instance_uuid: "instance".to_string(),
            instance_label: "instance".to_string(),
            restart_at,
            restart_mode: RestartMode::Restart,
            created_at: restart_at,
            status,
            task_ids: Vec::new(),
            task_names: Vec::new(),
            last_error: None,
            executed_at: None,
        }
    }

    #[test]
    fn missed_restarts_expire_but_recent_ones_are_kept() {
        let now = now_ms();
        let fresh = restart(ScheduledRestartStatus::Pending, now - 60_000);
        let missed = restart(
            ScheduledRestartStatus::Pending,
            now - MISSED_RESTART_GRACE_MS - 1_000,
        );
        let interrupted = restart(ScheduledRestartStatus::Running, now - 1_000);
        let stuck = restart(
            ScheduledRestartStatus::Running,
            now - MISSED_RESTART_GRACE_MS - 1_000,
        );
        let done = restart(
            ScheduledRestartStatus::Done,
            now - 10 * MISSED_RESTART_GRACE_MS,
        );
        let mut persisted = PersistedState::default();
        persisted.restarts = vec![fresh, missed, interrupted, stuck, done];
        let list = build_restart_list(&persisted);
        let status = |index: usize| list[index].status;
        assert!(matches!(status(0), ScheduledRestartStatus::Pending));
        assert!(matches!(status(1), ScheduledRestartStatus::Failed));
        assert!(matches!(status(2), ScheduledRestartStatus::Pending));
        assert!(matches!(status(3), ScheduledRestartStatus::Failed));
        assert!(matches!(status(4), ScheduledRestartStatus::Done));
    }

    #[test]
    fn restart_timestamps_are_rendered_as_utc() {
        // 2026-01-02 03:04:05 UTC.
        assert_eq!(
            format_restart_time(1_767_323_045_000),
            "2026-01-02 03:04 UTC"
        );
        assert_eq!(format_restart_time(0), "1970-01-01 00:00 UTC");
        // Leap day.
        assert_eq!(
            format_restart_time(1_709_164_800_000),
            "2024-02-29 00:00 UTC"
        );
        assert_eq!(
            format_restart_time(1_772_236_800_000),
            "2026-02-28 00:00 UTC"
        );
    }
}

fn build_runtime_map(config: &Config, persisted: &PersistedState) -> HashMap<String, TaskRuntime> {
    let mut map = HashMap::new();
    for task in &config.tasks {
        let mut runtime = TaskRuntime::default();
        if let Some(saved) = persisted.tasks.get(&task.id) {
            runtime.current_version = saved.current_version.clone();
            runtime.version_key = saved.version_key.clone();
            runtime.deployed_asset = saved.deployed_asset.clone();
            runtime.deployed_remote_path = saved.deployed_remote_path.clone();
            runtime.last_updated_at = saved.updated_at;
            runtime.sha256 = saved.sha256.clone();
        }
        if !task.enabled {
            runtime.phase = TaskPhase::Disabled;
        }
        map.insert(task.id.clone(), runtime);
    }
    map
}

pub fn is_real_secret(value: &str) -> bool {
    let trimmed = value.trim().to_ascii_lowercase();
    !trimmed.is_empty()
        && !trimmed.starts_with("your_")
        && !matches!(
            trimmed.as_str(),
            "11111" | "changeme" | "change-me" | "test" | "placeholder"
        )
}
