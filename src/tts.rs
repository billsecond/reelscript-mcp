//! Text-to-speech. Every provider is asked for *uncompressed* PCM/WAV (never MP3), converted once
//! to 48 kHz float with the best resampler available, silence-trimmed, and cached by content hash
//! so re-rendering a script costs no API calls.

use crate::config::{self, Config, Service};
use crate::{kokoro, media, service};
use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

#[derive(Clone, Debug)]
pub struct Voice {
    pub provider: String,
    pub voice: String,
    pub speed: f64,
    pub style: Option<String>,
    /// A model chosen on purpose (`@model`, or saved for the speech service); None = the provider's usual one
    pub model: Option<String>,
}

pub fn cache_dir() -> PathBuf {
    std::env::var_os("REELSCRIPT_CACHE")
        .map(PathBuf::from)
        .or_else(|| dirs::cache_dir().map(|d| d.join("reelscript")))
        .unwrap_or_else(|| std::env::temp_dir().join("reelscript-cache"))
}

const PROVIDERS: [&str; 8] = ["kokoro", "openai", "elevenlabs", "piper", "service", "system", "command", "none"];

/// Resolve `auto` / `provider[:voice]` / a voice file into a concrete provider + voice.
pub fn resolve(spec: &str, speed: f64, style: Option<String>) -> Result<Voice> {
    resolve_with(spec, speed, style, &Config::load()?)
}

fn resolve_with(spec: &str, speed: f64, style: Option<String>, cfg: &Config) -> Result<Voice> {
    let spec = normalize(spec);
    let (p, v) = match spec.split_once(':') {
        Some((p, v)) => (p.to_lowercase(), v.trim().to_string()),
        None => (spec.to_lowercase(), String::new()),
    };
    let provider = match p.as_str() {
        "" | "auto" => {
            // The voice the user chose wins, then whatever the environment offers.
            if let Some(chosen) = cfg.voice.as_deref().filter(|c| !matches!(normalize(c).as_str(), "" | "auto")) {
                return resolve_with(chosen, speed, style, cfg);
            }
            let set = |k: &str| std::env::var(k).is_ok();
            if set("REELSCRIPT_PIPER_VOICE") {
                "piper"
            } else if kokoro::find().is_some() {
                "kokoro" // free, offline and natural: the default once installed
            } else if set("ELEVENLABS_API_KEY") {
                "elevenlabs"
            } else if set("OPENAI_API_KEY") {
                "openai"
            } else if set("REELSCRIPT_TTS_COMMAND") {
                "command"
            } else {
                "system"
            }
            .to_string()
        }
        x if PROVIDERS.contains(&x) => p,
        other => bail!("unknown voice '{other}' (use auto, {}, a Piper .onnx file, or a voice service's key file)", PROVIDERS.join(", ")),
    };
    let voice = if provider == "piper" {
        piper_model(&v, &piper_places(cfg))?.to_string_lossy().into_owned()
    } else if provider == "service" && v.is_empty() {
        // bare `service`: the voice chosen before, else the one the key file mentions
        let access = service::saved(cfg.service.as_ref())?;
        cfg.voice.as_deref().and_then(|c| c.strip_prefix("service:")).map(String::from).or(access.voice).unwrap_or_default()
    } else if provider == "kokoro" {
        // bare `kokoro`: the Kokoro voice chosen before, else af_heart
        let want = if v.is_empty() { cfg.voice.as_deref().and_then(|c| c.strip_prefix("kokoro:")).unwrap_or(kokoro::DEFAULT) } else { &v };
        kokoro::voice(want).with_context(|| format!("Kokoro has no voice '{want}'. Voices: {}", kokoro::VOICES.join(", ")))?.to_string()
    } else if !v.is_empty() {
        v
    } else {
        match provider.as_str() {
            "openai" => std::env::var("REELSCRIPT_OPENAI_VOICE").unwrap_or_else(|_| "coral".into()),
            "elevenlabs" => std::env::var("REELSCRIPT_ELEVENLABS_VOICE").unwrap_or_else(|_| "21m00Tcm4TlvDq8ikWAM".into()),
            _ => String::new(),
        }
    };
    let model = if provider == "service" { cfg.service.as_ref().and_then(|s| s.model.clone()) } else { None };
    Ok(Voice { provider, voice, speed, style, model })
}

