//! The `.reel` line script: one action per line, settings as `@key value`.

use anyhow::{Result, bail};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct Target {
    pub kind: &'static str, // "sel" | "role" | "text"
    pub q: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub nth: usize,
}

impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.kind {
            "role" => write!(f, "{} \"{}\"", self.role.as_deref().unwrap_or(""), self.q),
            "sel" | "auto" => write!(f, "{}", self.q),
            _ => write!(f, "\"{}\"", self.q),
        }?;
        if self.nth > 0 {
            write!(f, " nth={}", self.nth)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub enum Expect {
    Visible(Target),
    Hidden(Target),
    Checked(Target, bool),
    Enabled(Target, bool),
    Text(Target, String),
    Value(Target, String),
    Url(String),
    PageText(String),
    Title(String),
}

/// How one line is spoken, when a mid-script `@speed` or `@style` changed it. None = the script's setting.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tone {
    pub speed: Option<f64>,
    /// Some("") = no style for these lines
    pub style: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Cmd {
    Goto(String),
    /// `marks`: where each `{word}` falls in the sentence (0..1), so the next actions wait for it.
    Say { text: String, wait: bool, marks: Vec<f64>, tone: Tone },
    Play { path: String, caption: Option<String>, wait: bool },
    Sync,
    Click(Target),
    DblClick(Target),
    Hover(Target),
    Type(Target, String),
    Fill(Target, String),
    Press(String),
    Select(Target, String),
    Check(Target, bool),
    Upload(Target, String),
    /// (dx, dy) in pixels
    ScrollBy(i64, i64),
    ScrollEdge(bool),
    ScrollTo(Target),
    WaitMs(u64),
    WaitFor(Target),
    WaitGone(Target),
    WaitUrl(String),
    WaitIdle,
    /// heading, subtitle, and how long it stays (None: until the next action)
    Title(Option<(String, String)>, Option<u64>),
    /// Camera: zoom onto a target (None = back to the whole page) at a level (None = 1.6, or the current one for `pan`)
    Zoom(Option<Target>, Option<f64>),
    Pan(Target),
    Chapter(String),
    Note(Option<(Target, String)>),
    Highlight(Target, u64),
    Spotlight(Option<Target>),
    Expect(Expect),
    Shot(String),
    Js(String),
}

#[derive(Clone, Debug)]
pub struct Step {
    pub line: usize,
    pub raw: String,
    pub cmd: Cmd,
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub mode: String,
    pub url: Option<String>,
    pub vw: u32,
    pub vh: u32,
    pub scale: f64,
    pub fps: u32,
    pub voice: String,
    pub speed: f64,
    pub style: Option<String>,
    pub captions: bool,
    pub cursor: bool,
    pub clicks: bool,
    pub keys: bool,
    pub lower_thirds: bool,
    /// a very slow push-in and ease-back whenever nothing else moves, so the picture never freezes
    pub motion: bool,
    pub typing_ms: u64,
    pub pace: f64,
    pub gap_ms: u64,
    pub lead_ms: u64,
    pub tail_ms: u64,
    pub lufs: f64,
    pub true_peak: f64,
    pub format: String,
    pub master: bool,
    pub crf: u32,
    pub music: Option<String>,
    pub music_db: f64,
    pub headed: bool,
    pub profile: Option<String>,
    pub dark: bool,
    pub browser: Option<String>,
    pub out: Option<String>,
    pub stop_on_fail: bool,
    pub timeout_ms: u64,
    pub title: Option<String>,
    /// Voice model (service, openai, elevenlabs); None = the saved or default one
    pub model: Option<String>,
    /// Scripts run in every page before its own scripts (`@init FILE`, repeatable)
    pub init: Vec<String>,
    /// Privacy guard: fail and keep no video if text matching any of these appears (`@deny REGEX`, repeatable)
    pub deny: Vec<String>,
}

impl Settings {
    pub fn for_mode(mode: &str) -> Settings {
        let mut s = Settings {
            mode: mode.to_string(),
            url: None,
            vw: 1280,
            vh: 720,
            scale: 1.5,
            fps: 30,
            voice: "auto".into(),
            speed: 1.0,
            style: None,
            captions: false,
            cursor: true,
            clicks: true,
            keys: true,
            lower_thirds: true,
            motion: true,
            typing_ms: 55,
            pace: 1.0,
            gap_ms: 350,
            lead_ms: 600,
            tail_ms: 1200,
            lufs: -16.0,
            true_peak: -1.5,
            format: "mp4".into(),
            master: false,
            crf: 16,
            music: None,
            music_db: -22.0,
            headed: false,
            profile: None,
            dark: false,
            browser: None,
            out: None,
            stop_on_fail: true,
            timeout_ms: 10_000,
            title: None,
            model: None,
            init: vec![],
            deny: vec![],
        };
        match mode {
            "training" => {
                s.captions = true;
                s.typing_ms = 75;
                s.pace = 1.2;
                s.gap_ms = 500;
            }
            "test" => {
                s.clicks = false;
                s.keys = false;
                s.typing_ms = 18;
                s.pace = 0.55;
                s.gap_ms = 200;
                s.lead_ms = 300;
                s.tail_ms = 800;
                s.crf = 20;
            }
            _ => {}
        }
        s
    }

    fn set(&mut self, key: &str, val: &str) -> Result<()> {
        let on = |v: &str| matches!(v.to_lowercase().as_str(), "on" | "true" | "yes" | "1" | "");
        let num = |v: &str| v.trim().trim_end_matches("ms").parse::<f64>().map_err(|_| anyhow::anyhow!("@{key}: '{v}' is not a number"));
        match key {
            "mode" => {}
            "url" | "base" => self.url = Some(val.to_string()),
            "viewport" | "size" => {
                let (w, h) = val.split_once(['x', 'X']).ok_or_else(|| anyhow::anyhow!("@{key}: use WIDTHxHEIGHT"))?;
                self.vw = w.trim().parse()?;
                self.vh = h.trim().parse()?;
            }
            "scale" => self.scale = num(val)?.clamp(0.5, 4.0),
            "fps" => self.fps = (num(val)? as u32).clamp(10, 60),
            "voice" => self.voice = val.to_string(),
            "speed" => self.speed = num(val)?.clamp(0.5, 2.0),
            "style" => self.style = Some(val.to_string()),
            "captions" => self.captions = on(val),
            "cursor" => self.cursor = on(val),
            "clicks" => self.clicks = on(val),
            "keys" => self.keys = on(val),
            "lowerthirds" | "chapters" => self.lower_thirds = on(val),
            "motion" => self.motion = on(val),
            "typing" => self.typing_ms = num(val)? as u64,
            "pace" => self.pace = num(val)?.clamp(0.0, 4.0),
            "gap" => self.gap_ms = num(val)? as u64,
            "lead" => self.lead_ms = num(val)? as u64,
            "tail" => self.tail_ms = num(val)? as u64,
            "lufs" | "loudness" => self.lufs = num(val)?.clamp(-36.0, -9.0),
            "truepeak" | "tp" => self.true_peak = num(val)?.clamp(-9.0, 0.0),
            "format" => {
                let f = val.to_lowercase();
                if !["mp4", "webm", "mkv"].contains(&f.as_str()) {
                    bail!("@format must be mp4, webm or mkv");
                }
                self.format = f;
            }
            "master" => self.master = on(val),
            "crf" | "quality" => self.crf = (num(val)? as u32).clamp(0, 40),
            "music" => {
                let mut parts = val.rsplitn(2, ' ');
                let last = parts.next().unwrap_or("");
                match (last.parse::<f64>(), parts.next()) {
                    (Ok(db), Some(path)) => {
                        self.music = Some(path.trim().trim_matches('"').to_string());
                        self.music_db = db.clamp(-60.0, 0.0);
                    }
                    _ => self.music = Some(val.trim().trim_matches('"').to_string()),
                }
            }
            "headed" => self.headed = on(val),
            "profile" => self.profile = Some(val.to_string()),
            "dark" => self.dark = on(val),
            "browser" => self.browser = Some(val.to_string()),
            "out" | "output" | "name" => self.out = Some(val.to_string()),
            "onfail" => self.stop_on_fail = val.eq_ignore_ascii_case("stop"),
            "timeout" => self.timeout_ms = num(val)? as u64,
            "title" => self.title = Some(val.to_string()),
            "model" => self.model = Some(val.trim().trim_matches('"').to_string()).filter(|m| !m.is_empty()),
            "init" => self.init.push(val.trim().trim_matches('"').to_string()),
            "deny" => {
                let re = val.trim();
                let re = re.strip_prefix('/').and_then(|r| r.strip_suffix('/')).unwrap_or(re);
                if re.is_empty() {
                    bail!("@deny needs a pattern, e.g. @deny \\b\\d{{3}}-\\d{{2}}-\\d{{4}}\\b");
                }
                self.deny.push(re.to_string());
            }
            other => bail!("unknown setting @{other}"),
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct Tok {
    s: String,
    quoted: bool,
}

fn tokenize(s: &str) -> Result<Vec<Tok>> {
    let mut out = vec![];
    let mut it = s.chars().peekable();
    while let Some(&c) = it.peek() {
        if c.is_whitespace() {
            it.next();
            continue;
        }
        if c == '"' || c == '\'' || c == '“' {
            let close = if c == '“' { '”' } else { c };
            it.next();
            let mut v = String::new();
            let mut closed = false;
            while let Some(ch) = it.next() {
                if ch == '\\' && close == '"' {
                    if let Some(n) = it.next() {
                        v.push(match n {
                            'n' => '\n',
                            't' => '\t',
                            o => o,
                        });
                    }
                } else if ch == close {
                    closed = true;
                    break;
                } else {
                    v.push(ch);
                }
            }
            if !closed {
                bail!("unclosed quote");
            }
            out.push(Tok { s: v, quoted: true });
        } else {
            let mut v = String::new();
            while let Some(&ch) = it.peek() {
                if ch.is_whitespace() {
                    break;
                }
                v.push(ch);
                it.next();
            }
            out.push(Tok { s: v, quoted: false });
        }
    }
    Ok(out)
}

const ROLES: &[&str] = &[
    "button", "link", "textbox", "checkbox", "radio", "combobox", "tab", "menuitem", "option", "heading", "img", "switch", "searchbox",
    "listitem", "row", "cell", "dialog", "slider", "spinbutton", "treeitem", "listbox", "menu", "navigation", "region", "label",
];

/// HTML element names, so `tr.dg-row`, `tbody tr` and `a.link` read as CSS rather than as visible text.
const TAGS: &[&str] = &[
    "a", "abbr", "article", "aside", "audio", "b", "blockquote", "body", "button", "canvas", "caption", "code", "col", "colgroup", "dd", "details",
    "dialog", "div", "dl", "dt", "em", "fieldset", "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6", "header", "hr", "i", "iframe",
    "img", "input", "label", "legend", "li", "main", "menu", "nav", "ol", "optgroup", "option", "output", "p", "picture", "pre", "progress",
    "section", "select", "small", "span", "strong", "summary", "svg", "table", "tbody", "td", "textarea", "tfoot", "th", "thead", "tr", "ul",
    "video",
];

/// One compound selector such as `tr`, `tr.dg-row`, `a#home`, `input[type=x]`, `li:first-child` or a
/// custom element `my-grid.big`. `has_extra` says whether it had more than a bare tag name.
fn compound(s: &str) -> Option<bool> {
    let tag_end = s.find(['.', '#', '[', ':']).unwrap_or(s.len());
    let tag = &s[..tag_end];
    let custom = tag.contains('-') && tag.chars().next().is_some_and(|c| c.is_ascii_lowercase());
    let ok_tag = TAGS.contains(&tag) || custom || tag == "*";
    if !ok_tag || tag.chars().any(|c| c.is_ascii_uppercase()) {
        return None;
    }
    let rest = &s[tag_end..];
    // a class or id must start with a letter, `_` or `-` (so `v2.0` or `fig.1` stay text)
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '.' || c == '#' {
            match chars.peek() {
                Some(n) if n.is_ascii_alphabetic() || *n == '_' || *n == '-' => {}
                _ => return None,
            }
        }
    }
    Some(!rest.is_empty() || custom)
}

/// "sel": clearly CSS or XPath. "auto": made of tag names (`tr.dg-row`, `tbody tr`), so CSS first, then
/// visible text, since `main menu` could be either.
fn selector_kind(s: &str) -> Option<&'static str> {
    if s.starts_with('#')
        || s.starts_with('.')
        || s.starts_with('[')
        || s.starts_with("//")
        || s.starts_with("(//")
        || (s.contains('[') && s.contains(']'))
        || s.contains(" > ")
        || s.contains(":nth")
        || s.contains("::")
    {
        return Some("sel");
    }
    // `tr.dg-row`, `a.link`, `table tbody tr`, `ul > li.active`; a lone tag name like `select` stays text
    let parts: Vec<&str> = s.split_whitespace().filter(|p| !matches!(*p, ">" | "+" | "~")).collect();
    let each: Option<Vec<bool>> = parts.iter().map(|p| compound(p)).collect();
    match each {
        Some(v) if v.iter().any(|x| *x) || v.len() >= 2 => Some("auto"),
        _ => None,
    }
}

fn target(toks: &[Tok]) -> Result<Target> {
    let mut toks = toks.to_vec();
    let mut nth = 0;
    if let Some(last) = toks.last() {
        if !last.quoted {
            if let Some(n) = last.s.strip_prefix("nth=") {
                nth = n.parse::<usize>().map_err(|_| anyhow::anyhow!("nth= needs a number"))?.saturating_sub(1);
                toks.pop();
            }
        }
    }
    if toks.is_empty() {
        bail!("missing target");
    }
    if toks.len() >= 2 && !toks[0].quoted && ROLES.contains(&toks[0].s.to_lowercase().as_str()) {
        let name = toks[1..].iter().map(|t| t.s.as_str()).collect::<Vec<_>>().join(" ");
        return Ok(Target { kind: "role", q: name, role: Some(toks[0].s.to_lowercase()), nth });
    }
    let joined = toks.iter().map(|t| t.s.as_str()).collect::<Vec<_>>().join(" ");
    if toks.len() == 1 && toks[0].quoted {
        return Ok(Target { kind: "text", q: joined, role: None, nth });
    }
    for p in ["css=", "xpath="] {
        if let Some(rest) = joined.strip_prefix(p) {
            return Ok(Target { kind: "sel", q: rest.to_string(), role: None, nth });
        }
    }
    if let Some(rest) = joined.strip_prefix("text=") {
        return Ok(Target { kind: "text", q: rest.trim_matches('"').to_string(), role: None, nth });
    }
    if let Some(kind) = selector_kind(&joined) {
        return Ok(Target { kind, q: joined, role: None, nth });
    }
    Ok(Target { kind: "text", q: joined, role: None, nth })
}

/// target + trailing value (`type Email "a@b.c"`)
fn target_value(toks: &[Tok], cmd: &str) -> Result<(Target, String)> {
    if toks.len() < 2 {
        bail!("{cmd} needs a target and a value, e.g. {cmd} \"Email\" \"demo@example.com\"");
    }
    let (t, v) = toks.split_at(toks.len() - 1);
    Ok((target(t)?, expand_env(&v[0].s)))
}

/// `${NAME}` → environment variable (keeps secrets out of scripts and transcripts).
pub fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        match rest[i + 2..].find('}') {
            Some(j) => {
                let name = &rest[i + 2..i + 2 + j];
                out.push_str(&std::env::var(name).unwrap_or_default());
                rest = &rest[i + 3 + j..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// For code and addresses (`js`, `goto`): `${NAME}` is replaced only when NAME is upper case and set,
/// so a JavaScript template string such as `${count}` is left alone.
pub fn expand_env_in_code(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 2..];
        let name_len = tail.find('}').filter(|&j| j > 0 && tail[..j].chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'));
        match name_len.and_then(|j| std::env::var(&tail[..j]).ok().map(|v| (j, v))) {
            Some((j, v)) => {
                out.push_str(&v);
                rest = &tail[j + 1..];
            }
            None => {
                out.push_str("${");
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `Click {Closed} to see finished tasks` → the text without braces, and where each marked word starts (0..1).
fn word_marks(text: &str) -> (String, Vec<f64>) {
    if !text.contains('{') {
        return (text.to_string(), vec![]);
    }
    let mut clean = String::new();
    let mut at = vec![];
    for c in text.chars() {
        match c {
            '{' => at.push(clean.chars().count()),
            '}' => {}
            _ => clean.push(c),
        }
    }
    let n = clean.chars().count().max(1) as f64;
    (clean, at.into_iter().map(|i| i as f64 / n).collect())
}

fn ms(s: &str) -> Option<u64> {
    let s = s.trim();
    if let Some(v) = s.strip_suffix("ms") {
        return v.trim().parse().ok();
    }
    if let Some(v) = s.strip_suffix('s') {
        return v.trim().parse::<f64>().ok().map(|x| (x * 1000.0) as u64);
    }
    s.parse().ok()
}

pub struct Script {
    pub settings: Settings,
    pub steps: Vec<Step>,
}

pub fn parse(src: &str) -> Result<Script> {
    // Windows editors often save UTF-8 with a byte-order mark
    let src = src.trim_start_matches('\u{feff}');
    let mut raw_settings: Vec<(usize, String, String)> = vec![];
    let mut steps = vec![];
    let mut errors = vec![];
    let mut tone = Tone::default();
    for (i, line) in src.lines().enumerate() {
        let n = i + 1;
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') || l.starts_with("//") {
            continue;
        }
        if let Some(rest) = l.strip_prefix('@') {
            let (k, v) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            let (k, v) = (k.to_lowercase(), v.trim());
            // after the first step, @speed and @style change how the following lines are spoken
            if !steps.is_empty() && (k == "speed" || k == "style") {
                let reset = matches!(v.to_lowercase().as_str(), "" | "default" | "reset");
                if k == "speed" {
                    match (reset, v.trim_end_matches('x').parse::<f64>()) {
                        (true, _) => tone.speed = None,
                        (false, Ok(x)) => tone.speed = Some(x.clamp(0.5, 2.0)),
                        (false, Err(_)) => errors.push(format!("line {n}: @speed: '{v}' is not a number")),
                    }
                } else {
                    tone.style = if reset { None } else if matches!(v.to_lowercase().as_str(), "off" | "none") { Some(String::new()) } else { Some(v.to_string()) };
                }
                continue;
            }
            raw_settings.push((n, k, v.to_string()));
            continue;
        }
        match parse_line(l) {
            Ok(mut cmd) => {
                if let Cmd::Say { tone: t, .. } = &mut cmd {
                    *t = tone.clone();
                }
                steps.push(Step { line: n, raw: l.to_string(), cmd })
            }
            Err(e) => errors.push(format!("line {n}: {e}  ← `{l}`")),
        }
    }
    let mode = raw_settings.iter().find(|(_, k, _)| k == "mode").map(|(_, _, v)| v.to_lowercase()).unwrap_or_else(|| "demo".into());
    if !["demo", "training", "test"].contains(&mode.as_str()) {
        errors.push(format!("@mode must be demo, training or test (got '{mode}')"));
    }
    let mut settings = Settings::for_mode(&mode);
    for (n, k, v) in &raw_settings {
        if let Err(e) = settings.set(k, v) {
            errors.push(format!("line {n}: {e}"));
        }
    }
    if steps.is_empty() && errors.is_empty() {
        errors.push("script has no steps".into());
    }
    if !errors.is_empty() {
        bail!("{}", errors.join("\n"));
    }
    Ok(Script { settings, steps })
}

fn rest_after<'a>(l: &'a str, cmd: &str) -> &'a str {
    l[cmd.len()..].trim()
}

fn parse_line(l: &str) -> Result<Cmd> {
    let word = l.split_whitespace().next().unwrap_or("");
    let cmd = word.to_lowercase();
    let rest = rest_after(l, word);
    // free-text commands: no tokenizing
    match cmd.as_str() {
        "say" | "say&" => {
            if rest.is_empty() {
                bail!("say needs text");
            }
            let (text, marks) = word_marks(rest.trim_matches('"'));
            if !marks.is_empty() && cmd == "say" {
                bail!("{{word}} cues time the steps that run while speaking, so they need say& (say waits until the sentence ends)");
            }
            return Ok(Cmd::Say { text, wait: cmd == "say", marks, tone: Tone::default() });
        }
        "js" => return Ok(Cmd::Js(expand_env_in_code(rest))),
        "title" => {
            if rest.eq_ignore_ascii_case("off") {
                return Ok(Cmd::Title(None, None));
            }
            // `title 3s Heading | Subtitle`: the card hides itself after 3 seconds
            let (dur, rest) = match rest.split_once(char::is_whitespace) {
                Some((d, r)) if (d.ends_with('s') || d.ends_with("ms")) && ms(d).is_some() => (ms(d), r.trim()),
                _ => (None, rest),
            };
            let (h, p) = rest.split_once('|').unwrap_or((rest, ""));
            return Ok(Cmd::Title(Some((h.trim().trim_matches('"').to_string(), p.trim().trim_matches('"').to_string())), dur));
        }
        "chapter" => return Ok(Cmd::Chapter(rest.trim_matches('"').to_string())),
        "goto" | "open" => {
            if rest.is_empty() {
                bail!("goto needs a URL");
            }
            return Ok(Cmd::Goto(expand_env_in_code(rest.trim_matches('"'))));
        }
        _ => {}
    }
    let t = tokenize(rest)?;
    let need = |n: usize| -> Result<()> {
        if t.len() < n {
            bail!("{cmd} needs {n} argument(s)");
        }
        Ok(())
    };
    Ok(match cmd.as_str() {
        "play" | "play&" => {
            need(1)?;
            let caption = if t.len() > 1 { Some(t[1..].iter().map(|x| x.s.as_str()).collect::<Vec<_>>().join(" ")) } else { None };
            Cmd::Play { path: t[0].s.clone(), caption, wait: cmd == "play" }
        }
        "sync" => Cmd::Sync,
        "click" => Cmd::Click(target(&t)?),
        "dblclick" | "doubleclick" => Cmd::DblClick(target(&t)?),
        "hover" => Cmd::Hover(target(&t)?),
        "type" => {
            let (a, b) = target_value(&t, "type")?;
            Cmd::Type(a, b)
        }
        "fill" => {
            let (a, b) = target_value(&t, "fill")?;
            Cmd::Fill(a, b)
        }
        "press" | "key" => {
            need(1)?;
            Cmd::Press(t[0].s.clone())
        }
        "select" => {
            let (a, b) = target_value(&t, "select")?;
            Cmd::Select(a, b)
        }
        "check" => Cmd::Check(target(&t)?, true),
        "uncheck" => Cmd::Check(target(&t)?, false),
        "upload" => {
            let (a, b) = target_value(&t, "upload")?;
            Cmd::Upload(a, b)
        }
        "scroll" => {
            need(1)?;
            let first = t[0].s.to_lowercase();
            match (first.as_str(), t[0].quoted) {
                ("down" | "up" | "right" | "left", false) => {
                    let across = first == "right" || first == "left";
                    let px = t.get(1).and_then(|x| x.s.trim_end_matches("px").parse::<i64>().ok()).unwrap_or(if across { 400 } else { 600 });
                    let px = if first == "up" || first == "left" { -px } else { px };
                    if across { Cmd::ScrollBy(px, 0) } else { Cmd::ScrollBy(0, px) }
                }
                ("top", false) => Cmd::ScrollEdge(false),
                ("bottom", false) => Cmd::ScrollEdge(true),
                _ => Cmd::ScrollTo(target(&t)?),
            }
        }
        "wait" | "pause" => {
            if t.is_empty() {
                Cmd::WaitMs(1000)
            } else if let (Some(v), false) = (ms(&t[0].s), t[0].quoted) {
                Cmd::WaitMs(v)
            } else {
                match t[0].s.to_lowercase().as_str() {
                    "url" if !t[0].quoted => {
                        need(2)?;
                        Cmd::WaitUrl(t[1].s.clone())
                    }
                    "idle" if !t[0].quoted => Cmd::WaitIdle,
                    "hidden" | "gone" if !t[0].quoted && t.len() > 1 => Cmd::WaitGone(target(&t[1..])?),
                    _ => Cmd::WaitFor(target(&t)?),
                }
            }
        }
        "note" => {
            if t.len() == 1 && t[0].s.eq_ignore_ascii_case("off") {
                Cmd::Note(None)
            } else {
                let (a, b) = target_value(&t, "note")?;
                Cmd::Note(Some((a, b)))
            }
        }
        "highlight" => {
            need(1)?;
            let mut tt = t.clone();
            let mut dur = 1800;
            if tt.len() > 1 && !tt.last().unwrap().quoted {
                if let Some(v) = ms(&tt.last().unwrap().s) {
                    dur = v;
                    tt.pop();
                }
            }
            Cmd::Highlight(target(&tt)?, dur)
        }
        "spotlight" => {
            need(1)?;
            if t.len() == 1 && t[0].s.eq_ignore_ascii_case("off") { Cmd::Spotlight(None) } else { Cmd::Spotlight(Some(target(&t)?)) }
        }
        "zoom" => {
            need(1)?;
            if t.len() == 1 && !t[0].quoted && matches!(t[0].s.to_lowercase().as_str(), "off" | "out" | "reset") {
                Cmd::Zoom(None, None)
            } else {
                // `zoom T 2x` (or 1.8): how close; default 1.6
                let mut tt = t.clone();
                let mut level = None;
                if tt.len() > 1 && !tt.last().unwrap().quoted {
                    let s = tt.last().unwrap().s.to_lowercase();
                    let num = s.strip_suffix('x').or(if s.contains('.') { Some(s.as_str()) } else { None }).and_then(|v| v.parse::<f64>().ok());
                    if let Some(v) = num {
                        if !(1.0..=4.0).contains(&v) {
                            bail!("zoom level must be between 1x and 4x");
                        }
                        level = Some(v);
                        tt.pop();
                    }
                }
                Cmd::Zoom(Some(target(&tt)?), level)
            }
        }
        "pan" => Cmd::Pan(target(&t)?),
        "expect" | "assert" | "verify" => Cmd::Expect(parse_expect(&t)?),
        "shot" | "screenshot" => Cmd::Shot(t.first().map(|x| x.s.clone()).unwrap_or_else(|| "shot".into())),
        other => bail!("unknown command '{other}'"),
    })
}

fn parse_expect(t: &[Tok]) -> Result<Expect> {
    if t.is_empty() {
        bail!("expect needs arguments");
    }
    let head = t[0].s.to_lowercase();
    if !t[0].quoted && t.len() >= 2 {
        match head.as_str() {
            "url" => return Ok(Expect::Url(t[1].s.clone())),
            "title" => return Ok(Expect::Title(t[1].s.clone())),
            "text" if t.len() == 2 => return Ok(Expect::PageText(expand_env(&t[1].s))),
            _ => {}
        }
    }
    // expect <target> [state | text "x" | value "x"]
    let n = t.len();
    if n >= 3 && !t[n - 2].quoted {
        let k = t[n - 2].s.to_lowercase();
        if k == "text" || k == "value" || k == "contains" {
            let tg = target(&t[..n - 2])?;
            let v = expand_env(&t[n - 1].s);
            return Ok(if k == "value" { Expect::Value(tg, v) } else { Expect::Text(tg, v) });
        }
    }
    if n >= 2 && !t[n - 1].quoted {
        let tg = || target(&t[..n - 1]);
        match t[n - 1].s.to_lowercase().as_str() {
            "visible" => return Ok(Expect::Visible(tg()?)),
            "hidden" | "gone" => return Ok(Expect::Hidden(tg()?)),
            "checked" => return Ok(Expect::Checked(tg()?, true)),
            "unchecked" => return Ok(Expect::Checked(tg()?, false)),
            "enabled" => return Ok(Expect::Enabled(tg()?, true)),
            "disabled" => return Ok(Expect::Enabled(tg()?, false)),
            _ => {}
        }
    }
    Ok(Expect::Visible(target(t)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_core_commands() {
        let s = parse(
            "@mode training\n@voice openai:nova\ngoto https://example.com\nsay Hello there.\nclick button \"Sign in\"\n\
             type \"Email\" \"a@b.c\"\nexpect url /dashboard\nexpect \"Welcome\" visible\nscroll down 400\nwait 1.5s\nclick #submit\nnote \"Save\" \"Click here\"",
        )
        .unwrap();
        assert_eq!(s.settings.mode, "training");
        assert!(s.settings.captions);
        assert_eq!(s.steps.len(), 10);
        match &s.steps[2].cmd {
            Cmd::Click(t) => {
                assert_eq!(t.kind, "role");
                assert_eq!(t.q, "Sign in");
            }
            _ => panic!(),
        }
        match &s.steps[7].cmd {
            Cmd::WaitMs(v) => assert_eq!(*v, 1500),
            _ => panic!(),
        }
        match &s.steps[8].cmd {
            Cmd::Click(t) => assert_eq!(t.kind, "sel"),
            _ => panic!(),
        }
    }
    #[test]
    fn tag_selectors_are_css_and_plain_words_stay_text() {
        let kind = |s: &str| match &parse(&format!("click {s}")).unwrap().steps[0].cmd {
            Cmd::Click(t) => t.kind,
            _ => panic!(),
        };
        for s in ["tr.dg-row", "a.link", "tbody tr", "table tbody tr", "input#q", "my-grid.big"] {
            assert_eq!(kind(s), "auto", "{s}");
        }
        for s in ["select", "Save changes", "v2.0", "Mr.Smith", "fig.1 results"] {
            assert_eq!(kind(s), "text", "{s}");
        }
        assert_eq!(kind("#save"), "sel");
        assert_eq!(kind("ul > li.active"), "sel");
        assert_eq!(kind("button.primary"), "auto");
        assert_eq!(kind("button \"Save\""), "role");
    }

    #[test]
    fn new_steps_and_settings() {
        let s = parse(
            "@speed 1.1\n@model fast-gpu\n@deny /\\d{3}-\\d{2}-\\d{4}/\n@init setup.js\ngoto x\nsay& Click {Closed} to {see} them\nscroll right 900\n\
             title 2.5s Welcome | Intro\nzoom \"Settings\" 2x\nzoom #grid 1.5\nzoom off\npan .card\n@speed 1.3\n@style calm\nsay Faster.\n@speed default\n@style off\nsay Back.",
        )
        .unwrap();
        assert_eq!(s.settings.speed, 1.1); // before the first step: the whole script
        assert_eq!(s.settings.model.as_deref(), Some("fast-gpu"));
        assert_eq!(s.settings.deny, vec!["\\d{3}-\\d{2}-\\d{4}"]);
        assert_eq!(s.settings.init, vec!["setup.js"]);
        match &s.steps[1].cmd {
            Cmd::Say { text, wait, marks, .. } => {
                assert_eq!(text, "Click Closed to see them");
                assert!(!wait);
                assert_eq!(marks.len(), 2);
                assert!((marks[0] - 6.0 / 24.0).abs() < 1e-9);
            }
            _ => panic!(),
        }
        assert!(matches!(s.steps[2].cmd, Cmd::ScrollBy(900, 0)));
        assert!(matches!(&s.steps[3].cmd, Cmd::Title(Some((h, p)), Some(2500)) if h == "Welcome" && p == "Intro"));
        assert!(matches!(&s.steps[4].cmd, Cmd::Zoom(Some(t), Some(l)) if t.q == "Settings" && *l == 2.0));
        assert!(matches!(&s.steps[5].cmd, Cmd::Zoom(Some(t), Some(l)) if t.q == "#grid" && *l == 1.5));
        assert!(matches!(&s.steps[6].cmd, Cmd::Zoom(None, None)));
        assert!(matches!(&s.steps[7].cmd, Cmd::Pan(t) if t.q == ".card"));
        match (&s.steps[8].cmd, &s.steps[9].cmd) {
            (Cmd::Say { tone: a, .. }, Cmd::Say { tone: b, .. }) => {
                assert_eq!((a.speed, a.style.as_deref()), (Some(1.3), Some("calm")));
                assert_eq!((b.speed, b.style.as_deref()), (None, Some("")));
            }
            _ => panic!(),
        }
        // a title starting with a number is not a duration
        assert!(matches!(&parse("title 2024 Results").unwrap().steps[0].cmd, Cmd::Title(Some((h, _)), None) if h == "2024 Results"));
        assert!(parse("say Click {here}").err().unwrap().to_string().contains("say&"));
    }

    #[test]
    fn env_in_code_only_takes_set_upper_case_names() {
        // SAFETY: tests in this module don't read this variable from other threads
        unsafe { std::env::set_var("REELSCRIPT_TEST_TOKEN", "abc") };
        assert_eq!(expand_env_in_code("document.cookie='t=${REELSCRIPT_TEST_TOKEN}'"), "document.cookie='t=abc'");
        assert_eq!(expand_env_in_code("`${count} of ${REELSCRIPT_NOT_SET}`"), "`${count} of ${REELSCRIPT_NOT_SET}`");
        assert!(matches!(&parse("js x='${REELSCRIPT_TEST_TOKEN}'").unwrap().steps[0].cmd, Cmd::Js(c) if c == "x='abc'"));
    }

    #[test]
    fn reports_line_errors() {
        let e = parse("goto x\nfrobnicate y").err().unwrap().to_string();
        assert!(e.contains("line 2"));
    }
}
