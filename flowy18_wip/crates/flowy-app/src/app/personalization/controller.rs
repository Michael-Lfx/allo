//! Personalization state controller (`Entity<PersonalizationController>`),
//! profile persistence, and `@knowledge` catalog projection.

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::{
    App, ClipboardItem, Context, Entity, EventEmitter, Subscription, Window,
    prelude::*,
};
use gpui_kit::base::input::{InputEvent, InputState, TextareaState};

use crate::app::state::{ActiveDialog, PendingInputQueue};
use crate::persona::{
    ABOUT_MAX, INSTRUCTIONS_MAX, KNOWLEDGE_MAX, Knowledge, NAME_MAX, Profile,
    limited, load, read_patch, save,
};

const LOCAL_KNOWLEDGE_SOURCE_KIND: &str = "profile_local";

/// Projected `@knowledge` mention seeds and on-demand full body map.
pub(in crate::app) type KnowledgeCatalog = (
    Arc<[flowy_studio::KnowledgeMentionSeed]>,
    Arc<HashMap<String, String>>,
);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::app) enum Tab {
    #[default]
    Profile,
    Knowledge,
}

/// Localized field markers used by [`crate::persona::read_patch`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ImportLabels {
    pub(super) nickname: String,
    pub(super) occupation: String,
    pub(super) about: String,
    pub(super) instructions: String,
    pub(super) none: String,
}

/// Host-level side effects emitted by [`PersonalizationController`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum PersonalizationEvent {
    OpenDialog(ActiveDialog),
    CloseDialog,
    KnowledgeCatalogUpdated {
        entries: Arc<[flowy_studio::KnowledgeMentionSeed]>,
        bodies: Arc<HashMap<String, String>>,
    },
    Notice(&'static str),
}

/// Owns Personalization ("More") tab state, local profile/knowledge fields,
/// persistence, and input subscriptions.
pub(in crate::app) struct PersonalizationController {
    tab: Tab,
    status: Option<&'static str>,
    knowledge: Vec<Knowledge>,
    nickname: Entity<InputState>,
    occupation: Entity<InputState>,
    about: Entity<TextareaState>,
    instructions: Entity<TextareaState>,
    import_paste: Entity<TextareaState>,
    knowledge_name: Entity<InputState>,
    knowledge_usage: Entity<InputState>,
    knowledge_body: Entity<TextareaState>,
    store_root: PathBuf,
    pending_inputs: PendingInputQueue,
    _subscriptions: Vec<Subscription>,
}

impl fmt::Debug for PersonalizationController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PersonalizationController")
            .field("tab", &self.tab)
            .field("status", &self.status)
            .field("knowledge_len", &self.knowledge.len())
            .finish_non_exhaustive()
    }
}

impl EventEmitter<PersonalizationEvent> for PersonalizationController {}

impl PersonalizationController {
    pub(in crate::app) fn new(
        store_root: PathBuf,
        pending_inputs: PendingInputQueue,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let saved = load(&store_root);
        let nickname = cx.new(|cx| InputState::new(window, cx));
        let occupation = cx.new(|cx| InputState::new(window, cx));
        let about = cx.new(|cx| TextareaState::new(window, cx));
        let instructions = cx.new(|cx| TextareaState::new(window, cx));
        let import_paste = cx.new(|cx| TextareaState::new(window, cx));
        let knowledge_name = cx.new(|cx| InputState::new(window, cx));
        let knowledge_usage = cx.new(|cx| InputState::new(window, cx));
        let knowledge_body = cx.new(|cx| TextareaState::new(window, cx));

        nickname.update(cx, |s, cx| s.set_value(saved.nickname, window, cx));
        occupation.update(cx, |s, cx| {
            s.set_value(saved.occupation, window, cx);
        });
        about.update(cx, |s, cx| s.set_value(saved.about, window, cx));
        instructions.update(cx, |s, cx| {
            s.set_value(saved.instructions, window, cx);
        });

        let subscriptions = vec![
            cx.subscribe(&nickname, |t, _, _: &InputEvent, cx| {
                t.touch_profile(cx);
            }),
            cx.subscribe(&occupation, |t, _, _: &InputEvent, cx| {
                t.touch_profile(cx);
            }),
            cx.subscribe(&about, |t, _, _: &InputEvent, cx| {
                t.touch_profile(cx);
            }),
            cx.subscribe(&instructions, |t, _, _: &InputEvent, cx| {
                t.touch_profile(cx);
            }),
            cx.subscribe(&import_paste, |_, _, _: &InputEvent, cx| cx.notify()),
            cx.subscribe(&knowledge_name, |_, _, _: &InputEvent, cx| {
                cx.notify();
            }),
            cx.subscribe(&knowledge_usage, |_, _, _: &InputEvent, cx| {
                cx.notify();
            }),
            cx.subscribe(&knowledge_body, |_, _, _: &InputEvent, cx| {
                cx.notify();
            }),
        ];

        Self {
            tab: Tab::Profile,
            status: None,
            knowledge: saved.knowledge,
            nickname,
            occupation,
            about,
            instructions,
            import_paste,
            knowledge_name,
            knowledge_usage,
            knowledge_body,
            store_root,
            pending_inputs,
            _subscriptions: subscriptions,
        }
    }

