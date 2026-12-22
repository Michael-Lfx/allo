pub use flowy_agent::{FlexProvider, Model, Plan};
use flowy_core::fs;
use flowy_i18n::Locale;
use flowy_local_engine::{LocalEngineSettings, default_executable};
pub use flowy_ui::{
    Accent, DOCK_MAX_WIDTH, DOCK_MIN_WIDTH, DOCK_WIDTH, Density, ThemeMode,
};
use serde::{Deserialize, Serialize};
use std::path::Path;

const VERSION: u32 = 2;
const MIN_SUPPORTED_VERSION: u32 = 1;
const DRAWER_WIDTH_DEFAULT: f32 = 500.0;
const DRAWER_WIDTH_MIN: f32 = 280.0;
const DRAWER_WIDTH_MAX: f32 = 620.0;

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum SendMode {
    #[default]
    Quiet,
    Queue,
    Interrupt,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Preferences {
    pub locale: Locale,
    pub send_mode: SendMode,
    pub notify_browser: bool,
    pub sound: bool,
    pub early_access: bool,
    pub plan: Plan,
    pub model: Model,
    pub model_id: String,
    /// Running Herdsman model name. Empty when chat uses a cloud tier or the
    /// developer engine. The engine key is never stored.
    pub herdsman_model: String,
    pub model_account: String,
    pub model_info_version: String,
    pub theme: ThemeMode,
    pub accent: Accent,
    pub font_size: u8,
    pub density: Density,
    pub activity: bool,
    pub telemetry_opt_out: bool,
    pub guardian_opt_out: bool,
    pub launch_at_login: bool,
    pub creation_enabled: bool,
    pub flex_provider: Option<FlexProvider>,
    pub flex_api_key: String,
    pub skills: Vec<String>,
    pub dock_width: f32,
    pub drawer_width: f32,
    pub local_engine: LocalEngineSettings,
}

#[derive(Serialize, Deserialize)]
struct PreferencesFile {
    version: u32,
    locale: String,
    #[serde(default)]
    send_mode: SendMode,
    #[serde(default = "default_true")]
    notify_browser: bool,
    #[serde(default = "default_true")]
    sound: bool,
    #[serde(default = "default_true")]
    early_access: bool,
    #[serde(default)]
    plan: Plan,
    #[serde(default)]
    model: Model,
    #[serde(default)]
    model_id: String,
    #[serde(default)]
    herdsman_model: String,
    #[serde(default)]
    model_account: String,
    #[serde(default)]
    model_info_version: String,
    #[serde(default)]
    theme: ThemeMode,
    #[serde(default)]
    accent: Accent,
    #[serde(default = "default_font_size")]
    font_size: u8,
    #[serde(default)]
    density: Density,
    #[serde(default)]
    activity: bool,
    #[serde(default)]
    telemetry_opt_out: bool,
    #[serde(default)]
    guardian_opt_out: bool,
    #[serde(default)]
    launch_at_login: bool,
    #[serde(default = "default_true")]
    creation_enabled: bool,
    #[serde(default)]
    flex_provider: Option<FlexProvider>,
    #[serde(default)]
    flex_api_key: String,
    #[serde(default)]
    skills: Vec<String>,
    #[serde(default = "default_dock_width")]
    dock_width: f32,
    #[serde(default = "default_drawer_width")]
    drawer_width: f32,
    /// An empty `executable` means "beside the app binary", so the default
    /// follows the app when it is moved or updated.
    #[serde(default)]
    local_engine: LocalEngineSettings,
}

const fn default_true() -> bool {
    true
}

const fn default_font_size() -> u8 {
    14
}

const fn default_dock_width() -> f32 {
    DOCK_WIDTH
}

const fn default_drawer_width() -> f32 {
    DRAWER_WIDTH_DEFAULT
}

#[must_use]
pub const fn clamp_dock_width(width: f32) -> f32 {
    width.clamp(DOCK_MIN_WIDTH, DOCK_MAX_WIDTH)
}

#[must_use]
pub const fn clamp_drawer_width(width: f32) -> f32 {
    width.clamp(DRAWER_WIDTH_MIN, DRAWER_WIDTH_MAX)
}

const fn clamp_font_size(size: u8) -> u8 {
    if size < 12 {
        12
    } else if size > 16 {
        16
    } else {
        size
    }
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            locale: Locale::ZhCn,
            send_mode: SendMode::Quiet,
            notify_browser: true,
            sound: true,
            early_access: true,
            plan: Plan::Free,
            model: Model::Lite,
            model_id: String::new(),
            herdsman_model: String::new(),
            model_account: String::new(),
            model_info_version: String::new(),
            theme: ThemeMode::Auto,
            accent: Accent::Default,
            font_size: default_font_size(),
            density: Density::Compact,
            activity: false,
            telemetry_opt_out: false,
            guardian_opt_out: false,
            launch_at_login: false,
            creation_enabled: true,
            flex_provider: None,
            flex_api_key: String::new(),
            skills: Vec::new(),
            dock_width: DOCK_WIDTH,
            drawer_width: DRAWER_WIDTH_DEFAULT,
            local_engine: LocalEngineSettings::default(),
        }
    }
}

