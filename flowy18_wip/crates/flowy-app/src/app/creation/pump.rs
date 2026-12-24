//! Background resume for every opus that already has a studio file.

use std::path::{Path, PathBuf};

use flowy_auth::{AuthClient, SessionStore};
use flowy_core::fs;
use flowy_creation::load_catalog;
use flowy_media_compose::resolve_ffmpeg;
use flowy_media_jobs::{HttpPort, poster_frame, pump_all};
use flowy_production::{ProductionStore, studios_dir};

pub(super) fn pump_catalog(catalog: &Path) -> bool {
    let Ok(loaded) = load_catalog(catalog) else {
        return false;
    };
    let token = session_token(catalog);
    let ffmpeg = ffmpeg_binary(catalog);
    let mut changed = false;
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
            if let Ok(report) = pump_all(&store, &port, ffmpeg.as_deref())
                && (report.submitted > 0
                    || report.downloaded > 0
                    || report.retried > 0
                    || report.failed > 0
                    || report.exported > 0)
            {
                changed = true;
            }
        }
        if repair_posters(&store, ffmpeg.as_deref()) {
            changed = true;
        }
    }
    changed
}

fn repair_posters(store: &ProductionStore, ffmpeg: Option<&Path>) -> bool {
    let Ok(takes) = store.all_takes() else {
        return false;
    };
    let mut changed = false;
    for take in takes {
        let poster_rel = take
            .poster_rel
            .clone()
            .filter(|rel| !rel.is_empty())
            .unwrap_or_else(|| format!("{}.jpg", take.rel_path));
        let poster_ready = store
            .absolute_rel(&poster_rel)
            .is_some_and(|path| fs::is_file(&path));
        if poster_ready
            && take.poster_rel.as_deref() == Some(poster_rel.as_str())
        {
            continue;
        }
        if !poster_ready {
            let Some(binary) = ffmpeg else {
                continue;
            };
            poster_frame(
                binary,
                &take.rel_path,
                &poster_rel,
                store.opus_root(),
            );
        }
        let ready = store
            .absolute_rel(&poster_rel)
            .is_some_and(|path| fs::is_file(&path));
        if ready {
            let stored = store.set_take_poster(&take.id, &poster_rel).is_ok();
            if !poster_ready
                || (stored
                    && take.poster_rel.as_deref() != Some(poster_rel.as_str()))
            {
                changed = true;
            }
        }
    }
    changed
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
    pub min_tier: i32,
    pub locked: bool,
}

pub(super) struct AccountView {
    pub signed_in: bool,
    pub balance: Option<i64>,
    pub image: Vec<CatalogModel>,
    pub video: Vec<CatalogModel>,
    pub media_tier: i32,
    /// `false` means this catalog request failed, so the previous list stays.
    pub image_ready: bool,
    pub video_ready: bool,
}

pub(super) fn account_snapshot(catalog: &Path) -> AccountView {
    let Some(token) = session_token(catalog) else {
        return AccountView {
            signed_in: false,
            balance: None,
            image: Vec::new(),
            video: Vec::new(),
            media_tier: 0,
            image_ready: true,
            video_ready: true,
        };
    };
    let client = AuthClient::from_env();
    let balance = client.credits_balance(&token).ok();
    let image = model_choices(&client, &token, 6);
    let video = model_choices(&client, &token, 4);
    let image_tier = image.as_ref().map_or(0, |loaded| loaded.1);
    let video_tier = video.as_ref().map_or(0, |loaded| loaded.1);
    let image_ready = image.is_some();
    let video_ready = video.is_some();
    AccountView {
        signed_in: true,
        balance,
        image: image
            .as_ref()
            .map_or_else(Vec::new, |loaded| filter_image_models(&loaded.0)),
        video: video.map_or_else(Vec::new, |loaded| loaded.0),
        media_tier: image_tier.max(video_tier),
        image_ready,
        video_ready,
    }
}

fn model_choices(
    client: &AuthClient,
    token: &str,
    category: u8,
) -> Option<(Vec<CatalogModel>, i32)> {
    for attempt in 1u8..=3 {
        match client.available_models_category(token, category) {
            Ok(models) => {
                let tier = models.effective_model_tier;
                let choices = models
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
                                min_tier: model.min_tier_level,
                                locked: false,
                            })
                        }
                    })
                    .collect();
                return Some((choices, tier));
            }
            Err(_) if attempt < 3 => {
                std::thread::sleep(std::time::Duration::from_millis(
                    200 * u64::from(attempt),
                ));
            }
            Err(_) => return None,
        }
    }
    None
}

