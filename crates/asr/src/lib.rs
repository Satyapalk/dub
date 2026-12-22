//! faster-whisper ASR bridge (`scripts/asr.py`): wav → timed text segments.

use std::path::Path;

use anyhow::{anyhow, bail};
use serde::{Deserialize, Serialize};

use ai_dub_core::helper::{run_helper, script_spec, HelperSpec};
use ai_dub_core::util;
use ai_dub_core::AppConfig;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AsrSegment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AsrResult {
    pub language: String,
    pub model_used: String,
    pub device_used: String,
    pub compute_type: String,
    pub fallback_used: bool,
    pub duration_ms: u64,
    pub elapsed_ms: u64,
    pub segments: Vec<AsrSegment>,
}

/// Transcribe `wav` and write `out_json` (`asr/epNNN.asr.json`). Reuses an existing
/// non-empty result unless `force` is set.
pub async fn run_asr<F>(
    cfg: &AppConfig,
    wav: &Path,
    out_json: &Path,
    language: &str,
    force: bool,
    mut on_progress: F,
) -> anyhow::Result<AsrResult>
where
    F: FnMut(f32, String) + Send,
{
    if !force && ai_dub_core::util::file_nonempty(out_json) {
        if let Ok(result) = util::read_json::<AsrResult>(out_json) {
            if !result.segments.is_empty() {
                on_progress(1.0, "using cached transcript".into());
                return Ok(result);
            }
        }
    }
    if !wav.is_file() {
        bail!("audio file not found: {}", wav.display());
    }
    let script = cfg.script("asr.py");
    if !script.is_file() {
        bail!("ASR helper not found: {}", script.display());
    }
    let args_file = out_json.with_extension("asr.args.json");
    let args = serde_json::json!({
        "audio": wav.to_string_lossy(),
        "out": out_json.to_string_lossy(),
        "model": cfg.asr.model,
        "fallback_model": cfg.asr.fallback_model,
        "device": cfg.asr.device,
        "compute_type": cfg.asr.compute_type,
        "language": if language.is_empty() { None } else { Some(language) },
        "beam_size": cfg.asr.beam_size,
        "vad_filter": cfg.asr.vad_filter,
        "initial_prompt": cfg.asr.initial_prompt,
    });
    util::write_json(&args_file, &args)?;
    let _ = std::fs::remove_file(out_json);

    let spec: HelperSpec = script_spec(&cfg.effective_python(), &script, &args_file, out_json)
        .with_envs(&cfg.helper_env())
        .timeout(std::time::Duration::from_secs(60 * 60 * 4));
    let run_result = run_helper(&spec, |p, m| on_progress(p, m)).await;
    let _ = std::fs::remove_file(&args_file);

    let value: Option<serde_json::Value> = util::read_json(out_json).ok();
    match value {
        Some(v) if v.get("ok").and_then(|x| x.as_bool()) == Some(true) => {
            let mut result: AsrResult = serde_json::from_value(v)?;
            if result.language.is_empty() {
                result.language = language.to_string();
            }
            Ok(result)
        }
        Some(v) => {
            let code = v.pointer("/error/code").and_then(|x| x.as_str()).unwrap_or("ASR_FAILED");
            let message = v.pointer("/error/message").and_then(|x| x.as_str()).unwrap_or("unknown ASR error");
            Err(anyhow!("{code}: {message}"))
        }
        None => match run_result {
            Ok(()) => Err(anyhow!("ASR helper exited without writing {}", out_json.display())),
            Err(e) => Err(anyhow!("ASR helper failed: {e}")),
        },
    }
}
