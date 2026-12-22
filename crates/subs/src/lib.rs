//! Subtitle model, SRT parsing/writing and the SRT audit (sync / duration / overlap /
//! reading speed checks) that produces `audit/epNNN.<lang>.report.json`.

pub mod audit;
pub mod srt;

pub use audit::{audit_srt, AuditIssue, AuditReport, AuditSummary, Severity};
pub use srt::{format_srt, parse_srt, read_srt, write_srt, SrtCue};
