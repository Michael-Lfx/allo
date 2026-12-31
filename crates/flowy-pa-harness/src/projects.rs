//! A grant is scoped to a single Work revision. The host owns the path,
//! directory handle, identity checks, picker and authorization epoch.
use super::{Harness, Inner, Task, work::current_work};
use std::sync::{Arc, OnceLock};
pub trait ProjectView: Send + Sync {
    fn files(&self) -> Option<Vec<String>>;
    fn read(&self, name: &str) -> Option<String>;
    fn valid(&self) -> bool;
}

#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub enum ProjectTarget {
    Project(String),
    LocalFolder(String),
}
impl ProjectTarget {
    pub fn name(&self) -> &str {
        match self {
            Self::Project(name) | Self::LocalFolder(name) => name,
        }
    }
    pub fn valid(&self) -> bool {
        match self {
            Self::Project(name) => {
                name.len() <= 1024 && name.split('/').all(valid_name)
            }
            Self::LocalFolder(name) => valid_name(name),
        }
    }
    pub(crate) fn parse(
        args: &serde_json::Value,
    ) -> Result<Option<Self>, String> {
        let target = match (args.get("project"), args.get("deviceFolder")) {
            (None, None) => return Ok(None),
            (Some(p), None) => Self::Project(
                p.as_str().ok_or("expected relative project")?.to_owned(),
            ),
            (None, Some(device))
                if device["deviceId"] == "local"
                    && device.as_object().is_some_and(|m| m.len() == 2) =>
            {
                Self::LocalFolder(
                    device["path"]
                        .as_str()
                        .ok_or("expected folder name")?
                        .to_owned(),
                )
            }
            _ => {
                return Err(
                    "select either a project or an available device folder"
                        .into(),
                );
            }
        };
        if !target.valid() {
            return Err("invalid project or device folder".into());
        }
        Ok(Some(target))
    }
}
pub type ProjectOpener = Arc<
    dyn Fn(&ProjectTarget, &str, u64) -> Option<Arc<dyn ProjectView>>
        + Send
        + Sync,
>;

impl Harness {
    pub fn register_project_opener(
        &self,
        opener: ProjectOpener,
    ) -> Result<(), String> {
        self.inner
            .projects
            .set(opener)
            .map_err(|_| "project access already installed".into())
    }
}

#[derive(Default)]
pub(crate) struct Access(OnceLock<Option<Grant>>);
struct Grant {
    task: String,
    revision: u64,
    folder: ProjectTarget,
    view: Arc<dyn ProjectView>,
}

pub(crate) fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 255
        && s.trim() == s
        && !s.starts_with('.')
        && !s.ends_with('.')
        && !s.contains(['/', '\\', ':', '?', '*', '<', '>', '"', '|'])
        && !s.chars().any(char::is_control)
}
impl Access {
    pub(crate) fn with<T>(
        &self,
        host: &Inner,
        t: &Task,
        run: impl FnOnce(&dyn ProjectView) -> Option<T>,
    ) -> Result<T, String> {
        let folder = t
            .project
            .as_ref()
            .filter(|s| s.valid())
            .ok_or("no project assigned")?;
        let current = || {
            !host.cancel.is_cancelled()
                && !t.is_scheduled_revision()
                && host
                    .store()
                    .ok()
                    .and_then(|db| current_work(&db, &t.id, t.revision).ok())
                    .is_some_and(|live| {
                        !live.archived && live.project == t.project
                    })
        };
        if !current() {
            return Err("inactive project".into());
        }
        let grant = self
            .0
            .get_or_init(|| {
                let view = host.projects.get()?(folder, &t.id, t.revision)?;
                Some(Grant {
                    task: t.id.clone(),
                    revision: t.revision,
                    folder: folder.clone(),
                    view,
                })
            })
            .as_ref()
            .filter(|g| {
                g.task == t.id
                    && g.revision == t.revision
                    && &g.folder == folder
            })
            .ok_or("no project access")?;
        if !current() || !grant.view.valid() {
            return Err("project access revoked".into());
        }
        let result =
            run(grant.view.as_ref()).ok_or("project file unavailable")?;
        if !current() || !grant.view.valid() {
            return Err("project access revoked".into());
        }
        Ok(result)
    }
}

impl ProjectTarget {
    pub(crate) fn mentioned(&self, text: &str) -> bool {
        let boundary = |c: char| {
            c.is_whitespace()
                || "，。、？！,;:；：!?「」『』‘’“”()（）[]\"'".contains(c)
        };
        text.match_indices(self.name()).any(|(at, _)| {
            text[..at].chars().next_back().is_none_or(boundary)
                && text[at + self.name().len()..]
                    .chars()
                    .next()
                    .is_none_or(boundary)
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn project_requires_exact_mention_and_one_location() {
        let p = ProjectTarget::Project("apps/Field".into());
        assert!(p.mentioned("读取「apps/Field」中的记录"));
        assert!(!p.mentioned("apps/Field2"));
        assert!(!p.mentioned("private/apps/Field"));
        assert!(!p.mentioned("apps/Field/sub"));
        assert!(ProjectTarget::parse(&serde_json::json!({"project":"x","deviceFolder":{"deviceId":"local","path":"x"}})).is_err());
    }
}
