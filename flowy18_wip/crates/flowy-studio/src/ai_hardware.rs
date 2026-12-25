//! AI Hardware discovery and storefront surface.
//!
//! The first iteration deliberately uses fixture data. Keep the view boundary
//! independent from discovery and commerce transports so the mock arrays can
//! be replaced by `AiHardwareCatalog` / `DeviceDiscoveryPort` projections
//! without changing the page layout.

use std::sync::{Arc, OnceLock};

use flowy_i18n::I18n;
use flowy_ui::{self as ui, ActiveTheme as _, Clickable as _, ControlVariant};
use gpui::{
    AnyElement, Context, FontWeight, SharedString, div, prelude::*, px,
};

#[derive(Debug, Default)]
pub struct AiHardwareView {
    active_device: Option<&'static str>,
    expanded_device: Option<&'static str>,
    feedback: Option<String>,
}

#[derive(Clone, Copy)]
struct LocalDevice {
    id: &'static str,
    name_key: &'static str,
    kind: &'static str,
    connection_key: &'static str,
    address: &'static str,
    compute: &'static str,
    memory: &'static str,
    runtime: &'static str,
    detail: &'static str,
}

const LOCAL_DEVICES: [LocalDevice; 3] = [
    LocalDevice {
        id: "this-mac",
        name_key: "hardware.local.this_machine",
        kind: "MAC",
        connection_key: "hardware.local.this_device",
        address: "Local device",
        compute: "Apple M3 Max",
        memory: "48 GB unified memory",
        runtime: "Metal · MLX · llama.cpp",
        detail: "hardware.local.detail_mac",
    },
    LocalDevice {
        id: "gpu-node",
        name_key: "hardware.local.gpu_node",
        kind: "GPU",
        connection_key: "hardware.local.network_device",
        address: "192.168.1.42",
        compute: "NVIDIA GeForce RTX 4090",
        memory: "24 GB VRAM",
        runtime: "CUDA · vLLM · llama.cpp",
        detail: "hardware.local.detail_gpu",
    },
    LocalDevice {
        id: "edge-node",
        name_key: "hardware.local.edge_node",
        kind: "EDGE",
        connection_key: "hardware.local.network_device",
        address: "192.168.1.18",
        compute: "NVIDIA Jetson AGX Orin",
        memory: "64 GB shared memory",
        runtime: "TensorRT · CUDA · ONNX Runtime",
        detail: "hardware.local.detail_edge",
    },
];

#[derive(Clone, Copy)]
struct StoreProduct {
    id: &'static str,
    name: &'static str,
    category_key: &'static str,
    description_key: &'static str,
    image: &'static str,
    spec_one_key: &'static str,
    spec_two_key: &'static str,
}

// Three intentionally separate catalogs: storage, ARM64 AI compute and x64 AIPC.
// These fixtures contain product identity only; prices and live availability
// belong to the server catalog and are not fabricated in the desktop client.
const STORE_PRODUCTS: [StoreProduct; 4] = [
    StoreProduct {
        id: "pascari-ssd",
        name: "PASCARI SSD",
        category_key: "hardware.category.ai_ssd",
        description_key: "hardware.product.pascari.description",
        image: "pascari",
        spec_one_key: "hardware.product.pascari.spec_one",
        spec_two_key: "hardware.product.pascari.spec_two",
    },
    StoreProduct {
        id: "flowyaipc-ai-mate",
        name: "FlowyAIPC AI-Mate",
        category_key: "hardware.category.arm64_ai",
        description_key: "hardware.product.ai_mate.description",
        image: "ai-mate",
        spec_one_key: "hardware.product.ai_mate.spec_one",
        spec_two_key: "hardware.product.ai_mate.spec_two",
    },
    StoreProduct {
        id: "xiaomi-ai395",
        name: "Xiaomi PC (AMD AI+ 395)",
        category_key: "hardware.category.x64_aipc",
        description_key: "hardware.product.xiaomi.description",
        image: "xiaomi",
        spec_one_key: "hardware.product.xiaomi.spec_one",
        spec_two_key: "hardware.product.xiaomi.spec_two",
    },
    StoreProduct {
        id: "gmk-ai495",
        name: "GMK (AMD AI+ 495)",
        category_key: "hardware.category.x64_aipc",
        description_key: "hardware.product.gmk.description",
        image: "gmk",
        spec_one_key: "hardware.product.gmk.spec_one",
        spec_two_key: "hardware.product.gmk.spec_two",
    },
];

