//! Local persistence for cloud JWT + profile snapshot.

use crate::error::AuthError;
use flowy_platform::fs;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const FORMAT_VERSION: u32 = 2;

#[derive(Clone, PartialEq, Eq)]
pub struct Session {
    pub access_token: String,
    pub email: String,
    pub display_name: String,
    pub user_id: Option<i64>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session").finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub struct SessionStore {
    root: PathBuf,
    issuer: String,
}

#[derive(Serialize, Deserialize)]
struct SessionFile {
    version: u32,
    // Deliberately required. An older file has no evidence of its issuer;
    // require sign-in rather than replaying that token to the current host.
    api_base_url: String,
    access_token: String,
    email: String,
    display_name: String,
    #[serde(default)]
    user_id: Option<i64>,
}

impl SessionStore {
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self::for_config(root, &crate::Config::default())
    }

    #[must_use]
    pub fn for_config(root: PathBuf, config: &crate::Config) -> Self {
        Self {
            root,
            issuer: config.effective_base_url(),
        }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn load(&self) -> Option<Session> {
        if !matches!(fs::exists(self.logout_marker()), Ok(false)) {
            return None;
        }
        let file: SessionFile = read_json(&self.path())?;
        if file.version != FORMAT_VERSION
            || file.access_token.is_empty()
            || file.api_base_url != self.issuer
        {
            return None;
        }
        Some(Session {
            access_token: file.access_token,
            email: file.email,
            display_name: file.display_name,
            user_id: file.user_id,
        })
    }

    pub fn save(&self, session: &Session) -> Result<(), AuthError> {
        let file = SessionFile {
            version: FORMAT_VERSION,
            api_base_url: self.issuer.clone(),
            access_token: session.access_token.clone(),
            email: session.email.clone(),
            display_name: session.display_name.clone(),
            user_id: session.user_id,
        };
        write_json(&self.path(), &file)?;
        remove_if_present(self.logout_marker())
    }

    pub fn clear(&self) -> Result<(), AuthError> {
        // Leave a durable sign-out record even if Windows still holds the file open.
        let marker = flowy_platform::persistence::atomic_write_durable(
            &self.logout_marker(),
            b"signed-out",
        );
        remove_if_present(self.path())?;
        marker.map_err(|_| AuthError::Store)
    }

    fn logout_marker(&self) -> PathBuf {
        self.root.join("auth").join("signed-out")
    }

    fn path(&self) -> PathBuf {
        self.root.join("auth").join("session.json")
    }
}

fn remove_if_present(path: PathBuf) -> Result<(), AuthError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(AuthError::Store),
    }
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<(), AuthError> {
    let bytes =
        serde_json::to_vec_pretty(value).map_err(|_| AuthError::Store)?;
    flowy_platform::persistence::atomic_write_durable(path, &bytes)
        .map_err(|_| AuthError::Store)
}

#[cfg(test)]
mod tests {
    use super::{Session, SessionStore};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_store() -> SessionStore {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let root = std::env::temp_dir()
            .join(format!("flowy-account-session-{nanos}-{id}"));
        let _ = std::fs::remove_dir_all(&root);
        SessionStore::new(root)
    }

    #[test]
    fn review_r19_session_without_issuer_requires_login() {
        let store = temp_store();
        let path = store.path();
        super::write_json(
            &path,
            &serde_json::json!({
                "version": 2, "access_token": "unknown", "user_id": 42,
                "email": "local@example.test", "display_name": "Local"
            }),
        )
        .unwrap();
        assert!(store.load().is_none());
        assert!(flowy_platform::fs::is_file(path));
        std::fs::remove_dir_all(store.root()).unwrap();
    }

    #[test]
    fn logout_reports_failure_when_the_session_cannot_be_removed() {
        let store = temp_store();
        std::fs::create_dir_all(store.path()).unwrap();
        assert!(store.clear().is_err());
        assert!(store.load().is_none());
        std::fs::remove_dir_all(store.root()).unwrap();
    }

    #[test]
    fn session_debug_output_excludes_private_fields() {
        let session = Session {
            access_token: "private-token".into(),
            email: "private@example.test".into(),
            display_name: "private-name".into(),
            user_id: Some(6605),
        };
        let output = format!("{session:?}");
        assert!(!output.contains("private"));
        assert!(!output.contains("6605"));
    }

    #[cfg(windows)]
    #[test]
    fn locked_session_file_does_not_restore_access_on_restart() {
        use std::os::windows::fs::OpenOptionsExt;
        let store = temp_store();
        let session = Session {
            access_token: "controlled".into(),
            email: "local@example.test".into(),
            display_name: "Local".into(),
            user_id: Some(42),
        };
        store.save(&session).unwrap();
        let file = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(store.path())
            .unwrap();
        assert_eq!(store.load(), Some(session.clone()));
        assert!(store.clear().is_err());
        assert!(store.path().is_file());
        drop(file);
        let reopened = SessionStore::new(store.root().to_owned());
        assert!(reopened.load().is_none());
        reopened.clear().unwrap();
        assert!(!store.path().exists());
        reopened.save(&session).unwrap();
        assert_eq!(reopened.load(), Some(session));
        std::fs::remove_dir_all(store.root()).unwrap();
    }

    #[test]
    fn save_load_clear_roundtrip() {
        let store = temp_store();
        assert!(store.load().is_none());
        let session = Session {
            access_token: "jwt-abc".into(),
            email: "ada@example.com".into(),
            display_name: "Ada".into(),
            user_id: Some(42),
        };
        store.save(&session).unwrap();
        assert_eq!(store.load().unwrap(), session);
        let previous = std::fs::read(store.path()).unwrap();
        store.clear().unwrap();
        assert!(store.load().is_none());
        std::fs::write(store.path(), previous).unwrap();
        let reopened = SessionStore::new(store.root().to_owned());
        assert!(reopened.load().is_none());
        reopened.save(&session).unwrap();
        assert_eq!(reopened.load().unwrap(), session);
        std::fs::remove_dir_all(store.root()).unwrap();
    }
}
