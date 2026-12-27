//! MCSM-Auto-Deployer — single-binary Rust deployment service.

mod api;
mod auth;
mod config;
mod engine;
mod github;
mod i18n;
mod logs;
mod mcsm;
mod sources;
mod state;
mod web;

use anyhow::{bail, Context, Result};
use axum::{middleware, Router};
use config::Config;
use engine::Engine;
use i18n::Text;
use logs::{LogBus, LogLayer};
use state::{is_real_secret, AppState};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tracing::Level;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    let config_path = parse_config_path()?;
    let config = Config::load(&config_path)?;
    let log_bus = LogBus::new(config.server.log_history);
    init_logging(Arc::clone(&log_bus));

    log_bus.emit(
        Level::INFO,
        module_path!(),
        None,
        Text::new(
            "log.main.starting",
            &[
                ("version", env!("CARGO_PKG_VERSION").into()),
                ("config", config_path.display().to_string().into()),
            ],
        ),
    );
    warn_about_placeholders(&config, &log_bus);

    let state = AppState::new(config.clone(), config_path.clone(), Arc::clone(&log_bus))
        .context("初始化应用状态失败")?;
    let engine = Engine::new(Arc::clone(&state));
    engine.spawn_scheduler();
    engine.spawn_restart_scheduler();

    let app = Router::new()
        .merge(auth::router())
        .nest("/api", api::router())
        .fallback(web::static_handler)
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            auth::require_sso,
        ))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            web::security_headers,
        ))
        .with_state(Arc::clone(&state));

    let listener = TcpListener::bind(&config.server.bind)
        .await
        .with_context(|| format!("无法监听 {}", config.server.bind))?;
    log_bus.emit(
        Level::INFO,
        module_path!(),
        None,
        Text::new(
            "log.main.console_ready",
            &[
                ("bind", config.server.bind.clone().into()),
                ("url", format!("http://{}", config.server.bind).into()),
            ],
        ),
    );
    log_bus.emit(
        Level::INFO,
        module_path!(),
        None,
        Text::new(
            "log.main.tasks_loaded",
            &[
                ("tasks", config.tasks.len().to_string().into()),
                (
                    "interval",
                    config.server.poll_interval_secs.to_string().into(),
                ),
            ],
        ),
    );

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal(Arc::clone(&state)))
    .await
    .context("Axum 服务异常退出")?;
    wait_for_running_tasks(&state).await;
    state.logs.emit(
        Level::INFO,
        module_path!(),
        None,
        Text::new("log.main.stopped", &[]),
    );
    Ok(())
}

