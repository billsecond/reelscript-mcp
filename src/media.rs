//! ffmpeg discovery and the final audio/video assembly.

use anyhow::{Context, Result, anyhow, bail};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use tokio::process::Command;

#[derive(Clone, Debug)]
pub struct Ffmpeg {
    pub path: PathBuf,
    pub soxr: bool,
}

static FFMPEG: OnceLock<Ffmpeg> = OnceLock::new();

pub async fn ffmpeg() -> Result<Ffmpeg> {
    if let Some(f) = FFMPEG.get() {
        return Ok(f.clone());
    }
    let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let mut cands: Vec<PathBuf> = vec![];
    if let Ok(p) = std::env::var("FFMPEG_PATH") {
        cands.push(p.into());
    }
    if let Some(path) = std::env::var_os("PATH") {
        for d in std::env::split_paths(&path) {
            cands.push(d.join(exe));
        }
    }
    if cfg!(windows) {
        // winget installs a link here; a server started before the install has a stale PATH.
        if let Some(l) = dirs::data_local_dir() {
            let wg = l.join("Microsoft").join("WinGet");
            cands.push(wg.join("Links").join(exe));
            // portable winget packages: Packages\Gyan.FFmpeg_*\ffmpeg-<ver>-full_build\bin\ffmpeg.exe
            if let Ok(pk) = std::fs::read_dir(wg.join("Packages")) {
                for p in pk.flatten().filter(|p| p.file_name().to_string_lossy().to_lowercase().contains("ffmpeg")) {
                    if let Ok(inner) = std::fs::read_dir(p.path()) {
                        for i in inner.flatten() {
                            cands.push(i.path().join("bin").join(exe));
                        }
                    }
                }
            }
        }
        cands.push(PathBuf::from(r"C:\ProgramData\chocolatey\bin\ffmpeg.exe"));
        if let Some(h) = dirs::home_dir() {
            cands.push(h.join("scoop").join("shims").join(exe));
        }
    } else {
        cands.push("/opt/homebrew/bin/ffmpeg".into());
        cands.push("/usr/local/bin/ffmpeg".into());
        cands.push("/usr/bin/ffmpeg".into());
    }
    for c in cands {
        if !c.exists() {
            continue;
        }
        if let Ok(out) = Command::new(&c).args(["-hide_banner", "-version"]).stdin(Stdio::null()).output().await {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout).to_string();
                let f = Ffmpeg {
                    path: c,
                    soxr: text.contains("--enable-libsoxr"),
                };
                let _ = FFMPEG.set(f.clone());
                return Ok(f);
            }
        }
    }
    bail!(
        "ffmpeg not found. Install it (Windows: `winget install Gyan.FFmpeg`, macOS: `brew install ffmpeg`, Linux: `apt install ffmpeg`) or set FFMPEG_PATH."
    )
}

/// Run ffmpeg, returning stderr. Fails with the tail of stderr.
pub async fn run(args: &[String]) -> Result<String> {
    let f = ffmpeg().await?;
    let out = Command::new(&f.path)
        .arg("-hide_banner")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await
        .context("spawning ffmpeg")?;
    let err = String::from_utf8_lossy(&out.stderr).to_string();
    if !out.status.success() {
        let tail: String = err.lines().rev().take(12).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
        bail!("ffmpeg failed: {tail}");
    }
    Ok(err)
}

/// Highest-quality resampler available (SoX VHQ when ffmpeg has libsoxr).
pub async fn resampler() -> String {
    match ffmpeg().await {
        Ok(f) if f.soxr => "aresample=48000:resampler=soxr:precision=28:cheby=1".into(),
        _ => "aresample=48000:filter_size=256:phase_shift=10:cutoff=0.97".into(),
    }
}

