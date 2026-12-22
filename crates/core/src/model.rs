use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct SeriesMeta {
    pub series_id: String,
    pub title: String,
    pub description: String,
    pub cover_url: String,
    /// Episode count reported by the source (may exceed `episodes.len()` when locked).
    pub episode_count: u32,
    pub source: String,
    pub fetched_at: String,
    pub labels: Vec<String>,
    pub season_index: Option<u32>,
    pub is_multi_season: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct EpisodeMeta {
    pub number: u32,
    /// Numeric App episode id (what the playback APIs take).
    pub id: String,
    pub title: String,
    pub playable: bool,
    /// Public web token (`v1_...`) for episodes listed on the public player page.
    pub token: Option<String>,
    /// True when the episode is in the site's anonymous/public access window
    /// (`accessible_episode_cnt`), i.e. downloadable without an account.
    pub public_access: bool,
    pub vertical: bool,
    pub cover_url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct SeriesBundle {
    pub meta: SeriesMeta,
    pub episodes: Vec<EpisodeMeta>,
}

impl SeriesBundle {
    pub fn episode(&self, number: u32) -> Option<&EpisodeMeta> {
        self.episodes.iter().find(|e| e.number == number)
    }
}

/// The nine stages shown in the UI. `Done` is a marker stage (no work) that lights up
/// when `Mix` has finished; the other eight are executable.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum StepId {
    Download,
    Audio,
    Transcript,
    Diarize,
    Translate,
    Tts,
    SrtAudit,
    Mix,
    Done,
}

impl StepId {
    pub const ALL: [StepId; 9] = [
        StepId::Download,
        StepId::Audio,
        StepId::Transcript,
        StepId::Diarize,
        StepId::Translate,
        StepId::Tts,
        StepId::SrtAudit,
        StepId::Mix,
        StepId::Done,
    ];
    pub const EXECUTABLE: [StepId; 8] = [
        StepId::Download,
        StepId::Audio,
        StepId::Transcript,
        StepId::Diarize,
        StepId::Translate,
        StepId::Tts,
        StepId::SrtAudit,
        StepId::Mix,
    ];

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }

    pub fn label(self) -> &'static str {
        match self {
            StepId::Download => "Download",
            StepId::Audio => "Extract audio",
            StepId::Transcript => "Transcript (orig SRT)",
            StepId::Diarize => "Diarize + cast",
            StepId::Translate => "Translate",
            StepId::Tts => "TTS + clone audit",
            StepId::SrtAudit => "SRT audit",
            StepId::Mix => "Mix + encode",
            StepId::Done => "Done",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            StepId::Download => "Download",
            StepId::Audio => "Audio",
            StepId::Transcript => "Transcript",
            StepId::Diarize => "Diarize",
            StepId::Translate => "Translate",
            StepId::Tts => "TTS",
            StepId::SrtAudit => "SRT audit",
            StepId::Mix => "Mix",
            StepId::Done => "Done",
        }
    }

    pub fn from_key(key: &str) -> Option<StepId> {
        let norm: String = key
            .trim()
            .to_ascii_lowercase()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        match norm.as_str() {
            "download" => Some(StepId::Download),
            "audio" | "extractaudio" => Some(StepId::Audio),
            "transcript" | "asr" | "origsrt" => Some(StepId::Transcript),
            "diarize" | "diarizemap" | "cast" | "speakers" => Some(StepId::Diarize),
            "translate" => Some(StepId::Translate),
            "tts" | "ttscloneaudit" | "voice" => Some(StepId::Tts),
            "srtaudit" | "audit" => Some(StepId::SrtAudit),
            "mix" | "mixencode" | "encode" => Some(StepId::Mix),
            "done" => Some(StepId::Done),
            _ => None,
        }
    }

    pub fn next_executable(self) -> Option<StepId> {
        let idx = self.index();
        if idx + 1 < Self::EXECUTABLE.len() {
            Some(Self::EXECUTABLE[idx + 1])
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    Running,
    Done,
    Failed,
    Skipped,
    Stale,
}

impl Default for StepStatus {
    fn default() -> Self {
        StepStatus::Pending
    }
}

impl StepStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            StepStatus::Pending => "pending",
            StepStatus::Running => "running",
            StepStatus::Done => "done",
            StepStatus::Failed => "failed",
            StepStatus::Skipped => "skipped",
            StepStatus::Stale => "stale",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StepState {
    pub status: StepStatus,
    pub progress: f32,
    pub message: String,
    pub error: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub attempts: u32,
    pub artifacts: Vec<String>,
}

impl Default for StepState {
    fn default() -> Self {
        Self {
            status: StepStatus::Pending,
            progress: 0.0,
            message: String::new(),
            error: None,
            started_at: None,
            finished_at: None,
            attempts: 0,
            artifacts: Vec::new(),
        }
    }
}

/// Per-episode status of all nine stages, persisted to `state/epNNN.state.json`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct EpisodeState {
    pub episode: u32,
    pub language: String,
    pub done: bool,
    pub steps: BTreeMap<StepId, StepState>,
    pub updated_at: String,
    pub last_error: Option<String>,
}

