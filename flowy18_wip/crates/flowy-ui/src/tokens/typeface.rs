//! Page type. Screens choose a level; size, line height, weight, and color stay here.
use std::sync::OnceLock;

use gpui::{
    App, FontFallbacks, FontWeight, IntoElement, Pixels, Refineable as _,
    RenderOnce, Rgba, SharedString, StyleRefinement, Styled, Window, div,
    prelude::*, px,
};

use crate::ResolvedTheme;
use crate::prelude::*;

const NARROW_WIDTH: f32 = 768.;
/// Shared maximum width for the primary page content column.
pub const PAGE_MAX_WIDTH: f32 = 980.;
/// Shared horizontal/bottom page inset for pure-flex responsive layouts.
pub const PAGE_INSET: Pixels = px(24.);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleLevel {
    Page,
    Hero,
    Section,
    Card,
    Item,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextRole {
    Body,
    Meta,
    Caption,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TypeMetrics {
    pub size: Pixels,
    pub line_height: Pixels,
    pub weight: FontWeight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FontPlatform {
    MacOs,
    Windows,
    Linux,
}

impl FontPlatform {
    const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    const fn default_ui_family(self) -> &'static str {
        match self {
            // CoreText resolves `.SystemUIFont` to `.AppleSystemUIFont` (SF Pro).
            Self::MacOs => ".SystemUIFont",
            // Avoid `.SystemUIFont` on Windows: SPI_GETICONTITLELOGFONT returns
            // Microsoft YaHei UI on zh-CN Windows, widening Latin/numeric glyphs.
            Self::Windows => "Segoe UI",
            Self::Linux => "Noto Sans",
        }
    }

    const fn default_mono_family(self) -> &'static str {
        match self {
            Self::MacOs => "Menlo",
            Self::Windows => "Consolas",
            Self::Linux => "DejaVu Sans Mono",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum CjkScript {
    None = 0,
    ZhCn = 1,
    ZhTw = 2,
    ZhHk = 3,
    Ja = 4,
    Ko = 5,
}

impl CjkScript {
    const COUNT: usize = 6;

    const fn index(self) -> usize {
        self as usize
    }

    fn from_locale(locale_code: &str) -> Self {
        let mut subtags = locale_code
            .trim()
            .split(['-', '_'])
            .filter(|part| !part.is_empty());
        let Some(primary) = subtags.next() else {
            return Self::None;
        };
        if primary.eq_ignore_ascii_case("ja") {
            return Self::Ja;
        }
        if primary.eq_ignore_ascii_case("ko") {
            return Self::Ko;
        }
        if !primary.eq_ignore_ascii_case("zh") {
            return Self::None;
        }
        let mut saw_hant = false;
        for tag in subtags {
            if tag.eq_ignore_ascii_case("hk") || tag.eq_ignore_ascii_case("mo")
            {
                return Self::ZhHk;
            }
            if tag.eq_ignore_ascii_case("tw") {
                return Self::ZhTw;
            }
            if tag.eq_ignore_ascii_case("hant") {
                saw_hant = true;
            }
        }
        if saw_hant { Self::ZhTw } else { Self::ZhCn }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PlatformFontFamilies {
    ui: &'static str,
    mono: &'static str,
}

const LINUX_SANS_CANDIDATES: &[&str] = &[
    "Inter",
    "IBM Plex Sans",
    "Noto Sans",
    "Ubuntu",
    "Cantarell",
    "Adwaita Sans",
    "DejaVu Sans",
    "Liberation Sans",
];

const MACOS_MONO_CANDIDATES: &[&str] = &["SF Mono", "Menlo", "Monaco"];
const WINDOWS_MONO_CANDIDATES: &[&str] = &["Cascadia Mono", "Consolas"];
const LINUX_MONO_CANDIDATES: &[&str] = &[
    "JetBrains Mono",
    "Noto Sans Mono",
    "Ubuntu Mono",
    "Liberation Mono",
    "DejaVu Sans Mono",
];

static PROBED_PLATFORM_FONTS: OnceLock<PlatformFontFamilies> = OnceLock::new();
static CJK_FALLBACK_CACHE: OnceLock<[Option<FontFallbacks>; CjkScript::COUNT]> =
    OnceLock::new();

fn pick_first_installed(
    candidates: &[&'static str],
    available: &[String],
) -> Option<&'static str> {
    candidates
        .iter()
        .copied()
        .find(|candidate| available.iter().any(|name| name == candidate))
}

fn resolve_platform_fonts(
    platform: FontPlatform,
    available: &[String],
) -> PlatformFontFamilies {
    let ui = match platform {
        FontPlatform::MacOs | FontPlatform::Windows => {
            platform.default_ui_family()
        }
        FontPlatform::Linux => {
            pick_first_installed(LINUX_SANS_CANDIDATES, available)
                .unwrap_or_else(|| platform.default_ui_family())
        }
    };
    let mono_candidates = match platform {
        FontPlatform::MacOs => MACOS_MONO_CANDIDATES,
        FontPlatform::Windows => WINDOWS_MONO_CANDIDATES,
        FontPlatform::Linux => LINUX_MONO_CANDIDATES,
    };
    let mono = pick_first_installed(mono_candidates, available)
        .unwrap_or_else(|| platform.default_mono_family());
    PlatformFontFamilies { ui, mono }
}

const fn cjk_fallback_families(
    platform: FontPlatform,
    script: CjkScript,
) -> &'static [&'static str] {
    match (platform, script) {
        (_, CjkScript::None) => &[],
        (FontPlatform::MacOs, CjkScript::ZhCn) => &["PingFang SC"],
        (FontPlatform::MacOs, CjkScript::ZhTw) => &["PingFang TC"],
        (FontPlatform::MacOs, CjkScript::ZhHk) => {
            &["PingFang HK", "PingFang TC"]
        }
        (FontPlatform::MacOs, CjkScript::Ja) => {
            &["Hiragino Sans", "Hiragino Kaku Gothic ProN"]
        }
        (FontPlatform::MacOs, CjkScript::Ko) => &["Apple SD Gothic Neo"],
        (FontPlatform::Windows, CjkScript::ZhCn) => {
            &["Microsoft YaHei UI", "Microsoft YaHei"]
        }
        (FontPlatform::Windows, CjkScript::ZhTw | CjkScript::ZhHk) => {
            &["Microsoft JhengHei UI", "Microsoft JhengHei"]
        }
        (FontPlatform::Windows, CjkScript::Ja) => {
            &["Yu Gothic UI", "Meiryo UI", "Meiryo"]
        }
        (FontPlatform::Windows, CjkScript::Ko) => &["Malgun Gothic"],
        (FontPlatform::Linux, CjkScript::ZhCn) => &[
            "Noto Sans CJK SC",
            "Source Han Sans SC",
            "WenQuanYi Micro Hei",
        ],
        (FontPlatform::Linux, CjkScript::ZhTw) => {
            &["Noto Sans CJK TC", "Source Han Sans TC"]
        }
        (FontPlatform::Linux, CjkScript::ZhHk) => {
            &["Noto Sans CJK HK", "Noto Sans CJK TC"]
        }
        (FontPlatform::Linux, CjkScript::Ja) => {
            &["Noto Sans CJK JP", "Source Han Sans JP"]
        }
        (FontPlatform::Linux, CjkScript::Ko) => {
            &["Noto Sans CJK KR", "Source Han Sans KR"]
        }
    }
}

fn build_cjk_fallbacks(
    platform: FontPlatform,
    script: CjkScript,
) -> Option<FontFallbacks> {
    let families = cjk_fallback_families(platform, script);
    if families.is_empty() {
        None
    } else {
        Some(FontFallbacks::from_fonts(
            families.iter().map(|name| (*name).to_owned()).collect(),
        ))
    }
}

fn cached_cjk_fallbacks(script: CjkScript) -> Option<FontFallbacks> {
    let cache = CJK_FALLBACK_CACHE.get_or_init(|| {
        let platform = FontPlatform::current();
        [
            build_cjk_fallbacks(platform, CjkScript::None),
            build_cjk_fallbacks(platform, CjkScript::ZhCn),
            build_cjk_fallbacks(platform, CjkScript::ZhTw),
            build_cjk_fallbacks(platform, CjkScript::ZhHk),
            build_cjk_fallbacks(platform, CjkScript::Ja),
            build_cjk_fallbacks(platform, CjkScript::Ko),
        ]
    });
    cache[script.index()].clone()
}

fn active_ui_family() -> SharedString {
    SharedString::new_static(PROBED_PLATFORM_FONTS.get().map_or_else(
        || FontPlatform::current().default_ui_family(),
        |probed| probed.ui,
    ))
}

fn active_mono_family() -> SharedString {
    SharedString::new_static(PROBED_PLATFORM_FONTS.get().map_or_else(
        || FontPlatform::current().default_mono_family(),
        |probed| probed.mono,
    ))
}

/// Probes installed OS font families once at startup.
///
/// Picks real multi-weight platform families (e.g. Cascadia Mono on Win11,
/// SF Mono/Menlo on macOS, installed sans/mono on Linux). Skips empty probe
/// results from headless/test text systems so a later real probe can still win.
pub fn init_system_fonts(cx: &App) {
    if PROBED_PLATFORM_FONTS.get().is_some() {
        return;
    }
    let available = cx.text_system().all_font_names();
    if available.is_empty() {
        return;
    }
    let _ = PROBED_PLATFORM_FONTS
        .set(resolve_platform_fonts(FontPlatform::current(), &available));
}

/// Platform-native UI sans font without overriding inherited `font_fallbacks`.
///
/// Window roots should attach [`ui_font_for_locale`] so descendant `.font(ui_font())`
/// calls inherit the active CJK fallback while leaving non-CJK locales on the OS cascade.
#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "flowy_ui::tokens::typeface owns gpui::font construction"
)]
pub fn ui_font() -> gpui::Font {
    gpui::font(active_ui_family())
}

/// Platform-native UI sans font paired with locale-appropriate CJK fallbacks.
///
/// Only the 5 CJK locales (`zh-CN`, `zh-TW`, `zh-HK`, `ja`, `ko`) prepend
/// explicit OS CJK families; all other locales keep `fallbacks: None` so the
/// OS native cascade handles scripts and emoji without cross-script hijacking.
#[must_use]
pub fn ui_font_for_locale(locale_code: &str) -> gpui::Font {
    let mut font = ui_font();
    font.fallbacks = cached_cjk_fallbacks(CjkScript::from_locale(locale_code));
    font
}

/// Platform-native monospace font (`SF Mono`/`Menlo` on macOS, `Cascadia Mono`/
/// `Consolas` on Windows, probed installed mono on Linux).
#[must_use]
#[expect(
    clippy::disallowed_methods,
    reason = "flowy_ui::tokens::typeface owns gpui::font construction"
)]
pub fn mono_font() -> gpui::Font {
    gpui::font(active_mono_family())
}

pub fn page_inset(viewport_width: Pixels) -> Pixels {
    if viewport_width < px(NARROW_WIDTH) {
        px(20.)
    } else {
        px(32.)
    }
}

impl ResolvedTheme {
    fn type_delta(self) -> f32 {
        f32::from(i16::from(self.options.font_size) - 14)
    }

    fn scale(self, base: f32) -> Pixels {
        px((base + self.type_delta()).max(12.))
    }

    #[must_use]
    pub fn title_metrics(
        self,
        level: TitleLevel,
        _viewport_width: Pixels,
    ) -> TypeMetrics {
        let (size, line_height) = match level {
            TitleLevel::Page => (20., 28.),
            TitleLevel::Hero => (32., 40.),
            TitleLevel::Section | TitleLevel::Card => (15., 22.),
            TitleLevel::Item => (14., 20.),
        };
        TypeMetrics {
            size: self.scale(size),
            line_height: self.scale(line_height),
            weight: match level {
                TitleLevel::Hero => FontWeight::SEMIBOLD,
                TitleLevel::Page
                | TitleLevel::Section
                | TitleLevel::Card
                | TitleLevel::Item => FontWeight::MEDIUM,
            },
        }
    }

    #[must_use]
    pub fn text_metrics(self, role: TextRole) -> TypeMetrics {
        match role {
            TextRole::Body => TypeMetrics {
                size: self.body_size(),
                line_height: self.control_line_height(),
                weight: FontWeight::NORMAL,
            },
            TextRole::Meta | TextRole::Caption => {
                let size = self.caption_size();
                TypeMetrics {
                    size,
                    line_height: size * 1.5,
                    weight: FontWeight::NORMAL,
                }
            }
        }
    }

    /// Search fields, filters, buttons, and navigation share one control scale.
    #[must_use]
    pub fn control_metrics(self) -> TypeMetrics {
        TypeMetrics {
            size: self.body_size(),
            line_height: self.control_line_height(),
            weight: FontWeight::MEDIUM,
        }
    }
}

fn styled_text(
    id: gpui::ElementId,
    metrics: TypeMetrics,
    color: Rgba,
    text: impl Into<gpui::SharedString>,
    truncate: bool,
) -> gpui::Div {
    div()
        .font(ui_font())
        .text_size(metrics.size)
        .line_height(metrics.line_height)
        .font_weight(metrics.weight)
        .text_color(color)
        .when(truncate, |text| {
            text.min_w_0().w_full().whitespace_nowrap().truncate()
        })
        .child(gpui_kit::base::SelectableText::new(id, text))
}

#[derive(Clone, Debug, IntoElement)]
#[must_use]
pub struct Title {
    id: gpui::ElementId,
    level: TitleLevel,
    text: gpui::SharedString,
    viewport_width: Pixels,
    truncate: bool,
    style: StyleRefinement,
    theme_override: Option<ResolvedTheme>,
}

impl Title {
    /// Create a title. The element id defaults to this call site; use [`Self::id`]
    /// when one call builds several sibling titles (for example in a loop).
    #[track_caller]
    pub fn new(level: TitleLevel, text: impl Into<gpui::SharedString>) -> Self {
        Self {
            id: gpui::ElementId::CodeLocation(*std::panic::Location::caller()),
            level,
            text: text.into(),
            viewport_width: px(1280.),
            truncate: false,
            style: StyleRefinement::default(),
            theme_override: None,
        }
    }

    pub fn id(mut self, id: impl Into<gpui::ElementId>) -> Self {
        self.id = id.into();
        self
    }

    pub const fn viewport(mut self, width: Pixels) -> Self {
        self.viewport_width = width;
        self
    }

    pub const fn truncate(mut self) -> Self {
        self.truncate = true;
        self
    }

    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
}

impl Styled for Title {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Title {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        let metrics = theme.title_metrics(self.level, self.viewport_width);
        let mut el = styled_text(
            self.id,
            metrics,
            theme.title_ink(),
            self.text,
            self.truncate,
        );
        el.style().refine(&self.style);
        el
    }
}

#[derive(Clone, Debug, IntoElement)]
#[must_use]
pub struct Text {
    id: gpui::ElementId,
    role: TextRole,
    content: gpui::SharedString,
    truncate: bool,
    style: StyleRefinement,
    theme_override: Option<ResolvedTheme>,
}

impl Text {
    /// Create body/meta/caption text. The element id defaults to this call site;
    /// use [`Self::id`] when one call builds several sibling labels.
    #[track_caller]
    pub fn new(role: TextRole, text: impl Into<gpui::SharedString>) -> Self {
        Self {
            id: gpui::ElementId::CodeLocation(*std::panic::Location::caller()),
            role,
            content: text.into(),
            truncate: false,
            style: StyleRefinement::default(),
            theme_override: None,
        }
    }

    pub fn id(mut self, id: impl Into<gpui::ElementId>) -> Self {
        self.id = id.into();
        self
    }

    pub const fn truncate(mut self) -> Self {
        self.truncate = true;
        self
    }

    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
}

impl Styled for Text {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Text {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        let color = match self.role {
            TextRole::Body => theme.ink(),
            TextRole::Meta | TextRole::Caption => theme.muted(),
        };
        let mut el = styled_text(
            self.id,
            theme.text_metrics(self.role),
            color,
            self.content,
            self.truncate,
        );
        el.style().refine(&self.style);
        el
    }
}

#[derive(IntoElement)]
#[must_use]
pub struct SectionHeader {
    title: gpui::SharedString,
    meta: Option<gpui::SharedString>,
    body: Option<gpui::AnyElement>,
    theme_override: Option<ResolvedTheme>,
}

impl SectionHeader {
    pub fn new(title: impl Into<gpui::SharedString>) -> Self {
        Self {
            title: title.into(),
            meta: None,
            body: None,
            theme_override: None,
        }
    }

    pub fn meta(mut self, meta: impl Into<gpui::SharedString>) -> Self {
        self.meta = Some(meta.into());
        self
    }

    pub fn body(mut self, body: impl gpui::IntoElement) -> Self {
        self.body = Some(body.into_any_element());
        self
    }

    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
}

impl RenderOnce for SectionHeader {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        let mut header = h_flex()
            .min_h(px(28.))
            .gap(px(6.))
            .child(Title::new(TitleLevel::Section, self.title).theme(theme));
        if let Some(meta) = self.meta {
            header = header.child(Text::new(TextRole::Meta, meta).theme(theme));
        }
        let mut section = v_flex().w_full().gap(px(12.)).child(header);
        if let Some(body) = self.body {
            section = section.child(body);
        }
        section
    }
}