    pub(super) const fn tab(&self) -> Tab {
        self.tab
    }
    pub(super) const fn status(&self) -> Option<&'static str> {
        self.status
    }
    pub(super) fn knowledge(&self) -> &[Knowledge] {
        &self.knowledge
    }
    pub(in crate::app) const fn nickname(&self) -> &Entity<InputState> {
        &self.nickname
    }
    pub(super) const fn occupation(&self) -> &Entity<InputState> {
        &self.occupation
    }
    pub(super) const fn about(&self) -> &Entity<TextareaState> {
        &self.about
    }
    pub(super) const fn instructions(&self) -> &Entity<TextareaState> {
        &self.instructions
    }
    pub(super) const fn import_paste(&self) -> &Entity<TextareaState> {
        &self.import_paste
    }
    pub(super) const fn knowledge_name(&self) -> &Entity<InputState> {
        &self.knowledge_name
    }
    pub(super) const fn knowledge_usage(&self) -> &Entity<InputState> {
        &self.knowledge_usage
    }
    pub(super) const fn knowledge_body(&self) -> &Entity<TextareaState> {
        &self.knowledge_body
    }

    pub(in crate::app) fn touch_profile(&self, cx: &mut Context<'_, Self>) {
        // Subscription callbacks have no `Window` to rewrite inputs; `save`
        // bounds persisted values and the knowledge modal tracks live counts.
        self.write_profile(cx);
        cx.notify();
    }
    pub(super) fn select_tab(&mut self, tab: Tab, cx: &mut Context<'_, Self>) {
        if self.tab != tab {
            self.tab = tab;
            cx.notify();
        }
    }
    /// Resets Import modal transient fields synchronously for host-driven open
    /// without emitting an open-dialog event.
    fn prepare_import_dialog(&mut self, cx: &mut Context<'_, Self>) {
        self.status = None;
        self.pending_inputs.set_textarea(&self.import_paste, "", cx);
        cx.notify();
    }
    /// Resets Add Knowledge modal transient fields synchronously for
    /// host-driven open without emitting an open-dialog event.
    pub(in crate::app) fn prepare_knowledge_dialog(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.status = None;
        self.clear_knowledge_fields(cx);
        cx.notify();
    }
    /// Clears transient modal status synchronously when the host closes an
    /// active personalization dialog (for example via backdrop or Escape).
    pub(in crate::app) fn clear_status(&mut self, cx: &mut Context<'_, Self>) {
        if self.status.take().is_some() {
            cx.notify();
        }
    }
    pub(super) fn request_open_import(&mut self, cx: &mut Context<'_, Self>) {
        self.prepare_import_dialog(cx);
        cx.emit(PersonalizationEvent::OpenDialog(ActiveDialog::Import));
    }
    pub(super) fn request_open_knowledge_dialog(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.prepare_knowledge_dialog(cx);
        cx.emit(PersonalizationEvent::OpenDialog(ActiveDialog::Knowledge));
    }
    pub(super) fn request_close_dialog(&mut self, cx: &mut Context<'_, Self>) {
        self.status = None;
        cx.emit(PersonalizationEvent::CloseDialog);
        cx.notify();
    }
    pub(super) fn copy_import_prompt(
        &mut self,
        prompt: &str,
        cx: &mut Context<'_, Self>,
    ) {
        cx.write_to_clipboard(ClipboardItem::new_string(prompt.to_owned()));
        self.status = Some("more.copied");
        cx.notify();
    }

    pub(super) fn apply_import(
        &mut self,
        labels: &ImportLabels,
        cx: &mut Context<'_, Self>,
    ) {
        let text = self.import_paste.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let patch = read_patch(
            &text,
            &labels.nickname,
            &labels.occupation,
            &labels.about,
            &labels.instructions,
            &labels.none,
        );
        let next_nickname = patch.nickname.map(|v| limited(&v, NAME_MAX));
        let next_occupation = patch.occupation.map(|v| limited(&v, NAME_MAX));
        let next_about = patch.about.map(|v| limited(&v, ABOUT_MAX));
        let next_instructions =
            patch.instructions.map(|v| limited(&v, INSTRUCTIONS_MAX));
        for (field, next) in [
            (&self.nickname, &next_nickname),
            (&self.occupation, &next_occupation),
        ] {
            if let Some(value) = next {
                self.pending_inputs.set_input(field, value.clone(), cx);
            }
        }
        for (field, next) in [
            (&self.about, &next_about),
            (&self.instructions, &next_instructions),
        ] {
            if let Some(value) = next {
                self.pending_inputs.set_textarea(field, value.clone(), cx);
            }
        }
        let wrote = next_nickname.is_some()
            || next_occupation.is_some()
            || next_about.is_some()
            || next_instructions.is_some();
        // Queued text lands on the next frame without firing a change event,
        // so persist the resolved values directly instead of stale inputs.
        let profile = Profile {
            nickname: next_nickname
                .unwrap_or_else(|| self.nickname.read(cx).value().to_string()),
            occupation: next_occupation.unwrap_or_else(|| {
                self.occupation.read(cx).value().to_string()
            }),
            about: next_about
                .unwrap_or_else(|| self.about.read(cx).value().to_string()),
            instructions: next_instructions.unwrap_or_else(|| {
                self.instructions.read(cx).value().to_string()
            }),
            knowledge: self.knowledge.clone(),
        };
        save(&self.store_root, &profile);
        self.pending_inputs.set_textarea(&self.import_paste, "", cx);
        self.status = None;
        self.tab = Tab::Profile;
        cx.emit(PersonalizationEvent::CloseDialog);
        cx.emit(PersonalizationEvent::Notice(if wrote {
            "more.import_saved"
        } else {
            "more.import_none"
        }));
        cx.notify();
    }

    pub(super) fn commit_knowledge(&mut self, cx: &mut Context<'_, Self>) {
        let name =
            limited(self.knowledge_name.read(cx).value().trim(), NAME_MAX);
        if name.is_empty() {
            return;
        }
        let usage =
            limited(self.knowledge_usage.read(cx).value().trim(), NAME_MAX);
        let body = limited(
            self.knowledge_body.read(cx).value().as_str(),
            KNOWLEDGE_MAX,
        );
        self.knowledge.push(Knowledge { name, usage, body });
        self.clear_knowledge_fields(cx);
        self.status = None;
        self.write_profile(cx);
        cx.emit(PersonalizationEvent::CloseDialog);
        self.emit_knowledge_catalog(cx);
        cx.emit(PersonalizationEvent::Notice("more.knowledge_saved"));
        cx.notify();
    }

    pub(super) fn remove_knowledge(
        &mut self,
        index: usize,
        cx: &mut Context<'_, Self>,
    ) {
        if index < self.knowledge.len() {
            self.knowledge.remove(index);
            self.write_profile(cx);
            self.emit_knowledge_catalog(cx);
            cx.notify();
        }
    }

    pub(in crate::app) fn knowledge_catalog_projection(
        &self,
    ) -> KnowledgeCatalog {
        project_knowledge_catalog(&self.knowledge)
    }

    /// Clears transient status on sign-out while preserving `profile.json`.
    pub(in crate::app) fn reset_for_sign_out(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.status = None;
        cx.notify();
    }

    /// Inserts a 4-space indent into the focused multi-line field.
    ///
    /// Returns `true` if one of the four multi-line fields holds focus (even
    /// when disabled or read-only, swallowing focus traversal), and `false`
    /// otherwise so the host falls through to `window.focus_next`.
    pub(in crate::app) fn try_insert_indent(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let focused = window.focused(cx);
        for field in [
            &self.about,
            &self.instructions,
            &self.import_paste,
            &self.knowledge_body,
        ] {
            let presentation = field.read(cx).presentation();
            if Some(presentation.focus_handle()) == focused.as_ref() {
                if presentation.is_disabled() || presentation.is_readonly() {
                    return true;
                }
                field.update(cx, |state, cx| {
                    state.insert("    ", window, cx);
                });
                cx.notify();
                return true;
            }
        }
        false
    }

    fn clear_knowledge_fields(&self, cx: &mut Context<'_, Self>) {
        self.pending_inputs.set_input(&self.knowledge_name, "", cx);
        self.pending_inputs.set_input(&self.knowledge_usage, "", cx);
        self.pending_inputs
            .set_textarea(&self.knowledge_body, "", cx);
    }
    fn emit_knowledge_catalog(&self, cx: &mut Context<'_, Self>) {
        let (entries, bodies) = self.knowledge_catalog_projection();
        cx.emit(PersonalizationEvent::KnowledgeCatalogUpdated {
            entries,
            bodies,
        });
    }
    fn write_profile(&self, cx: &Context<'_, Self>) {
        let profile = Profile {
            nickname: self.nickname.read(cx).value().to_string(),
            occupation: self.occupation.read(cx).value().to_string(),
            about: self.about.read(cx).value().to_string(),
            instructions: self.instructions.read(cx).value().to_string(),
            knowledge: self.knowledge.clone(),
        };
        save(&self.store_root, &profile);
    }
}

