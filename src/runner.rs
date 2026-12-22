//! Executes a parsed script: drives the browser, records, and assembles the final video.

use crate::audio::{self, Bus};
use crate::browser::{LaunchOpts, Tab};
use crate::media::{self, Cue, MixPlan};
use crate::recorder::Recorder;
use crate::runs;
use crate::script::{self, Cmd, Expect, Settings, Step, Target};
use crate::tts::{self, Clip};
use anyhow::{Context, Result, anyhow, bail};
use chromiumoxide::cdp::browser_protocol::input::DispatchMouseEventType;
use futures::StreamExt;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub struct Request {
    pub script: String,
    pub base_dir: PathBuf,
    pub out: Option<String>,
    pub default_name: Option<String>,
    pub check_only: bool,
    /// With `check_only`: really wait (waits, page loads, full timeouts), still without recording or narration
    pub live: bool,
    /// Narrate this one recording with another voice (wins over the script's `@voice`)
    pub voice: Option<String>,
    /// Write a timeline of every step (planned and actual times) as JSON: `Some("")` = next to the video
    pub timeline: Option<String>,
}

pub struct Failure {
    pub line: usize,
    pub raw: String,
    pub msg: String,
}

#[derive(Default)]
pub struct Report {
    pub video: Option<PathBuf>,
    pub srt: Option<PathBuf>,
    pub vtt: Option<PathBuf>,
    pub master: Option<PathBuf>,
    pub shots: Vec<PathBuf>,
    pub duration: f64,
    pub size: (u32, u32),
    pub fps: u32,
    pub format: String,
    pub lufs: Option<String>,
    pub tp: Option<String>,
    pub voice: String,
    pub has_audio: bool,
    pub chapters: usize,
    pub steps_total: usize,
    pub steps_ok: usize,
    pub expects: (usize, usize),
    pub failures: Vec<Failure>,
    pub check_only: bool,
    pub elapsed: f64,
    /// stretches of 2 s or more where the picture did not change
    pub still: Vec<(f64, f64)>,
    pub motion: bool,
    pub timeline: Option<PathBuf>,
    /// how the render was stopped before it finished (no video was written)
    pub stopped: Option<String>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.failures.is_empty()
    }
    pub fn summary(&self) -> String {
        let mut s = String::new();
        if let Some(why) = &self.stopped {
            return format!("■ stopped by {why} after {}/{} steps; no video was written", self.steps_ok, self.steps_total);
        }
        if self.check_only {
            s += &format!(
                "{} check: {}/{} steps ran ok{} ({:.1}s)\n",
                if self.ok() { "✓" } else { "✗" },
                self.steps_ok,
                self.steps_total,
                if self.expects.1 > 0 { format!(", {}/{} expects passed", self.expects.0, self.expects.1) } else { String::new() },
                self.elapsed
            );
        } else if let Some(v) = &self.video {
            let mins = (self.duration / 60.0).floor();
            let audio = match (self.has_audio, self.format.as_str()) {
                (false, _) => "no audio track",
                (_, "webm") => "Opus 256k 48kHz",
                (_, "mkv") => "FLAC lossless 48kHz",
                _ => "AAC 320k 48kHz",
            };
            let loud = match (&self.lufs, &self.tp) {
                (Some(l), Some(t)) => format!(", {l} LUFS / {t} dBTP, voice {}", self.voice),
                _ => String::new(),
            };
            s += &format!(
                "{} video: {}\n  {}×{} {}fps, {}:{:04.1}, {vc}/{audio}{loud}\n",
                if self.ok() { "✓" } else { "⚠" },
                v.display(),
                self.size.0,
                self.size.1,
                self.fps,
                mins,
                self.duration - mins * 60.0,
                vc = if self.format == "webm" { "VP9" } else { "H.264" }
            );
            let mut extra = vec![];
            if let Some(p) = &self.srt {
                extra.push(format!("captions {}", p.file_name().unwrap_or_default().to_string_lossy()));
            }
            if let Some(p) = &self.master {
                extra.push(format!("master {}", p.file_name().unwrap_or_default().to_string_lossy()));
            }
            if self.chapters > 0 {
                extra.push(format!("{} chapters", self.chapters));
            }
            extra.push(format!("steps {}/{}", self.steps_ok, self.steps_total));
            if self.expects.1 > 0 {
                extra.push(format!("expects {}/{} passed", self.expects.0, self.expects.1));
            }
            extra.push(format!("rendered in {:.0}s", self.elapsed));
            s += &format!("  {}\n", extra.join(" · "));
            if !self.still.is_empty() {
                let total: f64 = self.still.iter().map(|(a, b)| b - a).sum();
                let list: Vec<String> = self.still.iter().take(6).map(|(a, b)| format!("{}–{}", clock(*a), clock(*b))).collect();
                s += &format!(
                    "  ⚠ the picture stands still for 2 s or more {} time(s), {total:.1}s in all: {}{}{}\n",
                    self.still.len(),
                    list.join(", "),
                    if self.still.len() > 6 { ", …" } else { "" },
                    if self.motion { "" } else { " (`@motion on` keeps a static page moving)" }
                );
            }
            if let Some(t) = &self.timeline {
                s += &format!("  timeline {}\n", t.display());
            }
        }
        for p in &self.shots {
            s += &format!("  shot {}\n", p.display());
        }
        for f in &self.failures {
            s += &format!("✗ line {} `{}`: {}\n", f.line, f.raw, f.msg);
        }
        s.trim_end().to_string()
    }
}

fn clock(t: f64) -> String {
    format!("{}:{:04.1}", (t / 60.0).floor(), t - (t / 60.0).floor() * 60.0)
}

fn r3(t: f64) -> f64 {
    (t * 1000.0).round() / 1000.0
}

