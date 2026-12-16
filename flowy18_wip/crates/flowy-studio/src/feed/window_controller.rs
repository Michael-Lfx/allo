//! Sliding-window pagination controller and page-request events for `ChatFeed`.
//!
//! Tracks `view_instance` (bumped on session switch, deletion, or explicit reset),
//! monotonic `request_seq` (drops out-of-order `Around` or stale-view responses),
//! per-direction in-flight deduplication, and bounded turn-retention eviction.

use flowy_agent::{
    ChatHistoryAnchor, ChatHistoryDirection, ChatHistoryWindow,
    DEFAULT_HISTORY_RETAINED_MAX_TURNS, DEFAULT_HISTORY_WINDOW_MAX_BYTES,
    DEFAULT_HISTORY_WINDOW_TURNS,
};

use super::reading_anchor::QuoteReturnAnchor;

/// Direction bucket for deduplicating in-flight pagination requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryPageKind {
    Older,
    Newer,
    Around,
    Latest,
}

/// Request emitted by `ChatFeed` asking `StudioPanel` to load or reposition the
/// active session's history window.
#[derive(Clone, Debug, PartialEq)]
pub enum HistoryPageRequest {
    LoadOlder {
        anchor: ChatHistoryAnchor,
    },
    LoadNewer {
        anchor: ChatHistoryAnchor,
    },
    JumpToLatest,
    LocateQuote {
        source_message_id: String,
        return_anchor: Option<QuoteReturnAnchor>,
    },
    LocateVerification {
        report_id: String,
        artifact_path: String,
    },
    ReturnToQuoteOrigin {
        anchor: QuoteReturnAnchor,
    },
}

/// Stateful pagination coordinator owned by `StudioPanel`.
#[derive(Clone, Debug)]
pub struct HistoryWindowController {
    session_id: Option<String>,
    pub view_instance: u64,
    next_request_seq: u64,
    pub first_turn: usize,
    pub end_turn: usize,
    pub total_turns: usize,
    pub has_older: bool,
    pub has_newer: bool,
    pub oldest_anchor: Option<ChatHistoryAnchor>,
    pub newest_anchor: Option<ChatHistoryAnchor>,
    pub last_revision: Option<u64>,
    pub last_summary_revision: Option<u64>,
    in_flight_older: Option<u64>,
    in_flight_newer: Option<u64>,
    in_flight_around: Option<u64>,
    in_flight_latest: Option<u64>,
    pub error_older: bool,
    pub error_newer: bool,
    pub page_turns: usize,
    pub page_max_bytes: usize,
    pub retained_max_turns: usize,
}

impl Default for HistoryWindowController {
    fn default() -> Self {
        Self {
            session_id: None,
            view_instance: 1,
            next_request_seq: 0,
            first_turn: 0,
            end_turn: 0,
            total_turns: 0,
            has_older: false,
            has_newer: false,
            oldest_anchor: None,
            newest_anchor: None,
            last_revision: None,
            last_summary_revision: None,
            in_flight_older: None,
            in_flight_newer: None,
            in_flight_around: None,
            in_flight_latest: None,
            error_older: false,
            error_newer: false,
            page_turns: DEFAULT_HISTORY_WINDOW_TURNS,
            page_max_bytes: DEFAULT_HISTORY_WINDOW_MAX_BYTES,
            retained_max_turns: DEFAULT_HISTORY_RETAINED_MAX_TURNS,
        }
    }
}

impl HistoryWindowController {
    #[must_use]
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub const fn next_seq(&mut self) -> u64 {
        self.next_request_seq = self.next_request_seq.wrapping_add(1);
        self.next_request_seq
    }

    /// Resets pagination state whenever the active session changes, bumping
    /// `view_instance` so any stale in-flight response from `A -> B -> A` is dropped.
    pub fn ensure_session(&mut self, session_id: Option<&str>) -> bool {
        if self.session_id.as_deref() == session_id {
            return false;
        }
        self.session_id = session_id.map(str::to_owned);
        self.invalidate_view();
        self.first_turn = 0;
        self.end_turn = 0;
        self.total_turns = 0;
        self.has_older = false;
        self.has_newer = false;
        self.oldest_anchor = None;
        self.newest_anchor = None;
        self.last_revision = None;
        self.last_summary_revision = None;
        true
    }

