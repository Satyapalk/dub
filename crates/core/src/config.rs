use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::util;

/// Languages offered in the UI. `km` (Khmer) is the canonical example of a language that
/// uses edge-tts with a fixed voice per speaker instead of VoxCPM2 cloning.
pub const KNOWN_LANGUAGES: &[(&str, &str)] = &[
    ("km", "ខ្មែរ (Khmer)"),
    ("en", "English"),
];

pub fn language_label(code: &str) -> &'static str {
    KNOWN_LANGUAGES
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(_, label)| *label)
        .unwrap_or("Unknown")
}

/// Languages VoxCPM2 can clone (zero-shot). Everything else uses edge-tts per speaker.
pub const VOXCPM_LANGUAGES: &[&str] = &["zh", "en", "ja", "ko"];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AsrConfig {
    pub model: String,
    pub fallback_model: String,
    pub device: String,
    pub compute_type: String,
    pub beam_size: u32,
    pub vad_filter: bool,
    pub initial_prompt: String,
}

impl Default for AsrConfig {
    fn default() -> Self {
        Self {
            model: "large-v3".into(),
            fallback_model: "medium".into(),
            device: "cuda".into(),
            compute_type: "int8".into(),
            beam_size: 5,
            vad_filter: true,
            initial_prompt: String::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DiarizeConfig {
    pub model: String,
    pub device: String,
    /// Cosine threshold used when clustering lines inside one episode.
    pub sim_threshold: f32,
    /// Cosine threshold used to match a cluster against a known series voice.
    pub match_threshold: f32,
    pub max_speakers: u32,
    pub min_ref_ms: u32,
    pub max_ref_ms: u32,
}

impl Default for DiarizeConfig {
    fn default() -> Self {
        Self {
            model: "cam++".into(),
            device: "cpu".into(),
            sim_threshold: 0.55,
            match_threshold: 0.58,
            max_speakers: 12,
            min_ref_ms: 1200,
            max_ref_ms: 8000,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TranslateConfig {
    pub batch_lines: u32,
    pub temperature: f32,
    pub max_retries: u32,
}

impl Default for TranslateConfig {
    fn default() -> Self {
        Self {
            batch_lines: 30,
            temperature: 0.3,
            max_retries: 3,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TtsConfig {
    /// "auto" | "voxcpm" | "edge"
    pub engine: String,
    pub voxcpm_dir: String,
    pub model_path: String,
    pub device: String,
    pub cfg_value: f32,
    pub inference_timesteps: u32,
    pub normalize: bool,
    /// When VoxCPM2 cannot run (missing package/model) fall back to edge-tts voices.
    pub fallback_to_edge: bool,
    /// Maximum tempo speed-up applied to squeeze a line into its slot.
    pub max_speedup: f32,
    /// cam++ cosine below this value flags a clone as weak.
    pub clone_audit_threshold: f32,
    /// edge-tts speaking rate, e.g. "+0%".
    pub edge_rate: String,
    /// Per-speaker voice overrides: speaker id (as string) -> edge voice name.
    pub edge_voice_overrides: std::collections::BTreeMap<String, String>,
}

impl Default for TtsConfig {
    fn default() -> Self {
        Self {
            engine: "auto".into(),
            voxcpm_dir: String::new(),
            model_path: String::new(),
            device: "cuda".into(),
            cfg_value: 2.0,
            inference_timesteps: 10,
            normalize: false,
            fallback_to_edge: true,
            max_speedup: 1.35,
            clone_audit_threshold: 0.5,
            edge_rate: "+0%".into(),
            edge_voice_overrides: Default::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MixConfig {
    /// How much the original track is turned down under the dub (dB, negative).
    pub duck_db: f32,
    pub tts_gain_db: f32,
    pub burn_subtitles: bool,
    /// "auto" | "nvenc" | "x264"
    pub encoder: String,
    pub crf: u32,
    pub preset: String,
    pub audio_bitrate: String,
    /// Encode episode N in the background while episode N+1 is being transcribed.
    pub overlap_encode: bool,
    pub subtitle_font: String,
    pub subtitle_font_size: u32,
    pub subtitle_margin_v: u32,
}

impl Default for MixConfig {
    fn default() -> Self {
        Self {
            duck_db: -15.0,
            tts_gain_db: 0.0,
            burn_subtitles: true,
            encoder: "auto".into(),
            crf: 22,
            preset: "p4".into(),
            audio_bitrate: "192k".into(),
            overlap_encode: true,
            subtitle_font: "Segoe UI".into(),
            subtitle_font_size: 15,
            subtitle_margin_v: 28,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AuditConfig {
    /// Strict mode turns warnings into failures for the SRT audit step.
    pub strict: bool,
    pub max_cps: f32,
    pub max_line_chars: u32,
    pub max_drift_ms: u32,
    pub min_cue_ms: u32,
    pub overlap_tolerance_ms: u32,
}

impl Default for AuditConfig {
    fn default() -> Self {
        Self {
            strict: false,
            max_cps: 17.0,
            max_line_chars: 42,
            max_drift_ms: 350,
            min_cue_ms: 500,
            overlap_tolerance_ms: 40,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PowerConfig {
    pub enabled: bool,
    pub high_performance_guid: String,
}

impl Default for PowerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            high_performance_guid: "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    pub target_language: String,
    pub source_language: String,
    pub deepseek_api_key: String,
    pub deepseek_base_url: String,
    pub deepseek_model: String,
    /// "python" / full path to the Python interpreter that runs the helper scripts.
    /// Leave as "python" to auto-use the venv inside `install_dir` once it exists.
    pub python: String,
    /// Custom location where first-run setup installs the Python venv, Node helper
    /// package and downloaded models (any folder on any drive).
    pub install_dir: String,
    pub node: String,
    pub ffmpeg: String,
    pub ffprobe: String,
    /// Optional explicit scripts directory; auto-detected when empty.
    pub scripts_dir: String,
    pub asr: AsrConfig,
    pub diarize: DiarizeConfig,
    pub translate: TranslateConfig,
    pub tts: TtsConfig,
    pub mix: MixConfig,
    pub audit: AuditConfig,
    pub power: PowerConfig,
    /// When true, the pipeline pauses after each step.
    pub step_mode: bool,
    /// Try the openhongguo playback model before the public web fallback.
    pub prefer_open_api: bool,
    /// Optional external playback resolver command (stdout: JSON with `streams`/`content_key`).
    pub external_resolver: String,
    pub ui_language: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            target_language: "en".into(),
            source_language: "zh".into(),
            deepseek_api_key: String::new(),
            deepseek_base_url: "https://api.deepseek.com".into(),
            deepseek_model: "deepseek-chat".into(),
            python: "python".into(),
            install_dir: String::new(),
            node: "node".into(),
            ffmpeg: "ffmpeg".into(),
            ffprobe: "ffprobe".into(),
            scripts_dir: String::new(),
            asr: AsrConfig::default(),
            diarize: DiarizeConfig::default(),
            translate: TranslateConfig::default(),
            tts: TtsConfig::default(),
            mix: MixConfig::default(),
            audit: AuditConfig::default(),
            power: PowerConfig::default(),
            step_mode: true,
            prefer_open_api: true,
            external_resolver: String::new(),
            ui_language: "en".into(),
        }
    }
}

fn user_home() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

impl AppConfig {
    /// App data home: `%AI_DUB_HOME%` or `~/.ai-dub`.
    pub fn home() -> PathBuf {
        match std::env::var_os("AI_DUB_HOME") {
            Some(value) if !value.is_empty() => PathBuf::from(value),
            _ => user_home().join(".ai-dub"),
        }
    }

    pub fn config_path() -> PathBuf {
        Self::home().join("config.json")
    }

    pub fn library_dir() -> PathBuf {
        let cfg = Self::load();
        if !cfg.install_dir.trim().is_empty() {
            PathBuf::from(&cfg.install_dir).join("library")
        } else {
            Self::home().join("library")
        }
    }

    /// Directory holding per-series state (`<library>/<series_id>`).
    pub fn series_dir(series_id: &str) -> PathBuf {
        Self::library_dir().join(series_id)
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        let mut cfg: AppConfig = util::read_json(&path).unwrap_or_default();
        if !path.exists() {
            let _ = cfg.save();
        }
        cfg.sanitize();
        cfg
    }

    pub fn save(&self) -> anyhow::Result<()> {
        util::write_json(&Self::config_path(), self)
    }

    pub fn sanitize(&mut self) {
        if self.install_dir.trim().is_empty() {
            self.install_dir = Self::default_install_dir().to_string_lossy().to_string();
        } else {
            self.install_dir = self.install_dir.trim().to_string();
        }
        if self.target_language.trim().is_empty() {
            self.target_language = "en".into();
        }
        self.target_language = self.target_language.trim().to_lowercase();
        if self.source_language.trim().is_empty() {
            self.source_language = "zh".into();
        }
        if self.deepseek_base_url.trim().is_empty() {
            self.deepseek_base_url = "https://api.deepseek.com".into();
        }
        self.deepseek_base_url = self.deepseek_base_url.trim_end_matches('/').to_string();
        if self.deepseek_model.trim().is_empty() {
            self.deepseek_model = "deepseek-chat".into();
        }
        if self.python.trim().is_empty() {
            self.python = "python".into();
        }
        if self.node.trim().is_empty() {
            self.node = "node".into();
        }
        if self.ffmpeg.trim().is_empty() {
            self.ffmpeg = "ffmpeg".into();
        }
        if self.ffprobe.trim().is_empty() {
            self.ffprobe = "ffprobe".into();
        }
        if self.audit.max_line_chars == 0 {
            self.audit.max_line_chars = 42;
        }
        if self.tts.max_speedup < 1.0 {
            self.tts.max_speedup = 1.0;
        }
    }

    /// Resolve the `scripts/` directory (contains `hongguo.mjs`, `asr.py`, ...).
    pub fn resolve_scripts_dir(&self) -> PathBuf {
        if !self.scripts_dir.trim().is_empty() {
            return PathBuf::from(self.scripts_dir.trim());
        }
        if let Some(env) = std::env::var_os("AI_DUB_SCRIPTS") {
            if !env.is_empty() {
                return PathBuf::from(env);
            }
        }
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("scripts"));
                candidates.push(dir.join("..").join("scripts"));
                candidates.push(dir.join("..").join("..").join("scripts"));
                candidates.push(dir.join("..").join("..").join("..").join("scripts"));
            }
        }
        if let Ok(cwd) = std::env::current_dir() {
            candidates.push(cwd.join("scripts"));
            candidates.push(cwd.join("..").join("scripts"));
            candidates.push(cwd.join("..").join("..").join("scripts"));
        }
        // Workspace layout: crates/core/../../scripts
        candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("scripts"));
        for cand in &candidates {
            if cand.join("hongguo.mjs").is_file() || cand.join("asr.py").is_file() {
                if let Ok(canon) = cand.canonicalize() {
                    return canon;
                }
                return cand.clone();
            }
        }
        candidates
            .into_iter()
            .find(|c| c.join("scripts").is_dir())
            .unwrap_or_else(|| PathBuf::from("scripts"))
    }

    pub fn script(&self, name: &str) -> PathBuf {
        self.resolve_scripts_dir().join(name)
    }

    /// Default first-run dependency location: `%AI_DUB_INSTALL_DIR%`, else
    /// `%LOCALAPPDATA%\ai-dub\runtime` on Windows, `~/.local/share/ai-dub/runtime` elsewhere.
    pub fn default_install_dir() -> PathBuf {
        if let Ok(env) = std::env::var("AI_DUB_INSTALL_DIR") {
            if !env.trim().is_empty() {
                return PathBuf::from(env);
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                return dir.join("runtime");
            }
        }
        if cfg!(windows) {
            if let Ok(local) = std::env::var("LOCALAPPDATA") {
                if !local.trim().is_empty() {
                    return PathBuf::from(local).join("ai-dub").join("runtime");
                }
            }
        }
        user_home().join(".local").join("share").join("ai-dub").join("runtime")
    }

    /// Custom install location actually in effect (config value or the default).
    pub fn effective_install_dir(&self) -> PathBuf {
        let trimmed = self.install_dir.trim();
        if trimmed.is_empty() {
            Self::default_install_dir()
        } else {
            PathBuf::from(trimmed)
        }
    }

    pub fn venv_dir(&self) -> PathBuf {
        self.effective_install_dir().join("venv")
    }

    pub fn venv_python(&self) -> PathBuf {
        if cfg!(windows) {
            self.venv_dir().join("Scripts").join("python.exe")
        } else {
            self.venv_dir().join("bin").join("python")
        }
    }

    pub fn models_dir(&self) -> PathBuf {
        self.effective_install_dir().join("models")
    }

    pub fn huggingface_home(&self) -> PathBuf {
        self.models_dir().join("huggingface")
    }

    pub fn modelscope_cache(&self) -> PathBuf {
        self.models_dir().join("modelscope")
    }

    /// VoxCPM home inside the custom install dir (`<models>/voxcpm/pretrained_models/VoxCPM2`).
    pub fn voxcpm_home(&self) -> PathBuf {
        self.models_dir().join("voxcpm")
    }

    /// Node modules directory that holds `openhongguo` — the custom install dir when the
    /// helper was installed there, otherwise `scripts/node_modules`.
    pub fn node_modules_dir(&self) -> PathBuf {
        let custom = self.effective_install_dir().join("node").join("node_modules");
        if custom.join("openhongguo").is_dir() {
            return custom;
        }
        self.resolve_scripts_dir().join("node_modules")
    }

    /// Python interpreter used for helpers: an explicit non-default value wins; otherwise
    /// the venv created by first-run setup is used when present; otherwise `python`.
    pub fn effective_python(&self) -> String {
        let configured = self.python.trim();
        if !configured.is_empty() && configured != "python" && configured != "python3" {
            return configured.to_string();
        }
        let venv = self.venv_python();
        if venv.is_file() {
            return venv.to_string_lossy().to_string();
        }
        if configured.is_empty() {
            "python".to_string()
        } else {
            configured.to_string()
        }
    }

    /// Environment variables every Python/Node helper receives so models and caches
    /// live under the custom install location when it is used.
    pub fn helper_env(&self) -> Vec<(String, String)> {
        let mut env = vec![
            ("PYTHONIOENCODING".to_string(), "utf-8".to_string()),
            ("PYTHONUTF8".to_string(), "1".to_string()),
            ("HF_HUB_DISABLE_SYMLINKS_WARNING".to_string(), "1".to_string()),
        ];
        let install = self.effective_install_dir();
        let venv = self.venv_dir();
        let models_ready = install.join("models").is_dir() || venv.join("Scripts").join("python.exe").is_file() || venv.join("bin").join("python").is_file();
        if models_ready {
            env.push(("HF_HOME".into(), self.huggingface_home().to_string_lossy().to_string()));
            env.push(("MODELSCOPE_CACHE".into(), self.modelscope_cache().to_string_lossy().to_string()));
            env.push(("TORCH_HOME".into(), self.models_dir().join("torch").to_string_lossy().to_string()));
            let vox = self.effective_voxcpm_dir();
            if !vox.is_empty() {
                env.push(("VOXCPM_HOME".into(), vox));
            }
        }
        let node_modules = self.node_modules_dir();
        if node_modules.is_dir() {
            env.push(("AI_DUB_NODE_MODULES".into(), node_modules.to_string_lossy().to_string()));
        }
        env
    }

    /// `voxcpm_dir` with custom-install / env / known default fallback.
    pub fn effective_voxcpm_dir(&self) -> String {
        if !self.tts.voxcpm_dir.trim().is_empty() {
            return self.tts.voxcpm_dir.trim().to_string();
        }
        let custom = self.voxcpm_home();
        if custom.join("pretrained_models").is_dir() {
            return custom.to_string_lossy().to_string();
        }
        if let Ok(env) = std::env::var("VOXCPM_HOME") {
            if !env.trim().is_empty() {
                return env;
            }
        }
        let default = PathBuf::from("D:/voxcpm");
        if default.is_dir() {
            return "D:/voxcpm".to_string();
        }
        // Nothing installed yet: point at the custom location so the setup step has a target.
        custom.to_string_lossy().to_string()
    }

    pub fn is_voxcpm_language(lang: &str) -> bool {
        VOXCPM_LANGUAGES.contains(&lang)
    }

    /// True when the configured scripts dir actually contains the script file.
    pub fn has_script(&self, name: &str) -> bool {
        Path::new(&self.script(name)).is_file()
    }

    /// A copy with the API key blanked, for logs / diagnostics.
    pub fn redacted(&self) -> Self {
        let mut c = self.clone();
        if !c.deepseek_api_key.is_empty() {
            c.deepseek_api_key = "***".into();
        }
        c
    }
}
