use super::{InstallPhase, InstallUi, unix_now};
use crate::app::runtime::background_worker;
use crate::app::{FlowyApp, Section};
use gpui::Context;
use std::path::{Path, PathBuf};

enum InstallNote {
    Progress(flowy_skills::InstallProgress),
    Done(Result<Vec<flowy_agent::InstalledSkill>, String>),
}

impl FlowyApp {
    pub(in crate::app) fn import_skill_path(
        &self,
        source: PathBuf,
        cx: &mut Context<'_, Self>,
    ) {
        let root = self.store.root().to_path_buf();
        let job = cx.background_executor().spawn(async move {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                flowy_skills::import_local_skill(&root, &source)
                    .map(|outcome| (outcome.skill, outcome.record.id))
                    .map_err(|error| error.to_string())
            }))
            .unwrap_or_else(|_| Err("local skill importer panicked".to_owned()))
        });
        cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |app, cx| {
                app.skills.importing = false;
                match result {
                    Ok((skill, id)) => {
                        app.skills.import_error = None;
                        app.skills
                            .installed
                            .retain(|existing| existing.id != id);
                        app.skills.installed.push(skill);
                        let installed = app.skills.installed.clone();
                        app.studio.update(cx, |panel, cx| {
                            panel.set_skill_catalog(installed, cx);
                        });
                        app.skills.mine_tab =
                            crate::app::state::MySkillsTab::Installed;
                        app.skills.mine_selected =
                            Some((id.owner_handle, id.slug));
                        app.push_section(Section::MySkills, cx);
                    }
                    Err(error) => {
                        tracing::warn!(
                            target: "flowy.skills",
                            error = %error,
                            "local skill import failed"
                        );
                        app.skills.import_error = Some("skills.import_failed");
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn run_skill_catalog_job(
        &mut self,
        work: impl FnOnce(&Path) -> Result<Vec<flowy_agent::InstalledSkill>, String>
        + Send
        + 'static,
        cx: &mut Context<'_, Self>,
    ) {
        let root = self.store.root().to_path_buf();
        self.skills.catalog_task = None;
        if let Some(task) = background_worker::spawn_one_shot(
            self,
            cx,
            "flowy-skill-cat",
            move || work(&root),
            |failure| Err(failure.to_string()),
            |app, value, cx| {
                match value {
                    Ok(installed) => {
                        app.skills.installed.clone_from(&installed);
                        app.studio.update(cx, |panel, cx| {
                            panel.set_skill_catalog(installed, cx);
                        });
                    }
                    Err(error) => tracing::warn!(
                        target: "flowy.skills",
                        error = %error,
                        "skill management operation failed"
                    ),
                }
                cx.notify();
            },
        ) {
            self.skills.catalog_task = Some(task);
        }
        cx.notify();
    }

    pub(in crate::app) fn set_auto_invoke(
        &mut self,
        id: flowy_skills::SkillId,
        value: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(skill) = self
            .skills
            .installed
            .iter()
            .find(|skill| skill.id == id)
            .cloned()
        else {
            return;
        };
        if value && skill.disable_model_invocation {
            return;
        }
        self.run_skill_catalog_job(
            move |root| {
                let store = flowy_skills::Store::open(
                    &root.join("skills").join("market.sqlite3"),
                )
                .map_err(|error| error.to_string())?;
                store
                    .set_auto_invoke(&skill.id, value)
                    .map_err(|error| error.to_string())?;
                flowy_skills::load_installed(root)
                    .map(|catalog| catalog.skills)
                    .map_err(|error| error.to_string())
            },
            cx,
        );
    }

    pub(in crate::app) fn set_scripts_enabled(
        &mut self,
        id: flowy_skills::SkillId,
        value: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(skill) = self
            .skills
            .installed
            .iter()
            .find(|skill| skill.id == id)
            .cloned()
        else {
            return;
        };
        self.run_skill_catalog_job(
            move |root| {
                let store = flowy_skills::Store::open(
                    &root.join("skills").join("market.sqlite3"),
                )
                .map_err(|error| error.to_string())?;
                store
                    .set_scripts_enabled(&skill.id, value)
                    .map_err(|error| error.to_string())?;
                flowy_skills::load_installed(root)
                    .map(|catalog| catalog.skills)
                    .map_err(|error| error.to_string())
            },
            cx,
        );
    }

    pub(in crate::app) fn uninstall_skill(
        &mut self,
        id: flowy_skills::SkillId,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(skill) = self
            .skills
            .installed
            .iter()
            .find(|skill| skill.id == id)
            .cloned()
        else {
            return;
        };
        if skill.origin == flowy_skills::InstallOrigin::Official {
            return;
        }
        self.run_skill_catalog_job(
            move |root| {
                let store = flowy_skills::Store::open(
                    &root.join("skills").join("market.sqlite3"),
                )
                .map_err(|error| error.to_string())?;
                let record = store
                    .installed()
                    .map_err(|error| error.to_string())?
                    .into_iter()
                    .find(|record| record.id == skill.id)
                    .ok_or_else(|| {
                        "installed skill record is missing".to_owned()
                    })?;
                let installer = flowy_skills::SkillInstaller::network(root)
                    .map_err(|error| error.to_string())?;
                installer
                    .remove(&record)
                    .map_err(|error| error.to_string())?;
                flowy_skills::load_installed(root)
                    .map(|catalog| catalog.skills)
                    .map_err(|error| error.to_string())
            },
            cx,
        );
    }

    pub(in crate::app) fn check_skill_updates(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.run_skill_catalog_job(
            move |root| {
                let store = flowy_skills::Store::open(
                    &root.join("skills").join("market.sqlite3"),
                )
                .map_err(|error| error.to_string())?;
                let installer = flowy_skills::SkillInstaller::network(root)
                    .map_err(|error| error.to_string())?;
                for record in
                    store.installed().map_err(|error| error.to_string())?
                {
                    if record.origin != flowy_skills::InstallOrigin::Community {
                        continue;
                    }
                    if let Ok(check) = installer.check_update(&record) {
                        let latest = check
                            .available
                            .then(|| check.latest.version.clone());
                        let _ = store.set_latest_version(
                            &record.id,
                            latest.as_deref(),
                            unix_now(),
                        );
                    }
                }
                flowy_skills::load_installed(root)
                    .map(|catalog| catalog.skills)
                    .map_err(|error| error.to_string())
            },
            cx,
        );
    }

    pub(in crate::app) fn install_shelf_skill(
        &mut self,
        owner: &str,
        slug: &str,
        version: &str,
        saved_key: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self.skills.install.as_ref().is_some_and(|install| {
            !matches!(install.phase, InstallPhase::Failed(_))
        }) {
            return;
        }
        let Ok(id) = flowy_skills::parse_skill_id(owner, slug, version) else {
            return;
        };
        let key = saved_key.to_owned();
        self.skills.install = Some(InstallUi {
            key: key.clone(),
            phase: InstallPhase::Downloading,
        });
        let root = self.store.root().to_path_buf();
        self.skills.install_task = None;
        if let Some(task) = background_worker::spawn_stream(
            self,
            cx,
            "flowy-skill-ins",
            move |notes| {
                let result =
                    (|| -> Result<Vec<flowy_agent::InstalledSkill>, String> {
                        let previous = {
                            let store = flowy_skills::Store::open(
                                &root.join("skills").join("market.sqlite3"),
                            )
                            .map_err(|error| error.to_string())?;
                            store
                                .installed()
                                .map_err(|error| error.to_string())?
                                .into_iter()
                                .find(|record| {
                                    record.id.owner_handle == id.owner_handle
                                        && record.id.slug == id.slug
                                })
                        };
                        let installer =
                            flowy_skills::SkillInstaller::network(root.clone())
                                .map_err(|error| error.to_string())?;
                        let mut progress = |stage| {
                            background_worker::push_stream_note(
                                &notes,
                                InstallNote::Progress(stage),
                            );
                        };
                        let outcome = if let Some(previous) = previous.as_ref()
                        {
                            installer.install_update(
                                &id,
                                previous,
                                &mut progress,
                            )
                        } else {
                            installer.install(&id, &mut progress)
                        }
                        .map_err(|error| error.to_string())?;
                        if let Some(previous) = previous
                            && previous.id.version != outcome.record.id.version
                        {
                            let old_root =
                                flowy_skills::install_dir(&root, &previous.id);
                            if old_root.exists()
                                && let Err(error) =
                                    std::fs::remove_dir_all(&old_root)
                            {
                                tracing::warn!(
                                    target: "flowy.skills",
                                    path = %old_root.display(),
                                    error = %error,
                                    "old skill directory cleanup failed"
                                );
                            }
                        }
                        flowy_skills::load_installed(&root)
                            .map(|catalog| catalog.skills)
                            .map_err(|error| error.to_string())
                    })();
                background_worker::push_stream_note(
                    &notes,
                    InstallNote::Done(result),
                );
            },
            |failure| InstallNote::Done(Err(failure.to_string())),
            move |app, batch, cx| {
                let mut finished = false;
                for note in batch {
                    match note {
                        InstallNote::Progress(stage) => {
                            if let Some(install) = &mut app.skills.install {
                                install.phase = match stage {
                                    flowy_skills::InstallProgress::Downloading => {
                                        InstallPhase::Downloading
                                    }
                                    flowy_skills::InstallProgress::Validating
                                    | flowy_skills::InstallProgress::Scanning
                                    | flowy_skills::InstallProgress::Committing => {
                                        InstallPhase::Installing
                                    }
                                };
                            }
                        }
                        InstallNote::Done(result) => {
                            finished = true;
                            match result {
                                Ok(installed) => {
                                    app.skills.installed.clone_from(&installed);
                                    app.skills.install = None;
                                    app.prefs
                                        .skills
                                        .retain(|item| item != &key);
                                    let _ = app
                                        .prefs
                                        .save_checked(app.store.root());
                                    app.studio.update(cx, |panel, cx| {
                                        panel.set_skill_catalog(installed, cx);
                                    });
                                }
                                Err(error) => {
                                    app.skills.install = Some(InstallUi {
                                        key: key.clone(),
                                        phase: InstallPhase::Failed(error),
                                    });
                                }
                            }
                            break;
                        }
                    }
                }
                cx.notify();
                finished
            },
        ) {
            self.skills.install_task = Some(task);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::{open_sized_app, test_root};
    use gpui::TestAppContext;

    #[gpui::test]
    fn install_shelf_skill_recovers_from_os_thread_spawn_failure(
        cx: &TestAppContext,
    ) {
        let root = test_root("skills-install-spawn-fail");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);

        app.update(&mut vcx, |app, cx| {
            let _guard = background_worker::fail_next_thread_spawn();
            app.install_shelf_skill(
                "acme",
                "demo-skill",
                "1.0.0",
                "acme/demo-skill@1.0.0",
                cx,
            );
        });
        app.read_with(&vcx, |app, _| {
            assert!(app.skills.install_task.is_none());
            assert!(matches!(
                app.skills.install.as_ref().map(|u| &u.phase),
                Some(InstallPhase::Failed(msg)) if msg.contains("spawn failed")
            ));
        });

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