pub fn output_dir() -> PathBuf {
    std::env::var_os("REELSCRIPT_OUTPUT_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::video_dir().map(|d| d.join("ReelScript")))
        .or_else(|| dirs::home_dir().map(|d| d.join("Videos").join("ReelScript")))
        .unwrap_or_else(|| std::env::temp_dir().join("ReelScript"))
}

pub fn profile_dir(name: &str) -> PathBuf {
    if name.contains('/') || name.contains('\\') {
        return PathBuf::from(name);
    }
    dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("reelscript").join("profiles").join(name)
}

fn resolve_path(base: &Path, p: &str) -> PathBuf {
    let pb = PathBuf::from(p);
    if pb.is_absolute() { pb } else { base.join(pb) }
}

enum Sound {
    Voice(PathBuf),
    Sfx(&'static str, u64),
}

struct Run<'a> {
    tab: &'a Tab,
    s: Settings,
    check: bool,
    live: bool,
    /// when the marked `{words}` of the sentence being spoken are said; each waits for the next action
    word_cues: VecDeque<f64>,
    /// how long the title card must stay (its own duration, else 1.4 s)
    title_min: f64,
    /// the @deny pattern that matched, if any: the recording is then thrown away
    denied: Option<String>,
    t0: Instant,
    cursor: (f64, f64),
    narration_end: f64,
    caption_gen: Arc<AtomicU64>,
    sounds: Vec<(f64, Sound)>,
    cues: Vec<Cue>,
    chapters: Vec<(f64, String)>,
    title_since: Option<f64>,
    /// the card hides itself (`title 3s …`)
    title_auto: bool,
    clips: HashMap<String, Clip>,
    base: PathBuf,
    out_dir: PathBuf,
    name: String,
    shots: Vec<PathBuf>,
    expects: (usize, usize),
    seed: u64,
    /// one entry per step: when it started and ended, and for narration and word-timed actions when they happened
    timeline: Vec<Value>,
    /// when the current step's click (or other press) landed
    hit: Option<f64>,
    /// when the current step's narration plays: (start, seconds)
    voice_at: Option<(f64, f64)>,
}

struct Found {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    in_view: bool,
}

impl Found {
    fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
    fn rect(&self) -> Value {
        json!({ "x": self.x, "y": self.y, "w": self.w, "h": self.h })
    }
}

fn found_from(v: &Value) -> Found {
    Found {
        x: v["x"].as_f64().unwrap_or(0.0),
        y: v["y"].as_f64().unwrap_or(0.0),
        w: v["w"].as_f64().unwrap_or(0.0),
        h: v["h"].as_f64().unwrap_or(0.0),
        in_view: v["inView"].as_bool().unwrap_or(true),
    }
}

impl<'a> Run<'a> {
    fn now(&self) -> f64 {
        self.t0.elapsed().as_secs_f64()
    }
    fn timeout(&self) -> Duration {
        Duration::from_millis(self.s.timeout_ms)
    }
    async fn dwell(&self, ms: f64) {
        if !self.check && ms > 0.0 {
            tokio::time::sleep(Duration::from_millis((ms * self.s.pace) as u64)).await;
        }
    }
    fn sfx(&mut self, kind: &'static str) {
        let on = if kind == "key" { self.s.keys } else { self.s.clicks };
        if on && !self.check {
            self.seed += 1;
            let at = self.now();
            self.sounds.push((at, Sound::Sfx(kind, self.seed)));
        }
    }

    async fn find(&self, t: &Target) -> Result<Found> {
        let start = Instant::now();
        let call = format!("find({})", serde_json::to_string(t)?);
        loop {
            let v = self.tab.rs(&call).await?;
            if !v.is_null() {
                return Ok(found_from(&v));
            }
            if start.elapsed() > self.timeout() {
                let sug = self.tab.rs(&format!("suggest({}, 6)", serde_json::to_string(t)?)).await.unwrap_or(Value::Null);
                let list: Vec<String> = sug.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
                if list.is_empty() {
                    bail!("no visible element matches {t} (use inspect_page to list targets)");
                }
                bail!("no visible element matches {t}. Nearby: {}", list.join(", "));
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }

    /// Find and smoothly scroll into view.
    async fn locate(&self, t: &Target) -> Result<Found> {
        let f = self.find(t).await?;
        if f.in_view {
            return Ok(f);
        }
        let r = self.tab.rs("reveal()").await?;
        let mut nf = found_from(&r);
        nf.in_view = true;
        Ok(nf)
    }

    async fn move_cursor(&mut self, x: f64, y: f64) -> Result<()> {
        if self.s.cursor && !self.check {
            let d = ((x - self.cursor.0).powi(2) + (y - self.cursor.1).powi(2)).sqrt();
            let ms = ((320.0 + d * 0.55).clamp(380.0, 1100.0) * self.s.pace.max(0.3)) as u64;
            self.tab.rs(&format!("moveTo({x},{y},{ms})")).await?;
        }
        self.tab.mouse(DispatchMouseEventType::MouseMoved, x, y, 0).await.ok();
        self.cursor = (x, y);
        Ok(())
    }

    async fn click(&mut self, t: &Target, count: i64) -> Result<()> {
        let f = self.locate(t).await?;
        let (x, y) = f.center();
        self.move_cursor(x, y).await?;
        // rest on the target first so viewers see where the click lands, then press visibly
        self.dwell(240.0).await;
        self.sfx("click");
        self.hit = Some(self.now());
        if !self.check {
            self.tab.rs(&format!("ripple({x},{y})")).await.ok();
            self.dwell(110.0).await;
        }
        self.tab.click_at(x, y, count).await?;
        tokio::time::sleep(Duration::from_millis(120)).await;
        self.tab.settle(self.timeout()).await;
        self.dwell(420.0).await;
        Ok(())
    }

    async fn wait_narration(&self) {
        let rem = self.narration_end - self.now();
        if rem > 0.0 && !self.check {
            tokio::time::sleep(Duration::from_secs_f64(rem)).await;
        }
    }

    async fn say(&mut self, text: &str, clip: Option<(PathBuf, f64)>, wait: bool, marks: &[f64]) -> Result<()> {
        self.wait_narration().await;
        self.word_cues.clear();
        if self.check {
            return Ok(());
        }
        let at = self.now();
        let dur = match &clip {
            Some((p, d)) => {
                self.sounds.push((at, Sound::Voice(p.clone())));
                *d
            }
            None => (text.chars().count() as f64 / 15.0).max(1.2), // silent narration (voice none)
        };
        // Speech is close to even per letter, so a word's place in the text is a good guess at its time.
        self.word_cues.extend(marks.iter().map(|m| at + dur * m));
        let cues = if text.trim().is_empty() { vec![] } else { media::chunk_caption(text, at, dur) };
        if self.s.captions && !cues.is_empty() {
            let my_gen = self.caption_gen.fetch_add(1, Ordering::SeqCst) + 1;
            let g = self.caption_gen.clone();
            let page = self.tab.page.clone();
            let parts: Vec<(String, f64)> = cues.iter().map(|c| (c.text.clone(), c.end - c.start)).collect();
            tokio::spawn(async move {
                for (txt, d) in parts {
                    if g.load(Ordering::SeqCst) != my_gen {
                        return;
                    }
                    let _ = page.evaluate(format!("window.__rs && window.__rs.caption({})", serde_json::to_string(&txt).unwrap())).await;
                    tokio::time::sleep(Duration::from_secs_f64(d)).await;
                }
                if g.load(Ordering::SeqCst) == my_gen {
                    let _ = page.evaluate("window.__rs && window.__rs.caption(null)").await;
                }
            });
        }
        self.cues.extend(cues);
        self.voice_at = Some((at, dur));
        self.narration_end = at + dur + self.s.gap_ms as f64 / 1000.0;
        if wait {
            self.wait_narration().await;
        }
        Ok(())
    }

    async fn hide_title_if_needed(&mut self, step: &Cmd) -> Result<()> {
        if let (Some(since), false) = (self.title_since, passive(step)) {
            let shown = self.now() - since;
            if self.title_auto && shown >= self.title_min {
                self.title_since = None; // it already hid itself
                return Ok(());
            }
            if shown < self.title_min && !self.check {
                tokio::time::sleep(Duration::from_secs_f64(self.title_min - shown)).await;
            }
            self.tab.rs("title(null)").await.ok();
            self.title_since = None;
            self.dwell(450.0).await;
        }
        Ok(())
    }

    /// An action that a `{word}` in the sentence being spoken is timing: start it so it lands on the word.
    async fn wait_for_word(&mut self, step: &Cmd) -> Option<f64> {
        if passive(step) || matches!(step, Cmd::Js(_) | Cmd::Shot(_) | Cmd::Expect(_)) {
            return None;
        }
        let at = self.word_cues.pop_front()?;
        {
            // the cursor's trip (about half a second) and its pause on the target come before the click
            let pointer = matches!(step, Cmd::Click(_) | Cmd::DblClick(_) | Cmd::Hover(_) | Cmd::Check(..) | Cmd::Select(..) | Cmd::Type(..) | Cmd::Fill(..));
            let lead = if pointer { 0.55 + 0.24 * self.s.pace } else { 0.1 };
            let rem = at - lead - self.now();
            if rem > 0.0 && !self.check {
                tokio::time::sleep(Duration::from_secs_f64(rem)).await;
            }
        }
        Some(at)
    }

    async fn expect(&mut self, e: &Expect) -> Result<()> {
        self.expects.1 += 1;
        let start = Instant::now();
        let limit = self.timeout();
        let desc;
        let mut last_seen = String::new();
        loop {
            let (ok, d) = match e {
                Expect::Visible(t) => (self.tab.rs(&format!("find({})", serde_json::to_string(t)?)).await?.is_object(), format!("{t} visible")),
                Expect::Hidden(t) => (!self.tab.rs(&format!("exists({})", serde_json::to_string(t)?)).await?.as_bool().unwrap_or(false), format!("{t} hidden")),
                Expect::Url(u) => {
                    let href = self.tab.js("location.href").await?.as_str().unwrap_or("").to_string();
                    last_seen = format!("url is {href}");
                    (href.contains(u.as_str()), format!("url contains {u}"))
                }
                Expect::Title(u) => {
                    let t = self.tab.js("document.title").await?.as_str().unwrap_or("").to_string();
                    last_seen = format!("title is \"{t}\"");
                    (t.to_lowercase().contains(&u.to_lowercase()), format!("title contains \"{u}\""))
                }
                Expect::PageText(x) => {
                    let t = self.tab.rs("pageText()").await?.as_str().unwrap_or("").to_lowercase();
                    (t.contains(&x.to_lowercase()), format!("page shows \"{x}\""))
                }
                Expect::Checked(t, want) | Expect::Enabled(t, want) => {
                    let is_checked = matches!(e, Expect::Checked(..));
                    let d = format!("{t} {}", match (is_checked, want) {
                        (true, true) => "checked",
                        (true, false) => "unchecked",
                        (false, true) => "enabled",
                        (false, false) => "disabled",
                    });
                    let found = self.tab.rs(&format!("find({})", serde_json::to_string(t)?)).await?;
                    if found.is_null() {
                        last_seen = format!("{t} not found");
                        (false, d)
                    } else {
                        let st = self.tab.rs("lastState()").await?;
                        let v = st[if is_checked { "checked" } else { "enabled" }].as_bool().unwrap_or(false);
                        last_seen = format!("it is {}", if v == *want { "ok" } else { "not" });
                        (v == *want, d)
                    }
                }
                Expect::Text(t, x) | Expect::Value(t, x) => {
                    let key = if matches!(e, Expect::Value(..)) { "value" } else { "text" };
                    let exact = key == "value" || x.is_empty();
                    let d = if x.is_empty() { format!("{t} {key} is empty") } else { format!("{t} {key} {} \"{x}\"", if exact { "is" } else { "contains" }) };
                    let found = self.tab.rs(&format!("find({})", serde_json::to_string(t)?)).await?;
                    if found.is_null() {
                        last_seen = format!("{t} not found");
                        (false, d)
                    } else {
                        let st = self.tab.rs("lastState()").await?;
                        let v = st[key].as_str().unwrap_or("").to_string();
                        last_seen = format!("{key} is \"{}\"", v.chars().take(80).collect::<String>());
                        (text_matches(&v, x, exact), d)
                    }
                }
            };
            if ok {
                desc = d;
                break;
            }
            if start.elapsed() > limit {
                let msg = if last_seen.is_empty() { format!("expected {d}") } else { format!("expected {d}; {last_seen}") };
                if !self.check {
                    self.tab.rs(&format!("toast({}, 'fail', 0)", serde_json::to_string(&format!("✗ {msg}"))?)).await.ok();
                    tokio::time::sleep(Duration::from_millis(1800)).await;
                }
                bail!(msg);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        self.expects.0 += 1;
        if self.s.mode == "test" && !self.check {
            self.tab.rs(&format!("toast({}, 'pass', 1300)", serde_json::to_string(&format!("✓ {desc}"))?)).await.ok();
            self.dwell(500.0).await;
        }
        Ok(())
    }

    async fn exec(&mut self, step: &Step) -> Result<()> {
        let reached = self.now();
        let cue = self.wait_for_word(&step.cmd).await;
        let start = self.now();
        self.hit = None;
        self.voice_at = None;
        let r = self.exec_step(step).await;
        if !self.check {
            let mut e = json!({ "line": step.line, "step": step.raw, "start": r3(start), "end": r3(self.now()) });
            if let Some(c) = cue {
                e["reached"] = json!(r3(reached));
                e["word"] = json!(r3(c));
            }
            if let Some(h) = self.hit {
                e["hit"] = json!(r3(h));
                if let Some(c) = cue {
                    e["late"] = json!(r3(h - c));
                }
            }
            if let Some((a, d)) = self.voice_at {
                e["voice"] = json!([r3(a), r3(a + d)]);
            }
            if let Err(err) = &r {
                e["error"] = json!(format!("{err:#}"));
            }
            self.timeline.push(e);
        }
        r
    }

    async fn exec_step(&mut self, step: &Step) -> Result<()> {
        self.hide_title_if_needed(&step.cmd).await?;
        if !self.check {
            self.tab.rs(&format!("sync({},{},{},{})", self.cursor.0, self.cursor.1, self.s.cursor, self.s.motion)).await.ok();
        }
        self.guard().await?;
        self.run_step(step).await?;
        self.guard().await
    }

    /// `@deny`: fail as soon as text matching a pattern has been on screen.
    async fn guard(&mut self) -> Result<()> {
        if self.s.deny.is_empty() {
            return Ok(());
        }
        let hit = self.tab.rs(&format!("guard({})", serde_json::to_string(&self.s.deny)?)).await?;
        if let Some(p) = hit.as_str() {
            self.denied = Some(p.to_string());
            bail!("privacy guard: text matching @deny /{p}/ appeared on screen");
        }
        Ok(())
    }

    async fn run_step(&mut self, step: &Step) -> Result<()> {
        match &step.cmd {
            Cmd::Goto(u) => {
                let url = match (&self.s.url, u.contains("://") || u.starts_with("about:") || u.starts_with("data:") || u.starts_with("file:")) {
                    (_, true) => u.clone(),
                    (Some(base), false) => format!("{}/{}", base.trim_end_matches('/'), u.trim_start_matches('/')),
                    (None, false) if Path::new(u).exists() || self.base.join(u).exists() => {
                        let p = resolve_path(&self.base, u);
                        format!("file:///{}", p.canonicalize().unwrap_or(p).display().to_string().trim_start_matches(r"\\?\").replace('\\', "/"))
                    }
                    (None, false) => format!("https://{u}"),
                };
                self.tab.goto(&url, self.timeout()).await?;
                self.dwell(350.0).await;
            }
            Cmd::Say { text, wait, marks, tone } => {
                let clip = self.clips.get(&clip_key(text, tone)).map(|c| (c.path.clone(), c.seconds));
                self.say(text, clip, *wait, marks).await?;
            }
            Cmd::Play { path, caption, wait } => {
                let clip = self.clips.get(&format!("file:{path}")).map(|c| (c.path.clone(), c.seconds));
                self.say(caption.as_deref().unwrap_or(""), clip, *wait, &[]).await?;
            }
            Cmd::Sync => self.wait_narration().await,
            Cmd::Click(t) => self.click(t, 1).await?,
            Cmd::DblClick(t) => self.click(t, 2).await?,
            Cmd::Hover(t) => {
                let f = self.locate(t).await?;
                let (x, y) = f.center();
                self.move_cursor(x, y).await?;
                self.dwell(450.0).await;
            }
            Cmd::Type(t, text) | Cmd::Fill(t, text) => {
                let fill = matches!(step.cmd, Cmd::Fill(..));
                self.click(t, 1).await?;
                self.tab.rs("focusLast()").await.ok();
                if fill {
                    self.tab.rs("clearLast()").await.ok();
                }
                let mut jitter: u64 = 7;
                for ch in text.chars() {
                    self.tab.type_char(ch).await?;
                    if !fill && !self.check {
                        if ch != ' ' {
                            self.sfx("key");
                        }
                        jitter = jitter.wrapping_mul(1103515245).wrapping_add(12345);
                        let base = self.s.typing_ms as f64;
                        let d = base * (0.7 + ((jitter >> 16) % 60) as f64 / 100.0);
                        tokio::time::sleep(Duration::from_millis(d as u64)).await;
                    }
                }
                self.dwell(300.0).await;
            }
            Cmd::Press(k) => {
                self.sfx("key");
                self.tab.press(k).await?;
                tokio::time::sleep(Duration::from_millis(100)).await;
                self.tab.settle(self.timeout()).await;
                self.dwell(250.0).await;
            }
            Cmd::Select(t, v) => {
                let f = self.locate(t).await?;
                let (x, y) = f.center();
                self.move_cursor(x, y).await?;
                let native = self.tab.rs(&format!("selectLast({})", serde_json::to_string(v)?)).await?;
                if native.as_bool() == Some(true) {
                    self.sfx("click");
                    self.hit = Some(self.now());
                    if !self.check {
                        self.tab.rs(&format!("ripple({x},{y})")).await.ok();
                    }
                    self.dwell(500.0).await;
                } else {
                    // custom dropdown: open it, then click the option by text
                    self.click(t, 1).await?;
                    let opt = Target { kind: "text", q: v.clone(), role: None, nth: 0 };
                    self.click(&opt, 1).await?;
                }
            }
            Cmd::Check(t, want) => {
                self.find(t).await?;
                let st = self.tab.rs("lastState()").await?;
                if st["checked"].as_bool().unwrap_or(false) != *want {
                    self.click(t, 1).await?;
                } else {
                    let f = self.locate(t).await?;
                    let (x, y) = f.center();
                    self.move_cursor(x, y).await?;
                    self.dwell(300.0).await;
                }
            }
            Cmd::Upload(t, files) => {
                let f = self.locate(t).await?;
                let (x, y) = f.center();
                self.move_cursor(x, y).await?;
                let paths: Vec<PathBuf> = files.split(',').map(|p| resolve_path(&self.base, p.trim())).collect();
                for p in &paths {
                    if !p.exists() {
                        bail!("upload file not found: {}", p.display());
                    }
                }
                self.tab.upload_last(&paths).await?;
                self.sfx("click");
                self.dwell(500.0).await;
            }
            Cmd::ScrollBy(dx, dy) => {
                let (x, y) = if self.cursor.0 < 0.0 { (self.s.vw as f64 / 2.0, self.s.vh as f64 / 2.0) } else { self.cursor };
                let steps = 10;
                for _ in 0..steps {
                    self.tab.wheel(x, y, *dx as f64 / steps as f64, *dy as f64 / steps as f64).await?;
                    if !self.check {
                        tokio::time::sleep(Duration::from_millis((32.0 * self.s.pace.max(0.4)) as u64)).await;
                    }
                }
                self.tab.rs("settleScroll()").await.ok();
                self.dwell(300.0).await;
            }
            Cmd::ScrollEdge(bottom) => {
                self.tab.rs(&format!("scrollEdge({bottom})")).await?;
                self.tab.rs("settleScroll()").await.ok();
                self.dwell(300.0).await;
            }
            Cmd::ScrollTo(t) => {
                self.locate(t).await?;
                self.dwell(300.0).await;
            }
            Cmd::WaitMs(ms) => {
                if !self.check || self.live {
                    tokio::time::sleep(Duration::from_millis(*ms)).await;
                }
            }
            Cmd::WaitFor(t) => {
                self.find(t).await?;
            }
            Cmd::WaitGone(t) => {
                let start = Instant::now();
                while self.tab.rs(&format!("exists({})", serde_json::to_string(t)?)).await?.as_bool().unwrap_or(false) {
                    if start.elapsed() > self.timeout() {
                        bail!("{t} is still visible");
                    }
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
            }
            Cmd::WaitUrl(part) => {
                let start = Instant::now();
                loop {
                    let href = self.tab.js("location.href").await?.as_str().unwrap_or("").to_string();
                    if href.contains(part.as_str()) {
                        break;
                    }
                    if start.elapsed() > self.timeout() {
                        bail!("url never contained '{part}' (now {href})");
                    }
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
                self.tab.settle(self.timeout()).await;
            }
            Cmd::WaitIdle => self.tab.settle(self.timeout()).await,
            Cmd::Title(t, dur) => match t {
                Some((h, p)) => {
                    let hide = if self.check { 1 } else { dur.unwrap_or(0) };
                    self.tab.rs(&format!("title({},{},{hide})", serde_json::to_string(h)?, serde_json::to_string(p)?)).await?;
                    self.title_since = Some(self.now());
                    self.title_min = dur.map_or(1.4, |d| d as f64 / 1000.0);
                    self.title_auto = dur.is_some();
                    self.dwell(500.0).await;
                }
                None => {
                    self.tab.rs("title(null)").await?;
                    self.title_since = None;
                    self.dwell(450.0).await;
                }
            },
            Cmd::Chapter(name) => {
                let at = self.now();
                self.chapters.push((at, name.clone()));
                if self.s.lower_thirds && !self.check {
                    self.tab.rs(&format!("chapter({}, 2800)", serde_json::to_string(name)?)).await.ok();
                }
            }
            Cmd::Note(n) => match n {
                Some((t, text)) => {
                    let f = self.locate(t).await?;
                    self.tab.rs(&format!("note({},{})", f.rect(), serde_json::to_string(text)?)).await?;
                    self.dwell(400.0).await;
                }
                None => {
                    self.tab.rs("note(null)").await?;
                }
            },
            Cmd::Highlight(t, ms) => {
                let f = self.locate(t).await?;
                self.tab.rs(&format!("hl({},{})", f.rect(), (*ms as f64 * self.s.pace.max(0.3)) as u64)).await?;
                self.dwell(300.0).await;
            }
            Cmd::Spotlight(t) => match t {
                Some(t) => {
                    let f = self.locate(t).await?;
                    self.tab.rs(&format!("spot({})", f.rect())).await?;
                    self.dwell(500.0).await;
                }
                None => {
                    self.tab.rs("spot(null)").await?;
                    self.dwell(400.0).await;
                }
            },
            Cmd::Zoom(t, level) => {
                let r = match t {
                    Some(t) => self.locate(t).await?.rect(),
                    None => Value::Null,
                };
                let ms = if self.check { 0 } else { (1000.0 * self.s.pace.clamp(0.6, 1.4)) as u64 };
                self.tab.rs(&format!("camera({r},{},{ms})", level.map_or("null".into(), |l| l.to_string()))).await?;
                if !self.check {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
                self.dwell(250.0).await;
            }
            Cmd::Pan(t) => {
                let r = self.locate(t).await?.rect();
                let ms = if self.check { 0 } else { (900.0 * self.s.pace.clamp(0.6, 1.4)) as u64 };
                self.tab.rs(&format!("camera({r},null,{ms})")).await?;
                if !self.check {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
                self.dwell(250.0).await;
            }
            Cmd::Expect(e) => self.expect(e).await?,
            Cmd::Shot(name) => {
                let safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
                let p = self.out_dir.join(format!("{}.{}.png", self.name, safe));
                self.tab.screenshot(&p).await?;
                self.shots.push(p);
            }
            Cmd::Js(code) => {
                self.tab.js_user(code).await?;
                self.tab.settle(self.timeout()).await;
            }
        }
        Ok(())
    }
}

/// Steps that don't touch the page: narration, waits, cards.
fn passive(c: &Cmd) -> bool {
    matches!(c, Cmd::Say { .. } | Cmd::Play { .. } | Cmd::Sync | Cmd::WaitMs(_) | Cmd::Chapter(_) | Cmd::Title(..))
}

/// A narration line and how it is spoken (a mid-script `@speed`/`@style` makes a different clip).
fn clip_key(text: &str, tone: &script::Tone) -> String {
    if *tone == script::Tone::default() { text.to_string() } else { format!("{:?}|{:?}|{text}", tone.speed, tone.style) }
}

fn sanitize(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '-' }).collect();
    s.trim_matches('-').to_string()
}

/// Render (or with `check_only`, dry-run) a script. `reelscript-mcp stop` (or Ctrl+C on the command
/// line) ends it early: the browser closes, unfinished files are deleted and no video is written.
pub async fn render(req: Request, progress: &(dyn Fn(&str) + Send + Sync)) -> Result<Report> {
    let started = Instant::now();
    let reg = runs::Registration::new(req.default_name.as_deref().unwrap_or("script"));
    let total = script::parse(&req.script).map(|p| p.steps.len()).unwrap_or(0);
    let check_only = req.check_only;
    let done = std::sync::atomic::AtomicUsize::new(0);
    let r = tokio::select! {
        r = render_inner(req, progress, &reg, &done) => r,
        why = reg.stopped() => Ok(Report {
            stopped: Some(why.to_string()),
            steps_total: total,
            steps_ok: done.load(Ordering::SeqCst),
            check_only,
            elapsed: started.elapsed().as_secs_f64(),
            ..Default::default()
        }),
    };
    // the render (and its browser and ffmpeg) is dropped by now; remove what it left half-written
    reg.clean().await;
    r
}

/// The address the script opens first, when it is a web address worth checking before starting.
fn start_url(steps: &[Step], s: &Settings) -> Option<(usize, String)> {
    let web = |u: &str| u.starts_with("http://") || u.starts_with("https://");
    match steps.first().map(|st| &st.cmd) {
        Some(Cmd::Goto(u)) if web(u) => Some((0, u.clone())),
        Some(Cmd::Goto(u)) if !u.contains("://") && !u.starts_with("about:") && !u.starts_with("data:") => {
            s.url.as_ref().filter(|b| web(b)).map(|b| (0, format!("{}/{}", b.trim_end_matches('/'), u.trim_start_matches('/'))))
        }
        Some(Cmd::Goto(_)) => None,
        _ => s.url.clone().filter(|u| web(u)).map(|u| (0, u)),
    }
}

/// A quick look at the start page, so a server that is down is reported before the browser starts.
async fn reachable(url: &str) -> std::result::Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .danger_accept_invalid_certs(true) // local development servers often use their own certificates
        .build()
        .map_err(|e| e.to_string())?;
    match client.get(url).send().await {
        Ok(r) if r.status().is_server_error() => Err(format!("it answered HTTP {}", r.status())),
        Ok(_) => Ok(()),
        Err(e) if e.is_timeout() => Err("it did not answer within 8 s".into()),
        Err(e) => {
            let mut root: &dyn std::error::Error = &e;
            while let Some(next) = root.source() {
                root = next;
            }
            Err(root.to_string())
        }
    }
}

async fn render_inner(req: Request, progress: &(dyn Fn(&str) + Send + Sync), reg: &runs::Registration, done: &std::sync::atomic::AtomicUsize) -> Result<Report> {
    let started = Instant::now();
    let parsed = script::parse(&req.script)?;
    let mut s = parsed.settings.clone();
    let steps = parsed.steps;
    if req.check_only {
        s.pace = 0.0;
        s.typing_ms = 0;
        if !req.live {
            s.timeout_ms = s.timeout_ms.min(4000);
        }
    }

    // ---- is the start page there at all? ----
    if let Some((i, url)) = start_url(&steps, &s) {
        progress(&format!("checking {url}"));
        if let Err(why) = reachable(&url).await {
            let st = &steps[i.min(steps.len().saturating_sub(1))];
            let failures = vec![Failure { line: st.line, raw: st.raw.clone(), msg: format!("start page not reachable: {url} ({why})") }];
            return Ok(Report { failures, steps_total: steps.len(), check_only: req.check_only, elapsed: started.elapsed().as_secs_f64(), ..Default::default() });
        }
    }

    // ---- output location ----
    let (out_dir, name) = {
        let ext_ok = |p: &Path| p.extension().map(|e| ["mp4", "webm", "mkv"].contains(&e.to_string_lossy().to_lowercase().as_str())).unwrap_or(false);
        match req.out.as_deref().or(s.out.as_deref()) {
            Some(o) if ext_ok(Path::new(o)) => {
                let p = resolve_path(&req.base_dir, o);
                s.format = p.extension().unwrap().to_string_lossy().to_lowercase();
                (p.parent().map(Path::to_path_buf).unwrap_or_else(output_dir), p.file_stem().unwrap().to_string_lossy().to_string())
            }
            Some(o) if o.contains('/') || o.contains('\\') => (resolve_path(&req.base_dir, o), req.default_name.clone().unwrap_or_else(|| "reel".into())),
            Some(o) => (output_dir(), sanitize(o)),
            None => {
                let n = req.default_name.clone().or(s.title.as_ref().map(|t| sanitize(t))).unwrap_or_else(|| {
                    format!("reel-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0))
                });
                (output_dir(), n)
            }
        }
    };
    std::fs::create_dir_all(&out_dir).with_context(|| format!("creating {}", out_dir.display()))?;
    let work = out_dir.join(format!(".{name}.work"));
    reg.set_out(&out_dir.join(format!("{name}.{}", s.format)));
    reg.leave(&work);

    // ---- narration (synthesized up front, in parallel, cached) ----
    if let Some(v) = &req.voice {
        s.voice = tts::override_spec(v)?;
    }
    let mut voice = tts::resolve(&s.voice, s.speed, s.style.clone())?;
    voice.model = s.model.clone().or(voice.model);
    let mut clips: HashMap<String, Clip> = HashMap::new();
    if !req.check_only {
        media::ffmpeg().await?;
        // each line with the voice settings in force where it is (`@speed`/`@style` can change mid-script)
        let lines: Vec<(String, String, tts::Voice)> = {
            let mut v: Vec<(String, String, tts::Voice)> = steps
                .iter()
                .filter_map(|st| match &st.cmd {
                    Cmd::Say { text, tone, .. } => {
                        let mut vc = voice.clone();
                        vc.speed = tone.speed.unwrap_or(vc.speed);
                        vc.style = match &tone.style {
                            Some(x) if x.is_empty() => None,
                            Some(x) => Some(x.clone()),
                            None => vc.style,
                        };
                        Some((clip_key(text, tone), text.clone(), vc))
                    }
                    _ => None,
                })
                .collect();
            v.sort_by(|a, b| a.0.cmp(&b.0));
            v.dedup_by(|a, b| a.0 == b.0);
            v
        };
        if voice.provider != "none" && !lines.is_empty() {
            progress(&format!("synthesizing {} narration line(s) with {}", lines.len(), voice.provider));
            let results: Vec<(String, String, Result<Clip>)> = futures::stream::iter(lines.into_iter().map(|(k, t, v)| async move {
                let r = tts::synth(&t, &v).await;
                (k, t, r)
            }))
            .buffer_unordered(4)
            .collect()
            .await;
            for (k, t, r) in results {
                let c = r.with_context(|| format!("narration \"{}\"", t.chars().take(60).collect::<String>()))?;
                clips.insert(k, c);
            }
        }
        for st in &steps {
            if let Cmd::Play { path, .. } = &st.cmd {
                let p = resolve_path(&req.base_dir, path);
                let c = tts::prepare_file(&p).await?;
                clips.insert(format!("file:{path}"), c);
            }
        }
        if let Some(m) = &s.music {
            let p = resolve_path(&req.base_dir, m);
            if !p.exists() {
                bail!("music file not found: {}", p.display());
            }
        }
    }

    // ---- page set-up scripts: @init FILE lines, then REELSCRIPT_INIT_SCRIPT ----
    let mut init = vec![];
    let env_init = std::env::var("REELSCRIPT_INIT_SCRIPT").ok().filter(|p| !p.trim().is_empty());
    for (p, from_env) in s.init.iter().map(|p| (p.clone(), false)).chain(env_init.map(|p| (p, true))) {
        let path = if from_env { PathBuf::from(&p) } else { resolve_path(&req.base_dir, &p) };
        init.push(std::fs::read_to_string(&path).with_context(|| format!("init script {}", path.display()))?);
    }

    // ---- browser ----
    progress("launching browser");
    let tab = Tab::launch(&LaunchOpts {
        vw: s.vw,
        vh: s.vh,
        scale: s.scale,
        headed: s.headed,
        dark: s.dark,
        browser: s.browser.clone(),
        profile_dir: s.profile.as_deref().map(profile_dir),
        init,
    })
    .await?;
    if let Some(p) = tab.temp_profile() {
        reg.leave(p);
    }

    let out_w = ((s.vw as f64 * s.scale).round() as u32) & !1;
    let out_h = ((s.vh as f64 * s.scale).round() as u32) & !1;
    let mut run = Run {
        tab: &tab,
        s: s.clone(),
        check: req.check_only,
        live: req.live,
        word_cues: VecDeque::new(),
        title_min: 1.4,
        title_auto: false,
        denied: None,
        t0: Instant::now(),
        cursor: (s.vw as f64 * 0.55, s.vh as f64 * 0.62),
        narration_end: 0.0,
        caption_gen: Arc::new(AtomicU64::new(0)),
        sounds: vec![],
        cues: vec![],
        chapters: vec![],
        title_since: None,
        clips,
        base: req.base_dir.clone(),
        out_dir: out_dir.clone(),
        name: name.clone(),
        shots: vec![],
        expects: (0, 0),
        seed: 0,
        timeline: vec![],
        hit: None,
        voice_at: None,
    };

    let mut failures: Vec<Failure> = vec![];
    let mut ok_steps = 0usize;

    // Pre-roll: perform the opening navigation before recording so the video never starts blank.
    // `js` steps right after it are page setup (hiding a banner, say), so viewers shouldn't see them happen.
    let mut first = 0;
    let pre: Result<()> = async {
        if let Some(Cmd::Goto(_)) = steps.first().map(|s| &s.cmd) {
            run.exec(&steps[0]).await?;
            first = 1;
            while let Some(Cmd::Js(_)) = steps.get(first).map(|s| &s.cmd) {
                run.exec(&steps[first]).await?;
                first += 1;
            }
        } else if let Some(u) = s.url.clone() {
            run.tab.goto(&u, run.timeout()).await?;
        } else {
            run.tab
                .page
                .set_content("<html><body style='margin:0;background:#0b1120'></body></html>")
                .await
                .map_err(|e| anyhow!("{e}"))?;
        }
        Ok(())
    }
    .await;
    if let Err(e) = pre {
        tab.close().await;
        if let Some(st) = steps.get(first).or(steps.first()) {
            failures.push(Failure { line: st.line, raw: st.raw.clone(), msg: format!("{e:#}") });
        }
        return Ok(Report { failures, steps_total: steps.len(), check_only: req.check_only, elapsed: started.elapsed().as_secs_f64(), ..Default::default() });
    }
    ok_steps += first;

    // ---- record ----
    std::fs::create_dir_all(&work)?;
    let rec = if req.check_only {
        None
    } else {
        run.tab.rs(&format!("sync({},{},{},{})", run.cursor.0, run.cursor.1, s.cursor, s.motion)).await.ok();
        progress("recording");
        let r = Recorder::start(&tab.page, out_w, out_h, s.fps, &work.join("video.mkv")).await?;
        run.t0 = r.t0;
        // the opening steps ran before the recording started
        for e in &mut run.timeline {
            e["start"] = json!(0.0);
            e["end"] = json!(0.0);
            e["before_recording"] = json!(true);
        }
        tokio::time::sleep(Duration::from_millis(s.lead_ms)).await;
        Some(r)
    };

    for (i, st) in steps.iter().enumerate().skip(first) {
        progress(&format!("step {}/{}: {}", i + 1, steps.len(), st.raw.chars().take(60).collect::<String>()));
        match run.exec(st).await {
            Ok(()) => {
                ok_steps += 1;
                done.store(ok_steps, Ordering::SeqCst);
            }
            Err(e) => {
                failures.push(Failure { line: st.line, raw: st.raw.clone(), msg: format!("{e:#}") });
                if run.s.stop_on_fail || run.denied.is_some() {
                    break;
                }
            }
        }
    }
    // the narration and closing frames could still show it, so check once more at the end
    if run.denied.is_none() && !run.s.deny.is_empty() {
        run.wait_narration().await;
        if let Err(e) = run.guard().await {
            failures.push(Failure { line: steps.last().map_or(0, |s| s.line), raw: "(end of script)".into(), msg: format!("{e:#}") });
        }
    }
    if run.denied.is_some() {
        // never keep a recording that showed text the script said must not appear
        if let Some(rec) = rec {
            let _ = rec.stop().await;
        }
        drop(run);
        tab.close().await;
        let _ = std::fs::remove_dir_all(&work);
        if let Some(f) = failures.last_mut() {
            f.msg += "; the recording was deleted and no video was written";
        }
        return Ok(Report { failures, steps_total: steps.len(), steps_ok: ok_steps, check_only: req.check_only, elapsed: started.elapsed().as_secs_f64(), ..Default::default() });
    }

    let mut report = Report {
        steps_total: steps.len(),
        steps_ok: ok_steps,
        expects: run.expects,
        shots: run.shots.clone(),
        check_only: req.check_only,
        size: (out_w, out_h),
        fps: s.fps,
        format: s.format.clone(),
        voice: voice.label_with_model(),
        ..Default::default()
    };

    let Some(rec) = rec else {
        tab.close().await;
        let _ = std::fs::remove_dir_all(&work);
        report.failures = failures;
        report.elapsed = started.elapsed().as_secs_f64();
        return Ok(report);
    };

    // ---- finish recording ----
    run.wait_narration().await;
    run.caption_gen.fetch_add(1, Ordering::SeqCst);
    tab.rs("caption(null)").await.ok();
    if run.title_since.is_some() {
        let shown = run.now() - run.title_since.unwrap();
        if shown < 1.4 {
            tokio::time::sleep(Duration::from_secs_f64(1.4 - shown)).await;
        }
    }
    tokio::time::sleep(Duration::from_millis(s.tail_ms)).await;
    let (duration, capture) = rec.stop().await?;
    let timeline = std::mem::take(&mut run.timeline);
    let sounds = std::mem::take(&mut run.sounds);
    let cues = std::mem::take(&mut run.cues);
    let chapters = std::mem::take(&mut run.chapters);
    drop(run);
    tab.close().await;

    // ---- audio bus (lossless, sample-accurate) ----
    progress("mixing audio");
    let mut bus = Bus::new(duration);
    let mut cache: HashMap<PathBuf, audio::Pcm> = HashMap::new();
    let mut has_voice = false;
    for (at, snd) in &sounds {
        match snd {
            Sound::Voice(p) => {
                if !cache.contains_key(p) {
                    cache.insert(p.clone(), audio::read_wav(p)?);
                }
                bus.add(&cache[p], *at, 1.0);
                has_voice = true;
            }
            Sound::Sfx(kind, seed) => {
                let g = if *kind == "key" { 0.35 } else { 0.55 };
                bus.add(&audio::sfx(kind, *seed), *at, g);
            }
        }
    }
    let music = s.music.as_ref().map(|m| (resolve_path(&req.base_dir, m), s.music_db));
    let has_audio = !bus.is_silent() || music.is_some();
    let bus_wav = work.join("bus.wav");
    audio::write_wav(&bus_wav, &bus.pcm)?;
    let plan = MixPlan { bus_wav: bus_wav.clone(), music, duration, lufs: s.lufs, true_peak: s.true_peak };
    let normalize = has_voice || plan.music.is_some();

    let base_out = out_dir.join(&name);
    let video_out = out_dir.join(format!("{name}.{}", s.format));
    // written under another name and renamed when complete, so the video's name only ever means a finished video
    let part = out_dir.join(format!("{name}.{}.part", s.format));
    reg.leave(&part);
    if !cues.is_empty() {
        let srt = base_out.with_extension("srt");
        let vtt = base_out.with_extension("vtt");
        media::write_srt(&srt, &cues)?;
        media::write_vtt(&vtt, &cues)?;
        report.srt = Some(srt);
        report.vtt = Some(vtt);
    }
    let chapters_file = if chapters.is_empty() {
        None
    } else {
        let p = work.join("chapters.txt");
        media::write_chapters(&p, &chapters, duration)?;
        Some(p)
    };
    let master = if s.master && has_audio { Some(out_dir.join(format!("{name}.master.wav"))) } else { None };

    progress("encoding");
    let measured = if has_audio && normalize { Some(media::measure(&plan).await?) } else { None };
    let loud = media::finalize(media::FinalSpec {
        video: &work.join("video.mkv"),
        out: &part,
        format: &s.format,
        crf: s.crf,
        audio: if has_audio { Some(&plan) } else { None },
        loudness: measured,
        master_wav: master.as_deref(),
        chapters: chapters_file.as_deref(),
        title: s.title.as_deref(),
    })
    .await?;
    if let Some(l) = loud {
        report.lufs = Some(l.output_i);
        report.tp = Some(l.output_tp);
    }
    std::fs::rename(&part, &video_out).or_else(|_| {
        let _ = std::fs::remove_file(&video_out);
        std::fs::rename(&part, &video_out)
    })
    .with_context(|| format!("moving the finished video to {}", video_out.display()))?;
    reg.keep(&part);
    let _ = std::fs::remove_dir_all(&work);

    // ---- stretches where the picture stands still ----
    progress("checking for still picture");
    report.still = media::still_stretches(&video_out, 2.0, duration).await.unwrap_or_default();
    report.motion = s.motion;

    if let Some(t) = &req.timeline {
        let path = if t.is_empty() { out_dir.join(format!("{name}.timeline.json")) } else { resolve_path(&req.base_dir, t) };
        let lates: Vec<f64> = timeline.iter().filter_map(|e| e["late"].as_f64()).collect();
        let doc = json!({
            "video": video_out.display().to_string(),
            "duration": r3(duration),
            "steps": timeline,
            "captions": cues.iter().map(|c| json!({ "start": r3(c.start), "end": r3(c.end), "text": c.text })).collect::<Vec<_>>(),
            "chapters": chapters.iter().map(|(t, n)| json!({ "start": r3(*t), "name": n })).collect::<Vec<_>>(),
            "still": report.still.iter().map(|(a, b)| json!([r3(*a), r3(*b)])).collect::<Vec<_>>(),
            "word_timing": {
                "actions": lates.len(),
                "latest": lates.iter().cloned().fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.max(x)))),
                "earliest": lates.iter().cloned().fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.min(x)))),
            },
            "capture": {
                "frames_from_browser": capture.frames,
                "max_lag_ms": capture.max_lag_ms.round(),
                "mean_lag_ms": capture.mean_lag_ms.round(),
                "stalled_frames": capture.stalled_frames,
            },
        });
        std::fs::write(&path, serde_json::to_string_pretty(&doc)?).with_context(|| format!("writing {}", path.display()))?;
        report.timeline = Some(path);
    }

    report.has_audio = has_audio;
    report.video = Some(video_out);
    report.master = master;
    report.duration = duration;
    report.chapters = chapters.len();
    report.failures = failures;
    report.elapsed = started.elapsed().as_secs_f64();
    Ok(report)
}

/// Compact, selector-ready list of what a page offers.
pub async fn inspect(url: &str, max: usize, profile: Option<&str>, vw: u32, vh: u32) -> Result<String> {
    let tab = Tab::launch(&LaunchOpts { vw, vh, scale: 1.0, headed: false, dark: false, browser: None, profile_dir: profile.map(profile_dir), init: vec![] }).await?;
    let r: Result<String> = async {
        let u = if url.contains("://") || url.starts_with("about:") || url.starts_with("data:") { url.to_string() } else { format!("https://{url}") };
        tab.goto(&u, Duration::from_secs(15)).await?;
        let v = tab.rs(&format!("inspect({max})")).await?;
        let mut s = format!("{} — {}\n", v["title"].as_str().unwrap_or(""), v["url"].as_str().unwrap_or(""));
        for it in v["items"].as_array().cloned().unwrap_or_default() {
            s += it.as_str().unwrap_or("");
            s.push('\n');
        }
        if v["more"].as_bool() == Some(true) {
            s += &format!("… (first {max} shown; ↓ = below the fold)\n");
        }
        Ok(s.trim_end().to_string())
    }
    .await;
    tab.close().await;
    r
}

/// Open a visible browser with a persistent profile so the user can sign in once.
pub async fn save_login(url: &str, profile: &str, max_minutes: u64) -> Result<String> {
    let dir = profile_dir(profile);
    let mut tab = Tab::launch(&LaunchOpts { vw: 1280, vh: 800, scale: 1.0, headed: true, dark: false, browser: None, profile_dir: Some(dir.clone()), init: vec![] }).await?;
    let u = if url.contains("://") { url.to_string() } else { format!("https://{url}") };
    tab.goto(&u, Duration::from_secs(20)).await.ok();
    tab.wait_closed(Duration::from_secs(max_minutes * 60)).await;
    tab.close().await;
    Ok(format!("Profile '{profile}' saved at {}. Use `@profile {profile}` in scripts.", dir.display()))
}

/// `value` checks compare the whole field; `text` checks look for a part, ignoring case.
/// An empty expectation means "is empty": every string contains "", so it could never fail.
fn text_matches(actual: &str, want: &str, exact: bool) -> bool {
    if exact { actual.trim() == want.trim() } else { actual.to_lowercase().contains(&want.to_lowercase()) }
}

#[cfg(test)]
mod tests {
    use super::text_matches;

    #[test]
    fn empty_and_exact_checks_can_fail() {
        assert!(text_matches("", "", true));
        assert!(!text_matches("left over", "", true));
        assert!(text_matches("High", "High", true));
        assert!(!text_matches("Higher", "High", true));
        assert!(text_matches("Task ADDED to list", "task added", false));
    }
}
