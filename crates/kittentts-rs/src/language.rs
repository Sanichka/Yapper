//! Spoken-language selection, voice routing, and single-pass mixed UK/EN phonetic normalization.
//!
//! Supports explicit modes: `auto` (`Auto (UK + EN)`), `uk` (`Ukrainian`), and `en` (`English`).

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::text::strip_emotes;

pub const AUTO: &str = "auto";
pub const ENGLISH: &str = "en";
pub const UKRAINIAN: &str = "uk";

pub const UKRAINIAN_VOICES: [&str; 2] = ["uk-UA-PolinaNeural", "uk-UA-OstapNeural"];

static EN_TO_UK_LEXICON: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    [
        ("test", "тест"),
        ("multiple", "мультіпл"),
        ("sentence", "сентенс"),
        ("sentences", "сентенсес"),
        ("simple", "сімпл"),
        ("single", "сінгл"),
        ("double", "дабл"),
        ("little", "літл"),
        ("people", "піпл"),
        ("table", "тейбл"),
        ("apple", "епл"),
        ("example", "екзампл"),
        ("cool", "кул"),
        ("live", "лайв"),
        ("vibe", "вайб"),
        ("hello", "хеллоу"),
        ("hi", "хай"),
        ("hey", "хей"),
        ("dear", "дір"),
        ("everyone", "евріван"),
        ("everybody", "еврібаді"),
        ("stream", "стрім"),
        ("streamer", "стрімер"),
        ("looks", "лукс"),
        ("look", "лук"),
        ("absolutely", "абсолютлі"),
        ("amazing", "амейзінг"),
        ("awesome", "осом"),
        ("nice", "найс"),
        ("good", "гуд"),
        ("great", "грейт"),
        ("best", "бест"),
        ("love", "лав"),
        ("like", "лайк"),
        ("follow", "фоллоу"),
        ("gift", "гіфт"),
        ("rose", "роуз"),
        ("thanks", "сенкс"),
        ("thank", "сенк"),
        ("you", "ю"),
        ("your", "йор"),
        ("we", "ві"),
        ("they", "зей"),
        ("he", "хі"),
        ("she", "ші"),
        ("it", "іт"),
        ("is", "із"),
        ("are", "ар"),
        ("was", "воз"),
        ("were", "вер"),
        ("be", "бі"),
        ("can", "кен"),
        ("so", "соу"),
        ("both", "боус"),
        ("language", "ленгвідж"),
        ("languages", "ленгвіджес"),
        ("simultaneously", "сімалтейніеслі"),
        ("one", "ван"),
        ("two", "ту"),
        ("three", "срі"),
        ("four", "фор"),
        ("five", "файв"),
        ("six", "сікс"),
        ("seven", "севен"),
        ("eight", "ейт"),
        ("nine", "найн"),
        ("ten", "тен"),
        ("end", "енд"),
        ("and", "енд"),
        ("or", "ор"),
        ("the", "зе"),
        ("a", "е"),
        ("an", "ен"),
        ("to", "ту"),
        ("of", "ов"),
        ("in", "ін"),
        ("on", "он"),
        ("for", "фор"),
        ("with", "віз"),
        ("this", "зіс"),
        ("that", "зет"),
        ("what", "вот"),
        ("why", "вай"),
        ("how", "хау"),
        ("who", "ху"),
        ("when", "вен"),
        ("where", "вер"),
        ("yes", "єс"),
        ("no", "ноу"),
        ("ok", "окей"),
        ("okay", "окей"),
        ("wow", "вау"),
        ("lol", "лол"),
        ("bro", "бро"),
        ("sis", "сіс"),
        ("friend", "френд"),
        ("says", "сез"),
        ("sent", "сент"),
    ]
    .into_iter()
    .collect()
});

pub fn normalize_language(value: &str) -> &'static str {
    match value.trim().to_ascii_lowercase().as_str() {
        AUTO | "auto (uk + en)" => AUTO,
        "uk" | "ua" | "uk-ua" | "ukrainian" | "українська" => UKRAINIAN,
        _ => ENGLISH,
    }
}

