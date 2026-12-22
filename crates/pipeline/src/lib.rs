//! Pipeline orchestration: the nine-stage per-episode state machine
//! (download → audio → transcript → diarize → translate → TTS+clone audit → SRT audit →
//! mix+encode → done) with pause/resume gates, step mode, retry/skip, resumable state and
//! optional background encoding (encode episode N while episode N+1 is processed).

pub mod doctor;
pub mod runner;
pub mod steps;

pub use doctor::{run_doctor, CheckItem, DoctorReport};
pub use runner::{run_blocking, spawn_run, ControlMsg, RunHandle, RunRequest, RunSummary};
pub use steps::{episode_audit_report, AuditReportFile};