impl std::fmt::Debug for SectionHeader {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SectionHeader")
            .field("title", &self.title)
            .field("meta", &self.meta)
            .finish_non_exhaustive()
    }
}

#[derive(IntoElement)]
#[must_use]
pub struct PageColumn {
    children: Vec<gpui::AnyElement>,
    style: StyleRefinement,
}

impl PageColumn {
    pub fn new() -> Self {
        Self {
            children: Vec::new(),
            style: StyleRefinement::default(),
        }
    }
}

impl Styled for PageColumn {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl gpui::ParentElement for PageColumn {
    fn extend(&mut self, elements: impl IntoIterator<Item = gpui::AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for PageColumn {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let mut root = div().w_full().pt(px(16.)).pb(PAGE_INSET).child(
            v_flex()
                .w_full()
                .min_w_0()
                .max_w(px(PAGE_MAX_WIDTH))
                .mx_auto()
                .px(PAGE_INSET)
                .gap(px(24.))
                .children(self.children),
        );
        root.style().refine(&self.style);
        root
    }
}

impl Default for PageColumn {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for PageColumn {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("PageColumn").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CjkScript, FontPlatform, TextRole, TitleLevel, build_cjk_fallbacks,
        mono_font, resolve_platform_fonts, ui_font, ui_font_for_locale,
    };
    use crate::{ResolvedTheme, ThemeMode, ThemeOptions};
    use gpui::{
        FontWeight, Refineable as _, TextStyle, TextStyleRefinement, px,
    };

