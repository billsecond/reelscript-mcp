//! Kokoro: a free, offline voice (Apache-2.0) that sounds natural with no setup beyond one download.
//! It runs through sherpa-onnx's `sherpa-onnx-offline-tts` program, as a separate process.
//!
//! sherpa-onnx is pinned to 1.13.8 on purpose: from 2.0 on it only says words that are in its
//! dictionary and silently drops the rest (product names, numbers), while 1.x spells them with
//! espeak-ng. Every download is checked against the SHA-256 that GitHub published for it.

use crate::config;
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

pub const DEFAULT: &str = "af_heart";
const SHERPA: &str = "1.13.8";
const MODEL: &str = "kokoro-multi-lang-v1_0";
const MODEL_SHA: &str = "60703707bc05ccd48d60e1eb723f38b07d6e474795a0b6a588d7220400e0f7a4";

/// English voices of Kokoro v1.0, in speaker-id order (a = American, b = British; f/m = woman/man).
pub const VOICES: [&str; 28] = [
    "af_alloy",
    "af_aoede",
    "af_bella",
    "af_heart",
    "af_jessica",
    "af_kore",
    "af_nicole",
    "af_nova",
    "af_river",
    "af_sarah",
    "af_sky",
    "am_adam",
    "am_echo",
    "am_eric",
    "am_fenrir",
    "am_liam",
    "am_michael",
    "am_onyx",
    "am_puck",
    "am_santa",
    "bf_alice",
    "bf_emma",
    "bf_isabella",
    "bf_lily",
    "bm_daniel",
    "bm_fable",
    "bm_george",
    "bm_lewis",
];

/// `af_heart`, `heart` or `Heart` → `af_heart`.
pub fn voice(name: &str) -> Option<&'static str> {
    let n = name.trim().to_lowercase();
    VOICES.iter().copied().find(|v| *v == n || v.split_once('_').is_some_and(|(_, short)| short == n))
}

fn sid(name: &str) -> Option<usize> {
    VOICES.iter().position(|v| *v == name)
}

/// Where Kokoro lives: `REELSCRIPT_KOKORO`, else `~/.reelscript/kokoro`.
pub fn home() -> PathBuf {
    std::env::var_os("REELSCRIPT_KOKORO").map(PathBuf::from).unwrap_or_else(|| config::dir().join("kokoro"))
}

pub struct Kokoro {
    exe: PathBuf,
    model: PathBuf,
}

fn exe_name() -> &'static str {
    if cfg!(windows) { "sherpa-onnx-offline-tts.exe" } else { "sherpa-onnx-offline-tts" }
}

/// The installed program and voice files, if both are there.
pub fn find() -> Option<Kokoro> {
    find_in(&home())
}

fn find_in(home: &Path) -> Option<Kokoro> {
    let exe = home.join(sherpa_dir()?).join("bin").join(exe_name());
    (exe.is_file() && model_ok(home)).then_some(Kokoro { exe, model: home.join(MODEL) })
}

fn model_ok(home: &Path) -> bool {
    ["model.onnx", "voices.bin", "tokens.txt", "lexicon-us-en.txt"].iter().all(|f| home.join(MODEL).join(f).is_file())
}

/// This computer's sherpa-onnx download: (file name, SHA-256).
fn sherpa_asset() -> Option<(String, &'static str)> {
    let (what, sha) = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => ("win-x64-shared-MD-Release", "3e971a04b2e0ba4dfa53d381a006367ce8c9f5f09b4ae00043e9845c2baded22"),
        ("macos", _) => ("osx-universal2-shared", "2249f97f10df7d828af1b0d10e3d1eeaa2198b60b9a999a7ed853c150181ccfd"),
        ("linux", "x86_64") => ("linux-x64-shared", "c0bdb7907d3a74bba1d55d22bf4d9fa75586cf1530614ebe88a27b9118e015c4"),
        ("linux", "aarch64") => ("linux-aarch64-shared-cpu", "4e3734f82bc1379fd91f219f5869c7e9d03b7a4f7561907d8abca4849c51a789"),
        _ => return None,
    };
    Some((format!("sherpa-onnx-v{SHERPA}-{what}.tar.bz2"), sha))
}

fn sherpa_dir() -> Option<String> {
    sherpa_asset().map(|(f, _)| f.trim_end_matches(".tar.bz2").to_string())
}