/// Accept what people paste: a quoted path, the .onnx.json half of the pair, or a bare file path.
fn normalize(spec: &str) -> String {
    let t = spec.trim().trim_matches('"').trim();
    let (prefix, rest) = match t.get(..6) {
        Some(p) if p.eq_ignore_ascii_case("piper:") => ("piper:", t[6..].trim().trim_matches('"')),
        _ => ("", t),
    };
    let low = rest.to_lowercase();
    let rest = if low.ends_with(".onnx.json") { &rest[..rest.len() - 5] } else { rest };
    if prefix.is_empty() && !low.ends_with(".onnx") && !low.ends_with(".onnx.json") { rest.to_string() } else { format!("piper:{rest}") }
}

/// Where Piper voices may be, most specific first: the chosen file, the configured file or folder,
/// then folders voices were picked from before.
fn piper_places(cfg: &Config) -> Vec<PathBuf> {
    let chosen = cfg.voice.as_deref().map(normalize).and_then(|v| v.strip_prefix("piper:").map(PathBuf::from));
    let env = std::env::var("REELSCRIPT_PIPER_VOICE").ok().map(PathBuf::from);
    chosen.into_iter().chain(env).chain(cfg.voice_folders.iter().cloned()).collect()
}

/// Make `spec` the narrator for every script that doesn't name its own voice. The voice must speak a
/// test line first, so a broken file never replaces a working one. `auto` goes back to automatic.
pub async fn set_voice(spec: &str, piper: Option<&str>, model: Option<&str>) -> Result<String> {
    let mut cfg = Config::load()?;
    let before = resolve_with("auto", 1.0, None, &cfg).map(|v| v.label_with_model()).unwrap_or_else(|_| "none".into());
    // only a model: keep the voice, change the speech service's model
    let spec = if spec.trim().is_empty() && model.is_some() { cfg.voice.clone().unwrap_or_else(|| "service".into()) } else { spec.to_string() };
    let spec = spec.as_str();
    if let Some(p) = piper.map(String::from).or_else(|| std::env::var("REELSCRIPT_PIPER").ok()) {
        cfg.piper = Some(std::path::absolute(&p).ok().filter(|a| a.is_file()).map_or(p, |a| a.to_string_lossy().into_owned()));
    }
    let mut want = normalize(spec);
    if is_key_file(&want) {
        let file = std::path::absolute(&want)?;
        let access = service::read(&file)?;
        // a voice the service really has: the one in the file, else the service's own default
        let voice = match access.voices().await? {
            Some((names, default)) => access.voice.filter(|v| names.contains(v)).or(default).or_else(|| names.first().cloned()),
            None => access.voice,
        };
        cfg.service = Some(Service { file, chosen: 0, model: None });
        cfg.voice = None;
        want = voice.map_or("service".into(), |v| format!("service:{v}"));
    } else if let Some(s) = &cfg.service
        && !want.contains(':')
        && !PROVIDERS.contains(&want.to_lowercase().as_str())
        && let Ok(Some((names, _))) = service::saved(Some(s))?.voices().await
        && let Some(n) = names.iter().find(|n| n.eq_ignore_ascii_case(&want))
    {
        want = format!("service:{n}"); // a plain name such as `excited`
    }
    if matches!(want.to_lowercase().as_str(), "" | "auto") {
        cfg.voice = None;
        let now = resolve_with("auto", 1.0, None, &cfg)?.label();
        cfg.save()?;
        return Ok(format!("✓ voice: automatic → {now} (was {before})"));
    }
    let mut v = choose(&want, &cfg)?;
    if let Some(m) = model {
        let Some(s) = cfg.service.as_mut().filter(|_| v.provider == "service") else {
            bail!("a model can be saved for the speech service only; for {} write @model {m} in the script", v.provider);
        };
        s.model = if matches!(m.to_lowercase().as_str(), "" | "default" | "auto") { None } else { Some(m.to_string()) };
        if let Some(m) = &s.model
            && let Ok(Some(c)) = service::read(&s.file)?.catalog().await
            && !c.models.is_empty()
            && !c.models.contains(m)
        {
            bail!("the voice service has no model '{m}'. It has: {}", c.models.join(", "));
        }
        v.model = s.model.clone();
    }
    if v.provider == "service"
        && let Some(s) = &mut cfg.service
    {
        s.chosen = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    }
    if v.provider == "none" {
        bail!("'none' turns narration off for one script (@voice none); it can't be the default narrator");
    }
    // synth() finds Piper through the saved settings, which are not saved yet
    let clip = synth_with("This is the voice your videos will use from now on.", &v, &cfg).await.with_context(|| format!("{} could not speak, so nothing was changed", v.label()))?;
    let sample = config::dir().join("voice-sample.wav");
    cfg.voice = Some(if v.voice.is_empty() { v.provider.clone() } else { format!("{}:{}", v.provider, v.voice) });
    if v.provider == "piper"
        && let Some(d) = Path::new(&v.voice).parent().map(Path::to_path_buf)
        && !cfg.voice_folders.contains(&d)
    {
        cfg.voice_folders.push(d);
    }
    cfg.save()?;
    std::fs::copy(&clip.path, &sample)?;
    Ok(format!("✓ voice: {} (was {before})\n  sample {} ({:.1}s)", v.label_with_model(), sample.display(), clip.seconds))
}

