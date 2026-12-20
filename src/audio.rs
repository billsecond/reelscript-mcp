//! Lossless audio core: every source is converted once to 48 kHz stereo 32-bit float,
//! mixed sample-accurately in memory, and only encoded once at the very end.

use anyhow::{Context, Result, bail};
use std::path::Path;

pub const SR: u32 = 48_000;

/// Interleaved stereo f32 at 48 kHz.
#[derive(Clone, Default)]
pub struct Pcm {
    pub data: Vec<f32>,
}

impl Pcm {
    pub fn frames(&self) -> usize {
        self.data.len() / 2
    }
    pub fn seconds(&self) -> f64 {
        self.frames() as f64 / SR as f64
    }
}

/// Read a WAV file (PCM 16/24/32 or IEEE float 32/64, any channel count; must already be 48 kHz).
pub fn read_wav(path: &Path) -> Result<Pcm> {
    let buf = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if buf.len() < 12 || &buf[0..4] != b"RIFF" || &buf[8..12] != b"WAVE" {
        bail!("{} is not a WAV file", path.display());
    }
    let (mut fmt, mut ch, mut sr, mut bits) = (0u16, 0u16, 0u32, 0u16);
    let mut off = 12usize;
    let mut data: Option<&[u8]> = None;
    while off + 8 <= buf.len() {
        let id = &buf[off..off + 4];
        let size = u32::from_le_bytes(buf[off + 4..off + 8].try_into().unwrap()) as usize;
        let body = off + 8;
        if id == b"fmt " {
            fmt = u16::from_le_bytes([buf[body], buf[body + 1]]);
            ch = u16::from_le_bytes([buf[body + 2], buf[body + 3]]);
            sr = u32::from_le_bytes(buf[body + 4..body + 8].try_into().unwrap());
            bits = u16::from_le_bytes([buf[body + 14], buf[body + 15]]);
            if fmt == 0xFFFE && size >= 26 {
                fmt = u16::from_le_bytes([buf[body + 24], buf[body + 25]]);
            }
        } else if id == b"data" {
            let end = body.saturating_add(size).min(buf.len());
            data = Some(&buf[body..end]);
            break;
        }
        off = body + size + (size & 1);
    }
    let data = data.context("WAV has no data chunk")?;
    if sr != SR {
        bail!("internal: expected 48 kHz WAV, got {sr}");
    }
    let ch = ch.max(1) as usize;
    let bps = (bits / 8) as usize;
    let n = data.len() / bps;
    let sample = |i: usize| -> f32 {
        let b = &data[i * bps..i * bps + bps];
        match (fmt, bits) {
            (3, 32) => f32::from_le_bytes(b.try_into().unwrap()),
            (3, 64) => f64::from_le_bytes(b.try_into().unwrap()) as f32,
            (1, 16) => i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0,
            (1, 24) => (((b[2] as i32) << 24 | (b[1] as i32) << 16 | (b[0] as i32) << 8) >> 8) as f32 / 8_388_608.0,
            (1, 32) => i32::from_le_bytes(b.try_into().unwrap()) as f32 / 2_147_483_648.0,
            _ => 0.0,
        }
    };
    if !matches!((fmt, bits), (3, 32) | (3, 64) | (1, 16) | (1, 24) | (1, 32)) {
        bail!("unsupported WAV format {fmt}/{bits}");
    }
    let frames = n / ch;
    let mut out = Vec::with_capacity(frames * 2);
    for f in 0..frames {
        let l = sample(f * ch);
        let r = if ch > 1 { sample(f * ch + 1) } else { l };
        out.push(l);
        out.push(r);
    }
    Ok(Pcm { data: out })
}

/// Write 48 kHz stereo IEEE-float WAV.
pub fn write_wav(path: &Path, pcm: &Pcm) -> Result<()> {
    let data_len = (pcm.data.len() * 4) as u32;
    let mut b = Vec::with_capacity(58 + data_len as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(50 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&18u32.to_le_bytes());
    b.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&SR.to_le_bytes());
    b.extend_from_slice(&(SR * 8).to_le_bytes());
    b.extend_from_slice(&8u16.to_le_bytes());
    b.extend_from_slice(&32u16.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(b"fact");
    b.extend_from_slice(&4u32.to_le_bytes());
    b.extend_from_slice(&((pcm.data.len() / 2) as u32).to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for s in &pcm.data {
        b.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, b).with_context(|| format!("writing {}", path.display()))
}

/// A mix bus covering the whole video.
pub struct Bus {
    pub pcm: Pcm,
}

impl Bus {
    pub fn new(seconds: f64) -> Self {
        let frames = (seconds * SR as f64).ceil() as usize;
        Bus { pcm: Pcm { data: vec![0.0; frames * 2] } }
    }
    /// Add `src` starting at `at` seconds with linear `gain`. Sample-accurate, no resampling.
    pub fn add(&mut self, src: &Pcm, at: f64, gain: f32) {
        let start = ((at.max(0.0)) * SR as f64).round() as usize * 2;
        let dst = &mut self.pcm.data;
        if start >= dst.len() {
            return;
        }
        let n = src.data.len().min(dst.len() - start);
        for i in 0..n {
            dst[start + i] += src.data[i] * gain;
        }
    }
    pub fn is_silent(&self) -> bool {
        self.pcm.data.iter().all(|s| s.abs() < 1e-6)
    }
}

/// Tiny deterministic PRNG for sound synthesis.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as f32 / (1u64 << 31) as f32) * 2.0 - 1.0
    }
}

/// Synthesized UI sounds (no bundled assets): a soft mouse click and a light key tick.
pub fn sfx(kind: &str, seed: u64) -> Pcm {
    let mut rng = Lcg(seed.wrapping_mul(0x9E3779B97F4A7C15) ^ 0xABCDEF);
    let (len_ms, tone_hz, tone_amp, noise_amp, tau_n, tau_t) = match kind {
        "key" => (28.0, 3100.0 + 400.0 * rng.next() as f64, 0.05, 0.16, 0.0022, 0.004),
        _ => (40.0, 2100.0, 0.10, 0.22, 0.0030, 0.0065),
    };
    let n = (len_ms / 1000.0 * SR as f64) as usize;
    let mut out = Vec::with_capacity(n * 2);
    let mut hp_prev_in = 0.0f32;
    let mut hp_prev_out = 0.0f32;
    let pan = if kind == "key" { 0.08 * rng.next() } else { 0.0 };
    for i in 0..n {
        let t = i as f64 / SR as f64;
        let x = rng.next();
        // one-pole high-pass on noise for a crisp, non-boomy transient
        let hp = 0.92 * (hp_prev_out + x - hp_prev_in);
        hp_prev_in = x;
        hp_prev_out = hp;
        let noise = hp * noise_amp as f32 * (-t / tau_n).exp() as f32;
        let tone = (2.0 * std::f64::consts::PI * tone_hz * t).sin() * tone_amp * (-t / tau_t).exp();
        let attack = (t / 0.0004).min(1.0) as f32; // 0.4 ms attack avoids a DC click
        let s = (noise + tone as f32) * attack;
        out.push(s * (1.0 - pan));
        out.push(s * (1.0 + pan));
    }
    Pcm { data: out }
}
