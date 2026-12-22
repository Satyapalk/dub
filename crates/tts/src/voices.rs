//! edge-tts voice tables: one fixed voice per speaker, three to six voices per language.

use ai_dub_core::AppConfig;
use ai_dub_diarize::VoiceRegistry;

const MULTILINGUAL: &[&str] = &[
    "en-US-AvaMultilingualNeural",
    "en-US-AndrewMultilingualNeural",
    "en-US-EmmaMultilingualNeural",
    "en-US-BrianMultilingualNeural",
];

pub fn edge_voices_for(lang: &str) -> &'static [&'static str] {
    match lang.to_ascii_lowercase().as_str() {
        "en" => &[
            "en-US-AvaMultilingualNeural",
            "en-US-AndrewMultilingualNeural",
            "en-US-EmmaMultilingualNeural",
            "en-US-BrianMultilingualNeural",
            "en-GB-SoniaNeural",
            "en-GB-RyanNeural",
        ],
        "zh" => &[
            "zh-CN-XiaoxiaoNeural",
            "zh-CN-YunxiNeural",
            "zh-CN-XiaoyiNeural",
            "zh-CN-YunjianNeural",
            "zh-CN-YunyangNeural",
            "zh-CN-liaoning-XiaobeiNeural",
        ],
        "ja" => &["ja-JP-NanamiNeural", "ja-JP-KeitaNeural", "ja-JP-AoiNeural", "ja-JP-DaichiNeural"],
        "ko" => &["ko-KR-SunHiNeural", "ko-KR-InJoonNeural", "ko-KR-HyunsuMultilingualNeural", "ko-KR-JiMinNeural"],
        "es" => &["es-ES-ElviraNeural", "es-ES-AlvaroNeural", "es-MX-DaliaNeural", "es-MX-JorgeNeural"],
        "fr" => &["fr-FR-DeniseNeural", "fr-FR-HenriNeural", "fr-CA-SylvieNeural", "fr-CA-AntoineNeural"],
        "de" => &["de-DE-KatjaNeural", "de-DE-ConradNeural", "de-DE-AmalaNeural", "de-DE-SeraphinaMultilingualNeural"],
        "pt" => &["pt-BR-FranciscaNeural", "pt-BR-AntonioNeural", "pt-PT-RaquelNeural", "pt-PT-DuarteNeural"],
        "ru" => &["ru-RU-SvetlanaNeural", "ru-RU-DmitryNeural"],
        "ar" => &["ar-SA-ZariyahNeural", "ar-SA-HamedNeural", "ar-EG-SalmaNeural", "ar-EG-ShakirNeural"],
        "hi" => &["hi-IN-SwaraNeural", "hi-IN-MadhurNeural"],
        "vi" => &["vi-VN-HoaiMyNeural", "vi-VN-NamMinhNeural"],
        "th" => &["th-TH-PremwadeeNeural", "th-TH-NiwatNeural"],
        "id" => &["id-ID-GadisNeural", "id-ID-ArdiNeural"],
        "km" => &["km-KH-SreymomNeural", "km-KH-PisethNeural"],
        _ => MULTILINGUAL,
    }
}

/// Pick the edge-tts voice for a speaker: explicit per-speaker override → saved profile
/// voice → language list by speaker id.
pub fn edge_voice_for_speaker(cfg: &AppConfig, language: &str, registry: &VoiceRegistry, speaker_id: u32) -> String {
    let key = speaker_id.to_string();
    if let Some(v) = cfg.tts.edge_voice_overrides.get(&key) {
        if !v.trim().is_empty() {
            return v.trim().to_string();
        }
    }
    if let Some(p) = registry.speaker(speaker_id) {
        if let Some(v) = &p.edge_voice {
            if !v.trim().is_empty() {
                return v.trim().to_string();
            }
        }
    }
    let voices = edge_voices_for(language);
    let idx = (speaker_id.saturating_sub(1) as usize) % voices.len().max(1);
    voices[idx].to_string()
}
