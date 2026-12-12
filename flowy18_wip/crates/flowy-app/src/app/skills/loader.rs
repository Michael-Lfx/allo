//! Remote shelf loading, pagination follow-ups, and background skill workers.

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use flowy_skills::{
    Card, InstallProgress, InstalledSkill, MarketError, NetTransport,
    OfficialSkill, ShelfWindow, SkillId, SkillInstaller, SkillMarket, Store,
    category_cache_reusable, trending_cache_reusable,
};
use flowy_ui as theme;
use gpui::{Window, px};

use super::controller::{Cx, ShelfCard, SkillsController, SkillsEvent};
use crate::app::runtime::background_worker::{
    self, push_stream_note as push_note,
};

const MAX_UNSCROLLABLE_FOLLOWS: u8 = 2;
const MAX_EMPTY_FOLLOWS: u8 = 2;
const MAX_LAYOUT_POLLS: u8 = 8;
const FOLLOW_THRESHOLD_PX: f32 = 320.;

pub(super) struct SkillShelf {
    cards: Vec<ShelfCard>,
    next_cursor: Option<String>,
    complete: bool,
}
pub(super) enum ShelfDelivery {
    Preview(SkillShelf),
    Done(Result<SkillShelf, MarketError>),
}
pub(super) struct FollowProbe {
    pub(super) cards: usize,
    pub(super) cap: usize,
    pub(super) viewport_height: f32,
    pub(super) max_offset: f32,
    pub(super) offset_y: f32,
    pub(super) auto_pages: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShelfKind<'a> {
    Trending,
    Category(&'a str),
    Search,
}

impl SkillsController {
    pub(super) fn touch_query(&mut self, cx: &mut Cx<'_>) {
        cx.notify();
        if cfg!(test) || !self.shelf.in_skills_section {
            return;
        }
        let epoch = self.shelf.search_generation.wrapping_add(1);
        self.shelf.search_generation = epoch;
        self.shelf.search_task = Some(cx.spawn(async move |weak, cx| {
            let dur = theme::motion::SEARCH_DEBOUNCE;
            cx.background_executor().timer(dur).await;
            let _ = weak.update(cx, |c, cx| {
                if c.shelf.search_generation == epoch
                    && c.shelf.in_skills_section
                {
                    c.refresh_shelf(cx);
                }
            });
        }));
    }
    pub(super) fn refresh_shelf(&mut self, cx: &mut Cx<'_>) {
        if cfg!(test) {
            return;
        }
        self.shelf.search_generation =
            self.shelf.search_generation.wrapping_add(1);
        self.shelf.search_task = None;
        let (query, cat, root) = self.shelf_request_params(cx);
        self.shelf.cards.clear();
        self.shelf.cursor = None;
        self.shelf.exhausted = false;
        self.shelf.auto_pages = 0;
        self.shelf.empty_follows = 0;
        self.shelf.follow_armed.set(false);
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        tracing::debug!(
            target: "flowy.skills", %query,
            category = cat.as_deref().unwrap_or(""), "refresh skill shelf"
        );
        self.watch_skill_shelf(cx, false, false, move |notes| {
            publish_skill_shelf(&root, &query, cat.as_deref(), &notes);
        });
    }
    pub(super) fn continue_shelf(&mut self, cx: &mut Cx<'_>) {
        if cfg!(test) || self.shelf.loading || !self.can_resume(cx) {
            return;
        }
        let (query, cat, root) = self.shelf_request_params(cx);
        let short = self.scroll.bounds().size.height.as_f32() > 1.
            && self.scroll.max_offset().y.as_f32() <= 1.;
        let cursor = self.shelf.cursor.clone();
        self.shelf.follow_mark = self.shelf.cards.len();
        self.watch_skill_shelf(cx, true, short, move |notes| {
            if let Some(cur) = cursor {
                let res = load_more_shelf(&root, &query, cat.as_deref(), &cur);
                push_note(&notes, ShelfDelivery::Done(res));
            } else {
                publish_skill_shelf(&root, &query, cat.as_deref(), &notes);
            }
        });
    }
    fn shelf_request_params(
        &self,
        cx: &Cx<'_>,
    ) -> (String, Option<String>, PathBuf) {
        (
            self.query.read(cx).value().trim().to_owned(),
            self.shelf.category.clone(),
            self.store_root.clone(),
        )
    }
    pub(super) fn watch_skill_shelf(
        &mut self,
        cx: &mut Cx<'_>,
        is_follow: bool,
        filling_short: bool,
        work: impl FnOnce(Arc<Mutex<VecDeque<ShelfDelivery>>>) + Send + 'static,
    ) {
        let epoch = self.shelf.generation.wrapping_add(1);
        self.shelf.generation = epoch;
        self.shelf.loading = true;
        self.shelf.unavailable = false;
        self.shelf.task = None;
        let on_batch = move |c: &mut Self, batch, cx: &mut Cx<'_>| {
            if epoch != c.shelf.generation {
                return true;
            }
            let mut done = false;
            for note in batch {
                match note {
                    ShelfDelivery::Preview(s) => {
                        c.apply_skill_shelf(s, is_follow);
                    }
                    ShelfDelivery::Done(r) => {
                        c.finish_skill_shelf(r, is_follow, filling_short);
                        done = true;
                        break;
                    }
                }
            }
            cx.notify();
            done
        };
        let fail = |_| ShelfDelivery::Done(Err(MarketError::Unavailable));
        self.shelf.task = background_worker::spawn_stream(
            self,
            cx,
            "flowy-shelf",
            work,
            fail,
            on_batch,
        );
        cx.notify();
    }
    fn finish_skill_shelf(
        &mut self,
        result: Result<SkillShelf, MarketError>,
        is_follow: bool,
        filling_short: bool,
    ) {
        self.shelf.loading = false;
        match result {
            Ok(shelf) => {
                let n = self.apply_skill_shelf(shelf, is_follow);
                if !is_follow {
                    return;
                }
                if filling_short {
                    self.shelf.auto_pages =
                        self.shelf.auto_pages.saturating_add(1);
                }
                self.shelf.empty_follows = if n > self.shelf.follow_mark {
                    0
                } else {
                    self.shelf.empty_follows.saturating_add(1)
                };
            }
            Err(error) => {
                tracing::warn!(
                    target: "flowy.skills", %error, "skill shelf refresh failed"
                );
                if self.shelf.cards.is_empty() {
                    self.shelf.cursor = None;
                    self.shelf.exhausted = true;
                    self.shelf.unavailable = true;
                } else if is_follow {
                    self.shelf.empty_follows =
                        self.shelf.empty_follows.saturating_add(1);
                }
            }
        }
    }
    fn apply_skill_shelf(&mut self, shelf: SkillShelf, merge: bool) -> usize {
        self.shelf.cards = if merge {
            merge_shelf(shelf.cards, std::mem::take(&mut self.shelf.cards))
        } else {
            shelf.cards
        };
        self.shelf.cursor = shelf.next_cursor;
        self.shelf.exhausted = shelf.complete;
        self.shelf.unavailable = false;
        self.shelf.cards.len()
    }
    fn can_resume(&self, cx: &Cx<'_>) -> bool {
        !self.shelf.cards.is_empty()
            && self.shelf.cards.len() < self.card_cap(cx)
            && !self.shelf.exhausted
            && self.shelf.empty_follows < MAX_EMPTY_FOLLOWS
    }
    fn card_cap(&self, cx: &Cx<'_>) -> usize {
        let q = self.query.read(cx).value();
        match shelf_kind(q.as_ref(), self.shelf.category.as_deref()) {
            ShelfKind::Trending => flowy_skills::TRENDING_CARD_CAP,
            ShelfKind::Category(_) => flowy_skills::CATEGORY_CARD_CAP,
            ShelfKind::Search => flowy_skills::SEARCH_CARD_CAP,
        }
    }
    fn skills_follow_ready(&self, cx: &Cx<'_>) -> bool {
        follow_ready(&FollowProbe {
            cards: self.shelf.cards.len(),
            cap: self.card_cap(cx),
            viewport_height: self.scroll.bounds().size.height.as_f32(),
            max_offset: self.scroll.max_offset().y.as_f32(),
            offset_y: self.scroll.offset().y.as_f32(),
            auto_pages: self.shelf.auto_pages,
        })
    }
    pub(super) fn on_shelf_scroll(&mut self, w: &mut Window, cx: &mut Cx<'_>) {
        if self.skills_follow_ready(cx) {
            self.continue_shelf(cx);
        } else {
            self.arm_follow(w, cx);
        }
    }
    pub(super) fn arm_follow(&self, w: &mut Window, cx: &Cx<'_>) {
        self.arm_follow_after(w, cx, MAX_LAYOUT_POLLS);
    }
    fn arm_follow_after(&self, w: &mut Window, cx: &Cx<'_>, polls: u8) {
        let idle = polls == 0
            || cfg!(test)
            || self.shelf.follow_armed.get()
            || self.shelf.loading
            || !self.can_resume(cx)
            || !self.shelf.in_skills_section;
        if idle {
            return;
        }
        let epoch = self.shelf.generation;
        self.shelf.follow_armed.set(true);
        cx.on_next_frame(w, move |c, w, cx| {
            c.shelf.follow_armed.set(false);
            let stale = c.shelf.generation != epoch
                || !c.shelf.in_skills_section
                || c.shelf.loading
                || !c.can_resume(cx);
            if stale {
                return;
            }
            if c.shelf.cursor.is_none() || c.skills_follow_ready(cx) {
                c.continue_shelf(cx);
            } else if polls > 1 {
                c.arm_follow_after(w, cx, polls - 1);
            }
        });
    }
    pub(super) fn run_catalog_job(
        &mut self,
        work: impl FnOnce(&Path) -> Result<Vec<InstalledSkill>, String>
        + Send
        + 'static,
        cx: &mut Cx<'_>,
    ) {
        let epoch = self.jobs.catalog_generation.wrapping_add(1);
        self.jobs.catalog_generation = epoch;
        let root = self.store_root.clone();
        self.jobs.catalog_task = None;
        let done = move |c: &mut Self, val, cx: &mut Cx<'_>| {
            if c.jobs.catalog_generation != epoch {
                return;
            }
            match val {
                Ok(installed) => {
                    c.installed = installed;
                    cx.emit(SkillsEvent::SyncStudioSkills);
                }
                Err(error) => tracing::warn!(
                    target: "flowy.skills", %error, "skill op failed"
                ),
            }
            cx.notify();
        };
        self.jobs.catalog_task = background_worker::spawn_one_shot(
            self,
            cx,
            "flowy-skill-cat",
            move || work(&root),
            |f| Err(f.to_string()),
            done,
        );
        cx.notify();
    }
}

