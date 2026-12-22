//! MCP tools. Descriptions double as the script reference, so an agent needs no extra docs.

use crate::runner::{self, Request};
use crate::tts;
use rmcp::handler::server::{router::tool::ToolRouter, wrapper::Parameters};
use rmcp::{ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;

pub const RECORD_DOC: &str = r#"Record a narrated browser video (demo, training, or test evidence) from a short line script in ONE call. Returns only file paths and a one-line quality report; no screenshots. Narration is cached, so re-rendering an edited script is cheap. Pass `script` text, or `file` (a .reel path) to re-render without resending it.
Settings (optional): @mode demo|training|test (training adds captions and slower pacing; test makes it fast with pass/fail toasts) · @url BASE · @voice auto|kokoro[:af_heart]|openai[:coral]|elevenlabs[:id|name]|piper[:name|file.onnx]|service[:name]|system[:name]|command|none · @style TONE (voice direction or mood, for openai and service) · @speed 1 (after the first step, @speed and @style change only the lines below them; `@speed default` goes back) · @model NAME (the voice's model, e.g. a service's fast one) · @viewport 1280x720 · @scale 1.5 (output = viewport×scale, so 1920x1080) · @captions on|off · @music FILE [-22dB] (auto-ducked) · @lufs -16 · @format mp4|webm|mkv · @master on (24-bit WAV) · @profile NAME (a saved login) · @dark on (otherwise always light) · @headed on · @pace 1 · @onfail stop|continue · @title TEXT · @out NAME · @init FILE (JavaScript run in every page before its own, e.g. to swap real names for sample ones) · @deny REGEX (privacy guard: if matching text is ever on screen the render fails and no video is kept) · @motion off (by default a very slow push-in and ease-back keeps a static page from looking frozen)
Steps, one per line (# starts a comment):
 goto URL · say TEXT (speak, then continue) · say& TEXT (keep running steps while speaking; mark words with {braces} and each following action waits for its word: say& Click {Closed} to see finished tasks; the next say waits for this one to finish) · sync (wait for the narration to finish, e.g. before a step that belongs to the next sentence) · play AUDIOFILE [caption]
 click T · dblclick T · hover T · type T "text" · fill T "text" · press Enter|Tab|Control+A · select T "Option" · check T · uncheck T · upload T FILE
 scroll down|up|right|left [px] · scroll top|bottom · scroll T · wait 1.5s · wait T · wait hidden T · wait url PART · wait idle
 zoom T [1.6x] (camera moves in on it, then pushes in slowly while the narrator talks) · pan T · zoom off
 title [3s] Heading | Subtitle (with a time it hides itself) · chapter NAME · note T "callout" · note off · highlight T · spotlight T · spotlight off
 expect T [visible|hidden|checked|enabled|disabled] · expect T text "x" · expect url PART · expect text "x" · shot NAME · js CODE (top-level await works)
T (target) can be visible text or a label ("Sign in", Email), a role plus a name (button "Save", link "Docs"), or a CSS/XPath selector (#id, .cls, tr.row, tbody tr, [name=q], //a; css=… forces CSS). Add nth=2 for the second match. ${ENV} expands inside values, and ${UPPER_CASE} names inside js and goto, which keeps secrets out of scripts. On failure, the result lists nearby element names. Use inspect_page to discover targets and check_script for a fast dry run."#;

#[derive(Deserialize, JsonSchema)]
pub struct RecordArgs {
    /// The .reel script text (omit if `file` is given)
    #[serde(default)]
    pub script: Option<String>,
    /// Path to a .reel script file; relative paths in the script resolve against its folder
    #[serde(default)]
    pub file: Option<String>,
    /// Output file (.mp4/.webm/.mkv) or folder. Default: ~/Videos/ReelScript/<name>
    #[serde(default)]
    pub out: Option<String>,
    /// Narrator for this video only (voice name, .onnx file or provider); see set_voice to change the default
    #[serde(default)]
    pub voice: Option<String>,
    /// Also write NAME.timeline.json: each step's start and end, narration times and word-timed clicks, to measure sync
    #[serde(default)]
    pub timeline: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct VoiceArgs {
    /// A Piper .onnx file or its folder, a speech service's key file (.txt holding its URL and key; pass the path, don't read it), the name of a listed voice, provider[:voice] (kokoro:af_heart, openai:nova), or auto
    #[serde(default)]
    pub voice: String,
    /// The speech service's model to use from now on (`default` = the one in its key file); voice may then be empty
    #[serde(default)]
    pub model: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct CheckArgs {
    #[serde(default)]
    pub script: Option<String>,
    #[serde(default)]
    pub file: Option<String>,
    /// Really wait (`wait 2s`, slow page loads, full timeouts) for pages that load in stages; still no recording or narration
    #[serde(default)]
    pub live: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct InspectArgs {
    /// Page URL
    pub url: String,
    /// Max elements to list (default 60)
    #[serde(default)]
    pub max: Option<usize>,
    /// Saved login profile name (see save_login)
    #[serde(default)]
    pub profile: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct LoginArgs {
    /// Sign-in page URL
    pub url: String,
    /// Profile name to save the session under
    pub profile: String,
}

#[derive(Clone)]
pub struct Reel {
    tool_router: ToolRouter<Self>,
    busy: Arc<Mutex<()>>,
}

fn load(script: Option<String>, file: Option<String>) -> Result<(String, PathBuf, Option<String>), String> {
    match (script, file) {
        (Some(s), _) if !s.trim().is_empty() => Ok((s, std::env::current_dir().unwrap_or_default(), None)),
        (_, Some(f)) => {
            let p = PathBuf::from(&f);
            let text = std::fs::read_to_string(&p).map_err(|e| format!("cannot read {f}: {e}"))?;
            let base = p.parent().map(|x| x.to_path_buf()).unwrap_or_default();
            let name = p.file_stem().map(|s| s.to_string_lossy().to_string());
            Ok((text, base, name))
        }
        _ => Err("pass `script` or `file`".into()),
    }
}

fn log(msg: &str) {
    eprintln!("[reelscript] {msg}");
}

#[tool_router(router = tool_router)]
impl Reel {
    pub fn new() -> Self {
        Self { tool_router: Self::tool_router(), busy: Arc::new(Mutex::new(())) }
    }

    #[tool(name = "record_video", description = RECORD_DOC)]
    async fn record_video(&self, Parameters(a): Parameters<RecordArgs>) -> Result<String, String> {
        let (script, base, name) = load(a.script, a.file)?;
        let _g = self.busy.lock().await;
        let req = Request { script, base_dir: base, out: a.out, default_name: name, check_only: false, live: false, voice: a.voice, timeline: a.timeline.then(String::new) };
        match runner::render(req, &log).await {
            Ok(r) if r.ok() => Ok(r.summary()),
            Ok(r) => Err(r.summary()),
            Err(e) => Err(format!("{e:#}")),
        }
    }

    #[tool(
        name = "check_script",
        description = "Dry-run a .reel script at full speed with no recording or narration. Finds broken targets, failed expects and syntax errors in seconds. Same arguments as record_video, plus live: true for pages that load in stages (it then honours waits and full timeouts)."
    )]
    async fn check_script(&self, Parameters(a): Parameters<CheckArgs>) -> Result<String, String> {
        let (script, base, name) = load(a.script, a.file)?;
        let _g = self.busy.lock().await;
        let req = Request { script, base_dir: base, out: None, default_name: name, check_only: true, live: a.live, voice: None, timeline: None };
        match runner::render(req, &log).await {
            Ok(r) if r.ok() => Ok(r.summary()),
            Ok(r) => Err(r.summary()),
            Err(e) => Err(format!("{e:#}")),
        }
    }

    #[tool(
        name = "inspect_page",
        description = "List a page's visible interactive elements as ready-to-use script targets, one per line (e.g. button \"Sign in\", textbox \"Email\", link \"Docs\" → /docs). Much cheaper than a screenshot or DOM dump."
    )]
    async fn inspect_page(&self, Parameters(a): Parameters<InspectArgs>) -> Result<String, String> {
        runner::inspect(&a.url, a.max.unwrap_or(60).clamp(5, 300), a.profile.as_deref(), 1280, 720).await.map_err(|e| format!("{e:#}"))
    }

    #[tool(
        name = "list_voices",
        description = "Show which narration voices and providers are available, and the provider `@voice auto` will pick."
    )]
    async fn list_voices(&self) -> String {
        tts::list_voices().await
    }

    #[tool(
        name = "set_voice",
        description = "Change the default narrator for all future videos, e.g. to a Piper voice file or a speech service. Speaks a test line first and keeps the old voice if that fails. Returns a sample to listen to."
    )]
    async fn set_voice(&self, Parameters(a): Parameters<VoiceArgs>) -> Result<String, String> {
        tts::set_voice(&a.voice, None, a.model.as_deref()).await.map_err(|e| format!("{e:#}"))
    }

    #[tool(
        name = "save_login",
        description = "Open a visible browser window so the USER can sign in to a site themselves. The session is saved under a profile name for later scripts (@profile NAME). It returns once the user closes the window. Never type credentials on the user's behalf."
    )]
    async fn save_login(&self, Parameters(a): Parameters<LoginArgs>) -> Result<String, String> {
        runner::save_login(&a.url, &a.profile, 15).await.map_err(|e| format!("{e:#}"))
    }
}

#[tool_handler(
    router = self.tool_router,
    name = "reelscript",
    instructions = "Make narrated browser videos (demos, training, test evidence) from short line scripts. Workflow: inspect_page (optional) → write script → check_script → record_video. Re-render via `file` so you don't resend the script."
)]
impl ServerHandler for Reel {}
