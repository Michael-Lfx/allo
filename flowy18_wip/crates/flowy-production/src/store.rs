//! SQLite studio for one opus.
//!
//! Opening the file reconciles a crash during submit: a row left in
//! `submitting` without an upstream id becomes `submission_unknown` and is
//! not submitted again.

use std::path::{Path, PathBuf};

use flowy_core::fs;
use flowy_core::persistence::{atomic_write, windows_extended_path};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::StoreError;
use crate::stage::{TaskFault, TaskStage};

const SCHEMA: &str = "
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS project (
    opus_id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    aspect_ratio TEXT NOT NULL,
    style_id TEXT NOT NULL,
    status TEXT NOT NULL,
    session_id TEXT
);
CREATE TABLE IF NOT EXISTS episode (
    id TEXT PRIMARY KEY,
    episode_number INTEGER NOT NULL UNIQUE,
    title TEXT NOT NULL,
    source_rel TEXT,
    script_rel TEXT NOT NULL,
    resolution TEXT NOT NULL,
    status TEXT NOT NULL,
    film_rel TEXT
);
CREATE TABLE IF NOT EXISTS bible_link (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    file_rel TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS asset_image (
    id TEXT PRIMARY KEY,
    bible_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    thumb_rel TEXT
);
CREATE TABLE IF NOT EXISTS voice_ref (
    id TEXT PRIMARY KEY,
    bible_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    source TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS character_styling (
    id TEXT PRIMARY KEY,
    bible_id TEXT NOT NULL,
    name TEXT NOT NULL,
    styling TEXT NOT NULL,
    image_rel TEXT,
    UNIQUE(bible_id, name)
);
CREATE TABLE IF NOT EXISTS segment_styling (
    segment_id TEXT NOT NULL,
    bible_id TEXT NOT NULL,
    styling_id TEXT NOT NULL,
    PRIMARY KEY(segment_id, bible_id)
);
CREATE TABLE IF NOT EXISTS segment (
    id TEXT PRIMARY KEY,
    episode_id TEXT NOT NULL,
    segment_number INTEGER NOT NULL,
    title TEXT NOT NULL,
    shot_type TEXT NOT NULL,
    angle TEXT NOT NULL,
    movement TEXT NOT NULL,
    description TEXT NOT NULL,
    atmosphere TEXT NOT NULL,
    video_prompt TEXT NOT NULL,
    duration_secs INTEGER NOT NULL,
    scene_bible_id TEXT,
    join_mode TEXT NOT NULL,
    UNIQUE(episode_id, segment_number)
);
CREATE TABLE IF NOT EXISTS segment_bind (
    segment_id TEXT NOT NULL,
    bible_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    PRIMARY KEY(segment_id, bible_id)
);
CREATE TABLE IF NOT EXISTS take (
    id TEXT PRIMARY KEY,
    segment_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    poster_rel TEXT,
    upstream_id INTEGER,
    credits_consumed INTEGER NOT NULL,
    is_primary INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS media_task (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    stage TEXT NOT NULL,
    fault TEXT,
    episode_id TEXT,
    segment_id TEXT,
    bible_id TEXT,
    payload_json TEXT NOT NULL,
    payload_hash TEXT NOT NULL,
    upstream_id INTEGER,
    result_url TEXT,
    rel_path TEXT,
    credits_consumed INTEGER NOT NULL,
    error_text TEXT,
    attempts INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS export_job (
    id TEXT PRIMARY KEY,
    episode_id TEXT NOT NULL,
    segment_ids_json TEXT NOT NULL,
    burn_subtitles INTEGER NOT NULL,
    film_rel TEXT,
    status TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS snapshot (
    id TEXT PRIMARY KEY,
    episode_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    payload TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS wake (
    event_id TEXT PRIMARY KEY,
    ready INTEGER NOT NULL,
    attention INTEGER NOT NULL,
    delivered INTEGER NOT NULL
);
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRow {
    pub opus_id: String,
    pub title: String,
    pub aspect_ratio: String,
    pub style_id: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeRow {
    pub id: String,
    pub episode_number: i64,
    pub title: String,
    pub source_rel: Option<String>,
    pub script_rel: String,
    pub resolution: String,
    pub status: String,
    pub film_rel: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetRow {
    pub bible_id: String,
    pub kind: String,
    pub name: String,
    pub file_rel: String,
    pub image_rel: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindRow {
    pub bible_id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StylingRow {
    pub id: String,
    pub bible_id: String,
    pub name: String,
    pub styling: String,
    pub image_rel: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceRow {
    pub bible_id: String,
    pub rel_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotRow {
    pub id: String,
    pub kind: String,
    pub payload: String,
}

#[derive(Debug, Clone, Copy)]
pub struct SegmentDraft<'a> {
    pub episode_id: &'a str,
    pub number: u32,
    pub title: &'a str,
    pub shot_type: &'a str,
    pub angle: &'a str,
    pub movement: &'a str,
    pub description: &'a str,
    pub atmosphere: &'a str,
    pub video_prompt: &'a str,
    pub duration_secs: u32,
    pub scene_bible_id: Option<&'a str>,
    pub join_mode: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentRow {
    pub id: String,
    pub episode_id: String,
    pub segment_number: i64,
    pub title: String,
    pub description: String,
    pub atmosphere: String,
    pub video_prompt: String,
    pub duration_secs: i64,
    pub join_mode: String,
    pub scene_bible_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakeRow {
    pub id: String,
    pub segment_id: String,
    pub rel_path: String,
    pub poster_rel: Option<String>,
    pub credits_consumed: i64,
    pub is_primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRow {
    pub id: String,
    pub kind: String,
    pub stage: TaskStage,
    pub fault: Option<TaskFault>,
    pub episode_id: Option<String>,
    pub segment_id: Option<String>,
    pub bible_id: Option<String>,
    pub payload_json: String,
    pub payload_hash: String,
    pub upstream_id: Option<i64>,
    pub result_url: Option<String>,
    pub rel_path: Option<String>,
    pub credits_consumed: i64,
    pub error_text: Option<String>,
    pub attempts: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportRow {
    pub id: String,
    pub episode_id: String,
    pub segment_ids_json: String,
    pub burn_subtitles: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilmRow {
    pub id: String,
    pub film_rel: Option<String>,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeRow {
    pub event_id: String,
    pub ready: i64,
    pub attention: i64,
}

pub struct ProductionStore {
    conn: Connection,
    opus_root: PathBuf,
}

impl std::fmt::Debug for ProductionStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProductionStore")
            .field("opus_root", &self.opus_root)
            .finish_non_exhaustive()
    }
}

#[must_use]
pub fn studios_dir(catalog: &Path) -> PathBuf {
    catalog.parent().unwrap_or(catalog).join("studios")
}

impl ProductionStore {
    pub fn open(db_path: &Path, opus_root: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let open_path = windows_extended_path(db_path);
        #[expect(
            clippy::disallowed_methods,
            reason = "ProductionStore::open normalizes path via windows_extended_path"
        )]
        let conn = Connection::open_with_flags(open_path, flags)?;
        let store = Self {
            conn,
            opus_root: opus_root.to_path_buf(),
        };
        store.bootstrap()?;
        Ok(store)
    }

    pub fn reconcile(&self) -> Result<(), StoreError> {
        self.conn.execute_batch(
            "UPDATE media_task
             SET stage = 'failed', fault = 'submission_unknown'
             WHERE stage = 'submitting' AND upstream_id IS NULL;
             UPDATE export_job SET status = 'queued' WHERE status = 'running'",
        )?;
        Ok(())
    }

    pub fn open_memory(opus_root: &Path) -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn,
            opus_root: opus_root.to_path_buf(),
        };
        store.bootstrap()?;
        Ok(store)
    }

    fn bootstrap(&self) -> Result<(), StoreError> {
        self.conn.execute_batch(SCHEMA)?;
        self.reconcile()
    }

    #[must_use]
    pub fn opus_root(&self) -> &Path {
        &self.opus_root
    }

    pub fn save_project(&self, row: &ProjectRow) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO project (opus_id, title, aspect_ratio, style_id, status, session_id)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL)
             ON CONFLICT(opus_id) DO UPDATE SET
                title = excluded.title,
                aspect_ratio = project.aspect_ratio,
                style_id = excluded.style_id,
                status = excluded.status",
            params![row.opus_id, row.title, row.aspect_ratio, row.style_id, row.status],
        )?;
        Ok(())
    }

    pub fn set_aspect(&self, aspect: &str) -> Result<(), StoreError> {
        self.conn
            .execute("UPDATE project SET aspect_ratio = ?1", params![aspect])?;
        Ok(())
    }

    pub fn project(&self) -> Result<Option<ProjectRow>, StoreError> {
        let row = self
            .conn
            .query_row(
                "SELECT opus_id, title, aspect_ratio, style_id, status FROM project LIMIT 1",
                [],
                |row| {
                    Ok(ProjectRow {
                        opus_id: row.get(0)?,
                        title: row.get(1)?,
                        aspect_ratio: row.get(2)?,
                        style_id: row.get(3)?,
                        status: row.get(4)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn ensure_episode(
        &self,
        number: i64,
        title: &str,
        script_rel: &str,
    ) -> Result<String, StoreError> {
        if let Some(existing) = self.episode_by_number(number)? {
            return Ok(existing.id);
        }
        let id = fresh_id("ep");
        self.conn.execute(
            "INSERT INTO episode (id, episode_number, title, source_rel, script_rel, resolution, status, film_rel)
             VALUES (?1, ?2, ?3, NULL, ?4, '720p', 'draft', NULL)",
            params![id, number, title, script_rel],
        )?;
        Ok(id)
    }

    /// Bind one existing manuscript that no episode already points at.
    ///
    /// A taken episode number is retried. The file itself is not rewritten.
    pub(crate) fn bind_manuscript(
        &self,
        title: &str,
        rel: &str,
    ) -> Result<bool, StoreError> {
        for _ in 0..8 {
            if manuscript_linked(&self.conn, rel)? {
                return Ok(false);
            }
            let Some(number) = next_episode_number(&self.conn)? else {
                return Ok(false);
            };
            let id = fresh_id("ep");
            match self.conn.execute(
                "INSERT INTO episode (id, episode_number, title, source_rel, script_rel, resolution, status, film_rel)
                 VALUES (?1, ?2, ?3, ?4, ?4, '720p', 'draft', NULL)",
                params![id, number, title, rel],
            ) {
                Ok(_) => return Ok(true),
                Err(rusqlite::Error::SqliteFailure(error, _))
                    if error.code == rusqlite::ErrorCode::ConstraintViolation => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(false)
    }

    pub fn episodes(&self) -> Result<Vec<EpisodeRow>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT id, episode_number, title, source_rel, script_rel, resolution, status, film_rel
             FROM episode ORDER BY episode_number",
        )?;
        let rows = statement.query_map([], episode_from_row)?;
        let mut episodes = Vec::new();
        for row in rows {
            episodes.push(row?);
        }
        Ok(episodes)
    }

    fn episode_by_number(
        &self,
        number: i64,
    ) -> Result<Option<EpisodeRow>, StoreError> {
        let row = self
            .conn
            .query_row(
                "SELECT id, episode_number, title, source_rel, script_rel, resolution, status, film_rel
                 FROM episode WHERE episode_number = ?1",
                params![number],
                episode_from_row,
            )
            .optional()?;
        Ok(row)
    }

    pub fn upsert_bible(
        &self,
        kind: &str,
        name: &str,
        file_rel: &str,
    ) -> Result<String, StoreError> {
        if let Some(id) = self
            .conn
            .query_row(
                "SELECT id FROM bible_link WHERE kind = ?1 AND name = ?2",
                params![kind, name],
                |row| row.get(0),
            )
            .optional()?
        {
            return Ok(id);
        }
        let id = fresh_id("bib");
        self.conn.execute(
            "INSERT INTO bible_link (id, kind, name, file_rel) VALUES (?1, ?2, ?3, ?4)",
            params![id, kind, name, file_rel],
        )?;
        Ok(id)
    }

    /// Drops character rows that came from speech-verb fragments.
    ///
    /// A row with a picture, a voice, or a storyboard binding stays, even when
    /// the name would no longer be extracted.
    pub fn discard_rejected_characters(&self) -> Result<usize, StoreError> {
        let assets = self.assets()?;
        let mut removed = 0_usize;
        for asset in assets {
            if asset.kind != "character"
                || crate::draft::is_character_name(&asset.name)
            {
                continue;
            }
            if self.bible_backed(&asset.bible_id)? {
                continue;
            }
            self.delete_bible(&asset.bible_id)?;
            removed = removed.saturating_add(1);
        }
        Ok(removed)
    }

    pub fn delete_bible(&self, bible_id: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM segment_styling WHERE bible_id = ?1",
            params![bible_id],
        )?;
        self.conn.execute(
            "DELETE FROM character_styling WHERE bible_id = ?1",
            params![bible_id],
        )?;
        self.conn.execute(
            "DELETE FROM voice_ref WHERE bible_id = ?1",
            params![bible_id],
        )?;
        self.conn.execute(
            "DELETE FROM asset_image WHERE bible_id = ?1",
            params![bible_id],
        )?;
        self.conn.execute(
            "DELETE FROM segment_bind WHERE bible_id = ?1",
            params![bible_id],
        )?;
        self.conn.execute(
            "DELETE FROM bible_link WHERE id = ?1",
            params![bible_id],
        )?;
        Ok(())
    }

    pub fn bible_backed(&self, bible_id: &str) -> Result<bool, StoreError> {
        Ok(self.linked(
            "SELECT 1 FROM asset_image WHERE bible_id = ?1",
            bible_id,
        )? || self
            .linked("SELECT 1 FROM voice_ref WHERE bible_id = ?1", bible_id)?
            || self.linked(
                "SELECT 1 FROM segment_bind WHERE bible_id = ?1",
                bible_id,
            )?
            || self.linked(
                "SELECT 1 FROM character_styling WHERE bible_id = ?1",
                bible_id,
            )?)
    }

    fn linked(&self, sql: &str, bible_id: &str) -> Result<bool, StoreError> {
        let row = self
            .conn
            .query_row(sql, params![bible_id], |_| Ok(()))
            .optional()?;
        Ok(row.is_some())
    }

    pub fn assets(&self) -> Result<Vec<AssetRow>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT bible_link.id, bible_link.kind, bible_link.name, bible_link.file_rel, asset_image.rel_path
             FROM bible_link
             LEFT JOIN asset_image ON asset_image.bible_id = bible_link.id
             ORDER BY bible_link.kind, bible_link.name",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(AssetRow {
                bible_id: row.get(0)?,
                kind: row.get(1)?,
                name: row.get(2)?,
                file_rel: row.get(3)?,
                image_rel: row.get(4)?,
            })
        })?;
        let mut assets = Vec::new();
        for row in rows {
            assets.push(row?);
        }
        Ok(assets)
    }

    pub fn record_voice(
        &self,
        bible_id: &str,
        rel_path: &str,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM voice_ref WHERE bible_id = ?1",
            params![bible_id],
        )?;
        self.conn.execute(
            "INSERT INTO voice_ref (id, bible_id, rel_path, source) VALUES (?1, ?2, ?3, 'speech')",
            params![fresh_id("voi"), bible_id, rel_path],
        )?;
        Ok(())
    }

    pub fn voices(&self) -> Result<Vec<VoiceRow>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT bible_id, rel_path FROM voice_ref ORDER BY bible_id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(VoiceRow {
                bible_id: row.get(0)?,
                rel_path: row.get(1)?,
            })
        })?;
        let mut voices = Vec::new();
        for row in rows {
            voices.push(row?);
        }
        Ok(voices)
    }

    pub fn clear_voice(&self, bible_id: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM voice_ref WHERE bible_id = ?1",
            params![bible_id],
        )?;
        Ok(())
    }

    pub fn record_voice_bytes(
        &self,
        bible_id: &str,
        bytes: &[u8],
        extension: &str,
    ) -> Result<String, StoreError> {
        let hash = hex_hash(bytes);
        let rel = format!("素材/voice/{hash}.{extension}");
        self.write_rel(&rel, bytes)?;
        self.record_voice(bible_id, &rel)?;
        Ok(rel)
    }

    pub fn stylings(
        &self,
        bible_id: &str,
    ) -> Result<Vec<StylingRow>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT id, bible_id, name, styling, image_rel
             FROM character_styling WHERE bible_id = ?1 ORDER BY name",
        )?;
        let rows = statement.query_map(params![bible_id], |row| {
            Ok(StylingRow {
                id: row.get(0)?,
                bible_id: row.get(1)?,
                name: row.get(2)?,
                styling: row.get(3)?,
                image_rel: row.get(4)?,
            })
        })?;
        let mut stylings = Vec::new();
        for row in rows {
            stylings.push(row?);
        }
        Ok(stylings)
    }

    pub fn all_stylings(&self) -> Result<Vec<StylingRow>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT id, bible_id, name, styling, image_rel
             FROM character_styling ORDER BY bible_id, name",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(StylingRow {
                id: row.get(0)?,
                bible_id: row.get(1)?,
                name: row.get(2)?,
                styling: row.get(3)?,
                image_rel: row.get(4)?,
            })
        })?;
        let mut stylings = Vec::new();
        for row in rows {
            stylings.push(row?);
        }
        Ok(stylings)
    }

    pub fn upsert_styling(
        &self,
        bible_id: &str,
        name: &str,
        styling: &str,
    ) -> Result<String, StoreError> {
        if let Some(id) = self
            .conn
            .query_row(
                "SELECT id FROM character_styling WHERE bible_id = ?1 AND name = ?2",
                params![bible_id, name],
                |row| row.get(0),
            )
            .optional()?
        {
            self.conn.execute(
                "UPDATE character_styling SET styling = ?1 WHERE id = ?2",
                params![styling, id],
            )?;
            return Ok(id);
        }
        let id = fresh_id("sty");
        self.conn.execute(
            "INSERT INTO character_styling (id, bible_id, name, styling, image_rel)
             VALUES (?1, ?2, ?3, ?4, NULL)",
            params![id, bible_id, name, styling],
        )?;
        Ok(id)
    }

    pub fn delete_styling(&self, styling_id: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM segment_styling WHERE styling_id = ?1",
            params![styling_id],
        )?;
        self.conn.execute(
            "DELETE FROM character_styling WHERE id = ?1",
            params![styling_id],
        )?;
        Ok(())
    }

    pub fn record_styling_bytes(
        &self,
        styling_id: &str,
        bytes: &[u8],
        extension: &str,
    ) -> Result<String, StoreError> {
        let hash = hex_hash(bytes);
        let rel = format!("素材/images/{hash}.{extension}");
        self.write_rel(&rel, bytes)?;
        let changed = self.conn.execute(
            "UPDATE character_styling SET image_rel = ?1 WHERE id = ?2",
            params![rel, styling_id],
        )?;
        if changed == 0 {
            Err(StoreError::Missing)
        } else {
            Ok(rel)
        }
    }

    pub fn shot_stylings(
        &self,
        segment_id: &str,
    ) -> Result<Vec<(String, String)>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT bible_id, styling_id FROM segment_styling WHERE segment_id = ?1",
        )?;
        let rows = statement.query_map(params![segment_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        let mut picks = Vec::new();
        for row in rows {
            picks.push(row?);
        }
        Ok(picks)
    }

    pub fn set_shot_styling(
        &self,
        segment_id: &str,
        bible_id: &str,
        styling_id: Option<&str>,
    ) -> Result<(), StoreError> {
        if let Some(styling_id) = styling_id {
            self.conn.execute(
                "INSERT INTO segment_styling (segment_id, bible_id, styling_id)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(segment_id, bible_id) DO UPDATE SET styling_id = excluded.styling_id",
                params![segment_id, bible_id, styling_id],
            )?;
        } else {
            self.conn.execute(
                "DELETE FROM segment_styling WHERE segment_id = ?1 AND bible_id = ?2",
                params![segment_id, bible_id],
            )?;
        }
        Ok(())
    }

    pub fn update_duration(
        &self,
        segment_id: &str,
        duration_secs: u32,
    ) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE segment SET duration_secs = ?1 WHERE id = ?2",
            params![i64::from(duration_secs), segment_id],
        )?;
        if changed == 0 {
            Err(StoreError::Missing)
        } else {
            Ok(())
        }
    }

    pub fn update_shot_text(
        &self,
        segment_id: &str,
        description: &str,
        atmosphere: &str,
        video_prompt: &str,
    ) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE segment SET description = ?1, atmosphere = ?2, video_prompt = ?3 WHERE id = ?4",
            params![description, atmosphere, video_prompt, segment_id],
        )?;
        if changed == 0 {
            Err(StoreError::Missing)
        } else {
            Ok(())
        }
    }

    pub fn set_episode_status(
        &self,
        episode_id: &str,
        status: &str,
    ) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE episode SET status = ?1 WHERE id = ?2",
            params![status, episode_id],
        )?;
        if changed == 0 {
            Err(StoreError::Missing)
        } else {
            Ok(())
        }
    }

    pub fn snapshot(&self, id: &str) -> Result<SnapshotRow, StoreError> {
        self.conn
            .query_row(
                "SELECT id, kind, payload FROM snapshot WHERE id = ?1",
                params![id],
                |row| {
                    Ok(SnapshotRow {
                        id: row.get(0)?,
                        kind: row.get(1)?,
                        payload: row.get(2)?,
                    })
                },
            )
            .optional()?
            .ok_or(StoreError::Missing)
    }

    pub fn prune_snapshots(
        &self,
        episode_id: &str,
        kind: &str,
        keep: usize,
    ) -> Result<(), StoreError> {
        let rows = self.snapshots(episode_id, kind)?;
        for row in rows.into_iter().skip(keep) {
            self.conn.execute(
                "DELETE FROM snapshot WHERE id = ?1",
                params![row.id],
            )?;
        }
        Ok(())
    }

    pub fn snapshots(
        &self,
        episode_id: &str,
        kind: &str,
    ) -> Result<Vec<SnapshotRow>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT id, kind, payload FROM snapshot
             WHERE episode_id = ?1 AND kind = ?2 ORDER BY rowid DESC",
        )?;
        let rows = statement.query_map(params![episode_id, kind], |row| {
            Ok(SnapshotRow {
                id: row.get(0)?,
                kind: row.get(1)?,
                payload: row.get(2)?,
            })
        })?;
        let mut snapshots = Vec::new();
        for row in rows {
            snapshots.push(row?);
        }
        Ok(snapshots)
    }

    pub fn record_asset_bytes(
        &self,
        bible_id: &str,
        bytes: &[u8],
        extension: &str,
    ) -> Result<String, StoreError> {
        let hash = hex_hash(bytes);
        let rel = format!("素材/images/{hash}.{extension}");
        self.write_rel(&rel, bytes)?;
        self.conn.execute(
            "DELETE FROM asset_image WHERE bible_id = ?1",
            params![bible_id],
        )?;
        let id = fresh_id("img");
        self.conn.execute(
            "INSERT INTO asset_image (id, bible_id, rel_path, content_hash, thumb_rel)
             VALUES (?1, ?2, ?3, ?4, ?3)",
            params![id, bible_id, rel, hash],
        )?;
        Ok(rel)
    }

    pub fn insert_segment(
        &self,
        draft: &SegmentDraft<'_>,
    ) -> Result<String, StoreError> {
        let number = i64::from(draft.number);
        if let Some(id) = self
            .conn
            .query_row(
                "SELECT id FROM segment WHERE episode_id = ?1 AND segment_number = ?2",
                params![draft.episode_id, number],
                |row| row.get(0),
            )
            .optional()?
        {
            self.conn.execute(
                "UPDATE segment SET title = ?1, shot_type = ?2, angle = ?3, movement = ?4,
                 description = ?5, atmosphere = ?6, video_prompt = ?7, duration_secs = ?8,
                 scene_bible_id = ?9, join_mode = ?10 WHERE id = ?11",
                params![
                    draft.title,
                    draft.shot_type,
                    draft.angle,
                    draft.movement,
                    draft.description,
                    draft.atmosphere,
                    draft.video_prompt,
                    i64::from(draft.duration_secs),
                    draft.scene_bible_id,
                    draft.join_mode,
                    id
                ],
            )?;
            return Ok(id);
        }
        let id = fresh_id("seg");
        self.conn.execute(
            "INSERT INTO segment (
                id, episode_id, segment_number, title, shot_type, angle, movement,
                description, atmosphere, video_prompt, duration_secs, scene_bible_id, join_mode
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                id,
                draft.episode_id,
                number,
                draft.title,
                draft.shot_type,
                draft.angle,
                draft.movement,
                draft.description,
                draft.atmosphere,
                draft.video_prompt,
                i64::from(draft.duration_secs),
                draft.scene_bible_id,
                draft.join_mode
            ],
        )?;
        Ok(id)
    }

    pub fn segment(&self, segment_id: &str) -> Result<SegmentRow, StoreError> {
        self.conn
            .query_row(
                "SELECT id, episode_id, segment_number, title, description, atmosphere, video_prompt,
                        duration_secs, join_mode, scene_bible_id
                 FROM segment WHERE id = ?1",
                params![segment_id],
                segment_from_row,
            )
            .optional()?
            .ok_or(StoreError::Missing)
    }

    pub fn segments(
        &self,
        episode_id: &str,
    ) -> Result<Vec<SegmentRow>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT id, episode_id, segment_number, title, description, atmosphere, video_prompt,
                    duration_secs, join_mode, scene_bible_id
             FROM segment WHERE episode_id = ?1 ORDER BY segment_number",
        )?;
        let rows =
            statement.query_map(params![episode_id], segment_from_row)?;
        let mut segments = Vec::new();
        for row in rows {
            segments.push(row?);
        }
        Ok(segments)
    }

    pub fn clear_board(&self, episode_id: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM take WHERE segment_id IN (
                SELECT id FROM segment WHERE episode_id = ?1
             )",
            params![episode_id],
        )?;
        self.conn.execute(
            "DELETE FROM segment_styling WHERE segment_id IN (
                SELECT id FROM segment WHERE episode_id = ?1
             )",
            params![episode_id],
        )?;
        self.conn.execute(
            "DELETE FROM segment_bind WHERE segment_id IN (
                SELECT id FROM segment WHERE episode_id = ?1
             )",
            params![episode_id],
        )?;
        self.conn.execute(
            "DELETE FROM segment WHERE episode_id = ?1",
            params![episode_id],
        )?;
        Ok(())
    }

    pub fn point_source(
        &self,
        episode_id: &str,
        source_rel: &str,
    ) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE episode SET source_rel = ?1 WHERE id = ?2",
            params![source_rel, episode_id],
        )?;
        if changed == 0 {
            Err(StoreError::Missing)
        } else {
            Ok(())
        }
    }

    pub fn point_script(
        &self,
        episode_id: &str,
        script_rel: &str,
    ) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE episode
             SET source_rel = COALESCE(source_rel, script_rel), script_rel = ?1
             WHERE id = ?2",
            params![script_rel, episode_id],
        )?;
        if changed == 0 {
            Err(StoreError::Missing)
        } else {
            Ok(())
        }
    }

    pub fn bind_segment(
        &self,
        segment_id: &str,
        bible_id: &str,
        kind: &str,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO segment_bind (segment_id, bible_id, kind) VALUES (?1, ?2, ?3)
             ON CONFLICT(segment_id, bible_id) DO UPDATE SET kind = excluded.kind",
            params![segment_id, bible_id, kind],
        )?;
        Ok(())
    }

    pub fn bindings(
        &self,
        segment_id: &str,
    ) -> Result<Vec<(String, String)>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT bible_link.name, segment_bind.kind
             FROM segment_bind
             JOIN bible_link ON bible_link.id = segment_bind.bible_id
             WHERE segment_bind.segment_id = ?1
             ORDER BY segment_bind.kind, bible_link.name",
        )?;
        let rows = statement.query_map(params![segment_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        let mut bindings = Vec::new();
        for row in rows {
            bindings.push(row?);
        }
        Ok(bindings)
    }

    pub fn bind_rows(
        &self,
        segment_id: &str,
    ) -> Result<Vec<BindRow>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT bible_link.id, bible_link.name, segment_bind.kind
             FROM segment_bind
             JOIN bible_link ON bible_link.id = segment_bind.bible_id
             WHERE segment_bind.segment_id = ?1
             ORDER BY segment_bind.kind, bible_link.name",
        )?;
        let rows = statement.query_map(params![segment_id], |row| {
            Ok(BindRow {
                bible_id: row.get(0)?,
                name: row.get(1)?,
                kind: row.get(2)?,
            })
        })?;
        let mut bindings = Vec::new();
        for row in rows {
            bindings.push(row?);
        }
        Ok(bindings)
    }

    pub fn unbind_segment(
        &self,
        segment_id: &str,
        bible_id: &str,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM segment_bind WHERE segment_id = ?1 AND bible_id = ?2",
            params![segment_id, bible_id],
        )?;
        Ok(())
    }

    pub fn unbind_kind(
        &self,
        segment_id: &str,
        kind: &str,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM segment_bind WHERE segment_id = ?1 AND kind = ?2",
            params![segment_id, kind],
        )?;
        Ok(())
    }

    pub fn set_scene_bible_id(
        &self,
        segment_id: &str,
        scene_bible_id: Option<&str>,
    ) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE segment SET scene_bible_id = ?1 WHERE id = ?2",
            params![scene_bible_id, segment_id],
        )?;
        if changed == 0 {
            Err(StoreError::Missing)
        } else {
            Ok(())
        }
    }

    pub fn update_video_prompt(
        &self,
        segment_id: &str,
        video_prompt: &str,
    ) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE segment SET video_prompt = ?1 WHERE id = ?2",
            params![video_prompt, segment_id],
        )?;
        if changed == 0 {
            Err(StoreError::Missing)
        } else {
            Ok(())
        }
    }

    pub fn enqueue_payload(
        &self,
        kind: &str,
        episode_id: Option<&str>,
        segment_id: Option<&str>,
        bible_id: Option<&str>,
        payload_json: &str,
        force: bool,
    ) -> Result<String, StoreError> {
        let payload_hash = hex_hash(payload_json.as_bytes());
        if !force {
            let blocked = self.conn.query_row(
                "SELECT COUNT(*) FROM media_task
                     WHERE payload_hash = ?1 AND fault = 'submission_unknown'",
                params![payload_hash],
                |row| row.get::<_, i64>(0),
            )?;
            if blocked > 0 {
                return Err(StoreError::UnknownSubmit);
            }
        }
        let id = fresh_id("tsk");
        self.conn.execute(
            "INSERT INTO media_task (
                id, kind, stage, fault, episode_id, segment_id, bible_id, payload_json,
                payload_hash, upstream_id, result_url, rel_path, credits_consumed, error_text, attempts
             ) VALUES (?1, ?2, 'queued', NULL, ?3, ?4, ?5, ?6, ?7, NULL, NULL, NULL, 0, NULL, 0)",
            params![id, kind, episode_id, segment_id, bible_id, payload_json, payload_hash],
        )?;
        self.dismiss_resolved_tasks()?;
        Ok(id)
    }

    /// Hides finished failures that no longer need a dock row.
    ///
    /// Cancelled work leaves at once. A later retry for the same reference
    /// image or shot also retires the older failure. The latest unresolved
    /// failure stays so the reason remains visible.
    pub fn dismiss_resolved_tasks(&self) -> Result<(), StoreError> {
        self.conn.execute_batch(
            "UPDATE media_task SET stage = 'dismissed'
             WHERE stage = 'failed' AND (
                fault = 'interrupted' OR error_text = 'cancelled'
                OR EXISTS (
                    SELECT 1 FROM media_task AS newer
                    WHERE newer.rowid > media_task.rowid
                      AND newer.stage != 'dismissed'
                      AND (
                        (
                            media_task.bible_id IS NOT NULL
                            AND newer.bible_id = media_task.bible_id
                        )
                        OR (
                            media_task.segment_id IS NOT NULL
                            AND newer.segment_id = media_task.segment_id
                        )
                      )
                )
             );",
        )?;
        Ok(())
    }

    pub fn mark_submitting(&self, task_id: &str) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE media_task SET stage = 'submitting', attempts = attempts + 1
             WHERE id = ?1 AND stage = 'queued'",
            params![task_id],
        )?;
        if changed == 0 {
            return Err(StoreError::Missing);
        }
        Ok(())
    }

    pub fn note_upstream(
        &self,
        task_id: &str,
        upstream_id: i64,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE media_task SET stage = 'polling', upstream_id = ?2, fault = NULL
             WHERE id = ?1",
            params![task_id, upstream_id],
        )?;
        Ok(())
    }

    pub fn note_result_url(
        &self,
        task_id: &str,
        url: &str,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE media_task SET stage = 'downloading', result_url = ?2, error_text = NULL WHERE id = ?1",
            params![task_id, url],
        )?;
        Ok(())
    }

    pub fn note_progress(
        &self,
        task_id: &str,
        message: &str,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE media_task SET error_text = ?2 WHERE id = ?1 AND stage = 'polling'",
            params![task_id, message],
        )?;
        Ok(())
    }

    pub fn note_credits(
        &self,
        task_id: &str,
        credits: i64,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE media_task SET credits_consumed = ?2 WHERE id = ?1",
            params![task_id, credits],
        )?;
        Ok(())
    }

    pub fn complete_file(
        &self,
        task_id: &str,
        rel_path: &str,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE media_task SET stage = 'completed', rel_path = ?2, fault = NULL, error_text = NULL
             WHERE id = ?1",
            params![task_id, rel_path],
        )?;
        self.dismiss_resolved_tasks()?;
        Ok(())
    }

    pub fn fail_task(
        &self,
        task_id: &str,
        fault: TaskFault,
        message: &str,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE media_task SET stage = 'failed', fault = ?2, error_text = ?3 WHERE id = ?1",
            params![task_id, fault.as_str(), message],
        )?;
        self.dismiss_resolved_tasks()?;
        Ok(())
    }

    pub fn requeue_submit(&self, task_id: &str) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE media_task SET stage = 'queued', fault = NULL
             WHERE id = ?1 AND stage = 'submitting' AND upstream_id IS NULL",
            params![task_id],
        )?;
        if changed == 0 {
            return Err(StoreError::Missing);
        }
        Ok(())
    }

    pub fn requeue_download(&self, task_id: &str) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE media_task SET stage = 'downloading', fault = NULL,
                    error_text = NULL, attempts = 1
             WHERE id = ?1 AND result_url IS NOT NULL",
            params![task_id],
        )?;
        if changed == 0 {
            return Err(StoreError::Missing);
        }
        Ok(())
    }

    /// Puts a failed delivery back on the download queue without resetting
    /// the attempt count, so automatic resume still has a ceiling.
    pub fn resume_download(&self, task_id: &str) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE media_task SET stage = 'downloading', fault = NULL,
                    error_text = NULL
             WHERE id = ?1 AND result_url IS NOT NULL AND stage = 'failed'",
            params![task_id],
        )?;
        if changed == 0 {
            return Err(StoreError::Missing);
        }
        Ok(())
    }

    pub fn note_delivery_retry(&self, task_id: &str) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE media_task SET stage = 'downloading', fault = NULL,
                    error_text = 'download retrying', attempts = attempts + 1
             WHERE id = ?1 AND result_url IS NOT NULL",
            params![task_id],
        )?;
        if changed == 0 {
            return Err(StoreError::Missing);
        }
        Ok(())
    }

    pub fn finish_delivery_attempts(
        &self,
        task_id: &str,
        floor: i64,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE media_task SET attempts = MAX(attempts, ?2) WHERE id = ?1",
            params![task_id, floor],
        )?;
        Ok(())
    }

    pub fn task(&self, task_id: &str) -> Result<TaskRow, StoreError> {
        self.conn
            .query_row(
                "SELECT id, kind, stage, fault, episode_id, segment_id, bible_id, payload_json,
                        payload_hash, upstream_id, result_url, rel_path, credits_consumed,
                        error_text, attempts
                 FROM media_task WHERE id = ?1",
                params![task_id],
                task_from_row,
            )
            .optional()?
            .ok_or(StoreError::Missing)
    }

    pub fn open_tasks(&self) -> Result<Vec<TaskRow>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT id, kind, stage, fault, episode_id, segment_id, bible_id, payload_json,
                    payload_hash, upstream_id, result_url, rel_path, credits_consumed,
                    error_text, attempts
             FROM media_task
             WHERE stage NOT IN ('completed', 'dismissed')
             ORDER BY rowid",
        )?;
        let rows = statement.query_map([], task_from_row)?;
        let mut tasks = Vec::new();
        for row in rows {
            tasks.push(row?);
        }
        Ok(tasks)
    }

    pub fn queued_tasks(&self) -> Result<Vec<TaskRow>, StoreError> {
        self.tasks_in_stage(TaskStage::Queued)
    }

    pub fn tasks_in_stage(
        &self,
        stage: TaskStage,
    ) -> Result<Vec<TaskRow>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT id, kind, stage, fault, episode_id, segment_id, bible_id, payload_json,
                    payload_hash, upstream_id, result_url, rel_path, credits_consumed,
                    error_text, attempts
             FROM media_task WHERE stage = ?1 ORDER BY rowid",
        )?;
        let rows =
            statement.query_map(params![stage.as_str()], task_from_row)?;
        let mut tasks = Vec::new();
        for row in rows {
            tasks.push(row?);
        }
        Ok(tasks)
    }

    pub fn add_take(
        &self,
        segment_id: &str,
        rel_path: &str,
        poster_rel: Option<&str>,
        upstream_id: Option<i64>,
        credits: i64,
        primary: bool,
    ) -> Result<String, StoreError> {
        if primary {
            self.conn.execute(
                "UPDATE take SET is_primary = 0 WHERE segment_id = ?1",
                params![segment_id],
            )?;
        }
        let id = fresh_id("take");
        self.conn.execute(
            "INSERT INTO take (id, segment_id, rel_path, poster_rel, upstream_id, credits_consumed, is_primary)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                segment_id,
                rel_path,
                poster_rel,
                upstream_id,
                credits,
                i64::from(primary)
            ],
        )?;
        Ok(id)
    }

    pub fn adopt_take(&self, take_id: &str) -> Result<(), StoreError> {
        let segment_id: String = self
            .conn
            .query_row(
                "SELECT segment_id FROM take WHERE id = ?1",
                params![take_id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::Missing)?;
        self.conn.execute(
            "UPDATE take SET is_primary = 0 WHERE segment_id = ?1",
            params![segment_id],
        )?;
        self.conn.execute(
            "UPDATE take SET is_primary = 1 WHERE id = ?1",
            params![take_id],
        )?;
        Ok(())
    }

    pub fn delete_take(&self, take_id: &str) -> Result<(), StoreError> {
        let primary: i64 = self
            .conn
            .query_row(
                "SELECT is_primary FROM take WHERE id = ?1",
                params![take_id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::Missing)?;
        if primary != 0 {
            return Err(StoreError::Missing);
        }
        self.conn
            .execute("DELETE FROM take WHERE id = ?1", params![take_id])?;
        Ok(())
    }

    pub fn takes(&self, segment_id: &str) -> Result<Vec<TakeRow>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT id, segment_id, rel_path, poster_rel, credits_consumed, is_primary
             FROM take WHERE segment_id = ?1 ORDER BY rowid",
        )?;
        let rows = statement.query_map(params![segment_id], |row| {
            Ok(TakeRow {
                id: row.get(0)?,
                segment_id: row.get(1)?,
                rel_path: row.get(2)?,
                poster_rel: row.get(3)?,
                credits_consumed: row.get(4)?,
                is_primary: row.get::<_, i64>(5)? == 1,
            })
        })?;
        let mut takes = Vec::new();
        for row in rows {
            takes.push(row?);
        }
        Ok(takes)
    }

    pub fn all_takes(&self) -> Result<Vec<TakeRow>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT id, segment_id, rel_path, poster_rel, credits_consumed, is_primary
             FROM take ORDER BY rowid",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(TakeRow {
                id: row.get(0)?,
                segment_id: row.get(1)?,
                rel_path: row.get(2)?,
                poster_rel: row.get(3)?,
                credits_consumed: row.get(4)?,
                is_primary: row.get::<_, i64>(5)? == 1,
            })
        })?;
        let mut takes = Vec::new();
        for row in rows {
            takes.push(row?);
        }
        Ok(takes)
    }

    pub fn set_take_poster(
        &self,
        take_id: &str,
        poster_rel: &str,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE take SET poster_rel = ?1 WHERE id = ?2",
            params![poster_rel, take_id],
        )?;
        Ok(())
    }

    pub fn primary_take(
        &self,
        segment_id: &str,
    ) -> Result<Option<TakeRow>, StoreError> {
        let takes = self.takes(segment_id)?;
        Ok(takes
            .iter()
            .find(|take| take.is_primary)
            .cloned()
            .or_else(|| takes.into_iter().next()))
    }

    pub fn queue_export(
        &self,
        episode_id: &str,
        segment_ids_json: &str,
        burn_subtitles: bool,
    ) -> Result<String, StoreError> {
        let id = fresh_id("exp");
        self.conn.execute(
            "INSERT INTO export_job (id, episode_id, segment_ids_json, burn_subtitles, film_rel, status)
             VALUES (?1, ?2, ?3, ?4, NULL, 'queued')",
            params![id, episode_id, segment_ids_json, i64::from(burn_subtitles)],
        )?;
        Ok(id)
    }

    pub fn films(&self, episode_id: &str) -> Result<Vec<FilmRow>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT id, film_rel, status FROM export_job WHERE episode_id = ?1 ORDER BY rowid",
        )?;
        let rows = statement.query_map(params![episode_id], |row| {
            Ok(FilmRow {
                id: row.get(0)?,
                film_rel: row.get(1)?,
                status: row.get(2)?,
            })
        })?;
        let mut films = Vec::new();
        for row in rows {
            films.push(row?);
        }
        Ok(films)
    }

    pub fn queued_exports(&self) -> Result<Vec<ExportRow>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT id, episode_id, segment_ids_json, burn_subtitles
             FROM export_job WHERE status = 'queued' ORDER BY rowid",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(ExportRow {
                id: row.get(0)?,
                episode_id: row.get(1)?,
                segment_ids_json: row.get(2)?,
                burn_subtitles: row.get::<_, i64>(3)? == 1,
            })
        })?;
        let mut exports = Vec::new();
        for row in rows {
            exports.push(row?);
        }
        Ok(exports)
    }

    pub fn mark_export_running(
        &self,
        export_id: &str,
    ) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE export_job SET status = 'running' WHERE id = ?1",
            params![export_id],
        )?;
        if changed == 0 {
            Err(StoreError::Missing)
        } else {
            Ok(())
        }
    }

    pub fn fail_export(&self, export_id: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE export_job SET status = 'failed' WHERE id = ?1",
            params![export_id],
        )?;
        Ok(())
    }

    pub fn finish_export(
        &self,
        export_id: &str,
        episode_id: &str,
        film_rel: &str,
    ) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE export_job SET status = 'completed', film_rel = ?2 WHERE id = ?1",
            params![export_id, film_rel],
        )?;
        if changed == 0 {
            return Err(StoreError::Missing);
        }
        self.conn.execute(
            "UPDATE episode SET film_rel = ?2, status = 'completed' WHERE id = ?1",
            params![episode_id, film_rel],
        )?;
        Ok(())
    }

    pub fn delete_film(&self, export_id: &str) -> Result<(), StoreError> {
        let (episode_id, film_rel, status): (String, Option<String>, String) =
            self.conn
                .query_row(
                    "SELECT episode_id, film_rel, status FROM export_job WHERE id = ?1",
                    params![export_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?
                .ok_or(StoreError::Missing)?;
        if status == "running" {
            return Err(StoreError::Missing);
        }
        if let Some(rel) = film_rel.as_deref().filter(|rel| !rel.is_empty()) {
            self.remove_rel_if_present(rel)?;
            self.remove_rel_if_present(&format!("{rel}.jpg"))?;
        }
        self.remove_rel_if_present(&format!("成片/{export_id}-subs.srt"))?;
        self.conn.execute(
            "DELETE FROM export_job WHERE id = ?1",
            params![export_id],
        )?;
        self.reconcile_episode_film(&episode_id)
    }

    fn reconcile_episode_film(
        &self,
        episode_id: &str,
    ) -> Result<(), StoreError> {
        let next = self.films(episode_id)?.into_iter().rev().find_map(|film| {
            if film.status != "completed" {
                return None;
            }
            let rel = film.film_rel.filter(|rel| !rel.is_empty())?;
            self.absolute_rel(&rel)
                .is_some_and(|path| fs::is_file(&path))
                .then_some(rel)
        });
        if let Some(rel) = next {
            self.conn.execute(
                "UPDATE episode SET film_rel = ?2 WHERE id = ?1",
                params![episode_id, rel],
            )?;
        } else {
            self.conn.execute(
                "UPDATE episode SET film_rel = NULL WHERE id = ?1",
                params![episode_id],
            )?;
        }
        Ok(())
    }

    fn remove_rel_if_present(&self, rel: &str) -> Result<(), StoreError> {
        let Some(path) = self.absolute_rel(rel) else {
            return Err(StoreError::Path);
        };
        if fs::is_file(&path) {
            fs::remove_file(path)?;
        }
        Ok(())
    }

    pub fn save_snapshot(
        &self,
        episode_id: &str,
        kind: &str,
        payload: &str,
    ) -> Result<String, StoreError> {
        let id = fresh_id("snap");
        self.conn.execute(
            "INSERT INTO snapshot (id, episode_id, kind, payload) VALUES (?1, ?2, ?3, ?4)",
            params![id, episode_id, kind, payload],
        )?;
        Ok(id)
    }

    pub fn push_wake(
        &self,
        ready: i64,
        attention: i64,
    ) -> Result<String, StoreError> {
        let event_id = fresh_id("wake");
        self.conn.execute(
            "INSERT INTO wake (event_id, ready, attention, delivered) VALUES (?1, ?2, ?3, 0)",
            params![event_id, ready, attention],
        )?;
        Ok(event_id)
    }

    pub fn pending_wakes(&self) -> Result<Vec<WakeRow>, StoreError> {
        let mut statement = self.conn.prepare(
            "SELECT event_id, ready, attention FROM wake WHERE delivered = 0 ORDER BY rowid",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(WakeRow {
                event_id: row.get(0)?,
                ready: row.get(1)?,
                attention: row.get(2)?,
            })
        })?;
        let mut wakes = Vec::new();
        for row in rows {
            wakes.push(row?);
        }
        Ok(wakes)
    }

    pub fn deliver_wakes(&self) -> Result<(), StoreError> {
        self.conn
            .execute("UPDATE wake SET delivered = 1 WHERE delivered = 0", [])?;
        Ok(())
    }

    pub fn write_rel(
        &self,
        rel: &str,
        bytes: &[u8],
    ) -> Result<PathBuf, StoreError> {
        let path = safe_join(&self.opus_root, rel)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        atomic_write(&path, bytes)?;
        Ok(path)
    }

    pub fn read_rel(&self, rel: &str) -> Result<Vec<u8>, StoreError> {
        let path = safe_join(&self.opus_root, rel)?;
        Ok(fs::read(path)?)
    }

    #[must_use]
    pub fn absolute_rel(&self, rel: &str) -> Option<PathBuf> {
        safe_join(&self.opus_root, rel).ok()
    }
}

