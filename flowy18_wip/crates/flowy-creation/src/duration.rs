//! Dialogue timing.
//!
//! The program counts speakable units in cues and narration. Action paragraphs
//! stay untimed; an agent estimates those from the action itself.

use unicode_normalization::UnicodeNormalization;

use crate::front_matter::FrontValue;
use crate::screenplay::{BlockLine, Episode};

pub const DEFAULT_SLOW_CHARS_PER_SEC: f64 = 4.0;
pub const DEFAULT_FAST_CHARS_PER_SEC: f64 = 7.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpeechRate {
    pub slow_chars_per_sec: f64,
    pub fast_chars_per_sec: f64,
}

impl SpeechRate {
    #[must_use]
    pub const fn standard() -> Self {
        Self {
            slow_chars_per_sec: DEFAULT_SLOW_CHARS_PER_SEC,
            fast_chars_per_sec: DEFAULT_FAST_CHARS_PER_SEC,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DurationEstimate {
    pub speakable_units: u32,
    pub slow_chars_per_sec: f64,
    pub fast_chars_per_sec: f64,
    pub fast_seconds: f64,
    pub slow_seconds: f64,
    pub action_blocks: u32,
    pub action_timing: &'static str,
}

impl DurationEstimate {
    #[must_use]
    pub const fn dialogue_interval_seconds(self) -> (f64, f64) {
        (self.fast_seconds, self.slow_seconds)
    }
}

#[must_use]
pub fn speech_rate_from_value(value: &FrontValue) -> SpeechRate {
    match value {
        FrontValue::Map(pairs) => rate_from_pairs(pairs),
        FrontValue::Scalar(text) => rate_from_scalar(text),
        FrontValue::List(_) => SpeechRate::standard(),
    }
}

#[must_use]
pub fn speech_rate_from_front(
    front: &crate::front_matter::FrontMatter,
) -> SpeechRate {
    front
        .get("speech_rate")
        .map_or_else(SpeechRate::standard, speech_rate_from_value)
}

#[must_use]
pub fn speakable_units(utterance: &str) -> u32 {
    let normalized: String = utterance.nfkc().collect();
    let mut chars = normalized.chars().peekable();
    let mut units: u32 = 0;
    while let Some(ch) = chars.next() {
        if ch.is_ascii_alphabetic() {
            while chars.peek().is_some_and(|next| is_word_continue(*next)) {
                let _ = chars.next();
            }
            units = units.saturating_add(2);
        } else if ch.is_ascii_digit() || is_spoken_script(ch) {
            units = units.saturating_add(1);
        }
    }
    units
}

#[must_use]
pub fn estimate_episode(
    episode: &Episode,
    rate: SpeechRate,
) -> DurationEstimate {
    let mut speakable = 0u32;
    let mut action_blocks = 0u32;
    for scene in &episode.scenes {
        for block in &scene.blocks {
            let mut saw_action = false;
            for line in &block.lines {
                match line {
                    BlockLine::Cue(cue) => {
                        if let Some(utterance) = cue.utterance.as_deref() {
                            speakable = speakable
                                .saturating_add(speakable_units(utterance));
                        }
                    }
                    BlockLine::Action(_) => saw_action = true,
                    BlockLine::Directive(_) => {}
                }
            }
            if saw_action {
                action_blocks = action_blocks.saturating_add(1);
            }
        }
    }
    let units = f64::from(speakable);
    DurationEstimate {
        speakable_units: speakable,
        slow_chars_per_sec: rate.slow_chars_per_sec,
        fast_chars_per_sec: rate.fast_chars_per_sec,
        fast_seconds: units / rate.fast_chars_per_sec,
        slow_seconds: units / rate.slow_chars_per_sec,
        action_blocks,
        action_timing: "未计时",
    }
}

fn rate_from_pairs(pairs: &[(String, String)]) -> SpeechRate {
    let slow = pairs
        .iter()
        .find(|(key, _)| key == "slow")
        .and_then(|(_, value)| positive_rate(value));
    let fast = pairs
        .iter()
        .find(|(key, _)| key == "fast")
        .and_then(|(_, value)| positive_rate(value));
    ordered(slow, fast)
}

fn rate_from_scalar(text: &str) -> SpeechRate {
    let parts: Vec<&str> = text
        .split(['-', '–', '~', ','])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    match parts.as_slice() {
        [one] => {
            let Some(rate) = positive_rate(one) else {
                return SpeechRate::standard();
            };
            SpeechRate {
                slow_chars_per_sec: rate,
                fast_chars_per_sec: rate,
            }
        }
        [slow, fast, ..] => ordered(positive_rate(slow), positive_rate(fast)),
        _ => SpeechRate::standard(),
    }
}

fn ordered(slow: Option<f64>, fast: Option<f64>) -> SpeechRate {
    let Some(mut slow_rate) = slow else {
        return SpeechRate::standard();
    };
    let Some(mut fast_rate) = fast else {
        return SpeechRate::standard();
    };
    if fast_rate < slow_rate {
        std::mem::swap(&mut slow_rate, &mut fast_rate);
    }
    SpeechRate {
        slow_chars_per_sec: slow_rate,
        fast_chars_per_sec: fast_rate,
    }
}

fn positive_rate(text: &str) -> Option<f64> {
    let value = text.parse::<f64>().ok()?;
    if value.is_finite() && value > 0.0 {
        Some(value)
    } else {
        None
    }
}

const fn is_word_continue(ch: char) -> bool {
    ch.is_ascii_alphabetic() || matches!(ch, '\'' | '-')
}

const fn is_spoken_script(ch: char) -> bool {
    matches!(
        ch,
        '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{3040}'..='\u{30FF}'
            | '\u{AC00}'..='\u{D7AF}'
    )
}
