//! `.nomivimax` archives. Canvas packages are refused.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{ZipArchive, ZipWriter};

use crate::error::{VimaxError, VimaxResult};
use crate::session::{SessionRecord, SessionStore};

pub const ARCHIVE_EXTENSION: &str = "nomivimax";
pub const CANVAS_EXTENSION: &str = "nomiccanvas";
const MAX_ENTRIES: usize = 50_000;
const MAX_ENTRY_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 8 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Manifest {
    version: u32,
    app: String,
    #[serde(default)]
    exported_at: String,
    session_id: String,
    workflow: String,
    title: String,
}

pub fn refuse_if_canvas(path: &Path) -> VimaxResult<()> {
    let name = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name == CANVAS_EXTENSION {
        return Err(VimaxError::InvalidParams(
            "canvas packages are not supported".into(),
        ));
    }
    Ok(())
}

pub fn export_session(
    store: &SessionStore,
    session_id: &str,
    dest: &Path,
) -> VimaxResult<()> {
    let record = store.get(session_id)?;
    let working = crate::layout::session_root(Path::new(&record.working_dir));
    let file = flowy_core::fs::create(dest)?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default();
    let manifest = Manifest {
        version: 1,
        app: "nomifun-vimax".into(),
        exported_at: chrono::Local::now().to_rfc3339(),
        session_id: record.session_id.clone(),
        workflow: record.workflow.as_str().into(),
        title: record.title.clone(),
    };
    zip.start_file("manifest.json", options)
        .map_err(|error| VimaxError::msg(error.to_string()))?;
    zip.write_all(&serde_json::to_vec_pretty(&manifest)?)
        .map_err(VimaxError::from)?;
    zip.start_file("session.json", options)
        .map_err(|error| VimaxError::msg(error.to_string()))?;
    zip.write_all(&serde_json::to_vec_pretty(&record)?)
        .map_err(VimaxError::from)?;
    add_dir(&mut zip, &working, "working", options)?;
    zip.finish()
        .map_err(|error| VimaxError::msg(error.to_string()))?;
    Ok(())
}

pub fn import_archive(
    store: &SessionStore,
    archive: &Path,
) -> VimaxResult<SessionRecord> {
    refuse_if_canvas(archive)?;
    let file = flowy_core::fs::open(archive)?;
    let mut zip = ZipArchive::new(file)
        .map_err(|error| VimaxError::msg(error.to_string()))?;
    if zip.by_name("canvas.json").is_ok() {
        return Err(VimaxError::InvalidParams(
            "canvas packages are not supported".into(),
        ));
    }
    if let Ok(mut manifest_file) = zip.by_name("manifest.json") {
        let mut manifest_json = String::new();
        manifest_file
            .read_to_string(&mut manifest_json)
            .map_err(VimaxError::from)?;
        let manifest: Manifest = serde_json::from_str(&manifest_json)?;
        if manifest.app != "nomifun-vimax" {
            return Err(VimaxError::InvalidParams(format!(
                "unsupported archive app '{}'",
                manifest.app
            )));
        }
        if manifest.version != 1 {
            return Err(VimaxError::InvalidParams(
                "unsupported archive version".into(),
            ));
        }
    }
    let mut session_json = String::new();
    zip.by_name("session.json")
        .map_err(|error| VimaxError::msg(error.to_string()))?
        .read_to_string(&mut session_json)
        .map_err(VimaxError::from)?;
    let mut record: SessionRecord = serde_json::from_str(&session_json)?;
    let created = store.create(crate::domain::CreateSession {
        workflow: record.workflow,
        title: record.title.clone(),
        idea: record.idea.clone(),
        script: record.script.clone(),
        novel_text: record.novel_text.clone(),
        user_requirement: record.user_requirement.clone(),
        style: record.style.clone(),
        aspect_ratio: record.aspect_ratio.clone(),
        llm_model: record.llm_model.clone(),
        image_model: record.image_model.clone(),
        video_model: record.video_model.clone(),
        resolution: record.resolution.clone(),
        render_mode: record.render_mode.clone(),
        auto_plan: false,
        vertical_skill_ids: record.vertical_skill_ids.clone(),
        target_duration_secs: record.target_duration_secs,
        fps: record.fps,
    })?;
    let film = PathBuf::from(&created.working_dir);
    let session = crate::layout::session_root(&film);
    let nested = zip_has_session_layout(&mut zip);
    let dest = if nested { session } else { film };
    if zip.len() > MAX_ENTRIES {
        return Err(VimaxError::InvalidParams(
            "archive has too many entries".into(),
        ));
    }
    let mut total = 0_u64;
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|error| VimaxError::msg(error.to_string()))?;
        let name = entry.name().replace('\\', "/");
        let Some(rel) = name.strip_prefix("working/") else {
            continue;
        };
        if rel.is_empty()
            || rel.contains("..")
            || rel.contains('\0')
            || Path::new(rel).is_absolute()
        {
            return Err(VimaxError::InvalidParams(
                "archive contains an unsafe path".into(),
            ));
        }
        let out = dest.join(rel);
        if entry.is_dir() {
            flowy_core::fs::create_dir_all(&out)?;
            continue;
        }
        if entry.size() > MAX_ENTRY_BYTES {
            return Err(VimaxError::InvalidParams(
                "archive entry is too large".into(),
            ));
        }
        total = total.saturating_add(entry.size());
        if total > MAX_TOTAL_BYTES {
            return Err(VimaxError::InvalidParams(
                "archive is too large".into(),
            ));
        }
        if let Some(parent) = out.parent() {
            flowy_core::fs::create_dir_all(parent)?;
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).map_err(VimaxError::from)?;
        flowy_core::fs::write(&out, bytes)?;
    }
    record.session_id = created.session_id;
    record.working_dir = created.working_dir;
    store.update(&record)?;
    let film_root = crate::layout::film_root(&dest, record.workflow);
    let _ = crate::path_remap::remap_working_dir(&film_root);
    let _ = crate::film::restore_session_live_film(&film_root);
    store.get(&record.session_id)
}