pub(super) fn err_str(error: impl fmt::Display) -> String {
    error.to_string()
}
pub(super) fn open_store(root: &Path) -> Result<Store, String> {
    Store::open(&root.join("skills").join("market.sqlite3")).map_err(err_str)
}
pub(super) fn reload_installed(
    r: &Path,
) -> Result<Vec<InstalledSkill>, String> {
    flowy_skills::load_installed(r)
        .map(|c| c.skills)
        .map_err(err_str)
}
pub(super) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}
pub(super) fn run_install_worker(
    root: &Path,
    id: &SkillId,
    mut on_progress: impl FnMut(InstallProgress),
) -> Result<Vec<InstalledSkill>, String> {
    let prev = open_store(root)?
        .installed()
        .map_err(err_str)?
        .into_iter()
        .find(|r| r.id.owner_handle == id.owner_handle && r.id.slug == id.slug);
    let inst = SkillInstaller::network(PathBuf::from(root)).map_err(err_str)?;
    let out = match prev.as_ref() {
        Some(p) => inst.install_update(id, p, &mut on_progress),
        None => inst.install(id, &mut on_progress),
    }
    .map_err(err_str)?;
    if let Some(p) = prev
        && p.id.version != out.record.id.version
    {
        let old = flowy_skills::install_dir(root, &p.id);
        if flowy_core::fs::exists(&old).unwrap_or(false)
            && let Err(error) = flowy_core::fs::remove_dir_all(&old)
        {
            tracing::warn!(
                target: "flowy.skills", path = %old.display(), %error,
                "old skill dir cleanup failed"
            );
        }
    }
    reload_installed(root)
}
pub(super) fn follow_ready(p: &FollowProbe) -> bool {
    if p.cards == 0 || p.cards >= p.cap || p.viewport_height <= 1. {
        return false;
    }
    if p.max_offset <= 1. {
        return p.auto_pages < MAX_UNSCROLLABLE_FOLLOWS;
    }
    p.max_offset + p.offset_y < FOLLOW_THRESHOLD_PX
}
pub(super) fn shelf_kind<'a>(q: &str, cat: Option<&'a str>) -> ShelfKind<'a> {
    if !q.trim().is_empty() {
        ShelfKind::Search
    } else if let Some(slug) = cat.filter(|s| !s.trim().is_empty()) {
        ShelfKind::Category(slug)
    } else {
        ShelfKind::Trending
    }
}
fn publish_skill_shelf(
    root: &Path,
    query: &str,
    cat: Option<&str>,
    notes: &Arc<Mutex<VecDeque<ShelfDelivery>>>,
) {
    if let Err(err) = publish_shelf_inner(root, query, cat, notes) {
        push_note(notes, ShelfDelivery::Done(Err(err)));
    }
}
fn publish_shelf_inner(
    root: &Path,
    query: &str,
    cat: Option<&str>,
    notes: &Arc<Mutex<VecDeque<ShelfDelivery>>>,
) -> Result<(), MarketError> {
    let mut market = open_market(root)?;
    let (now, kind) = (unix_now(), shelf_kind(query, cat));
    let cached = match kind {
        ShelfKind::Search => market.cached_search(query, cat, now)?,
        ShelfKind::Category(slug) => market.cached_category(slug, now)?,
        ShelfKind::Trending => market.cached_trending(now)?,
    };
    let official = official_cards(&market);
    let reusable = cached.as_ref().is_some_and(|hit| match kind {
        ShelfKind::Search => hit.fresh,
        ShelfKind::Trending => trending_cache_reusable(hit),
        ShelfKind::Category(_) => category_cache_reusable(hit),
    });
    if reusable && let Some(hit) = cached {
        let shelf = present_shelf(kind, hit.window, &official);
        push_note(notes, ShelfDelivery::Done(Ok(shelf)));
        return Ok(());
    }
    if let Some(hit) = cached {
        let shelf = present_shelf(kind, hit.window, &official);
        push_note(notes, ShelfDelivery::Preview(shelf));
    }
    let refreshed = match kind {
        ShelfKind::Search => market.search(query, cat, now),
        ShelfKind::Category(slug) => market.refresh_category(slug, now),
        ShelfKind::Trending => market.refresh_trending(now),
    };
    let settled = match refreshed {
        Ok(window) => Ok(present_shelf(kind, window, &official)),
        Err(error)
            if matches!(kind, ShelfKind::Trending) && !official.is_empty() =>
        {
            tracing::warn!(
                target: "flowy.skills", %error,
                "trending failed; showing official"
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
    Ok(())
}
fn load_more_shelf(
    root: &Path,
    query: &str,
    cat: Option<&str>,
    cursor: &str,
) -> Result<SkillShelf, MarketError> {
    let mut market = open_market(root)?;
    let (now, kind) = (unix_now(), shelf_kind(query, cat));
    let win = match kind {
        ShelfKind::Search => market.continue_search(query, cat, cursor, now)?,
        ShelfKind::Category(s) => market.continue_category(s, cursor, now)?,
        ShelfKind::Trending => market.continue_trending(cursor, now)?,
    };
    let off = if matches!(kind, ShelfKind::Trending) {
        official_cards(&market)
    } else {
        Vec::new()
    };
    Ok(present_shelf(kind, win, &off))
}
fn open_market(root: &Path) -> Result<SkillMarket<NetTransport>, MarketError> {
    let transport = NetTransport::new().map_err(MarketError::Transport)?;
    let store = Store::open(&root.join("skills").join("market.sqlite3"))?;
    Ok(SkillMarket::new(transport, store))
}
fn official_cards(market: &SkillMarket<NetTransport>) -> Vec<ShelfCard> {
    market.official().map_or_else(
        |_| Vec::new(),
        |skills| skills.into_iter().map(ShelfCard::from_official).collect(),
    )
}
fn present_shelf(
    kind: ShelfKind<'_>,
    win: ShelfWindow,
    official: &[ShelfCard],
) -> SkillShelf {
    let remote = win.cards.into_iter().map(ShelfCard::from_remote).collect();
    let cards = match kind {
        ShelfKind::Trending => merge_shelf(official.to_vec(), remote),
        ShelfKind::Category(_) | ShelfKind::Search => remote,
    };
    SkillShelf {
        cards,
        next_cursor: win.next_cursor,
        complete: win.complete,
    }
}

impl ShelfCard {
    fn from_official(s: OfficialSkill) -> Self {
        Self {
            owner: s.id.owner_handle,
            slug: s.id.slug,
            version: s.id.version,
            title: s.title,
            summary: s.summary,
            official: true,
            ..Self::default()
        }
    }
    fn from_remote(c: Card) -> Self {
        let t = c.title.trim();
        let title = if t.is_empty() {
            let s = c.id.slug.replace('-', " ");
            if s.trim().is_empty() {
                c.id.slug.clone()
            } else {
                s
            }
        } else {
            t.to_owned()
        };
        Self {
            owner: c.id.owner_handle,
            title,
            slug: c.id.slug,
            version: c.id.version,
            summary: c.summary,
            categories: c.categories,
            downloads: c.downloads,
            installs: c.installs,
            updated_at_ms: c.updated_at_ms,
            ..Self::default()
        }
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
