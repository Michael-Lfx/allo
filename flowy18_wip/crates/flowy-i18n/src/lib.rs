use flowy_core::fs;
#[cfg(test)]
use std::collections::BTreeSet;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Locale {
    ZhCn,
    Ar,
    Id,
    Cs,
    De,
    En,
    Es,
    Es419,
    ZhTw,
    ZhHk,
    Fr,
    Hi,
    It,
    Ja,
    Ko,
    Nl,
    Pl,
    PtBr,
    PtPt,
    Th,
    Tr,
    Uk,
    Vi,
}

impl Locale {
    pub const ALL: [Self; 23] = [
        Self::Ar,
        Self::Id,
        Self::Cs,
        Self::De,
        Self::En,
        Self::Es,
        Self::Es419,
        Self::Fr,
        Self::Hi,
        Self::It,
        Self::Ja,
        Self::Ko,
        Self::Nl,
        Self::Pl,
        Self::PtBr,
        Self::PtPt,
        Self::ZhCn,
        Self::ZhTw,
        Self::ZhHk,
        Self::Th,
        Self::Vi,
        Self::Tr,
        Self::Uk,
    ];

    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::Ar => "ar",
            Self::Id => "id",
            Self::Cs => "cs",
            Self::De => "de",
            Self::En => "en",
            Self::Es => "es",
            Self::Es419 => "es-419",
            Self::ZhTw => "zh-TW",
            Self::ZhHk => "zh-HK",
            Self::Fr => "fr",
            Self::Hi => "hi",
            Self::It => "it",
            Self::Ja => "ja",
            Self::Ko => "ko",
            Self::Nl => "nl",
            Self::Pl => "pl",
            Self::PtBr => "pt-BR",
            Self::PtPt => "pt-PT",
            Self::Th => "th",
            Self::Tr => "tr",
            Self::Uk => "uk",
            Self::Vi => "vi",
        }
    }

    #[must_use]
    pub const fn endonym(self) -> &'static str {
        match self {
            Self::ZhCn => "简体中文",
            Self::Ar => "العربية",
            Self::Id => "Bahasa Indonesia",
            Self::Cs => "Čeština",
            Self::De => "Deutsch",
            Self::En => "English",
            Self::Es => "Español",
            Self::Es419 => "Español (Latinoamérica)",
            Self::ZhTw => "繁體中文",
            Self::ZhHk => "繁體中文（香港）",
            Self::Fr => "Français",
            Self::Hi => "हिन्दी",
            Self::It => "Italiano",
            Self::Ja => "日本語",
            Self::Ko => "한국어",
            Self::Nl => "Nederlands",
            Self::Pl => "Polski",
            Self::PtBr => "Português (Brasil)",
            Self::PtPt => "Português (Portugal)",
            Self::Th => "ไทย",
            Self::Tr => "Türkçe",
            Self::Uk => "Українська",
            Self::Vi => "Tiếng Việt",
        }
    }

    #[must_use]
    pub const fn is_rtl(self) -> bool {
        matches!(self, Self::Ar)
    }

    #[must_use]
    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|locale| locale.code() == code)
    }
}

#[derive(Clone, Debug)]
pub struct I18n {
    locale: Locale,
    product: &'static str,
    messages: Arc<HashMap<Locale, HashMap<String, String>>>,
}

impl I18n {
    #[must_use]
    pub fn embedded(product: &'static str) -> Self {
        let mut messages = HashMap::new();
        for locale in Locale::ALL {
            messages.insert(locale, parse_map(embedded_json(locale)));
        }
        Self {
            locale: Locale::ZhCn,
            product,
            messages: Arc::new(messages),
        }
    }

    #[must_use]
    pub fn dev_dir() -> Option<PathBuf> {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("locales");
        fs::is_dir(&dir).then_some(dir)
    }

    #[must_use]
    pub const fn locale(&self) -> Locale {
        self.locale
    }

    pub const fn set_locale(&mut self, locale: Locale) {
        self.locale = locale;
    }

    pub fn reload_dir(&mut self, dir: &Path) {
        let locale = self.locale;
        let product = self.product;
        *self = Self::embedded(product);
        self.locale = locale;
        self.overlay_dir(dir);
    }

    #[must_use]
    pub fn t(&self, key: &str) -> String {
        let text = self
            .lookup(self.locale, key)
            // English is the source language: a locale that misses a key reads
            // the English wording, not Chinese.
            .or_else(|| self.lookup(Locale::En, key))
            .unwrap_or_else(|| key.to_string());
        text.replace("{product}", self.product)
    }

    #[must_use]
    pub fn tf(&self, key: &str, vars: &[(&str, &str)]) -> String {
        let mut text = self.t(key);
        for (name, value) in vars {
            text = text.replace(&format!("{{{name}}}"), value);
        }
        text
    }

