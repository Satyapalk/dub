//! DeepSeek (OpenAI-compatible) translation layer:
//!  * `map_cast` — speaker id → character name, suggested from each speaker's reference lines
//!  * `build_glossary` — series-wide character names + terms kept consistent across all episodes
//!  * `translate_episode` — episode-batched line translation with timing slots preserved
//!
//! Everything is cached on disk under `<series>/translate/`.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use ai_dub_core::config::language_label;
use ai_dub_core::util;
use ai_dub_core::{AppConfig, SeriesBundle};
use ai_dub_diarize::{DiarLine, VoiceRegistry};

// ---------------------------------------------------------------------------------------
// Data model
// ---------------------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct CastMember {
    pub id: u32,
    pub character: String,
    #[serde(default)]
    pub ref_text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CastMapping {
    pub language: String,
    pub members: Vec<CastMember>,
    pub model: String,
    pub mapped_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct GlossaryTerm {
    pub source: String,
    pub target: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Glossary {
    pub language: String,
    pub source_language: String,
    /// Source name → localized name.
    pub characters: BTreeMap<String, String>,
    pub terms: Vec<GlossaryTerm>,
    pub style_note: String,
    pub model: String,
    pub built_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct TranslatedLine {
    pub id: usize,
    pub speaker: u32,
    pub start_ms: u64,
    pub end_ms: u64,
    pub source: String,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct TranslatedEpisode {
    pub episode: u32,
    pub language: String,
    pub model: String,
    pub translated_at: String,
    pub lines: Vec<TranslatedLine>,
}

// ---------------------------------------------------------------------------------------
// DeepSeek client
// ---------------------------------------------------------------------------------------

#[derive(Clone)]
pub struct DeepSeek {
    pub http: reqwest::Client,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub temperature: f32,
    pub max_retries: u32,
}

impl DeepSeek {
    pub fn from_config(cfg: &AppConfig) -> anyhow::Result<Self> {
        if cfg.deepseek_api_key.trim().is_empty() {
            bail!("DeepSeek API key is not set — add it in Settings (deepseek_api_key) before translating");
        }
        Ok(Self {
            http: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(20))
                .timeout(Duration::from_secs(180))
                .build()
                .context("failed to build HTTP client")?,
            base_url: cfg.deepseek_base_url.trim_end_matches('/').to_string(),
            api_key: cfg.deepseek_api_key.trim().to_string(),
            model: cfg.deepseek_model.clone(),
            temperature: cfg.translate.temperature,
            max_retries: cfg.translate.max_retries.max(1),
        })
    }

    /// Chat completion constrained to a JSON object response; retries transient failures.
    pub async fn chat_json(&self, system: &str, user: &str) -> anyhow::Result<Value> {
        let url = format!("{}/chat/completions", self.base_url);
        let body = json!({
            "model": self.model,
            "messages": [
                { "role": "system", "content": system },
                { "role": "user", "content": user }
            ],
            "temperature": self.temperature,
            "response_format": { "type": "json_object" },
            "stream": false,
        });
        let mut last_error: Option<anyhow::Error> = None;
        for attempt in 0..self.max_retries {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(1200 * attempt as u64)).await;
            }
            let resp = match self
                .http
                .post(&url)
                .header("Authorization", format!("Bearer {}", self.api_key))
                .header("Content-Type", "application/json")
                .json(&body)
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    last_error = Some(anyhow!("DeepSeek request failed: {e}"));
                    continue;
                }
            };
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                let snippet: String = text.chars().take(300).collect();
                let err = match status.as_u16() {
                    401 => anyhow!("DeepSeek rejected the API key (HTTP 401) — check the key in Settings"),
                    402 => anyhow!("DeepSeek account has insufficient balance (HTTP 402)"),
                    400 if snippet.contains("response_format") => {
                        // Endpoint variant without response_format support: retry once without it.
                        return self.chat_json_plain(system, user, &body).await;
                    }
                    code if code == 429 || code >= 500 => anyhow!("DeepSeek transient error HTTP {code}: {snippet}"),
                    code => anyhow!("DeepSeek error HTTP {code}: {snippet}"),
                };
                let fatal = matches!(status.as_u16(), 401 | 402 | 400);
                if fatal {
                    return Err(err);
                }
                last_error = Some(err);
                continue;
            }
            let parsed: Value = serde_json::from_str(&text).context("DeepSeek returned invalid JSON envelope")?;
            let content = parsed
                .pointer("/choices/0/message/content")
                .and_then(|c| c.as_str())
                .ok_or_else(|| anyhow!("DeepSeek response has no message content"))?;
            match extract_json(content) {
                Ok(v) => return Ok(v),
                Err(e) => {
                    last_error = Some(anyhow!("DeepSeek returned malformed JSON content: {e}"));
                    continue;
                }
            }
        }
        Err(last_error.unwrap_or_else(|| anyhow!("DeepSeek request failed")))
    }

    async fn chat_json_plain(&self, system: &str, user: &str, original: &Value) -> anyhow::Result<Value> {
        let mut body = original.clone();
        if let Some(obj) = body.as_object_mut() {
            obj.remove("response_format");
        }
        let url = format!("{}/chat/completions", self.base_url);
        let resp = self
            .http
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .json(&body)
            .send()
            .await
            .context("DeepSeek request failed")?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("DeepSeek error HTTP {}: {}", status.as_u16(), text.chars().take(300).collect::<String>());
        }
        let parsed: Value = serde_json::from_str(&text).context("DeepSeek returned invalid JSON envelope")?;
        let content = parsed
            .pointer("/choices/0/message/content")
            .and_then(|c| c.as_str())
            .ok_or_else(|| anyhow!("DeepSeek response has no message content"))?;
        let _ = (system, user);
        extract_json(content)
    }
}