fn is_key_file(want: &str) -> bool {
    let low = want.to_lowercase();
    low.ends_with(".txt") || low.ends_with(".env")
}

/// Turn what the user typed (file, folder, voice name or provider) into a concrete voice.
fn choose(want: &str, cfg: &Config) -> Result<Voice> {
    let low = want.to_lowercase();
    if low.ends_with(".zip") || low.ends_with(".wav") || low.ends_with(".mp3") || low.ends_with(".pth") {
        bail!("{want} is not a voice ReelScript can load: choose a Piper .onnx file (with its .onnx.json beside it)");
    }
    if is_key_file(want) {
        bail!("set the voice service once with set_voice, then use `service` or `service:NAME` here");
    }
    let named = want.split(':').next().is_some_and(|p| PROVIDERS.contains(&p.to_lowercase().as_str()));
    let mut v = if named {
        resolve_with(want, 1.0, None, cfg)?
    } else if let Some(k) = kokoro::voice(want) {
        Voice { provider: "kokoro".into(), voice: k.into(), speed: 1.0, style: None, model: None } // `af_heart`, `heart`, `michael`
    } else {
        let model = if Path::new(want).is_dir() { piper_model("", &[PathBuf::from(want)])? } else { piper_model(want, &piper_places(cfg))? };
        Voice { provider: "piper".into(), voice: model.to_string_lossy().into_owned(), speed: 1.0, style: None, model: None }
    };
    if v.provider == "piper" {
        v.voice = std::path::absolute(&v.voice)?.to_string_lossy().into_owned();
    }
    Ok(v)
}

/// A voice for one recording, given outside the script: same forms as `set_voice`, plus auto and none.
pub fn override_spec(spec: &str) -> Result<String> {
    let want = normalize(spec);
    if matches!(want.to_lowercase().as_str(), "" | "auto" | "none") {
        return Ok(if want.is_empty() { "auto".into() } else { want });
    }
    let v = choose(&want, &Config::load()?)?;
    Ok(if v.voice.is_empty() { v.provider } else { format!("{}:{}", v.provider, v.voice) })
}

impl Voice {
    /// Short name for reports: `piper:en_US-lessac-high`, `openai:coral`, `system`.
    pub fn label(&self) -> String {
        let name = match self.provider.as_str() {
            "piper" => Path::new(&self.voice).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            _ => self.voice.clone(),
        };
        if name.is_empty() { self.provider.clone() } else { format!("{}:{name}", self.provider) }
    }

    /// The label plus the model when there is a choice of models: `service:calm (fast-gpu)`.
    pub fn label_with_model(&self) -> String {
        let model = match self.provider.as_str() {
            "service" => self.model.clone().or_else(|| Config::load().ok().and_then(|c| service::saved(c.service.as_ref()).ok()).and_then(|a| a.model)),
            "openai" | "elevenlabs" => Some(model_for(self)),
            _ => None,
        };
        match model {
            Some(m) => format!("{} ({m})", self.label()),
            None => self.label(),
        }
    }
}

/// Find a Piper model. `spec` is a path to an .onnx file, part of a voice's name, or empty (the first
/// usable place). Each place is an .onnx file or a folder of them.
fn piper_model(spec: &str, places: &[PathBuf]) -> Result<PathBuf> {
    let check = |m: PathBuf| -> Result<PathBuf> {
        let mut json = m.clone().into_os_string();
        json.push(".json");
        if !m.is_file() {
            bail!("Piper voice not found: {}", m.display());
        }
        if !Path::new(&json).is_file() {
            bail!("Piper voice {} needs its settings file next to it: {}", m.display(), Path::new(&json).display());
        }
        Ok(m)
    };
    if spec.to_lowercase().ends_with(".onnx") {
        return check(PathBuf::from(spec));
    }
    let first = places.first().context("no Piper voice chosen: use set_voice (or `reelscript-mcp voice FILE.onnx`)")?;
    let stem = |p: &Path| p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    if spec.is_empty() {
        if !first.is_dir() {
            return check(first.clone()); // a missing file is an error: never swap in somebody else's voice
        }
        let models = models_in(first);
        return match models.as_slice() {
            [] => bail!("no Piper .onnx voices in {}", first.display()),
            [one] => check(one.clone()),
            many => bail!("{} has several voices, choose one: {}", first.display(), many.iter().map(|m| stem(m)).collect::<Vec<_>>().join(", ")),
        };
    }
    let models = known_models(places);
    let want = spec.to_lowercase();
    // exact name, then a whole part of it ("lessac" in en_US-lessac-high), then any substring
    let tests: [&dyn Fn(&str) -> bool; 3] = [&|s| s == want, &|s| s.split('-').any(|x| x == want), &|s| s.contains(&want)];
    for t in tests {
        if let Some(m) = models.iter().find(|m| t(&stem(m).to_lowercase())) {
            return check(m.clone());
        }
    }
    let names = models.iter().map(|m| stem(m)).collect::<Vec<_>>().join(", ");
    bail!("no Piper voice named '{spec}'. {}", if names.is_empty() { "Give the full path of an .onnx file".into() } else { format!("Known: {names}") })
}