    fn lookup(&self, locale: Locale, key: &str) -> Option<String> {
        self.messages
            .get(&locale)
            .and_then(|messages| messages.get(key))
            .cloned()
    }

    fn overlay_dir(&mut self, dir: &Path) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(locale) = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(Locale::parse)
            else {
                continue;
            };
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let incoming = parse_map(&text);
            if incoming.is_empty() {
                continue;
            }
            Arc::make_mut(&mut self.messages)
                .entry(locale)
                .or_default()
                .extend(incoming);
        }
    }
}

#[must_use]
pub fn file_stamps(dir: &Path) -> BTreeMap<PathBuf, u128> {
    let mut stamps = BTreeMap::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return stamps;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let modified = entry
            .metadata()
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |duration| duration.as_millis());
        stamps.insert(path, modified);
    }
    stamps
}

fn parse_map(text: &str) -> HashMap<String, String> {
    serde_json::from_str(text).unwrap_or_default()
}

const fn embedded_json(locale: Locale) -> &'static str {
    match locale {
        Locale::ZhCn => include_str!("../locales/zh-CN.json"),
        Locale::Ar => include_str!("../locales/ar.json"),
        Locale::Id => include_str!("../locales/id.json"),
        Locale::Cs => include_str!("../locales/cs.json"),
        Locale::De => include_str!("../locales/de.json"),
        Locale::En => include_str!("../locales/en.json"),
        Locale::Es => include_str!("../locales/es.json"),
        Locale::Es419 => include_str!("../locales/es-419.json"),
        Locale::ZhTw => include_str!("../locales/zh-TW.json"),
        Locale::ZhHk => include_str!("../locales/zh-HK.json"),
        Locale::Fr => include_str!("../locales/fr.json"),
        Locale::Hi => include_str!("../locales/hi.json"),
        Locale::It => include_str!("../locales/it.json"),
        Locale::Ja => include_str!("../locales/ja.json"),
        Locale::Ko => include_str!("../locales/ko.json"),
        Locale::Nl => include_str!("../locales/nl.json"),
        Locale::Pl => include_str!("../locales/pl.json"),
        Locale::PtBr => include_str!("../locales/pt-BR.json"),
        Locale::PtPt => include_str!("../locales/pt-PT.json"),
        Locale::Th => include_str!("../locales/th.json"),
        Locale::Tr => include_str!("../locales/tr.json"),
        Locale::Uk => include_str!("../locales/uk.json"),
        Locale::Vi => include_str!("../locales/vi.json"),
    }
}

#[cfg(test)]
fn key_set(messages: &HashMap<String, String>) -> BTreeSet<&str> {
    messages.keys().map(String::as_str).collect()
}

