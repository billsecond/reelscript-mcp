//! Thin Chromium driver over the DevTools protocol (chromiumoxide).

use anyhow::{Context, Result, anyhow, bail};
use chromiumoxide::browser::{Browser, BrowserConfig};
use chromiumoxide::cdp::browser_protocol::dom::SetFileInputFilesParams;
use chromiumoxide::cdp::browser_protocol::emulation::{MediaFeature, SetDeviceMetricsOverrideParams, SetEmulatedMediaParams};
use chromiumoxide::cdp::browser_protocol::input::{
    DispatchKeyEventParams, DispatchKeyEventType, DispatchMouseEventParams, DispatchMouseEventType, MouseButton,
};
use chromiumoxide::cdp::js_protocol::runtime::EvaluateParams;
use chromiumoxide::handler::viewport::Viewport;
use chromiumoxide::page::Page;
use futures::StreamExt;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::task::JoinHandle;

pub const PAGE_JS: &str = include_str!("page.js");

pub struct LaunchOpts {
    pub vw: u32,
    pub vh: u32,
    pub scale: f64,
    pub headed: bool,
    pub dark: bool,
    pub browser: Option<String>,
    pub profile_dir: Option<PathBuf>,
    /// Scripts run in every page before the page's own (`@init FILE`)
    pub init: Vec<String>,
}

pub struct Tab {
    browser: Browser,
    pub page: Page,
    handler: JoinHandle<()>,
    temp_profile: Option<PathBuf>,
}

fn find_browser(pref: Option<&str>) -> Option<PathBuf> {
    if let Some(p) = pref {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return Some(pb);
        }
    }
    if let Ok(p) = std::env::var("REELSCRIPT_BROWSER") {
        return Some(p.into());
    }
    let want = pref.map(|s| s.to_lowercase());
    let mut cands: Vec<PathBuf> = vec![];
    if cfg!(windows) {
        let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
        let pf86 = std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| r"C:\Program Files (x86)".into());
        let local = dirs::data_local_dir().unwrap_or_default();
        let chrome = [
            PathBuf::from(&pf).join(r"Google\Chrome\Application\chrome.exe"),
            PathBuf::from(&pf86).join(r"Google\Chrome\Application\chrome.exe"),
            local.join(r"Google\Chrome\Application\chrome.exe"),
        ];
        let edge = [
            PathBuf::from(&pf86).join(r"Microsoft\Edge\Application\msedge.exe"),
            PathBuf::from(&pf).join(r"Microsoft\Edge\Application\msedge.exe"),
        ];
        if want.as_deref() == Some("edge") || want.as_deref() == Some("msedge") {
            cands.extend(edge);
            cands.extend(chrome);
        } else {
            cands.extend(chrome);
            cands.extend(edge);
        }
    } else if cfg!(target_os = "macos") {
        cands.push("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into());
        cands.push("/Applications/Chromium.app/Contents/MacOS/Chromium".into());
        cands.push("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge".into());
    } else {
        for n in ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "microsoft-edge"] {
            cands.push(PathBuf::from("/usr/bin").join(n));
        }
    }
    cands.into_iter().find(|p| p.exists())
}

impl Tab {
    pub async fn launch(o: &LaunchOpts) -> Result<Tab> {
        let exe = find_browser(o.browser.as_deref())
            .ok_or_else(|| anyhow!("No Chrome/Edge/Chromium found. Install Chrome or set REELSCRIPT_BROWSER to a Chromium-based browser executable."))?;
        crate::cleanup::sweep_old_profiles();
        let (profile, temp_profile) = match &o.profile_dir {
            Some(p) => (p.clone(), None),
            None => {
                let p = std::env::temp_dir().join(format!("{}{}-{}", crate::cleanup::PROFILE_PREFIX, std::process::id(), rand_suffix()));
                (p.clone(), Some(p))
            }
        };
        std::fs::create_dir_all(&profile)?;
        let mut b = BrowserConfig::builder()
            .chrome_executable(&exe)
            .user_data_dir(&profile)
            .viewport(Viewport {
                width: o.vw,
                height: o.vh,
                device_scale_factor: Some(o.scale),
                emulating_mobile: false,
                is_landscape: true,
                has_touch: false,
            })
            .window_size(o.vw, o.vh + 140)
            .request_timeout(Duration::from_secs(60))
            .args(["--hide-scrollbars", "--force-color-profile=srgb", "--disable-features=Translate,MediaRouter", "--no-first-run", "--no-default-browser-check", "--autoplay-policy=no-user-gesture-required"]);
        b = if o.headed { b.with_head() } else { b.new_headless_mode() };
        let cfg = b.build().map_err(|e| anyhow!("browser config: {e}"))?;
        let (browser, mut handler) = Browser::launch(cfg).await.with_context(|| format!("launching {}", exe.display()))?;
        let handler = tokio::spawn(async move { while let Some(_ev) = handler.next().await {} });
        let page = browser.new_page("about:blank").await.context("opening tab")?;
        page.execute(
            SetDeviceMetricsOverrideParams::builder()
                .width(o.vw as i64)
                .height(o.vh as i64)
                .device_scale_factor(o.scale)
                .mobile(false)
                .build()
                .map_err(|e| anyhow!(e))?,
        )
        .await?;
        // Always pinned, so a script records the same on a computer set to dark mode as on one set to light.
        page.execute(
            SetEmulatedMediaParams::builder()
                .feature(MediaFeature::new("prefers-color-scheme", if o.dark { "dark" } else { "light" }))
                .build(),
        )
        .await?;
        page.evaluate_on_new_document(PAGE_JS).await.context("installing page script")?;
        for code in &o.init {
            page.evaluate_on_new_document(code.as_str()).await.context("installing the @init script")?;
        }
        Ok(Tab { browser, page, handler, temp_profile })
    }