    /// Bumps `view_instance` and clears all in-flight slots (used on deletion,
    /// sign-out, or explicit reset).
    pub const fn invalidate_view(&mut self) {
        self.view_instance = self.view_instance.wrapping_add(1);
        self.in_flight_older = None;
        self.in_flight_newer = None;
        self.in_flight_around = None;
        self.in_flight_latest = None;
        self.error_older = false;
        self.error_newer = false;
    }

    pub fn clear_for_deleted_session(&mut self, session_id: &str) {
        if self.session_id.as_deref() == Some(session_id) {
            self.session_id = None;
            self.invalidate_view();
            self.first_turn = 0;
            self.end_turn = 0;
            self.total_turns = 0;
            self.has_older = false;
            self.has_newer = false;
            self.oldest_anchor = None;
            self.newest_anchor = None;
            self.last_revision = None;
            self.last_summary_revision = None;
        }
    }

    /// Attempts to start an older-page load; returns `None` if an active older
    /// request is already in flight.
    pub const fn begin_older(&mut self) -> Option<(u64, u64)> {
        if self.in_flight_older.is_some() {
            return None;
        }
        self.error_older = false;
        let seq = self.next_seq();
        self.in_flight_older = Some(seq);
        Some((self.view_instance, seq))
    }

    pub const fn begin_newer(&mut self) -> Option<(u64, u64)> {
        if self.in_flight_newer.is_some() {
            return None;
        }
        self.error_newer = false;
        let seq = self.next_seq();
        self.in_flight_newer = Some(seq);
        Some((self.view_instance, seq))
    }

    pub const fn begin_around(&mut self) -> (u64, u64) {
        let seq = self.next_seq();
        self.in_flight_around = Some(seq);
        self.in_flight_latest = None;
        self.in_flight_older = None;
        self.in_flight_newer = None;
        (self.view_instance, seq)
    }

    pub const fn begin_latest(&mut self) -> (u64, u64) {
        let seq = self.next_seq();
        self.in_flight_latest = Some(seq);
        self.in_flight_around = None;
        self.in_flight_older = None;
        self.in_flight_newer = None;
        self.error_older = false;
        self.error_newer = false;
        (self.view_instance, seq)
    }

    /// Validates that an arriving async page response still belongs to the
    /// active session, view instance, and latest request sequence for its bucket.
    pub fn accept_response(
        &mut self,
        kind: HistoryPageKind,
        session_id: &str,
        view_instance: u64,
        request_seq: u64,
    ) -> bool {
        if self.session_id.as_deref() != Some(session_id)
            || self.view_instance != view_instance
        {
            return false;
        }
        match kind {
            HistoryPageKind::Older => {
                if self.in_flight_older == Some(request_seq) {
                    self.in_flight_older = None;
                    true
                } else {
                    false
                }
            }
            HistoryPageKind::Newer => {
                if self.in_flight_newer == Some(request_seq) {
                    self.in_flight_newer = None;
                    true
                } else {
                    false
                }
            }
            HistoryPageKind::Around => {
                if self.in_flight_around == Some(request_seq) {
                    self.in_flight_around = None;
                    true
                } else {
                    false
                }
            }
            HistoryPageKind::Latest => {
                if self.in_flight_latest == Some(request_seq) {
                    self.in_flight_latest = None;
                    true
                } else {
                    false
                }
            }
        }
    }