fn models_in(dir: &Path) -> Vec<PathBuf> {
    let mut m: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("onnx")))
        .collect();
    m.sort();
    m
}

fn known_models(places: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = vec![];
    for p in places {
        for m in models_in(if p.is_dir() { p } else { p.parent().unwrap_or(p) }) {
            if !out.contains(&m) {
                out.push(m);
            }
        }
    }
    out
}

pub struct Clip {
    pub path: PathBuf,
    pub seconds: f64,
}

/// Synthesize (or fetch from cache) one line of narration as a 48 kHz f32 stereo WAV.
pub async fn synth(text: &str, v: &Voice) -> Result<Clip> {
    synth_with(text, v, &Config::load()?).await
}

async fn synth_with(text: &str, v: &Voice, cfg: &Config) -> Result<Clip> {
    let dir = cache_dir().join("tts");
    std::fs::create_dir_all(&dir)?;
    let model = match (v.provider.as_str(), &cfg.service) {
        // a chosen model makes different audio; without one, keys stay as before so old clips are reused
        ("service", Some(s)) => format!("{}@{}{}", s.file.display(), s.chosen, v.model.as_deref().map(|m| format!("|{m}")).unwrap_or_default()),
        _ => model_for(v),
    };
    let key = format!("v3|{}|{}|{}|{}|{:?}|{}", v.provider, v.voice, model, v.speed, v.style, text);
    let hash = hex::encode(Sha256::digest(key.as_bytes()));
    let out = dir.join(format!("{}.wav", &hash[..32]));
    if !out.exists() {
        let tmp = dir.join(format!("{}.part", &hash[..32]));
        let raw_args = match v.provider.as_str() {
            "openai" => openai(text, v, &model, &tmp).await?,
            "elevenlabs" => elevenlabs(text, v, &model, &tmp).await?,
            "piper" => piper(text, v, cfg, &tmp).await?,
            "service" => {
                let wav = service::saved(cfg.service.as_ref())?.speak(text, &v.voice, v.model.as_deref(), v.speed, v.style.as_deref()).await?;
                std::fs::write(&tmp, wav)?;
                vec!["-i".into(), tmp.to_string_lossy().into()]
            }
            "kokoro" => {
                let wav = tmp.with_extension("kokoro.wav");
                kokoro::speak(text, &v.voice, v.speed, &wav).await?;
                std::fs::rename(&wav, &tmp)?;
                vec!["-i".into(), tmp.to_string_lossy().into()]
            }
            "system" => system(text, v, &tmp).await?,
            "command" => command(text, v, &tmp).await?,
            _ => bail!("voice provider 'none' cannot speak"),
        };
        let res = media::to_master_wav(&raw_args, &out, true).await;
        let _ = std::fs::remove_file(&tmp);
        res?;
    }
    let seconds = wav_seconds(&out)?;
    Ok(Clip { path: out, seconds })
}

/// Convert a user-supplied audio file (e.g. recorded human voice-over) once, cached by path+mtime.
pub async fn prepare_file(path: &Path) -> Result<Clip> {
    let meta = std::fs::metadata(path).with_context(|| format!("audio file {}", path.display()))?;
    let stamp = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis()).unwrap_or(0);
    let hash = hex::encode(Sha256::digest(format!("file|{}|{}|{}", path.display(), stamp, meta.len()).as_bytes()));
    let dir = cache_dir().join("files");
    std::fs::create_dir_all(&dir)?;
    let out = dir.join(format!("{}.wav", &hash[..32]));
    if !out.exists() {
        media::to_master_wav(&["-i".into(), path.to_string_lossy().into()], &out, false).await?;
    }
    Ok(Clip { seconds: wav_seconds(&out)?, path: out })
}

