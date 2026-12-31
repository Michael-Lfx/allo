//! Session reference images. 1.7.7 stores them under `{session}/references/`
//! (legacy `cameo/`) and binds character plates into the portrait registry.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::backends::{VimaxChat, VimaxImage};
use crate::error::VimaxResult;
use crate::layout::session_root;

pub const REFERENCES_DIR: &str = "references";
const LEGACY_CAMEO_DIR: &str = "cameo";
const CLASSIFIER_SYSTEM: &str = include_str!(
    "../prompts/reference_image_classifier__system_prompt_template.txt"
);
const CLASSIFIER_USER: &str = include_str!(
    "../prompts/reference_image_classifier__human_prompt_template.txt"
);

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CameoPhoto {
    pub id: String,
    pub rel_path: String,
    #[serde(default)]
    pub character_name: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct Manifest {
    #[serde(default)]
    photos: Vec<CameoPhoto>,
}

/// Copy composer uploads into the session reference folder.
pub fn store_uploads(working: &Path, paths: &[String]) -> VimaxResult<()> {
    let root = session_root(working);
    let photos_dir = root.join(REFERENCES_DIR).join("photos");
    flowy_core::fs::create_dir_all(&photos_dir)?;
    let mut manifest = load_manifest(&root);
    for (index, raw) in paths.iter().enumerate() {
        let source = PathBuf::from(raw);
        if !flowy_core::fs::is_file(&source) {
            continue;
        }
        let ext = source
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("jpg");
        let id = format!("ref-{}", index + 1);
        let rel = format!("{REFERENCES_DIR}/photos/{id}.{ext}");
        let dest = root.join(&rel);
        let _ = flowy_core::fs::copy(&source, &dest);
        let label = format!("参考图{}", index + 1);
        if let Some(photo) =
            manifest.photos.iter_mut().find(|photo| photo.id == id)
        {
            photo.rel_path = rel;
            if photo.character_name.trim().is_empty() {
                photo.character_name = label;
            }
            continue;
        }
        manifest.photos.push(CameoPhoto {
            id,
            rel_path: rel,
            character_name: label,
            category: String::new(),
            summary: String::new(),
        });
    }
    save_manifest(&root, &manifest)
}

#[must_use]
pub fn list_photos(working: &Path) -> Vec<CameoPhoto> {
    let root = session_root(working);
    let mut photos = load_manifest(&root).photos;
    if photos.is_empty() {
        photos = scan_legacy(&root);
    }
    photos
}

/// Classify uploads, bind character plates, and return extractor lock text.
pub fn apply_session_cameos(
    working: &Path,
    chat: &dyn VimaxChat,
    image: &dyn VimaxImage,
    characters: &str,
) -> VimaxResult<String> {
    let root = session_root(working);
    let mut photos = list_photos(working);
    if photos.is_empty() {
        return Ok(String::new());
    }
    classify_photos(chat, &root, &mut photos)?;
    save_manifest(
        &root,
        &Manifest {
            photos: photos.clone(),
        },
    )?;
    bind_character_plates(working, image, chat, &photos, characters)?;
    Ok(extractor_hint(&photos))
}

#[must_use]
pub fn extractor_hint(photos: &[CameoPhoto]) -> String {
    let cast: Vec<&CameoPhoto> = photos
        .iter()
        .filter(|photo| {
            photo.category == "character" || photo.category.is_empty()
        })
        .collect();
    if cast.is_empty()
        && photos.iter().all(|photo| {
            !matches!(
                photo.category.as_str(),
                "environment" | "style" | "product" | "prop"
            )
        })
    {
        return String::new();
    }
    let plates = cast
        .iter()
        .enumerate()
        .map(|(index, photo)| {
            let label = photo.character_name.trim();
            if label.is_empty() {
                format!("图片{}", index + 1)
            } else if photo.summary.trim().is_empty() {
                label.to_string()
            } else {
                format!("{label}（{}）", photo.summary.trim())
            }
        })
        .collect::<Vec<_>>();
    let world: Vec<String> = photos
        .iter()
        .filter(|photo| {
            matches!(
                photo.category.as_str(),
                "environment" | "style" | "product" | "prop"
            )
        })
        .map(|photo| {
            let label = if photo.character_name.trim().is_empty() {
                photo.id.clone()
            } else {
                photo.character_name.clone()
            };
            if photo.summary.trim().is_empty() {
                format!("{label} ({})", photo.category)
            } else {
                format!("{label} ({}) {}", photo.category, photo.summary.trim())
            }
        })
        .collect();
    let mut hint = format!(
        "\n\n[CAMEO CAST LOCK]\nUser-uploaded images are visual identity plates for characters already in the story. Do NOT invent extra characters from photo filenames. Identity plates: {}.\n",
        plates.join("; ")
    );
    if !world.is_empty() {
        hint.push_str("[CAMEO WORLD LOCK]\n");
        hint.push_str(&world.join("; "));
        hint.push('\n');
    }
    hint
}

fn classify_photos(
    chat: &dyn VimaxChat,
    root: &Path,
    photos: &mut [CameoPhoto],
) -> VimaxResult<()> {
    let meta = photos
        .iter()
        .enumerate()
        .map(|(index, photo)| {
            format!(
                "Image {index}: photo_id={} name={}",
                photo.id, photo.character_name
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let user = CLASSIFIER_USER
        .replace("{photo_meta}", &meta)
        .replace("{script_image_notes}", "");
    let paths: Vec<PathBuf> = photos
        .iter()
        .map(|photo| root.join(&photo.rel_path))
        .collect();
    let refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    let raw = chat.complete_vision(CLASSIFIER_SYSTEM, &user, &refs)?;
    if let Some(json) = extract_json(&raw)
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(json)
    {
        let list = value
            .get("images")
            .or_else(|| value.get("classifications"))
            .or_else(|| value.get("items"))
            .and_then(|item| item.as_array())
            .cloned()
            .or_else(|| value.as_array().cloned())
            .unwrap_or_default();
        for item in list {
            let id = item
                .get("photo_id")
                .or_else(|| item.get("id"))
                .and_then(|field| field.as_str())
                .unwrap_or("");
            let category = item
                .get("category")
                .and_then(|field| field.as_str())
                .unwrap_or("");
            let summary = item
                .get("summary")
                .and_then(|field| field.as_str())
                .unwrap_or("");
            if let Some(photo) = photos.iter_mut().find(|photo| photo.id == id)
            {
                photo.category = category.to_string();
                photo.summary = summary.to_string();
            }
        }
    }
    Ok(())
}

fn bind_character_plates(
    working: &Path,
    image: &dyn VimaxImage,
    chat: &dyn VimaxChat,
    photos: &[CameoPhoto],
    characters: &str,
) -> VimaxResult<()> {
    let portraits = working.join("character_portraits");
    flowy_core::fs::create_dir_all(&portraits)?;
    let mut registry = read_registry(working);
    let names = character_names(characters);
    for photo in photos.iter().filter(|photo| photo.category == "character") {
        let source = session_root(working).join(&photo.rel_path);
        if !flowy_core::fs::is_file(&source) {
            continue;
        }
        let ident = names
            .iter()
            .find(|name| names_match(name, photo.character_name.trim()))
            .cloned()
            .or_else(|| {
                let hits: Vec<&String> = names
                    .iter()
                    .filter(|name| {
                        names_match(name, &photo.summary)
                            || photo.summary.contains(name.as_str())
                    })
                    .collect();
                if hits.len() == 1 {
                    Some(hits[0].clone())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| {
                if photo.character_name.trim().is_empty() {
                    photo.id.clone()
                } else {
                    photo.character_name.clone()
                }
            });
        let dest = portraits.join(format!("{}_cameo.jpg", safe_name(&ident)));
        let _ = flowy_core::fs::copy(&source, &dest);
        if crate::privacy::looks_like_real_face(chat, &dest) {
            let _ = crate::privacy::sanitize_face(image, chat, &dest);
        }
        if !registry.iter().any(|path| path == &dest.to_string_lossy()) {
            registry.push(dest.to_string_lossy().into_owned());
        }
    }
    flowy_core::fs::write(
        working.join("character_portraits_registry.json"),
        serde_json::to_vec(&registry).unwrap_or_else(|_| b"[]".to_vec()),
    )?;
    Ok(())
}

fn character_names(raw: &str) -> Vec<String> {
    let Some(json) = extract_json(raw) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    value
        .get("characters")
        .and_then(|item| item.as_array())
        .into_iter()
        .flatten()
        .filter_map(|item| {
            item.get("identifier_in_scene")
                .or_else(|| item.get("name"))
                .and_then(|field| field.as_str())
                .map(ToOwned::to_owned)
        })
        .collect()
}

fn read_registry(working: &Path) -> Vec<String> {
    flowy_core::fs::read_to_string(
        working.join("character_portraits_registry.json"),
    )
    .ok()
    .and_then(|text| serde_json::from_str(&text).ok())
    .unwrap_or_default()
}

fn load_manifest(root: &Path) -> Manifest {
    for rel in [
        format!("{REFERENCES_DIR}/manifest.json"),
        format!("{LEGACY_CAMEO_DIR}/manifest.json"),
    ] {
        let path = root.join(rel);
        if let Ok(text) = flowy_core::fs::read_to_string(&path)
            && let Ok(manifest) = serde_json::from_str::<Manifest>(&text)
        {
            return manifest;
        }
    }
    Manifest::default()
}

fn save_manifest(root: &Path, manifest: &Manifest) -> VimaxResult<()> {
    let dir = root.join(REFERENCES_DIR);
    flowy_core::fs::create_dir_all(&dir)?;
    flowy_core::fs::write(
        dir.join("manifest.json"),
        serde_json::to_vec_pretty(manifest).unwrap_or_else(|_| b"{}".to_vec()),
    )?;
    Ok(())
}

fn scan_legacy(root: &Path) -> Vec<CameoPhoto> {
    let mut photos = Vec::new();
    for folder in [
        root.join(REFERENCES_DIR).join("photos"),
        root.join(LEGACY_CAMEO_DIR).join("photos"),
        root.join(LEGACY_CAMEO_DIR),
    ] {
        let Ok(entries) = flowy_core::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !flowy_core::fs::is_file(&path) {
                continue;
            }
            let Some(name) = path.file_name().and_then(|value| value.to_str())
            else {
                continue;
            };
            if Path::new(name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            {
                continue;
            }
            photos.push(CameoPhoto {
                id: path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or(name)
                    .to_string(),
                rel_path: path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/"),
                character_name: path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or("")
                    .to_string(),
                category: String::new(),
                summary: String::new(),
            });
        }
        if !photos.is_empty() {
            break;
        }
    }
    photos
}

fn names_match(left: &str, right: &str) -> bool {
    let a = left.trim();
    let b = right.trim();
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a.eq_ignore_ascii_case(b) || a.contains(b) || b.contains(a)
}

fn safe_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect();
    if cleaned.trim_matches('-').is_empty() {
        "character".into()
    } else {
        cleaned
    }
}

fn extract_json(raw: &str) -> Option<&str> {
    if let (Some(start), Some(end)) = (raw.find('{'), raw.rfind('}')) {
        return raw.get(start..=end);
    }
    if let (Some(start), Some(end)) = (raw.find('['), raw.rfind(']')) {
        return raw.get(start..=end);
    }
    None
}
