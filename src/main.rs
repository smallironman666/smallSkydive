use clap::{Parser, Subcommand};

use smallskydive::{backend::Backend, config, macos, mcp, VERSION};

#[derive(Parser)]
#[command(
    name = "smalldive",
    version,
    about = "smallSkydive — MCP-native computer-use sidecar for coding agents"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Check accessibility / screen-recording permissions and model config
    Doctor,
    /// Run the MCP server over stdio (wire it up with: claude mcp add smallskydive -- smalldive mcp)
    Mcp,
    /// Print status as JSON
    Status,
}

fn doctor() {
    let cfg = match config::Config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("config error: {e}");
            std::process::exit(1);
        }
    };
    println!("smallSkydive {VERSION}");
    println!("config: {}", config::config_path().display());
    let ax = macos::ax_trusted();
    let sc = macos::screen_capture_allowed();
    println!("accessibility: {}", if ax { "ok" } else { "missing" });
    println!("screen recording: {}", if sc { "ok" } else { "missing" });
    println!("model: {} ({})", cfg.model.vision_model, cfg.model.base_url);
    if !ax || !sc {
        println!();
        println!("Grant these in System Settings > Privacy & Security:");
        println!("  - Screen Recording -> the app that starts smalldive (Terminal/iTerm) or the smallSkydive.app bundle");
        println!("  - Accessibility -> the same app");
        println!("  After changing a permission, quit and reopen that app, then run `smalldive doctor` again.");
    }
}

fn main() {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Doctor => doctor(),
        Cmd::Status => {
            let cfg = config::Config::load().unwrap_or_default();
            let b = Backend::new(cfg);
            println!(
                "{}",
                serde_json::to_string_pretty(&b.status()).unwrap_or_default()
            );
        }
        Cmd::Mcp => {
            let cfg = config::Config::load().unwrap_or_else(|e| {
                eprintln!("config error: {e}");
                std::process::exit(1);
            });
            let mut backend = Backend::new(cfg);
            if let Err(e) = mcp::serve_stdio(&mut backend) {
                eprintln!("mcp server ended: {e}");
                std::process::exit(1);
            }
        }
    }
}
