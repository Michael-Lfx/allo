//! Background market shelf loading, cache windowing, pagination follow-ups, and shelf merging.

use super::catalog::ShelfCard;
use crate::app::FlowyApp;
use crate::app::runtime::background_worker;
use flowy_ui as theme;
use gpui::{Context, Window, px};
use std::collections::{HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_UNSCROLLABLE_FOLLOWS: u8 = 2;
const MAX_EMPTY_FOLLOWS: u8 = 2;
const MAX_LAYOUT_POLLS: u8 = 8;
const FOLLOW_THRESHOLD_PX: f32 = 320.;

impl FlowyApp {
    pub(in crate::app) fn touch_skills_query(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        cx.notify();
        if cfg!(test) {
            return;
        }
        if self.section != crate::app::Section::Skills {
            return;
        }
        self.skills.search_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(theme::motion::SEARCH_DEBOUNCE)
                .await;
            let _ = weak.update(cx, |app, cx| {
                if app.section == crate::app::Section::Skills {
                    app.refresh_skills(cx);
                }
            });
        }));
    }

    pub(in crate::app) fn refresh_skills(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if cfg!(test) {
            return;
        }
        let query = self.skills.query.read(cx).value().trim().to_owned();
        let category = self.skills.category.clone();
        let root = self.store.root().to_path_buf();
        self.skills.cards.clear();
        self.skills.cursor = None;
        self.skills.exhausted = false;
        self.skills.auto_pages = 0;
        self.skills.empty_follows = 0;
        self.skills.follow_armed.set(false);
        self.skills.scroll.set_offset(gpui::point(px(0.), px(0.)));
        tracing::debug!(
            target: "flowy.skills",
            query = %query,
            category = category.as_deref().unwrap_or(""),
            "refresh skill shelf"
        );
        self.watch_skill_shelf(cx, false, false, move |notes| {
            publish_skill_shelf(&root, &query, category.as_deref(), &notes);
        });
    }

    pub(super) fn continue_skills(&mut self, cx: &mut Context<'_, Self>) {
        if cfg!(test) || self.skills.loading || !self.skills_can_resume(cx) {
            return;
        }
        let query = self.skills.query.read(cx).value().trim().to_owned();
        let category = self.skills.category.clone();
        let root = self.store.root().to_path_buf();
        let filling_short_viewport = self.skills_viewport_is_short();
        self.skills.follow_mark = self.skills.cards.len();
        if let Some(cursor) = self.skills.cursor.clone() {
            self.watch_skill_shelf(
                cx,
                true,
                filling_short_viewport,
                move |notes| {
                    let settled = load_more_skill_shelf(
                        &root,
                        &query,
                        category.as_deref(),
                        &cursor,
                    );
                    push_note(&notes, ShelfDelivery::Done(settled));
                },
            );
            return;
        }
        // The visible shelf has no next-page marker, so ask for the first
        // page again without discarding the cards already on screen.
        self.watch_skill_shelf(
            cx,
            true,
            filling_short_viewport,
            move |notes| {
                publish_skill_shelf(&root, &query, category.as_deref(), &notes);
            },
        );
    }

    pub(super) fn watch_skill_shelf(
        &mut self,
        cx: &mut Context<'_, Self>,
        is_follow: bool,
        filling_short_viewport: bool,
        work: impl FnOnce(Arc<Mutex<VecDeque<ShelfDelivery>>>) + Send + 'static,
    ) {
        self.skills.generation = self.skills.generation.wrapping_add(1);
        let generation = self.skills.generation;
        self.skills.loading = true;
        self.skills.unavailable = false;
        self.skills.task = None;
        if let Some(task) = background_worker::spawn_stream(
            self,
            cx,
            "flowy-shelf",
            work,
            |_| {
                ShelfDelivery::Done(Err(flowy_skills::MarketError::Unavailable))
            },
            move |app, batch, cx| {
                if generation != app.skills.generation {
                    return true;
                }
                let mut finished = false;
                for note in batch {
                    match note {
                        ShelfDelivery::Preview(shelf) => {
                            app.apply_skill_shelf(shelf, is_follow);
                        }
                        ShelfDelivery::Done(result) => {
                            app.finish_skill_shelf(
                                result,
                                is_follow,
                                filling_short_viewport,
                            );
                            finished = true;
                            break;
                        }
                    }
                }
                cx.notify();
                finished
            },
        ) {
            self.skills.task = Some(task);
        }
        cx.notify();
    }

    fn finish_skill_shelf(
        &mut self,
        result: Result<SkillShelf, flowy_skills::MarketError>,
        is_follow: bool,
        filling_short_viewport: bool,
    ) {
        self.skills.loading = false;
        match result {
            Ok(shelf) => {
                let applied = self.apply_skill_shelf(shelf, is_follow);
                if !is_follow {
                    return;
                }
                let grew = applied > self.skills.follow_mark;
                if filling_short_viewport {
                    self.skills.auto_pages =
                        self.skills.auto_pages.saturating_add(1);
                }
                if grew {
                    self.skills.empty_follows = 0;
                } else {
                    self.note_empty_skill_follow();
                }
            }
            Err(error) => {
                tracing::warn!(
                    target: "flowy.skills",
                    error = %error,
                    "skill shelf refresh failed"
                );
                if self.skills.cards.is_empty() {
                    self.skills.cursor = None;
                    self.skills.exhausted = true;
                    self.skills.unavailable = true;
                } else if is_follow {
                    self.note_empty_skill_follow();
                }
            }
        }
    }

    fn apply_skill_shelf(
        &mut self,
        shelf: SkillShelf,
        merge_existing: bool,
    ) -> usize {
        self.skills.cards = if merge_existing {
            merge_shelf(shelf.cards, std::mem::take(&mut self.skills.cards))
        } else {
            shelf.cards
        };
        self.skills.cursor = shelf.next_cursor;
        self.skills.exhausted = shelf.complete;
        self.skills.unavailable = false;
        self.skills.cards.len()
    }

    const fn note_empty_skill_follow(&mut self) {
        self.skills.empty_follows = self.skills.empty_follows.saturating_add(1);
    }

    /// A shelf can still grow until it is complete or repeated follows make no
    /// progress. The latter also covers an old cache without a cursor marker.
    fn skills_can_resume(&self, cx: &Context<'_, Self>) -> bool {
        if self.skills.cards.is_empty()
            || self.skills.cards.len() >= self.skills_card_cap(cx)
            || self.skills.exhausted
        {
            return false;
        }
        self.skills.empty_follows < MAX_EMPTY_FOLLOWS
    }

    fn skills_card_cap(&self, cx: &Context<'_, Self>) -> usize {
        let query = self.skills.query.read(cx).value();
        match shelf_kind(query.as_ref(), self.skills.category.as_deref()) {
            ShelfKind::Trending => flowy_skills::TRENDING_CARD_CAP,
            ShelfKind::Category(_) => flowy_skills::CATEGORY_CARD_CAP,
            ShelfKind::Search => flowy_skills::SEARCH_CARD_CAP,
        }
    }

    fn skills_viewport_is_short(&self) -> bool {
        self.skills.scroll.bounds().size.height.as_f32() > 1.
            && self.skills.scroll.max_offset().y.as_f32() <= 1.
    }

    pub(super) fn skills_follow_ready(&self, cx: &Context<'_, Self>) -> bool {
        follow_ready(&FollowProbe {
            cards: self.skills.cards.len(),
            cap: self.skills_card_cap(cx),
            viewport_height: self.skills.scroll.bounds().size.height.as_f32(),
            max_offset: self.skills.scroll.max_offset().y.as_f32(),
            offset_y: self.skills.scroll.offset().y.as_f32(),
            auto_pages: self.skills.auto_pages,
        })
    }

    pub(super) fn arm_skills_follow(
        &self,
        window: &mut Window,
        cx: &Context<'_, Self>,
    ) {
        self.arm_skills_follow_after(window, cx, MAX_LAYOUT_POLLS);
    }

    /// One check after the next layout. Repeats only until the scroll view has
    /// bounds, so an idle skills page does not schedule a frame forever.
    fn arm_skills_follow_after(
        &self,
        window: &mut Window,
        cx: &Context<'_, Self>,
        polls_left: u8,
    ) {
        if polls_left == 0
            || cfg!(test)
            || self.skills.follow_armed.get()
            || self.skills.loading
            || !self.skills_can_resume(cx)
            || self.section != crate::app::Section::Skills
        {
            return;
        }
        self.skills.follow_armed.set(true);
        cx.on_next_frame(window, move |app, window, cx| {
            app.skills.follow_armed.set(false);
            if app.section != crate::app::Section::Skills
                || app.skills.loading
                || !app.skills_can_resume(cx)
            {
                return;
            }
            // No marker means the page on screen cannot ask for the next one.
            // Recover it immediately, instead of waiting for a scroll that
            // would otherwise do nothing.
            if app.skills.cursor.is_none() || app.skills_follow_ready(cx) {
                app.continue_skills(cx);
                return;
            }
            // Scrolling updates the offset and redraws. Keep checking for a
            // few frames so the bottom is noticed after the wheel event, not
            // only when the scroll view still has no bounds.
            if polls_left > 1 {
                app.arm_skills_follow_after(window, cx, polls_left - 1);
            }
        });
    }
}

