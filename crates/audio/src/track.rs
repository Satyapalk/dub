//! Timeline assembler for the TTS dub track: places mono 48 kHz clips at their line
//! start times, applies short fades to avoid clicks, mixes overlaps by summation and
//! limits peaks.

pub const TRACK_SAMPLE_RATE: u32 = 48_000;

#[derive(Clone, Debug)]
pub struct TrackClip {
    pub start_ms: u64,
    /// Mono samples at `TRACK_SAMPLE_RATE`.
    pub samples: Vec<f32>,
}

/// Assemble clips into a mono track. The length is `max(total_ms, last clip end + tail_ms)`.
pub fn assemble_track(clips: &[TrackClip], total_ms: u64, tail_ms: u64) -> Vec<f32> {
    let mut end_ms = total_ms;
    for clip in clips {
        let dur_ms = (clip.samples.len() as u64 * 1000) / TRACK_SAMPLE_RATE as u64;
        end_ms = end_ms.max(clip.start_ms + dur_ms);
    }
    end_ms = end_ms.saturating_add(tail_ms);
    let total_samples = ((end_ms as u128 * TRACK_SAMPLE_RATE as u128) / 1000) as usize;
    let mut track = vec![0.0f32; total_samples];
    let fade = (TRACK_SAMPLE_RATE / 125) as usize; // 8 ms
    for clip in clips {
        if clip.samples.is_empty() {
            continue;
        }
        let start = ((clip.start_ms as u128 * TRACK_SAMPLE_RATE as u128) / 1000) as usize;
        let n = clip.samples.len();
        if start >= track.len() {
            continue;
        }
        let writable = n.min(track.len() - start);
        for i in 0..writable {
            let mut gain = 1.0f32;
            if i < fade {
                gain = i as f32 / fade as f32;
            }
            let from_end = n - 1 - i;
            if from_end < fade {
                gain = gain.min(from_end as f32 / fade as f32);
            }
            track[start + i] += clip.samples[i] * gain;
        }
    }
    // Soft peak control: only scale down when the summed track exceeds 0.98.
    let peak = track.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if peak > 0.98 {
        let scale = 0.98 / peak;
        for s in track.iter_mut() {
            *s *= scale;
        }
    }
    track
}

pub fn track_duration_ms(samples: &[f32]) -> u64 {
    (samples.len() as u64 * 1000) / TRACK_SAMPLE_RATE as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_clips_at_offsets() {
        let clips = vec![
            TrackClip { start_ms: 0, samples: vec![0.5; 4800] },      // 100 ms
            TrackClip { start_ms: 1000, samples: vec![0.25; 4800] },  // 100 ms at 1 s
        ];
        let track = assemble_track(&clips, 1500, 100);
        assert!(track.len() >= 48000);
        // Middle of first clip untouched by fades.
        assert!((track[2000] - 0.5).abs() < 1e-6);
        // Second clip starts at 48000.
        assert!((track[48000 + 2000] - 0.25).abs() < 1e-6);
        // Silence in between.
        assert_eq!(track[24000], 0.0);
    }
}