fn segment_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SegmentRow> {
    Ok(SegmentRow {
        id: row.get(0)?,
        episode_id: row.get(1)?,
        segment_number: row.get(2)?,
        title: row.get(3)?,
        description: row.get(4)?,
        atmosphere: row.get(5)?,
        video_prompt: row.get(6)?,
        duration_secs: row.get(7)?,
        join_mode: row.get(8)?,
        scene_bible_id: row.get(9)?,
    })
}

fn manuscript_linked(conn: &Connection, rel: &str) -> Result<bool, StoreError> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM episode WHERE script_rel = ?1 OR source_rel = ?1",
        params![rel],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn next_episode_number(conn: &Connection) -> Result<Option<i64>, StoreError> {
    let max: Option<i64> =
        conn.query_row("SELECT MAX(episode_number) FROM episode", [], |row| {
            row.get(0)
        })?;
    Ok(match max {
        None => Some(1),
        Some(value) => value.checked_add(1),
    })
}

fn episode_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EpisodeRow> {
    Ok(EpisodeRow {
        id: row.get(0)?,
        episode_number: row.get(1)?,
        title: row.get(2)?,
        source_rel: row.get(3)?,
        script_rel: row.get(4)?,
        resolution: row.get(5)?,
        status: row.get(6)?,
        film_rel: row.get(7)?,
    })
}

