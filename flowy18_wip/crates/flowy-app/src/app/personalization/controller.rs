//! Personalization state controller (`Entity<PersonalizationController>`),
//! profile persistence, and `@knowledge` catalog projection.

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use flowy_memory::{MemoryResult, MemoryService};
use gpui::{
    App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle,
    Subscription, Window, prelude::*,
};
use gpui_kit::base::input::{InputEvent, InputState, TextareaState};

use super::local_memory_controller::{LocalMemoryController, LocalMemoryEvent};
use crate::app::state::{ActiveDialog, PendingInputQueue};
use crate::persona::{
    ABOUT_MAX, INSTRUCTIONS_MAX, KNOWLEDGE_MAX, Knowledge, NAME_MAX, Profile,
    limited, load_checked, new_knowledge_id, read_patch, save_checked,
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
#[derive(Clone, Debug)]
pub(in crate::app) enum PersonalizationEvent {
    OpenDialog(ActiveDialog),
    CloseDialog,
    KnowledgeCatalogUpdated {
        entries: Arc<[flowy_studio::KnowledgeMentionSeed]>,
        bodies: Arc<HashMap<String, String>>,
    },
    OpenMemoryManagement,
    CloseMemoryManagement,
    Notice(&'static str),
}

/// Owns Personalization ("More") tab state, local profile/knowledge fields,
/// local memory management view state, persistence, and input subscriptions.
pub(in crate::app) struct PersonalizationController {
    tab: Tab,
    memory_view_open: bool,
    local_memory: Entity<LocalMemoryController>,
    status: Option<&'static str>,
    profile_read_only: bool,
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
        memory_service: MemoryResult<MemoryService>,
        pending_inputs: PendingInputQueue,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let loaded = load_checked(&store_root);
        let profile_read_only = loaded.read_only;
        let saved = loaded.profile;
        let db_path = MemoryService::default_db_path(&store_root);
        let local_memory = {
            let pending = pending_inputs.clone();
            cx.new(|cx| {
                LocalMemoryController::new(
                    db_path,
                    memory_service,
                    pending,
                    window,
                    cx,
                )
            })
        };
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
            cx.observe(&local_memory, |_, _, cx| cx.notify()),
            cx.subscribe(
                &local_memory,
                |ctrl, _, event: &LocalMemoryEvent, cx| match event {
                    LocalMemoryEvent::OpenDialog(dialog) => {
                        cx.emit(PersonalizationEvent::OpenDialog(*dialog));
                    }
                    LocalMemoryEvent::CloseDialog => {
                        cx.emit(PersonalizationEvent::CloseDialog);
                    }
                    LocalMemoryEvent::CloseManagementPage => {
                        ctrl.memory_view_open = false;
                        cx.emit(PersonalizationEvent::CloseMemoryManagement);
                        cx.notify();
                    }
                },
            ),
        ];

        Self {
            tab: Tab::Profile,
            memory_view_open: false,
            local_memory,
            status: None,
            profile_read_only,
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
    pub(in crate::app) const fn is_memory_management_open(&self) -> bool {
        self.memory_view_open
    }
    pub(in crate::app) const fn local_memory(
        &self,
    ) -> &Entity<LocalMemoryController> {
        &self.local_memory
    }
    pub(in crate::app) fn memory_service(
        &self,
        cx: &App,
    ) -> (Option<MemoryService>, bool) {
        let local = self.local_memory.read(cx);
        (local.service.clone(), local.open_error.is_some())
    }
    pub(super) fn request_open_memory_management(cx: &mut Context<'_, Self>) {
        cx.emit(PersonalizationEvent::OpenMemoryManagement);
    }
    pub(in crate::app) fn open_memory_management(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.memory_view_open = true;
        self.local_memory
            .update(cx, LocalMemoryController::on_page_opened);
        cx.notify();
    }
    pub(in crate::app) fn close_memory_management(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.memory_view_open {
            return;
        }
        self.memory_view_open = false;
        self.local_memory
            .update(cx, LocalMemoryController::pause_background_reads);
        cx.notify();
    }
    pub(in crate::app) fn on_section_changed(
        &self,
        section: crate::app::Section,
        cx: &mut Context<'_, Self>,
    ) {
        if section != crate::app::Section::More {
            self.local_memory
                .update(cx, LocalMemoryController::pause_background_reads);
        } else if self.memory_view_open {
            self.local_memory
                .update(cx, LocalMemoryController::on_page_opened);
        }
    }
    pub(in crate::app) fn close_memory_picker(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.local_memory
            .update(cx, LocalMemoryController::close_picker);
    }
    pub(in crate::app) fn handle_memory_dialog_close_request(
        &self,
        scope: &str,
        cx: &mut Context<'_, Self>,
    ) {
        self.local_memory.update(cx, |ctrl, cx| {
            ctrl.handle_dialog_close_request(scope, cx);
        });
    }
    pub(in crate::app) fn memory_modal_restore_focus(
        &self,
        cx: &App,
    ) -> Option<FocusHandle> {
        self.local_memory.read(cx).modal_restore_focus()
    }
    pub(in crate::app) fn clear_memory_restore_focus(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.local_memory.update(cx, |ctrl, _| {
            ctrl.clear_pending_restore_focus();
        });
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
        if self.write_profile(cx).is_err() {
            cx.emit(PersonalizationEvent::Notice(
                "notice.session_storage_failed",
            ));
        }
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
        let wrote = next_nickname.is_some()
            || next_occupation.is_some()
            || next_about.is_some()
            || next_instructions.is_some();
        // Queued text lands on the next frame without firing a change event,
        // so persist the resolved values directly BEFORE mutating inputs or
        // claiming success.
        let profile = Profile {
            nickname: next_nickname
                .clone()
                .unwrap_or_else(|| self.nickname.read(cx).value().to_string()),
            occupation: next_occupation.clone().unwrap_or_else(|| {
                self.occupation.read(cx).value().to_string()
            }),
            about: next_about
                .clone()
                .unwrap_or_else(|| self.about.read(cx).value().to_string()),
            instructions: next_instructions.clone().unwrap_or_else(|| {
                self.instructions.read(cx).value().to_string()
            }),
            knowledge: self.knowledge.clone(),
        };
        if self.profile_read_only
            || save_checked(&self.store_root, &profile).is_err()
        {
            cx.emit(PersonalizationEvent::Notice(
                "notice.session_storage_failed",
            ));
            cx.notify();
            return;
        }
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
        let mut next_knowledge = self.knowledge.clone();
        next_knowledge.push(Knowledge {
            id: new_knowledge_id(),
            name,
            usage,
            body,
        });
        // Persist atomically BEFORE mutating in-memory state or publishing new IDs.
        if self
            .write_profile_with_knowledge(&next_knowledge, cx)
            .is_err()
        {
            cx.emit(PersonalizationEvent::Notice(
                "notice.session_storage_failed",
            ));
            cx.notify();
            return;
        }
        self.knowledge = next_knowledge;
        self.clear_knowledge_fields(cx);
        self.status = None;
        cx.emit(PersonalizationEvent::CloseDialog);
        self.emit_knowledge_catalog(cx);
        cx.emit(PersonalizationEvent::Notice("more.knowledge_saved"));
        cx.notify();
    }

    pub(super) fn remove_knowledge(
        &mut self,
        id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let id = id.trim();
        if id.is_empty() {
            return;
        }
        let Some(pos) = self.knowledge.iter().position(|item| item.id == id)
        else {
            return;
        };
        let mut next_knowledge = self.knowledge.clone();
        next_knowledge.remove(pos);
        if self
            .write_profile_with_knowledge(&next_knowledge, cx)
            .is_err()
        {
            cx.emit(PersonalizationEvent::Notice(
                "notice.session_storage_failed",
            ));
            cx.notify();
            return;
        }
        self.knowledge = next_knowledge;
        self.emit_knowledge_catalog(cx);
        cx.notify();
    }

    pub(in crate::app) fn knowledge_catalog_projection(
        &self,
    ) -> KnowledgeCatalog {
        project_knowledge_catalog(&self.knowledge)
    }

    /// Opens the reused Add Memory modal from a chat bubble (blank manual form when unverified).
    pub(in crate::app) fn open_memory_editor_from_chat(
        &self,
        agent: flowy_agent::AgentHandle,
        source: Option<flowy_agent::VerifiedDirectUserMessage>,
        cx: &mut Context<'_, Self>,
    ) {
        self.local_memory.update(cx, |ctrl, cx| {
            ctrl.open_from_chat_message(agent, source, cx);
        });
        cx.notify();
    }

    /// Dismisses an idle chat-originated memory editor when navigating away
    /// from Studio (`NAV-05`). Returns `true` when an editor was dismissed.
    pub(in crate::app) fn dismiss_idle_chat_source_memory_editor(
        &self,
        for_discard_confirm: bool,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        self.local_memory.update(cx, |ctrl, cx| {
            ctrl.dismiss_idle_chat_source_editor(for_discard_confirm, cx)
        })
    }

    /// Clears transient status and memory management UI state on sign-out
    /// while preserving `profile.json` and `memory.sqlite` on disk.
    pub(in crate::app) fn reset_for_sign_out(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.status = None;
        self.memory_view_open = false;
        self.local_memory
            .update(cx, LocalMemoryController::reset_for_sign_out);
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
    fn write_profile(&self, cx: &Context<'_, Self>) -> std::io::Result<()> {
        self.write_profile_with_knowledge(&self.knowledge, cx)
    }

    fn write_profile_with_knowledge(
        &self,
        knowledge: &[Knowledge],
        cx: &Context<'_, Self>,
    ) -> std::io::Result<()> {
        if self.profile_read_only {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "profile.json is read-only after incompatible or failed load",
            ));
        }
        let profile = Profile {
            nickname: self.nickname.read(cx).value().to_string(),
            occupation: self.occupation.read(cx).value().to_string(),
            about: self.about.read(cx).value().to_string(),
            instructions: self.instructions.read(cx).value().to_string(),
            knowledge: knowledge.to_vec(),
        };
        save_checked(&self.store_root, &profile)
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

/// Projects `profile.json` knowledge into `flowy-studio`'s `@knowledge`
/// mention catalog + on-demand body map keyed strictly by each entry's stable
/// persisted `id`.
///
/// Entries with missing, blank, or duplicate IDs are excluded so unpersisted
/// backfill failures or corrupt duplicates are never published.
fn project_knowledge_catalog(items: &[Knowledge]) -> KnowledgeCatalog {
    let mut id_counts: HashMap<&str, usize> =
        HashMap::with_capacity(items.len());
    for item in items {
        let id = item.id.trim();
        if !id.is_empty() {
            *id_counts.entry(id).or_insert(0) += 1;
        }
    }
    let mut seeds = Vec::with_capacity(items.len());
    let mut bodies = HashMap::with_capacity(items.len());
    for item in items {
        let name = item.name.trim();
        let entry_id = item.id.trim();
        if name.is_empty()
            || entry_id.is_empty()
            || id_counts.get(entry_id).copied().unwrap_or(0) != 1
        {
            continue;
        }
        let usage_trimmed = item.usage.trim();
        let excerpt =
            flowy_studio::KnowledgeMentionSeed::compact_excerpt(&item.body);
        bodies.insert(entry_id.to_owned(), item.body.clone());
        seeds.push(flowy_studio::KnowledgeMentionSeed {
            entry_id: entry_id.to_owned(),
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
                id: "kb-brand-mkt".into(),
                name: "Brand Style".into(),
                usage: "Marketing".into(),
                body: long_body.clone(),
            },
            Knowledge {
                id: "kb-brand-eng-a".into(),
                name: "Brand Style".into(),
                usage: "Engineering".into(),
                body: "Use strict technical precision.".into(),
            },
            Knowledge {
                id: "kb-brand-eng-b".into(),
                name: "Brand Style".into(),
                usage: "Engineering".into(),
                body: "Second engineering note.".into(),
            },
        ];
        let (seeds, bodies) = project_knowledge_catalog(&items);
        assert_eq!(seeds.len(), 3);
        assert_eq!(bodies.len(), 3);
        assert_eq!(seeds[0].entry_id, "kb-brand-mkt");
        assert_eq!(seeds[1].entry_id, "kb-brand-eng-a");
        assert_eq!(seeds[2].entry_id, "kb-brand-eng-b");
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

        // Deleting entry 0 must NOT shift or corrupt entry 1's stable entry_id.
        let (after_delete, _) = project_knowledge_catalog(&items[1..]);
        assert_eq!(after_delete.len(), 2);
        assert_eq!(after_delete[0].entry_id, seeds[1].entry_id);
        assert_eq!(after_delete[1].entry_id, seeds[2].entry_id);

        // Deleting the FIRST of two identical (name, usage) entries must NEVER
        // shift the second entry's ID to steal the deleted entry's ID.
        let (after_dup_delete, bodies_after_dup_delete) =
            project_knowledge_catalog(&items[2..]);
        assert_eq!(after_dup_delete.len(), 1);
        assert_eq!(
            after_dup_delete[0].entry_id, seeds[2].entry_id,
            "deleting duplicate-name/usage entry A must leave entry B's ID unchanged"
        );
        assert!(
            !bodies_after_dup_delete.contains_key(&seeds[1].entry_id),
            "deleted entry A's ID must be absent from live body map"
        );
    }

    #[test]
    fn knowledge_catalog_projection_skips_blank_names_and_missing_or_duplicate_ids()
     {
        let items = vec![
            Knowledge {
                id: "kb-blank-name".into(),
                name: "   ".into(),
                usage: "Ignored".into(),
                body: "Should be skipped".into(),
            },
            Knowledge {
                id: "   ".into(),
                name: "Missing ID".into(),
                usage: "Ignored".into(),
                body: "Unpersisted backfill".into(),
            },
            Knowledge {
                id: "kb-dup".into(),
                name: "Dup A".into(),
                usage: String::new(),
                body: "Ambiguous A".into(),
            },
            Knowledge {
                id: "kb-dup".into(),
                name: "Dup B".into(),
                usage: String::new(),
                body: "Ambiguous B".into(),
            },
            Knowledge {
                id: "kb-glossary".into(),
                name: "  Glossary  ".into(),
                usage: "  ".into(),
                body: "   ".into(),
            },
        ];
        let (seeds, bodies) = project_knowledge_catalog(&items);
        assert_eq!(seeds.len(), 1);
        assert_eq!(seeds[0].entry_id, "kb-glossary");
        assert_eq!(seeds[0].name, "Glossary");
        assert_eq!(seeds[0].usage, None);
        assert_eq!(bodies.get("kb-glossary").map(String::as_str), Some("   "));
    }
}