impl AiHardwareView {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Renders the AI Hardware page below the host-owned primary shell bar.
    /// Product imagery is bundled; live prices and inventory are intentionally
    /// delegated to the server catalog rather than mocked in the desktop UI.
    pub fn render_surface(
        &self,
        top_bar: AnyElement,
        i18n: &I18n,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let body = div()
            .w_full()
            .max_w(px(1360.))
            .mx_auto()
            .px(theme.space(24.))
            .py(theme.space(24.))
            .flex()
            .flex_col()
            .gap(theme.space(24.))
            .child(self.page_heading(i18n, theme, cx))
            .child(self.local_devices_section(i18n, theme, cx))
            .child(Self::store_section(i18n, theme, cx));

        let content = ui::scroll_area("ai-hardware-scroll", &theme)
            .a11y_label(i18n.t("a11y.scroll_ai_hardware"))
            .debug_selector(|| "ai-hardware-scroll".to_owned())
            .flex_1()
            .min_h_0()
            .viewport_style(|style| style.px(px(24.)))
            .child(body);

        div()
            .id("ai-hardware-surface")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .flex()
            .flex_col()
            .child(top_bar)
            .child(content)
            .into_any_element()
    }

    /// Large, editorial hero: one clear promise, one primary action and a
    /// product stage. The layout wraps instead of clipping on narrow windows.
    fn page_heading(
        &self,
        i18n: &I18n,
        theme: ui::ResolvedTheme,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let eyebrow = i18n.t("hardware.hero.eyebrow");
        let title = i18n.t("hardware.hero.title");
        let subtitle = i18n.t("hardware.hero.subtitle");
        let cta_label = i18n.t("hardware.hero.cta");
        let cta_feedback = i18n.t("hardware.hero.cta_feedback");
        let cta = ui::Button::new("ai-hardware-explore-store", cta_label)
            .variant(ControlVariant::Primary)
            .size(ui::ControlSize::Medium)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.feedback = Some(cta_feedback.clone());
                cx.notify();
            }))
            .into_any_element();

        let mut hero = div()
            .id("ai-hardware-hero")
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(theme.space(24.))
            .p(theme.space(24.))
            .rounded(theme.modal_radius())
            .border_1()
            .border_color(theme.control_border())
            .bg(theme.soft())
            .child(
                div()
                    .flex_1()
                    .min_w(px(320.))
                    .max_w(px(600.))
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(theme.space(12.))
                    .child(Self::optimized_badge(eyebrow, theme))
                    .child(
                        div()
                            .font(ui::ui_font())
                            .text_size(theme.page_title_size())
                            .line_height(px(38.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink())
                            .child(title),
                    )
                    .child(
                        div()
                            .max_w(px(560.))
                            .font(ui::ui_font())
                            .text_size(theme.body_size())
                            .line_height(theme.multiline_line_height())
                            .text_color(theme.muted())
                            .child(subtitle),
                    )
                    .child(cta)
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.))
                            .mt(px(4.))
                            .child(Self::neutral_badge(
                                i18n.t("hardware.category.ai_ssd"),
                                theme,
                            ))
                            .child(Self::neutral_badge(
                                i18n.t("hardware.category.arm64_ai"),
                                theme,
                            ))
                            .child(Self::neutral_badge(
                                i18n.t("hardware.category.x64_aipc"),
                                theme,
                            )),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(320.))
                    .max_w(px(560.))
                    .h(px(280.))
                    .rounded(theme.radius_card())
                    .overflow_hidden()
                    .bg(theme.card())
                    .child(
                        product_image("ai-mate")
                            .w_full()
                            .h_full()
                            .object_fit(gpui::ObjectFit::Cover),
                    ),
            );

        if let Some(message) = &self.feedback {
            let message = message.clone();
            let dismiss_label = i18n.t("hardware.feedback.dismiss");
            let dismiss =
                ui::Button::new("ai-hardware-dismiss-feedback", dismiss_label)
                    .ghost()
                    .size(ui::ControlSize::Small)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.feedback = None;
                        cx.notify();
                    }))
                    .into_any_element();
            hero = hero.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .px(theme.space(12.))
                    .py(theme.space(8.))
                    .rounded(theme.radius_control())
                    .bg(theme.card())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(theme.helper_size())
                            .text_color(theme.ink())
                            .child(message),
                    )
                    .child(dismiss),
            );
        }
        hero.into_any_element()
    }

    fn local_devices_section(
        &self,
        i18n: &I18n,
        theme: ui::ResolvedTheme,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let section_title = i18n.t("hardware.local.title");
        let section_subtitle = i18n.t("hardware.local.subtitle");
        let demo_label = i18n.t("hardware.local.demo_badge");
        let device_count = LOCAL_DEVICES.len().to_string();
        let count = i18n.tf(
            "hardware.local.found_count",
            &[("count", device_count.as_str())],
        );
        let device_cards = LOCAL_DEVICES
            .iter()
            .map(|device| self.device_card(device, i18n, theme, cx));

        div()
            .flex()
            .flex_col()
            .gap(theme.space(12.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .font(ui::ui_font())
                                    .text_size(theme.section_title_size())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.ink())
                                    .child(section_title),
                            )
                            .child(
                                div()
                                    .font(ui::ui_font())
                                    .text_size(theme.caption_size())
                                    .text_color(theme.muted())
                                    .child(section_subtitle),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(Self::neutral_badge(count, theme))
                            .child(Self::neutral_badge(demo_label, theme)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(theme.space(12.))
                    .children(device_cards),
            )
            .into_any_element()
    }

    fn device_card(
        &self,
        device: &LocalDevice,
        i18n: &I18n,
        theme: ui::ResolvedTheme,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let active = self.active_device == Some(device.id);
        let expanded = self.expanded_device == Some(device.id);
        let title = i18n.t(device.name_key);
        let connection = i18n.t(device.connection_key);
        let device_id = device.id;
        let use_label = i18n.t("hardware.local.use");
        let active_label = i18n.t("hardware.local.active");
        let detail_label = if expanded {
            i18n.t("hardware.local.hide_detail")
        } else {
            i18n.t("hardware.local.detail")
        };
        let feedback_label = i18n.t("hardware.feedback.device_selected");
        let address_label = i18n.t("hardware.local.ip");
        let compute_label = i18n.t("hardware.local.compute");
        let memory_label = i18n.t("hardware.local.memory");
        let runtime_label = i18n.t("hardware.local.runtime");

        let use_button = ui::Button::new(
            SharedString::from(format!("ai-hardware-use-{}", device.id)),
            if active {
                active_label.clone()
            } else {
                use_label
            },
        )
        .variant(if active {
            ControlVariant::Secondary
        } else {
            ControlVariant::Primary
        })
        .size(ui::ControlSize::Small)
        .on_click(cx.listener({
            let name = title.clone();
            move |this, _, _, cx| {
                this.active_device = Some(device_id);
                this.feedback = Some(format!("{name} · {feedback_label}"));
                cx.notify();
            }
        }))
        .into_any_element();

        let detail_button = ui::Button::new(
            SharedString::from(format!("ai-hardware-detail-{}", device.id)),
            detail_label,
        )
        .variant(ControlVariant::Secondary)
        .size(ui::ControlSize::Small)
        .on_click(cx.listener(move |this, _, _, cx| {
            this.expanded_device = if this.expanded_device == Some(device_id) {
                None
            } else {
                Some(device_id)
            };
            cx.notify();
        }))
        .into_any_element();

        let border = if active {
            theme.control_border_hover()
        } else {
            theme.control_border()
        };
        let surface = if active {
            theme.selected_bg()
        } else {
            theme.card()
        };
        let mut card = div()
            .id(SharedString::from(format!(
                "ai-hardware-device-{}",
                device.id
            )))
            .flex_1()
            .min_w(px(300.))
            .max_w(px(380.))
            .flex()
            .flex_col()
            .gap(theme.space(12.))
            .p(theme.space(16.))
            .rounded(theme.radius_card())
            .border_1()
            .border_color(border)
            .bg(surface)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(11.))
                    .child(
                        div()
                            .size(px(40.))
                            .flex_none()
                            .rounded(theme.radius_tile())
                            .bg(theme.soft())
                            .flex()
                            .items_center()
                            .justify_center()
                            .font(ui::ui_font())
                            .text_size(theme.helper_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink())
                            .child(device.kind),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .font(ui::ui_font())
                                    .text_size(theme.body_size())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.ink())
                                    .child(title),
                            )
                            .child(
                                div()
                                    .font(ui::ui_font())
                                    .text_size(theme.caption_size())
                                    .text_color(theme.muted())
                                    .child(connection),
                            ),
                    )
                    .when(active, |row| {
                        row.child(Self::active_badge(active_label, theme))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(theme.helper_size())
                            .text_color(theme.muted())
                            .child(i18n.t("hardware.local.available")),
                    )
                    .child(
                        div()
                            .font(ui::mono_font())
                            .text_size(theme.caption_size())
                            .text_color(theme.ink())
                            .child(device.address),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(7.))
                    .child(use_button)
                    .child(detail_button),
            );

        if expanded {
            let detail_title = i18n.t(device.detail);
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(theme.space(12.))
                    .rounded(theme.radius_control())
                    .bg(theme.canvas())
                    .child(
                        div()
                            .text_size(theme.caption_size())
                            .line_height(theme.multiline_line_height())
                            .text_color(theme.muted())
                            .child(detail_title),
                    )
                    .child(Self::detail_pair(
                        address_label,
                        device.address,
                        theme,
                    ))
                    .child(Self::detail_pair(
                        compute_label,
                        device.compute,
                        theme,
                    ))
                    .child(Self::detail_pair(
                        memory_label,
                        device.memory,
                        theme,
                    ))
                    .child(Self::detail_pair(
                        runtime_label,
                        device.runtime,
                        theme,
                    )),
            );
        }
        card.into_any_element()
    }

    fn store_section(
        i18n: &I18n,
        theme: ui::ResolvedTheme,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let title = i18n.t("hardware.store.title");
        let subtitle = i18n.t("hardware.store.refined_subtitle");
        let server_note = i18n.t("hardware.store.server_catalog_note");

        div()
            .id("ai-hardware-store")
            .w_full()
            .flex()
            .flex_col()
            .gap(theme.space(24.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .child(
                                div()
                                    .font(ui::ui_font())
                                    .text_size(theme.page_title_size())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.ink())
                                    .child(title),
                            )
                            .child(
                                div()
                                    .max_w(px(760.))
                                    .font(ui::ui_font())
                                    .text_size(theme.body_size())
                                    .line_height(theme.multiline_line_height())
                                    .text_color(theme.muted())
                                    .child(subtitle),
                            ),
                    )
                    .child(Self::neutral_badge(
                        i18n.t("hardware.store.server_catalog_badge"),
                        theme,
                    )),
            )
            .child(Self::catalog_family_section(
                "01",
                "hardware.family.ai_ssd.title",
                "hardware.family.ai_ssd.subtitle",
                &STORE_PRODUCTS[0..1],
                true,
                i18n,
                theme,
                cx,
            ))
            .child(Self::catalog_family_section(
                "02",
                "hardware.family.arm64.title",
                "hardware.family.arm64.subtitle",
                &STORE_PRODUCTS[1..2],
                true,
                i18n,
                theme,
                cx,
            ))
            .child(Self::catalog_family_section(
                "03",
                "hardware.family.x64.title",
                "hardware.family.x64.subtitle",
                &STORE_PRODUCTS[2..4],
                false,
                i18n,
                theme,
                cx,
            ))
            .child(
                div()
                    .w_full()
                    .px(theme.space(12.))
                    .py(theme.space(8.))
                    .rounded(theme.radius_control())
                    .bg(theme.soft())
                    .text_size(theme.caption_size())
                    .line_height(theme.multiline_line_height())
                    .text_color(theme.muted())
                    .child(server_note),
            )
            .into_any_element()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "family renderer keeps category metadata and host inputs explicit"
    )]
    fn catalog_family_section(
        index: &'static str,
        title_key: &'static str,
        subtitle_key: &'static str,
        products: &[StoreProduct],
        featured: bool,
        i18n: &I18n,
        theme: ui::ResolvedTheme,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let count_key = if products.len() == 1 {
            "hardware.family.single_product"
        } else {
            "hardware.family.multiple_products"
        };
        let product_count = products.len().to_string();
        let count = i18n.tf(count_key, &[("count", product_count.as_str())]);
        let items = products.iter().map(|product| {
            Self::product_card(product, featured, i18n, theme, cx)
        });

        div()
            .id(SharedString::from(format!("ai-hardware-family-{index}")))
            .w_full()
            .flex()
            .flex_col()
            .gap(theme.space(12.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(theme.space(10.))
                    .child(
                        div()
                            .size(px(34.))
                            .flex_none()
                            .rounded(theme.radius_pill())
                            .bg(theme.soft())
                            .flex()
                            .items_center()
                            .justify_center()
                            .font(ui::mono_font())
                            .text_size(theme.caption_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted())
                            .child(index),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .font(ui::ui_font())
                                    .text_size(theme.section_title_size())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.ink())
                                    .child(i18n.t(title_key)),
                            )
                            .child(
                                div()
                                    .font(ui::ui_font())
                                    .text_size(theme.caption_size())
                                    .line_height(theme.multiline_line_height())
                                    .text_color(theme.muted())
                                    .child(i18n.t(subtitle_key)),
                            ),
                    )
                    .child(Self::neutral_badge(count, theme)),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_stretch()
                    .gap(theme.space(12.))
                    .children(items),
            )
            .into_any_element()
    }

    fn product_card(
        product: &StoreProduct,
        featured: bool,
        i18n: &I18n,
        theme: ui::ResolvedTheme,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let buy_feedback = i18n
            .tf("hardware.feedback.checkout_demo", &[("name", product.name)]);
        let buy_button = ui::Button::new(
            SharedString::from(format!("ai-hardware-buy-{}", product.id)),
            i18n.t("hardware.store.buy"),
        )
        .variant(ControlVariant::Primary)
        .size(ui::ControlSize::Medium)
        .on_click(cx.listener(move |this, _, _, cx| {
            this.feedback = Some(buy_feedback.clone());
            cx.notify();
        }))
        .into_any_element();

        let image_height = if featured { 252. } else { 206. };
        let image = div()
            .w_full()
            .h(px(image_height))
            .rounded(theme.radius_card())
            .overflow_hidden()
            .bg(theme.soft())
            .child(
                product_image(product.image)
                    .w_full()
                    .h_full()
                    .object_fit(gpui::ObjectFit::Cover),
            );

        let details = div()
            .flex()
            .flex_col()
            .items_start()
            .gap(theme.space(10.))
            .child(Self::optimized_badge(
                i18n.t("hardware.store.optimized_badge"),
                theme,
            ))
            .child(
                div()
                    .font(ui::ui_font())
                    .text_size(if featured {
                        theme.page_title_size()
                    } else {
                        theme.section_title_size()
                    })
                    .font_weight(FontWeight::MEDIUM)
                    .line_height(theme.multiline_line_height())
                    .text_color(theme.ink())
                    .child(product.name),
            )
            .child(
                div()
                    .font(ui::ui_font())
                    .text_size(theme.body_size())
                    .line_height(theme.multiline_line_height())
                    .text_color(theme.muted())
                    .child(i18n.t(product.description_key)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(7.))
                    .child(Self::neutral_badge(
                        i18n.t(product.category_key),
                        theme,
                    ))
                    .child(Self::neutral_badge(
                        i18n.t(product.spec_one_key),
                        theme,
                    ))
                    .child(Self::neutral_badge(
                        i18n.t(product.spec_two_key),
                        theme,
                    )),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .mt(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(160.))
                            .text_size(theme.caption_size())
                            .text_color(theme.muted())
                            .child(i18n.t("hardware.store.live_price_hint")),
                    )
                    .child(buy_button),
            );

        let mut card = div()
            .id(SharedString::from(format!(
                "ai-hardware-product-{}",
                product.id
            )))
            .rounded(theme.modal_radius())
            .border_1()
            .border_color(theme.control_border())
            .bg(theme.card())
            .p(theme.space(12.));

        if featured {
            card = card
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(theme.space(20.))
                .child(
                    div().flex_1().min_w(px(300.)).max_w(px(500.)).child(image),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(280.))
                        .p(theme.space(12.))
                        .child(details),
                );
        } else {
            card = card
                .flex_1()
                .min_w(px(300.))
                .max_w(px(620.))
                .flex()
                .flex_col()
                .gap(theme.space(12.))
                .child(image)
                .child(div().p(theme.space(6.)).child(details));
        }
        card.into_any_element()
    }

    fn detail_pair(
        label: String,
        value: &'static str,
        theme: ui::ResolvedTheme,
    ) -> AnyElement {
        div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .child(
                div()
                    .w(px(68.))
                    .flex_none()
                    .text_size(theme.helper_size())
                    .text_color(theme.muted())
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(theme.helper_size())
                    .text_color(theme.ink())
                    .child(value),
            )
            .into_any_element()
    }

    fn neutral_badge(label: String, theme: ui::ResolvedTheme) -> AnyElement {
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(theme.radius_pill())
            .bg(theme.soft())
            .text_size(theme.helper_size())
            .text_color(theme.muted())
            .child(label)
            .into_any_element()
    }

    fn active_badge(label: String, theme: ui::ResolvedTheme) -> AnyElement {
        div()
            .px(px(7.))
            .py(px(3.))
            .rounded(theme.radius_pill())
            .bg(theme.status_verified_bg())
            .text_size(theme.helper_size())
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.status_verified())
            .child(label)
            .into_any_element()
    }

    fn optimized_badge(label: String, theme: ui::ResolvedTheme) -> AnyElement {
        div()
            .px(px(7.))
            .py(px(3.))
            .rounded(theme.radius_pill())
            .bg(theme.status_verified_bg())
            .text_size(theme.helper_size())
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.status_verified())
            .child(label)
            .into_any_element()
    }
}

