use std::collections::VecDeque;
use std::path::Path;
use std::process::Stdio;

use anyhow::{anyhow, bail, Context};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use ai_dub_core::util::tail_chars;
use ai_dub_core::AppConfig;

#[derive(Clone, Debug)]
pub struct Tools {
    pub ffmpeg: String,
    pub ffprobe: String,
}

impl Tools {
    pub fn from_config(cfg: &AppConfig) -> Self {
        Self {
            ffmpeg: cfg.ffmpeg.clone(),
            ffprobe: cfg.ffprobe.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct MediaProbe {
    pub duration_ms: u64,
    pub width: u32,
    pub height: u32,
    pub video_codec: String,
    pub pix_fmt: String,
    pub audio_codec: String,
    pub has_audio: bool,
    pub has_video: bool,
    pub sample_rate: u32,
    pub channels: u32,
    pub bit_rate: u64,
    pub size_bytes: u64,
    pub format_name: String,
}

#[derive(Deserialize)]
struct FfprobeOut {
    #[serde(default)]
    format: FfprobeFormat,
    #[serde(default)]
    streams: Vec<FfprobeStream>,
}

#[derive(Deserialize, Default)]
struct FfprobeFormat {
    #[serde(default)]
    duration: Option<String>,
    #[serde(default)]
    bit_rate: Option<String>,
    #[serde(default)]
    size: Option<String>,
    #[serde(default)]
    format_name: Option<String>,
}

#[derive(Deserialize, Default)]
struct FfprobeStream {
    #[serde(default)]
    codec_type: Option<String>,
    #[serde(default)]
    codec_name: Option<String>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    pix_fmt: Option<String>,
    #[serde(default)]
    sample_rate: Option<String>,
    #[serde(default)]
    channels: Option<u32>,
    #[serde(default)]
    duration: Option<String>,
}

fn parse_f64(s: &Option<String>) -> f64 {
    s.as_deref().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0)
}

pub async fn probe(tools: &Tools, path: &Path) -> anyhow::Result<MediaProbe> {
    if !path.is_file() {
        bail!("media file not found: {}", path.display());
    }
    let output = Command::new(&tools.ffprobe)
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .await
        .with_context(|| format!("failed to run ffprobe `{}`", tools.ffprobe))?;
    if !output.status.success() {
        bail!(
            "ffprobe failed on {}: {}",
            path.display(),
            tail_chars(&String::from_utf8_lossy(&output.stderr), 600)
        );
    }
    let parsed: FfprobeOut = serde_json::from_slice(&output.stdout).context("ffprobe returned invalid JSON")?;
    let mut info = MediaProbe {
        bit_rate: parse_f64(&parsed.format.bit_rate) as u64,
        size_bytes: parse_f64(&parsed.format.size) as u64,
        format_name: parsed.format.format_name.clone().unwrap_or_default(),
        ..Default::default()
    };
    let mut format_duration = parse_f64(&parsed.format.duration);
    for stream in &parsed.streams {
        match stream.codec_type.as_deref() {
            Some("video") if !info.has_video => {
                info.has_video = true;
                info.video_codec = stream.codec_name.clone().unwrap_or_default();
                info.width = stream.width.unwrap_or(0);
                info.height = stream.height.unwrap_or(0);
                info.pix_fmt = stream.pix_fmt.clone().unwrap_or_default();
                if format_duration <= 0.0 {
                    format_duration = parse_f64(&stream.duration);
                }
            }
            Some("audio") if !info.has_audio => {
                info.has_audio = true;
                info.audio_codec = stream.codec_name.clone().unwrap_or_default();
                info.sample_rate = stream
                    .sample_rate
                    .as_deref()
                    .and_then(|v| v.parse::<u32>().ok())
                    .unwrap_or(0);
                info.channels = stream.channels.unwrap_or(0);
            }
            _ => {}
        }
    }
    info.duration_ms = (format_duration * 1000.0).round().max(0.0) as u64;
    if !info.has_video && !info.has_audio {
        return Err(anyhow!("no audio or video streams in {}", path.display()));
    }
    Ok(info)
}

/// Extract a 16 kHz mono 16-bit PCM wav — the shared input for ASR and cam++ diarization.
pub async fn extract_audio_wav(tools: &Tools, video: &Path, wav: &Path) -> anyhow::Result<()> {
    if let Some(parent) = wav.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let output = Command::new(&tools.ffmpeg)
        .args(["-y", "-hide_banner", "-v", "error", "-i"])
        .arg(video)
        .args(["-vn", "-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le"])
        .arg(wav)
        .stdin(Stdio::null())
        .output()
        .await
        .context("failed to run ffmpeg for audio extraction")?;
    if !output.status.success() {
        bail!(
            "ffmpeg audio extraction failed: {}",
            tail_chars(&String::from_utf8_lossy(&output.stderr), 800)
        );
    }
    Ok(())
}

/// Decrypt a CENC (cenc-aes-ctr) MP4 with its content key: `ffmpeg -decryption_key <hex>`.
pub async fn decrypt_cenc(tools: &Tools, encrypted: &Path, key_hex: &str, out: &Path) -> anyhow::Result<()> {
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let output = Command::new(&tools.ffmpeg)
        .args(["-y", "-hide_banner", "-v", "error", "-decryption_key", key_hex, "-i"])
        .arg(encrypted)
        .args(["-map", "0:v:0?", "-map", "0:a:0?", "-c", "copy", "-movflags", "+faststart"])
        .arg(out)
        .stdin(Stdio::null())
        .output()
        .await
        .context("failed to run ffmpeg for CENC decryption")?;
    if !output.status.success() {
        bail!(
            "ffmpeg decryption failed: {}",
            tail_chars(&String::from_utf8_lossy(&output.stderr), 800)
        );
    }
    Ok(())
}

/// Check whether ffmpeg lists an encoder (e.g. `h264_nvenc`).
pub async fn has_encoder(tools: &Tools, name: &str) -> bool {
    let Ok(output) = Command::new(&tools.ffmpeg)
        .args(["-hide_banner", "-encoders"])
        .stdin(Stdio::null())
        .output()
        .await
    else {
        return false;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines().any(|line| {
        let mut parts = line.split_whitespace();
        let _flags = parts.next();
        parts.next().map(|enc| enc == name).unwrap_or(false)
    })
}

/// Time-stretch a TTS line with ffmpeg's `atempo` filter and normalise the output to
/// 48 kHz mono PCM16 (`speed` is a tempo factor > 1.0; valid range 0.5–2.0 per call).
pub async fn apply_tempo(tools: &Tools, input: &Path, output: &Path, speed: f32) -> anyhow::Result<()> {
    let speed = speed.clamp(0.5, 2.0);
    let filter = if speed > 1.95 {
        format!("atempo=1.9,atempo={:.4}", speed / 1.9)
    } else {
        format!("atempo={speed:.4}")
    };
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let output_res = Command::new(&tools.ffmpeg)
        .args(["-y", "-hide_banner", "-v", "error", "-i"])
        .arg(input)
        .args(["-filter:a", &filter, "-ar", "48000", "-ac", "1", "-c:a", "pcm_s16le"])
        .arg(output)
        .stdin(Stdio::null())
        .output()
        .await
        .context("failed to run ffmpeg atempo")?;
    if !output_res.status.success() {
        bail!(
            "ffmpeg atempo failed: {}",
            tail_chars(&String::from_utf8_lossy(&output_res.stderr), 500)
        );
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct GpuStatus {
    pub name: String,
    pub memory_used_mb: u32,
    pub memory_total_mb: u32,
}

/// Query `nvidia-smi` (optional nicety for the UI). Returns None when no NVIDIA GPU is present.
pub async fn gpu_status() -> Option<GpuStatus> {
    let output = Command::new("nvidia-smi")
        .args(["--query-gpu=name,memory.used,memory.total", "--format=csv,noheader,nounits"])
        .stdin(Stdio::null())
        .output()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().next()?.trim();
    let parts: Vec<&str> = line.split(',').map(|p| p.trim()).collect();
    if parts.len() < 3 {
        return None;
    }
    Some(GpuStatus {
        name: parts[0].to_string(),
        memory_used_mb: parts[1].parse().unwrap_or(0),
        memory_total_mb: parts[2].parse().unwrap_or(0),
    })
}

/// ASS force_style string for burned-in subtitles (bottom-centred, white on a soft outline).
pub fn build_subtitle_style(cfg: &ai_dub_core::MixConfig) -> String {
    format!(
        "FontName={},FontSize={},PrimaryColour=&H00FFFFFF,OutlineColour=&H00141414,BackColour=&H80000000,BorderStyle=1,Outline=1.4,Shadow=0.6,Alignment=2,MarginV={}",
        cfg.subtitle_font, cfg.subtitle_font_size, cfg.subtitle_margin_v
    )
}

/// Run ffmpeg with `-progress pipe:1` and forward the encoded position as 0..1 progress.
/// The caller must include `-progress pipe:1 -nostats` in `args`.
pub async fn run_ffmpeg_progress<F>(
    tools: &Tools,
    args: &[String],
    cwd: Option<&Path>,
    total_ms: u64,
    mut on_progress: F,
) -> anyhow::Result<()>
where
    F: FnMut(f32),
{
    let mut cmd = Command::new(&tools.ffmpeg);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let mut child = cmd.spawn().context("failed to start ffmpeg")?;
    let stdout = child.stdout.take().ok_or_else(|| anyhow!("no ffmpeg stdout"))?;
    let stderr = child.stderr.take().ok_or_else(|| anyhow!("no ffmpeg stderr"))?;

    let stderr_task = tokio::spawn(async move {
        let mut reader = BufReader::new(stderr).lines();
        let mut tail: VecDeque<String> = VecDeque::new();
        while let Ok(Some(line)) = reader.next_line().await {
            if tail.len() >= 40 {
                tail.pop_front();
            }
            tail.push_back(line);
        }
        tail.into_iter().collect::<Vec<_>>().join("\n")
    });

    let mut reader = BufReader::new(stdout).lines();
    let mut last_pct = -1.0f32;
    while let Ok(Some(line)) = reader.next_line().await {
        let trimmed = line.trim();
        if let Some(value) = trimmed.strip_prefix("out_time_us=").or_else(|| trimmed.strip_prefix("out_time_ms=")) {
            if let Ok(us) = value.trim().parse::<i64>() {
                if us >= 0 && total_ms > 0 {
                    let p = (us as f32 / 1000.0 / total_ms as f32).clamp(0.0, 1.0);
                    if p - last_pct >= 0.01 || p >= 1.0 {
                        last_pct = p;
                        on_progress(p);
                    }
                }
            }
        } else if trimmed == "progress=end" {
            on_progress(1.0);
        }
    }
    let status = child.wait().await.context("ffmpeg wait failed")?;
    let stderr_text = stderr_task.await.unwrap_or_default();
    if !status.success() {
        bail!("ffmpeg failed ({}): {}", status, tail_chars(stderr_text.trim(), 1200));
    }
    Ok(())
}