    fn theme(font_size: u8) -> ResolvedTheme {
        ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                font_size,
                ..ThemeOptions::default()
            },
            false,
        )
    }

    #[test]
    fn resolves_platform_native_ui_and_mono_families() {
        let mac_stock = resolve_platform_fonts(
            FontPlatform::MacOs,
            &["Helvetica".into(), "Menlo".into()],
        );
        assert_eq!(mac_stock.ui, ".SystemUIFont");
        assert_eq!(mac_stock.mono, "Menlo");

        let mac_sf_mono = resolve_platform_fonts(
            FontPlatform::MacOs,
            &["SF Mono".into(), "Menlo".into()],
        );
        assert_eq!(mac_sf_mono.ui, ".SystemUIFont");
        assert_eq!(mac_sf_mono.mono, "SF Mono");

        let win11 = resolve_platform_fonts(
            FontPlatform::Windows,
            &["Segoe UI".into(), "Cascadia Mono".into(), "Consolas".into()],
        );
        assert_eq!(win11.ui, "Segoe UI");
        assert_eq!(win11.mono, "Cascadia Mono");

        let win10 = resolve_platform_fonts(
            FontPlatform::Windows,
            &["Segoe UI".into(), "Consolas".into()],
        );
        assert_eq!(win10.ui, "Segoe UI");
        assert_eq!(win10.mono, "Consolas");

        let linux_ubuntu = resolve_platform_fonts(
            FontPlatform::Linux,
            &["Ubuntu".into(), "Ubuntu Mono".into(), "DejaVu Sans".into()],
        );
        assert_eq!(linux_ubuntu.ui, "Ubuntu");
        assert_eq!(linux_ubuntu.mono, "Ubuntu Mono");

        let linux_minimal = resolve_platform_fonts(FontPlatform::Linux, &[]);
        assert_eq!(linux_minimal.ui, "Noto Sans");
        assert_eq!(linux_minimal.mono, "DejaVu Sans Mono");
    }