fn wav_seconds(p: &Path) -> Result<f64> {
    Ok(crate::audio::read_wav(p)?.seconds())
}

fn model_for(v: &Voice) -> String {
    match v.provider.as_str() {
        "openai" => v.model.clone().or_else(|| std::env::var("REELSCRIPT_OPENAI_MODEL").ok()).unwrap_or_else(|| "gpt-4o-mini-tts".into()),
        "elevenlabs" => v.model.clone().or_else(|| std::env::var("REELSCRIPT_ELEVENLABS_MODEL").ok()).unwrap_or_else(|| "eleven_multilingual_v2".into()),
        "kokoro" => kokoro::version(),
        // retraining a voice under the same name must not serve stale audio
        "piper" => std::fs::metadata(&v.voice)
            .map(|m| {
                let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis());
                format!("{}-{t}", m.len())
            })
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn http() -> reqwest::Client {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(180)).build().expect("http client")
}

async fn openai(text: &str, v: &Voice, model: &str, tmp: &Path) -> Result<Vec<String>> {
    let key = std::env::var("OPENAI_API_KEY").context("OPENAI_API_KEY is not set")?;
    let base = std::env::var("OPENAI_BASE_URL").unwrap_or_else(|_| "https://api.openai.com/v1".into());
    let mut body = serde_json::json!({ "model": model, "voice": v.voice, "input": text, "response_format": "wav" });
    if (v.speed - 1.0).abs() > 1e-3 {
        body["speed"] = v.speed.into();
    }
    if let Some(s) = &v.style {
        body["instructions"] = s.clone().into();
    }
    let r = http().post(format!("{base}/audio/speech")).bearer_auth(key).json(&body).send().await?;
    if !r.status().is_success() {
        let st = r.status();
        bail!("OpenAI TTS {st}: {}", r.text().await.unwrap_or_default());
    }
    std::fs::write(tmp, r.bytes().await?)?;
    Ok(vec!["-i".into(), tmp.to_string_lossy().into()])
}

async fn elevenlabs(text: &str, v: &Voice, model: &str, tmp: &Path) -> Result<Vec<String>> {
    let key = std::env::var("ELEVENLABS_API_KEY").context("ELEVENLABS_API_KEY is not set")?;
    let voice_id = if v.voice.len() == 20 && v.voice.chars().all(|c| c.is_ascii_alphanumeric()) {
        v.voice.clone()
    } else {
        eleven_lookup(&key, &v.voice).await?
    };
    // Highest PCM rate the account allows; 44.1 kHz works on every paid tier.
    let rate = std::env::var("REELSCRIPT_ELEVENLABS_RATE").unwrap_or_else(|_| "44100".into());
    let mut body = serde_json::json!({ "text": text, "model_id": model });
    if (v.speed - 1.0).abs() > 1e-3 {
        body["voice_settings"] = serde_json::json!({ "speed": v.speed.clamp(0.7, 1.2) });
    }
    let r = http()
        .post(format!("https://api.elevenlabs.io/v1/text-to-speech/{voice_id}?output_format=pcm_{rate}"))
        .header("xi-api-key", key)
        .json(&body)
        .send()
        .await?;
    if !r.status().is_success() {
        let st = r.status();
        bail!("ElevenLabs TTS {st}: {}", r.text().await.unwrap_or_default());
    }
    std::fs::write(tmp, r.bytes().await?)?;
    Ok(vec!["-f".into(), "s16le".into(), "-ar".into(), rate, "-ac".into(), "1".into(), "-i".into(), tmp.to_string_lossy().into()])
}

async fn eleven_lookup(key: &str, name: &str) -> Result<String> {
    let r: serde_json::Value = http().get("https://api.elevenlabs.io/v1/voices").header("xi-api-key", key).send().await?.json().await?;
    let want = name.to_lowercase();
    r["voices"]
        .as_array()
        .and_then(|a| {
            a.iter().find(|x| x["name"].as_str().map(|n| n.to_lowercase() == want || n.to_lowercase().starts_with(&want)).unwrap_or(false))
        })
        .and_then(|x| x["voice_id"].as_str().map(String::from))
        .ok_or_else(|| anyhow!("ElevenLabs voice '{name}' not found"))
}