impl Default for EpisodeState {
    fn default() -> Self {
        let mut steps = BTreeMap::new();
        for step in StepId::ALL {
            steps.insert(step, StepState::default());
        }
        Self {
            episode: 0,
            language: String::new(),
            done: false,
            steps,
            updated_at: String::new(),
            last_error: None,
        }
    }
}

impl EpisodeState {
    pub fn new(episode: u32, language: &str) -> Self {
        let mut s = Self::default();
        s.episode = episode;
        s.language = language.to_string();
        s.updated_at = crate::util::now_iso();
        s
    }

    /// A `Running` step left over from a crashed session becomes `Pending` again.
    pub fn normalize(&mut self) {
        for step in StepId::ALL {
            let entry = self.steps.entry(step).or_default();
            if entry.status == StepStatus::Running {
                entry.status = StepStatus::Pending;
                entry.progress = 0.0;
                entry.message = "interrupted — will resume".into();
            }
        }
        if self.done {
            let mix_done = self.steps.get(&StepId::Mix).map(|s| s.status == StepStatus::Done).unwrap_or(false);
            if !mix_done {
                self.done = false;
            }
        }
    }

    pub fn step(&self, step: StepId) -> &StepState {
        static DEFAULT: std::sync::OnceLock<StepState> = std::sync::OnceLock::new();
        self.steps.get(&step).unwrap_or_else(|| DEFAULT.get_or_init(StepState::default))
    }

    pub fn status(&self, step: StepId) -> StepStatus {
        self.step(step).status
    }

    pub fn set_running(&mut self, step: StepId) {
        let entry = self.steps.entry(step).or_default();
        entry.status = StepStatus::Running;
        entry.progress = 0.0;
        entry.message.clear();
        entry.error = None;
        entry.started_at = Some(crate::util::now_iso());
        entry.finished_at = None;
        entry.attempts += 1;
        self.last_error = None;
        self.updated_at = crate::util::now_iso();
    }

    pub fn set_progress(&mut self, step: StepId, progress: f32, message: &str) {
        let entry = self.steps.entry(step).or_default();
        entry.progress = progress.clamp(0.0, 1.0);
        if !message.is_empty() {
            entry.message = message.to_string();
        }
    }

    pub fn set_done(&mut self, step: StepId, artifacts: Vec<String>, message: &str) {
        let entry = self.steps.entry(step).or_default();
        entry.status = StepStatus::Done;
        entry.progress = 1.0;
        entry.message = message.to_string();
        entry.error = None;
        entry.finished_at = Some(crate::util::now_iso());
        entry.artifacts = artifacts;
        self.last_error = None;
        self.updated_at = crate::util::now_iso();
    }

    pub fn set_failed(&mut self, step: StepId, error: &str) {
        let entry = self.steps.entry(step).or_default();
        entry.status = StepStatus::Failed;
        entry.error = Some(error.to_string());
        entry.message = error.to_string();
        entry.finished_at = Some(crate::util::now_iso());
        self.last_error = Some(error.to_string());
        self.updated_at = crate::util::now_iso();
    }

    pub fn set_skipped(&mut self, step: StepId, reason: &str) {
        let entry = self.steps.entry(step).or_default();
        entry.status = StepStatus::Skipped;
        entry.message = reason.to_string();
        entry.error = None;
        entry.finished_at = Some(crate::util::now_iso());
        self.updated_at = crate::util::now_iso();
    }

    /// Mark this step (and anything downstream) as stale after its input changed.
    /// Steps that were `Pending` stay pending; `Done`/`Failed`/`Skipped` become `Stale`.
    pub fn invalidate_from(&mut self, from: StepId) {
        let start = from.index();
        for step in StepId::EXECUTABLE {
            if step.index() >= start {
                let entry = self.steps.entry(step).or_default();
                if matches!(entry.status, StepStatus::Done | StepStatus::Failed | StepStatus::Skipped) {
                    entry.status = StepStatus::Stale;
                    entry.message = "stale — upstream changed".into();
                    entry.progress = 0.0;
                }
            }
        }
        if from.index() <= StepId::Mix.index() {
            self.done = false;
            if let Some(done) = self.steps.get_mut(&StepId::Done) {
                if done.status == StepStatus::Done {
                    done.status = StepStatus::Stale;
                }
            }
        }
        self.updated_at = crate::util::now_iso();
    }

    pub fn reset_step(&mut self, step: StepId) {
        let entry = self.steps.entry(step).or_default();
        *entry = StepState::default();
        self.updated_at = crate::util::now_iso();
    }

    pub fn is_done(&self, step: StepId) -> bool {
        self.status(step) == StepStatus::Done
    }

    pub fn all_executable_done(&self) -> bool {
        StepId::EXECUTABLE.iter().all(|s| self.is_done(*s) || self.status(*s) == StepStatus::Skipped)
    }

    pub fn current_step(&self) -> Option<StepId> {
        StepId::EXECUTABLE
            .iter()
            .copied()
            .find(|s| self.status(*s) == StepStatus::Running)
    }

    /// First executable step that is not Done/Skipped, if any.
    pub fn next_open_step(&self) -> Option<StepId> {
        StepId::EXECUTABLE
            .iter()
            .copied()
            .find(|s| !matches!(self.status(*s), StepStatus::Done | StepStatus::Skipped))
    }
}
