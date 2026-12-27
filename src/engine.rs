//! Deployment engine: check → download → verify → clean → upload → restart.
//!
//! All long-running operations are spawned by the API layer so that closing the
//! browser cannot cancel a deployment halfway through. The engine serialises
//! operations for the same task with a per-task async mutex.

use crate::config::{RestartMode, TaskConfig};
use crate::i18n::{LocalizeErr, Text};
use crate::logs::{now_ms, LogBus};
use crate::mcsm::types::UploadOutcome;
use crate::mcsm::{McsmClient, McsmEvent, McsmEventKind, McsmEventSink};
use crate::sources::ResolvedArtifact;
use crate::state::{AppState, DownloadProgress, TaskPhase};
use anyhow::{anyhow, bail, Result};
use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::time::sleep;
use tracing::Level;

pub struct Engine {
    state: Arc<AppState>,
}

struct FlagGuard<'a>(&'a AtomicBool);

impl Drop for FlagGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Marks a task as no longer busy if it is still busy when dropped. This runs
/// on a panic and on cancellation during shutdown as well, so a task can never
/// remain stuck in a busy phase that every later run would skip.
struct BusyGuard<'a> {
    state: &'a AppState,
    id: &'a str,
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        if !self.state.is_task_busy(self.id) {
            return;
        }
        let detail = Text::new("task.error.interrupted", &[]);
        self.state.update_runtime(self.id, |runtime| {
            runtime.phase = TaskPhase::Error;
            runtime.last_error = Some(detail.clone());
            runtime.progress = None;
            runtime.fail_active_step(detail);
        });
    }
}

/// Runs `future` on its own task and logs a panic instead of letting it
/// unwind into (and thereby end) a scheduler loop.
async fn run_isolated(
    logs: &LogBus,
    worker: Text,
    future: impl Future<Output = ()> + Send + 'static,
) {
    match tokio::spawn(future).await {
        Ok(()) => {}
        Err(error) if error.is_panic() => logs.emit(
            Level::ERROR,
            module_path!(),
            None,
            Text::new(
                "log.engine.worker_panicked",
                &[
                    ("worker", worker.clone().into()),
                    ("detail", panic_message(error.into_panic()).into()),
                ],
            ),
        ),
        Err(error) => logs.emit(
            Level::ERROR,
            module_path!(),
            None,
            Text::new(
                "log.engine.worker_cancelled",
                &[
                    ("worker", worker.into()),
                    ("error", error.to_string().into()),
                ],
            ),
        ),
    }
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "未知 panic".to_string()
    }
}

impl Engine {
    pub fn new(state: Arc<AppState>) -> Arc<Self> {
        Arc::new(Self { state })
    }

    /// Spawn a one-off operation. Lifecycle changes are visible through
    /// /api/status; errors are logged to the SSE console.
    pub fn spawn_task(self: &Arc<Self>, id: String, deploy: bool) {
        let engine = Arc::clone(self);
        tokio::spawn(async move {
            let _ = engine.run_task(&id, deploy).await;
        });
    }

    /// Start the unified restart queue watcher. It runs independently from the
    /// source polling timer so a scheduled restart happens even if no check is
    /// due.
    pub fn spawn_restart_scheduler(self: &Arc<Self>) {
        let engine = Arc::clone(self);
        tokio::spawn(async move {
            engine.state.logs.emit(
                Level::INFO,
                module_path!(),
                None,
                Text::new("log.engine.restart_scheduler_started", &[]),
            );
            loop {
                tokio::select! {
                    _ = sleep(Duration::from_secs(2)) => {
                        let worker = Arc::clone(&engine);
                        run_isolated(
                            &engine.state.logs,
                            Text::new("worker.restart_scheduler", &[]),
                            async move {
                                worker.process_due_restarts().await;
                            },
                        )
                        .await;
                    }
                    _ = engine.state.wait_for_shutdown() => {
                        engine.state.logs.emit(
                            Level::INFO,
                            module_path!(),
                            None,
                            Text::new("log.engine.restart_scheduler_stopped", &[]),
                        );
                        break;
                    }
                }
            }
        });
    }

    /// Start the scheduled provider check loop. Config edits reset the timer.
    pub fn spawn_scheduler(self: &Arc<Self>) {
        let engine = Arc::clone(self);
        tokio::spawn(async move {
            let state = Arc::clone(&engine.state);
            let mut config_rx = state.config_changed();
            let mut first_run = true;
            state.logs.emit(
                Level::INFO,
                module_path!(),
                None,
                Text::new("log.engine.scheduler_started", &[]),
            );
            loop {
                let config = state.config_snapshot();
                let interval = Duration::from_secs(config.server.poll_interval_secs.max(30));
                let sleep_for = if first_run {
                    Duration::from_secs(4)
                } else {
                    interval
                };
                *state.next_check_at.write() =
                    Some(now_ms().saturating_add(sleep_for.as_millis() as u64));
                state.logs.emit(
                    Level::DEBUG,
                    module_path!(),
                    None,
                    Text::new(
                        "log.engine.scheduler_waiting",
                        &[("seconds", sleep_for.as_secs().to_string().into())],
                    ),
                );

                tokio::select! {
                    _ = sleep(sleep_for) => {
                        first_run = false;
                        let worker = Arc::clone(&engine);
                        run_isolated(
                            &state.logs,
                            Text::new("worker.check_all", &[]),
                            async move {
                                worker.run_all_checks().await;
                            },
                        )
                        .await;
                    }
                    result = config_rx.changed() => {
                        if result.is_err() {
                            state.logs.emit(
                                Level::WARN,
                                module_path!(),
                                None,
                                Text::new("log.engine.scheduler_config_closed", &[]),
                            );
                            break;
                        }
                        first_run = false;
                        state.logs.emit(
                            Level::INFO,
                            module_path!(),
                            None,
                            Text::new("log.engine.scheduler_reset", &[]),
                        );
                    }
                    _ = state.wait_for_shutdown() => {
                        state.logs.emit(
                            Level::INFO,
                            module_path!(),
                            None,
                            Text::new("log.engine.scheduler_stopped", &[]),
                        );
                        break;
                    }
                }
            }
        });
    }

