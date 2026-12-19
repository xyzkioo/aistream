use std::fs;
use std::path::Path;

use chrono::Local;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::time::FormatTime;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{fmt, EnvFilter};

/// Keeps the background non-blocking log file writer alive until program exit.
pub struct LogGuard {
    _file_guard: Option<WorkerGuard>,
}

struct LocalTimer;

impl FormatTime for LocalTimer {
    fn format_time(&self, w: &mut Writer<'_>) -> std::fmt::Result {
        write!(w, "{}", Local::now().format("%Y-%m-%d %H:%M:%S%.3f"))
    }
}

/// Initialize global structured logging.
/// - Always writes formatted logs to `stderr` so CLI JSON output on `stdout` stays clean.
/// - When `enable_file` is true, also writes daily rolling logs to `<data_dir>/logs/aistream.YYYY-MM-DD.log`.
pub fn init(data_dir: &Path, default_level: &str, enable_file: bool) -> LogGuard {
    let filter_spec = format!(
        "aistream={default_level},axum=warn,hyper=warn,hyper_util=warn,rustls=warn,tower_http=warn,warn"
    );
    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(filter_spec));

    let stderr_layer = fmt::layer()
        .with_writer(std::io::stderr)
        .with_timer(LocalTimer)
        .with_target(false)
        .compact();

    if enable_file {
        let logs_dir = data_dir.join("logs");
        if fs::create_dir_all(&logs_dir).is_ok() {
            if let Ok(file_appender) = RollingFileAppender::builder()
                .rotation(Rotation::DAILY)
                .filename_prefix("aistream")
                .filename_suffix("log")
                .build(&logs_dir)
            {
                let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);
                let file_layer = fmt::layer()
                    .with_writer(non_blocking)
                    .with_timer(LocalTimer)
                    .with_ansi(false)
                    .with_target(true)
                    .compact();

                let _ = tracing_subscriber::registry()
                    .with(env_filter)
                    .with(stderr_layer)
                    .with(file_layer)
                    .try_init();

                return LogGuard {
                    _file_guard: Some(guard),
                };
            }
        }
    }

    let _ = tracing_subscriber::registry()
        .with(env_filter)
        .with(stderr_layer)
        .try_init();

    LogGuard { _file_guard: None }
}
