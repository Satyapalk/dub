//! Speaker diarization (3D-Speaker cam++ on CPU), per-series voice registry and
//! voice-similarity comparison used by the TTS clone audit. Bridges `scripts/diarize.py`.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail};
use serde::{Deserialize, Serialize};

use ai_dub_asr::AsrSegment;
use ai_dub_core::helper::{run_helper, script_spec, HelperSpec};
use ai_dub_core::util;
use ai_dub_core::{AppConfig, SeriesPaths};

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct DiarLine {
    pub id: usize,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub speaker: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DiarSpeaker {
    pub id: u32,
    pub is_new: bool,
    /// Path relative to the series root, e.g. `voices/spk1_ref.wav`.
    pub ref_wav: String,
    pub ref_text: String,
    pub ref_duration_ms: u64,
    pub lines: u32,
    pub total_ms: u64,
    pub match_similarity: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DiarizeResult {
    pub model: String,
    pub cluster_count: u32,
    pub speakers: Vec<DiarSpeaker>,
    pub lines: Vec<DiarLine>,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DiarizeOutput {
    pub language: String,
    pub model: String,
    pub cluster_count: u32,
    pub speakers: Vec<DiarSpeaker>,
    pub lines: Vec<DiarLine>,
    pub elapsed_ms: u64,
}

/// One known voice of a series, persisted in `voices/speakers.json` and reused across
/// episodes so speaker ids stay stable (matched by cam++ cosine similarity).
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct SpeakerProfile {
    pub id: u32,
    /// Character name assigned by DeepSeek (or edited by the user).
    pub character: String,
    pub ref_wav: String,
    pub ref_text: String,
    pub lines: u32,
    pub total_ms: u64,
    pub edge_voice: Option<String>,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct VoiceRegistry {
    pub language: String,
    pub speakers: Vec<SpeakerProfile>,
    pub updated_at: String,
}

impl VoiceRegistry {
    pub fn load(path: &Path) -> Self {
        let mut reg: VoiceRegistry = util::read_json_or(path, VoiceRegistry::default());
        reg.speakers.sort_by_key(|s| s.id);
        reg
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        util::write_json(path, self)
    }

    pub fn speaker(&self, id: u32) -> Option<&SpeakerProfile> {
        self.speakers.iter().find(|s| s.id == id)
    }

    pub fn speaker_mut(&mut self, id: u32) -> Option<&mut SpeakerProfile> {
        self.speakers.iter_mut().find(|s| s.id == id)
    }

    /// Upsert the speakers reported by one episode. New speakers get a profile with an
    /// empty character name; existing ones keep their character / edge voice and refresh
    /// stats only when the episode is new (lines/total are accumulated per episode).
    pub fn merge_episode(&mut self, result: &DiarizeResult, language: &str, episode: u32) -> Vec<u32> {
        let mut added = Vec::new();
        for sp in &result.speakers {
            match self.speaker_mut(sp.id) {
                Some(existing) => {
                    if existing.ref_wav.is_empty() {
                        existing.ref_wav = sp.ref_wav.clone();
                    }
                    if existing.ref_text.is_empty() {
                        existing.ref_text = sp.ref_text.clone();
                    }
                    existing.updated_at = util::now_iso();
                    if sp.is_new {
                        added.push(sp.id);
                    }
                }
                None => {
                    added.push(sp.id);
                    self.speakers.push(SpeakerProfile {
                        id: sp.id,
                        character: String::new(),
                        ref_wav: sp.ref_wav.clone(),
                        ref_text: sp.ref_text.clone(),
                        lines: sp.lines,
                        total_ms: sp.total_ms,
                        edge_voice: None,
                        updated_at: util::now_iso(),
                    });
                }
            }
        }
        let _ = (language, episode);
        self.speakers.sort_by_key(|s| s.id);
        self.updated_at = util::now_iso();
        added
    }
}

fn parse_helper_value(v: serde_json::Value) -> anyhow::Result<serde_json::Value> {
    if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
        Ok(v)
    } else {
        let code = v.pointer("/error/code").and_then(|x| x.as_str()).unwrap_or("DIARIZE_FAILED");
        let message = v.pointer("/error/message").and_then(|x| x.as_str()).unwrap_or("unknown diarization error");
        Err(anyhow!("{code}: {message}"))
    }
}

/// Run diarization + voice matching for one episode, update the series registry and
/// write `diarize/epNNN.diar.json`. Returns the diarized lines + speakers.
pub async fn run_diarize<F>(
    cfg: &AppConfig,
    paths: &SeriesPaths,
    episode: u32,
    wav: &Path,
    segments: &[AsrSegment],
    language: &str,
    force: bool,
    mut on_progress: F,
) -> anyhow::Result<(DiarizeOutput, VoiceRegistry)>
where
    F: FnMut(f32, String) + Send,
{
    let out_json = paths.diar_json(episode);
    let registry_path = paths.speakers_json();
    let mut registry = VoiceRegistry::load(&registry_path);

    if !force && util::file_nonempty(&out_json) {
        if let Ok(cached) = util::read_json::<DiarizeOutput>(&out_json) {
            if !cached.lines.is_empty() && cached.language == language {
                let mut changed = false;
                for sp in &cached.speakers {
                    if registry.speaker(sp.id).is_none() {
                        registry.speakers.push(SpeakerProfile {
                            id: sp.id,
                            character: String::new(),
                            ref_wav: sp.ref_wav.clone(),
                            ref_text: sp.ref_text.clone(),
                            lines: sp.lines,
                            total_ms: sp.total_ms,
                            edge_voice: None,
                            updated_at: util::now_iso(),
                        });
                        changed = true;
                    }
                }
                if changed {
                    registry.speakers.sort_by_key(|s| s.id);
                    let _ = registry.save(&registry_path);
                }
                on_progress(1.0, "using cached diarization".into());
                return Ok((cached, registry));
            }
        }
    }
    if segments.is_empty() {
        bail!("no ASR segments to diarize");
    }
    let script = cfg.script("diarize.py");
    if !script.is_file() {
        bail!("diarization helper not found: {}", script.display());
    }
    let voices_dir = paths.voices_dir();
    std::fs::create_dir_all(&voices_dir)?;
    let existing: Vec<serde_json::Value> = registry
        .speakers
        .iter()
        .filter(|s| !s.ref_wav.is_empty())
        .map(|s| serde_json::json!({ "id": s.id, "ref_wav": s.ref_wav }))
        .collect();
    let args_file = paths.args_dir().join(format!("diarize-{}.args.json", SeriesPaths::ep_tag(episode)));
    let args = serde_json::json!({
        "cmd": "diarize",
        "audio": wav.to_string_lossy(),
        "out": out_json.to_string_lossy(),
        "voices_dir": voices_dir.to_string_lossy(),
        "segments": segments,
        "existing": existing,
        "model": cfg.diarize.model,
        "device": cfg.diarize.device,
        "sim_threshold": cfg.diarize.sim_threshold,
        "match_threshold": cfg.diarize.match_threshold,
        "max_speakers": cfg.diarize.max_speakers,
        "min_ref_ms": cfg.diarize.min_ref_ms,
        "max_ref_ms": cfg.diarize.max_ref_ms,
    });
    util::write_json(&args_file, &args)?;
    let _ = std::fs::remove_file(&out_json);

    let spec: HelperSpec = script_spec(&cfg.effective_python(), &script, &args_file, &out_json)
        .with_envs(&cfg.helper_env())
        .timeout(std::time::Duration::from_secs(60 * 30));
    let run_result = run_helper(&spec, |p, m| on_progress(p, m)).await;
    let _ = std::fs::remove_file(&args_file);

    let value = match util::read_json::<serde_json::Value>(&out_json) {
        Ok(v) => parse_helper_value(v)?,
        Err(_) => {
            return Err(match run_result {
                Ok(()) => anyhow!("diarization helper exited without writing {}", out_json.display()),
                Err(e) => anyhow!("diarization helper failed: {e}"),
            })
        }
    };
    let result: DiarizeResult = serde_json::from_value(value)?;
    registry.language = language.to_string();
    registry.merge_episode(&result, language, episode);
    registry.save(&registry_path)?;
    let output = DiarizeOutput {
        language: language.to_string(),
        model: result.model,
        cluster_count: result.cluster_count,
        speakers: result.speakers,
        lines: result.lines,
        elapsed_ms: result.elapsed_ms,
    };
    util::write_json(&out_json, &output)?;
    Ok((output, registry))
}

/// Cosine similarities between pairs of clips using cam++ (`diarize.py compare`).
/// Each pair is `(key, reference_wav, test_wav)`; returns `(key, cosine)` in input order.
pub async fn compare_clips<F>(
    cfg: &AppConfig,
    pairs: &[(String, PathBuf, PathBuf)],
    mut on_progress: F,
) -> anyhow::Result<Vec<(String, f32)>>
where
    F: FnMut(f32, String) + Send,
{
    if pairs.is_empty() {
        return Ok(Vec::new());
    }
    let script = cfg.script("diarize.py");
    if !script.is_file() {
        bail!("diarization helper not found: {}", script.display());
    }
    let args_dir = AppConfig::home().join("state").join("args");
    std::fs::create_dir_all(&args_dir).ok();
    let tag = format!("{}-{}", std::process::id(), chrono::Utc::now().timestamp_millis());
    let args_file = args_dir.join(format!("compare-{tag}.args.json"));
    let out_file = args_dir.join(format!("compare-{tag}.out.json"));
    let json_pairs: Vec<serde_json::Value> = pairs
        .iter()
        .map(|(key, a, b)| serde_json::json!({ "key": key, "ref": a.to_string_lossy(), "test": b.to_string_lossy() }))
        .collect();
    let args = serde_json::json!({
        "cmd": "compare",
        "pairs": json_pairs,
        "out": out_file.to_string_lossy(),
        "model": cfg.diarize.model,
        "device": cfg.diarize.device,
    });
    util::write_json(&args_file, &args)?;
    let _ = std::fs::remove_file(&out_file);
    let spec = script_spec(&cfg.effective_python(), &script, &args_file, &out_file)
        .with_envs(&cfg.helper_env())
        .timeout(std::time::Duration::from_secs(60 * 15));
    let run_result = run_helper(&spec, |p, m| on_progress(p, m)).await;
    let _ = std::fs::remove_file(&args_file);
    let value = match util::read_json::<serde_json::Value>(&out_file) {
        Ok(v) => parse_helper_value(v)?,
        Err(_) => {
            return Err(match run_result {
                Ok(()) => anyhow!("compare helper exited without output"),
                Err(e) => anyhow!("compare helper failed: {e}"),
            })
        }
    };
    let _ = std::fs::remove_file(&out_file);
    let mut out = Vec::new();
    if let Some(arr) = value.get("results").and_then(|x| x.as_array()) {
        for item in arr {
            let key = item.get("key").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let cos = item.get("cosine").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32;
            out.push((key, cos));
        }
    }
    Ok(out)
}
