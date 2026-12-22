use serde::{Deserialize, Serialize};

use crate::model::{StepId, StepStatus};

/// Everything the pipeline reports to the UI / CLI. Serialised as JSON lines when logged.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PipelineEvent {
    SeriesLoaded {
        series_id: String,
        title: String,
        episodes: usize,
    },
    EpisodeQueued {
        episode: u32,
    },
    StepStarted {
        episode: u32,
        step: StepId,
        attempt: u32,
    },
    StepProgress {
        episode: u32,
        step: StepId,
        progress: f32,
        message: String,
    },
    StepFinished {
        episode: u32,
        step: StepId,
        status: StepStatus,
        message: String,
    },
    StepFailed {
        episode: u32,
        step: StepId,
        error: String,
        retryable: bool,
    },
    StepSkipped {
        episode: u32,
        step: StepId,
        reason: String,
    },
    /// Audit badge for the UI: `audit` is "srt" or "clone"; `severity` pass|warn|fail|na.
    AuditBadge {
        episode: u32,
        audit: String,
        severity: String,
        summary: String,
    },
    Paused {
        episode: Option<u32>,
        after_step: Option<StepId>,
    },
    Resumed,
    Log {
        episode: Option<u32>,
        level: String,
        message: String,
    },
    EpisodeFinished {
        episode: u32,
        ok: bool,
        out_mp4: Option<String>,
        error: Option<String>,
    },
    RunFinished {
        series_id: String,
        ok: u32,
        failed: u32,
        skipped: u32,
        cancelled: bool,
    },
}
