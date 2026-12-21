//! An OpenAI-compatible speech service described by a small text file holding its address and key.
//! Only the file's *path* is saved in the settings; the key is read when needed and never printed.

use crate::config::Service;
use anyhow::{Context, Result, bail};
use std::path::Path;
use std::time::Duration;

pub struct Catalog {
    pub voices: Vec<String>,
    pub default: Option<String>,
    pub models: Vec<String>,
}

pub struct Access {
    /// e.g. `http://localhost:8000/v1`
    pub base: String,
    key: String,
    pub voice: Option<String>,
    pub model: Option<String>,
}

pub fn read(file: &Path) -> Result<Access> {
    let text = std::fs::read_to_string(file).with_context(|| format!("cannot read the voice service's key file {}", file.display()))?;
    parse(&text).with_context(|| format!("in {}", file.display()))
}

/// Find the address, key, and optional voice/model in free-form text: notes, `.env` lines or a pasted
/// sample command.
fn parse(text: &str) -> Result<Access> {
    let end = |s: &str| s.find(|c: char| c.is_whitespace() || "\"'`<>,;".contains(c)).unwrap_or(s.len());
    let low = text.to_ascii_lowercase(); // same byte offsets as `text`
    let url = low
        .find("http://")
        .into_iter()
        .chain(low.find("https://"))
        .min()
        .map(|i| &text[i..i + end(&text[i..])])
        .context("no web address (http://… or https://…) found")?;
    // A pasted `https://https://host` would otherwise look like a service that isn't running.
    if let Some((first, rest)) = url.split_once("://")
        && let Some((second, _)) = rest.split_once(':').filter(|(s, _)| matches!(s.to_ascii_lowercase().as_str(), "http" | "https"))
    {
        bail!("the web address in the key file has a typo: it starts with {first}://{second}:// (one too many); remove one");
    }
    let u = reqwest::Url::parse(url).context("the web address is not valid")?;
    if u.scheme() == "http" && !is_local(&u) {
        bail!("the address uses http, which would send the key unprotected to {}; use https", u.host_str().unwrap_or("?"));
    }
    let path = u.path().trim_end_matches('/');
    let path = path.strip_suffix("/audio/speech").unwrap_or(path);
    let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
    let base = format!("{}://{}{port}{}", u.scheme(), u.host_str().context("the web address has no host")?, if path.is_empty() { "/v1" } else { path });

    let after = |label: &str| -> Option<String> {
        low.match_indices(label).find_map(|(i, _)| {
            let rest = text[i + label.len()..].trim_start_matches(|c: char| c == ' ' || c == ':' || c == '=' || c == '"' || c == '\'');
            let tok = &rest[..end(rest)];
            (tok.len() >= 8 && !tok.to_ascii_lowercase().starts_with("http")).then(|| tok.to_string())
        })
    };
    let key = after("bearer ").or_else(|| after("key")).or_else(|| after("token")).context("no key found (expected a line like `Key: …`)")?;
    let field = |name: &str| -> Option<String> {
        let rest = text.split_once(&format!("\"{name}\""))?.1.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
        rest.split('"').next().filter(|s| !s.is_empty()).map(String::from)
    };
    Ok(Access { base, key, voice: field("voice"), model: field("model") })
}

