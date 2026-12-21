//! The user's saved choices (currently: which voice narrates), in `~/.reelscript/config.json`.
//! Only paths and names are stored; voice files stay where the user keeps them.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// What `@voice auto` uses: `piper:FULL_PATH.onnx`, `openai:coral`, … None = pick automatically.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    /// The Piper program, remembered so the command line works without environment variables.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub piper: Option<String>,
    /// Folders voices were chosen from, so they can be picked again by name.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub voice_folders: Vec<PathBuf>,
    /// A speech service (OpenAI-style), used by `@voice service[:name]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service: Option<Service>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Service {
    /// Text file with the address and key. The key itself is never copied into these settings.
    pub file: PathBuf,
    /// When it was last chosen. Part of the narration cache key, so choosing it again after the
    /// service's voice was improved makes fresh audio.
    #[serde(default)]
    pub chosen: u64,
    /// The service's model to use, when not the one in the key file (`reelscript-mcp voice --model NAME`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

pub fn dir() -> PathBuf {
    std::env::var_os("REELSCRIPT_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|d| d.join(".reelscript")))
        .unwrap_or_else(|| std::env::temp_dir().join("reelscript"))
}

impl Config {
    pub fn load() -> Result<Config> {
        Self::load_from(&dir().join("config.json"))
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&dir().join("config.json"))
    }

    fn load_from(p: &Path) -> Result<Config> {
        match std::fs::read_to_string(p) {
            Ok(s) => serde_json::from_str(s.trim_start_matches('\u{feff}')).with_context(|| format!("settings file {} is not valid", p.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", p.display())),
        }
    }

    fn save_to(&self, p: &Path) -> Result<()> {
        std::fs::create_dir_all(p.parent().context("bad settings path")?)?;
        // write beside it, then swap, so a crash never leaves half a file
        let tmp = p.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, p).with_context(|| format!("cannot write {}", p.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_loads() {
        let p = std::env::temp_dir().join(format!("reelscript-config-{}", std::process::id())).join("config.json");
        assert_eq!(Config::load_from(&p).unwrap(), Config::default());
        let c = Config { voice: Some("openai:nova".into()), piper: None, voice_folders: vec!["voices".into()], service: Some(Service { file: "key.txt".into(), chosen: 7, model: Some("fast".into()) }) };
        c.save_to(&p).unwrap();
        c.save_to(&p).unwrap(); // replacing an existing file works too
        assert_eq!(Config::load_from(&p).unwrap(), c);
        std::fs::write(&p, "{oops").unwrap();
        assert!(Config::load_from(&p).unwrap_err().to_string().contains("not valid"));
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }
}