/// A segment of text mapped to its language (`en` or `uk`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageSegment {
    pub language: &'static str,
    pub text: String,
}

/// Resolves `auto` to a concrete language (`en`, `uk`, or `auto` when mixed).
pub fn resolve_language(setting: &str, text: &str) -> &'static str {
    let cleaned = strip_emotes(text);
    match normalize_language(setting) {
        AUTO => {
            if is_mixed(&cleaned) {
                AUTO
            } else if has_cyrillic(&cleaned) {
                UKRAINIAN
            } else {
                ENGLISH
            }
        }
        language => language,
    }
}

pub fn is_cyrillic(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0400..=0x052F | 0x2DE0..=0x2DFF | 0xA640..=0xA69F
    )
}

pub fn has_cyrillic(text: &str) -> bool {
    text.chars().any(is_cyrillic)
}

pub fn has_latin(text: &str) -> bool {
    text.chars().any(|c| c.is_ascii_alphabetic())
}

pub fn is_mixed(text: &str) -> bool {
    let cleaned = strip_emotes(text);
    has_cyrillic(&cleaned) && has_latin(&cleaned)
}

/// Converts an English word into Ukrainian phonetic Cyrillic, preserving full
/// word endings (`-le` -> `л`, `-ce` -> `с`, `-nce` -> `нс`).
pub fn en_word_to_uk(token: &str) -> String {
    if token.is_empty() || has_cyrillic(token) {
        return token.to_string();
    }

    let chars: Vec<char> = token.chars().collect();
    let first_alpha = chars.iter().position(|c| c.is_ascii_alphabetic());
    let Some(start) = first_alpha else {
        return token.to_string();
    };
    let last_alpha = chars
        .iter()
        .rposition(|c| c.is_ascii_alphabetic())
        .unwrap_or(start);

    let prefix: String = chars[..start].iter().collect();
    let core: String = chars[start..=last_alpha].iter().collect();
    let suffix: String = chars[last_alpha + 1..].iter().collect();

    let lower = core.to_ascii_lowercase();
    if let Some(&mapped) = EN_TO_UK_LEXICON.get(lower.as_str()) {
        return format!("{prefix}{mapped}{suffix}");
    }

    let converted = en_rules_to_uk(&lower);
    format!("{prefix}{converted}{suffix}")
}

fn is_ascii_vowel(ch: char) -> bool {
    matches!(ch, 'a' | 'e' | 'i' | 'o' | 'u' | 'y')
}