/// Gives deployments that are already running a bounded chance to finish
/// before the process exits, so a routine restart does not cut an upload in
/// half.
async fn wait_for_running_tasks(state: &AppState) {
    const LIMIT: Duration = Duration::from_secs(90);
    let started = Instant::now();
    let mut next_notice = Duration::from_secs(15);
    loop {
        let busy = state.busy_task_count();
        if busy == 0 && !state.batch_active.load(Ordering::SeqCst) {
            return;
        }
        if started.elapsed() >= LIMIT {
            state.logs.emit(
                Level::WARN,
                module_path!(),
                None,
                Text::new(
                    "log.main.shutdown_wait_timeout",
                    &[("tasks", busy.to_string().into())],
                ),
            );
            return;
        }
        if started.elapsed() >= next_notice {
            state.logs.emit(
                Level::INFO,
                module_path!(),
                None,
                Text::new(
                    "log.main.shutdown_waiting",
                    &[("tasks", busy.to_string().into())],
                ),
            );
            next_notice += Duration::from_secs(15);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

fn init_logging(log_bus: Arc<LogBus>) {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,mcsm_auto_deployer=debug"));
    let registry = tracing_subscriber::registry()
        .with(filter)
        .with(LogLayer::new(log_bus))
        .with(tracing_subscriber::fmt::layer().with_target(false));
    if let Err(error) = registry.try_init() {
        eprintln!("日志订阅器初始化失败: {error}");
    }
}

fn warn_about_placeholders(config: &Config, logs: &LogBus) {
    if !is_real_secret(&config.mcsm.api_key) {
        logs.emit(
            Level::WARN,
            module_path!(),
            None,
            Text::new("log.startup.mcsm_key_missing", &[]),
        );
    }
    if config.github.token.trim().is_empty() {
        logs.emit(
            Level::WARN,
            module_path!(),
            None,
            Text::new("log.startup.github_token_missing", &[]),
        );
    }
    if config.tasks.is_empty() {
        logs.emit(
            Level::WARN,
            module_path!(),
            None,
            Text::new("log.startup.no_tasks", &[]),
        );
    }
    let missing_sso = config.sso.missing_fields();
    if missing_sso.is_empty() {
        logs.emit(
            Level::INFO,
            module_path!(),
            None,
            Text::new(
                "log.startup.sso_ready",
                &[
                    ("endpoint", config.sso.endpoint.clone().into()),
                    (
                        "idle_timeout_secs",
                        config.sso.idle_timeout_seconds.to_string().into(),
                    ),
                    (
                        "session_ttl_secs",
                        config.sso.session_ttl_seconds.to_string().into(),
                    ),
                ],
            ),
        );
    } else {
        logs.emit(
            Level::WARN,
            module_path!(),
            None,
            Text::new(
                "log.startup.sso_incomplete",
                &[("fields", missing_sso.join(", ").into())],
            ),
        );
    }
    let placeholder_tasks = config
        .tasks
        .iter()
        .filter(|task| {
            task.mcsm_daemon_id.starts_with("YOUR_") || task.mcsm_instance_uuid.starts_with("YOUR_")
        })
        .count();
    if placeholder_tasks > 0 {
        logs.emit(
            Level::WARN,
            module_path!(),
            None,
            Text::new(
                "log.startup.placeholder_tasks",
                &[("count", placeholder_tasks.to_string().into())],
            ),
        );
    }
}

fn parse_config_path() -> Result<PathBuf> {
    let mut args = std::env::args().skip(1);
    let mut path = std::env::var("MCSM_CONFIG")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from);
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--config" | "-c" => {
                let value = args.next().context("--config 需要一个文件路径参数")?;
                path = Some(PathBuf::from(value));
            }
            "--help" | "-h" => {
                println!(
                    "MCSM-Auto-Deployer {}\n\n用法: mcsm-auto-deployer [--config <config.toml>]\n\n环境变量:\n  MCSM_CONFIG   配置文件路径（默认 config.toml）\n  RUST_LOG      日志过滤级别（默认 info,mcsm_auto_deployer=debug）",
                    env!("CARGO_PKG_VERSION")
                );
                std::process::exit(0);
            }
            "--version" | "-V" => {
                println!("MCSM-Auto-Deployer {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            other if !other.starts_with('-') && path.is_none() => {
                path = Some(PathBuf::from(other));
            }
            other => {
                bail!("未知命令行参数: {other}（使用 --help 查看帮助）");
            }
        }
    }
    Ok(path.unwrap_or_else(|| PathBuf::from("config.toml")))
}

/// Waits for Ctrl+C / SIGTERM, then tells every background loop and stream to
/// end so `axum::serve` can return without waiting for open browser tabs.
async fn shutdown_signal(state: Arc<AppState>) {
    #[cfg(unix)]
    {
        let mut terminate =
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(signal) => Some(signal),
                Err(error) => {
                    state.logs.emit(
                        Level::WARN,
                        module_path!(),
                        None,
                        Text::new(
                            "log.main.sigterm_register_failed",
                            &[("error", error.to_string().into())],
                        ),
                    );
                    None
                }
            };
        tokio::select! {
            result = tokio::signal::ctrl_c() => {
                if let Err(error) = result {
                    state.logs.emit(
                        Level::WARN,
                        module_path!(),
                        None,
                        Text::new(
                            "log.main.ctrl_c_failed",
                            &[("error", error.to_string().into())],
                        ),
                    );
                }
            }
            _ = async {
                if let Some(signal) = terminate.as_mut() {
                    signal.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        if let Err(error) = tokio::signal::ctrl_c().await {
            state.logs.emit(
                Level::WARN,
                module_path!(),
                None,
                Text::new(
                    "log.main.ctrl_c_failed",
                    &[("error", error.to_string().into())],
                ),
            );
        }
    }
    state.logs.emit(
        Level::INFO,
        module_path!(),
        None,
        Text::new("log.main.shutdown_signal", &[]),
    );
    state.begin_shutdown();
}
