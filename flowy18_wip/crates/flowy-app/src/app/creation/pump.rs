//! Background resume for every opus that already has a studio file.

use std::path::{Path, PathBuf};

use flowy_auth::{AuthClient, SessionStore};
use flowy_core::fs;
use flowy_creation::load_catalog;
use flowy_media_compose::resolve_ffmpeg;
use flowy_media_jobs::{HttpPort, pump_all};
use flowy_production::{ProductionStore, studios_dir};

pub(super) fn pump_catalog(catalog: &Path) {
    let Ok(loaded) = load_catalog(catalog) else {
        return;
    };
    let token = session_token(catalog);
    let ffmpeg = ffmpeg_binary(catalog);
    for work in loaded.works() {
        let db =
            studios_dir(catalog).join(format!("{}.sqlite", work.opus_id()));
        if !fs::is_file(&db) {
            continue;
        }
        let Ok(store) = ProductionStore::open(&db, Path::new(work.folder()))
        else {
            continue;
        };
        if let Some(token) = token.as_deref() {
            let port = HttpPort::new(token);
            let _ = pump_all(&store, &port, ffmpeg.as_deref());
        }
    }
}

pub(super) fn session_token(catalog: &Path) -> Option<String> {
    let root = catalog.parent()?.parent()?;
    SessionStore::new(root.to_path_buf())
        .load()
        .map(|session| session.access_token)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CatalogModel {
    pub id: String,
    pub name: String,
}

pub(super) fn account_snapshot(
    catalog: &Path,
) -> (bool, Option<i64>, Vec<CatalogModel>, Vec<CatalogModel>) {
    let Some(token) = session_token(catalog) else {
        return (false, None, Vec::new(), Vec::new());
    };
    let client = AuthClient::from_env();
    let balance = client.credits_balance(&token).ok();
    let image = model_choices(&client, &token, 6);
    let video = model_choices(&client, &token, 4);
    (true, balance, image, video)
}

fn model_choices(
    client: &AuthClient,
    token: &str,
    category: u8,
) -> Vec<CatalogModel> {
    client
        .available_models_category(token, category)
        .ok()
        .map_or_default(|models| {
            models
                .cloud
                .into_iter()
                .filter_map(|model| {
                    let id = model.id.trim();
                    if id.is_empty() {
                        None
                    } else {
                        Some(CatalogModel {
                            name: present_name(&model.name, id),
                            id: id.to_string(),
                        })
                    }
                })
                .collect()
        })
}

pub(super) fn resolve_model(
    current: &str,
    choices: &[CatalogModel],
    video: bool,
) -> String {
    if choices.iter().any(|model| model.id == current) {
        return current.to_string();
    }
    if video {
        prefer_video(choices)
    } else {
        prefer_image(choices)
    }
    .unwrap_or_default()
}

fn prefer_video(choices: &[CatalogModel]) -> Option<String> {
    let mut fallback = None;
    for model in choices.iter().filter(|model| is_wan3(model)) {
        if !is_prime(model) {
            return Some(model.id.clone());
        }
        if fallback.is_none() {
            fallback = Some(model.id.clone());
        }
    }
    fallback.or_else(|| choices.first().map(|model| model.id.clone()))
}

fn prefer_image(choices: &[CatalogModel]) -> Option<String> {
    const NEEDLES: &[&str] = &[
        "seedream50flash",
        "seedream5flash",
        "seedream50lite",
        "seedream50pro",
        "seedream",
    ];
    for needle in NEEDLES {
        if let Some(model) = choices
            .iter()
            .find(|model| fold_key(model).contains(needle))
        {
            return Some(model.id.clone());
        }
    }
    choices.first().map(|model| model.id.clone())
}

fn is_wan3(model: &CatalogModel) -> bool {
    let key = fold_key(model);
    key.contains("wan3") || key.contains("wan30")
}

fn is_prime(model: &CatalogModel) -> bool {
    fold_key(model).contains("prime")
}

fn fold_key(model: &CatalogModel) -> String {
    format!("{}{}", model.id, model.name)
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .flat_map(char::to_lowercase)
        .collect()
}

fn present_name(name: &str, id: &str) -> String {
    let name = name.trim();
    let source = if name.is_empty() { id } else { name };
    let tail = source.rsplit(['/', ':']).next().unwrap_or(source).trim();
    let shown = strip_aipc(tail);
    if shown.is_empty() {
        id.trim().to_string()
    } else {
        shown
    }
}

fn strip_aipc(value: &str) -> String {
    let mut rest = value.trim();
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(next) = lower.strip_prefix("aipc-") else {
            break;
        };
        rest = &rest[rest.len() - next.len()..];
    }
    rest.to_string()
}

pub(super) fn ffmpeg_binary(catalog: &Path) -> Option<PathBuf> {
    if let Some(configured) = std::env::var_os("FLOWY_FFMPEG") {
        let path = PathBuf::from(configured);
        if resolve_ffmpeg(&path).is_ok() {
            return Some(path);
        }
    }
    let name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let bundled = catalog.parent()?.join("bin").join(name);
    resolve_ffmpeg(&bundled).ok().map(|()| bundled)
}

#[cfg(test)]
mod tests {
    use super::{CatalogModel, prefer_image, prefer_video, present_name};

    fn model(id: &str, name: &str) -> CatalogModel {
        CatalogModel {
            id: id.to_string(),
            name: name.to_string(),
        }
    }

    #[test]
    fn defaults_follow_the_workshop_preference() {
        let video = [
            model("seedance-2", "Seedance 2.0"),
            model("wan-3-0-prime", "Wan 3.0 Prime"),
            model("wan-3-0", "Wan 3.0"),
        ];
        assert_eq!(prefer_video(&video).as_deref(), Some("wan-3-0"));
        let image = [
            model("flux", "Flux"),
            model("seedream-5-0-pro", "Seedream 5.0 Pro"),
            model("seedream-5-0-flash", "Seedream 5.0 Flash"),
        ];
        assert_eq!(prefer_image(&image).as_deref(), Some("seedream-5-0-flash"));
        assert_eq!(present_name("", "org/AIPC-Wan-3-0"), "Wan-3-0");
    }
}