pub(super) struct SkillShelf {
    cards: Vec<ShelfCard>,
    next_cursor: Option<String>,
    complete: bool,
}

pub(super) enum ShelfDelivery {
    Preview(SkillShelf),
    Done(Result<SkillShelf, flowy_skills::MarketError>),
}

pub(super) struct FollowProbe {
    pub(super) cards: usize,
    pub(super) cap: usize,
    pub(super) viewport_height: f32,
    pub(super) max_offset: f32,
    pub(super) offset_y: f32,
    pub(super) auto_pages: u8,
}

pub(super) fn follow_ready(probe: &FollowProbe) -> bool {
    if probe.cards == 0 || probe.cards >= probe.cap {
        return false;
    }
    if probe.viewport_height <= 1. {
        return false;
    }
    if probe.max_offset <= 1. {
        return probe.auto_pages < MAX_UNSCROLLABLE_FOLLOWS;
    }
    probe.max_offset + probe.offset_y < FOLLOW_THRESHOLD_PX
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShelfKind<'a> {
    Trending,
    Category(&'a str),
    Search,
}

pub(super) fn shelf_kind<'a>(
    query: &str,
    category: Option<&'a str>,
) -> ShelfKind<'a> {
    if !query.trim().is_empty() {
        ShelfKind::Search
    } else if let Some(slug) = category.filter(|slug| !slug.trim().is_empty()) {
        ShelfKind::Category(slug)
    } else {
        ShelfKind::Trending
    }
}