fn zip_has_session_layout<R: std::io::Read + std::io::Seek>(
    zip: &mut ZipArchive<R>,
) -> bool {
    for index in 0..zip.len() {
        let Ok(entry) = zip.by_index(index) else {
            continue;
        };
        let name = entry.name().replace('\\', "/");
        if name.starts_with("working/references/")
            || name.starts_with("working/idea2video/")
            || name.starts_with("working/script2video/")
            || name.starts_with("working/novel2video/")
            || name == "working/run_status.json"
        {
            return true;
        }
    }
    false
}

fn add_dir<W: Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    dir: &Path,
    prefix: &str,
    options: SimpleFileOptions,
) -> VimaxResult<()> {
    add_dir_capped(zip, dir, prefix, options, &mut 0, &mut 0)
}

fn add_dir_capped<W: Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    dir: &Path,
    prefix: &str,
    options: SimpleFileOptions,
    entries: &mut usize,
    total: &mut u64,
) -> VimaxResult<()> {
    if !flowy_core::fs::is_dir(dir) {
        return Ok(());
    }
    for entry in flowy_core::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = format!("{prefix}/{}", entry.file_name().to_string_lossy());
        if flowy_core::fs::is_symlink(&path) {
            return Err(VimaxError::InvalidParams(
                "archive refuses symbolic links".into(),
            ));
        }
        if flowy_core::fs::is_dir(&path) {
            add_dir_capped(zip, &path, &name, options, entries, total)?;
            continue;
        }
        *entries = entries.saturating_add(1);
        if *entries > MAX_ENTRIES {
            return Err(VimaxError::InvalidParams(
                "archive has too many entries".into(),
            ));
        }
        let size = flowy_core::fs::metadata(&path)?.len();
        if size > MAX_ENTRY_BYTES {
            return Err(VimaxError::InvalidParams(
                "archive entry is too large".into(),
            ));
        }
        *total = total.saturating_add(size);
        if *total > MAX_TOTAL_BYTES {
            return Err(VimaxError::InvalidParams(
                "archive is too large".into(),
            ));
        }
        zip.start_file(&name, options)
            .map_err(|error| VimaxError::msg(error.to_string()))?;
        zip.write_all(&flowy_core::fs::read(&path)?)
            .map_err(VimaxError::from)?;
    }
    Ok(())
}