    /// The throwaway profile folder this browser uses, if it has one.
    pub fn temp_profile(&self) -> Option<&Path> {
        self.temp_profile.as_deref()
    }

    pub async fn close(mut self) {
        let _ = self.browser.close().await;
        let _ = tokio::time::timeout(Duration::from_secs(5), self.browser.wait()).await;
        self.handler.abort();
        if let Some(p) = self.temp_profile.take() {
            for _ in 0..10 {
                if std::fs::remove_dir_all(&p).is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }

    /// Wait until the user closes the (headed) browser window.
    pub async fn wait_closed(&mut self, max: Duration) {
        let _ = tokio::time::timeout(max, self.browser.wait()).await;
    }

    /// Evaluate an expression (promises awaited), returning its JSON value. Retries across navigations.
    pub async fn js(&self, expr: &str) -> Result<Value> {
        let mut last = anyhow!("evaluate failed");
        for attempt in 0..25 {
            let p = EvaluateParams::builder()
                .expression(expr)
                .await_promise(true)
                .return_by_value(true)
                .build()
                .map_err(|e| anyhow!(e))?;
            match self.page.execute(p).await {
                Ok(r) => {
                    if let Some(ex) = &r.result.exception_details {
                        let msg = ex.exception.as_ref().and_then(|o| o.description.clone()).unwrap_or_else(|| ex.text.clone());
                        let first = msg.lines().next().unwrap_or("").to_string();
                        if first.contains("Execution context was destroyed") || first.contains("Cannot find context") {
                            last = anyhow!(first);
                        } else {
                            bail!("{}", first.trim_start_matches("Error: "));
                        }
                    } else {
                        return Ok(r.result.result.value.clone().unwrap_or(Value::Null));
                    }
                }
                Err(e) => last = anyhow!("{e}"),
            }
            tokio::time::sleep(Duration::from_millis(if attempt < 5 { 60 } else { 200 })).await;
        }
        Err(last)
    }

    /// Run a script's own `js` step like the DevTools console does: top-level `await` works and a
    /// returned promise is waited for.
    pub async fn js_user(&self, code: &str) -> Result<Value> {
        let p = EvaluateParams::builder().expression(code).await_promise(true).return_by_value(true).repl_mode(true).build().map_err(|e| anyhow!(e))?;
        let r = self.page.execute(p).await?;
        if let Some(ex) = &r.result.exception_details {
            let msg = ex.exception.as_ref().and_then(|o| o.description.clone()).unwrap_or_else(|| ex.text.clone());
            bail!("{}", msg.lines().next().unwrap_or("").trim_start_matches("Error: "));
        }
        Ok(r.result.result.value.clone().unwrap_or(Value::Null))
    }

    /// Call the in-page library, injecting it first if this document lacks it.
    pub async fn rs(&self, call: &str) -> Result<Value> {
        let expr = format!("window.__rs ? (async () => window.__rs.{call})() : '__rs_missing__'");
        let v = self.js(&expr).await?;
        if v.as_str() == Some("__rs_missing__") {
            self.js(PAGE_JS).await.ok();
            return self.js(&expr).await;
        }
        Ok(v)
    }

    pub async fn goto(&self, url: &str, timeout: Duration) -> Result<()> {
        match tokio::time::timeout(timeout * 3, self.page.goto(url)).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                let s = e.to_string();
                if !s.contains("Timeout") && !s.contains("timeout") {
                    bail!("navigation to {url} failed: {s}");
                }
            }
            Err(_) => {}
        }
        self.settle(timeout).await;
        Ok(())
    }

