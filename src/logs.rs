//! In-process log fan-out for the SSE console.
//!
//! Application log lines are [`crate::i18n::Text`] values recorded through
//! [`LogBus::emit`]: their Chinese rendering is printed to the terminal and
//! the structured entry is streamed to the dashboard, which renders it in the
//! reader's own language. Events from libraries (or any stray `tracing`
//! call) are mirrored verbatim by [`LogLayer`].

use crate::i18n::{L10n, Text};
use parking_lot::RwLock;
use serde::Serialize;
use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::broadcast;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::registry::LookupSpan;

/// Tracing target of the terminal copy of application log lines. It starts
/// with the crate name so the default `RUST_LOG` filter lets it through, and
/// [`LogLayer`] ignores it because the structured entry is pushed separately.
pub const CONSOLE_TARGET: &str = "mcsm_auto_deployer::console";

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize)]
pub struct LogEntry {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub level: String,
    pub target: String,
    /// Rendered line: Chinese at rest, replaced with the connected client's
    /// language when streamed.
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// Structured form of an application log line.
    #[serde(skip)]
    text: Option<Text>,
}

impl LogEntry {
    /// A standalone structured entry that is not recorded on the bus.
    pub fn structured(level: Level, target: &str, task_id: Option<&str>, text: Text) -> Self {
        Self {
            seq: 0,
            timestamp_ms: now_ms(),
            level: level.as_str().to_string(),
            target: target.to_string(),
            message: text.text().to_string(),
            task_id: task_id.map(str::to_string),
            text: Some(text),
        }
    }

    /// Replaces the message with its rendering in the language of `l10n`.
    pub fn localize(&mut self, l10n: &L10n) {
        if let Some(text) = &self.text {
            self.message = text.render(l10n);
        }
    }
}

/// Bounded history plus a broadcast channel. The history is replayed when an
/// SSE client connects, then the live channel takes over.
pub struct LogBus {
    sender: broadcast::Sender<LogEntry>,
    history: RwLock<VecDeque<LogEntry>>,
    capacity: usize,
    next_seq: AtomicU64,
}