async fn system(text: &str, v: &Voice, tmp: &Path) -> Result<Vec<String>> {
    let txt = tmp.with_extension("txt");
    std::fs::write(&txt, text)?;
    let wav = tmp.with_extension("sys.wav");
    let status = if cfg!(windows) {
        let rate = (((v.speed - 1.0) * 10.0).round() as i64).clamp(-10, 10);
        let select = if v.voice.is_empty() {
            // prefer a natural-sounding installed voice when present
            "foreach($n in @('Microsoft Aria','Microsoft Jenny','Microsoft Zira')){ $hit=$s.GetInstalledVoices()|?{$_.VoiceInfo.Name -like \"$n*\"}|select -First 1; if($hit){$s.SelectVoice($hit.VoiceInfo.Name);break} }".to_string()
        } else {
            format!("$s.SelectVoice('{}')", v.voice.replace('\'', "''"))
        };
        let ps = format!(
            "Add-Type -AssemblyName System.Speech; $s=New-Object System.Speech.Synthesis.SpeechSynthesizer; {select}; $s.Rate={rate}; \
             $f=New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(48000,[System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen,[System.Speech.AudioFormat.AudioChannel]::Mono); \
             $s.SetOutputToWaveFile('{}',$f); $s.Speak([IO.File]::ReadAllText('{}')); $s.Dispose()",
            wav.display().to_string().replace('\'', "''"),
            txt.display().to_string().replace('\'', "''")
        );
        Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &ps]).stdin(Stdio::null()).output().await?
    } else if cfg!(target_os = "macos") {
        let mut c = Command::new("say");
        if !v.voice.is_empty() {
            c.args(["-v", &v.voice]);
        }
        c.args(["-r", &((175.0 * v.speed) as i64).to_string(), "--data-format=LEF32@48000", "-o"]).arg(&wav).arg("-f").arg(&txt);
        c.stdin(Stdio::null()).output().await?
    } else {
        let mut c = Command::new("espeak-ng");
        if !v.voice.is_empty() {
            c.args(["-v", &v.voice]);
        }
        c.args(["-s", &((165.0 * v.speed) as i64).to_string(), "-w"]).arg(&wav).arg("-f").arg(&txt);
        c.stdin(Stdio::null()).output().await?
    };
    let _ = std::fs::remove_file(&txt);
    if !status.status.success() || !wav.exists() {
        bail!("system TTS failed: {}", String::from_utf8_lossy(&status.stderr).trim());
    }
    std::fs::rename(&wav, tmp)?;
    Ok(vec!["-i".into(), tmp.to_string_lossy().into()])
}

/// Piper, run as a separate program (REELSCRIPT_PIPER, the saved setting, else `piper` on PATH). CPU only, offline.
async fn piper(text: &str, v: &Voice, cfg: &Config, tmp: &Path) -> Result<Vec<String>> {
    let exe = std::env::var("REELSCRIPT_PIPER").ok().or_else(|| cfg.piper.clone()).unwrap_or_else(|| "piper".into());
    let txt = tmp.with_extension("txt");
    // Piper reads one utterance per line
    std::fs::write(&txt, text.split_whitespace().collect::<Vec<_>>().join(" "))?;
    let wav = tmp.with_extension("piper.wav");
    let mut c = Command::new(&exe);
    c.arg("-m").arg(&v.voice).arg("-i").arg(&txt).arg("-f").arg(&wav).args(["--sentence-silence", "0.25"]);
    if (v.speed - 1.0).abs() > 1e-3 {
        c.args(["--length-scale", &format!("{:.3}", 1.0 / v.speed)]);
    }
    let out = c.env("PYTHONUTF8", "1").stdin(Stdio::null()).output().await;
    let _ = std::fs::remove_file(&txt);
    let out = out.with_context(|| format!("cannot run Piper ('{exe}'): install piper-tts or set REELSCRIPT_PIPER to its program file"))?;
    if !out.status.success() || !wav.exists() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("Piper failed: {}", err.trim().lines().last().unwrap_or("no output"));
    }
    std::fs::rename(&wav, tmp)?;
    Ok(vec!["-i".into(), tmp.to_string_lossy().into()])
}