#[cfg(test)]
fn placeholders(value: &str) -> BTreeSet<&str> {
    value
        .split('{')
        .skip(1)
        .filter_map(|tail| tail.split_once('}'))
        .map(|(name, _)| name)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{I18n, Locale, key_set};
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn validate_keys(source: &str) -> serde_json::Result<()> {
        use serde::de::{Deserializer, Error, IgnoredAny, MapAccess, Visitor};

        // Check decoded keys before HashMap deserialization overwrites duplicates.
        struct UniqueKeys;
        impl<'de> Visitor<'de> for UniqueKeys {
            type Value = ();

            fn expecting(
                &self,
                f: &mut std::fmt::Formatter<'_>,
            ) -> std::fmt::Result {
                f.write_str("a flat locale dictionary")
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<(), A::Error> {
                let mut keys = std::collections::HashSet::new();
                while let Some(key) = map.next_key::<String>()? {
                    if let Some(duplicate) = keys.replace(key) {
                        return Err(A::Error::custom(format!(
                            "duplicate locale key {duplicate}"
                        )));
                    }
                    map.next_value::<IgnoredAny>()?;
                }
                Ok(())
            }
        }

        let mut json = serde_json::Deserializer::from_str(source);
        json.deserialize_map(UniqueKeys)?;
        json.end()
    }

    #[test]
    fn duplicate_locale_keys_are_rejected_after_unescaping() {
        for json in [
            r#"{"auth.invalid_code":"first","auth.invalid_code":"second"}"#,
            r#"{"auth.invalid_code":"first","\u0061uth.invalid_code":"second"}"#,
        ] {
            let error = validate_keys(json).unwrap_err();
            assert!(error.to_string().contains("auth.invalid_code"), "{error}");
        }
        validate_keys(r#"{"a":"same","b":"same"}"#).unwrap();
    }

    #[test]
    fn embedded_locale_keys_are_unique() {
        for locale in Locale::ALL {
            validate_keys(super::embedded_json(locale)).unwrap_or_else(
                |error| panic!("locales/{}.json: {error}", locale.code()),
            );
        }
    }

    #[test]
    fn every_locale_preserves_english_placeholders() {
        let i18n = I18n::embedded("Flowy");
        let english = i18n.messages.get(&Locale::En).unwrap();
        for locale in Locale::ALL {
            let messages = i18n.messages.get(&locale).unwrap();
            for (key, expected) in
                english.iter().filter(|(key, _)| key.starts_with("auto."))
            {
                assert_eq!(
                    super::placeholders(messages.get(key).unwrap()),
                    super::placeholders(expected),
                    "{} / {key}",
                    locale.code(),
                );
            }
        }
    }

    #[test]
    fn every_locale_has_the_same_keys() {
        let i18n = I18n::embedded("Flowy");
        let base = key_set(i18n.messages.get(&Locale::ZhCn).unwrap());
        assert!(base.len() > 20);
        for locale in Locale::ALL {
            let messages = i18n.messages.get(&locale).unwrap();
            let keys = key_set(messages);
            assert_eq!(keys, base, "{}", locale.code());
            for (key, value) in
                messages.iter().filter(|(key, _)| key.starts_with("auto."))
            {
                assert!(!value.trim().is_empty(), "{} / {key}", locale.code());
            }
        }
    }

    #[test]
    fn delivery_failure_and_publish_copy_are_localized() {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::ZhCn);
        assert_eq!(i18n.t("chat.status_delivery_failed"), "交付文件保存失败");
        assert_eq!(i18n.t("chat.retry_delivery"), "重试交付");
        assert_eq!(
            i18n.t("chat.publish.staged"),
            "文件已暂存，本轮成功完成后将交付。"
        );
        i18n.set_locale(Locale::En);
        assert_eq!(
            i18n.t("chat.status_delivery_failed"),
            "Couldn't save delivered files"
        );
        assert_eq!(i18n.t("chat.retry_delivery"), "Retry delivery");
        assert_eq!(
            i18n.t("chat.publish.staged"),
            "File staged. It will be delivered when the turn completes."
        );
    }

    #[test]
    fn automation_onboarding_is_localized() {
        let mut i18n = I18n::embedded("Flowy");
        for (locale, lead, schedule, trigger) in [
            (
                Locale::ZhCn,
                "安排周期性工作，或在特定事件发生时启动任务。",
                "定时任务",
                "触发器",
            ),
            (
                Locale::En,
                "Schedule recurring work or trigger it when a specific event happens.",
                "Scheduled task",
                "Trigger",
            ),
        ] {
            i18n.set_locale(locale);
            assert_eq!(i18n.t("auto.lead"), lead);
            assert_eq!(i18n.t("auto.schedule_title"), schedule);
            assert_eq!(i18n.t("auto.trigger_title"), trigger);
        }
    }

    #[test]
    fn personalization_local_only_notice_is_localized() {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::ZhCn);
        let zh = i18n.t("more.local_only_notice");
        assert!(zh.contains("profile.json"));
        assert!(zh.contains("暂未"));
        i18n.set_locale(Locale::En);
        let en = i18n.t("more.local_only_notice");
        assert!(en.contains("profile.json"));
        assert!(en.contains("not yet"));
        for locale in Locale::ALL {
            i18n.set_locale(locale);
            let text = i18n.t("more.local_only_notice");
            assert!(!text.trim().is_empty(), "{}: empty", locale.code());
            assert_ne!(text, "more.local_only_notice", "{}", locale.code());
            if locale != Locale::En {
                assert_ne!(
                    text,
                    i18n.messages[&Locale::En]["more.local_only_notice"],
                    "{}: fell back to English",
                    locale.code()
                );
            }
        }
    }

    #[test]
    fn library_preview_controls_have_chinese_and_english_copy() {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::ZhCn);
        assert_eq!(i18n.t("library.add_files"), "添加文件");
        assert_eq!(i18n.t("library.open_default"), "用默认应用打开");
        assert_eq!(i18n.t("library.preview.next"), "下一页");
        assert_eq!(
            i18n.t("library.error.large"),
            "文件超出预览限制，请用默认应用打开。"
        );
        i18n.set_locale(Locale::En);
        assert_eq!(i18n.t("library.add_files"), "Add files");
        assert_eq!(i18n.t("library.open_default"), "Open with default app");
        assert_eq!(i18n.t("library.preview.next"), "Next page");
        assert_eq!(
            i18n.t("library.error.large"),
            "File exceeds the preview limits. Open it with the default app."
        );
    }

    #[test]
    fn my_skills_library_copy_is_localized() {
        let mut i18n = I18n::embedded("Flowy");
        let keys = [
            "skills.library_installed",
            "skills.library_explore",
            "skills.library_no_saved",
            "skills.library_search",
        ];
        for (locale, expected) in [
            (
                Locale::ZhCn,
                ["已安装", "探索技能", "还没有收藏技能。", "搜索我的技能"],
            ),
            (
                Locale::En,
                [
                    "Installed",
                    "Explore skills",
                    "No saved skills yet.",
                    "Search your skills",
                ],
            ),
        ] {
            i18n.set_locale(locale);
            for (key, value) in keys.into_iter().zip(expected) {
                assert_eq!(i18n.t(key), value);
            }
        }
    }

    #[test]
    fn conversation_artifact_actions_have_chinese_and_english_copy() {
        let mut i18n = I18n::embedded("Flowy");
        for (locale, save, source, delete_body) in [
            (
                Locale::ZhCn,
                "另存为",
                "回到原对话",
                "这会永久删除对话历史和资料库中的相关文件，且无法恢复。",
            ),
            (
                Locale::En,
                "Save as",
                "Return to conversation",
                "Conversation history and related files in the library will be permanently deleted. This cannot be undone.",
            ),
        ] {
            i18n.set_locale(locale);
            assert_eq!(i18n.t("library.save_as"), save);
            assert_eq!(i18n.t("library.locate_task"), source);
            assert_eq!(i18n.t("chat.delete_confirm.body"), delete_body);
            for key in [
                "library.empty.true.body",
                "library.empty.search.body",
                "library.source.deleted",
                "library.source.unavailable",
                "chat.delete_confirm.body",
                "chat.status_saving_files",
            ] {
                let message = i18n.t(key);
                assert_ne!(message, "");
                assert_ne!(message, key, "{}: {key}", locale.code());
            }
        }
    }

    #[test]
    fn disk_reload_overrides_one_key_and_keeps_the_rest() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("flowy-i18n-{nanos}-{id}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("en.json"),
            r#"{"login.sign_in_title":"Sign in now"}"#,
        )
        .unwrap();
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::En);
        let original = i18n.t("login.email");
        i18n.reload_dir(&dir);
        assert_eq!(i18n.t("login.sign_in_title"), "Sign in now");
        assert_eq!(i18n.t("login.email"), original);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_key_falls_back_to_english_not_chinese() {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::Ja);
        // `t` substitutes `{product}`, so compare against the substituted form.
        let english = i18n.messages[&Locale::En]["home.title"]
            .replace("{product}", "Flowy");
        assert_ne!(
            english,
            i18n.messages[&Locale::ZhCn]["home.title"],
            "test needs locales that differ for this key"
        );
        let original = i18n.clone();
        assert!(std::sync::Arc::ptr_eq(&original.messages, &i18n.messages));
        std::sync::Arc::make_mut(&mut i18n.messages)
            .get_mut(&Locale::Ja)
            .expect("ja locale is embedded")
            .remove("home.title");
        assert!(original.messages[&Locale::Ja].contains_key("home.title"));
        assert_eq!(i18n.t("home.title"), english);
    }

    #[test]
    fn product_name_is_filled() {
        let i18n = I18n::embedded("Flowy");
        let text = i18n.t("model.lite");
        assert!(text.contains("Flowy"));
        assert!(!text.contains("{product}"));
    }

    #[test]
    fn task_notifications_and_local_data_copy_are_localized() {
        let mut i18n = I18n::embedded("Flowy");
        for (locale, done_title, open_folder) in [
            (Locale::ZhCn, "任务已完成", "打开目录"),
            (Locale::En, "Task complete", "Open folder"),
        ] {
            i18n.set_locale(locale);
            assert_eq!(i18n.t("shell.notify_task_done_title"), done_title);
            assert_eq!(i18n.t("settings.open_folder"), open_folder);
            for key in [
                "shell.notify_task_done_body",
                "shell.notify_task_attention_title",
                "shell.notify_task_attention_body",
                "shell.notify_task_error_title",
                "shell.notify_task_error_body",
                "settings.local_data",
                "settings.local_data_help",
            ] {
                let text = i18n.t(key);
                assert_ne!(text, "");
                assert_ne!(text, key);
                assert!(!text.contains("{product}"));
            }
            let named = i18n.tf(
                "shell.notify_task_done_named_body",
                &[("title", "Weather")],
            );
            assert!(named.contains("Weather"));
            assert!(!named.contains("{title}"));
        }
    }

    #[test]
    fn batch1_scroll_area_a11y_labels_are_localized_across_all_locales() {
        let mut i18n = I18n::embedded("Flowy");
        let keys = [
            "a11y.scroll_appearance",
            "a11y.scroll_invite_dialog",
            "a11y.scroll_login_panel",
            "a11y.scroll_legal_document",
            "a11y.scroll_personalization",
            "a11y.scroll_import_memory",
            "a11y.scroll_add_knowledge",
            "a11y.scroll_workspace_picker",
            "a11y.scroll_settings_nav",
            "a11y.scroll_language_menu",
            "a11y.scroll_settings_account",
            "a11y.scroll_my_skills_list",
            "a11y.scroll_my_skill_details",
            "a11y.scroll_skills_catalog",
            "a11y.scroll_skill_shelf_dialog",
            "a11y.scroll_skill_dialog",
        ];
        i18n.set_locale(Locale::ZhCn);
        assert_eq!(i18n.t("a11y.scroll_appearance"), "外观设置滚动区");
        assert_eq!(i18n.t("a11y.scroll_skills_catalog"), "技能列表滚动区");
        i18n.set_locale(Locale::En);
        assert_eq!(
            i18n.t("a11y.scroll_appearance"),
            "Appearance settings scroll area"
        );
        assert_eq!(
            i18n.t("a11y.scroll_skills_catalog"),
            "Skills catalog scroll area"
        );
        i18n.set_locale(Locale::De);
        assert!(i18n.t("a11y.scroll_import_memory").contains("Erinnerung"));
        i18n.set_locale(Locale::Th);
        assert!(i18n.t("a11y.scroll_import_memory").contains("ความจำ"));
        i18n.set_locale(Locale::Vi);
        assert!(i18n.t("a11y.scroll_import_memory").contains("trí nhớ"));
        for locale in Locale::ALL {
            i18n.set_locale(locale);
            for key in keys {
                let text = i18n.t(key);
                assert!(!text.is_empty(), "{}: {key}", locale.code());
                assert_ne!(text, key, "{}: {key}", locale.code());
                if locale != Locale::En {
                    assert_ne!(
                        text,
                        i18n.messages[&Locale::En][key],
                        "{}: {key} fell back to English",
                        locale.code()
                    );
                }
            }
        }
    }

    #[test]
    fn batch2_scroll_area_a11y_labels_are_localized_across_all_locales() {
        let mut i18n = I18n::embedded("Flowy");
        let keys = [
            "a11y.scroll_automation_canvas",
            "a11y.scroll_automation_manager",
            "a11y.scroll_composer_add_menu",
            "a11y.scroll_source_code",
            "a11y.scroll_home_stage",
            "a11y.scroll_table_preview",
            "a11y.scroll_pending_cards",
            "a11y.scroll_tool_command_preview",
            "a11y.scroll_background_tasks",
            "a11y.scroll_model_menu",
        ];
        i18n.set_locale(Locale::ZhCn);
        assert_eq!(i18n.t("a11y.scroll_home_stage"), "主页工作台滚动区");
        assert_eq!(i18n.t("a11y.scroll_model_menu"), "模型选择菜单滚动区");
        i18n.set_locale(Locale::En);
        assert_eq!(i18n.t("a11y.scroll_home_stage"), "Home stage scroll area");
        assert_eq!(
            i18n.t("a11y.scroll_model_menu"),
            "Model selection menu scroll area"
        );
        for locale in Locale::ALL {
            i18n.set_locale(locale);
            for key in keys {
                let text = i18n.t(key);
                assert!(!text.is_empty(), "{}: {key}", locale.code());
                assert_ne!(text, key, "{}: {key}", locale.code());
                if locale != Locale::En {
                    assert_ne!(
                        text,
                        i18n.messages[&Locale::En][key],
                        "{}: {key} fell back to English",
                        locale.code()
                    );
                }
            }
        }
    }

    #[test]
    fn placeholders_are_replaced() {
        let i18n = I18n::embedded("Flowy");
        let text = i18n.tf("chat.duration_secs", &[("n", "3")]);
        assert!(text.contains('3'));
        assert!(!text.contains("{n}"));
    }

    #[test]
    fn s2_t3_four_entry_a11y_and_question_status_copy_localized() {
        let mut i18n = I18n::embedded("Flowy");
        let keys = [
            "a11y.origin_attention_target_titled",
            "a11y.sidebar_attention_target_titled",
            "a11y.queue_attention_target_titled",
            "a11y.board_attention_target_titled",
        ];
        i18n.set_locale(Locale::ZhCn);
        assert_eq!(
            i18n.tf(
                "a11y.origin_attention_target_titled",
                &[("title", "报告")]
            ),
            "原问题定位 · 报告"
        );
        assert_eq!(
            i18n.tf(
                "a11y.sidebar_attention_target_titled",
                &[("title", "报告")]
            ),
            "侧栏定位 · 报告"
        );
        assert_eq!(
            i18n.tf("a11y.queue_attention_target_titled", &[("title", "报告")]),
            "任务队列定位 · 报告"
        );
        assert_eq!(
            i18n.tf("a11y.board_attention_target_titled", &[("title", "报告")]),
            "看板定位 · 报告"
        );
        assert_eq!(i18n.t("chat.question_processing"), "处理中…");
        assert_eq!(
            i18n.tf("chat.question_scheduled_titled", &[("goal", "查天气")]),
            "已安排 查天气"
        );
        i18n.set_locale(Locale::En);
        assert_eq!(
            i18n.tf(
                "a11y.origin_attention_target_titled",
                &[("title", "Report")]
            ),
            "Open from prompt · Report"
        );
        assert_eq!(
            i18n.tf(
                "a11y.sidebar_attention_target_titled",
                &[("title", "Report")]
            ),
            "Open from sidebar · Report"
        );
        assert_eq!(
            i18n.tf(
                "a11y.queue_attention_target_titled",
                &[("title", "Report")]
            ),
            "Open from queue · Report"
        );
        assert_eq!(
            i18n.tf(
                "a11y.board_attention_target_titled",
                &[("title", "Report")]
            ),
            "Open from board · Report"
        );
        assert_eq!(i18n.t("chat.question_processing"), "Processing…");
        assert!(
            !i18n.t("chat.error_turn_limit_reached").trim().is_empty(),
            "chat.error_turn_limit_reached must be localized in en"
        );
        i18n.set_locale(Locale::ZhCn);
        assert!(
            i18n.t("chat.error_turn_limit_reached").contains("上限"),
            "chat.error_turn_limit_reached must be localized in zh-CN"
        );
        for locale in Locale::ALL {
            i18n.set_locale(locale);
            for key in keys {
                let text = i18n.tf(key, &[("title", "demo")]);
                assert!(
                    text.contains("demo"),
                    "{}: {key} -> {text}",
                    locale.code()
                );
                assert!(!text.contains("{title}"), "{}: {key}", locale.code());
            }
            let cap_msg = i18n.t("chat.error_turn_limit_reached");
            assert!(
                !cap_msg.trim().is_empty()
                    && cap_msg != "chat.error_turn_limit_reached",
                "{}: missing chat.error_turn_limit_reached",
                locale.code()
            );
            for s2_key in [
                "chat.result_missing_deliverable",
                "chat.no_full_text_available",
                "chat.full_text_truncated_open_file",
                "chat.choose_file_preview_prompt",
            ] {
                let translated =
                    if s2_key == "chat.full_text_truncated_open_file" {
                        i18n.tf(s2_key, &[("name", "brief.md")])
                    } else {
                        i18n.t(s2_key)
                    };
                assert!(
                    !translated.trim().is_empty() && translated != s2_key,
                    "{}: missing {s2_key}",
                    locale.code()
                );
                if s2_key == "chat.full_text_truncated_open_file" {
                    assert!(
                        translated.contains("brief.md")
                            && !translated.contains("{name}"),
                        "{}: placeholder failure for {s2_key} -> {translated}",
                        locale.code()
                    );
                }
            }
        }
        i18n.set_locale(Locale::ZhCn);
        assert_eq!(
            i18n.t("chat.no_full_text_available"),
            "这次没有生成可用的简报，目前没有全文可贴。"
        );
        assert!(
            !i18n.t("chat.result_missing_deliverable").trim().is_empty()
                && i18n.t("chat.result_missing_deliverable")
                    != "chat.result_missing_deliverable"
        );
        i18n.set_locale(Locale::En);
        assert!(
            i18n.t("chat.no_full_text_available")
                .contains("no full text")
        );
    }

    #[test]
    fn legacy_standard_handoff_copy_is_localized_across_all_locales() {
        let mut i18n = I18n::embedded("Flowy");
        let keys = [
            "chat.continue_in_new_chat",
            "chat.legacy_session_handoff_hint",
        ];
        i18n.set_locale(Locale::ZhCn);
        assert_eq!(i18n.t("chat.continue_in_new_chat"), "在新对话继续");
        assert!(
            i18n.t("chat.legacy_session_handoff_hint")
                .contains("在新对话继续")
        );
        i18n.set_locale(Locale::En);
        assert_eq!(i18n.t("chat.continue_in_new_chat"), "Continue in new chat");
        assert!(
            i18n.t("chat.legacy_session_handoff_hint")
                .contains("Continue in a new chat")
        );
        for locale in Locale::ALL {
            i18n.set_locale(locale);
            for key in keys {
                let text = i18n.t(key);
                assert!(!text.trim().is_empty(), "{}: {key}", locale.code());
                assert_ne!(text, key, "{}: {key}", locale.code());
                if locale != Locale::En {
                    assert_ne!(
                        text,
                        i18n.messages[&Locale::En][key],
                        "{}: {key} fell back to English",
                        locale.code()
                    );
                }
            }
        }
    }

    #[test]
    fn telemetry_diagnostics_copy_is_localized_across_all_locales() {
        let mut i18n = I18n::embedded("Flowy");
        let keys = [
            "diag.llm_call",
            "diag.tel_model",
            "diag.tel_latency",
            "diag.tel_tokens",
            "diag.tel_stop_reason",
            "diag.tel_status",
            "diag.tel_request_id",
            "diag.ctx_cache_hit",
        ];
        for locale in Locale::ALL {
            i18n.set_locale(locale);
            for key in keys {
                let raw = i18n.t(key);
                assert!(!raw.trim().is_empty(), "{}: {key}", locale.code());
                assert_ne!(raw, key, "{}: {key}", locale.code());
                assert!(
                    !raw.contains('\u{00b7}'),
                    "{}: {key} must not contain U+00B7",
                    locale.code()
                );
                if locale != Locale::En {
                    assert_ne!(
                        raw,
                        i18n.messages[&Locale::En][key],
                        "{}: {key} fell back to English",
                        locale.code()
                    );
                }
            }
            let hit = i18n
                .tf("diag.ctx_cache_hit", &[("pct", "73"), ("tokens", "800")]);
            assert!(
                hit.contains("73") && hit.contains("800") && !hit.contains('{'),
                "{}: diag.ctx_cache_hit placeholder failure -> {hit}",
                locale.code()
            );
        }
    }

    #[test]
    fn office_drawer_preview_copy_is_localized_across_all_locales() {
        let mut i18n = I18n::embedded("Flowy");
        let keys = [
            "drawer.preview_office_quick_hint",
            "drawer.preview_office_truncated",
            "drawer.preview_office_invalid",
            "drawer.preview_office_empty",
            "drawer.preview_pptx_slides_count",
            "drawer.preview_xlsx_sheet_fallback",
            "drawer.preview_xlsx_truncated_hint",
        ];
        for locale in Locale::ALL {
            i18n.set_locale(locale);
            for key in keys {
                let raw = i18n.t(key);
                assert!(!raw.trim().is_empty(), "{}: {key}", locale.code());
                assert_ne!(raw, key, "{}: {key}", locale.code());
                assert!(
                    !raw.contains('\u{00b7}'),
                    "{}: {key} must not contain U+00B7",
                    locale.code()
                );
                if locale != Locale::En {
                    assert_ne!(
                        raw,
                        i18n.messages[&Locale::En][key],
                        "{}: {key} fell back to English",
                        locale.code()
                    );
                }
            }
            let slides =
                i18n.tf("drawer.preview_pptx_slides_count", &[("count", "12")]);
            assert!(
                slides.contains("12") && !slides.contains('{'),
                "{}: drawer.preview_pptx_slides_count placeholder failure -> {slides}",
                locale.code()
            );
            let sheet = i18n
                .tf("drawer.preview_xlsx_sheet_fallback", &[("index", "3")]);
            assert!(
                sheet.contains('3') && !sheet.contains('{'),
                "{}: drawer.preview_xlsx_sheet_fallback placeholder failure -> {sheet}",
                locale.code()
            );
        }
        i18n.set_locale(Locale::ZhHk);
        assert_eq!(
            i18n.tf("drawer.preview_pptx_slides_count", &[("count", "12")]),
            "共 12 張投影片"
        );
    }

    #[test]
    fn scheduled_automation_ui_polish_copy_is_localized_across_all_locales() {
        let mut i18n = I18n::embedded("Flowy");
        let keys = [
            "auto.result_prompt_label",
            "auto.result_retry",
            "auto.result_expand",
            "auto.result_collapse",
            "auto.result_unchanged",
            "auto.duration_secs",
            "auto.retry_started",
            "auto.already_running",
            "auto.not_found",
            "auto.archived_cannot_run",
            "chat.archive_undo_with_automations",
            "notifications.automation_interrupted",
        ];
        for locale in Locale::ALL {
            i18n.set_locale(locale);
            for key in keys {
                let raw = i18n.t(key);
                assert!(!raw.trim().is_empty(), "{}: {key}", locale.code());
                assert_ne!(raw, key, "{}: {key}", locale.code());
                assert!(
                    !raw.contains('\u{00b7}'),
                    "{}: {key} must not contain U+00B7",
                    locale.code()
                );
                if locale != Locale::En {
                    assert_ne!(
                        raw,
                        i18n.messages[&Locale::En][key],
                        "{}: {key} fell back to English",
                        locale.code()
                    );
                }
            }
            let dur = i18n.tf("auto.duration_secs", &[("secs", "14")]);
            assert!(
                dur.contains("14") && !dur.contains('{'),
                "{}: auto.duration_secs placeholder failure -> {dur}",
                locale.code()
            );
            let archive = i18n
                .tf("chat.archive_undo_with_automations", &[("count", "2")]);
            assert!(
                archive.contains('2') && !archive.contains('{'),
                "{}: chat.archive_undo_with_automations placeholder failure -> {archive}",
                locale.code()
            );
        }
        i18n.set_locale(Locale::ZhCn);
        assert_eq!(
            i18n.tf("chat.archive_undo_with_automations", &[("count", "3")]),
            "已归档，同时暂停 3 个定时任务"
        );
    }

    #[test]
    fn dialogue_memory_preview_copy_is_honest_and_symmetric_across_all_locales()
    {
        let mut i18n = I18n::embedded("Flowy");
        let keys = [
            "a11y.scroll_composer_memory_picker",
            "a11y.scroll_composer_memory_preview",
            "a11y.scroll_matter_selector",
            "memory.bind_save_failed",
            "memory.group_current_matter",
            "memory.group_global",
            "memory.load_failed",
            "memory.matter_bound_label",
            "memory.matter_invalid",
            "memory.matter_list_empty",
            "memory.matter_loading_label",
            "memory.matter_option_global",
            "memory.matter_scope_hint",
            "memory.matter_unbound_label",
            "memory.new_chat_isolate",
            "memory.pick_button",
            "memory.picker_empty",
            "memory.picker_empty_global_only",
            "memory.picker_group_empty",
            "memory.picker_no_matches",
            "memory.picker_selected_badge",
            "memory.picker_unbound_hint",
            "memory.preview_count",
            "memory.preview_item_unavailable",
            "memory.preview_item_updated",
            "memory.preview_limit_reached",
            "memory.preview_local_only",
            "memory.preview_remove_item",
            "memory.send_message_only",
            "memory.service_unavailable",
            "memory.switch_confirm_action",
            "memory.switch_confirm_body",
            "memory.switch_confirm_title",
            "memory.untitled_item",
        ];
        for locale in Locale::ALL {
            i18n.set_locale(locale);
            for key in keys {
                let raw = i18n.t(key);
                assert!(!raw.trim().is_empty(), "{}: {key}", locale.code());
                assert_ne!(raw, key, "{}: {key}", locale.code());
                assert!(!raw.contains("已生效"), "{}: {key}", locale.code());
                assert!(!raw.contains("AI 已记住"), "{}: {key}", locale.code());
                assert!(!raw.contains("AI 已記住"), "{}: {key}", locale.code());
            }
            let count = i18n
                .tf("memory.preview_count", &[("count", "2"), ("max", "5")]);
            assert!(
                count.contains('2')
                    && count.contains('5')
                    && !count.contains('{')
            );
            let bound =
                i18n.tf("memory.matter_bound_label", &[("name", "Alpha")]);
            assert!(bound.contains("Alpha") && !bound.contains('{'));
            let body = i18n.tf(
                "memory.switch_confirm_body",
                &[("count", "3"), ("target", "Beta")],
            );
            assert!(
                body.contains('3')
                    && body.contains("Beta")
                    && !body.contains('{')
            );
        }
        i18n.set_locale(Locale::ZhCn);
        assert_eq!(
            i18n.t("memory.preview_local_only"),
            "仅本机预览，模型看不到"
        );
        assert_eq!(i18n.t("memory.send_message_only"), "仅发送消息");
        assert_eq!(
            i18n.t("memory.preview_item_updated"),
            "内容已更新，请重新选择"
        );
    }

    #[test]
    fn automation_os_toast_copy_is_localized_and_redacted_across_all_locales() {
        let mut i18n = I18n::embedded("Flowy");
        let keys = [
            "shell.notify_automation_reminder_title",
            "shell.notify_automation_reminder_body",
            "shell.notify_automation_failed_title",
            "shell.notify_automation_failed_body",
            "shell.notify_automation_interrupted_title",
            "shell.notify_automation_interrupted_body",
            "shell.notify_automation_missed_title",
            "shell.notify_automation_missed_body",
        ];
        for locale in Locale::ALL {
            i18n.set_locale(locale);
            for key in keys {
                let text = i18n.t(key);
                assert!(!text.trim().is_empty(), "{}: {key}", locale.code());
                assert_ne!(text, key, "{}: {key}", locale.code());
                assert!(
                    !text.contains("{product}") && !text.contains('{'),
                    "{}: {key} has unresolved placeholder: {text}",
                    locale.code()
                );
                assert!(
                    !text.contains('\u{00b7}'),
                    "{}: {key} must not contain U+00B7",
                    locale.code()
                );
                if key.ends_with("_body") {
                    assert!(
                        text.contains("Flowy"),
                        "{}: {key} must interpolate product name: {text}",
                        locale.code()
                    );
                }
                if locale != Locale::En {
                    assert_ne!(
                        i18n.messages[&locale][key],
                        i18n.messages[&Locale::En][key],
                        "{}: {key} fell back to English",
                        locale.code()
                    );
                }
            }
        }
    }
}