/// Convert any audio to 48 kHz stereo f32 WAV, trimming leading/trailing digital silence.
pub async fn to_master_wav(input_args: &[String], out: &Path, trim: bool) -> Result<()> {
    let mut af = resampler().await;
    if trim {
        af = format!(
            "{af},silenceremove=start_periods=1:start_threshold=-60dB:start_silence=0.03,areverse,silenceremove=start_periods=1:start_threshold=-60dB:start_silence=0.12,areverse"
        );
    }
    let mut args: Vec<String> = vec!["-y".into(), "-loglevel".into(), "error".into()];
    args.extend_from_slice(input_args);
    args.extend(["-af", &af, "-ac", "2", "-c:a", "pcm_f32le", "-ar", "48000"].iter().map(|s| s.to_string()));
    args.push(out.to_string_lossy().into());
    run(&args).await.map(|_| ())
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct Loudness {
    pub input_i: String,
    pub input_tp: String,
    pub input_lra: String,
    pub input_thresh: String,
    #[serde(default)]
    pub output_i: String,
    #[serde(default)]
    pub output_tp: String,
    #[serde(default)]
    pub target_offset: String,
}

fn parse_loudnorm(stderr: &str) -> Result<Loudness> {
    let start = stderr.rfind('{').ok_or_else(|| anyhow!("no loudnorm stats"))?;
    let end = stderr[start..].find('}').ok_or_else(|| anyhow!("bad loudnorm stats"))? + start + 1;
    serde_json::from_str(&stderr[start..end]).context("parsing loudnorm stats")
}

pub struct MixPlan {
    pub bus_wav: PathBuf,
    pub music: Option<(PathBuf, f64)>,
    pub duration: f64,
    pub lufs: f64,
    pub true_peak: f64,
}

/// The audio graph up to (and excluding) loudness normalisation. `bus` / `music` are input indexes.
fn mix_graph(plan: &MixPlan, bus: usize, music: Option<usize>, resample: &str) -> String {
    match (music, &plan.music) {
        (Some(mi), Some((_, db))) => format!(
            "[{bus}:a]asplit=2[v][sc];[{mi}:a]{resample},aformat=sample_fmts=fltp:channel_layouts=stereo,volume={db}dB,atrim=0:{d:.3},afade=t=out:st={fo:.3}:d=1.5[m0];\
             [m0][sc]sidechaincompress=threshold=0.02:ratio=8:attack=25:release=450:makeup=1[m];[v][m]amix=inputs=2:normalize=0:duration=first[mix]",
            d = plan.duration,
            fo = (plan.duration - 1.5).max(0.0)
        ),
        _ => format!("[{bus}:a]anull[mix]"),
    }
}

/// Two-pass EBU R128 loudness normalisation; returns measured stats of pass 1.
pub async fn measure(plan: &MixPlan) -> Result<Loudness> {
    let resample = resampler().await;
    let mut args: Vec<String> = vec!["-nostats".into(), "-i".into(), plan.bus_wav.to_string_lossy().into()];
    let music_idx = if let Some((m, _)) = &plan.music {
        args.extend(["-stream_loop".into(), "-1".into(), "-i".into(), m.to_string_lossy().into()]);
        Some(1)
    } else {
        None
    };
    let graph = format!(
        "{};[mix]loudnorm=I={}:TP={}:LRA=11:print_format=json[out]",
        mix_graph(plan, 0, music_idx, &resample),
        plan.lufs,
        plan.true_peak
    );
    args.extend(["-filter_complex".into(), graph, "-map".into(), "[out]".into(), "-f".into(), "null".into(), "-".into()]);
    let err = run(&args).await?;
    parse_loudnorm(&err)
}

pub struct FinalSpec<'a> {
    pub video: &'a Path,
    pub out: &'a Path,
    pub format: &'a str,
    pub crf: u32,
    pub audio: Option<&'a MixPlan>,
    /// Pass-1 stats; `None` = no loudness normalisation (e.g. only UI click sounds).
    pub loudness: Option<Loudness>,
    pub master_wav: Option<&'a Path>,
    pub chapters: Option<&'a Path>,
    pub title: Option<&'a str>,
}

