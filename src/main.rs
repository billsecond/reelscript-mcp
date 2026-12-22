//! ReelScript: narrated browser videos from a few lines of text.
//!   reelscript-mcp                      run as an MCP server over stdio
//!   reelscript-mcp render FILE [--out P] [--voice V] [--timeline [JSON]] render a .reel script (CI friendly; exit 1 on failure)
//!   reelscript-mcp stop [NAME]          stop renders in progress (all, or those whose video name contains NAME)
//!   reelscript-mcp check FILE [--live]  dry run (--live really waits for the page, still without recording)
//!   reelscript-mcp inspect URL          list targets on a page
//!   reelscript-mcp voices               list narration voices
//!   reelscript-mcp voice [FILE|NAME] [--model M]  show or change the voice that narrates (FILE: .onnx, or a service's key .txt)
//!   reelscript-mcp install-kokoro       download the free Kokoro voices (af_heart becomes the default)

mod audio;
mod browser;
mod cleanup;
mod config;
mod kokoro;
mod media;
mod recorder;
mod runner;
mod runs;
mod script;
mod server;
mod service;
mod tts;

use anyhow::{Result, bail};
use rmcp::ServiceExt;
use std::path::PathBuf;

#[tokio::main]
async fn main() -> Result<()> {
    cleanup::end_children_on_exit();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    match args.first().map(String::as_str) {
        None | Some("serve") | Some("mcp") => {
            let service = server::Reel::new().serve(rmcp::transport::stdio()).await?;
            service.waiting().await?;
            Ok(())
        }
        Some("render") | Some("check") => {
            let file = args.get(1).ok_or_else(|| anyhow::anyhow!("usage: reelscript-mcp render FILE [--out PATH] [--voice FILE|NAME]"))?;
            let out = flag("--out").map(|o| {
                // On the command line a path means "from here", not "from the script's folder" (that is `@out`).
                let video = [".mp4", ".webm", ".mkv"].iter().any(|e| o.to_lowercase().ends_with(e));
                if video || o.contains('/') || o.contains('\\') {
                    std::path::absolute(&o).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| o.clone())
                } else {
                    o
                }
            });
            let p = PathBuf::from(file);
            let script = std::fs::read_to_string(&p)?;
            let req = runner::Request {
                script,
                base_dir: p.parent().map(|x| x.to_path_buf()).unwrap_or_default(),
                out,
                default_name: p.file_stem().map(|s| s.to_string_lossy().to_string()),
                check_only: args[0] == "check",
                live: args.iter().any(|a| a == "--live"),
                voice: flag("--voice"),
                // `--timeline` alone writes NAME.timeline.json next to the video
                timeline: args.iter().position(|a| a == "--timeline").map(|i| match args.get(i + 1) {
                    Some(v) if !v.starts_with("--") => std::path::absolute(v).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| v.clone()),
                    _ => String::new(),
                }),
            };
            runs::CLI.store(true, std::sync::atomic::Ordering::SeqCst);
            // Ctrl+C: stop cleanly (browser closed, unfinished files deleted); a second Ctrl+C ends at once
            tokio::spawn(async {
                if tokio::signal::ctrl_c().await.is_ok() {
                    eprintln!("· stopping…");
                    runs::CTRL_C.store(true, std::sync::atomic::Ordering::SeqCst);
                    if tokio::signal::ctrl_c().await.is_ok() {
                        std::process::exit(130);
                    }
                }
            });
            let report = runner::render(req, &|m: &str| eprintln!("· {m}")).await?;
            println!("{}", report.summary());
            if report.stopped.is_some() {
                std::process::exit(130);
            }
            if !report.ok() {
                std::process::exit(1);
            }
            Ok(())
        }
        Some("stop") => {
            println!("{}", runs::stop(args.get(1).map(String::as_str)).await);
            Ok(())
        }
        Some("inspect") => {
            let url = args.get(1).ok_or_else(|| anyhow::anyhow!("usage: reelscript-mcp inspect URL"))?;
            println!("{}", runner::inspect(url, 80, None, 1280, 720).await?);
            Ok(())
        }
        Some("voices") => {
            println!("{}", tts::list_voices().await);
            Ok(())
        }
        Some("voice") => {
            let model = flag("--model");
            let msg = match args.get(1).filter(|a| !a.starts_with("--")) {
                Some(v) => tts::set_voice(v, flag("--piper").as_deref(), model.as_deref()).await?,
                None if model.is_some() => tts::set_voice("", None, model.as_deref()).await?,
                None => tts::list_voices().await,
            };
            println!("{msg}");
            Ok(())
        }
        Some("install-kokoro") => {
            println!("{}", kokoro::install(&|m: &str| eprintln!("· {m}")).await?);
            println!("  narrator now: {}", tts::resolve("auto", 1.0, None)?.label());
            Ok(())
        }
        Some("--version") | Some("-V") => {
            println!("reelscript-mcp {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(other) => bail!("unknown command '{other}'. Commands: (none)=MCP server, render, check, stop, inspect, voices, voice, install-kokoro"),
    }
}
