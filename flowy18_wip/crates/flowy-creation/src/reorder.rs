//! Crash-safe rename of chapter files.
//!
//! The journal lives outside the opus tree. Scene ids stay inside the files,
//! so a new filename does not change a reference.

use std::io;
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use crate::opus_path::is_forbidden_opus_sidecar;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterMove {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Step {
    from: String,
    staging: String,
    to: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    ToStaging,
    ToFinal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Journal {
    phase: Phase,
    steps: Vec<Step>,
}

pub fn reorder_chapters(
    root: &Path,
    journal: &Path,
    moves: &[ChapterMove],
) -> io::Result<()> {
    if is_forbidden_opus_sidecar(journal) {
        return Err(invalid("the reorder journal cannot live under .flowy"));
    }
    if flowy_core::fs::is_file(journal) {
        return Err(invalid("a reorder is already in progress"));
    }
    let steps = plan(root, moves)?;
    write_journal(
        journal,
        &Journal {
            phase: Phase::ToStaging,
            steps,
        },
    )?;
    if !resume_reorder(root, journal)? {
        return Err(invalid("the reorder journal disappeared"));
    }
    Ok(())
}

pub fn resume_reorder(root: &Path, journal: &Path) -> io::Result<bool> {
    if !flowy_core::fs::is_file(journal) {
        return Ok(false);
    }
    let bytes = flowy_core::fs::read(journal)?;
    let mut body: Journal =
        serde_json::from_slice(&bytes).map_err(|error| {
            io::Error::new(io::ErrorKind::InvalidData, error.to_string())
        })?;
    if body.phase == Phase::ToStaging {
        move_steps(root, &body.steps, true)?;
        body.phase = Phase::ToFinal;
        write_journal(journal, &body)?;
    }
    move_steps(root, &body.steps, false)?;
    flowy_core::fs::remove_file(journal)?;
    Ok(true)
}

fn plan(root: &Path, moves: &[ChapterMove]) -> io::Result<Vec<Step>> {
    if moves.is_empty() {
        return Err(invalid("nothing to reorder"));
    }
    let mut steps = Vec::new();
    for (index, chapter_move) in moves.iter().enumerate() {
        relative_name(&chapter_move.from)?;
        relative_name(&chapter_move.to)?;
        if chapter_move.from == chapter_move.to {
            return Err(invalid("a chapter cannot move onto itself"));
        }
        let source = root.join(&chapter_move.from);
        if !flowy_core::fs::is_file(&source) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                chapter_move.from.clone(),
            ));
        }
        let staging = staging_name(&chapter_move.from, index)?;
        if flowy_core::fs::is_file(root.join(&staging)) {
            return Err(invalid("a reorder temporary file is in the way"));
        }
        steps.push(Step {
            from: chapter_move.from.clone(),
            staging,
            to: chapter_move.to.clone(),
        });
    }
    for step in &steps {
        let destination_is_source =
            steps.iter().any(|other| other.from == step.to);
        if flowy_core::fs::is_file(root.join(&step.to))
            && !destination_is_source
        {
            return Err(invalid("the destination already has another file"));
        }
    }
    Ok(steps)
}

fn move_steps(root: &Path, steps: &[Step], to_staging: bool) -> io::Result<()> {
    for step in steps {
        let (source_name, destination_name) = if to_staging {
            (step.from.as_str(), step.staging.as_str())
        } else {
            (step.staging.as_str(), step.to.as_str())
        };
        let source = root.join(source_name);
        let destination = root.join(destination_name);
        if flowy_core::fs::is_file(&source) {
            if let Some(parent) = destination.parent() {
                flowy_core::fs::create_dir_all(parent)?;
            }
            flowy_core::fs::rename(&source, &destination)?;
        } else if !flowy_core::fs::is_file(&destination)
            && !flowy_core::fs::is_file(root.join(&step.to))
        {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                source_name.to_string(),
            ));
        }
    }
    Ok(())
}

fn staging_name(from: &str, index: usize) -> io::Result<String> {
    let path = Path::new(from);
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| invalid("the chapter name is not a file"))?;
    let staging = format!("reorder-tmp-{index}-{file_name}");
    let relative = match path.parent() {
        Some(parent) if parent.as_os_str().is_empty() => staging,
        Some(parent) => parent
            .join(staging)
            .to_str()
            .ok_or_else(|| invalid("the staging name is not utf-8"))?
            .replace('\\', "/"),
        None => staging,
    };
    relative_name(&relative)?;
    Ok(relative)
}

fn relative_name(name: &str) -> io::Result<()> {
    let path = Path::new(name);
    let unsafe_part = name.is_empty()
        || path.is_absolute()
        || is_forbidden_opus_sidecar(path)
        || path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir
                    | Component::RootDir
                    | Component::Prefix(_)
            )
        });
    if unsafe_part {
        Err(invalid("chapter paths stay inside the opus folder"))
    } else {
        Ok(())
    }
}

fn write_journal(path: &Path, journal: &Journal) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(journal).map_err(|error| {
        io::Error::new(io::ErrorKind::InvalidData, error.to_string())
    })?;
    bytes.push(b'\n');
    flowy_core::persistence::atomic_write_durable(path, &bytes)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_string())
}
