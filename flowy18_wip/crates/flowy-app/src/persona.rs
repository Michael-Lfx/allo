use flowy_core::fs;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    pub nickname: String,
    pub occupation: String,
    pub about: String,
    pub instructions: String,
    pub knowledge: Vec<Knowledge>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Knowledge {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub usage: String,
    pub body: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoadedProfile {
    pub profile: Profile,
    pub unknown_version: bool,
    pub backfill_failed: bool,
    /// True whenever an existing `profile.json` could not be safely parsed into
    /// a supported v1 file (malformed JSON, missing/unknown `"version"`,
    /// incompatible shape, or transient read error). Such files are preserved
    /// intact on disk and refused for overwrite by [`save_checked`].
    pub read_only: bool,
}

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    #[serde(default)]
    nickname: String,
    #[serde(default)]
    occupation: String,
    #[serde(default)]
    about: String,
    #[serde(default)]
    instructions: String,
    #[serde(default)]
    knowledge: Vec<Knowledge>,
}

const VERSION: u32 = 1;
pub const ID_MAX: usize = 64;
pub const NAME_MAX: usize = 120;
pub const ABOUT_MAX: usize = 2000;
pub const INSTRUCTIONS_MAX: usize = 3000;
pub const KNOWLEDGE_MAX: usize = 2000;

/// Generates a unique, non-reused stable identifier for a knowledge entry.
#[must_use]
pub fn new_knowledge_id() -> String {
    let mut bytes = [0_u8; 16];
    if getrandom::fill(&mut bytes).is_ok() {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(3 + bytes.len() * 2);
        out.push_str("kb-");
        for byte in bytes {
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
        return out;
    }
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("kb-fallback-{}-{nanos:x}-{seq:x}", std::process::id())
}

pub struct Patch {
    pub nickname: Option<String>,
    pub occupation: Option<String>,
    pub about: Option<String>,
    pub instructions: Option<String>,
    pub labeled: bool,
}

#[cfg(test)]
#[must_use]
pub fn load(root: &Path) -> Profile {
    load_checked(root).profile
}

/// Loads `profile.json`, backfilling missing/empty/duplicate knowledge IDs on
/// known v1 files and atomically saving BEFORE publishing those IDs.
///
/// - Unknown schema versions (`version != 1`) are NEVER overwritten and return
///   `unknown_version = true` with an empty in-memory profile.
/// - If atomic save fails during ID backfill, newly generated IDs are NOT
///   published (`backfill_failed = true` and original un-backfilled entries are
///   returned so missing/duplicate IDs remain filtered out of `@knowledge`).
#[must_use]
pub fn load_checked(root: &Path) -> LoadedProfile {
    load_checked_with_saver(root, save_checked)
}

fn load_checked_with_saver(
    root: &Path,
    saver: impl FnOnce(&Path, &Profile) -> io::Result<()>,
) -> LoadedProfile {
    let path = root.join("profile.json");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return LoadedProfile::default();
        }
        Err(_) => {
            return LoadedProfile {
                backfill_failed: true,
                read_only: true,
                ..LoadedProfile::default()
            };
        }
    };
    if has_unknown_version_in_json(&text) {
        return LoadedProfile {
            unknown_version: true,
            read_only: true,
            ..LoadedProfile::default()
        };
    }
    let Ok(file) = serde_json::from_str::<File>(&text) else {
        return LoadedProfile {
            read_only: true,
            ..LoadedProfile::default()
        };
    };
    if file.version != VERSION {
        return LoadedProfile {
            unknown_version: true,
            read_only: true,
            ..LoadedProfile::default()
        };
    }
    let had_untrimmed_id =
        file.knowledge.iter().any(|item| item.id != item.id.trim());
    let raw = bounded(&Profile {
        nickname: file.nickname,
        occupation: file.occupation,
        about: file.about,
        instructions: file.instructions,
        knowledge: file.knowledge,
    });

    let all_existing: HashSet<String> = raw
        .knowledge
        .iter()
        .map(|item| item.id.trim())
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .collect();
    let mut assigned: HashSet<String> =
        HashSet::with_capacity(raw.knowledge.len());
    let mut candidate = raw.clone();
    let mut needs_backfill = had_untrimmed_id;
    for item in &mut candidate.knowledge {
        let trimmed = item.id.trim().to_owned();
        if trimmed.is_empty() || assigned.contains(&trimmed) {
            let mut fresh = new_knowledge_id();
            while assigned.contains(&fresh) || all_existing.contains(&fresh) {
                fresh = new_knowledge_id();
            }
            item.id = fresh;
            needs_backfill = true;
        } else if item.id != trimmed {
            item.id = trimmed;
            needs_backfill = true;
        }
        assigned.insert(item.id.clone());
    }

    if !needs_backfill {
        return LoadedProfile {
            profile: raw,
            unknown_version: false,
            backfill_failed: false,
            read_only: false,
        };
    }
    if saver(root, &candidate).is_ok() {
        LoadedProfile {
            profile: candidate,
            unknown_version: false,
            backfill_failed: false,
            read_only: false,
        }
    } else {
        // Save failed: MUST NOT publish newly generated IDs.
        LoadedProfile {
            profile: raw,
            unknown_version: false,
            backfill_failed: true,
            read_only: false,
        }
    }
}