    /// Wait for document ready and a short network quiet period (SPA-friendly, bounded).
    pub async fn settle(&self, timeout: Duration) {
        let start = std::time::Instant::now();
        let mut last_res = -1i64;
        let mut quiet = 0;
        while start.elapsed() < timeout.min(Duration::from_secs(8)) {
            if let Ok(v) = self.js("({s:document.readyState,r:performance.getEntriesByType('resource').length})").await {
                let complete = v["s"].as_str() == Some("complete");
                let r = v["r"].as_i64().unwrap_or(0);
                if complete && r == last_res {
                    quiet += 1;
                    if quiet >= 4 {
                        return;
                    }
                } else {
                    quiet = 0;
                }
                last_res = r;
            }
            tokio::time::sleep(Duration::from_millis(125)).await;
        }
    }

    pub async fn mouse(&self, kind: DispatchMouseEventType, x: f64, y: f64, clicks: i64) -> Result<()> {
        let mut b = DispatchMouseEventParams::builder().r#type(kind.clone()).x(x).y(y);
        if !matches!(kind, DispatchMouseEventType::MouseMoved) {
            b = b.button(MouseButton::Left).click_count(clicks).buttons(if matches!(kind, DispatchMouseEventType::MousePressed) { 1 } else { 0 });
        }
        self.page.execute(b.build().map_err(|e| anyhow!(e))?).await?;
        Ok(())
    }

    pub async fn click_at(&self, x: f64, y: f64, count: i64) -> Result<()> {
        self.mouse(DispatchMouseEventType::MouseMoved, x, y, 0).await?;
        for c in 1..=count {
            self.mouse(DispatchMouseEventType::MousePressed, x, y, c).await?;
            tokio::time::sleep(Duration::from_millis(45)).await;
            self.mouse(DispatchMouseEventType::MouseReleased, x, y, c).await?;
            if c < count {
                tokio::time::sleep(Duration::from_millis(70)).await;
            }
        }
        Ok(())
    }

    pub async fn wheel(&self, x: f64, y: f64, dx: f64, dy: f64) -> Result<()> {
        let p = DispatchMouseEventParams::builder()
            .r#type(DispatchMouseEventType::MouseWheel)
            .x(x)
            .y(y)
            .delta_x(dx)
            .delta_y(dy)
            .build()
            .map_err(|e| anyhow!(e))?;
        self.page.execute(p).await?;
        Ok(())
    }

    async fn key_event(&self, kind: DispatchKeyEventType, k: &KeyDef, modifiers: i64, text: Option<&str>) -> Result<()> {
        let mut b = DispatchKeyEventParams::builder()
            .r#type(kind)
            .key(k.key.clone())
            .code(k.code.clone())
            .windows_virtual_key_code(k.vk)
            .native_virtual_key_code(k.vk)
            .modifiers(modifiers);
        if let Some(t) = text {
            b = b.text(t.to_string()).unmodified_text(t.to_string());
        }
        self.page.execute(b.build().map_err(|e| anyhow!(e))?).await?;
        Ok(())
    }

    /// Press a key or chord such as `Enter`, `Tab`, `Control+A`, `Shift+ArrowDown`.
    pub async fn press(&self, chord: &str) -> Result<()> {
        let parts: Vec<&str> = chord.split('+').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
        let (mods, key) = parts.split_at(parts.len().saturating_sub(1));
        let key = key.first().copied().unwrap_or(chord);
        let mut mask = 0i64;
        let mut mod_defs = vec![];
        for m in mods {
            let (bit, d) = match m.to_lowercase().as_str() {
                "alt" | "option" => (1, KeyDef::new("Alt", "AltLeft", 18)),
                "control" | "ctrl" => (2, KeyDef::new("Control", "ControlLeft", 17)),
                "meta" | "cmd" | "command" | "win" => (4, KeyDef::new("Meta", "MetaLeft", 91)),
                "shift" => (8, KeyDef::new("Shift", "ShiftLeft", 16)),
                other => bail!("unknown modifier '{other}'"),
            };
            mask |= bit;
            self.key_event(DispatchKeyEventType::RawKeyDown, &d, mask, None).await?;
            mod_defs.push((bit, d));
        }
        let def = KeyDef::named(key).ok_or_else(|| anyhow!("unknown key '{key}'"))?;
        let text = if mask & (2 | 4 | 1) == 0 { def.text.clone() } else { None };
        match &text {
            Some(t) => self.key_event(DispatchKeyEventType::KeyDown, &def, mask, Some(t)).await?,
            None => self.key_event(DispatchKeyEventType::RawKeyDown, &def, mask, None).await?,
        }
        self.key_event(DispatchKeyEventType::KeyUp, &def, mask, None).await?;
        for (bit, d) in mod_defs.into_iter().rev() {
            mask &= !bit;
            self.key_event(DispatchKeyEventType::KeyUp, &d, mask, None).await?;
        }
        Ok(())
    }