/// Keep Seedream 5.0 Flash, Lite, and Pro. Other image families stay out of the picker.
pub(super) fn filter_image_models(
    models: &[CatalogModel],
) -> Vec<CatalogModel> {
    const NEEDLES: &[&str] = &[
        "doubaoseedream50flash",
        "doubaoseedream50lite",
        "doubaoseedream50pro",
        "seedream50flash",
        "seedream50lite",
        "seedream50pro",
        "seedream5flash",
    ];
    models
        .iter()
        .filter(|model| {
            let name = fold_key(model);
            NEEDLES.iter().any(|needle| name.contains(needle))
        })
        .cloned()
        .collect()
}

/// Mark rows the account cannot call, and list the open ones first.
pub(super) fn apply_access(models: &mut [CatalogModel], effective: i32) {
    for model in models.iter_mut() {
        model.locked = model.min_tier > effective;
    }
    models.sort_by_key(|model| model.locked);
}

pub(super) fn resolve_model(
    current: &str,
    choices: &[CatalogModel],
    video: bool,
) -> String {
    if choices
        .iter()
        .any(|model| model.id == current && !model.locked)
    {
        return current.to_string();
    }
    let open: Vec<CatalogModel> = choices
        .iter()
        .filter(|model| !model.locked)
        .cloned()
        .collect();
    if video {
        prefer_video(&open)
    } else {
        prefer_image(&open)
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
    if let Some(configured) = std::env::var_os("FLOWY_FFMPEG")
        && let Some(path) = found_ffmpeg(PathBuf::from(configured))
    {
        return Some(path);
    }
    let name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    if let Some(creation) = catalog.parent() {
        if let Some(path) = found_ffmpeg(creation.join("bin").join(name)) {
            return Some(path);
        }
        if let Some(root) = creation.parent()
            && let Some(path) = found_ffmpeg(root.join("bin").join(name))
        {
            return Some(path);
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        if let Some(path) = found_ffmpeg(dir.join("bin").join(name)) {
            return Some(path);
        }
        if let Some(path) = found_ffmpeg(dir.join(name)) {
            return Some(path);
        }
    }
    if let Some(path) = ffmpeg_in_known_dirs(name) {
        return Some(path);
    }
    ffmpeg_on_path(name)
}

fn found_ffmpeg(path: PathBuf) -> Option<PathBuf> {
    resolve_ffmpeg(&path).ok().map(|()| path)
}

fn ffmpeg_in_known_dirs(name: &str) -> Option<PathBuf> {
    let mut dirs = Vec::new();
    if cfg!(windows) {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let local = PathBuf::from(local);
            dirs.push(local.join("ffmpeg"));
            dirs.push(local.join("Flowy").join("bin"));
            dirs.push(local.join("Flowy").join("Nomi").join("bin"));
        }
        if let Some(home) = std::env::var_os("USERPROFILE") {
            dirs.push(
                PathBuf::from(home)
                    .join("scoop")
                    .join("apps")
                    .join("ffmpeg")
                    .join("current")
                    .join("bin"),
            );
        }
    }
    for dir in dirs {
        if let Some(path) = found_ffmpeg(dir.join(name)) {
            return Some(path);
        }
    }
    None
}

fn ffmpeg_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        if let Some(path) = found_ffmpeg(dir.join(name)) {
            return Some(path);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{CatalogModel, prefer_image, prefer_video, present_name};

    fn model(id: &str, name: &str) -> CatalogModel {
        CatalogModel {
            id: id.to_string(),
            name: name.to_string(),
            min_tier: 0,
            locked: false,
        }
    }

    #[test]
    fn image_picker_keeps_seedream_5_and_locks_the_higher_tier() {
        use super::{apply_access, filter_image_models, resolve_model};
        let models = [
            model("flux", "Flux"),
            CatalogModel {
                min_tier: 1,
                ..model("seedream-5-0-pro", "Doubao-seedream-5-0-pro")
            },
            model("seedream-5-0-flash", "Doubao-seedream-5-0-flash"),
        ];
        let mut kept = filter_image_models(&models);
        assert_eq!(kept.len(), 2);
        apply_access(&mut kept, 0);
        assert!(
            kept.iter()
                .any(|item| { item.id == "seedream-5-0-pro" && item.locked })
        );
        assert_eq!(resolve_model("", &kept, false), "seedream-5-0-flash");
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