/// Atomically persists `profile.json`, refusing to overwrite any existing file
/// that carries an unknown schema version, missing `"version"`, malformed JSON,
/// incompatible shape, or cannot be read safely.
pub fn save_checked(root: &Path, profile: &Profile) -> io::Result<()> {
    let path = root.join("profile.json");
    ensure_existing_profile_writable(&path)?;
    let profile = bounded(profile);
    let file = File {
        version: VERSION,
        nickname: profile.nickname,
        occupation: profile.occupation,
        about: profile.about,
        instructions: profile.instructions,
        knowledge: profile.knowledge,
    };
    let bytes = serde_json::to_vec_pretty(&file).map_err(io::Error::other)?;
    crate::disk::commit(&path, &bytes)
}

#[cfg(test)]
pub fn save(root: &Path, profile: &Profile) {
    let _ = save_checked(root, profile);
}

fn has_unknown_version_in_json(text: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return false;
    };
    let Some(ver) = value.get("version") else {
        return false;
    };
    ver.as_u64() != Some(u64::from(VERSION))
}

fn ensure_existing_profile_writable(path: &Path) -> io::Result<()> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    if has_unknown_version_in_json(&text) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "refusing to overwrite profile.json with unknown schema version",
        ));
    }
    let file = serde_json::from_str::<File>(&text).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "refusing to overwrite unreadable or incompatible profile.json",
        )
    })?;
    if file.version != VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "refusing to overwrite profile.json with unknown schema version",
        ));
    }
    Ok(())
}

fn bounded(profile: &Profile) -> Profile {
    Profile {
        nickname: limited(&profile.nickname, NAME_MAX),
        occupation: limited(&profile.occupation, NAME_MAX),
        about: limited(&profile.about, ABOUT_MAX),
        instructions: limited(&profile.instructions, INSTRUCTIONS_MAX),
        knowledge: profile
            .knowledge
            .iter()
            .map(|item| Knowledge {
                id: limited(item.id.trim(), ID_MAX),
                name: limited(&item.name, NAME_MAX),
                usage: limited(&item.usage, NAME_MAX),
                body: limited(&item.body, KNOWLEDGE_MAX),
            })
            .collect(),
    }
}

pub fn limited(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

pub fn read_patch(
    text: &str,
    nickname: &str,
    occupation: &str,
    about: &str,
    instructions: &str,
    none: &str,
) -> Patch {
    let mut patch = Patch {
        nickname: None,
        occupation: None,
        about: None,
        instructions: None,
        labeled: false,
    };
    for line in text.lines() {
        let line = line.trim();
        if let Some(value) = value_after(line, nickname) {
            patch.labeled = true;
            patch.nickname = keep(value, none);
        } else if let Some(value) = value_after(line, occupation) {
            patch.labeled = true;
            patch.occupation = keep(value, none);
        } else if let Some(value) = value_after(line, about) {
            patch.labeled = true;
            patch.about = keep(value, none);
        } else if let Some(value) = value_after(line, instructions) {
            patch.labeled = true;
            patch.instructions = keep(value, none);
        }
    }
    if !patch.labeled {
        let trimmed = text.trim();
        if !trimmed.is_empty() && !is_none(trimmed, none) {
            patch.about = Some(trimmed.to_string());
        }
    }
    patch
}

fn value_after<'a>(line: &'a str, label: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(label)?.trim_start();
    let rest = rest.strip_prefix(':').or_else(|| rest.strip_prefix('：'))?;
    Some(rest.trim())
}