fn en_rules_to_uk(word: &str) -> String {
    let mut w = word.replace('\'', "").replace('’', "");
    if w.is_empty() {
        return String::new();
    }

    // Handle multi-letter suffixes before general letter rules so `-le` and `-ce` are never truncated.
    let mut suffix_uk = String::new();
    if w.len() > 3 && w.ends_with("ence") {
        w.truncate(w.len() - 4);
        suffix_uk.push_str("енс");
    } else if w.len() > 3 && w.ends_with("ance") {
        w.truncate(w.len() - 4);
        suffix_uk.push_str("анс");
    } else if w.len() > 3 && w.ends_with("nce") {
        w.truncate(w.len() - 3);
        suffix_uk.push_str("нс");
    } else if w.len() > 3 && w.ends_with("dge") {
        w.truncate(w.len() - 3);
        suffix_uk.push_str("дж");
    } else if w.len() > 3 && w.ends_with("tion") {
        w.truncate(w.len() - 4);
        suffix_uk.push_str("шн");
    } else if w.len() > 3 && w.ends_with("sion") {
        w.truncate(w.len() - 4);
        suffix_uk.push_str("жн");
    } else if w.len() > 3 && w.ends_with("ture") {
        w.truncate(w.len() - 4);
        suffix_uk.push_str("чер");
    } else if w.len() > 3 && w.ends_with("ing") {
        w.truncate(w.len() - 3);
        suffix_uk.push_str("інг");
    } else if w.len() > 2 && w.ends_with("le") {
        let before = w.chars().nth(w.len() - 3).unwrap_or(' ');
        if !is_ascii_vowel(before) {
            // Consonant + le -> keep full `л` ending (e.g. multiple -> мультіпл, simple -> сімпл)
            w.truncate(w.len() - 2);
            suffix_uk.push('л');
        }
    } else if w.len() > 2 && w.ends_with("ce") {
        w.truncate(w.len() - 2);
        suffix_uk.push('с');
    } else if w.len() > 2 && w.ends_with("ge") {
        w.truncate(w.len() - 2);
        suffix_uk.push_str("дж");
    } else if w.len() > 2 && w.ends_with("ve") {
        w.truncate(w.len() - 2);
        suffix_uk.push('в');
    } else if w.len() > 2 && w.ends_with("se") {
        w.truncate(w.len() - 2);
        suffix_uk.push('с');
    } else if w.len() > 2
        && w.ends_with('e')
        && !w.ends_with("ee")
        && !w.ends_with("ie")
        && !w.ends_with("ue")
        && !w.ends_with("oe")
    {
        // Silent final e (after a consonant other than le/ce/ge/ve/se)
        w.pop();
    }

    let chars: Vec<char> = w.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let rest: String = chars[i..].iter().collect();
        let next = chars.get(i + 1).copied();

        if rest.starts_with("tch") {
            out.push('ч');
            i += 3;
            continue;
        }
        if rest.starts_with("sh") {
            out.push('ш');
            i += 2;
            continue;
        }
        if rest.starts_with("ch") {
            out.push('ч');
            i += 2;
            continue;
        }
        if rest.starts_with("th") {
            out.push('с');
            i += 2;
            continue;
        }
        if rest.starts_with("ph") {
            out.push('ф');
            i += 2;
            continue;
        }
        if rest.starts_with("ck") {
            out.push('к');
            i += 2;
            continue;
        }
        if rest.starts_with("qu") {
            out.push_str("кв");
            i += 2;
            continue;
        }
        if rest.starts_with("wh") {
            out.push('в');
            i += 2;
            continue;
        }
        if rest.starts_with("kn") && i == 0 {
            out.push('н');
            i += 2;
            continue;
        }
        if rest.starts_with("wr") && i == 0 {
            out.push('р');
            i += 2;
            continue;
        }
        if rest.starts_with("ee") || rest.starts_with("ea") {
            out.push('і');
            i += 2;
            continue;
        }
        if rest.starts_with("oo") {
            out.push('у');
            i += 2;
            continue;
        }
        if rest.starts_with("ou") || rest.starts_with("ow") {
            out.push_str("ау");
            i += 2;
            continue;
        }
        if rest.starts_with("ai") || rest.starts_with("ay") || rest.starts_with("ei") {
            out.push_str("ей");
            i += 2;
            continue;
        }
        if rest.starts_with("oi") || rest.starts_with("oy") {
            out.push_str("ой");
            i += 2;
            continue;
        }

        // Collapse doubled consonants
        if Some(chars[i]) == next && !is_ascii_vowel(chars[i]) {
            i += 1;
            continue;
        }

        let soft = matches!(next, Some('e' | 'i' | 'y'));
        match chars[i] {
            'a' => out.push('е'),
            'b' => out.push('б'),
            'c' if soft => out.push('с'),
            'c' => out.push('к'),
            'd' => out.push('д'),
            'e' => out.push('е'),
            'f' => out.push('ф'),
            'g' if soft => out.push_str("дж"),
            'g' => out.push('г'),
            'h' => out.push('х'),
            'i' => out.push('і'),
            'j' => out.push_str("дж"),
            'k' => out.push('к'),
            'l' if i > 0 && matches!(next, Some(c) if !is_ascii_vowel(c)) => out.push_str("ль"),
            'l' => out.push('л'),
            'm' => out.push('м'),
            'n' => out.push('н'),
            'o' => out.push('о'),
            'p' => out.push('п'),
            'q' => out.push('к'),
            'r' => out.push('р'),
            's' => out.push('с'),
            't' => out.push('т'),
            'u' => out.push('у'),
            'v' => out.push('в'),
            'w' => out.push('в'),
            'x' => out.push_str("кс"),
            'y' if i == 0 => out.push('й'),
            'y' => out.push('і'),
            'z' => out.push('з'),
            other => out.push(other),
        }
        i += 1;
    }

    out.push_str(&suffix_uk);
    out
}

