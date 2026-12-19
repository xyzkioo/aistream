mod cli;
mod logging;
mod net_ip;
mod qr;
mod server;
mod state;
mod sys;
mod tls;
mod upload;
mod ws;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Args, Parser, Subcommand};

use crate::server::ServeOptions;
use crate::sys::default_data_dir;

#[derive(Parser)]
#[command(
    name = "aistream",
    version,
    about = "Zero-dependency LAN Android 1080p camera streamer, 10s replay clipper, and bidirectional AI Director"
)]
struct Cli {
    /// Listen / target port (default: 8443)
    #[arg(long, global = true, default_value_t = 8443)]
    port: u16,

    /// Data directory for captures/ and certs/ (defaults to executable directory)
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,

    /// Log verbosity (trace, debug, info, warn, error; overridden by RUST_LOG)
    #[arg(long, global = true)]
    log_level: Option<String>,

    /// Server options when invoked without a subcommand (same as `aistream serve`)
    #[command(flatten)]
    serve: ServeArgs,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Args, Clone)]
struct ServeArgs {
    /// Override LAN IP shown in QR code
    #[arg(long)]
    host_ip: Option<String>,

    /// Run plain HTTP (for USB adb reverse)
    #[arg(long)]
    http: bool,

    /// Automatically open the PC console in the default browser
    #[arg(long)]
    open: bool,

    /// Serve static frontend files from disk instead of embedded assets (for development)
    #[arg(long)]
    static_dir: Option<PathBuf>,

    /// Disable writing daily rolling log files to <data_dir>/logs/
    #[arg(long)]
    no_log_file: bool,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the AIStream HTTPS/HTTP & WebSocket server (default when no subcommand is given)
    Serve(ServeArgs),

    /// Check AIStream server & connection status
    Status,

    /// Send an AI direction/message to the phone screen
    Say {
        /// Message text to display (and optionally speak) on phone
        #[arg(required = true)]
        text: Vec<String>,

        /// Display without TTS voice announcement
        #[arg(long)]
        no_speak: bool,
    },

    /// Block until next capture file or phone reply arrives
    Wait {
        /// Seconds to wait before timeout
        #[arg(long, default_value_t = 3600.0)]
        timeout: f64,
    },

    /// Send AI instruction and immediately wait with zero gap
    SayWait {
        /// Message text to display/speak on phone
        #[arg(required = true)]
        text: Vec<String>,

        /// Display without TTS voice announcement
        #[arg(long)]
        no_speak: bool,

        /// Seconds to wait before timeout
        #[arg(long, default_value_t = 3600.0)]
        timeout: f64,
    },

    /// List latest captures and recent chat messages
    Latest {
        /// Number of recent captures to show
        #[arg(long, default_value_t = 5)]
        count: usize,
    },

    /// Install the global AI agent skill (~/.agents/skills/aistream-director/SKILL.md)
    InstallSkill,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Cli::parse();
    let data_dir = args.data_dir.unwrap_or_else(default_data_dir);

    let is_serve = matches!(args.command, None | Some(Commands::Serve(_)));
    let no_log_file = match &args.command {
        Some(Commands::Serve(s)) => s.no_log_file || args.serve.no_log_file,
        None => args.serve.no_log_file,
        _ => true,
    };
    let default_level = args
        .log_level
        .as_deref()
        .unwrap_or(if is_serve { "info" } else { "warn" });
    let _log_guard = logging::init(&data_dir, default_level, is_serve && !no_log_file);

    match args.command {
        None => {
            server::run_server(ServeOptions {
                port: args.port,
                host_ip: args.serve.host_ip,
                http: args.serve.http,
                open_browser: args.serve.open,
                data_dir,
                static_dir: args.serve.static_dir,
                log_to_file: !no_log_file,
            })
            .await
        }
        Some(Commands::Serve(s)) => {
            server::run_server(ServeOptions {
                port: args.port,
                host_ip: s.host_ip.or(args.serve.host_ip),
                http: s.http || args.serve.http,
                open_browser: s.open || args.serve.open,
                data_dir,
                static_dir: s.static_dir.or(args.serve.static_dir),
                log_to_file: !no_log_file,
            })
            .await
        }
        Some(Commands::Status) => cli::cmd_status(args.port).await,
        Some(Commands::Say { text, no_speak }) => cli::cmd_say(args.port, text, no_speak).await,
        Some(Commands::Wait { timeout }) => cli::cmd_wait(args.port, timeout).await,
        Some(Commands::SayWait {
            text,
            no_speak,
            timeout,
        }) => cli::cmd_say_wait(args.port, text, no_speak, timeout).await,
        Some(Commands::Latest { count }) => cli::cmd_latest(data_dir, count),
        Some(Commands::InstallSkill) => cli::cmd_install_skill(data_dir),
    }
}