fn keep(value: &str, none: &str) -> Option<String> {
    if is_none(value, none) {
        None
    } else {
        Some(value.to_string())
    }
}

fn is_none(value: &str, none: &str) -> bool {
    let value = value.trim().trim_matches(is_quote);
    if value.is_empty() {
        return true;
    }
    let bare = none.trim().trim_end_matches(['.', '。']);
    let got = value.trim_end_matches(['.', '。']);
    value == none || got == bare
}

const fn is_quote(ch: char) -> bool {
    ch == '"' || ch == '“' || ch == '”' || ch == '\''
}

#[cfg(test)]
mod tests {
    use super::{
        ABOUT_MAX, KNOWLEDGE_MAX, Knowledge, Profile, load, load_checked,
        load_checked_with_saver, new_knowledge_id, read_patch, save,
        save_checked,
    };

    #[test]
    fn labeled_reply_fills_fields_and_skips_none() {
        let patch = read_patch(
            "昵称: Ada\n职业: 无可用信息。\n关于我: 分析师\n自定义指令: 用 Python",
            "昵称",
            "职业",
            "关于我",
            "自定义指令",
            "无可用信息。",
        );
        assert!(patch.labeled);
        assert_eq!(patch.nickname.as_deref(), Some("Ada"));
        assert_eq!(patch.occupation, None);
        assert_eq!(patch.about.as_deref(), Some("分析师"));
        assert_eq!(patch.instructions.as_deref(), Some("用 Python"));
    }

    #[test]
    fn plain_reply_becomes_about() {
        let patch = read_patch(
            "我住在上海",
            "昵称",
            "职业",
            "关于我",
            "自定义指令",
            "无可用信息。",
        );
        assert!(!patch.labeled);
        assert_eq!(patch.about.as_deref(), Some("我住在上海"));
    }

    #[test]
    fn fullwidth_colon_and_quoted_none_are_read() {
        let patch = read_patch(
            "昵称：\"无可用信息。\"\n职业：产品设计师",
            "昵称",
            "职业",
            "关于我",
            "自定义指令",
            "无可用信息。",
        );
        assert!(patch.labeled);
        assert_eq!(patch.nickname, None);
        assert_eq!(patch.occupation.as_deref(), Some("产品设计师"));
    }