    #[test]
    fn cjk_fallbacks_scope_to_five_cjk_locales_only() {
        for non_cjk in [
            "en", "en-US", "ar", "id", "cs", "de", "es", "es-419", "fr", "hi",
            "it", "nl", "pl", "pt-BR", "pt-PT", "th", "tr", "uk", "vi", "",
            "   ", "---", "zz-XX",
        ] {
            let script = CjkScript::from_locale(non_cjk);
            assert_eq!(script, CjkScript::None, "locale={non_cjk}");
            for platform in [
                FontPlatform::MacOs,
                FontPlatform::Windows,
                FontPlatform::Linux,
            ] {
                assert_eq!(build_cjk_fallbacks(platform, script), None);
            }
        }

        assert_eq!(CjkScript::from_locale("zh"), CjkScript::ZhCn);
        assert_eq!(CjkScript::from_locale("zh-CN"), CjkScript::ZhCn);
        assert_eq!(CjkScript::from_locale("zh_cn"), CjkScript::ZhCn);
        assert_eq!(CjkScript::from_locale("zh-Hans-SG"), CjkScript::ZhCn);
        assert_eq!(CjkScript::from_locale("zh-TW"), CjkScript::ZhTw);
        assert_eq!(CjkScript::from_locale("zh-Hant"), CjkScript::ZhTw);
        assert_eq!(CjkScript::from_locale("zh-Hant-TW"), CjkScript::ZhTw);
        assert_eq!(CjkScript::from_locale("zh-HK"), CjkScript::ZhHk);
        assert_eq!(CjkScript::from_locale("zh-Hant-HK"), CjkScript::ZhHk);
        assert_eq!(CjkScript::from_locale("zh-MO"), CjkScript::ZhHk);
        assert_eq!(CjkScript::from_locale("ja"), CjkScript::Ja);
        assert_eq!(CjkScript::from_locale("ja-JP"), CjkScript::Ja);
        assert_eq!(CjkScript::from_locale("ko"), CjkScript::Ko);
        assert_eq!(CjkScript::from_locale("ko_KR"), CjkScript::Ko);

        // macOS never injects Windows Microsoft YaHei, and zh-TW/ja never get PingFang SC.
        assert_eq!(
            build_cjk_fallbacks(FontPlatform::MacOs, CjkScript::ZhCn)
                .map(|f| f.fallback_list().to_vec()),
            Some(vec!["PingFang SC".to_owned()])
        );
        assert_eq!(
            build_cjk_fallbacks(FontPlatform::MacOs, CjkScript::ZhTw)
                .map(|f| f.fallback_list().to_vec()),
            Some(vec!["PingFang TC".to_owned()])
        );
        assert_eq!(
            build_cjk_fallbacks(FontPlatform::MacOs, CjkScript::ZhHk)
                .map(|f| f.fallback_list().to_vec()),
            Some(vec!["PingFang HK".to_owned(), "PingFang TC".to_owned()])
        );
        assert_eq!(
            build_cjk_fallbacks(FontPlatform::MacOs, CjkScript::Ja)
                .map(|f| f.fallback_list().to_vec()),
            Some(vec![
                "Hiragino Sans".to_owned(),
                "Hiragino Kaku Gothic ProN".to_owned(),
            ])
        );
        assert_eq!(
            build_cjk_fallbacks(FontPlatform::Windows, CjkScript::ZhCn)
                .map(|f| f.fallback_list().to_vec()),
            Some(vec![
                "Microsoft YaHei UI".to_owned(),
                "Microsoft YaHei".to_owned(),
            ])
        );
        assert_eq!(
            build_cjk_fallbacks(FontPlatform::Windows, CjkScript::Ja)
                .map(|f| f.fallback_list().to_vec()),
            Some(vec![
                "Yu Gothic UI".to_owned(),
                "Meiryo UI".to_owned(),
                "Meiryo".to_owned(),
            ])
        );
        assert_eq!(
            build_cjk_fallbacks(FontPlatform::Linux, CjkScript::Ko)
                .map(|f| f.fallback_list().to_vec()),
            Some(vec![
                "Noto Sans CJK KR".to_owned(),
                "Source Han Sans KR".to_owned(),
            ])
        );
    }