    /// Type one character as a real key press (fires keydown/keypress/input/keyup).
    pub async fn type_char(&self, ch: char) -> Result<()> {
        if ch == '\n' {
            return self.press("Enter").await;
        }
        let s = ch.to_string();
        let def = KeyDef::for_char(ch);
        self.key_event(DispatchKeyEventType::KeyDown, &def, 0, Some(&s)).await?;
        self.key_event(DispatchKeyEventType::KeyUp, &def, 0, None).await
    }

    /// Set files on the element the in-page finder last resolved.
    pub async fn upload_last(&self, files: &[PathBuf]) -> Result<()> {
        let p = EvaluateParams::builder().expression("window.__rs.last").build().map_err(|e| anyhow!(e))?;
        let r = self.page.execute(p).await?;
        let oid = r.result.result.object_id.clone().ok_or_else(|| anyhow!("upload target is not an element"))?;
        let params = SetFileInputFilesParams::builder()
            .files(files.iter().map(|f| f.to_string_lossy().to_string()).collect::<Vec<_>>())
            .object_id(oid)
            .build()
            .map_err(|e| anyhow!(e))?;
        self.page.execute(params).await?;
        Ok(())
    }

    pub async fn screenshot(&self, path: &Path) -> Result<()> {
        use chromiumoxide::cdp::browser_protocol::page::CaptureScreenshotFormat;
        use chromiumoxide::page::ScreenshotParams;
        let bytes = self.page.screenshot(ScreenshotParams::builder().format(CaptureScreenshotFormat::Png).build()).await?;
        std::fs::write(path, bytes)?;
        Ok(())
    }
}

fn rand_suffix() -> String {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    format!("{n:x}")
}

struct KeyDef {
    key: String,
    code: String,
    vk: i64,
    text: Option<String>,
}

impl KeyDef {
    fn new(key: &str, code: &str, vk: i64) -> KeyDef {
        KeyDef { key: key.into(), code: code.into(), vk, text: None }
    }
    fn for_char(ch: char) -> KeyDef {
        let up = ch.to_ascii_uppercase();
        let (code, vk) = if ch.is_ascii_alphabetic() {
            (format!("Key{up}"), up as i64)
        } else if ch.is_ascii_digit() {
            (format!("Digit{ch}"), ch as i64)
        } else if ch == ' ' {
            ("Space".into(), 32)
        } else {
            (String::new(), 0)
        };
        KeyDef { key: ch.to_string(), code, vk, text: Some(ch.to_string()) }
    }
    fn named(k: &str) -> Option<KeyDef> {
        let t = |s: &str| Some(s.to_string());
        let d = match k.to_lowercase().as_str() {
            "enter" | "return" => KeyDef { key: "Enter".into(), code: "Enter".into(), vk: 13, text: t("\r") },
            "tab" => KeyDef::new("Tab", "Tab", 9),
            "escape" | "esc" => KeyDef::new("Escape", "Escape", 27),
            "backspace" => KeyDef::new("Backspace", "Backspace", 8),
            "delete" | "del" => KeyDef::new("Delete", "Delete", 46),
            "space" => KeyDef { key: " ".into(), code: "Space".into(), vk: 32, text: t(" ") },
            "arrowup" | "up" => KeyDef::new("ArrowUp", "ArrowUp", 38),
            "arrowdown" | "down" => KeyDef::new("ArrowDown", "ArrowDown", 40),
            "arrowleft" | "left" => KeyDef::new("ArrowLeft", "ArrowLeft", 37),
            "arrowright" | "right" => KeyDef::new("ArrowRight", "ArrowRight", 39),
            "home" => KeyDef::new("Home", "Home", 36),
            "end" => KeyDef::new("End", "End", 35),
            "pageup" => KeyDef::new("PageUp", "PageUp", 33),
            "pagedown" => KeyDef::new("PageDown", "PageDown", 34),
            s if s.len() > 1 && s.starts_with('f') && s[1..].parse::<i64>().is_ok() => {
                let n: i64 = s[1..].parse().unwrap();
                KeyDef::new(&format!("F{n}"), &format!("F{n}"), 111 + n)
            }
            _ => {
                let mut cs = k.chars();
                match (cs.next(), cs.next()) {
                    (Some(c), None) => KeyDef::for_char(c),
                    _ => return None,
                }
            }
        };
        Some(d)
    }
}
