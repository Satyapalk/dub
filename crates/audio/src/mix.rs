use std::path::PathBuf;
use std::time::Instant;

use anyhow::{bail, Context};

use crate::ffmpeg::{has_encoder, run_ffmpeg_progress, Tools};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncoderChoice {
    Auto,
    Nvenc,
    X264,
}

impl EncoderChoice {
    pub fn from_key(key: &str) -> Self {
        match key.trim().to_ascii_lowercase().as_str() {
            "nvenc" | "h264_nvenc" => EncoderChoice::Nvenc,
            "x264" | "libx264" | "cpu" => EncoderChoice::X264,
            _ => EncoderChoice::Auto,
        }
    }
}

#[derive(Clone, Debug)]
pub struct MixRequest {
    pub video: PathBuf,
    /// Assembled TTS track (mono/stereo wav, timeline starts at 0).
    pub tts_track: PathBuf,
    /// Translated SRT to burn in; its file name must be relative to the output directory.
    pub dub_srt: Option<PathBuf>,
    pub out_mp4: PathBuf,
    /// Negative dB applied to the original track (e.g. -15.0 = ~18 %).
    pub duck_db: f32,
    pub tts_gain_db: f32,
    pub burn_subtitles: bool,
    pub encoder: EncoderChoice,
    pub crf: u32,
    /// NVENC preset (p1..p7); x264 always uses `medium`.
    pub preset: String,
    pub audio_bitrate: String,
    pub subtitle_style: String,
    pub duration_ms: u64,
    pub source_has_audio: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct EncodeReport {
    pub encoder_used: String,
    pub out_mp4: String,
    pub elapsed_ms: u64,
    pub attempts: Vec<String>,
}

fn build_args(req: &MixRequest, encoder: &str) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    let mut push = |s: &str| args.push(s.to_string());

    push("-y");
    push("-hide_banner");
    push("-v");
    push("error");
    push("-progress");
    push("pipe:1");
    push("-nostats");
    push("-i");
    push(&req.video.to_string_lossy());
    push("-i");
    push(&req.tts_track.to_string_lossy());

    let filter = if req.source_has_audio {
        format!(
            "[0:a:0]volume={:.2}dB[orig];[orig][1:a:0]amix=inputs=2:duration=first:dropout_transition=0:normalize=0,volume={:.2}dB[aout]",
            req.duck_db, req.tts_gain_db
        )
    } else {
        format!("[1:a:0]volume={:.2}dB[aout]", req.tts_gain_db)
    };
    push("-filter_complex");
    push(&filter);
    push("-map");
    push("0:v:0");
    push("-map");
    push("[aout]");

    if req.burn_subtitles {
        if let Some(srt) = &req.dub_srt {
            let name = srt
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            // ffmpeg runs with cwd = output dir, so a bare file name avoids Windows drive-colon escaping.
            push("-vf");
            push(&format!("subtitles={}:force_style='{}'", name, req.subtitle_style));
        }
    }

    match encoder {
        "h264_nvenc" => {
            push("-c:v");
            push("h264_nvenc");
            push("-preset");
            push(&req.preset);
            push("-rc");
            push("vbr");
            push("-cq");
            push(&req.crf.to_string());
            push("-b:v");
            push("0");
        }
        _ => {
            push("-c:v");
            push("libx264");
            push("-preset");
            push("medium");
            push("-crf");
            push(&req.crf.to_string());
        }
    }
    push("-pix_fmt");
    push("yuv420p");
    push("-c:a");
    push("aac");
    push("-b:a");
    push(&req.audio_bitrate);
    push("-ar");
    push("48000");
    push("-ac");
    push("2");
    push("-movflags");
    push("+faststart");
    push("-max_muxing_queue_size");
    push("4096");
    push(&req.out_mp4.to_string_lossy());
    args
}

/// Mix the ducked original audio with the TTS track, burn the translated subtitles and
/// encode the dubbed MP4. With `EncoderChoice::Auto` NVENC is tried first and libx264 is
/// used automatically when NVENC is unavailable or fails.
pub async fn mix_and_encode<F>(tools: &Tools, req: &MixRequest, mut on_progress: F) -> anyhow::Result<EncodeReport>
where
    F: FnMut(f32),
{
    let out_dir = req
        .out_mp4
        .parent()
        .map(PathBuf::from)
        .context("output path has no parent directory")?;
    std::fs::create_dir_all(&out_dir)?;
    if !req.video.is_file() {
        bail!("source video not found: {}", req.video.display());
    }
    if !req.tts_track.is_file() {
        bail!("TTS track not found: {}", req.tts_track.display());
    }
    if req.burn_subtitles {
        if let Some(srt) = &req.dub_srt {
            if let (Some(parent), Some(name)) = (srt.parent(), srt.file_name()) {
                let target = out_dir.join(name);
                if parent.canonicalize().ok() != out_dir.canonicalize().ok() {
                    std::fs::copy(srt, &target)?;
                }
            }
        }
    }

    let nvenc_available = has_encoder(tools, "h264_nvenc").await;
    let plan: Vec<&str> = match req.encoder {
        EncoderChoice::Auto => {
            if nvenc_available {
                vec!["h264_nvenc", "libx264"]
            } else {
                vec!["libx264"]
            }
        }
        EncoderChoice::Nvenc => vec!["h264_nvenc"],
        EncoderChoice::X264 => vec!["libx264"],
    };

    let started = Instant::now();
    let mut attempts: Vec<String> = Vec::new();
    let mut last_error: Option<anyhow::Error> = None;
    let total = plan.len();
    for (i, encoder) in plan.iter().enumerate() {
        let args = build_args(req, encoder);
        let res = run_ffmpeg_progress(tools, &args, Some(&out_dir), req.duration_ms, |p| {
            let overall = (i as f32 + p) / total as f32;
            on_progress(overall);
        })
        .await;
        match res {
            Ok(()) => {
                attempts.push(format!("{encoder}: ok"));
                return Ok(EncodeReport {
                    encoder_used: encoder.to_string(),
                    out_mp4: req.out_mp4.to_string_lossy().to_string(),
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    attempts,
                });
            }
            Err(err) => {
                attempts.push(format!("{encoder}: {}", err.to_string().chars().take(300).collect::<String>()));
                last_error = Some(err);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("no encoder available for mix+encode")))
    .with_context(|| format!("mix+encode failed (attempts: {})", attempts.join(" | ")))
}