/// Download and unpack Kokoro (about 370 MB) unless it is already there.
pub async fn install(progress: &dyn Fn(&str)) -> Result<String> {
    let home = home();
    if let Some(k) = find_in(&home) {
        return Ok(format!("✓ Kokoro is already installed in {}", k.model.parent().unwrap_or(&home).display()));
    }
    let (sherpa, sherpa_sha) =
        sherpa_asset().with_context(|| format!("Kokoro has no ready-made program for {} {}", std::env::consts::OS, std::env::consts::ARCH))?;
    std::fs::create_dir_all(&home)?;
    let gh = "https://github.com/k2-fsa/sherpa-onnx/releases/download";
    let program = home.join(sherpa_dir().unwrap_or_default());
    let parts = [
        (format!("{gh}/v{SHERPA}/{sherpa}"), sherpa, sherpa_sha, program.join("bin").join(exe_name()).is_file(), program),
        (format!("{gh}/tts-models/{MODEL}.tar.bz2"), format!("{MODEL}.tar.bz2"), MODEL_SHA, model_ok(&home), home.join(MODEL)),
    ];
    for (url, file, sha, done, unpacked) in parts {
        if done {
            continue;
        }
        let _ = std::fs::remove_dir_all(&unpacked); // a half-unpacked earlier try
        let archive = home.join(&file);
        progress(&format!("downloading {file}"));
        download(&url, &archive, sha).await?;
        progress(&format!("unpacking {file}"));
        let tar = if cfg!(windows) { std::env::var("SystemRoot").map_or("tar".into(), |r| format!("{r}\\System32\\tar.exe")) } else { "tar".into() };
        let out =
            Command::new(&tar).arg("-xjf").arg(&archive).current_dir(&home).stdin(Stdio::null()).output().await.with_context(|| format!("cannot run {tar}"))?;
        if !out.status.success() {
            bail!("unpacking {file} failed: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        let _ = std::fs::remove_file(&archive);
    }
    let k = find_in(&home).context("Kokoro was unpacked but its files are not where expected")?;
    Ok(format!("✓ Kokoro installed in {}", k.model.parent().unwrap_or(&home).display()))
}

async fn download(url: &str, to: &Path, sha: &str) -> Result<()> {
    let client = reqwest::Client::builder().connect_timeout(std::time::Duration::from_secs(15)).build()?;
    let mut r = client.get(url).send().await?.error_for_status().with_context(|| format!("download failed: {url}"))?;
    let part = to.with_extension("part");
    let mut f = std::fs::File::create(&part)?;
    let mut hash = Sha256::new();
    while let Some(chunk) = r.chunk().await? {
        hash.update(&chunk);
        std::io::Write::write_all(&mut f, &chunk)?;
    }
    drop(f);
    let got = hex::encode(hash.finalize());
    if got != sha {
        let _ = std::fs::remove_file(&part);
        bail!("{url} did not match its published checksum, so it was deleted (got {got})");
    }
    std::fs::rename(&part, to)?;
    Ok(())
}

/// Speak `text` into `wav` (24 kHz mono).
pub async fn speak(text: &str, name: &str, speed: f64, wav: &Path) -> Result<()> {
    let k = find().context("Kokoro is not installed: run `reelscript-mcp install-kokoro` (a one-time 370 MB download)")?;
    let name = voice(name).with_context(|| format!("Kokoro has no voice '{name}'. Voices: {}", VOICES.join(", ")))?;
    let lexicon = if name.starts_with('b') { "lexicon-gb-en.txt" } else { "lexicon-us-en.txt" };
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4));
    let arg = |flag: &str, p: PathBuf| format!("--{flag}={}", p.display());
    let out = Command::new(&k.exe)
        .arg(arg("kokoro-model", k.model.join("model.onnx")))
        .arg(arg("kokoro-voices", k.model.join("voices.bin")))
        .arg(arg("kokoro-tokens", k.model.join("tokens.txt")))
        .arg(arg("kokoro-data-dir", k.model.join("espeak-ng-data")))
        .arg(arg("kokoro-lexicon", k.model.join(lexicon)))
        .arg(format!("--kokoro-length-scale={:.3}", 1.0 / speed.max(0.1)))
        .arg(format!("--num-threads={threads}"))
        .arg(format!("--sid={}", sid(name).unwrap_or(3)))
        .arg(arg("output-filename", wav.to_path_buf()))
        .arg(text.split_whitespace().collect::<Vec<_>>().join(" "))
        .stdin(Stdio::null())
        .output()
        .await
        .with_context(|| format!("cannot run {}", k.exe.display()))?;
    if !out.status.success() || !wav.exists() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("Kokoro failed: {}", err.trim().lines().last().unwrap_or("no output"));
    }
    Ok(())
}

/// Part of the narration cache key, so a different Kokoro never reuses old audio.
pub fn version() -> String {
    format!("{SHERPA}/{MODEL}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voices_by_full_or_short_name() {
        assert_eq!(voice("af_heart"), Some("af_heart"));
        assert_eq!(voice(" Heart "), Some("af_heart"));
        assert_eq!(voice("michael"), Some("am_michael"));
        assert_eq!(voice("am"), None);
        assert_eq!(voice("nobody"), None);
        // speaker ids from sherpa-onnx's table for kokoro-multi-lang-v1_0
        assert_eq!((sid("af_heart"), sid("am_michael"), sid("bm_lewis")), (Some(3), Some(16), Some(27)));
    }

    #[test]
    fn found_only_when_complete() {
        let Some(dir) = sherpa_dir() else { return };
        let h = std::env::temp_dir().join(format!("reelscript-kokoro-{}", std::process::id()));
        let bin = h.join(dir).join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(h.join(MODEL)).unwrap();
        std::fs::write(bin.join(exe_name()), "x").unwrap();
        for f in ["model.onnx", "voices.bin", "tokens.txt"] {
            std::fs::write(h.join(MODEL).join(f), "x").unwrap();
        }
        assert!(find_in(&h).is_none());
        std::fs::write(h.join(MODEL).join("lexicon-us-en.txt"), "x").unwrap();
        assert!(find_in(&h).is_some());
        let _ = std::fs::remove_dir_all(h);
    }
}