    #[test]
    fn child_ui_font_preserves_root_locale_fallbacks_when_refined() {
        let root_font = ui_font_for_locale("zh-TW");
        assert!(root_font.fallbacks.is_some());
        assert_eq!(ui_font().fallbacks, None);
        assert_eq!(ui_font_for_locale("en").fallbacks, None);
        assert_ne!(mono_font().family.as_ref(), "monospace");

        let mut style = TextStyle::default();
        style.refine(&TextStyleRefinement {
            font_family: Some(root_font.family),
            font_fallbacks: root_font.fallbacks.clone(),
            ..TextStyleRefinement::default()
        });
        // Simulates a descendant calling `.font(ui_font())`.
        let child_font = ui_font();
        style.refine(&TextStyleRefinement {
            font_family: Some(child_font.family),
            font_features: Some(child_font.features),
            font_weight: Some(child_font.weight),
            font_style: Some(child_font.style),
            font_fallbacks: child_font.fallbacks,
            ..TextStyleRefinement::default()
        });
        assert_eq!(style.font_fallbacks, root_font.fallbacks);
    }

    #[test]
    fn typography_roles_stay_in_sync_across_user_sizes() {
        for size in 12..=16 {
            let t = theme(size);
            for (level, expected) in [
                (TitleLevel::Page, t.page_title_size()),
                (TitleLevel::Section, t.section_title_size()),
                (TitleLevel::Card, t.section_title_size()),
                (TitleLevel::Item, t.body_size()),
            ] {
                let metrics = t.title_metrics(level, px(800.));
                assert_eq!(metrics.size, expected);
                assert_eq!(metrics.weight, FontWeight::MEDIUM);
            }
            for role in [TextRole::Caption, TextRole::Meta] {
                let metrics = t.text_metrics(role);
                assert_eq!(metrics.size, t.caption_size());
                assert_eq!(metrics.weight, FontWeight::NORMAL);
                assert!(
                    metrics.size >= px(12.) && metrics.size <= t.body_size()
                );
            }
            assert_eq!(
                t.text_metrics(TextRole::Body).weight,
                FontWeight::NORMAL
            );
        }
    }