fn product_image(name: &str) -> gpui::Img {
    match name {
        "pascari" => pascari_image(),
        "ai-mate" => ai_mate_image(),
        "xiaomi" => xiaomi_image(),
        _ => gmk_image(),
    }
}

fn pascari_image() -> gpui::Img {
    static IMAGE: OnceLock<Arc<gpui::Image>> = OnceLock::new();
    gpui::img(
        IMAGE
            .get_or_init(|| {
                Arc::new(gpui::Image::from_bytes(
                    gpui::ImageFormat::Png,
                    include_bytes!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/assets/ai-hardware/pascari-ssd.png"
                    ))
                    .to_vec(),
                ))
            })
            .clone(),
    )
}

fn ai_mate_image() -> gpui::Img {
    static IMAGE: OnceLock<Arc<gpui::Image>> = OnceLock::new();
    gpui::img(
        IMAGE
            .get_or_init(|| {
                Arc::new(gpui::Image::from_bytes(
                    gpui::ImageFormat::Png,
                    include_bytes!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/assets/ai-hardware/flowyaipc-ai-mate.png"
                    ))
                    .to_vec(),
                ))
            })
            .clone(),
    )
}

fn xiaomi_image() -> gpui::Img {
    static IMAGE: OnceLock<Arc<gpui::Image>> = OnceLock::new();
    gpui::img(
        IMAGE
            .get_or_init(|| {
                Arc::new(gpui::Image::from_bytes(
                    gpui::ImageFormat::Png,
                    include_bytes!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/assets/ai-hardware/xiaomi-ai395.png"
                    ))
                    .to_vec(),
                ))
            })
            .clone(),
    )
}

fn gmk_image() -> gpui::Img {
    static IMAGE: OnceLock<Arc<gpui::Image>> = OnceLock::new();
    gpui::img(
        IMAGE
            .get_or_init(|| {
                Arc::new(gpui::Image::from_bytes(
                    gpui::ImageFormat::Png,
                    include_bytes!(concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/assets/ai-hardware/gmk-ai495.png"
                    ))
                    .to_vec(),
                ))
            })
            .clone(),
    )
}