impl Preferences {
    #[must_use]
    pub fn load(root: &Path) -> Self {
        let path = root.join("preferences.json");
        let text = fs::read_to_string(&path).ok();
        let Some(text) = text else {
            return Self::default();
        };
        let file: PreferencesFile =
            serde_json::from_str(&text).unwrap_or_else(|_| PreferencesFile {
                version: VERSION,
                locale: Locale::ZhCn.code().to_string(),
                send_mode: SendMode::Quiet,
                notify_browser: true,
                sound: true,
                early_access: true,
                plan: Plan::Free,
                model: Model::Lite,
                model_id: String::new(),
                herdsman_model: String::new(),
                model_account: String::new(),
                model_info_version: String::new(),
                theme: ThemeMode::Auto,
                accent: Accent::Default,
                font_size: default_font_size(),
                density: Density::Compact,
                activity: false,
                telemetry_opt_out: false,
                guardian_opt_out: false,
                launch_at_login: false,
                creation_enabled: true,
                flex_provider: None,
                flex_api_key: String::new(),
                skills: Vec::new(),
                dock_width: default_dock_width(),
                drawer_width: default_drawer_width(),
                local_engine: LocalEngineSettings::default(),
            });
        if !(MIN_SUPPORTED_VERSION..=VERSION).contains(&file.version) {
            return Self::default();
        }
        // v1 -> v2: `paid` deserializes to `Plan::Pro` through the serde
        // alias; the tier is the single routing source, so a stored tier is
        // kept even when the cached plan looks lower. The app gates Pro tiers
        // against the live effective tier instead of rewriting the choice.
        // Flex BYOK is deferred: keep `flex_provider`/`flex_api_key` for the
        // future, but never restore Flex as an active route yet.
        // The developer local engine is never restored: a restart must not
        // silently load a multi-gigabyte model. A Herdsman model name is
        // kept. That engine is already running outside the app, and the
        // route is applied again only after discovery sees the model.
        let model = if file.model.is_cloud() {
            file.model
        } else {
            Model::Lite
        };
        let mut local_engine = file.local_engine;
        if local_engine.executable.trim().is_empty() {
            local_engine.executable = default_executable();
        }
        Self {
            locale: Locale::parse(&file.locale).unwrap_or(Locale::ZhCn),
            send_mode: file.send_mode,
            notify_browser: file.notify_browser,
            sound: file.sound,
            early_access: file.early_access,
            plan: file.plan,
            model,
            model_id: file.model_id,
            herdsman_model: file.herdsman_model,
            model_account: file.model_account,
            model_info_version: file.model_info_version,
            theme: file.theme,
            accent: file.accent,
            font_size: clamp_font_size(file.font_size),
            density: file.density,
            activity: file.activity,
            telemetry_opt_out: file.telemetry_opt_out,
            guardian_opt_out: file.guardian_opt_out,
            launch_at_login: file.launch_at_login,
            creation_enabled: file.creation_enabled,
            flex_provider: file.flex_provider,
            flex_api_key: file.flex_api_key,
            skills: file.skills,
            dock_width: clamp_dock_width(file.dock_width),
            drawer_width: clamp_drawer_width(file.drawer_width),
            local_engine,
        }
    }