/// Normalizes a mixed UK/EN sentence into a single unified Ukrainian phonetic string
/// so Ukrainian TTS engines can synthesize the full sentence in a single pass
/// without truncating English suffixes (`multiple` -> `мультіпл`, `sentence` -> `сентенс`).
pub fn normalize_mixed_for_uk(text: &str) -> String {
    let cleaned = strip_emotes(text);
    if cleaned.is_empty() {
        return String::new();
    }
    cleaned
        .split_whitespace()
        .map(en_word_to_uk)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Splits a message into contiguous segments of English and Ukrainian text.
pub fn split_by_language(text: &str) -> Vec<LanguageSegment> {
    let cleaned = strip_emotes(text);
    let text = cleaned.trim();
    if text.is_empty() {
        return Vec::new();
    }

    let mut segments: Vec<LanguageSegment> = Vec::new();
    let mut current_lang: Option<&'static str> = None;
    let mut current_words: Vec<&str> = Vec::new();

    for word in text.split_whitespace() {
        let cyr_count = word.chars().filter(|&c| is_cyrillic(c)).count();
        let lat_count = word.chars().filter(|c| c.is_ascii_alphabetic()).count();

        let word_lang = if cyr_count > 0 && lat_count > 0 {
            if cyr_count >= lat_count {
                Some(UKRAINIAN)
            } else {
                Some(ENGLISH)
            }
        } else if cyr_count > 0 {
            Some(UKRAINIAN)
        } else if lat_count > 0 {
            Some(ENGLISH)
        } else {
            None
        };

        match (current_lang, word_lang) {
            (None, Some(lang)) => {
                current_lang = Some(lang);
                current_words.push(word);
            }
            (Some(curr), Some(new_lang)) if curr != new_lang => {
                if !current_words.is_empty() {
                    segments.push(LanguageSegment {
                        language: curr,
                        text: current_words.join(" "),
                    });
                    current_words.clear();
                }
                current_lang = Some(new_lang);
                current_words.push(word);
            }
            _ => {
                current_words.push(word);
                if current_lang.is_none() && word_lang.is_some() {
                    current_lang = word_lang;
                }
            }
        }
    }

    if !current_words.is_empty() {
        let lang = current_lang.unwrap_or(ENGLISH);
        segments.push(LanguageSegment {
            language: lang,
            text: current_words.join(" "),
        });
    }

    segments
}

/// Picks Ukrainian when Cyrillic is at least as common as Latin in the text.
pub fn detect_language(text: &str) -> &'static str {
    let cleaned = strip_emotes(text);
    let mut cyrillic = 0usize;
    let mut latin = 0usize;
    for ch in cleaned.chars() {
        if is_cyrillic(ch) {
            cyrillic += 1;
        } else if ch.is_ascii_alphabetic() {
            latin += 1;
        }
    }
    if cyrillic > 0 && cyrillic >= latin {
        UKRAINIAN
    } else {
        ENGLISH
    }
}

pub fn default_voice(language: &str) -> &'static str {
    match normalize_language(language) {
        UKRAINIAN => "uk-UA-PolinaNeural",
        _ => "Bella",
    }
}