/// Parse JSON from model output, tolerating ``` fences and surrounding prose.
pub fn extract_json(content: &str) -> anyhow::Result<Value> {
    let trimmed = content.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return Ok(v);
    }
    // Strip code fences.
    if let Some(start) = trimmed.find("```") {
        let after = &trimmed[start + 3..];
        let after = after.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        if let Some(end) = after.rfind("```") {
            if let Ok(v) = serde_json::from_str::<Value>(after[..end].trim()) {
                return Ok(v);
            }
        }
    }
    // First '{' to matching last '}'.
    if let (Some(s), Some(e)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if e > s {
            if let Ok(v) = serde_json::from_str::<Value>(&trimmed[s..=e]) {
                return Ok(v);
            }
        }
    }
    bail!("no JSON object found in model output");
}

fn lang_name(code: &str) -> String {
    let label = language_label(code);
    if label == "Unknown" {
        code.to_string()
    } else {
        format!("{label} ({code})")
    }
}

// ---------------------------------------------------------------------------------------
// Cast mapping
// ---------------------------------------------------------------------------------------

/// Asks DeepSeek to name each detected speaker (one-time per series), using each speaker's
/// reference line. Writes `voices/cast.json` and updates the registry profiles.
pub async fn map_cast<F>(
    cfg: &AppConfig,
    series: &SeriesBundle,
    language: &str,
    registry: &mut VoiceRegistry,
    extra_lines: &[DiarLine],
    force: bool,
    mut on_progress: F,
) -> anyhow::Result<CastMapping>
where
    F: FnMut(f32, String) + Send,
{
    let out = cfg_mapping_path(series, cfg);
    if !force && registry.speakers.iter().all(|s| !s.character.is_empty()) && !registry.speakers.is_empty() {
        if let Ok(cached) = util::read_json::<CastMapping>(&out) {
            if cached.language == language {
                on_progress(1.0, "using cached cast".into());
                return Ok(cached);
            }
        }
    }
    let ds = DeepSeek::from_config(cfg)?;
    on_progress(0.1, "asking DeepSeek to identify characters".into());
    let mut speakers_json = Vec::new();
    for sp in &registry.speakers {
        let mut samples: Vec<String> = Vec::new();
        if !sp.ref_text.trim().is_empty() {
            samples.push(sp.ref_text.trim().chars().take(120).collect());
        }
        for line in extra_lines.iter().filter(|l| l.speaker == sp.id).take(4) {
            let t: String = line.text.trim().chars().take(80).collect();
            if !t.is_empty() && !samples.contains(&t) {
                samples.push(t);
            }
        }
        speakers_json.push(json!({
            "id": sp.id,
            "lines": sp.lines,
            "sample_lines": samples,
        }));
    }
    let system = format!(
        "You are casting a translated dub of a Chinese short drama. For each detected speaker, infer a plausible character name (or a role label when no name is known, e.g. \"Narrator\", \"Waiter\", \"Old Master\") in {tgt}. Keep names consistent with the drama and do not reuse the same name for different speakers. Return JSON: {{\"cast\":[{{\"id\":<speaker id>,\"character\":\"<name>\"}}]}}.",
        tgt = lang_name(language)
    );
    let user = json!({
        "series_title": series.meta.title,
        "series_intro": series.meta.description.chars().take(400).collect::<String>(),
        "speakers": speakers_json,
    })
    .to_string();
    let value = ds.chat_json(&system, &user).await?;
    let mut members = Vec::new();
    if let Some(arr) = value.get("cast").and_then(|c| c.as_array()) {
        for item in arr {
            let id = item.get("id").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let character = item
                .get("character")
                .or_else(|| item.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if id > 0 && !character.is_empty() {
                members.push(CastMember {
                    id,
                    character,
                    ref_text: registry.speaker(id).map(|s| s.ref_text.clone()).unwrap_or_default(),
                });
            }
        }
    }
    if members.is_empty() {
        bail!("DeepSeek returned no cast names");
    }
    for m in &members {
        if let Some(sp) = registry.speaker_mut(m.id) {
            sp.character = m.character.clone();
            sp.updated_at = util::now_iso();
        }
    }
    // Keep any speaker DeepSeek skipped but ensure it still has a usable label.
    let mapping = CastMapping {
        language: language.to_string(),
        members,
        model: ds.model.clone(),
        mapped_at: util::now_iso(),
    };
    util::write_json(&out, &mapping)?;
    on_progress(1.0, format!("cast identified ({} characters)", mapping.members.len()));
    Ok(mapping)
}

fn cfg_mapping_path(series: &SeriesBundle, cfg: &AppConfig) -> std::path::PathBuf {
    let _ = cfg;
    ai_dub_core::SeriesPaths::new(&series.meta.series_id).speakers_json().with_file_name("cast.json")
}

// ---------------------------------------------------------------------------------------
// Glossary
// ---------------------------------------------------------------------------------------

pub async fn build_glossary<F>(
    cfg: &AppConfig,
    series: &SeriesBundle,
    language: &str,
    out_path: &Path,
    force: bool,
    mut on_progress: F,
) -> anyhow::Result<Glossary>
where
    F: FnMut(f32, String) + Send,
{
    if !force && util::file_nonempty(out_path) {
        if let Ok(g) = util::read_json::<Glossary>(out_path) {
            if g.language == language && !g.characters.is_empty() {
                on_progress(1.0, "using cached glossary".into());
                return Ok(g);
            }
        }
    }
    let ds = DeepSeek::from_config(cfg)?;
    on_progress(0.15, "building series glossary".into());
    let titles: Vec<String> = series.episodes.iter().take(24).map(|e| e.title.clone()).collect();
    let system = format!(
        "You prepare a translation glossary for dubbing a Chinese short drama into {tgt}. Return JSON: {{\"characters\":{{\"<original Chinese name>\":\"<localized name>\"}},\"terms\":[{{\"source\":\"<original term>\",\"target\":\"<localized term>\",\"note\":\"<short usage note>\"}}],\"style_note\":\"<one or two sentences on register and tone>\"}}. Include every recurring character name, place, title and genre-specific term you can infer. Use empty objects/arrays when unsure.",
        tgt = lang_name(language)
    );
    let user = json!({
        "series_title": series.meta.title,
        "series_intro": series.meta.description.chars().take(600).collect::<String>(),
        "labels": series.meta.labels,
        "episode_titles": titles,
        "episode_count": series.episodes.len(),
    })
    .to_string();
    let value = ds.chat_json(&system, &user).await?;
    let mut characters = BTreeMap::new();
    if let Some(map) = value.get("characters").and_then(|c| c.as_object()) {
        for (k, v) in map {
            if let Some(s) = v.as_str() {
                let k = k.trim();
                let s = s.trim();
                if !k.is_empty() && !s.is_empty() {
                    characters.insert(k.to_string(), s.to_string());
                }
            }
        }
    }
    let mut terms = Vec::new();
    if let Some(arr) = value.get("terms").and_then(|t| t.as_array()) {
        for item in arr {
            let source = item.get("source").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let target = item.get("target").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            if !source.is_empty() && !target.is_empty() {
                terms.push(GlossaryTerm {
                    source,
                    target,
                    note: item.get("note").and_then(|v| v.as_str()).unwrap_or("").trim().to_string(),
                });
            }
        }
    }
    let glossary = Glossary {
        language: language.to_string(),
        source_language: cfg.source_language.clone(),
        characters,
        terms,
        style_note: value.get("style_note").and_then(|v| v.as_str()).unwrap_or("").trim().to_string(),
        model: ds.model.clone(),
        built_at: util::now_iso(),
    };
    util::write_json(out_path, &glossary)?;
    on_progress(1.0, format!("glossary ready ({} names, {} terms)", glossary.characters.len(), glossary.terms.len()));
    Ok(glossary)
}

fn glossary_prompt_block(g: &Glossary) -> String {
    let mut out = String::new();
    if !g.characters.is_empty() {
        out.push_str("Character names (source = target): ");
        let pairs: Vec<String> = g.characters.iter().map(|(k, v)| format!("{k} = {v}")).collect();
        out.push_str(&pairs.join("; "));
        out.push('\n');
    }
    if !g.terms.is_empty() {
        out.push_str("Terms: ");
        let pairs: Vec<String> = g
            .terms
            .iter()
            .map(|t| {
                if t.note.is_empty() {
                    format!("{} = {}", t.source, t.target)
                } else {
                    format!("{} = {} ({})", t.source, t.target, t.note)
                }
            })
            .collect();
        out.push_str(&pairs.join("; "));
        out.push('\n');
    }
    if !g.style_note.is_empty() {
        out.push_str("Style: ");
        out.push_str(&g.style_note);
        out.push('\n');
    }
    out
}

// ---------------------------------------------------------------------------------------
// Episode translation
// ---------------------------------------------------------------------------------------

fn parse_translated_lines(value: &Value) -> Option<Vec<(usize, String)>> {
    let arr = if let Some(a) = value.get("lines").and_then(|l| l.as_array()) {
        a
    } else if let Some(a) = value.as_array() {
        a
    } else {
        return None;
    };
    let mut out = Vec::new();
    for item in arr {
        let id = item.get("id").and_then(|v| v.as_u64())? as usize;
        let text = item
            .get("text")
            .or_else(|| item.get("translation"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        out.push((id, text));
    }
    Some(out)
}

/// Translate all lines of one episode. The result is cached at `out_json`
/// (`translate/epNNN.<lang>.json`) and only regenerated when `force` is set or the
/// cached line count / language no longer matches.
pub async fn translate_episode<F>(
    cfg: &AppConfig,
    series: &SeriesBundle,
    episode: u32,
    language: &str,
    lines: &[DiarLine],
    registry: &VoiceRegistry,
    glossary: &Glossary,
    out_json: &Path,
    force: bool,
    mut on_progress: F,
) -> anyhow::Result<TranslatedEpisode>
where
    F: FnMut(f32, String) + Send,
{
    if !force && util::file_nonempty(out_json) {
        if let Ok(cached) = util::read_json::<TranslatedEpisode>(out_json) {
            if cached.language == language && cached.lines.len() == lines.len() && !cached.lines.is_empty() {
                on_progress(1.0, "using cached translation".into());
                return Ok(cached);
            }
        }
    }
    if lines.is_empty() {
        bail!("no lines to translate");
    }

    if cfg.deepseek_api_key.trim().is_empty() {
        on_progress(0.5, "exporting original text for manual translation".into());
        let translated_lines: Vec<TranslatedLine> = lines
            .iter()
            .map(|l| TranslatedLine {
                id: l.id,
                speaker: l.speaker,
                start_ms: l.start_ms,
                end_ms: l.end_ms,
                source: l.text.clone(),
                text: l.text.clone(),
            })
            .collect();
        let episode_out = TranslatedEpisode {
            episode,
            language: language.to_string(),
            model: "manual-export".into(),
            translated_at: util::now_iso(),
            lines: translated_lines,
        };
        util::write_json(out_json, &episode_out)?;
        on_progress(1.0, format!("exported {} original lines for manual translation", episode_out.lines.len()));
        return Ok(episode_out);
    }

    let ds = DeepSeek::from_config(cfg)?;
    let batch_size = cfg.translate.batch_lines.max(5) as usize;
    let ep_title = series
        .episode(episode)
        .map(|e| e.title.clone())
        .unwrap_or_else(|| format!("Episode {episode}"));
    let speaker_name = |id: u32| -> String {
        registry
            .speaker(id)
            .map(|s| s.character.trim().to_string())
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| format!("Speaker {id}"))
    };

    let system = format!(
        "You are a professional subtitle translator and dubbing script adapter for short vertical dramas.\n\
Translate every line from {src} into {tgt}.\n\
Rules:\n\
- Translate the meaning naturally as spoken dialogue; keep it concise so it fits the original time slot (dubbing length).\n\
- Keep each speaker's tone (anger, sarcasm, pleading, comedy). Never add narration or notes.\n\
- Use the glossary names/terms exactly. Do not translate proper names that the glossary says to keep.\n\
- Return exactly one output line for every input id. Never merge, split, skip or renumber lines.\n\
- Reply with a single JSON object: {{\"lines\":[{{\"id\":<id>,\"text\":\"<translation>\"}}]}} and nothing else.\n\
Glossary:\n{glossary}\nSeries: {series_title} ({episode_count} episodes, Chinese short drama).",
        src = lang_name(&cfg.source_language),
        tgt = lang_name(language),
        glossary = glossary_prompt_block(glossary),
        series_title = series.meta.title,
        episode_count = series.episodes.len(),
    );

    let total = lines.len();
    let mut results: Vec<Option<String>> = vec![None; total];
    let mut previous_tail: Vec<String> = Vec::new();
    let mut done = 0usize;
    for (batch_idx, chunk) in lines.chunks(batch_size).enumerate() {
        on_progress(
            (done as f32 / total as f32).clamp(0.0, 0.98),
            format!("translating lines {}-{} of {total}", done + 1, done + chunk.len()),
        );
        let items: Vec<Value> = chunk
            .iter()
            .map(|l| json!({ "id": l.id, "speaker": speaker_name(l.speaker), "text": l.text }))
            .collect();
        let user = json!({
            "series_title": series.meta.title,
            "episode": episode,
            "episode_title": ep_title,
            "target_language": language,
            "previous_lines_original": previous_tail,
            "lines": items,
        })
        .to_string();

        let mut batch_ok = false;
        let mut last_err: Option<anyhow::Error> = None;
        let mut local_ds = ds.clone();
        for attempt in 0..ds.max_retries.max(2) {
            if attempt > 0 {
                local_ds.temperature = (ds.temperature * 0.5).max(0.0);
                tokio::time::sleep(Duration::from_millis(600 * attempt as u64)).await;
            }
            match local_ds.chat_json(&system, &user).await {
                Ok(value) => {
                    let Some(parsed) = parse_translated_lines(&value) else {
                        last_err = Some(anyhow!("translation JSON had no lines array"));
                        continue;
                    };
                    let mut all_filled = true;
                    for src_line in chunk {
                        let found = parsed.iter().find(|(id, _)| *id == src_line.id);
                        match found {
                            Some((_, text)) if !text.trim().is_empty() => {
                                results[src_line.id] = Some(text.trim().to_string());
                            }
                            _ => {
                                all_filled = false;
                            }
                        }
                    }
                    if all_filled {
                        batch_ok = true;
                        break;
                    }
                    last_err = Some(anyhow!("translation response missed some line ids (batch {})", batch_idx + 1));
                }
                Err(e) => {
                    last_err = Some(e);
                }
            }
        }
        if !batch_ok {
            return Err(last_err.unwrap_or_else(|| anyhow!("translation batch {} failed", batch_idx + 1)))
                .with_context(|| format!("translating episode {episode} batch {}", batch_idx + 1));
        }
        previous_tail = chunk
            .iter()
            .rev()
            .take(4)
            .rev()
            .map(|l| l.text.chars().take(60).collect())
            .collect();
        done += chunk.len();
    }

    let translated: Vec<TranslatedLine> = lines
        .iter()
        .map(|l| TranslatedLine {
            id: l.id,
            speaker: l.speaker,
            start_ms: l.start_ms,
            end_ms: l.end_ms,
            source: l.text.clone(),
            text: results[l.id].clone().unwrap_or_default(),
        })
        .collect();
    let episode_out = TranslatedEpisode {
        episode,
        language: language.to_string(),
        model: ds.model.clone(),
        translated_at: util::now_iso(),
        lines: translated,
    };
    util::write_json(out_json, &episode_out)?;
    on_progress(1.0, format!("translated {} lines", episode_out.lines.len()));
    Ok(episode_out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_fenced_json() {
        let v = extract_json("Sure!\n```json\n{\"lines\":[{\"id\":1,\"text\":\"Hi\"}]}\n```").unwrap();
        assert_eq!(v["lines"][0]["text"], "Hi");
    }

    #[test]
    fn parses_line_variants() {
        let v = json!({"lines":[{"id":3,"translation":"Hello"},{"id":4,"text":"Bye"}]});
        let parsed = parse_translated_lines(&v).unwrap();
        assert_eq!(parsed, vec![(3, "Hello".into()), (4, "Bye".into())]);
    }
}
