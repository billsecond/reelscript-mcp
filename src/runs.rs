//! Renders in progress, so `reelscript-mcp stop` can find one and stop it cleanly without touching
//! the MCP server that Claude is using. Each render writes `<pid>-<n>.json` to the runs folder and
//! removes it when it ends; `stop` drops a `<pid>-<n>.stop` file next to it, and the render then
//! closes its browser, deletes its unfinished files and writes no video.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

/// Set by Ctrl+C on the command line.
pub static CTRL_C: AtomicBool = AtomicBool::new(false);
/// This process is a command-line render (not the MCP server), so `stop` may end it as a last resort.
pub static CLI: AtomicBool = AtomicBool::new(false);
static SEQ: AtomicU32 = AtomicU32::new(0);

#[derive(Serialize, Deserialize, Clone)]
pub struct Entry {
    pub pid: u32,
    pub id: String,
    pub out: String,
    pub started: u64,
    pub cli: bool,
}

pub fn dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("reelscript").join("runs")
}

pub struct Registration {
    entry: Mutex<Entry>,
    file: PathBuf,
    marker: PathBuf,
    /// unfinished files to delete if the render is stopped
    leftovers: Mutex<Vec<PathBuf>>,
}

impl Registration {
    pub fn new(label: &str) -> Registration {
        let pid = std::process::id();
        let id = format!("{pid}-{}", SEQ.fetch_add(1, Ordering::SeqCst));
        let d = dir();
        let _ = std::fs::create_dir_all(&d);
        let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|t| t.as_secs()).unwrap_or(0);
        let entry = Entry { pid, id: id.clone(), out: label.to_string(), started, cli: CLI.load(Ordering::SeqCst) };
        let r =
            Registration { entry: Mutex::new(entry), file: d.join(format!("{id}.json")), marker: d.join(format!("{id}.stop")), leftovers: Mutex::new(vec![]) };
        let _ = std::fs::remove_file(&r.marker);
        r.save();
        r
    }

    fn save(&self) {
        if let Ok(j) = serde_json::to_string(&*self.entry.lock().unwrap()) {
            let _ = std::fs::write(&self.file, j);
        }
    }

    /// Name the video being made, so `stop NAME` can pick this render.
    pub fn set_out(&self, out: &Path) {
        self.entry.lock().unwrap().out = out.display().to_string();
        self.save();
    }

    pub fn leave(&self, p: &Path) {
        self.leftovers.lock().unwrap().push(p.to_path_buf());
    }

    pub fn keep(&self, p: &Path) {
        self.leftovers.lock().unwrap().retain(|x| x != p);
    }

    /// Resolves when someone asks this render to stop.
    pub async fn stopped(&self) -> &'static str {
        loop {
            if CTRL_C.load(Ordering::SeqCst) {
                return "Ctrl+C";
            }
            if self.marker.exists() {
                return "reelscript-mcp stop";
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    /// Delete the unfinished files (the programs writing them may take a moment to let go).
    pub async fn clean(&self) {
        let list = std::mem::take(&mut *self.leftovers.lock().unwrap());
        for _ in 0..15 {
            let mut left = false;
            for p in &list {
                let gone = if p.is_dir() { std::fs::remove_dir_all(p).is_ok() } else { std::fs::remove_file(p).is_ok() || !p.exists() };
                left |= !gone && p.exists();
            }
            if !left {
                return;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
        let _ = std::fs::remove_file(&self.marker);
    }
}

/// Renders running now (entries of processes that have ended are removed).
pub fn list() -> Vec<Entry> {
    let mut out = vec![];
    let Ok(rd) = std::fs::read_dir(dir()) else { return out };
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().is_none_or(|x| x != "json") {
            continue;
        }
        match std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str::<Entry>(&t).ok()) {
            Some(en) if crate::cleanup::alive(en.pid) => out.push(en),
            _ => {
                let _ = std::fs::remove_file(&p);
                let _ = std::fs::remove_file(p.with_extension("stop"));
            }
        }
    }
    out.sort_by_key(|e| e.started);
    out
}

/// Stop renders whose video path contains `filter` (all of them without one).
pub async fn stop(filter: Option<&str>) -> String {
    let want = filter.map(|f| f.to_lowercase());
    let picked: Vec<Entry> = list().into_iter().filter(|e| want.as_ref().is_none_or(|w| e.out.to_lowercase().contains(w))).collect();
    if picked.is_empty() {
        return match filter {
            Some(f) => format!("no render matching \"{f}\" is running"),
            None => "no render is running".into(),
        };
    }
    let d = dir();
    for e in &picked {
        let _ = std::fs::write(d.join(format!("{}.stop", e.id)), "");
    }
    // a render notices within a quarter second, then closes its browser and deletes its unfinished files
    let mut lines = vec![];
    for e in &picked {
        let file = d.join(format!("{}.json", e.id));
        let mut done = false;
        for _ in 0..80 {
            if !file.exists() || !crate::cleanup::alive(e.pid) {
                done = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        if done {
            lines.push(format!("stopped {} (no video was written)", e.out));
        } else if e.cli {
            end_process(e.pid);
            let _ = std::fs::remove_file(&file);
            lines.push(format!("ended the render of {} (process {}); it did not stop by itself", e.out, e.pid));
        } else {
            // never end the MCP server: Claude would lose its tools until a new session
            lines.push(format!("asked the render of {} to stop; it is inside Claude's ReelScript server and has not finished stopping", e.out));
        }
    }
    lines.join("\n")
}

fn end_process(pid: u32) {
    #[cfg(windows)]
    let _ = std::process::Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).output();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("kill").args(["-TERM", &pid.to_string()]).output();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_file_reaches_the_render() {
        let r = Registration::new("unit-test-video.mp4");
        assert!(list().iter().any(|e| e.out == "unit-test-video.mp4"));
        std::fs::write(&r.marker, "").unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        assert_eq!(rt.block_on(r.stopped()), "reelscript-mcp stop");
        let f = r.file.clone();
        drop(r);
        assert!(!f.exists());
    }
}
