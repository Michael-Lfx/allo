//! Skills marketplace and library controller (`Entity<SkillsController>`).

use super::loader::{
    err_str, open_store, reload_installed, run_install_worker, unix_now,
};
use crate::app::Section;
use crate::app::runtime::background_worker::{
    self, push_stream_note as push_note,
};
use crate::app::state::{ActiveDialog, PendingInputQueue};
use flowy_skills::{
    InstallOrigin, InstallProgress, InstalledSkill, SkillId, SkillInstaller,
    Store,
};
use flowy_studio::SkillChip;
use gpui::{
    Context, Entity, EventEmitter, ScrollHandle, SharedString, Subscription,
    Task, Window, prelude::*,
};
use gpui_kit::base::input::{InputEvent, InputState};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

pub(super) type Cx<'a> = Context<'a, SkillsController>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum MySkillsTab {
    #[default]
    Installed,
    Saved,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ShelfCard {
    pub(super) owner: String,
    pub(super) slug: String,
    pub(super) version: String,
    pub(super) title: String,
    pub(super) summary: String,
    pub(super) categories: Vec<String>,
    pub(super) official: bool,
    pub(super) downloads: Option<u64>,
    pub(super) installs: Option<u64>,
    pub(super) updated_at_ms: Option<i64>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum InstallPhase {
    Downloading,
    Installing,
    Failed(String),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InstallUi {
    pub(super) key: String,
    pub(super) phase: InstallPhase,
}
/// Host-level side effects emitted by [`SkillsController`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum SkillsEvent {
    OpenDialog(ActiveDialog),
    CloseDialog,
    OpenSection(Section),
    ToggleCreateMenu,
    TryInstalledSkill(String),
    FillPromptKey(&'static str),
    ToggleSaved(String),
    RemoveSaved(String),
    SyncStudioSkills,
    Notice(&'static str),
}
enum InstallNote {
    Progress(InstallProgress),
    Done(Result<Vec<InstalledSkill>, String>),
}
#[derive(Default)]
pub(super) struct ShelfState {
    pub(super) category: Option<String>,
    pub(super) cards: Vec<ShelfCard>,
    pub(super) cursor: Option<String>,
    pub(super) loading: bool,
    pub(super) unavailable: bool,
    pub(super) exhausted: bool,
    pub(super) generation: u64,
    pub(super) search_generation: u64,
    pub(super) in_skills_section: bool,
    pub(super) task: Option<Task<()>>,
    pub(super) search_task: Option<Task<()>>,
    pub(super) auto_pages: u8,
    pub(super) follow_armed: Cell<bool>,
    pub(super) empty_follows: u8,
    pub(super) follow_mark: usize,
}
#[derive(Default)]
pub(super) struct JobsState {
    pub(super) importing: bool,
    pub(super) import_error: Option<&'static str>,
    pub(super) install: Option<InstallUi>,
    pub(super) install_task: Option<Task<()>>,
    pub(super) catalog_task: Option<Task<()>>,
    pub(super) import_task: Option<Task<()>>,
    pub(super) catalog_generation: u64,
    pub(super) install_generation: u64,
    pub(super) import_generation: u64,
}
/// Owns Skills Market, My Skills, install/import jobs, and search inputs.
pub(in crate::app) struct SkillsController {
    pub(super) create_menu: bool,
    pub(super) query: Entity<InputState>,
    pub(super) scroll: ScrollHandle,
    pub(super) shelf: ShelfState,
    pub(super) opened: Option<ShelfCard>,
    pub(super) installed: Vec<InstalledSkill>,
    pub(super) mine_query: Entity<InputState>,
    pub(super) mine_tab: MySkillsTab,
    pub(super) mine_selected: Option<(String, String)>,
    pub(super) jobs: JobsState,
    pub(super) script_confirm: Option<SkillId>,
    pub(super) store_root: PathBuf,
    pending_inputs: PendingInputQueue,
    _subscriptions: Vec<Subscription>,
}

impl fmt::Debug for SkillsController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SkillsController")
            .field("installed", &self.installed.len())
            .finish_non_exhaustive()
    }
}
impl EventEmitter<SkillsEvent> for SkillsController {}

impl SkillsController {
    pub(in crate::app) fn new(
        store_root: PathBuf,
        installed: Vec<InstalledSkill>,
        pending_inputs: PendingInputQueue,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx));
        let mine_query = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = vec![
            cx.subscribe(&query, |s, _, _: &InputEvent, cx| s.touch_query(cx)),
            cx.subscribe(&mine_query, |_, _, _: &InputEvent, cx| cx.notify()),
        ];
        Self {
            create_menu: false,
            query,
            scroll: ScrollHandle::new(),
            shelf: ShelfState::default(),
            opened: None,
            installed,
            mine_query,
            mine_tab: MySkillsTab::default(),
            mine_selected: None,
            jobs: JobsState::default(),
            script_confirm: None,
            store_root,
            pending_inputs,
            _subscriptions: subscriptions,
        }
    }
    pub(in crate::app) const fn create_menu(&self) -> bool {
        self.create_menu
    }
    pub(in crate::app) fn installed(&self) -> &[InstalledSkill] {
        &self.installed
    }
    pub(in crate::app) fn studio_skill_chips(&self) -> Vec<SkillChip> {
        installed_skill_chips(&self.installed)
    }
    pub(super) fn installed_skill_for(
        &self,
        owner: &str,
        slug: &str,
    ) -> Option<&InstalledSkill> {
        self.installed
            .iter()
            .find(|s| s.id.owner_handle == owner && s.id.slug == slug)
    }
    pub(super) fn selected_mine_skill(&self) -> Option<&InstalledSkill> {
        let (o, s) = self.mine_selected.as_ref()?;
        self.installed_skill_for(o, s)
            .filter(|skill| skill.origin != InstallOrigin::Official)
    }
    pub(super) fn is_install_busy(&self) -> bool {
        let on = |u: &InstallUi| !matches!(u.phase, InstallPhase::Failed(_));
        self.jobs.install.as_ref().is_some_and(on)
    }
    pub(super) fn install_phase_for(&self, key: &str) -> Option<&InstallPhase> {
        self.jobs
            .install
            .as_ref()
            .filter(|u| u.key == key)
            .map(|u| &u.phase)
    }
    /// Fail-closed: returns `false` and emits nothing when not user-invocable.
    pub(super) fn try_installed_skill(
        s: &InstalledSkill,
        cx: &mut Cx<'_>,
    ) -> bool {
        if !s.user_invocable {
            return false;
        }
        let id = format!("{}/{}", s.id.owner_handle, s.id.slug);
        cx.emit(SkillsEvent::TryInstalledSkill(id));
        true
    }
    /// Replaces catalog from Studio without re-emitting `SyncStudioSkills`.
    pub(in crate::app) fn set_installed_catalog(
        &mut self,
        installed: Vec<InstalledSkill>,
        cx: &mut Context<'_, Self>,
    ) {
        self.installed = installed;
        cx.notify();
    }
    /// Tracks `Section::Skills` residency (refresh on enter, cancel on leave).
    pub(in crate::app) fn on_section_changed(
        &mut self,
        section: Section,
        cx: &mut Context<'_, Self>,
    ) {
        self.shelf.in_skills_section = section == Section::Skills;
        if self.shelf.in_skills_section {
            self.refresh_shelf(cx);
        } else {
            self.shelf.search_generation =
                self.shelf.search_generation.wrapping_add(1);
            self.shelf.search_task = None;
            self.shelf.follow_armed.set(false);
        }
    }
    pub(in crate::app) fn set_create_menu(
        &mut self,
        open: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.create_menu = open;
        cx.notify();
    }
    pub(in crate::app) fn close_create_menu(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let was = std::mem::replace(&mut self.create_menu, false);
        if was {
            cx.notify();
        }
        was
    }
    pub(in crate::app) fn clear_script_confirm(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.script_confirm.take().is_some() {
            cx.notify();
        }
    }
    /// Cancels in-flight tasks and resets transient state on sign-out.
    pub(in crate::app) fn reset_for_sign_out(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.shelf = ShelfState {
            generation: self.shelf.generation.wrapping_add(1),
            search_generation: self.shelf.search_generation.wrapping_add(1),
            ..ShelfState::default()
        };
        self.jobs = JobsState {
            catalog_generation: self.jobs.catalog_generation.wrapping_add(1),
            install_generation: self.jobs.install_generation.wrapping_add(1),
            import_generation: self.jobs.import_generation.wrapping_add(1),
            ..JobsState::default()
        };
        self.create_menu = false;
        self.opened = None;
        self.mine_tab = MySkillsTab::Installed;
        self.mine_selected = None;
        self.script_confirm = None;
        self.pending_inputs.set_input(&self.query, "", cx);
        self.pending_inputs.set_input(&self.mine_query, "", cx);
        cx.notify();
    }
    fn begin_import(&mut self) -> u64 {
        let epoch = self.jobs.import_generation.wrapping_add(1);
        self.jobs.import_generation = epoch;
        self.jobs.importing = true;
        self.jobs.import_error = None;
        self.jobs.import_task = None;
        epoch
    }
    pub(super) fn prompt_import_skill(
        &mut self,
        p: SharedString,
        cx: &mut Cx<'_>,
    ) {
        self.create_menu = false;
        if self.jobs.importing {
            cx.notify();
            return;
        }
        let epoch = self.begin_import();
        cx.notify();
        let selected = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some(p),
        });
        self.jobs.import_task = Some(cx.spawn(async move |weak, cx| {
            let picked = selected.await;
            let _ = weak.update(cx, |c, cx| {
                if c.jobs.import_generation != epoch {
                    return;
                }
                match picked {
                    Ok(Ok(Some(mut ps))) => {
                        if let Some(path) = ps.pop() {
                            c.import_skill_path(path, cx);
                            return;
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => {
                        c.jobs.import_error = Some("skills.import_failed");
                    }
                }
                c.jobs.importing = false;
                cx.notify();
            });
        }));
    }
    pub(super) fn import_skill_path(&mut self, src: PathBuf, cx: &mut Cx<'_>) {
        let (epoch, root) = (self.begin_import(), self.store_root.clone());
        let done = move |c: &mut Self, res, cx: &mut Cx<'_>| {
            if c.jobs.import_generation != epoch {
                return;
            }
            c.jobs.importing = false;
            match res {
                Ok((skill, id)) => {
                    c.jobs.import_error = None;
                    c.installed.retain(|s| s.id != id);
                    c.installed.push(skill);
                    c.mine_tab = MySkillsTab::Installed;
                    c.mine_selected = Some((id.owner_handle, id.slug));
                    cx.emit(SkillsEvent::SyncStudioSkills);
                    cx.emit(SkillsEvent::OpenSection(Section::MySkills));
                }
                Err(error) => {
                    tracing::warn!(
                        target: "flowy.skills", %error, "import failed"
                    );
                    c.jobs.import_error = Some("skills.import_failed");
                }
            }
            cx.notify();
        };
        self.jobs.import_task = background_worker::spawn_one_shot(
            self,
            cx,
            "flowy-skill-imp",
            move || {
                flowy_skills::import_local_skill(&root, &src)
                    .map(|o| (o.skill, o.record.id))
                    .map_err(err_str)
            },
            |f| Err(f.to_string()),
            done,
        );
        cx.notify();
    }
    fn run_store_job(
        &mut self,
        work: impl FnOnce(&Path, &Store) -> Result<(), String> + Send + 'static,
        cx: &mut Cx<'_>,
    ) {
        let job = move |r: &Path| {
            work(r, &open_store(r)?)?;
            reload_installed(r)
        };
        self.run_catalog_job(job, cx);
    }
    pub(super) fn set_auto_invoke(
        &mut self,
        id: SkillId,
        on: bool,
        cx: &mut Cx<'_>,
    ) {
        let ok = |s: &InstalledSkill| !(on && s.disable_model_invocation);
        if self.installed.iter().find(|s| s.id == id).is_some_and(ok) {
            self.run_store_job(
                move |_, s| s.set_auto_invoke(&id, on).map_err(err_str),
                cx,
            );
        }
    }
    pub(super) fn set_scripts_enabled(
        &mut self,
        id: SkillId,
        on: bool,
        cx: &mut Cx<'_>,
    ) {
        if self.installed.iter().any(|s| s.id == id) {
            self.run_store_job(
                move |_, s| s.set_scripts_enabled(&id, on).map_err(err_str),
                cx,
            );
        }
    }
    pub(super) fn uninstall_skill(&mut self, id: SkillId, cx: &mut Cx<'_>) {
        let ok = |s: &InstalledSkill| s.origin != InstallOrigin::Official;
        if !self.installed.iter().find(|s| s.id == id).is_some_and(ok) {
            return;
        }
        let job = move |r: &Path, store: &Store| {
            let rec = store
                .installed()
                .map_err(err_str)?
                .into_iter()
                .find(|x| x.id == id)
                .ok_or_else(|| {
                    "installed skill record is missing".to_owned()
                })?;
            let inst = SkillInstaller::network(r).map_err(err_str)?;
            inst.remove(&rec).map_err(err_str)
        };
        self.run_store_job(job, cx);
    }
    pub(super) fn check_skill_updates(&mut self, cx: &mut Cx<'_>) {
        let job = move |r: &Path, store: &Store| {
            let inst = SkillInstaller::network(r).map_err(err_str)?;
            for rec in store.installed().map_err(err_str)? {
                if rec.origin == InstallOrigin::Community
                    && let Ok(chk) = inst.check_update(&rec)
                {
                    let lat = chk.available.then_some(chk.latest.version);
                    let _ = store.set_latest_version(
                        &rec.id,
                        lat.as_deref(),
                        unix_now(),
                    );
                }
            }
            Ok(())
        };
        self.run_store_job(job, cx);
    }
    pub(super) fn install_shelf_skill(
        &mut self,
        owner: &str,
        slug: &str,
        ver: &str,
        saved_key: &str,
        cx: &mut Cx<'_>,
    ) {
        let Ok(id) = flowy_skills::parse_skill_id(owner, slug, ver) else {
            return;
        };
        if self.is_install_busy() {
            return;
        }
        let epoch = self.jobs.install_generation.wrapping_add(1);
        self.jobs.install_generation = epoch;
        let (key, root) = (saved_key.to_owned(), self.store_root.clone());
        let phase = InstallPhase::Downloading;
        self.jobs.install = Some(InstallUi {
            key: key.clone(),
            phase,
        });
        self.jobs.install_task = None;
        self.jobs.install_task = background_worker::spawn_stream(
            self,
            cx,
            "flowy-skill-ins",
            move |notes| {
                let res = run_install_worker(&root, &id, |stage| {
                    push_note(&notes, InstallNote::Progress(stage));
                });
                push_note(&notes, InstallNote::Done(res));
            },
            |f| InstallNote::Done(Err(f.to_string())),
            move |c, batch, cx| {
                if c.jobs.install_generation != epoch {
                    return true;
                }
                let done = c.apply_install_batch(batch, &key, cx);
                cx.notify();
                done
            },
        );
        cx.notify();
    }
    fn apply_install_batch(
        &mut self,
        batch: Vec<InstallNote>,
        key: &str,
        cx: &mut Cx<'_>,
    ) -> bool {
        for note in batch {
            match note {
                InstallNote::Progress(s) => {
                    if let Some(u) = &mut self.jobs.install {
                        u.phase = match s {
                            InstallProgress::Downloading => {
                                InstallPhase::Downloading
                            }
                            _ => InstallPhase::Installing,
                        };
                    }
                }
                InstallNote::Done(Ok(installed)) => {
                    self.installed = installed;
                    self.jobs.install = None;
                    cx.emit(SkillsEvent::RemoveSaved(key.to_owned()));
                    cx.emit(SkillsEvent::SyncStudioSkills);
                    return true;
                }
                InstallNote::Done(Err(err)) => {
                    let ui = InstallUi {
                        key: key.to_owned(),
                        phase: InstallPhase::Failed(err),
                    };
                    self.jobs.install = Some(ui);
                    return true;
                }
            }
        }
        false
    }
}
pub(super) fn installed_skill_chips(
    installed: &[InstalledSkill],
) -> Vec<SkillChip> {
    let mut seen = HashSet::new();
    let mut chips = Vec::with_capacity(installed.len());
    let mut counts: HashMap<String, usize> = HashMap::new();
    for s in super::visible_installed(installed).filter(|s| s.user_invocable) {
        let id = format!("{}/{}", s.id.owner_handle, s.id.slug);
        if !seen.insert(id.clone()) {
            continue;
        }
        let t = s.name.trim();
        let title = if t.is_empty() { &s.id.slug } else { t }.to_owned();
        *counts.entry(title.clone()).or_insert(0) += 1;
        chips.push(SkillChip {
            id,
            title,
            summary: s.description.trim().to_owned(),
            argument_hint: s.argument_hint.clone(),
            official: false,
        });
    }
    for chip in &mut chips {
        if counts.get(&chip.title).copied().unwrap_or(0) > 1 {
            chip.title = format!("{} ({})", chip.title, chip.id);
        }
    }
    chips
}
