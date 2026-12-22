use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SrtCue {
    pub index: u32,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Debug, Error)]
pub enum SrtError {
    #[error("invalid timestamp `{0}`")]
    BadTimestamp(String),
    #[error("srt has no valid cues")]
    Empty,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub fn ms_to_timestamp(ms: u64) -> String {
    let h = ms / 3_600_000;
    let rem = ms % 3_600_000;
    let m = rem / 60_000;
    let rem = rem % 60_000;
    let s = rem / 1000;
    let milli = rem % 1000;
    format!("{h:02}:{m:02}:{s:02},{milli:03}")
}

/// Accepts `HH:MM:SS,mmm`, `HH:MM:SS.mmm`, `MM:SS,mmm` and ignores trailing position hints.
pub fn timestamp_to_ms(text: &str) -> Option<u64> {
    let token = text.trim().split_whitespace().next()?;
    let token = token.replace('.', ",");
    let (clock, ms_part) = match token.rsplit_once(',') {
        Some((a, b)) => (a, b),
        None => (token.as_str(), "0"),
    };
    let parts: Vec<&str> = clock.split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let mut nums = Vec::with_capacity(parts.len());
    for p in &parts {
        nums.push(p.parse::<u64>().ok()?);
    }
    let (h, m, s) = if nums.len() == 3 {
        (nums[0], nums[1], nums[2])
    } else {
        (0, nums[0], nums[1])
    };
    let ms_str = format!("{:0<3}", &ms_part.chars().take(3).collect::<String>());
    let milli: u64 = if ms_str.is_empty() { 0 } else { ms_str.parse().ok()? };
    Some(h * 3_600_000 + m * 60_000 + s * 1000 + milli)
}

/// Lenient SRT parser: tolerates CRLF, BOM, missing index lines and dot milliseconds.
pub fn parse_srt(input: &str) -> Result<Vec<SrtCue>, SrtError> {
    let text = input.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n");
    let mut cues: Vec<SrtCue> = Vec::new();
    let mut blocks: Vec<Vec<&str>> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for line in text.split('\n') {
        if line.trim().is_empty() {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
        } else {
            current.push(line);
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }

    for block in blocks {
        let Some(timing_idx) = block.iter().position(|l| l.contains("-->")) else {
            continue;
        };
        let timing_line = block[timing_idx];
        let Some((left, right)) = timing_line.split_once("-->") else {
            continue;
        };
        let start_ms = timestamp_to_ms(left).ok_or_else(|| SrtError::BadTimestamp(left.trim().to_string()))?;
        let end_ms = timestamp_to_ms(right).ok_or_else(|| SrtError::BadTimestamp(right.trim().to_string()))?;
        let body = block[timing_idx + 1..].join("\n");
        let body = body.trim_matches('\n').trim().to_string();
        cues.push(SrtCue {
            index: 0,
            start_ms,
            end_ms: end_ms.max(start_ms),
            text: body,
        });
    }
    if cues.is_empty() {
        return Err(SrtError::Empty);
    }
    for (i, cue) in cues.iter_mut().enumerate() {
        cue.index = (i + 1) as u32;
    }
    Ok(cues)
}

pub fn format_srt(cues: &[SrtCue]) -> String {
    let mut out = String::new();
    for (i, cue) in cues.iter().enumerate() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!(
            "{}\n{} --> {}\n{}\n",
            i + 1,
            ms_to_timestamp(cue.start_ms),
            ms_to_timestamp(cue.end_ms.max(cue.start_ms)),
            cue.text.trim()
        ));
    }
    out
}

pub fn write_srt(path: &Path, cues: &[SrtCue]) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, format_srt(cues))?;
    Ok(())
}

pub fn read_srt(path: &Path) -> anyhow::Result<Vec<SrtCue>> {
    let text = std::fs::read_to_string(path)?;
    Ok(parse_srt(&text)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let cues = vec![
            SrtCue { index: 1, start_ms: 0, end_ms: 1500, text: "Hello".into() },
            SrtCue { index: 2, start_ms: 1_500, end_ms: 3_600_123, text: "World".into() },
        ];
        let text = format_srt(&cues);
        let parsed = parse_srt(&text).unwrap();
        assert_eq!(parsed, cues);
    }

    #[test]
    fn parses_lenient() {
        let s = "\u{feff}1\r\n00:00:01.5 --> 00:00:02,750\r\n你好\r\n世界\r\n\r\n2\r\n00:03 --> 00:04\r\nbye\r\n";
        let cues = parse_srt(s).unwrap();
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].start_ms, 1500);
        assert_eq!(cues[0].end_ms, 2750);
        assert_eq!(cues[0].text, "你好\n世界");
        assert_eq!(cues[1].start_ms, 3000);
    }
}
