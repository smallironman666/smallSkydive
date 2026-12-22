use std::path::PathBuf;

use clap::{Parser, Subcommand};

use smallskydive::{backend::Backend, config, macos, mcp, replay, VERSION};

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
    /// Replay a recorded run_task trace: re-parse the model replies, re-check
    /// the policy verdicts; --live re-executes the recorded steps
    Replay {
        /// Trace file (JSONL) written by run_task
        trace: PathBuf,
        /// Re-execute the recorded steps against the live app
        #[arg(long)]
        live: bool,
        /// Allow steps that need confirmation (live replay only)
        #[arg(long)]
        confirm: bool,
        /// Print the report as JSON
        #[arg(long)]
        json: bool,
    },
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

fn replay_cmd(trace: PathBuf, live: bool, confirm: bool, as_json: bool) {
    let cfg = match config::Config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("config error: {e}");
            std::process::exit(1);
        }
    };
    let opts = replay::ReplayOptions { live, confirm };
    match replay::replay(&trace, &cfg, &opts) {
        Ok(report) => {
            let ok = report.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_default()
                );
            } else {
                println!("trace: {}", report["trace"].as_str().unwrap_or(""));
                println!("events: {}", report["events"]);
                println!("model responses re-parsed: {}", report["model_responses"]);
                println!("policy verdicts re-checked: {}", report["policy_checks"]);
                println!("dual checks re-parsed: {}", report["dual_checks"]);
                if let Some(live) = report.get("live") {
                    println!("live replay: {} step(s), ok={}", live["steps"], live["ok"]);
                }
                let mismatches = report["mismatches"].as_array().cloned().unwrap_or_default();
                if mismatches.is_empty() {
                    println!("result: ok");
                } else {
                    println!("result: {} mismatch(es)", mismatches.len());
                    for m in mismatches {
                        println!("  - {m}");
                    }
                }
            }
            if !ok {
                std::process::exit(2);
            }
        }
        Err(e) => {
            eprintln!("replay error: {e}");
            std::process::exit(1);
        }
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
        Cmd::Replay {
            trace,
            live,
            confirm,
            json,
        } => replay_cmd(trace, live, confirm, json),
    }
}
