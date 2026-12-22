//! ffmpeg / ffprobe wrappers: probing, audio extraction, CENC decryption, TTS track
//! mixing, subtitle burn-in and hardware-accelerated encoding (NVENC with libx264 fallback).

pub mod ffmpeg;
pub mod mix;
pub mod track;
pub mod wav;

pub use ffmpeg::{
    apply_tempo, build_subtitle_style, decrypt_cenc, extract_audio_wav, gpu_status, has_encoder,
    probe, GpuStatus, MediaProbe, Tools,
};
pub use mix::{mix_and_encode, EncodeReport, EncoderChoice, MixRequest};
pub use track::{assemble_track, track_duration_ms, TrackClip, TRACK_SAMPLE_RATE};
pub use wav::{read_wav, to_mono_at, write_wav_mono16, Wav};