/// Any other local engine (Kokoro, XTTS, …): REELSCRIPT_TTS_COMMAND with {text_file} {out} {voice}.
async fn command(text: &str, v: &Voice, tmp: &Path) -> Result<Vec<String>> {
    let tpl = std::env::var("REELSCRIPT_TTS_COMMAND").context("REELSCRIPT_TTS_COMMAND is not set")?;
    let txt = tmp.with_extension("txt");
    std::fs::write(&txt, text)?;
    let wav = tmp.with_extension("cmd.wav");
    let cmdline = tpl
        .replace("{text_file}", &format!("\"{}\"", txt.display()))
        .replace("{out}", &format!("\"{}\"", wav.display()))
        .replace("{voice}", &v.voice);
    let out = if cfg!(windows) {
        Command::new("cmd").args(["/C", &cmdline]).stdin(Stdio::null()).output().await?
    } else {
        Command::new("sh").args(["-c", &cmdline]).stdin(Stdio::null()).output().await?
    };
    let _ = std::fs::remove_file(&txt);
    if !out.status.success() || !wav.exists() {
        bail!("TTS command failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    std::fs::rename(&wav, tmp)?;
    Ok(vec!["-i".into(), tmp.to_string_lossy().into()])
}

/// List voices for the system provider plus configured cloud providers (compact).
pub async fn list_voices() -> String {
    let mut lines = vec![];
    let cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => return format!("{e:#}"),
    };
    let how = if cfg.voice.is_some() { "chosen with set_voice" } else { "automatic; change with set_voice" };
    lines.push(match resolve_with("auto", 1.0, None, &cfg) {
        Ok(v) => format!("auto → {} ({how})", v.label()),
        Err(e) => format!("auto → error: {e}"),
    });
    lines.push(match kokoro::find() {
        Some(_) => format!("kokoro: ready, free and offline (default {}; voices: {})", kokoro::DEFAULT, kokoro::VOICES.join(" ")),
        None => "kokoro: not installed; run `reelscript-mcp install-kokoro` (one-time 370 MB download), then af_heart is the default".into(),
    });
    let files: Vec<String> = known_models(&piper_places(&cfg)).iter().filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned())).collect();
    lines.push(match files.is_empty() {
        true => "piper: no voice files yet; set_voice with the path of an .onnx file".into(),
        false => format!("piper files: {}", files.join(", ")),
    });
    lines.push(match &cfg.service {
        None => "service: set_voice with a speech service's key file (.txt holding its URL and key)".into(),
        Some(s) => match service::saved(Some(s)) {
            Ok(a) => match a.catalog().await {
                Ok(Some(c)) => {
                    let using = s.model.clone().or(a.model.clone()).map(|m| format!("; model {m}")).unwrap_or_default();
                    let models = if c.models.is_empty() { String::new() } else { format!("; models: {} (change with `voice --model NAME`)", c.models.join(", ")) };
                    format!("service: ready at {} (voices: {}{using}{models})", a.base, c.voices.join(", "))
                }
                Ok(None) => format!("service: ready at {}", a.base),
                Err(e) => format!("service: {e}"),
            },
            Err(e) => format!("service: {e:#}"),
        },
    });
    lines.push(format!(
        "openai: {} (voices: alloy ash ballad coral echo fable nova onyx sage shimmer verse; @style sets tone)",
        if std::env::var("OPENAI_API_KEY").is_ok() { "ready" } else { "set OPENAI_API_KEY" }
    ));
    lines.push(format!(
        "elevenlabs: {} (voice = id or name)",
        if std::env::var("ELEVENLABS_API_KEY").is_ok() { "ready" } else { "set ELEVENLABS_API_KEY" }
    ));
    lines.push(format!(
        "command: {}",
        if std::env::var("REELSCRIPT_TTS_COMMAND").is_ok() { "ready" } else { "set REELSCRIPT_TTS_COMMAND (e.g. a Kokoro CLI)" }
    ));
    if cfg!(windows) {
        let out = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", "Add-Type -AssemblyName System.Speech; (New-Object System.Speech.Synthesis.SpeechSynthesizer).GetInstalledVoices() | % { $_.VoiceInfo.Name }"])
            .stdin(Stdio::null())
            .output()
            .await;
        if let Ok(o) = out {
            let names: Vec<String> = String::from_utf8_lossy(&o.stdout).lines().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            lines.push(format!("system: {}", names.join(", ")));
        }
    } else if cfg!(target_os = "macos") {
        lines.push("system: macOS `say` voices (say -v '?')".into());
    } else {
        lines.push("system: espeak-ng voices".into());
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voices() -> PathBuf {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("reelscript-voices-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for f in ["en_US-james-medium.onnx", "en_US-am-medium.onnx"] {
            std::fs::write(d.join(f), "x").unwrap();
            std::fs::write(d.join(format!("{f}.json")), "{}").unwrap();
        }
        d
    }

    #[test]
    fn piper_voice_is_found_by_path_name_or_default() {
        let d = voices();
        let am = d.join("en_US-am-medium.onnx");
        assert_eq!(piper_model("", std::slice::from_ref(&am)).unwrap(), am);
        assert_eq!(piper_model(am.to_str().unwrap(), &[]).unwrap(), am);
        // "am" is also inside "james": the whole name part must win
        assert_eq!(piper_model("am", std::slice::from_ref(&d)).unwrap(), am);
        assert_eq!(piper_model("james", &[am]).unwrap(), d.join("en_US-james-medium.onnx"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn piper_errors_say_what_is_missing() {
        let d = voices();
        let am = d.join("en_US-am-medium.onnx");
        let err = |s: &str, p: &[PathBuf]| piper_model(s, p).unwrap_err().to_string();
        assert!(err("", &[]).contains("set_voice"));
        assert!(err("nobody", std::slice::from_ref(&d)).contains("Known: en_US-am-medium, en_US-james-medium"));
        assert!(err("", std::slice::from_ref(&d)).contains("several voices"));
        std::fs::remove_file(d.join("en_US-am-medium.onnx.json")).unwrap();
        assert!(err("", std::slice::from_ref(&am)).contains("settings file"));
        // a deleted voice must not silently become the other person's voice in that folder
        std::fs::remove_file(&am).unwrap();
        assert!(err("", &[am]).contains("not found"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn pasted_forms_are_understood() {
        for s in ["C:/v/a.onnx", "\"C:/v/a.onnx\"", "C:/v/a.onnx.json", "piper:C:/v/a.onnx", "Piper:\"C:/v/a.onnx\""] {
            assert_eq!(normalize(s), "piper:C:/v/a.onnx", "{s}");
        }
        assert_eq!(normalize("openai:nova"), "openai:nova");
        assert_eq!(normalize("piper"), "piper");
        assert_eq!(normalize("me"), "me");
    }

    #[test]
    fn chosen_voice_is_used_and_can_be_switched() {
        let d = voices();
        let label = |spec: &str, c: &Config| resolve_with(spec, 1.0, None, c).unwrap().label();
        let pick = |want: &str, c: &Config| choose(want, c).unwrap();
        // full names, because a voice configured on this computer may share a short name
        let mut c = Config { voice_folders: vec![d.clone()], ..Default::default() };
        c.voice = Some(format!("piper:{}", pick("en_US-am-medium", &c).voice));
        assert_eq!(label("auto", &c), "piper:en_US-am-medium");
        assert_eq!(label("piper", &c), "piper:en_US-am-medium");
        c.voice = Some(format!("piper:{}", pick("james", &c).voice));
        assert_eq!(label("auto", &c), "piper:en_US-james-medium");
        assert_eq!(label("piper:en_US-am-medium", &c), "piper:en_US-am-medium"); // a script can still name its own
        assert_eq!(label("openai:nova", &c), "openai:nova");
        assert_eq!(pick("openai:nova", &c).label(), "openai:nova");
        assert!(choose("me.voicepack.zip", &c).unwrap_err().to_string().contains(".onnx"));
        // Kokoro voices by full or short name, and bare `kokoro` keeps the Kokoro voice chosen before
        assert_eq!(pick("heart", &c).label(), "kokoro:af_heart");
        assert_eq!(label("kokoro", &c), "kokoro:af_heart");
        c.voice = Some("kokoro:am_michael".into());
        assert_eq!(label("auto", &c), "kokoro:am_michael");
        assert_eq!(label("kokoro", &c), "kokoro:am_michael");
        assert_eq!(label("kokoro:bella", &c), "kokoro:af_bella");
        assert!(resolve_with("kokoro:nobody", 1.0, None, &c).unwrap_err().to_string().contains("af_heart"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn label_is_short() {
        let v = |p: &str, n: &str| Voice { provider: p.into(), voice: n.into(), speed: 1.0, style: None, model: None }.label();
        assert_eq!(v("piper", "voices/en_US-am-medium.onnx"), "piper:en_US-am-medium");
        assert_eq!(v("openai", "coral"), "openai:coral");
        assert_eq!(v("system", ""), "system");
    }

    /// Speaks with the real voice: `cargo test -- --ignored` with REELSCRIPT_PIPER_VOICE set.
    #[tokio::test]
    #[ignore = "needs Piper, ffmpeg and REELSCRIPT_PIPER_VOICE"]
    async fn piper_speaks_and_speed_changes_length() {
        let mut v = resolve("piper", 1.0, None).unwrap();
        let text = format!("Your task was added to the list. Run {}.", std::process::id());
        let normal = synth(&text, &v).await.unwrap();
        assert!(normal.seconds > 1.0, "{} s", normal.seconds);
        let pcm = crate::audio::read_wav(&normal.path).unwrap();
        assert!(pcm.data.iter().any(|s| s.abs() > 0.05), "silent audio");
        v.speed = 1.5;
        let fast = synth(&text, &v).await.unwrap();
        assert!(fast.seconds < normal.seconds * 0.85, "{} vs {}", fast.seconds, normal.seconds);
    }
}