pub fn voice_for_language(language: &str, voice: &str) -> String {
    let language = normalize_language(language);
    let voice = voice.trim();
    if language == UKRAINIAN {
        if voice.starts_with("uk-UA-") {
            voice.to_string()
        } else {
            default_voice(language).to_string()
        }
    } else if voice.is_empty() || voice.starts_with("uk-UA-") {
        default_voice(language).to_string()
    } else {
        voice.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_cyrillic_as_ukrainian() {
        assert_eq!(detect_language("Привіт, як справи?"), UKRAINIAN);
        assert_eq!(detect_language("hello everyone"), ENGLISH);
        assert_eq!(detect_language("Привіт chat"), UKRAINIAN);
        assert_eq!(detect_language("hello привіт chat"), ENGLISH);
    }

    #[test]
    fn resolves_language_with_mixed_support() {
        assert_eq!(resolve_language(AUTO, "hello everyone"), ENGLISH);
        assert_eq!(resolve_language(AUTO, "Привіт, як справи?"), UKRAINIAN);
        assert_eq!(
            resolve_language(
                AUTO,
                "Hi Dear це тестування змішування language so it can be both languages simultaneously"
            ),
            AUTO
        );
        assert_eq!(
            resolve_language(AUTO, "Hi Dear це тестування змішування language"),
            AUTO
        );
        assert_eq!(resolve_language(ENGLISH, "Привіт"), ENGLISH);
        assert_eq!(resolve_language(UKRAINIAN, "Hello"), UKRAINIAN);
    }

    #[test]
    fn normalizes_mixed_uk_en_without_truncating_suffixes() {
        let normalized = normalize_mixed_for_uk("Test multiple мови в одному sentence [laugh]");
        assert_eq!(normalized, "тест мультіпл мови в одному сентенс");
        assert!(normalized.contains("мультіпл"));
        assert!(!normalized.contains("мультіп "));
        assert!(normalized.contains("сентенс"));
        assert!(!normalized.ends_with("сенті"));

        // Verify rule-based fallback on unlisted -le and -ce words
        assert_eq!(en_rules_to_uk("multiple"), "мультіпл");
        assert_eq!(en_rules_to_uk("sentence"), "сентенс");
        assert_eq!(en_rules_to_uk("silence"), "сіленс");
        assert_eq!(en_rules_to_uk("bundle"), "бундл");
    }

    #[test]
    fn splits_mixed_sentences_correctly() {
        let segs1 = split_by_language(
            "Hi Dear це тестування змішування language so it can be both languages simultaneously",
        );
        assert_eq!(segs1.len(), 3);
        assert_eq!(segs1[0].language, ENGLISH);
        assert_eq!(segs1[0].text, "Hi Dear");
        assert_eq!(segs1[1].language, UKRAINIAN);
        assert_eq!(segs1[1].text, "це тестування змішування");
        assert_eq!(segs1[2].language, ENGLISH);
        assert_eq!(
            segs1[2].text,
            "language so it can be both languages simultaneously"
        );

        let segs2 = split_by_language("Hi Dear це тестування змішування language");
        assert_eq!(segs2.len(), 3);
        assert_eq!(segs2[0].language, ENGLISH);
        assert_eq!(segs2[0].text, "Hi Dear");
        assert_eq!(segs2[1].language, UKRAINIAN);
        assert_eq!(segs2[1].text, "це тестування змішування");
        assert_eq!(segs2[2].language, ENGLISH);
        assert_eq!(segs2[2].text, "language");
    }

    #[test]
    fn normalizes_language_names() {
        assert_eq!(normalize_language("UA"), UKRAINIAN);
        assert_eq!(normalize_language("ukrainian"), UKRAINIAN);
        assert_eq!(normalize_language("auto"), AUTO);
        assert_eq!(normalize_language("de"), ENGLISH);
    }

    #[test]
    fn routes_voices_to_matching_language() {
        assert_eq!(voice_for_language(UKRAINIAN, "Bella"), "uk-UA-PolinaNeural");
        assert_eq!(
            voice_for_language(UKRAINIAN, "uk-UA-OstapNeural"),
            "uk-UA-OstapNeural"
        );
        assert_eq!(voice_for_language(ENGLISH, "uk-UA-OstapNeural"), "Bella");
        assert_eq!(voice_for_language(ENGLISH, "Luna"), "Luna");
    }
}