/// Single final encode: video encoded once from the lossless intermediate, audio normalised
/// (linear gain when possible) and encoded once.
pub async fn finalize(spec: FinalSpec<'_>) -> Result<Option<Loudness>> {
    let resample = resampler().await;
    let mut args: Vec<String> = vec!["-y".into(), "-nostats".into(), "-i".into(), spec.video.to_string_lossy().into()];
    let mut next = 1usize;
    let mut maps: Vec<String> = vec!["-map".into(), "0:v".into()];
    let mut master_map: Option<String> = None;
    if let Some(plan) = spec.audio {
        args.extend(["-i".into(), plan.bus_wav.to_string_lossy().into()]);
        let bus = next;
        next += 1;
        let music = if let Some((mp, _)) = &plan.music {
            args.extend(["-stream_loop".into(), "-1".into(), "-i".into(), mp.to_string_lossy().into()]);
            next += 1;
            Some(next - 1)
        } else {
            None
        };
        let ln = match &spec.loudness {
            Some(m) => format!(
                "loudnorm=I={}:TP={}:LRA=11:measured_I={}:measured_TP={}:measured_LRA={}:measured_thresh={}:offset={}:linear=true:print_format=json",
                plan.lufs, plan.true_peak, m.input_i, m.input_tp, m.input_lra, m.input_thresh, m.target_offset
            ),
            None => "anull".to_string(),
        };
        let tail = if spec.master_wav.is_some() { ",asplit=2[aout][amaster]" } else { "[aout]" };
        let graph = format!("{};[mix]{ln},{resample}{tail}", mix_graph(plan, bus, music, &resample));
        args.extend(["-filter_complex".into(), graph]);
        maps.extend(["-map".into(), "[aout]".into()]);
        if spec.master_wav.is_some() {
            master_map = Some("[amaster]".into());
        }
    }
    let chapters_idx = if let Some(c) = spec.chapters {
        args.extend(["-f".into(), "ffmetadata".into(), "-i".into(), c.to_string_lossy().into()]);
        next += 1;
        Some(next - 1)
    } else {
        None
    };
    args.extend(maps);
    if let Some(ci) = chapters_idx {
        args.extend(["-map_chapters".into(), ci.to_string()]);
    }
    let crf = spec.crf.to_string();
    match spec.format {
        "webm" => args.extend(
            ["-c:v", "libvpx-vp9", "-crf", &(spec.crf + 12).to_string(), "-b:v", "0", "-row-mt", "1", "-deadline", "good", "-cpu-used", "2", "-pix_fmt", "yuv420p", "-c:a", "libopus", "-b:a", "256k", "-ar", "48000"]
                .iter()
                .map(|s| s.to_string()),
        ),
        "mkv" => args.extend(
            ["-c:v", "libx264", "-preset", "slow", "-crf", &crf, "-pix_fmt", "yuv420p", "-tune", "stillimage", "-c:a", "flac", "-compression_level", "8", "-ar", "48000"]
                .iter()
                .map(|s| s.to_string()),
        ),
        _ => args.extend(
            ["-c:v", "libx264", "-preset", "slow", "-crf", &crf, "-pix_fmt", "yuv420p", "-tune", "stillimage", "-c:a", "aac", "-b:a", "320k", "-ar", "48000", "-movflags", "+faststart"]
                .iter()
                .map(|s| s.to_string()),
        ),
    }
    args.extend(["-vf".into(), "setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709".into()]);
    args.extend(["-color_range", "tv", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709"].iter().map(|s| s.to_string()));
    if let Some(t) = spec.title {
        args.extend(["-metadata".into(), format!("title={t}")]);
    }
    // named explicitly: the file is written as `NAME.mp4.part` and renamed once it is complete
    let muxer = match spec.format {
        "webm" => "webm",
        "mkv" => "matroska",
        _ => "mp4",
    };
    args.extend(["-f".into(), muxer.into()]);
    args.push(spec.out.to_string_lossy().into());
    if let (Some(mm), Some(mw)) = (master_map, spec.master_wav) {
        args.extend(["-map".into(), mm, "-c:a".into(), "pcm_s24le".into(), "-ar".into(), "48000".into(), mw.to_string_lossy().into()]);
    }
    let err = run(&args).await?;
    if spec.audio.is_some() && spec.loudness.is_some() { Ok(parse_loudnorm(&err).ok()) } else { Ok(None) }
}

/// Stretches of at least `min` seconds where the picture does not change, the same measure as
/// `ffmpeg -vf freezedetect=n=0.0005:d=MIN`.
pub async fn still_stretches(video: &Path, min: f64, duration: f64) -> Result<Vec<(f64, f64)>> {
    let args: Vec<String> = ["-nostats", "-i", &video.to_string_lossy(), "-an", "-vf", &format!("freezedetect=n=0.0005:d={min}"), "-f", "null", "-"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let err = run(&args).await?;
    Ok(parse_freezes(&err, duration))
}

fn parse_freezes(log: &str, duration: f64) -> Vec<(f64, f64)> {
    let num = |line: &str, key: &str| line.split(key).nth(1).and_then(|r| r.split_whitespace().next()).and_then(|v| v.parse::<f64>().ok());
    let mut out = vec![];
    let mut start: Option<f64> = None;
    for line in log.lines() {
        if let Some(s) = num(line, "freeze_start:") {
            start = Some(s);
        } else if let (Some(e), Some(s)) = (num(line, "freeze_end:"), start) {
            out.push((s, e));
            start = None;
        }
    }
    if let Some(s) = start {
        out.push((s, duration));
    }
    out
}

// ---------------- captions & chapters ----------------

pub struct Cue {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// Split narration into readable caption chunks (≤ 2 lines of ~42 chars), timed by character share.
pub fn chunk_caption(text: &str, start: f64, dur: f64) -> Vec<Cue> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut chunks: Vec<String> = vec![];
    let mut cur = String::new();
    for w in words {
        let would = if cur.is_empty() { w.len() } else { cur.len() + 1 + w.len() };
        let sentence_end = cur.ends_with(['.', '!', '?']) && cur.len() > 30;
        if !cur.is_empty() && (would > 84 || sentence_end) {
            chunks.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(w);
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    let total: usize = chunks.iter().map(|c| c.len()).sum::<usize>().max(1);
    let mut t = start;
    chunks
        .into_iter()
        .map(|c| {
            let d = dur * c.len() as f64 / total as f64;
            let cue = Cue { start: t, end: t + d, text: wrap2(&c) };
            t += d;
            cue
        })
        .collect()
}

fn wrap2(s: &str) -> String {
    if s.len() <= 42 {
        return s.to_string();
    }
    // break at the space closest to the middle
    let mid = s.len() / 2;
    let mut best = None;
    for (i, ch) in s.char_indices() {
        if ch == ' ' && best.is_none_or(|b: usize| (i as isize - mid as isize).abs() < (b as isize - mid as isize).abs()) {
            best = Some(i);
        }
    }
    match best {
        Some(i) => format!("{}\n{}", &s[..i], &s[i + 1..]),
        None => s.to_string(),
    }
}

fn ts(t: f64, sep: char) -> String {
    let ms = (t.max(0.0) * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02}{sep}{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

pub fn write_srt(path: &Path, cues: &[Cue]) -> Result<()> {
    let mut s = String::new();
    for (i, c) in cues.iter().enumerate() {
        s += &format!("{}\n{} --> {}\n{}\n\n", i + 1, ts(c.start, ','), ts(c.end, ','), c.text);
    }
    std::fs::write(path, s)?;
    Ok(())
}

pub fn write_vtt(path: &Path, cues: &[Cue]) -> Result<()> {
    let mut s = String::from("WEBVTT\n\n");
    for c in cues {
        s += &format!("{} --> {}\n{}\n\n", ts(c.start, '.'), ts(c.end, '.'), c.text);
    }
    std::fs::write(path, s)?;
    Ok(())
}

pub fn write_chapters(path: &Path, chapters: &[(f64, String)], duration: f64) -> Result<()> {
    let esc = |s: &str| s.replace('\\', "\\\\").replace('=', "\\=").replace(';', "\\;").replace('#', "\\#").replace('\n', " ");
    let mut s = String::from(";FFMETADATA1\n");
    // MP4 chapter tracks always start at 0:00, so name the opening explicitly.
    let mut all: Vec<(f64, String)> = vec![];
    if chapters.first().is_some_and(|c| c.0 > 1.0) {
        all.push((0.0, "Intro".into()));
    }
    all.extend(chapters.iter().cloned());
    let chapters = &all;
    for (i, (at, title)) in chapters.iter().enumerate() {
        let end = chapters.get(i + 1).map(|c| c.0).unwrap_or(duration);
        s += &format!(
            "[CHAPTER]\nTIMEBASE=1/1000\nSTART={}\nEND={}\ntitle={}\n",
            (at * 1000.0) as u64,
            (end * 1000.0) as u64,
            esc(title)
        );
    }
    std::fs::write(path, s)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freezes_are_read_from_the_log() {
        let log = "[freezedetect @ 0x1] lavfi.freezedetect.freeze_start: 2.5\n[freezedetect @ 0x1] lavfi.freezedetect.freeze_duration: 3\n\
                   [freezedetect @ 0x1] lavfi.freezedetect.freeze_end: 5.5\n[freezedetect @ 0x1] lavfi.freezedetect.freeze_start: 40\n";
        assert_eq!(parse_freezes(log, 42.0), vec![(2.5, 5.5), (40.0, 42.0)]);
    }
}
