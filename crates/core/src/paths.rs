use std::path::{Path, PathBuf};

use crate::config::AppConfig;

/// All on-disk locations for one series. Every stage writes to its own folder under
/// `<library>/<series_id>/`, which is what makes stage-level caching and resume trivial.
#[derive(Clone, Debug)]
pub struct SeriesPaths {
    pub series_id: String,
    pub root: PathBuf,
}

impl SeriesPaths {
    pub fn new(series_id: &str) -> Self {
        Self {
            series_id: series_id.to_string(),
            root: AppConfig::series_dir(series_id),
        }
    }

    pub fn with_root(series_id: &str, root: impl Into<PathBuf>) -> Self {
        Self {
            series_id: series_id.to_string(),
            root: root.into(),
        }
    }

    /// `ep001`, `ep142`, ...
    pub fn ep_tag(episode: u32) -> String {
        format!("ep{episode:03}")
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn series_json(&self) -> PathBuf {
        self.root.join("series.json")
    }

    pub fn openhongguo_profile(&self) -> PathBuf {
        self.root.join("state").join("openhongguo.json")
    }

    pub fn source_dir(&self) -> PathBuf {
        self.root.join("source")
    }

    /// Downloaded original video (`source/ep001.mp4`).
    pub fn video(&self, episode: u32) -> PathBuf {
        self.source_dir().join(format!("{}.mp4", Self::ep_tag(episode)))
    }

    pub fn video_part(&self, episode: u32) -> PathBuf {
        self.source_dir().join(format!("{}.mp4.part", Self::ep_tag(episode)))
    }

    pub fn source_json(&self, episode: u32) -> PathBuf {
        self.source_dir().join(format!("{}.source.json", Self::ep_tag(episode)))
    }

    pub fn audio_dir(&self) -> PathBuf {
        self.root.join("audio")
    }

    /// 16 kHz mono wav used by ASR and diarization.
    pub fn wav(&self, episode: u32) -> PathBuf {
        self.audio_dir().join(format!("{}.wav", Self::ep_tag(episode)))
    }

    pub fn probe_json(&self, episode: u32) -> PathBuf {
        self.audio_dir().join(format!("{}.probe.json", Self::ep_tag(episode)))
    }

    pub fn asr_dir(&self) -> PathBuf {
        self.root.join("asr")
    }

    pub fn asr_json(&self, episode: u32) -> PathBuf {
        self.asr_dir().join(format!("{}.asr.json", Self::ep_tag(episode)))
    }

    pub fn diar_dir(&self) -> PathBuf {
        self.root.join("diarize")
    }

    pub fn diar_json(&self, episode: u32) -> PathBuf {
        self.diar_dir().join(format!("{}.diar.json", Self::ep_tag(episode)))
    }

    pub fn subs_dir(&self) -> PathBuf {
        self.root.join("subs")
    }

    /// Original-language SRT (from ASR; the site exposes no subtitle files).
    pub fn orig_srt(&self, episode: u32) -> PathBuf {
        self.subs_dir().join(format!("{}_orig.srt", Self::ep_tag(episode)))
    }

    /// Translated SRT for the target language.
    pub fn dub_srt(&self, episode: u32, lang: &str) -> PathBuf {
        self.subs_dir().join(format!("{}.{}.srt", Self::ep_tag(episode), lang))
    }

    pub fn translate_dir(&self) -> PathBuf {
        self.root.join("translate")
    }

    pub fn translated_json(&self, episode: u32, lang: &str) -> PathBuf {
        self.translate_dir().join(format!("{}.{}.json", Self::ep_tag(episode), lang))
    }

    pub fn glossary(&self, lang: &str) -> PathBuf {
        self.translate_dir().join(format!("glossary.{lang}.json"))
    }

    pub fn voices_dir(&self) -> PathBuf {
        self.root.join("voices")
    }

    pub fn speakers_json(&self) -> PathBuf {
        self.voices_dir().join("speakers.json")
    }

    pub fn tts_dir(&self) -> PathBuf {
        self.root.join("tts")
    }

    pub fn tts_lines_dir(&self, episode: u32, lang: &str) -> PathBuf {
        self.tts_dir().join(format!("{}.{}.lines", Self::ep_tag(episode), lang))
    }

    /// Fits the TTS fit report + per-line metadata.
    pub fn tts_meta(&self, episode: u32, lang: &str) -> PathBuf {
        self.tts_dir().join(format!("{}.{}.json", Self::ep_tag(episode), lang))
    }

    pub fn tts_track(&self, episode: u32, lang: &str) -> PathBuf {
        self.tts_dir().join(format!("{}.{}.track.wav", Self::ep_tag(episode), lang))
    }

    pub fn clone_json(&self, episode: u32, lang: &str) -> PathBuf {
        self.tts_dir().join(format!("{}.{}.clone.json", Self::ep_tag(episode), lang))
    }

    pub fn audit_dir(&self) -> PathBuf {
        self.root.join("audit")
    }

    pub fn report_json(&self, episode: u32, lang: &str) -> PathBuf {
        self.audit_dir().join(format!("{}.{}.report.json", Self::ep_tag(episode), lang))
    }

    pub fn out_dir(&self) -> PathBuf {
        // Save finished dubbed videos and subtitles directly in project workspace 'out/' folder
        let workspace_out = std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("out")
            .join(&self.series_id);
        let _ = std::fs::create_dir_all(&workspace_out);
        workspace_out
    }

    pub fn out_mp4(&self, episode: u32) -> PathBuf {
        self.out_dir().join(format!("{}_dubbed.mp4", Self::ep_tag(episode)))
    }

    pub fn out_orig_srt(&self, episode: u32) -> PathBuf {
        self.out_dir().join(format!("{}_orig.srt", Self::ep_tag(episode)))
    }

    pub fn out_dub_srt(&self, episode: u32, lang: &str) -> PathBuf {
        self.out_dir().join(format!("{}.{}.srt", Self::ep_tag(episode), lang))
    }

    pub fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }

    pub fn state_json(&self, episode: u32) -> PathBuf {
        self.state_dir().join(format!("{}.state.json", Self::ep_tag(episode)))
    }

    pub fn args_dir(&self) -> PathBuf {
        self.state_dir().join("args")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub fn save_series(&self, bundle: &crate::model::SeriesBundle) -> anyhow::Result<()> {
        crate::util::write_json(&self.series_json(), bundle)
    }

    pub fn load_series(&self) -> anyhow::Result<crate::model::SeriesBundle> {
        crate::util::read_json(&self.series_json())
    }

    pub fn ensure_dirs(&self) -> anyhow::Result<()> {
        for dir in [
            self.root.clone(),
            self.source_dir(),
            self.audio_dir(),
            self.asr_dir(),
            self.diar_dir(),
            self.subs_dir(),
            self.translate_dir(),
            self.voices_dir(),
            self.tts_dir(),
            self.audit_dir(),
            self.out_dir(),
            self.state_dir(),
            self.args_dir(),
            self.logs_dir(),
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}
