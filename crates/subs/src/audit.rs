use serde::{Deserialize, Serialize};

use ai_dub_core::AuditConfig;

use crate::srt::SrtCue;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditIssue {
    pub code: String,
    pub severity: Severity,
    pub cue: Option<u32>,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditSummary {
    pub cues: usize,
    pub errors: usize,
    pub warnings: usize,
    /// "pass" | "warn" | "fail"
    pub verdict: String,
    pub ok: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditReport {
    pub episode: u32,
    pub language: String,
    pub media_duration_ms: u64,
    pub checked_at: String,
    pub strict: bool,
    pub summary: AuditSummary,
    pub issues: Vec<AuditIssue>,
    /// "translated" for the dub SRT, "original" for the ASR SRT.
    pub kind: String,
}

fn non_ws_chars(text: &str) -> usize {
    text.chars().filter(|c| !c.is_whitespace()).count()
}

/// Audit a subtitle track:
///  * sync: cues inside the media duration, ordered, late start, overlaps, gaps
///  * duration: zero/negative length, very short cues
///  * readability: reading speed (CPS) and line length
///
/// `strict` turns warnings into a failing verdict; errors always fail.
pub fn audit_srt(cues: &[SrtCue], cfg: &AuditConfig, media_duration_ms: u64) -> AuditReport {
    let mut issues: Vec<AuditIssue> = Vec::new();
    let mut push = |code: &str, severity: Severity, cue: Option<u32>, message: String| {
        issues.push(AuditIssue { code: code.to_string(), severity, cue, message });
    };

    if cues.is_empty() {
        push("no_cues", Severity::Error, None, "subtitle track has no cues".into());
    }

    let tolerance = cfg.overlap_tolerance_ms as i64;
    for cue in cues {
        let idx = cue.index;
        if cue.text.trim().is_empty() {
            push("empty_text", Severity::Error, Some(idx), "cue has no text".into());
        }
        if cue.end_ms <= cue.start_ms {
            push(
                "non_positive_duration",
                Severity::Error,
                Some(idx),
                format!("cue ends at {} ms but starts at {} ms", cue.end_ms, cue.start_ms),
            );
        } else {
            let dur = cue.end_ms - cue.start_ms;
            if dur < cfg.min_cue_ms as u64 {
                push(
                    "short_cue",
                    Severity::Warning,
                    Some(idx),
                    format!("cue lasts only {dur} ms (< {} ms)", cfg.min_cue_ms),
                );
            }
            let chars = non_ws_chars(&cue.text);
            let cps = chars as f32 / (dur as f32 / 1000.0);
            if cps > cfg.max_cps * 1.5 {
                push(
                    "cps_extreme",
                    Severity::Error,
                    Some(idx),
                    format!("reading speed {cps:.1} chars/s is far above {:.1}", cfg.max_cps),
                );
            } else if cps > cfg.max_cps {
                push(
                    "cps_high",
                    Severity::Warning,
                    Some(idx),
                    format!("reading speed {cps:.1} chars/s (> {:.1})", cfg.max_cps),
                );
            }
        }

        if media_duration_ms > 0 {
            if cue.start_ms >= media_duration_ms + cfg.max_drift_ms as u64 {
                push(
                    "out_of_range",
                    Severity::Error,
                    Some(idx),
                    format!("cue starts at {} ms, after media end {} ms", cue.start_ms, media_duration_ms),
                );
            } else if cue.end_ms > media_duration_ms + cfg.max_drift_ms as u64 {
                push(
                    "ends_after_media",
                    Severity::Warning,
                    Some(idx),
                    format!(
                        "cue ends at {} ms, {} ms after media end",
                        cue.end_ms,
                        cue.end_ms.saturating_sub(media_duration_ms)
                    ),
                );
            }
        }

        let longest = cue.text.lines().map(|l| l.chars().count()).max().unwrap_or(0);
        if longest > cfg.max_line_chars as usize {
            push(
                "line_too_long",
                Severity::Warning,
                Some(idx),
                format!("longest line has {longest} characters (> {})", cfg.max_line_chars),
            );
        }
    }

    for pair in cues.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if b.start_ms < a.start_ms {
            push(
                "not_monotonic",
                Severity::Error,
                Some(b.index),
                format!("cue starts at {} ms, before previous cue start {} ms", b.start_ms, a.start_ms),
            );
        }
        let overlap = a.end_ms as i64 - b.start_ms as i64;
        if overlap > tolerance {
            push(
                "overlap",
                Severity::Error,
                Some(b.index),
                format!("overlaps previous cue by {overlap} ms (tolerance {tolerance} ms)"),
            );
        }
        if b.start_ms > a.end_ms && b.start_ms - a.end_ms > 8000 {
            push(
                "long_gap",
                Severity::Info,
                Some(b.index),
                format!("{} ms gap before this cue", b.start_ms - a.end_ms),
            );
        }
    }

    if let Some(first) = cues.first() {
        if first.start_ms > 5000 && (media_duration_ms == 0 || first.start_ms < media_duration_ms) {
            push(
                "late_start",
                Severity::Warning,
                Some(first.index),
                format!("first cue starts at {} ms", first.start_ms),
            );
        }
    }
    if let (Some(last), true) = (cues.last(), media_duration_ms > 10_000) {
        let end = cues.iter().map(|c| c.end_ms).max().unwrap_or(0);
        if media_duration_ms > end + 8000 && last.end_ms <= media_duration_ms {
            push(
                "early_end",
                Severity::Info,
                Some(last.index),
                format!("subtitle track ends {} ms before the media does", media_duration_ms - end),
            );
        }
    }

    let errors = issues.iter().filter(|i| i.severity == Severity::Error).count();
    let warnings = issues.iter().filter(|i| i.severity == Severity::Warning).count();
    let verdict = if errors > 0 || (cfg.strict && warnings > 0) {
        "fail"
    } else if warnings > 0 {
        "warn"
    } else {
        "pass"
    };
    AuditReport {
        episode: 0,
        language: String::new(),
        media_duration_ms,
        checked_at: ai_dub_core::util::now_iso(),
        strict: cfg.strict,
        summary: AuditSummary {
            cues: cues.len(),
            errors,
            warnings,
            verdict: verdict.to_string(),
            ok: verdict != "fail",
        },
        issues,
        kind: "translated".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(i: u32, s: u64, e: u64, t: &str) -> SrtCue {
        SrtCue { index: i, start_ms: s, end_ms: e, text: t.into() }
    }

    #[test]
    fn detects_overlap_and_cps() {
        let cfg = AuditConfig::default();
        let cues = vec![
            cue(1, 0, 2000, "Hello there, this is a perfectly normal line."),
            cue(2, 1500, 3000, "Overlapping line"),
            cue(3, 3000, 3000, "zero length"),
        ];
        let report = audit_srt(&cues, &cfg, 10_000);
        assert_eq!(report.summary.verdict, "fail");
        let codes: Vec<_> = report.issues.iter().map(|i| i.code.as_str()).collect();
        assert!(codes.contains(&"overlap"));
        assert!(codes.contains(&"non_positive_duration"));
    }

    #[test]
    fn passes_clean_track() {
        let cfg = AuditConfig::default();
        let cues = vec![
            cue(1, 200, 1800, "Hello."),
            cue(2, 2000, 3600, "How are you?"),
        ];
        let report = audit_srt(&cues, &cfg, 5000);
        assert_eq!(report.summary.verdict, "pass");
        assert!(report.summary.ok);
    }
}
