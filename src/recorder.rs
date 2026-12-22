//! Screen capture: DevTools screencast frames at device-pixel resolution → constant-frame-rate
//! lossless H.264 intermediate. Frames are placed on a wall-clock grid so narration timestamps
//! taken on the same clock line up exactly.

use crate::media;
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use chromiumoxide::cdp::browser_protocol::page::{
    EventScreencastFrame, ScreencastFrameAckParams, StartScreencastFormat, StartScreencastParams, StopScreencastParams,
};
use chromiumoxide::page::Page;
use futures::StreamExt;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;

/// How well the browser kept up while recording (written to the timeline).
#[derive(Default, Clone, Debug)]
pub struct Capture {
    /// frames the browser sent (it sends one only when the picture changes)
    pub frames: u64,
    /// how late frames arrived after the browser drew them, beyond the quickest one
    pub max_lag_ms: f64,
    pub mean_lag_ms: f64,
    /// video frames that had to repeat an older picture because the writer fell behind
    pub stalled_frames: u64,
}

pub struct Recorder {
    page: Page,
    child: Child,
    listener: JoinHandle<()>,
    pump: JoinHandle<Result<u64>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    /// capture stats, plus raw lag sum, minimum and maximum (the browser's clock can be offset from ours)
    stats: Arc<Mutex<(Capture, f64, f64, f64)>>,
    pub t0: Instant,
    fps: u32,
}

impl Recorder {
    pub async fn start(page: &Page, width: u32, height: u32, fps: u32, out: &Path) -> Result<Recorder> {
        let ff = media::ffmpeg().await?;
        let latest: Arc<Mutex<Option<Arc<Vec<u8>>>>> = Arc::new(Mutex::new(None));

        let mut events = page.event_listener::<EventScreencastFrame>().await?;
        let (first_tx, first_rx) = tokio::sync::oneshot::channel::<()>();
        let l2 = latest.clone();
        let p2 = page.clone();
        let stats: Arc<Mutex<(Capture, f64, f64, f64)>> = Arc::new(Mutex::new((Capture::default(), 0.0, f64::MAX, f64::MIN)));
        let st2 = stats.clone();
        let listener = tokio::spawn(async move {
            let mut first = Some(first_tx);
            while let Some(ev) = events.next().await {
                let b64: &str = ev.data.as_ref();
                if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
                    *l2.lock().unwrap() = Some(Arc::new(bytes));
                    let mut st = st2.lock().unwrap();
                    st.0.frames += 1;
                    if let (Some(ts), Ok(now)) = (&ev.metadata.timestamp, std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)) {
                        let lag = (now.as_secs_f64() - *ts.inner()) * 1000.0;
                        st.1 += lag;
                        st.2 = st.2.min(lag);
                        st.3 = st.3.max(lag);
                    }
                    if let Some(tx) = first.take() {
                        let _ = tx.send(());
                    }
                }
                let _ = p2.execute(ScreencastFrameAckParams::new(ev.session_id)).await;
            }
        });

        let mut child = Command::new(&ff.path)
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "image2pipe", "-framerate", &fps.to_string(), "-c:v", "mjpeg", "-i", "pipe:0"])
            // JPEG frames are full-range BT.601; convert once to broadcast-standard BT.709 limited range
            .args([
                "-vf",
                &format!("scale={width}:{height}:flags=lanczos+accurate_rnd+full_chroma_int:in_range=full:out_range=tv:in_color_matrix=bt601:out_color_matrix=bt709,format=yuv420p"),
            ])
            .args(["-c:v", "libx264", "-preset", "ultrafast", "-qp", "0", "-r", &fps.to_string()])
            .args(["-color_range", "tv", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709"])
            .arg(out)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("starting ffmpeg recorder")?;

        page.execute(
            StartScreencastParams::builder()
                .format(StartScreencastFormat::Jpeg)
                .quality(92)
                .max_width(width as i64)
                .max_height(height as i64)
                .every_nth_frame(1)
                .build(),
        )
        .await?;
        // force a paint so the first frame arrives even on a static page
        let _ = page.evaluate("new Promise(r => requestAnimationFrame(() => r(1)))").await;
        if tokio::time::timeout(Duration::from_secs(8), first_rx).await.is_err() {
            bail!("no frames from the browser screencast");
        }

        let t0 = Instant::now();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut stdin = child.stdin.take().ok_or_else(|| anyhow!("ffmpeg stdin"))?;
        let (l3, s3, st3) = (latest.clone(), stop.clone(), stats.clone());
        let pump = tokio::spawn(async move {
            let mut written: u64 = 0;
            let tick = Duration::from_micros(1_000_000 / fps as u64 / 2);
            loop {
                let stopping = s3.load(std::sync::atomic::Ordering::SeqCst);
                let due = (t0.elapsed().as_secs_f64() * fps as f64).floor() as u64 + 1;
                let frame = l3.lock().unwrap().clone();
                if let Some(f) = frame {
                    if due > written + 1 {
                        st3.lock().unwrap().0.stalled_frames += due - written - 1;
                    }
                    while written < due {
                        stdin.write_all(&f).await.context("writing frame to ffmpeg")?;
                        written += 1;
                    }
                }
                if stopping {
                    break;
                }
                tokio::time::sleep(tick).await;
            }
            stdin.shutdown().await.ok();
            drop(stdin);
            Ok(written)
        });

        Ok(Recorder { page: page.clone(), child, listener, pump, stop, stats, t0, fps })
    }

    /// Stop and return the exact video duration in seconds, and how well capture kept up.
    pub async fn stop(self) -> Result<(f64, Capture)> {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let written = self.pump.await.map_err(|e| anyhow!(e))??;
        let _ = self.page.execute(StopScreencastParams::default()).await;
        self.listener.abort();
        let out = tokio::time::timeout(Duration::from_secs(600), self.child.wait_with_output()).await.context("ffmpeg recorder did not finish")??;
        if !out.status.success() {
            bail!("ffmpeg recorder failed: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        let (mut cap, lag_sum, lag_min, lag_max) = self.stats.lock().unwrap().clone();
        if cap.frames > 0 && lag_max >= lag_min {
            // measured from the fastest frame, which arrived with next to no delay
            cap.max_lag_ms = lag_max - lag_min;
            cap.mean_lag_ms = lag_sum / cap.frames as f64 - lag_min;
        }
        Ok((written as f64 / self.fps as f64, cap))
    }
}
