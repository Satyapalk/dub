//! Minimal WAV reader/writer (PCM 8/16/24/32-bit int and 32-bit float) used by the
//! TTS track assembler. No external crates.

use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

use anyhow::{anyhow, bail, Context};

#[derive(Clone, Debug)]
pub struct Wav {
    pub sample_rate: u32,
    pub channels: u16,
    /// Interleaved samples in [-1.0, 1.0].
    pub samples: Vec<f32>,
}

impl Wav {
    pub fn frames(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.samples.len() / self.channels as usize
        }
    }

    pub fn duration_ms(&self) -> u64 {
        if self.sample_rate == 0 {
            return 0;
        }
        (self.frames() as u64 * 1000) / self.sample_rate as u64
    }
}

fn rd_u16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn rd_u32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

pub fn read_wav(path: &Path) -> anyhow::Result<Wav> {
    let mut bytes = Vec::new();
    File::open(path)
        .with_context(|| format!("cannot open wav {}", path.display()))?
        .read_to_end(&mut bytes)
        .with_context(|| format!("cannot read wav {}", path.display()))?;
    parse_wav(&bytes).with_context(|| format!("invalid wav {}", path.display()))
}

pub fn parse_wav(bytes: &[u8]) -> anyhow::Result<Wav> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("not a RIFF/WAVE file");
    }
    let mut pos = 12usize;
    let mut fmt: Option<(u16, u16, u32, u16, usize)> = None; // format, channels, rate, block_align, bits
    let mut data: Option<&[u8]> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = rd_u32(bytes, pos + 4) as usize;
        let body_start = pos + 8;
        let body_end = body_start.saturating_add(size).min(bytes.len());
        let body = &bytes[body_start..body_end];
        if id == b"fmt " && body.len() >= 16 {
            let mut format = rd_u16(body, 0);
            let channels = rd_u16(body, 2);
            let rate = rd_u32(body, 4);
            let block_align = rd_u16(body, 12);
            let bits = rd_u16(body, 14);
            if format == 0xFFFE && body.len() >= 26 {
                format = rd_u16(body, 24);
            }
            fmt = Some((format, channels, rate, block_align, bits as usize));
        } else if id == b"data" {
            data = Some(body);
        }
        if size == 0 && id != b"data" {
            break;
        }
        pos = body_start.saturating_add(size).saturating_add(size & 1);
    }
    let (format, channels, rate, block_align, bits) = fmt.ok_or_else(|| anyhow!("missing fmt chunk"))?;
    let data = data.ok_or_else(|| anyhow!("missing data chunk"))?;
    if channels == 0 || rate == 0 {
        bail!("invalid wav header");
    }
    let bytes_per_sample = (bits / 8).max(1);
    let stride = if block_align as usize >= bytes_per_sample * channels as usize {
        block_align as usize
    } else {
        bytes_per_sample * channels as usize
    };
    let mut samples: Vec<f32> = Vec::new();
    let frames = data.len() / stride.max(1);
    samples.reserve(frames * channels as usize);
    let frame_bytes = bytes_per_sample * channels as usize;
    for f in 0..frames {
        let frame = &data[f * stride..f * stride + frame_bytes];
        for c in 0..channels as usize {
            let s = &frame[c * bytes_per_sample..(c + 1) * bytes_per_sample];
            let v = match (format, bytes_per_sample) {
                (1, 1) => (s[0] as f32 - 128.0) / 128.0,
                (1, 2) => i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0,
                (1, 3) => {
                    let raw = i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8;
                    raw as f32 / 8_388_608.0
                }
                (1, 4) => i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0,
                (3, 4) => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                (3, 8) => f64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]) as f32,
                _ => bail!("unsupported wav format {format} with {bits} bits"),
            };
            samples.push(v);
        }
    }
    Ok(Wav { sample_rate: rate, channels, samples })
}

/// Downmix to mono and linearly resample to `target_rate`.
pub fn to_mono_at(wav: &Wav, target_rate: u32) -> Vec<f32> {
    let ch = wav.channels.max(1) as usize;
    let frames = wav.frames();
    let mut mono = Vec::with_capacity(frames);
    for f in 0..frames {
        let mut sum = 0.0f32;
        for c in 0..ch {
            sum += wav.samples[f * ch + c];
        }
        mono.push(sum / ch as f32);
    }
    if wav.sample_rate == target_rate || frames == 0 {
        return mono;
    }
    let target_len = ((frames as f64) * (target_rate as f64) / (wav.sample_rate as f64)).round().max(1.0) as usize;
    let ratio = (frames as f64 - 1.0) / (target_len as f64 - 1.0).max(1.0);
    let mut out = Vec::with_capacity(target_len);
    for i in 0..target_len {
        let x = i as f64 * ratio;
        let i0 = x.floor() as usize;
        let i1 = (i0 + 1).min(frames - 1);
        let frac = (x - i0 as f64) as f32;
        out.push(mono[i0] * (1.0 - frac) + mono[i1] * frac);
    }
    out
}

/// Write mono 16-bit PCM wav.
pub fn write_wav_mono16(path: &Path, sample_rate: u32, samples: &[f32]) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let data_len = samples.len() * 2;
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    for &s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let v = (clamped * 32767.0).round() as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    let tmp = path.with_extension(format!(
        "{}.tmp-{}",
        path.extension().and_then(|e| e.to_str()).unwrap_or("wav"),
        std::process::id()
    ));
    {
        let mut f = File::create(&tmp)?;
        f.write_all(&out)?;
        f.sync_all().ok();
    }
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_mono16() {
        let dir = std::env::temp_dir().join("ai-dub-wav-test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.wav");
        let samples = vec![0.0f32, 0.5, -0.5, 1.0];
        write_wav_mono16(&p, 48000, &samples).unwrap();
        let w = read_wav(&p).unwrap();
        assert_eq!(w.sample_rate, 48000);
        assert_eq!(w.channels, 1);
        assert_eq!(w.frames(), 4);
        assert!((w.samples[1] - 0.5).abs() < 0.001);
    }

    #[test]
    fn resample_length() {
        let w = Wav { sample_rate: 16000, channels: 1, samples: vec![0.0; 16000] };
        let m = to_mono_at(&w, 48000);
        assert_eq!(m.len(), 48000);
    }
}
