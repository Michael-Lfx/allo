//! Episode checks that do not rewrite the file.
//!
//! Error-level issues refuse clip planning. They never refuse a save.

use std::path::{Component, Path};

use unicode_normalization::UnicodeNormalization;

use crate::duration::{SpeechRate, estimate_episode};
use crate::issue::{FormatIssue, IssueCode, IssueLevel};
use crate::screenplay::{BlockLine, EpisodeDoc};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeakerCard {
    pub id: Option<String>,
    pub name: String,
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceCard {
    pub id: Option<String>,
    pub name: String,
    pub aliases: Vec<String>,
}

#[must_use]
pub fn validate_episode(
    doc: &EpisodeDoc,
    cast: &[SpeakerCard],
    places: &[PlaceCard],
    rate: SpeechRate,
) -> Vec<FormatIssue> {
    let mut issues = doc.parse_issues.clone();
    for scene in &doc.episode.scenes {
        for block in &scene.blocks {
            for line in &block.lines {
                if let BlockLine::Cue(cue) = line
                    && let Some(issue) = speaker_issue(cue, cast)
                {
                    issues.push(issue);
                }
            }
        }
        if let Some(location) = scene.header_value("地点")
            && !location.trim().is_empty()
            && !place_known(location, places)
        {
            issues.push(FormatIssue::new(
                IssueCode::UnresolvedLocation,
                IssueLevel::Warning,
                location.trim(),
            ));
        }
    }
    if let Some(target) = doc
        .front_matter()
        .and_then(|front| front.scalar("target_duration_sec"))
        .and_then(|text| text.parse::<u32>().ok())
    {
        let estimate = estimate_episode(&doc.episode, rate);
        if estimate.speakable_units > 0
            && !overlaps_target(&estimate, f64::from(target))
        {
            issues.push(FormatIssue::new(
                IssueCode::DurationOffTarget,
                IssueLevel::Warning,
                format!(
                    "对白约 {:.1}–{:.1} 秒，目标 {target} 秒",
                    estimate.fast_seconds, estimate.slow_seconds
                ),
            ));
        }
    }
    issues
}

#[must_use]
pub fn blocks_planning(issues: &[FormatIssue]) -> bool {
    issues.iter().any(|issue| issue.level == IssueLevel::Error)
}

#[must_use]
pub fn reference_issues(
    root: &Path,
    relative_paths: &[String],
) -> Vec<FormatIssue> {
    let mut issues = Vec::new();
    for relative in relative_paths {
        let broken = safe_join(root, relative)
            .and_then(|path| flowy_core::fs::metadata(path).ok())
            .is_none();
        if broken {
            issues.push(FormatIssue::new(
                IssueCode::BrokenReference,
                IssueLevel::Error,
                relative.clone(),
            ));
        }
    }
    issues
}

fn speaker_issue(
    cue: &crate::screenplay::Cue,
    cast: &[SpeakerCard],
) -> Option<FormatIssue> {
    let spoken = folded(&cue.speaker);
    if spoken == folded("旁白") {
        return None;
    }
    let hits: Vec<&SpeakerCard> = cast
        .iter()
        .filter(|card| card_names(card).any(|name| name == spoken))
        .collect();
    match hits.as_slice() {
        [] => Some(FormatIssue::new(
            IssueCode::UnknownSpeaker,
            IssueLevel::Error,
            cue.speaker.clone(),
        )),
        [one] => speaker_id_agrees(cue, std::slice::from_ref(one)),
        many => speaker_id_agrees(cue, many),
    }
}

fn speaker_id_agrees(
    cue: &crate::screenplay::Cue,
    hits: &[&SpeakerCard],
) -> Option<FormatIssue> {
    let Some(speaker_id) = cue.speaker_id.as_deref() else {
        if hits.len() == 1 {
            return None;
        }
        return Some(FormatIssue::new(
            IssueCode::AmbiguousSpeaker,
            IssueLevel::Error,
            cue.speaker.clone(),
        ));
    };
    let matched = hits
        .iter()
        .filter(|card| card.id.as_deref() == Some(speaker_id))
        .count();
    if matched == 1 {
        None
    } else {
        Some(FormatIssue::new(
            IssueCode::AmbiguousSpeaker,
            IssueLevel::Error,
            cue.speaker.clone(),
        ))
    }
}

fn place_known(location: &str, places: &[PlaceCard]) -> bool {
    let folded_location = folded(location);
    places.iter().any(|place| {
        folded(&place.name) == folded_location
            || place
                .aliases
                .iter()
                .any(|alias| folded(alias) == folded_location)
    })
}

fn card_names(card: &SpeakerCard) -> impl Iterator<Item = String> + '_ {
    std::iter::once(folded(&card.name))
        .chain(card.aliases.iter().map(|alias| folded(alias)))
}

fn folded(raw: &str) -> String {
    let normalized: String = raw.trim().nfkc().collect();
    normalized.trim().to_string()
}

fn overlaps_target(
    estimate: &crate::duration::DurationEstimate,
    target: f64,
) -> bool {
    if target <= 0.0 {
        return true;
    }
    let low = target * 0.5;
    let high = target * 1.5;
    estimate.fast_seconds <= high && estimate.slow_seconds >= low
}

fn safe_join(root: &Path, relative: &str) -> Option<std::path::PathBuf> {
    let relative_path = Path::new(relative);
    if relative_path.is_absolute() {
        return None;
    }
    if relative_path.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::Prefix(_) | Component::RootDir
        )
    }) {
        return None;
    }
    Some(root.join(relative_path))
}