    /// Spawn a check of every enabled task. Returns false when a global check
    /// is already in progress.
    pub fn spawn_check_all(self: &Arc<Self>) -> bool {
        if self
            .state
            .check_all_active
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return false;
        }
        let engine = Arc::clone(self);
        tokio::spawn(async move {
            let _guard = FlagGuard(&engine.state.check_all_active);
            engine.run_all_checks_inner().await;
        });
        true
    }

    pub async fn run_all_checks(&self) {
        if self
            .state
            .check_all_active
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            self.state.logs.emit(
                Level::WARN,
                module_path!(),
                None,
                Text::new("log.engine.check_all_skipped", &[]),
            );
            return;
        }
        let _guard = FlagGuard(&self.state.check_all_active);
        self.run_all_checks_inner().await;
    }

    async fn run_all_checks_inner(&self) {
        let started = Instant::now();
        *self.state.last_check_at.write() = Some(now_ms());
        self.state.logs.emit(
            Level::INFO,
            module_path!(),
            None,
            Text::new("log.engine.check_all_started", &[]),
        );
        let tasks: Vec<TaskConfig> = self
            .state
            .config_snapshot()
            .tasks
            .into_iter()
            .filter(|task| task.enabled)
            .collect();
        for task in tasks {
            if self.state.is_task_busy(&task.id) {
                self.state.logs.emit(
                    Level::WARN,
                    module_path!(),
                    Some(&task.id),
                    Text::new(
                        "log.engine.auto_check_skipped_busy",
                        &[("task", task.name.clone().into())],
                    ),
                );
                continue;
            }
            if let Err(error) = self.run_task(&task.id, false).await {
                self.state.logs.emit(
                    Level::WARN,
                    module_path!(),
                    Some(&task.id),
                    Text::new(
                        "log.engine.auto_check_failed",
                        &[
                            ("task", task.name.clone().into()),
                            ("error", Text::from_error(&error).into()),
                        ],
                    ),
                );
            }
        }
        self.state.logs.emit(
            Level::INFO,
            module_path!(),
            None,
            Text::new(
                "log.engine.check_all_done",
                &[("elapsed", started.elapsed().as_millis().to_string().into())],
            ),
        );
    }

    pub async fn run_task(&self, id: &str, deploy: bool) -> Result<()> {
        self.run_task_with_options(id, deploy, false).await
    }

    /// Run a group of updates without restarting after each task. Once all
    /// tasks have finished (or failed), one scheduled restart is registered per
    /// affected instance. The restart is never scheduled before the requested
    /// time, and is delayed slightly if the batch is still running.
    pub fn spawn_batch(
        self: &Arc<Self>,
        task_ids: Vec<String>,
        restart_at: Option<u64>,
        restart_mode: RestartMode,
    ) -> bool {
        if self
            .state
            .batch_active
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return false;
        }
        let engine = Arc::clone(self);
        tokio::spawn(async move {
            let _guard = FlagGuard(&engine.state.batch_active);
            engine
                .run_batch_inner(task_ids, restart_at, restart_mode)
                .await;
        });
        true
    }

    async fn run_batch_inner(
        &self,
        task_ids: Vec<String>,
        restart_at: Option<u64>,
        restart_mode: RestartMode,
    ) {
        let started = Instant::now();
        self.state.logs.emit(
            Level::INFO,
            module_path!(),
            None,
            Text::new(
                "log.engine.batch_started",
                &[("count", task_ids.len().to_string().into())],
            ),
        );
        let mut affected: BTreeMap<(String, String), (String, Vec<String>, Vec<String>)> =
            BTreeMap::new();
        let mut succeeded = 0_usize;
        let mut failed = 0_usize;
        for task_id in &task_ids {
            let Some(task) = self.state.task_config(task_id) else {
                self.state.logs.emit(
                    Level::WARN,
                    module_path!(),
                    Some(task_id),
                    Text::new(
                        "log.engine.batch_skip_missing",
                        &[("task", task_id.clone().into())],
                    ),
                );
                failed = failed.saturating_add(1);
                continue;
            };
            if !task.enabled {
                self.state.logs.emit(
                    Level::WARN,
                    module_path!(),
                    Some(task_id),
                    Text::new(
                        "log.engine.batch_skip_disabled",
                        &[("task", task.name.clone().into())],
                    ),
                );
                continue;
            }
            match self.run_task_with_options(task_id, true, true).await {
                Ok(()) => {
                    succeeded = succeeded.saturating_add(1);
                    let key = (task.mcsm_daemon_id.clone(), task.mcsm_instance_uuid.clone());
                    let entry = affected
                        .entry(key)
                        .or_insert_with(|| (task.name.clone(), Vec::new(), Vec::new()));
                    entry.1.push(task.id.clone());
                    entry.2.push(task.name.clone());
                }
                Err(error) => {
                    failed = failed.saturating_add(1);
                    self.state.logs.emit(
                        Level::ERROR,
                        module_path!(),
                        Some(task_id),
                        Text::new(
                            "log.engine.batch_task_failed",
                            &[
                                ("task", task.name.clone().into()),
                                ("error", Text::from_error(&error).into()),
                            ],
                        ),
                    );
                }
            }
        }

        if let Some(requested_at) = restart_at {
            let effective_at = requested_at.max(now_ms().saturating_add(5_000));
            if effective_at > requested_at {
                self.state.logs.emit(
                    Level::WARN,
                    module_path!(),
                    None,
                    Text::new(
                        "log.engine.batch_restart_delayed",
                        &[
                            ("requested", requested_at.to_string().into()),
                            ("effective", effective_at.to_string().into()),
                        ],
                    ),
                );
            }
            for ((daemon_id, instance_uuid), (label, ids, names)) in affected {
                // A language-neutral label: "FirstTask +2".
                let label = if names.len() > 1 {
                    format!("{} +{}", names[0], names.len() - 1)
                } else {
                    label
                };
                match self.state.schedule_restart(
                    &daemon_id,
                    &instance_uuid,
                    &label,
                    effective_at,
                    restart_mode,
                    ids,
                    names,
                ) {
                    Ok(restart) => {
                        self.state.logs.emit(
                            Level::INFO,
                            module_path!(),
                            None,
                            Text::new(
                                "log.engine.batch_restart_scheduled",
                                &[
                                    ("restart_id", restart.id.clone().into()),
                                    ("instance", instance_uuid.clone().into()),
                                    ("at", effective_at.to_string().into()),
                                ],
                            ),
                        );
                    }
                    Err(error) => {
                        self.state.logs.emit(
                            Level::ERROR,
                            module_path!(),
                            None,
                            Text::new(
                                "log.engine.batch_restart_schedule_failed",
                                &[
                                    ("instance", instance_uuid.clone().into()),
                                    ("error", Text::from_error(&error).into()),
                                ],
                            ),
                        );
                    }
                }
            }
            if let Err(error) = self.state.persist().await {
                self.state.logs.emit(
                    Level::WARN,
                    module_path!(),
                    None,
                    Text::new(
                        "log.engine.restart_persist_failed",
                        &[("error", Text::from_error(&error).into())],
                    ),
                );
            }
        }

        self.state.logs.emit(
            Level::INFO,
            module_path!(),
            None,
            Text::new(
                "log.engine.batch_done",
                &[
                    ("succeeded", succeeded.to_string().into()),
                    ("failed", failed.to_string().into()),
                    ("elapsed", started.elapsed().as_millis().to_string().into()),
                ],
            ),
        );
    }

    async fn process_due_restarts(&self) {
        let due = self.state.take_due_restarts(now_ms());
        if due.is_empty() {
            return;
        }
        let config = self.state.config_snapshot();
        let mcsm = match McsmClient::new(&config.mcsm) {
            Ok(client) => client,
            Err(error) => {
                for restart in &due {
                    let detail = Text::new(
                        "err.restart.client_init_failed",
                        &[("error", error.to_text().into())],
                    );
                    self.state.logs.emit(
                        Level::ERROR,
                        module_path!(),
                        None,
                        Text::new(
                            "log.engine.restart_client_init_failed",
                            &[
                                ("restart_id", restart.id.clone().into()),
                                ("error", detail.clone().into()),
                            ],
                        ),
                    );
                    self.state.finish_restart(&restart.id, Some(detail));
                }
                let _ = self.state.persist().await;
                return;
            }
        };
        for restart in due {
            self.state.logs.emit(
                Level::INFO,
                module_path!(),
                None,
                Text::new(
                    "log.engine.restart_executing",
                    &[
                        ("restart_id", restart.id.clone().into()),
                        ("instance", restart.instance_uuid.clone().into()),
                        ("mode", restart.restart_mode.as_str().into()),
                    ],
                ),
            );
            match mcsm
                .restart_instance_by(
                    &restart.daemon_id,
                    &restart.instance_uuid,
                    restart.restart_mode,
                )
                .await
            {
                Ok(()) => {
                    self.state.logs.emit(
                        Level::INFO,
                        module_path!(),
                        None,
                        Text::new(
                            "log.engine.restart_sent",
                            &[("restart_id", restart.id.clone().into())],
                        ),
                    );
                    self.state.finish_restart(&restart.id, None);
                }
                Err(error) => {
                    let detail =
                        Text::new("err.restart.failed", &[("error", error.to_text().into())]);
                    self.state.logs.emit(
                        Level::ERROR,
                        module_path!(),
                        None,
                        Text::new(
                            "log.engine.restart_failed",
                            &[
                                ("restart_id", restart.id.clone().into()),
                                ("error", detail.clone().into()),
                            ],
                        ),
                    );
                    self.state.finish_restart(&restart.id, Some(detail));
                }
            }
        }
        if let Err(error) = self.state.persist().await {
            self.state.logs.emit(
                Level::WARN,
                module_path!(),
                None,
                Text::new(
                    "log.engine.restart_state_persist_failed",
                    &[("error", Text::from_error(&error).into())],
                ),
            );
        }
    }

    /// suppress_restart is used by batch deployments so that one scheduled
    /// instance restart can happen after all files are in place.
    pub async fn run_task_with_options(
        &self,
        id: &str,
        deploy: bool,
        suppress_restart: bool,
    ) -> Result<()> {
        let task = self.state.task_config(id).ok_or_else(|| {
            anyhow!(Text::new(
                "err.task.not_found",
                &[("id", id.to_string().into())],
            ))
        })?;
        if !task.enabled {
            self.state.update_runtime(id, |runtime| {
                runtime.phase = TaskPhase::Disabled;
            });
            bail!(Text::new(
                "err.task.disabled",
                &[("name", task.name.clone().into())]
            ));
        }
        let lock = self.state.task_lock(id);
        let _guard = lock.try_lock().map_err(|_| {
            anyhow!(Text::new(
                "err.task.busy",
                &[("name", task.name.clone().into())],
            ))
        })?;
        let _busy = BusyGuard {
            state: &self.state,
            id,
        };

        let result = self.execute_task(&task, deploy, suppress_restart).await;
        if let Err(error) = &result {
            let detail = Text::from_error(error);
            self.state.update_runtime(id, |runtime| {
                runtime.phase = TaskPhase::Error;
                runtime.last_error = Some(detail.clone());
                runtime.progress = None;
                runtime.fail_active_step(detail.clone());
            });
            self.state.logs.emit(
                Level::ERROR,
                module_path!(),
                Some(id),
                Text::new(
                    "log.engine.task_failed",
                    &[("task", task.name.clone().into()), ("error", detail.into())],
                ),
            );
        }
        result
    }

    /// Convert low-level MCSM client events into task runtime steps and SSE
    /// log lines. The client never needs to know about AppState or task IDs.
    fn mcsm_event_sink(&self, task_id: &str) -> McsmEventSink {
        let state = Arc::clone(&self.state);
        let id = task_id.to_string();
        Arc::new(move |event: McsmEvent| {
            let detail = event.message.clone();
            state.update_runtime(&id, |runtime| match event.kind {
                McsmEventKind::Started => runtime.start_step(event.step, detail.clone()),
                McsmEventKind::Finished => runtime.finish_step(event.step, detail.clone()),
                McsmEventKind::Failed => runtime.fail_step(event.step, detail.clone()),
                McsmEventKind::Retry => {
                    runtime.retry_step(event.step, detail.clone(), event.attempt)
                }
                McsmEventKind::Info => runtime.current_detail = Some(detail.clone()),
            });
            let level = match event.kind {
                McsmEventKind::Failed => Level::ERROR,
                McsmEventKind::Retry => Level::WARN,
                _ => Level::INFO,
            };
            state
                .logs
                .emit(level, module_path!(), Some(&id), event.message);
        })
    }

    async fn execute_task(
        &self,
        task: &TaskConfig,
        deploy: bool,
        suppress_restart: bool,
    ) -> Result<()> {
        let config = self.state.config_snapshot();

        self.state.update_runtime(&task.id, |runtime| {
            runtime.phase = TaskPhase::Checking;
            runtime.last_error = None;
            runtime.progress = None;
            runtime.sha256 = None;
            runtime.prepare_steps();
            runtime.start_step("check", Text::new("step.check.running", &[]));
        });
        self.state.logs.emit(
            Level::INFO,
            module_path!(),
            Some(&task.id),
            Text::new(
                "log.task.checking_source",
                &[
                    ("task", task.name.clone().into()),
                    ("provider", task.source_type.label().into()),
                    ("source", task.source_id().into()),
                ],
            ),
        );

        let artifact = self
            .state
            .sources
            .resolve(task, &config)
            .await
            .context_text(
                "err.engine.resolve_source",
                &[
                    ("provider", task.source_type.label().into()),
                    ("source", task.source_id().into()),
                ],
            )?;
        let latest_version = artifact.version.clone();
        let latest_asset = artifact.asset_name.clone();
        let latest_key = artifact.version_key.clone();
        let previous = self.state.runtime_snapshot(&task.id);
        // The provider's identity of the file decides whether this is new.
        // State recorded before that key existed falls back to comparing the
        // display strings, so upgrading does not flag every task as outdated.
        let update_available = match previous {
            Some(runtime) if runtime.version_key.is_some() => {
                runtime.version_key.as_deref() != Some(latest_key.as_str())
            }
            Some(runtime) => runtime.current_version.as_deref() != Some(latest_version.as_str()),
            None => true,
        };

        self.state.update_runtime(&task.id, |runtime| {
            runtime.latest_version = Some(latest_version.clone());
            runtime.latest_asset = Some(latest_asset.clone());
            runtime.latest_release_name = Some(artifact.release_name.clone());
            runtime.latest_release_url = artifact.release_url.clone();
            runtime.latest_published_at = artifact.published_at.clone();
            runtime.last_checked_at = Some(now_ms());
            runtime.update_available = update_available;
            runtime.rate_limit_remaining = artifact.rate_limit_remaining;
            runtime.used_cache = artifact.from_cache;
            runtime.last_error = None;
            runtime.finish_step(
                "check",
                Text::new(
                    "step.check.done",
                    &[
                        ("version", latest_version.clone().into()),
                        ("asset", latest_asset.clone().into()),
                    ],
                ),
            );
        });
        self.state.logs.emit(
            Level::INFO,
            module_path!(),
            Some(&task.id),
            Text::new(
                "log.task.version_checked",
                &[
                    ("task", task.name.clone().into()),
                    ("provider", task.source_type.label().into()),
                    ("version", latest_version.clone().into()),
                    ("asset", latest_asset.clone().into()),
                    ("cached", artifact.from_cache.to_string().into()),
                    ("update", update_available.to_string().into()),
                ],
            ),
        );

        if !deploy {
            self.state.update_runtime(&task.id, |runtime| {
                runtime.phase = if runtime.update_available {
                    TaskPhase::UpdateAvailable
                } else {
                    TaskPhase::UpToDate
                };
            });
            return Ok(());
        }

        let mcsm = McsmClient::new(&config.mcsm)
            .context_text("err.engine.mcsm_init", &[])?
            .with_events(self.mcsm_event_sink(&task.id))
            .with_logs(Arc::clone(&self.state.logs));
        let temp_dir = tempfile::Builder::new()
            .prefix("mcsm-auto-deployer-")
            .tempdir()
            .context_text("err.engine.temp_dir", &[])?;
        let download_path = temp_dir.path().join("asset.bin");
        let artifact_for_download = artifact.clone();

        self.state.update_runtime(&task.id, |runtime| {
            runtime.phase = TaskPhase::Downloading;
            runtime.start_step(
                "download",
                Text::new(
                    "step.download.running",
                    &[("asset", artifact.asset_name.clone().into())],
                ),
            );
            runtime.progress = Some(DownloadProgress {
                downloaded: 0,
                total: if artifact.size > 0 {
                    Some(artifact.size)
                } else {
                    None
                },
                percent: 0.0,
            });
        });
        self.state.logs.emit(
            Level::INFO,
            module_path!(),
            Some(&task.id),
            Text::new(
                "log.task.download_start",
                &[
                    ("task", task.name.clone().into()),
                    ("provider", task.source_type.label().into()),
                    ("asset", artifact.asset_name.clone().into()),
                    ("bytes", artifact.size.to_string().into()),
                ],
            ),
        );

        let state = Arc::clone(&self.state);
        let progress_task_id = task.id.clone();
        let mut last_emit = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .unwrap_or_else(Instant::now);
        let download = self
            .state
            .sources
            .download(
                &artifact_for_download,
                &config,
                &download_path,
                move |downloaded, total| {
                    let finished = total.map(|total| downloaded >= total).unwrap_or(false);
                    if !finished && last_emit.elapsed() < Duration::from_millis(120) {
                        return;
                    }
                    last_emit = Instant::now();
                    let percent = total
                        .filter(|total| *total > 0)
                        .map(|total| (downloaded as f64 / total as f64 * 100.0).min(100.0))
                        .unwrap_or(0.0);
                    state.update_runtime(&progress_task_id, |runtime| {
                        runtime.progress = Some(DownloadProgress {
                            downloaded,
                            total,
                            percent,
                        });
                    });
                },
            )
            .await
            .context_text("err.task.download_failed", &[])?;

        self.state.update_runtime(&task.id, |runtime| {
            runtime.phase = TaskPhase::Verifying;
            runtime.finish_step(
                "download",
                Text::new(
                    "step.download.done",
                    &[("size", format_bytes(download.bytes).into())],
                ),
            );
            runtime.start_step("verify", Text::new("step.verify.running", &[]));
            runtime.progress = Some(DownloadProgress {
                downloaded: download.bytes,
                total: Some(download.bytes),
                percent: 100.0,
            });
        });
        self.state.update_runtime(&task.id, |runtime| {
            runtime.finish_step(
                "verify",
                if download.verified {
                    Text::new(
                        "step.verify.passed",
                        &[("hash", short_hash(&download.sha256).into())],
                    )
                } else {
                    // Nothing was compared against; say so instead of
                    // claiming a verification that never happened.
                    Text::new(
                        "step.verify.recorded",
                        &[("hash", short_hash(&download.sha256).into())],
                    )
                },
            );
        });
        self.state.logs.emit(
            Level::INFO,
            module_path!(),
            Some(&task.id),
            Text::new(
                "log.task.integrity_done",
                &[
                    ("task", task.name.clone().into()),
                    ("bytes", download.bytes.to_string().into()),
                    ("sha256", download.sha256.clone().into()),
                    ("verified", download.verified.to_string().into()),
                ],
            ),
        );

        let target = McsmClient::resolve_target(task, &artifact.asset_name)?;
        let threshold_bytes = config
            .mcsm
            .url_download_threshold_mb
            .saturating_mul(1024 * 1024);
        let url_candidate =
            if threshold_bytes > 0 && artifact.size > 0 && artifact.size >= threshold_bytes {
                artifact.url_download.clone()
            } else {
                None
            };

        if url_candidate.is_none() {
            let reason = if threshold_bytes == 0 {
                Text::new("step.skip.url_download.disabled", &[])
            } else if artifact.url_download.is_none() {
                Text::new("step.skip.url_download.no_url", &[])
            } else if artifact.size == 0 {
                Text::new("step.skip.url_download.no_size", &[])
            } else {
                Text::new("step.skip.url_download.small", &[])
            };
            self.state.update_runtime(&task.id, |runtime| {
                runtime.skip_step("url_download", reason);
            });
        }

        let mut upload: Option<UploadOutcome> = None;
        if let Some(url) = url_candidate {
            self.state.update_runtime(&task.id, |runtime| {
                runtime.phase = TaskPhase::UrlDownloading;
                runtime.start_step(
                    "url_download",
                    Text::new(
                        "step.url_download.running",
                        &[("size", format_bytes(artifact.size).into())],
                    ),
                );
                runtime.progress = Some(DownloadProgress {
                    downloaded: 0,
                    total: Some(artifact.size),
                    percent: 0.0,
                });
            });
            self.state.logs.emit(
                Level::INFO,
                module_path!(),
                Some(&task.id),
                Text::new(
                    "log.task.url_download_threshold",
                    &[
                        ("task", task.name.clone().into()),
                        ("size", format_bytes(artifact.size).into()),
                        (
                            "threshold",
                            config.mcsm.url_download_threshold_mb.to_string().into(),
                        ),
                        ("target", target.final_path.clone().into()),
                    ],
                ),
            );
            let state = Arc::clone(&self.state);
            let task_id = task.id.clone();
            let result = mcsm
                .download_from_url_and_wait(
                    task,
                    &url,
                    &target.final_path,
                    artifact.size,
                    |downloaded, total| {
                        let percent = total
                            .filter(|total| *total > 0)
                            .map(|total| (downloaded as f64 / total as f64 * 100.0).min(100.0))
                            .unwrap_or(0.0);
                        state.update_runtime(&task_id, |runtime| {
                            runtime.progress = Some(DownloadProgress {
                                downloaded,
                                total,
                                percent,
                            });
                        });
                    },
                )
                .await;
            match result {
                Ok(bytes) => {
                    let bytes = if bytes > 0 { bytes } else { artifact.size };
                    self.state.update_runtime(&task.id, |runtime| {
                        runtime.phase = TaskPhase::Uploading;
                        runtime.finish_step(
                            "url_download",
                            Text::new(
                                "step.url_download.done",
                                &[("size", format_bytes(bytes).into())],
                            ),
                        );
                        runtime.skip_step(
                            "credential",
                            Text::new("step.skip.credential.url_download", &[]),
                        );
                        runtime.skip_step(
                            "daemon_upload",
                            Text::new("step.skip.daemon_upload.url_download", &[]),
                        );
                        runtime
                            .skip_step("rename", Text::new("step.skip.rename.url_download", &[]));
                        runtime.progress = Some(DownloadProgress {
                            downloaded: bytes,
                            total: Some(bytes),
                            percent: 100.0,
                        });
                    });
                    self.state.logs.emit(
                        Level::INFO,
                        module_path!(),
                        Some(&task.id),
                        Text::new(
                            "log.task.url_download_done",
                            &[
                                ("task", task.name.clone().into()),
                                ("target", target.final_path.clone().into()),
                                ("bytes", bytes.to_string().into()),
                            ],
                        ),
                    );
                    upload = Some(UploadOutcome {
                        uploaded_path: target.final_path.clone(),
                        final_path: target.final_path.clone(),
                        bytes,
                    });
                }
                Err(error) => {
                    let failure = Text::new(
                        "step.url_download.failed",
                        &[("error", error.to_text().into())],
                    );
                    self.state.update_runtime(&task.id, |runtime| {
                        runtime.fail_step("url_download", failure);
                    });
                    self.state.logs.emit(
                        Level::WARN,
                        module_path!(),
                        Some(&task.id),
                        Text::new(
                            "log.task.url_download_fallback",
                            &[
                                ("task", task.name.clone().into()),
                                ("error", error.to_text().into()),
                            ],
                        ),
                    );
                }
            }
        }

        if upload.is_none() {
            self.state.update_runtime(&task.id, |runtime| {
                runtime.phase = TaskPhase::Uploading;
                runtime.start_step("credential", Text::new("step.credential.running", &[]));
                runtime.progress = None;
            });
            self.state.logs.emit(
                Level::INFO,
                module_path!(),
                Some(&task.id),
                Text::new(
                    "log.task.upload_start",
                    &[
                        ("task", task.name.clone().into()),
                        ("target", task.mcsm_target_path.clone().into()),
                    ],
                ),
            );
            let direct = mcsm
                .upload_and_place(task, &download_path, &artifact.asset_name)
                .await
                .context_text("err.task.upload_failed", &[])?;
            upload = Some(direct);
        }
        let upload = match upload {
            Some(upload) => upload,
            None => return Err(anyhow!(Text::new("err.task.no_upload_result", &[]))),
        };
        self.state.logs.emit(
            Level::INFO,
            module_path!(),
            Some(&task.id),
            Text::new(
                "log.task.upload_done",
                &[
                    ("task", task.name.clone().into()),
                    ("bytes", upload.bytes.to_string().into()),
                    ("path", upload.final_path.clone().into()),
                ],
            ),
        );

        // The new version is in place from here on. Record it before cleanup
        // and restart: if either of those fails the task must not forget the
        // deployment, or every later run would download and upload the same
        // file again and still fail at the same step.
        self.record_deployment(
            task,
            &latest_version,
            &latest_key,
            &latest_asset,
            &upload,
            &download.sha256,
            suppress_restart,
        )
        .await;

        // Delete old files only after the new artifact is safely on the
        // instance. A failed upload therefore leaves the previous version in
        // place; this is deliberately a different order from the old behavior.
        if task.cleanup_old {
            self.state.update_runtime(&task.id, |runtime| {
                runtime.phase = TaskPhase::Cleaning;
                runtime.start_step("cleanup", Text::new("step.cleanup.running", &[]));
                runtime.progress = None;
            });
            let previous = self.state.runtime_snapshot(&task.id).unwrap_or_default();
            let tracked = previous.deployed_remote_path.clone().or_else(|| {
                previous.deployed_asset.as_ref().map(|asset| {
                    let dir = task.mcsm_target_path.trim_end_matches('/');
                    let dir = if dir.is_empty() { "/" } else { dir };
                    join_posix(dir, asset)
                })
            });
            match self
                .cleanup_old_remote_files(&mcsm, task, &artifact, tracked.as_deref())
                .await
            {
                Ok(deleted) => {
                    self.state.update_runtime(&task.id, |runtime| {
                        if deleted.is_empty() {
                            runtime.finish_step("cleanup", Text::new("step.cleanup.none", &[]));
                        } else {
                            runtime.finish_step(
                                "cleanup",
                                Text::new(
                                    "step.cleanup.deleted",
                                    &[("count", deleted.len().to_string().into())],
                                ),
                            );
                        }
                    });
                    self.state.logs.emit(
                        Level::INFO,
                        module_path!(),
                        Some(&task.id),
                        Text::new(
                            "log.task.cleanup_done",
                            &[
                                ("task", task.name.clone().into()),
                                ("count", deleted.len().to_string().into()),
                            ],
                        ),
                    );
                }
                Err(error) => {
                    let detail = Text::new(
                        "step.cleanup.failed",
                        &[("error", Text::from_error(&error).into())],
                    );
                    self.state.update_runtime(&task.id, |runtime| {
                        runtime.fail_step("cleanup", detail.clone());
                        runtime.last_error = Some(detail.clone());
                    });
                    self.state.logs.emit(
                        Level::ERROR,
                        module_path!(),
                        Some(&task.id),
                        Text::new(
                            "log.task.cleanup_failed",
                            &[
                                ("task", task.name.clone().into()),
                                ("error", Text::from_error(&error).into()),
                            ],
                        ),
                    );
                }
            }
        } else {
            self.state.update_runtime(&task.id, |runtime| {
                runtime.skip_step("cleanup", Text::new("step.skip.cleanup.disabled", &[]));
            });
        }

        if task.restart && !suppress_restart {
            self.state.update_runtime(&task.id, |runtime| {
                runtime.phase = TaskPhase::Restarting;
                runtime.start_step("restart", Text::new("step.restart.running", &[]));
            });
            let mode = task.restart_mode(config.mcsm.restart_mode);
            self.state.logs.emit(
                Level::INFO,
                module_path!(),
                Some(&task.id),
                Text::new(
                    "log.task.restart_triggered",
                    &[
                        ("task", task.name.clone().into()),
                        ("mode", mode.as_str().into()),
                    ],
                ),
            );
            if let Err(error) = mcsm.restart_instance(task, mode).await {
                let detail = Text::new(
                    "err.task.restart_failed",
                    &[("error", error.to_text().into())],
                );
                self.state.logs.emit(
                    Level::ERROR,
                    module_path!(),
                    Some(&task.id),
                    Text::new(
                        "log.task.restart_failed",
                        &[
                            ("task", task.name.clone().into()),
                            ("error", detail.clone().into()),
                        ],
                    ),
                );
                return Err(anyhow!(detail));
            }
            self.state.logs.emit(
                Level::INFO,
                module_path!(),
                Some(&task.id),
                Text::new(
                    "log.task.restart_sent",
                    &[("task", task.name.clone().into())],
                ),
            );
        } else if suppress_restart {
            self.state.update_runtime(&task.id, |runtime| {
                runtime.skip_step("restart", Text::new("step.skip.restart.deferred", &[]));
            });
            self.state.logs.emit(
                Level::INFO,
                module_path!(),
                Some(&task.id),
                Text::new(
                    "log.task.restart_deferred",
                    &[("task", task.name.clone().into())],
                ),
            );
        } else {
            self.state.update_runtime(&task.id, |runtime| {
                runtime.skip_step("restart", Text::new("step.skip.restart.disabled", &[]));
            });
            self.state.logs.emit(
                Level::INFO,
                module_path!(),
                Some(&task.id),
                Text::new(
                    "log.task.restart_disabled",
                    &[("task", task.name.clone().into())],
                ),
            );
        }

        self.state.update_runtime(&task.id, |runtime| {
            runtime.phase = TaskPhase::Success;
            runtime.progress = None;
            runtime.current_detail = Some(Text::new("step.deployed", &[]));
        });
        self.state.logs.emit(
            Level::INFO,
            module_path!(),
            Some(&task.id),
            Text::new(
                "log.task.done",
                &[
                    ("task", task.name.clone().into()),
                    ("version", latest_version.clone().into()),
                ],
            ),
        );
        Ok(())
    }

    async fn record_deployment(
        &self,
        task: &TaskConfig,
        latest_version: &str,
        version_key: &str,
        latest_asset: &str,
        upload: &UploadOutcome,
        sha256: &str,
        restart_deferred: bool,
    ) {
        self.state.update_runtime(&task.id, |runtime| {
            if upload.uploaded_path == upload.final_path {
                runtime.skip_step("rename", Text::new("step.skip.rename.kept", &[]));
            }
            runtime.current_version = Some(latest_version.to_string());
            runtime.version_key = Some(version_key.to_string());
            runtime.deployed_asset = Some(latest_asset.to_string());
            runtime.deployed_remote_path = Some(upload.final_path.clone());
            runtime.last_updated_at = Some(now_ms());
            runtime.update_available = false;
            runtime.sha256 = Some(sha256.to_string());
            runtime.last_error = None;
            runtime.restart_deferred = restart_deferred;
        });
        if let Err(error) = self.state.persist().await {
            self.state.logs.emit(
                Level::WARN,
                module_path!(),
                Some(&task.id),
                Text::new(
                    "log.task.persist_failed",
                    &[
                        ("task", task.name.clone().into()),
                        ("error", Text::from_error(&error).into()),
                    ],
                ),
            );
        }
    }

    /// Build the set of old remote files to delete. Both a tracked path and a
    /// user-supplied remote filename regex are checked; the regex is what makes
    /// cleanup safe when an administrator renamed the deployed file.
    async fn cleanup_old_remote_files(
        &self,
        mcsm: &McsmClient,
        task: &TaskConfig,
        artifact: &ResolvedArtifact,
        tracked_path: Option<&str>,
    ) -> Result<Vec<String>> {
        let target = McsmClient::resolve_target(task, &artifact.asset_name)?;
        if !task.target_is_dir() {
            return Ok(Vec::new());
        }
        let dir = target.upload_dir.clone();
        let new_name = file_name(&target.uploaded_path).to_string();
        let files = mcsm
            .list_directory(&task.mcsm_daemon_id, &task.mcsm_instance_uuid, &dir)
            .await?;
        let existing: HashSet<&str> = files
            .iter()
            .filter(|file| file.kind == 1)
            .map(|file| file.name.as_str())
            .collect();
        let regex = task.compiled_cleanup_regex()?;
        let mut to_delete = Vec::new();
        let mut seen = HashSet::new();

        if let Some(regex) = &regex {
            for file in files.iter().filter(|file| file.kind == 1) {
                if file.name == new_name || !regex.is_match(&file.name) {
                    continue;
                }
                let path = join_posix(&dir, &file.name);
                if seen.insert(path.clone()) {
                    to_delete.push(path);
                }
            }
        }

        if let Some(tracked) = tracked_path {
            if tracked != target.final_path && tracked != target.uploaded_path {
                if let Some(name) = tracked.rsplit('/').next() {
                    if existing.contains(name) && seen.insert(tracked.to_string()) {
                        to_delete.push(tracked.to_string());
                    }
                }
            }
        }

        if to_delete.is_empty() {
            self.state.logs.emit(
                Level::INFO,
                module_path!(),
                Some(&task.id),
                Text::new(
                    "log.task.cleanup_none_found",
                    &[
                        ("task", task.name.clone().into()),
                        ("dir", dir.clone().into()),
                    ],
                ),
            );
            return Ok(Vec::new());
        }
        let max_files = self.state.config_snapshot().mcsm.cleanup_max_files.max(1);
        if to_delete.len() as u64 > max_files {
            bail!(Text::new(
                "err.task.cleanup_too_many",
                &[
                    ("count", to_delete.len().to_string().into()),
                    ("max", max_files.to_string().into()),
                ],
            ));
        }
        self.state.logs.emit(
            Level::INFO,
            module_path!(),
            Some(&task.id),
            Text::new(
                "log.task.cleanup_delete",
                &[
                    ("task", task.name.clone().into()),
                    ("dir", dir.clone().into()),
                    ("files", to_delete.join(", ").into()),
                ],
            ),
        );
        mcsm.delete_files(&task.mcsm_daemon_id, &task.mcsm_instance_uuid, &to_delete)
            .await?;
        Ok(to_delete)
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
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

fn short_hash(hash: &str) -> &str {
    let end = hash.len().min(12);
    &hash[..end]
}

fn join_posix(dir: &str, name: &str) -> String {
    if dir == "/" {
        format!("/{name}")
    } else {
        format!("{}/{}", dir.trim_end_matches('/'), name)
    }
}
