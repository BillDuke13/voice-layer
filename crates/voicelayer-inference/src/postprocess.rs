//! Deterministic transcript post-processing: hallucination filtering, CJK/Latin
//! boundary stitching, personal vocabulary normalization, and snippet expansion.

use voicelayer_core::{Snippet, VocabularyEntry};

const NONSPEECH_MARKERS: &[&str] = &[
    "[blank_audio]",
    "[silence]",
    "[music]",
    "(music)",
    "[applause]",
    "(applause)",
    "[inaudible]",
    "[laughter]",
    "thank you for watching.",
    "thank you for watching!",
    "thanks for watching.",
    "thanks for watching!",
];

/// Remove Whisper/ASR non-speech hallucination markers and collapse whitespace.
pub fn clean_asr_artifacts(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lowered = trimmed.to_ascii_lowercase();
    if NONSPEECH_MARKERS.contains(&lowered.as_str()) {
        return String::new();
    }

    let mut cleaned = trimmed.to_owned();
    for marker in [
        "[BLANK_AUDIO]",
        "[SILENCE]",
        "[MUSIC]",
        "(music)",
        "[APPLAUSE]",
        "[INAUDIBLE]",
    ] {
        cleaned = cleaned.replace(marker, "");
    }
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Stitch ordered transcript chunks, inserting a space across Latin boundaries
/// while keeping adjacent CJK ideographs tight.
pub fn stitch_chunks(chunks: &[&str]) -> String {
    let mut out = String::new();
    for chunk in chunks {
        let piece = clean_asr_artifacts(chunk);
        if piece.is_empty() {
            continue;
        }
        if let (Some(prev), Some(next)) = (out.chars().last(), piece.chars().next())
            && !prev.is_whitespace()
            && !next.is_whitespace()
            && !(is_cjk(prev) && is_cjk(next))
        {
            out.push(' ');
        }
        out.push_str(&piece);
    }
    out
}

/// Build an ASR initial-prompt glossary string from enabled vocabulary entries,
/// budgeted conservatively (~600 chars / ~180 tokens, highest-boost terms placed last
/// so Whisper's 224-token tail window retains the most important words).
pub fn build_initial_prompt(
    vocabulary: &[VocabularyEntry],
    app_id: Option<&str>,
) -> Option<String> {
    let mut active: Vec<&VocabularyEntry> = vocabulary
        .iter()
        .filter(|v| v.enabled && matches_scope(v.app_scope.as_deref(), app_id))
        .collect();
    if active.is_empty() {
        return None;
    }
    // Sort ascending by boost so highest-boost terms land at the tail of the prompt window.
    active.sort_by(|a, b| a.boost.total_cmp(&b.boost));

    let mut chosen = Vec::new();
    let mut char_budget = 600_usize;
    for entry in active.into_iter().rev() {
        let len = entry.term.chars().count() + 2;
        if len <= char_budget {
            chosen.push(entry.term.as_str());
            char_budget -= len;
        }
    }
    chosen.reverse();
    (!chosen.is_empty()).then(|| chosen.join(", "))
}

/// Apply personal vocabulary alias replacement and spoken snippet expansion.
pub fn postprocess_transcript(
    raw: &str,
    vocabulary: &[VocabularyEntry],
    snippets: &[Snippet],
    app_id: Option<&str>,
) -> String {
    let mut text = clean_asr_artifacts(raw);
    if text.is_empty() {
        return text;
    }

    // 1. Exact/whole-utterance or inline spoken snippet expansion.
    for snippet in snippets
        .iter()
        .filter(|s| s.enabled && !s.trigger_phrase.is_empty())
    {
        if text.eq_ignore_ascii_case(snippet.trigger_phrase.trim()) {
            return snippet.expansion.clone();
        }
        text = replace_case_insensitive_phrase(&text, &snippet.trigger_phrase, &snippet.expansion);
    }

    // 2. Personal vocabulary normalization (aliases -> canonical term).
    for entry in vocabulary
        .iter()
        .filter(|v| v.enabled && matches_scope(v.app_scope.as_deref(), app_id))
    {
        for alias in &entry.aliases {
            if !alias.is_empty() && alias != &entry.term {
                text = replace_case_insensitive_phrase(&text, alias, &entry.term);
            }
        }
    }

    text
}

fn matches_scope(scope: Option<&str>, app_id: Option<&str>) -> bool {
    match scope.map(str::trim).filter(|s| !s.is_empty()) {
        None => true,
        Some(req) => {
            app_id.is_some_and(|cur| cur.to_ascii_lowercase().contains(&req.to_ascii_lowercase()))
        }
    }
}

fn replace_case_insensitive_phrase(input: &str, needle: &str, replacement: &str) -> String {
    let needle_trimmed = needle.trim();
    if needle_trimmed.is_empty() {
        return input.to_owned();
    }
    let hay_lower = input.to_ascii_lowercase();
    let needle_lower = needle_trimmed.to_ascii_lowercase();
    if hay_lower.len() != input.len() {
        // Non-ASCII byte-length shift guard: fall back to exact replace.
        return input.replace(needle_trimmed, replacement);
    }

    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    while let Some(rel) = hay_lower[cursor..].find(&needle_lower) {
        let start = cursor + rel;
        let end = start + needle_lower.len();
        let left_ok = start == 0
            || !input[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric());
        let right_ok = end == input.len()
            || !input[end..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric());

        if left_ok && right_ok {
            out.push_str(&input[cursor..start]);
            out.push_str(replacement);
            cursor = end;
        } else {
            out.push_str(&input[cursor..end]);
            cursor = end;
        }
    }
    out.push_str(&input[cursor..]);
    out
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x303F
            | 0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xFF00..=0xFFEF
    )
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;
    use voicelayer_core::{Snippet, VocabularyEntry};

    use super::*;

    #[test]
    fn clean_and_stitch_handles_artifacts_and_cjk() {
        assert_eq!(clean_asr_artifacts("[BLANK_AUDIO]"), "");
        assert_eq!(clean_asr_artifacts("Thank you for watching!"), "");
        assert_eq!(
            stitch_chunks(&["Hello world", "[BLANK_AUDIO]", "from Rust"]),
            "Hello world from Rust"
        );
        assert_eq!(stitch_chunks(&["你好", "世界"]), "你好世界");
        assert_eq!(stitch_chunks(&["使用", "Rust", "重构"]), "使用 Rust 重构");
    }

    #[test]
    fn vocabulary_and_snippet_postprocessing_respects_boundaries() {
        let vocab = vec![VocabularyEntry {
            id: Uuid::new_v4(),
            term: "VoiceLayer".to_owned(),
            aliases: vec!["voice layer".to_owned()],
            boost: 2.0,
            app_scope: None,
            enabled: true,
            created_at_millis: 0,
        }];
        let snippets = vec![Snippet {
            id: Uuid::new_v4(),
            trigger_phrase: "insert pr template".to_owned(),
            expansion: "## Summary\n- Refactored core".to_owned(),
            description: None,
            enabled: true,
            created_at_millis: 0,
        }];

        assert_eq!(
            postprocess_transcript("We rebuilt voice layer in Rust.", &vocab, &snippets, None),
            "We rebuilt VoiceLayer in Rust."
        );
        assert_eq!(
            postprocess_transcript("Insert PR template", &vocab, &snippets, None),
            "## Summary\n- Refactored core"
        );
    }
}