fn is_local(u: &reqwest::Url) -> bool {
    matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

impl Access {
    fn client(&self) -> Result<reqwest::Client> {
        let mut b = reqwest::Client::builder().timeout(Duration::from_secs(300)).connect_timeout(Duration::from_secs(5)).redirect(reqwest::redirect::Policy::none());
        if reqwest::Url::parse(&self.base).is_ok_and(|u| is_local(&u)) {
            b = b.no_proxy();
        }
        Ok(b.build()?)
    }

    async fn checked(&self, r: reqwest::Result<reqwest::Response>) -> Result<reqwest::Response> {
        let r = match r {
            Ok(r) => r,
            Err(e) if e.is_connect() || e.is_timeout() => bail!("the voice service at {} is not answering. Is it running?", self.base),
            Err(e) => return Err(e.without_url().into()),
        };
        let st = r.status();
        if st.is_success() {
            return Ok(r);
        }
        if st.as_u16() == 401 || st.as_u16() == 403 {
            bail!("the voice service refused the key ({st}). Check the key file");
        }
        let body = r.text().await.unwrap_or_default().replace(&self.key, "<key>");
        let msg = serde_json::from_str::<serde_json::Value>(&body).ok().and_then(|v| v["error"]["message"].as_str().map(String::from)).unwrap_or(body);
        bail!("voice service {st}: {}", msg.chars().take(300).collect::<String>())
    }

    /// Voice names and the service's default, or None when the service has no such list.
    pub async fn voices(&self) -> Result<Option<(Vec<String>, Option<String>)>> {
        Ok(self.catalog().await?.map(|c| (c.voices, c.default)))
    }

    /// What `/audio/voices` lists: voices, the default voice, and models when the service names them.
    pub async fn catalog(&self) -> Result<Option<Catalog>> {
        let r = self.client()?.get(format!("{}/audio/voices", self.base)).bearer_auth(&self.key).timeout(Duration::from_secs(10)).send().await;
        if r.as_ref().is_ok_and(|r| r.status().as_u16() == 404) {
            return Ok(None);
        }
        let v: serde_json::Value = self.checked(r).await?.json().await?;
        let names = |k: &str| -> Vec<String> {
            v[k].as_array().into_iter().flatten().filter_map(|x| x.as_str().or_else(|| x["id"].as_str()).or_else(|| x["name"].as_str()).map(String::from)).collect()
        };
        let mut models = names("models");
        if models.is_empty() {
            models = self.models().await.unwrap_or_default();
        }
        Ok(Some(Catalog { voices: names("voices"), default: v["default"].as_str().map(String::from), models }))
    }

    /// The OpenAI-style model list (`GET /models`), if the service has one.
    async fn models(&self) -> Result<Vec<String>> {
        let r = self.client()?.get(format!("{}/models", self.base)).bearer_auth(&self.key).timeout(Duration::from_secs(10)).send().await?;
        if !r.status().is_success() {
            return Ok(vec![]);
        }
        let v: serde_json::Value = r.json().await?;
        Ok(v["data"].as_array().or(v["models"].as_array()).into_iter().flatten().filter_map(|x| x.as_str().or_else(|| x["id"].as_str()).map(String::from)).collect())
    }

    /// Speech as an uncompressed WAV.
    pub async fn speak(&self, text: &str, voice: &str, model: Option<&str>, speed: f64, style: Option<&str>) -> Result<Vec<u8>> {
        // Many services answer an unknown name with some other voice instead of an error.
        if let Some((names, _)) = self.voices().await?
            && !voice.is_empty()
            && !names.is_empty()
            && !names.iter().any(|n| n == voice)
        {
            bail!("the voice service has no voice '{voice}'. It has: {}", names.join(", "));
        }
        let mut body = serde_json::json!({ "model": model.or(self.model.as_deref()).unwrap_or("tts-1-hd"), "input": text, "response_format": "wav" });
        if !voice.is_empty() {
            body["voice"] = voice.into();
        }
        if (speed - 1.0).abs() > 1e-3 {
            body["speed"] = speed.into();
        }
        if let Some(s) = style {
            body["instructions"] = s.into();
        }
        let client = self.client()?;
        for wait in [1, 3, 0] {
            let r = client.post(format!("{}/audio/speech", self.base)).bearer_auth(&self.key).json(&body).send().await;
            if wait > 0 && r.as_ref().is_ok_and(|r| matches!(r.status().as_u16(), 429 | 503)) {
                tokio::time::sleep(Duration::from_secs(wait)).await; // busy: let it finish other lines
                continue;
            }
            return Ok(self.checked(r).await?.bytes().await?.to_vec());
        }
        unreachable!()
    }
}

/// The saved service, or how to add one.
pub fn saved(cfg: Option<&Service>) -> Result<Access> {
    read(&cfg.context("no voice service set: use set_voice with the path of its key file (a .txt with the address and key)")?.file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_notes_env_files_and_sample_commands() {
        let a = parse("Key: sk-test-1234567890\n\nSample Command: Invoke-WebRequest http://localhost:8000/v1/audio/speech -Method Post -Headers @{ Authorization = \"Bearer sk-test-1234567890\" } -Body '{\"model\":\"my-model\",\"voice\":\"calm\",\"input\":\"Hello\"}'").unwrap();
        assert_eq!((a.base.as_str(), a.key.as_str()), ("http://localhost:8000/v1", "sk-test-1234567890"));
        assert_eq!((a.voice.as_deref(), a.model.as_deref()), (Some("calm"), Some("my-model")));
        let a = parse("API_KEY=abcdefgh12345\nURL=https://voice.example.com").unwrap();
        assert_eq!((a.base.as_str(), a.key.as_str(), a.voice), ("https://voice.example.com/v1", "abcdefgh12345", None));
    }

    #[test]
    fn refuses_unusable_or_unsafe_files() {
        let err = |t: &str| parse(t).err().unwrap().to_string();
        assert!(err("Key: sk-test-1234567890").contains("no web address"));
        assert!(err("http://localhost:1/v1").contains("no key"));
        assert!(err("Key: sk-test-1234567890 http://voice.example.com/v1").contains("https"));
        assert!(err("Key: sk-test-1234567890 https://https://localhost:8000/v1").contains("typo: it starts with https://https://"));
        assert!(parse("Key: sk-test-1234567890 http://localhost:8000/v1").is_ok()); // a port is not a second scheme
    }
}
