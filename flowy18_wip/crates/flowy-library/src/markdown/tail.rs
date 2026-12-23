//! A visual queue only. Layout, selection and copying always see the entire
//! current run. A burst settles its older text immediately and animates at
//! most the last few graphemes, without delaying a tool switch or completion.
use flowy_ui::motion;
use gpui::HighlightStyle;
use std::{ops::Range, time::Instant};
use unicode_segmentation::UnicodeSegmentation;

const MAX_TAIL: usize = 24;
const GROUPS: u32 = 6;

#[derive(Default)]
pub(super) struct Tail {
    previous: String,
    pending: Vec<(Range<usize>, Instant)>,
}

impl Tail {
    // Mounts also happen on scroll-back, session restore and selection release.
    // Prime the run with what is already present. Only a later append can fade.
    pub(super) fn mounted(text: &str) -> Self {
        Self {
            previous: text.to_owned(),
            pending: Vec::new(),
        }
    }

    pub(super) fn update(
        &mut self,
        text: &str,
        now: Instant,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        if !text.starts_with(&self.previous) {
            // Markdown can reinterpret a whole run when a delimiter closes.
            // Never replay a replacement, even one of the same length.
            self.pending.clear();
            self.previous.clear();
            self.previous.push_str(text);
        } else if text.len() > self.previous.len() {
            let old = self.previous.len();
            self.previous.push_str(&text[old..]);
            let mut end = text.len();
            let mut added = Vec::new();
            for (start, _) in text.grapheme_indices(true).rev().take(MAX_TAIL) {
                if start < old {
                    // A combining mark or ZWJ may have extended the old tail.
                    if end > old {
                        self.pending.retain(|(range, _)| range.end <= start);
                    }
                    break;
                }
                added.push(start..end);
                end = start;
                if start == old {
                    break;
                }
            }
            // At most six groups per packet. Existing deadlines never move
            // back, even if another chunk arrives before the next frame.
            let burst = added.len() == MAX_TAIL;
            let count = u32::try_from(added.len()).unwrap_or(GROUPS);
            let step = motion::FAST_FADE / (GROUPS - 1);
            let first = self.pending.last().map_or(now, |(_, at)| *at).max(now);
            for (index, range) in (0_u32..).zip(added.into_iter().rev()) {
                let group = index * GROUPS.min(count) / count;
                let at = if burst {
                    now
                } else {
                    (first + step * group).min(now + motion::FAST_FADE)
                };
                self.pending.push((range, at));
            }
            self.pending
                .drain(..self.pending.len().saturating_sub(MAX_TAIL));
        }
        self.pending
            .retain(|(_, born)| now.duration_since(*born) < motion::FAST);
        let mut fades = Vec::with_capacity(self.pending.len());
        // Keep the entire suffix in layout and selection. Only the paint
        // changes, so revealing a group cannot shift a wrapped line.
        for batch in self.pending.chunk_by(|a, b| a.1 == b.1) {
            let (Some((first, born)), Some((last, _))) =
                (batch.first(), batch.last())
            else {
                continue;
            };
            if *born > now {
                fades.push((
                    first.start..text.len(),
                    HighlightStyle {
                        fade_out: Some(1.0),
                        ..Default::default()
                    },
                ));
                break;
            }
            let range = first.start..last.end;
            let age = now.duration_since(*born).as_secs_f32()
                / motion::FAST.as_secs_f32();
            let opacity_loss = 0.58 * (1.0 - age);
            fades.push((
                range,
                HighlightStyle {
                    fade_out: Some(opacity_loss),
                    ..Default::default()
                },
            ));
        }
        fades
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_remount_does_not_replay_old_prose() {
        let now = Instant::now();
        let mut tail = Tail::mounted("已读内容");
        assert_eq!(tail.update("已读内容", now).as_slice(), &[]);
        let text = "已读内容，新增";
        let fade = tail.update(text, now);
        assert_eq!(&text[fade[0].0.clone()], "，");
        assert_eq!(&text[fade[1].0.clone()], "新增");
        assert_eq!(fade[1].1.fade_out, Some(1.0));
    }

    #[test]
    fn streaming_fast_packets_catch_up_and_replacement_cancels_pending_text() {
        let now = Instant::now();
        let mut tail = Tail::mounted("序");
        let mut text = String::from("序");
        for chunk in ["章来了。", "下雨了。", "👩‍💻推开门", "站在门口。"]
        {
            text.push_str(chunk);
            tail.update(&text, now);
        }
        let mut previous = 0;
        for frame in 0..=5 {
            let highlights =
                tail.update(&text, now + motion::FAST_FADE / 5 * frame);
            let visible = highlights
                .iter()
                .find(|(_, style)| style.fade_out == Some(1.0))
                .map_or(text.len(), |(range, _)| range.start);
            assert!(visible >= previous && text.is_char_boundary(visible));
            previous = visible;
        }
        assert_eq!(previous, text.len());
        text.push_str("门外有人。");
        tail.update(&text, now + motion::FAST);
        assert_eq!(tail.update("替换", now + motion::FAST).as_slice(), &[]);
        assert_eq!(tail.pending.as_slice(), &[]);
    }

    #[test]
    fn streaming_fade_only_touches_new_graphemes_and_expires() {
        let now = Instant::now();
        let mut tail = Tail::default();
        let first = tail.update("你好", now);
        assert_eq!(first.len(), 2);
        assert_eq!(first[1].1.fade_out, Some(1.0));
        let later = now + motion::FAST / 2;
        let next = tail.update("你好👨‍👩‍👧‍👦", later);
        assert_eq!(next.len(), 3);
        assert!(next[0].1.fade_out < first[0].1.fade_out);
        assert_eq!(tail.update("你好👨‍👩‍👧‍👦", later + motion::FAST).len(), 0);
        assert_eq!(tail.update("再见", later).as_slice(), &[]);
        assert_eq!(tail.update("重来", later).as_slice(), &[]);
    }

    #[test]
    fn streaming_combining_and_joined_emoji_never_split_a_highlight() {
        for (before, after) in [
            ("e", "e\u{301}!"),
            ("👩", "👩‍💻!"),
            ("👍", "👍🏽!"),
            ("🇨", "🇨🇳!"),
        ] {
            let mut tail = Tail::default();
            let now = Instant::now();
            tail.update(before, now);
            let fade = tail.update(after, now);
            assert_eq!(fade.len(), 1);
            assert_eq!(&after[fade[0].0.clone()], "!");
        }
    }

    #[test]
    fn streaming_burst_has_a_bounded_visual_queue() {
        let now = Instant::now();
        let text = "春".repeat(30_000);
        let mut tail = Tail::default();
        let fade = tail.update(&text, now);
        assert_eq!(fade.len(), 1);
        assert_eq!(text[fade[0].0.clone()].chars().count(), MAX_TAIL);
        assert_eq!(tail.previous, text);
        assert_eq!(tail.update(&text, now + motion::FAST).as_slice(), &[]);
    }
}