impl LogBus {
    pub fn new(capacity: usize) -> Arc<Self> {
        let capacity = capacity.clamp(50, 5_000);
        let (sender, _) = broadcast::channel(1_024);
        Arc::new(Self {
            sender,
            history: RwLock::new(VecDeque::with_capacity(capacity)),
            capacity,
            next_seq: AtomicU64::new(1),
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<LogEntry> {
        self.sender.subscribe()
    }

    pub fn snapshot(&self) -> Vec<LogEntry> {
        self.history.read().iter().cloned().collect()
    }

    /// Records an already rendered line (library logs and synthetic entries).
    pub fn push(
        &self,
        level: &str,
        target: &str,
        message: impl Into<String>,
        task_id: Option<String>,
    ) -> LogEntry {
        let entry = LogEntry {
            seq: self.next_seq.fetch_add(1, Ordering::Relaxed),
            timestamp_ms: now_ms(),
            level: level.to_string(),
            target: target.to_string(),
            message: message.into(),
            task_id,
            text: None,
        };
        self.record(entry.clone());
        entry
    }

    /// Records an application log line. The Chinese rendering is printed to
    /// the terminal (subject to `RUST_LOG`), and the structured message goes
    /// to the dashboard log stream.
    pub fn emit(&self, level: Level, target: &str, task_id: Option<&str>, text: Text) {
        let enabled = match level {
            Level::ERROR => tracing::enabled!(target: CONSOLE_TARGET, Level::ERROR),
            Level::WARN => tracing::enabled!(target: CONSOLE_TARGET, Level::WARN),
            Level::INFO => tracing::enabled!(target: CONSOLE_TARGET, Level::INFO),
            Level::DEBUG => tracing::enabled!(target: CONSOLE_TARGET, Level::DEBUG),
            Level::TRACE => tracing::enabled!(target: CONSOLE_TARGET, Level::TRACE),
        };
        if !enabled {
            return;
        }
        let rendered = text.text();
        match (level, task_id) {
            (Level::ERROR, Some(id)) => {
                tracing::error!(target: CONSOLE_TARGET, task_id = id, "{rendered}")
            }
            (Level::ERROR, None) => tracing::error!(target: CONSOLE_TARGET, "{rendered}"),
            (Level::WARN, Some(id)) => {
                tracing::warn!(target: CONSOLE_TARGET, task_id = id, "{rendered}")
            }
            (Level::WARN, None) => tracing::warn!(target: CONSOLE_TARGET, "{rendered}"),
            (Level::INFO, Some(id)) => {
                tracing::info!(target: CONSOLE_TARGET, task_id = id, "{rendered}")
            }
            (Level::INFO, None) => tracing::info!(target: CONSOLE_TARGET, "{rendered}"),
            (Level::DEBUG, Some(id)) => {
                tracing::debug!(target: CONSOLE_TARGET, task_id = id, "{rendered}")
            }
            (Level::DEBUG, None) => tracing::debug!(target: CONSOLE_TARGET, "{rendered}"),
            (_, Some(id)) => tracing::trace!(target: CONSOLE_TARGET, task_id = id, "{rendered}"),
            (_, None) => tracing::trace!(target: CONSOLE_TARGET, "{rendered}"),
        }
        let entry = LogEntry {
            seq: self.next_seq.fetch_add(1, Ordering::Relaxed),
            timestamp_ms: now_ms(),
            level: level.as_str().to_string(),
            target: target.to_string(),
            message: rendered.to_string(),
            task_id: task_id.map(str::to_string),
            text: Some(text),
        };
        self.record(entry);
    }

    fn record(&self, entry: LogEntry) {
        {
            let mut history = self.history.write();
            if history.len() >= self.capacity {
                history.pop_front();
            }
            history.push_back(entry.clone());
        }
        // A missing receiver is perfectly fine: the dashboard is optional.
        let _ = self.sender.send(entry);
    }
}

/// tracing layer that mirrors events which did not come from [`LogBus::emit`]
/// into the SSE log bus.
pub struct LogLayer {
    bus: Arc<LogBus>,
}

impl LogLayer {
    pub fn new(bus: Arc<LogBus>) -> Self {
        Self { bus }
    }
}

impl<S> Layer<S> for LogLayer
where
    S: Subscriber + for<'lookup> LookupSpan<'lookup>,
{
    fn on_event(&self, event: &Event<'_>, _context: Context<'_, S>) {
        let metadata = event.metadata();
        if metadata.target() == CONSOLE_TARGET {
            // Already recorded with its structured message by `emit`.
            return;
        }
        let mut visitor = FieldVisitor::default();
        event.record(&mut visitor);
        let message = visitor
            .message
            .unwrap_or_else(|| metadata.name().to_string());
        self.bus.push(
            metadata.level().as_str(),
            metadata.target(),
            message,
            visitor.task_id,
        );
    }
}

#[derive(Default)]
struct FieldVisitor {
    message: Option<String>,
    task_id: Option<String>,
}

impl Visit for FieldVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "message" => self.message = Some(value.to_string()),
            "task_id" => self.task_id = Some(value.to_string()),
            _ => {}
        }
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let rendered = format!("{value:?}");
        match field.name() {
            "message" => self.message = Some(rendered),
            "task_id" => {
                self.task_id = Some(rendered.trim_matches('"').to_string());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structured_entries_render_in_the_readers_language() {
        let bus = LogBus::new(10);
        bus.record(LogEntry::structured(
            Level::INFO,
            "test",
            Some("t1"),
            Text::new("logs.test_sample", &[("name", "Core".into())]),
        ));
        let mut entry = bus.snapshot().pop().expect("entry");
        assert_eq!(entry.message, "示例日志 Core");
        entry.localize(&L10n::default());
        assert_eq!(entry.message, "Sample log Core");
        let french = L10n::new(crate::i18n::language("fr").expect("fr"));
        entry.localize(&french);
        assert!(entry.message.contains("Core"));
        assert_ne!(entry.message, "Sample log Core");

        // A raw push is never rewritten.
        let mut raw = bus.push("WARN", "lib", "plain text", None);
        raw.localize(&french);
        assert_eq!(raw.message, "plain text");

        let nested = Text::new(
            "logs.test_sample",
            &[(
                "name",
                Text::new("logs.test_sample", &[("name", "X".into())]).into(),
            )],
        );
        assert_eq!(nested.text(), "示例日志 示例日志 X");
        let rendered = nested.render(&french);
        assert!(rendered.contains('X'));
        assert_ne!(rendered, nested.text());
    }
}