/// Keeps plain Enter as a line break in multi-line personalization fields even
/// though `Input`-context editors bind Enter to `SubmitComposer`.
pub(super) fn insert_line_break(
    state: &Entity<TextareaState>,
    window: &mut Window,
    cx: &mut App,
) {
    state.update(cx, |state, cx| state.insert("\n", window, cx));
}

fn fnv1a_64(parts: &[&str]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for &byte in part.as_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Projects `profile.json` knowledge into `flowy-studio`'s `@knowledge`
/// mention catalog + on-demand body map with deletion-stable IDs keyed on
/// `(name, usage, occurrence)`.
fn project_knowledge_catalog(items: &[Knowledge]) -> KnowledgeCatalog {
    let mut seen_keys: HashMap<(&str, &str), usize> = HashMap::new();
    let mut seeds = Vec::with_capacity(items.len());
    let mut bodies = HashMap::with_capacity(items.len());
    for item in items {
        let name = item.name.trim();
        if name.is_empty() {
            continue;
        }
        let usage_trimmed = item.usage.trim();
        let occurrence = seen_keys
            .entry((name, usage_trimmed))
            .and_modify(|n| *n += 1)
            .or_insert(0);
        let occ_str = occurrence.to_string();
        let hash = fnv1a_64(&[name, usage_trimmed, &occ_str]);
        let entry_id = format!("local-{hash:016x}");
        let excerpt =
            flowy_studio::KnowledgeMentionSeed::compact_excerpt(&item.body);
        if !item.body.trim().is_empty() {
            bodies.insert(entry_id.clone(), item.body.clone());
        }
        seeds.push(flowy_studio::KnowledgeMentionSeed {
            entry_id,
            source_kind: LOCAL_KNOWLEDGE_SOURCE_KIND.to_owned(),
            name: name.to_owned(),
            usage: (!usage_trimmed.is_empty())
                .then(|| usage_trimmed.to_owned()),
            excerpt,
        });
    }
    (Arc::from(seeds), Arc::new(bodies))
}

#[cfg(test)]
mod tests {
    use super::{Knowledge, project_knowledge_catalog};
    use flowy_studio::KnowledgeMentionSeed;

    #[test]
    fn knowledge_catalog_projection_is_stable_bounded_and_disambiguates_duplicates()
     {
        let long_body = "中文知识正文内容，包含换行。\n".repeat(30);
        let items = vec![
            Knowledge {
                name: "Brand Style".into(),
                usage: "Marketing".into(),
                body: long_body.clone(),
            },
            Knowledge {
                name: "Brand Style".into(),
                usage: "Engineering".into(),
                body: "Use strict technical precision.".into(),
            },
            Knowledge {
                name: "Brand Style".into(),
                usage: "Engineering".into(),
                body: "Second engineering note.".into(),
            },
        ];
        let (seeds, bodies) = project_knowledge_catalog(&items);
        assert_eq!(seeds.len(), 3);
        assert_eq!(bodies.len(), 3);
        assert_ne!(seeds[0].entry_id, seeds[1].entry_id);
        assert_ne!(seeds[1].entry_id, seeds[2].entry_id);
        assert!(
            seeds[0].excerpt.chars().count()
                <= KnowledgeMentionSeed::MAX_EXCERPT_CHARS
        );
        assert!(seeds[0].excerpt.ends_with('\u{2026}'));
        assert!(!seeds[0].excerpt.contains('\n'));
        assert_eq!(
            bodies.get(&seeds[0].entry_id).map(String::as_str),
            Some(long_body.as_str())
        );

        // Deleting entry 0 must NOT shift or corrupt entry 1's deterministic entry_id.
        let (after_delete, _) = project_knowledge_catalog(&items[1..]);
        assert_eq!(after_delete.len(), 2);
        assert_eq!(after_delete[0].entry_id, seeds[1].entry_id);
        assert_eq!(after_delete[1].entry_id, seeds[2].entry_id);
    }

    #[test]
    fn knowledge_catalog_projection_skips_blank_names_and_omits_blank_bodies() {
        let items = vec![
            Knowledge {
                name: "   ".into(),
                usage: "Ignored".into(),
                body: "Should be skipped".into(),
            },
            Knowledge {
                name: "  Glossary  ".into(),
                usage: "  ".into(),
                body: "   ".into(),
            },
        ];
        let (seeds, bodies) = project_knowledge_catalog(&items);
        assert_eq!(seeds.len(), 1);
        assert_eq!(seeds[0].name, "Glossary");
        assert_eq!(seeds[0].usage, None);
        assert!(bodies.is_empty());
    }
}