    pub fn mark_error(
        &mut self,
        kind: HistoryPageKind,
        view_instance: u64,
        request_seq: u64,
    ) {
        if self.view_instance != view_instance {
            return;
        }
        match kind {
            HistoryPageKind::Older => {
                if self.in_flight_older == Some(request_seq) {
                    self.in_flight_older = None;
                    self.error_older = true;
                }
            }
            HistoryPageKind::Newer => {
                if self.in_flight_newer == Some(request_seq) {
                    self.in_flight_newer = None;
                    self.error_newer = true;
                }
            }
            HistoryPageKind::Around => {
                if self.in_flight_around == Some(request_seq) {
                    self.in_flight_around = None;
                }
            }
            HistoryPageKind::Latest => {
                if self.in_flight_latest == Some(request_seq) {
                    self.in_flight_latest = None;
                    self.error_newer = true;
                }
            }
        }
    }

    pub fn record_loaded(&mut self, window: &ChatHistoryWindow) {
        self.session_id = Some(window.session_id.clone());
        self.first_turn = window.first_turn_index;
        self.end_turn = window.end_turn_index;
        self.total_turns = window.total_turns;
        self.has_older = window.has_older;
        self.has_newer = window.has_newer;
        self.oldest_anchor.clone_from(&window.oldest_anchor);
        self.newest_anchor.clone_from(&window.newest_anchor);
        self.last_revision = Some(window.revision);
        if let Some(ref summary) = window.summary {
            self.last_summary_revision = Some(summary.revision);
        }
    }

    pub const fn record_unchanged(&mut self, window: &ChatHistoryWindow) {
        self.total_turns = window.total_turns;
        self.has_older = window.has_older;
        self.has_newer = window.has_newer;
        self.last_revision = Some(window.revision);
    }

    #[must_use]
    pub const fn is_loading_older(&self) -> bool {
        self.in_flight_older.is_some()
    }

    #[must_use]
    pub const fn is_loading_newer(&self) -> bool {
        self.in_flight_newer.is_some()
    }

    /// Computes the direction to request on a live refresh without collapsing
    /// the user's current reading window or pulling them away from old history.
    #[must_use]
    pub fn desired_refresh_direction(
        &self,
        follow_bottom: bool,
        saved_anchor: Option<&ChatHistoryAnchor>,
    ) -> ChatHistoryDirection {
        if self.last_revision.is_none() {
            if !follow_bottom && let Some(anchor) = saved_anchor {
                return ChatHistoryDirection::Around(anchor.clone());
            }
            return ChatHistoryDirection::Latest;
        }
        if follow_bottom && !self.has_newer {
            return ChatHistoryDirection::Latest;
        }
        if !self.has_newer
            && self.end_turn.saturating_sub(self.first_turn)
                < self.retained_max_turns
        {
            return ChatHistoryDirection::Range {
                first_turn: self.first_turn,
                end_turn: self
                    .first_turn
                    .saturating_add(self.retained_max_turns),
            };
        }
        ChatHistoryDirection::Range {
            first_turn: self.first_turn,
            end_turn: self.end_turn,
        }
    }

    /// Computes a trimmed `[first, end)` range after merging an older or newer
    /// page so the active feed retains at most `retained_max_turns` turns while
    /// strictly keeping `anchor_turn` inside the range.
    #[must_use]
    pub fn clamp_merged_range(
        &self,
        first_turn: usize,
        end_turn: usize,
        anchor_turn: Option<usize>,
    ) -> (usize, usize) {
        let cap = self.retained_max_turns.max(1);
        let len = end_turn.saturating_sub(first_turn);
        if len <= cap {
            return (first_turn, end_turn);
        }
        let excess = len - cap;
        match anchor_turn {
            Some(anchor) if anchor >= first_turn && anchor < end_turn => {
                let dist_left = anchor - first_turn;
                let dist_right = (end_turn - 1) - anchor;
                if dist_right >= dist_left {
                    let trim_right = excess.min(dist_right);
                    let trim_left = excess - trim_right;
                    (first_turn + trim_left, end_turn - trim_right)
                } else {
                    let trim_left = excess.min(dist_left);
                    let trim_right = excess - trim_left;
                    (first_turn + trim_left, end_turn - trim_right)
                }
            }
            _ => (first_turn, first_turn + cap),
        }
    }
}