fn publish_skill_shelf(
    root: &Path,
    query: &str,
    category: Option<&str>,
    notes: &Arc<Mutex<VecDeque<ShelfDelivery>>>,
) {
    let mut market = match open_market(root) {
        Ok(market) => market,
        Err(error) => {
            push_note(notes, ShelfDelivery::Done(Err(error)));
            return;
        }
    };
    let now = unix_now();
    let kind = shelf_kind(query, category);
    let cached = match cached_window(&market, kind, query, category, now) {
        Ok(cached) => cached,
        Err(error) => {
            push_note(notes, ShelfDelivery::Done(Err(error)));
            return;
        }
    };
    let official = official_cards(&market);
    if let Some(hit) = cached.as_ref().filter(|hit| cache_reusable(kind, hit)) {
        push_note(
            notes,
            ShelfDelivery::Done(Ok(present_shelf(
                kind,
                hit.window.clone(),
                &official,
            ))),
        );
        return;
    }
    if let Some(hit) = cached {
        push_note(
            notes,
            ShelfDelivery::Preview(present_shelf(kind, hit.window, &official)),
        );
    }
    let settled = match refresh_window(&mut market, kind, query, category, now)
    {
        Ok(window) => Ok(present_shelf(kind, window, &official)),
        Err(error)
            if matches!(kind, ShelfKind::Trending) && !official.is_empty() =>
        {
            tracing::warn!(
                target: "flowy.skills",
                error = %error,
                "trending shelf failed; showing official skills"
            );
            Ok(SkillShelf {
                cards: official,
                next_cursor: None,
                complete: true,
            })
        }
        Err(error) => Err(error),
    };
    push_note(notes, ShelfDelivery::Done(settled));
}

fn push_note(notes: &Arc<Mutex<VecDeque<ShelfDelivery>>>, note: ShelfDelivery) {
    background_worker::push_stream_note(notes, note);
}

fn load_more_skill_shelf(
    root: &Path,
    query: &str,
    category: Option<&str>,
    cursor: &str,
) -> Result<SkillShelf, flowy_skills::MarketError> {
    let mut market = open_market(root)?;
    let now = unix_now();
    let kind = shelf_kind(query, category);
    let window = match kind {
        ShelfKind::Search => {
            market.continue_search(query, category, cursor, now)?
        }
        ShelfKind::Category(slug) => {
            market.continue_category(slug, cursor, now)?
        }
        ShelfKind::Trending => market.continue_trending(cursor, now)?,
    };
    let official = match kind {
        ShelfKind::Trending => official_cards(&market),
        ShelfKind::Category(_) | ShelfKind::Search => Vec::new(),
    };
    Ok(present_shelf(kind, window, &official))
}