fn task_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRow> {
    let stage_text: String = row.get(2)?;
    let fault_text: Option<String> = row.get(3)?;
    Ok(TaskRow {
        id: row.get(0)?,
        kind: row.get(1)?,
        stage: TaskStage::parse(&stage_text).unwrap_or(TaskStage::Failed),
        fault: fault_text.as_deref().and_then(TaskFault::parse),
        episode_id: row.get(4)?,
        segment_id: row.get(5)?,
        bible_id: row.get(6)?,
        payload_json: row.get(7)?,
        payload_hash: row.get(8)?,
        upstream_id: row.get(9)?,
        result_url: row.get(10)?,
        rel_path: row.get(11)?,
        credits_consumed: row.get(12)?,
        error_text: row.get(13)?,
        attempts: row.get(14)?,
    })
}

fn fresh_id(prefix: &str) -> String {
    format!("{prefix}-{}", Uuid::now_v7().simple())
}

fn push_hex(text: &mut String, byte: u8) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    text.push(char::from(HEX[usize::from(byte >> 4)]));
    text.push(char::from(HEX[usize::from(byte & 0x0f)]));
}

fn hex_hash(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut text = String::with_capacity(digest.len() * 2);
    for byte in digest {
        push_hex(&mut text, byte);
    }
    text
}