    #[must_use]
    pub const fn app_version() -> &'static str {
        env!("CARGO_PKG_VERSION")
    }

    #[must_use]
    pub fn shows_model_info(&self) -> bool {
        self.plan == Plan::Free
            && self.model_info_version != Self::app_version()
    }

    pub fn save(&self, root: &Path) {
        let _ = self.save_checked(root);
    }

    pub fn save_checked(&self, root: &Path) -> std::io::Result<()> {
        let mut local_engine = self.local_engine.clone();
        if local_engine.executable == default_executable() {
            local_engine.executable.clear();
        }
        let file = PreferencesFile {
            version: VERSION,
            locale: self.locale.code().to_string(),
            send_mode: self.send_mode,
            notify_browser: self.notify_browser,
            sound: self.sound,
            early_access: self.early_access,
            plan: self.plan,
            model: self.model,
            model_id: self.model_id.clone(),
            herdsman_model: self.herdsman_model.clone(),
            model_account: self.model_account.clone(),
            model_info_version: self.model_info_version.clone(),
            theme: self.theme,
            accent: self.accent,
            font_size: self.font_size,
            density: self.density,
            activity: self.activity,
            telemetry_opt_out: self.telemetry_opt_out,
            guardian_opt_out: self.guardian_opt_out,
            launch_at_login: self.launch_at_login,
            creation_enabled: self.creation_enabled,
            flex_provider: self.flex_provider,
            flex_api_key: self.flex_api_key.clone(),
            skills: self.skills.clone(),
            dock_width: self.dock_width,
            drawer_width: self.drawer_width,
            local_engine,
        };
        let bytes =
            serde_json::to_vec_pretty(&file).map_err(std::io::Error::other)?;
        crate::disk::commit(&root.join("preferences.json"), &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::{FlexProvider, Model, Plan, Preferences};
    use flowy_i18n::Locale;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn legacy_tiers_do_not_become_cloud_ids_and_new_selection_roundtrips() {
        for tier in ["lite", "standard", "max", "flex"] {
            let value = serde_json::json!({"version":1,"locale":"en","send_mode":"quiet",
                "notify_browser":true,"sound":true,"early_access":false,"model":tier});
            let file: super::PreferencesFile =
                serde_json::from_value(value).unwrap();
            assert_eq!(file.model_id, "");
            assert_eq!(file.herdsman_model, "");
            assert_eq!(file.model_account, "");
            assert_eq!(file.locale, "en");
            let mut saved = file;
            saved.model_id = "cloud-selected".into();
            saved.herdsman_model = "Qwen2.5-7B".into();
            saved.model_account = "https://example.com/claw:42".into();
            let restored: super::PreferencesFile =
                serde_json::from_str(&serde_json::to_string(&saved).unwrap())
                    .unwrap();
            assert_eq!(restored.model_id, "cloud-selected");
            assert_eq!(restored.herdsman_model, "Qwen2.5-7B");
            assert_eq!(restored.model_account, "https://example.com/claw:42");
            assert_eq!(restored.locale, "en");
        }
    }

    #[test]
    fn free_plan_sees_model_info_once_per_version() {
        let mut prefs = Preferences::default();
        assert!(prefs.shows_model_info());
        prefs.model_info_version = Preferences::app_version().to_string();
        assert!(!prefs.shows_model_info());
        prefs.model_info_version.clear();
        prefs.plan = Plan::Pro;
        assert!(!prefs.shows_model_info());
        prefs.plan = Plan::Ultra;
        assert!(!prefs.shows_model_info());
    }

    #[test]
    fn older_preferences_keep_their_locale_and_show_model_info() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("flowy-prefs-{nanos}-{id}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("preferences.json"),
            r#"{"version":1,"locale":"en","send_mode":"quiet","notify_browser":true,"sound":true,"early_access":false}"#,
        )
        .unwrap();
        let prefs = Preferences::load(&dir);
        assert_eq!(prefs.locale, Locale::En);
        assert!(!prefs.early_access);
        assert_eq!(prefs.plan, Plan::Free);
        assert_eq!(prefs.model, Model::Lite);
        assert!(prefs.shows_model_info());
        assert_eq!(prefs.theme, super::ThemeMode::Auto);
        assert_eq!(prefs.accent, super::Accent::Default);
        assert_eq!(prefs.font_size, 14);
        assert_eq!(prefs.density, super::Density::Compact);
        assert!(!prefs.activity);
        assert!(!prefs.guardian_opt_out);
        let mut changed = prefs;
        changed.guardian_opt_out = true;
        changed.save_checked(&dir).unwrap();
        assert!(Preferences::load(&dir).guardian_opt_out);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn stored_tier_is_kept_and_flex_is_deferred() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("flowy-model-{nanos}-{id}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("preferences.json");
        fs::write(
            &path,
            r#"{"version":1,"locale":"zh-CN","send_mode":"quiet","notify_browser":true,"sound":true,"early_access":true,"plan":"free","model":"max"}"#,
        )
        .unwrap();
        // The tier survives; gating happens against the live effective tier.
        assert_eq!(Preferences::load(&dir).model, Model::Max);
        fs::write(
            &path,
            r#"{"version":1,"locale":"zh-CN","send_mode":"quiet","notify_browser":true,"sound":true,"early_access":true,"plan":"paid","model":"max"}"#,
        )
        .unwrap();
        let paid = Preferences::load(&dir);
        assert_eq!(paid.model, Model::Max);
        assert_eq!(paid.plan, Plan::Pro);
        assert!(!Model::Flex.can_use(Plan::Pro));
        fs::write(
            &path,
            r#"{"version":1,"locale":"zh-CN","send_mode":"quiet","notify_browser":true,"sound":true,"early_access":true,"plan":"free","model":"flex","flex_provider":"deepseek","flex_api_key":"sk-test"}"#,
        )
        .unwrap();
        let flex = Preferences::load(&dir);
        // Flex is deferred; legacy fields are retained for the later rollout.
        assert_eq!(flex.model, Model::Lite);
        assert_eq!(flex.flex_provider, Some(FlexProvider::DeepSeek));
        assert_eq!(flex.flex_api_key, "sk-test");
        flex.save_checked(&dir).unwrap();
        let reloaded = Preferences::load(&dir);
        assert_eq!(reloaded.flex_provider, Some(FlexProvider::DeepSeek));
        assert_eq!(reloaded.flex_api_key, "sk-test");
        fs::write(
            &path,
            r#"{"version":1,"locale":"zh-CN","send_mode":"quiet","notify_browser":true,"sound":true,"early_access":true,"plan":"free","model":"flex"}"#,
        )
        .unwrap();
        assert_eq!(Preferences::load(&dir).model, Model::Lite);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn font_size_stays_between_12_and_16() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("flowy-font-{nanos}-{id}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("preferences.json");
        fs::write(
            &path,
            r#"{"version":1,"locale":"zh-CN","send_mode":"quiet","notify_browser":true,"sound":true,"early_access":true,"font_size":3,"theme":"dark","accent":"green","density":"comfortable","activity":true}"#,
        )
        .unwrap();
        let prefs = Preferences::load(&dir);
        assert_eq!(prefs.font_size, 12);
        assert_eq!(prefs.theme, super::ThemeMode::Dark);
        assert_eq!(prefs.accent, super::Accent::Green);
        assert_eq!(prefs.density, super::Density::Comfortable);
        assert!(prefs.activity);
        fs::write(
            &path,
            r#"{"version":1,"locale":"zh-CN","send_mode":"quiet","notify_browser":true,"sound":true,"early_access":true,"font_size":40}"#,
        )
        .unwrap();
        assert_eq!(Preferences::load(&dir).font_size, 16);

        // Minimal configs omitting legacy/removed UI fields must still load.
        fs::write(&path, r#"{"version":2,"locale":"en"}"#).unwrap();
        let minimal = Preferences::load(&dir);
        assert_eq!(minimal.locale, Locale::En);
        assert!(minimal.notify_browser);
        assert!(minimal.creation_enabled);
        assert_eq!(minimal.send_mode, super::SendMode::Quiet);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn local_engine_settings_roundtrip_but_local_tier_is_not_restored() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let dir = std::env::temp_dir()
            .join(format!("flowy-local-engine-prefs-{nanos}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let defaults = Preferences::load(&dir);
        assert_eq!(
            defaults.local_engine.executable,
            super::default_executable()
        );
        defaults.save_checked(&dir).unwrap();
        let raw = fs::read_to_string(dir.join("preferences.json")).unwrap();
        assert!(raw.contains(r#""executable": """#), "{raw}");

        let mut prefs = Preferences::load(&dir);
        prefs.model = Model::Local;
        prefs.local_engine.executable = "/opt/strata/bin/strata".into();
        prefs.local_engine.model = "/models/qwen4 35b.json".into();
        prefs.local_engine.launch_args = "serve -m $MODEL --port $PORT".into();
        prefs.save_checked(&dir).unwrap();
        let reloaded = Preferences::load(&dir);
        assert_eq!(reloaded.model, Model::Lite);
        assert_eq!(reloaded.local_engine, prefs.local_engine);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn panel_width_defaults_and_clamp_on_load() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir()
            .join(format!("flowy-panel-width-{nanos}-{id}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("preferences.json");
        fs::write(
            &path,
            r#"{"version":2,"locale":"en","dock_width":900,"drawer_width":50}"#,
        )
        .unwrap();
        let prefs = Preferences::load(&dir);
        assert_eq!(prefs.dock_width, flowy_ui::DOCK_MAX_WIDTH);
        assert_eq!(prefs.drawer_width, 280.0);
        fs::write(&path, r#"{"version":2,"locale":"en"}"#).unwrap();
        let legacy = Preferences::load(&dir);
        assert_eq!(legacy.dock_width, flowy_ui::DOCK_WIDTH);
        assert_eq!(legacy.drawer_width, 500.0);
        let mut saved = legacy;
        saved.dock_width = 300.0;
        saved.drawer_width = 336.0;
        saved.save(&dir);
        let reloaded = Preferences::load(&dir);
        assert_eq!(reloaded.dock_width, 300.0);
        assert_eq!(reloaded.drawer_width, 336.0);
        let _ = fs::remove_dir_all(dir);
    }
}