fn open_market(
    root: &Path,
) -> Result<
    flowy_skills::SkillMarket<flowy_skills::NetTransport>,
    flowy_skills::MarketError,
> {
    let transport = flowy_skills::NetTransport::new()
        .map_err(flowy_skills::MarketError::Transport)?;
    let store =
        flowy_skills::Store::open(&root.join("skills").join("market.sqlite3"))?;
    Ok(flowy_skills::SkillMarket::new(transport, store))
}

const fn cache_reusable(
    kind: ShelfKind<'_>,
    cache: &flowy_skills::CachedShelf,
) -> bool {
    match kind {
        ShelfKind::Search => cache.fresh,
        ShelfKind::Trending => flowy_skills::trending_cache_reusable(cache),
        ShelfKind::Category(_) => flowy_skills::category_cache_reusable(cache),
    }
}

fn cached_window(
    market: &flowy_skills::SkillMarket<flowy_skills::NetTransport>,
    kind: ShelfKind<'_>,
    query: &str,
    category: Option<&str>,
    now: i64,
) -> Result<Option<flowy_skills::CachedShelf>, flowy_skills::MarketError> {
    match kind {
        ShelfKind::Search => market.cached_search(query, category, now),
        ShelfKind::Category(slug) => market.cached_category(slug, now),
        ShelfKind::Trending => market.cached_trending(now),
    }
}

fn refresh_window(
    market: &mut flowy_skills::SkillMarket<flowy_skills::NetTransport>,
    kind: ShelfKind<'_>,
    query: &str,
    category: Option<&str>,
    now: i64,
) -> Result<flowy_skills::ShelfWindow, flowy_skills::MarketError> {
    match kind {
        ShelfKind::Search => market.search(query, category, now),
        ShelfKind::Category(slug) => market.refresh_category(slug, now),
        ShelfKind::Trending => market.refresh_trending(now),
    }
}

fn official_cards(
    market: &flowy_skills::SkillMarket<flowy_skills::NetTransport>,
) -> Vec<ShelfCard> {
    market.official().map_or_else(
        |_| Vec::new(),
        |skills| skills.into_iter().map(ShelfCard::from_official).collect(),
    )
}

fn present_shelf(
    kind: ShelfKind<'_>,
    window: flowy_skills::ShelfWindow,
    official: &[ShelfCard],
) -> SkillShelf {
    let next_cursor = window.next_cursor;
    let complete = window.complete;
    let remote = window
        .cards
        .into_iter()
        .map(ShelfCard::from_remote)
        .collect();
    let cards = match kind {
        ShelfKind::Trending => merge_shelf(official.to_vec(), remote),
        ShelfKind::Category(_) | ShelfKind::Search => remote,
    };
    SkillShelf {
        cards,
        next_cursor,
        complete,
    }
}

pub(super) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

impl ShelfCard {
    fn from_official(skill: flowy_skills::OfficialSkill) -> Self {
        Self {
            owner: skill.id.owner_handle,
            slug: skill.id.slug,
            version: skill.id.version,
            title: skill.title,
            summary: skill.summary,
            categories: Vec::new(),
            official: true,
            downloads: None,
            installs: None,
            updated_at_ms: None,
        }
    }

    fn from_remote(card: flowy_skills::Card) -> Self {
        Self {
            owner: card.id.owner_handle,
            title: {
                let title = card.title.trim();
                if title.is_empty() {
                    display_slug(&card.id.slug)
                } else {
                    title.to_owned()
                }
            },
            slug: card.id.slug,
            version: card.id.version,
            summary: card.summary,
            categories: card.categories,
            official: false,
            downloads: card.downloads,
            installs: card.installs,
            updated_at_ms: card.updated_at_ms,
        }
    }
}

fn display_slug(slug: &str) -> String {
    let title = slug.replace('-', " ");
    if title.trim().is_empty() {
        slug.to_owned()
    } else {
        title
    }
}

pub(super) fn merge_shelf(
    official: Vec<ShelfCard>,
    remote: Vec<ShelfCard>,
) -> Vec<ShelfCard> {
    let mut seen = HashSet::new();
    let mut cards = Vec::new();
    for card in official.into_iter().chain(remote) {
        if seen.insert(format!("{}\u{0}{}", card.owner, card.slug)) {
            cards.push(card);
        }
    }
    cards
}