fn safe_join(root: &Path, rel: &str) -> Result<PathBuf, StoreError> {
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.starts_with('\\')
        || rel.contains(':')
        || rel.split(['/', '\\']).any(|part| part == "..")
    {
        return Err(StoreError::Path);
    }
    Ok(root.join(rel))
}

#[cfg(test)]
mod tests {
    use super::ProductionStore;

    fn temp_root(label: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        std::env::temp_dir()
            .join(format!("flowy-{label}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn deleting_a_film_removes_the_file_and_keeps_the_latest_remaining_cut() {
        let root = temp_root("delete-film");
        let store = ProductionStore::open_memory(&root).expect("store");
        let episode = store
            .ensure_episode(1, "第一集", "剧本/ep01.md")
            .expect("episode");
        let first = store
            .queue_export(&episode, "[\"seg-a\"]", false)
            .expect("first");
        let second = store
            .queue_export(&episode, "[\"seg-a\"]", false)
            .expect("second");
        store
            .write_rel(&format!("成片/{first}.mp4"), b"one")
            .expect("first file");
        store
            .write_rel(&format!("成片/{second}.mp4"), b"two")
            .expect("second file");
        store
            .finish_export(&first, &episode, &format!("成片/{first}.mp4"))
            .expect("finish first");
        store
            .finish_export(&second, &episode, &format!("成片/{second}.mp4"))
            .expect("finish second");
        store.delete_film(&second).expect("delete second");
        assert!(
            store
                .absolute_rel(&format!("成片/{second}.mp4"))
                .is_some_and(|path| !flowy_core::fs::is_file(path))
        );
        let films = store.films(&episode).expect("films");
        assert_eq!(films.len(), 1);
        assert_eq!(films[0].id, first);
        let kept = store
            .episodes()
            .expect("episodes")
            .into_iter()
            .find(|row| row.id == episode)
            .expect("episode row");
        assert_eq!(
            kept.film_rel.as_deref(),
            Some(format!("成片/{first}.mp4").as_str())
        );
        store.delete_film(&first).expect("delete first");
        assert_eq!(store.films(&episode).expect("empty"), []);
        let cleared = store
            .episodes()
            .expect("episodes")
            .into_iter()
            .find(|row| row.id == episode)
            .expect("episode row");
        assert_eq!(cleared.film_rel, None);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_running_film_cannot_be_deleted() {
        let root = temp_root("running-film");
        let store = ProductionStore::open_memory(&root).expect("store");
        let episode = store
            .ensure_episode(1, "第一集", "剧本/ep01.md")
            .expect("episode");
        let job = store
            .queue_export(&episode, "[\"seg-a\"]", false)
            .expect("job");
        store.mark_export_running(&job).expect("running");
        assert!(store.delete_film(&job).is_err());
        assert_eq!(store.films(&episode).expect("films").len(), 1);
        let _ = std::fs::remove_dir_all(root);
    }
}