    #[test]
    fn profile_roundtrip_trims_to_the_limit() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let dir = std::env::temp_dir().join(format!("flowy-profile-{nanos}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let profile = Profile {
            about: "字".repeat(ABOUT_MAX + 5),
            knowledge: vec![Knowledge {
                id: new_knowledge_id(),
                name: "规格".to_string(),
                usage: String::new(),
                body: "字".repeat(KNOWLEDGE_MAX + 3),
            }],
            ..Profile::default()
        };
        save(&dir, &profile);
        let loaded = load(&dir);
        assert_eq!(loaded.about.chars().count(), ABOUT_MAX);
        assert_eq!(loaded.knowledge[0].body.chars().count(), KNOWLEDGE_MAX);
        assert_eq!(loaded.knowledge[0].name, "规格");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unknown_profile_version_is_preserved_intact_on_load_and_save() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let dir = std::env::temp_dir()
            .join(format!("flowy-profile-unknown-ver-{nanos}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let future_json = r#"{"version":99,"nickname":"Future","knowledge":[{"id":"k-future","name":"Keep","usage":"Future","body":"Intact"}]}"#;
        let path = dir.join("profile.json");
        std::fs::write(&path, future_json).unwrap();

        let loaded = load_checked(&dir);
        assert!(loaded.unknown_version);
        assert_eq!(loaded.profile.knowledge.len(), 0);
        assert!(save_checked(&dir, &Profile::default()).is_err());
        save(&dir, &Profile::default());
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            after, future_json,
            "unknown profile.json version must never be overwritten on save"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn v1_backfill_persists_unique_ids_before_publish_and_save_failure_publishes_none()
     {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let dir = std::env::temp_dir()
            .join(format!("flowy-profile-backfill-{nanos}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let legacy_v1 = r#"{
  "version": 1,
  "knowledge": [
    {"name": "Tone", "usage": "Eng", "body": "Entry A"},
    {"id": "dup-id", "name": "Tone", "usage": "Eng", "body": "Entry B"},
    {"id": "dup-id", "name": "Tone", "usage": "Eng", "body": "Entry C"}
  ]
}"#;
        let path = dir.join("profile.json");
        std::fs::write(&path, legacy_v1).unwrap();

        // 1. If atomic save fails during backfill, newly generated IDs MUST NOT be published!
        let failed = load_checked_with_saver(&dir, |_, _| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "simulated write failure",
            ))
        });
        assert!(failed.backfill_failed);
        assert!(
            failed.profile.knowledge[0].id.is_empty(),
            "save failure must not publish a newly generated ID for entry 0"
        );
        assert_eq!(
            failed.profile.knowledge[1].id, "dup-id",
            "save failure must leave unpersisted duplicate untouched rather than publishing a new ID"
        );
        assert_eq!(failed.profile.knowledge[2].id, "dup-id");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), legacy_v1);

        // 2. When atomic save succeeds, backfilled unique IDs are persisted to disk first
        //    and remain stable across reload.
        let ok = load_checked(&dir);
        assert!(!ok.backfill_failed);
        assert!(!ok.unknown_version);
        assert_eq!(ok.profile.knowledge.len(), 3);
        let id0 = ok.profile.knowledge[0].id.clone();
        let id1 = ok.profile.knowledge[1].id.clone();
        let id2 = ok.profile.knowledge[2].id.clone();
        assert_ne!(id0, "");
        assert_eq!(id1, "dup-id");
        assert_ne!(id2, "");
        assert_ne!(id0, id1);
        assert_ne!(id0, id2);
        assert_ne!(id1, id2);

        let reloaded = load_checked(&dir);
        assert_eq!(reloaded.profile.knowledge[0].id, id0);
        assert_eq!(reloaded.profile.knowledge[1].id, id1);
        assert_eq!(reloaded.profile.knowledge[2].id, id2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn malformed_missing_version_and_untrimmed_id_profile_json_behave_fail_closed()
     {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let dir = std::env::temp_dir()
            .join(format!("flowy-profile-l2-hardening-{nanos}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("profile.json");

        // 1. Malformed JSON is preserved read-only and never overwritten.
        let malformed = "{not valid json";
        std::fs::write(&path, malformed).unwrap();
        let loaded = load_checked(&dir);
        assert!(loaded.read_only);
        assert!(save_checked(&dir, &Profile::default()).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), malformed);

        // 2. Missing `"version"` JSON is preserved read-only and never overwritten.
        let missing_ver = r#"{"nickname":"KeepMe","knowledge":[]}"#;
        std::fs::write(&path, missing_ver).unwrap();
        let loaded = load_checked(&dir);
        assert!(loaded.read_only);
        assert!(save_checked(&dir, &Profile::default()).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), missing_ver);

        // 3. Untrimmed ID in valid v1 file triggers atomic backfill persistence.
        let untrimmed = r#"{
  "version": 1,
  "knowledge": [{"id": "  kb-trim-1  ", "name": "Doc", "usage": "Eng", "body": "Body"}]
}"#;
        std::fs::write(&path, untrimmed).unwrap();
        let loaded = load_checked(&dir);
        assert!(!loaded.read_only && !loaded.backfill_failed);
        assert_eq!(loaded.profile.knowledge[0].id, "kb-trim-1");
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(
            on_disk.contains("\"id\": \"kb-trim-1\""),
            "untrimmed ID must be persisted cleanly on disk, got: {on_disk}"
        );

        let _ = std::fs::remove_dir_all(dir);
    }
}
