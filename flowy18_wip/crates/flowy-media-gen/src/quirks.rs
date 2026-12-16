//! Model-family parameter normalization before a request body is built.
//!
//! Fast and mini models above 720p drop to 720p. MiniMax-H3 maps high
//! resolutions to 2K and clamps duration to 4–15 seconds. Wan clamps duration
//! to 2–30 seconds.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedVideo {
    pub duration: u32,
    pub resolution: String,
}

#[must_use]
pub fn normalize_video(
    model: &str,
    duration: u32,
    resolution: &str,
) -> NormalizedVideo {
    let folded = fold(model);
    if folded.contains("minimax") || folded.contains("hailuo") {
        return NormalizedVideo {
            duration: duration.clamp(4, 15),
            resolution: minimax_resolution(resolution).to_string(),
        };
    }
    if folded.contains("wan") {
        return NormalizedVideo {
            duration: duration.clamp(2, 30),
            resolution: wan_resolution(resolution).to_string(),
        };
    }
    let mut pixels = resolution.to_string();
    if (folded.contains("fast") || folded.contains("mini"))
        && above_720p(&pixels)
    {
        pixels = "720p".to_string();
    }
    NormalizedVideo {
        duration,
        resolution: pixels,
    }
}

fn minimax_resolution(resolution: &str) -> &'static str {
    match fold(resolution).as_str() {
        "2k" | "1080p" | "1080" | "2160p" | "4k" | "high" => "2K",
        _ => "768P",
    }
}

fn wan_resolution(resolution: &str) -> &'static str {
    match fold(resolution).as_str() {
        "480p" | "480" => "480P",
        "1080p" | "1080" | "2k" | "4k" => "1080P",
        _ => "720P",
    }
}

fn above_720p(resolution: &str) -> bool {
    matches!(
        fold(resolution).as_str(),
        "1080p" | "1080" | "2k" | "4k" | "2160p" | "1440p"
    )
}

fn fold(text: &str) -> String {
    text.chars()
        .map(|ch| match ch {
            '_' | '.' | ' ' | '/' => '-',
            other => other.to_ascii_lowercase(),
        })
        .collect()
}