    #[test]
    fn type_scale_aligns_with_resolved_theme_and_clamps_caption_at_12px() {
        let base = theme(14);
        let page = base.title_metrics(TitleLevel::Page, px(1280.));
        assert_eq!(page.size, base.page_title_size());
        assert_eq!(page.size, px(20.));
        assert_eq!(page.line_height, px(28.));
        assert_eq!(page.weight, FontWeight::MEDIUM);
        let narrow = base.title_metrics(TitleLevel::Page, px(700.));
        assert_eq!(narrow, page);

        let hero = base.title_metrics(TitleLevel::Hero, px(1280.));
        assert_eq!(hero.size, px(32.));
        assert_eq!(hero.line_height, px(40.));
        assert_eq!(hero.weight, FontWeight::SEMIBOLD);

        for level in [TitleLevel::Section, TitleLevel::Card] {
            let metrics = base.title_metrics(level, px(1280.));
            assert_eq!(metrics.size, base.section_title_size());
            assert_eq!(metrics.size, px(15.));
            assert_eq!(metrics.line_height, px(22.));
            assert_eq!(metrics.weight, FontWeight::MEDIUM);
        }

        let item = base.title_metrics(TitleLevel::Item, px(1280.));
        assert_eq!(item.size, base.body_size());
        assert_eq!(item.line_height, base.control_line_height());
        assert_eq!(item.weight, FontWeight::MEDIUM);

        assert_eq!(base.text_metrics(TextRole::Body).size, px(14.));
        assert_eq!(base.text_metrics(TextRole::Meta).size, px(12.));
        assert_eq!(base.text_metrics(TextRole::Meta).line_height, px(18.));
        assert_eq!(base.text_metrics(TextRole::Caption).size, px(12.));
        assert_eq!(base.text_metrics(TextRole::Caption).line_height, px(18.));
        assert_eq!(base.control_metrics().weight, FontWeight::MEDIUM);

        assert_eq!(
            theme(12).title_metrics(TitleLevel::Page, px(1280.)).size,
            px(18.)
        );
        assert_eq!(theme(12).text_metrics(TextRole::Caption).size, px(12.));
        assert_eq!(
            theme(12).text_metrics(TextRole::Caption).line_height,
            px(18.)
        );
        assert_eq!(
            theme(16).title_metrics(TitleLevel::Page, px(1280.)).size,
            px(22.)
        );
        assert_eq!(theme(16).text_metrics(TextRole::Meta).size, px(14.));
    }
}
