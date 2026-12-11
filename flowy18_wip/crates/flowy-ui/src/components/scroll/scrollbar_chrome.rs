//! Themed `gpui_kit::base::Scrollbar` visual chrome and rounded-corner inset handle adapter.

use gpui::{
    AnyElement, Bounds, ElementId, Hsla, IntoElement, Pixels, Point, Size, px,
};
use gpui_kit::base::{
    Scrollbar, ScrollbarAxis, ScrollbarHandle, ScrollbarMode, ScrollbarStyles,
};

use super::a11y_host::TRACK_WIDTH_PX;
use crate::ResolvedTheme;

const THUMB_IDLE_WIDTH_PX: f32 = 4.0;
const THUMB_IDLE_INSET_PX: f32 = 3.0;
const THUMB_ACTIVE_WIDTH_PX: f32 = 6.0;
const THUMB_ACTIVE_INSET_PX: f32 = 2.0;
const THUMB_MIN_LENGTH_PX: f32 = 36.0;

fn scrollbar_styles_for(theme: ResolvedTheme) -> ScrollbarStyles {
    let thumb = Hsla::from(theme.scrollbar_thumb());
    let hover = Hsla::from(theme.scrollbar_thumb_hover());
    let active = Hsla::from(theme.scrollbar_thumb_active());
    let transparent = gpui::transparent_black();

    ScrollbarStyles::default()
        .track(move |t| t.bg(transparent).width(px(TRACK_WIDTH_PX)))
        .track_hover(move |t| t.bg(transparent).width(px(TRACK_WIDTH_PX)))
        .track_active(move |t| t.bg(transparent).width(px(TRACK_WIDTH_PX)))
        .thumb(move |b| {
            b.bg(thumb)
                .width(px(THUMB_IDLE_WIDTH_PX))
                .inset(px(THUMB_IDLE_INSET_PX))
                .radius(px(999.))
                .min_length(px(THUMB_MIN_LENGTH_PX))
        })
        .thumb_hover(move |b| {
            b.bg(hover)
                .width(px(THUMB_ACTIVE_WIDTH_PX))
                .inset(px(THUMB_ACTIVE_INSET_PX))
                .radius(px(999.))
                .min_length(px(THUMB_MIN_LENGTH_PX))
        })
        .thumb_active(move |b| {
            b.bg(active)
                .width(px(THUMB_ACTIVE_WIDTH_PX))
                .inset(px(THUMB_ACTIVE_INSET_PX))
                .radius(px(999.))
                .min_length(px(THUMB_MIN_LENGTH_PX))
        })
}

fn inset_axis_span(origin: &mut Pixels, span: &mut Pixels, inset: Pixels) {
    if inset <= px(0.) || *span <= px(0.) {
        return;
    }
    let shrink = inset * 2.;
    if *span <= shrink {
        *origin += *span / 2.;
        *span = px(0.);
    } else {
        *origin += inset;
        *span -= shrink;
    }
}

fn inset_content_span(
    vp_span: Pixels,
    content_span: &mut Pixels,
    inset: Pixels,
) {
    if inset <= px(0.) || vp_span <= px(0.) {
        return;
    }
    let shrink = inset * 2.;
    *content_span = if vp_span <= shrink {
        px(0.)
    } else {
        (*content_span - shrink).max(px(0.))
    };
}

#[derive(Clone)]
pub(super) struct InsetScrollbarHandle<H> {
    pub(super) inner: H,
    pub(super) axis: ScrollbarAxis,
    pub(super) inset: Pixels,
}

impl<H: ScrollbarHandle + Clone + 'static> ScrollbarHandle
    for InsetScrollbarHandle<H>
{
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        let mut bounds = self.inner.viewport_bounds();
        if matches!(self.axis, ScrollbarAxis::Vertical | ScrollbarAxis::Both) {
            inset_axis_span(
                &mut bounds.origin.y,
                &mut bounds.size.height,
                self.inset,
            );
        }
        if matches!(self.axis, ScrollbarAxis::Horizontal | ScrollbarAxis::Both)
        {
            inset_axis_span(
                &mut bounds.origin.x,
                &mut bounds.size.width,
                self.inset,
            );
        }
        bounds
    }

    fn offset(&self) -> Point<Pixels> {
        self.inner.offset()
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        self.inner.set_offset(offset);
    }

    fn content_size(&self) -> Size<Pixels> {
        let mut content = self.inner.content_size();
        let vp_size = self.inner.viewport_bounds().size;
        if matches!(self.axis, ScrollbarAxis::Vertical | ScrollbarAxis::Both) {
            // Preserve exact overflow (`content - viewport`) after insetting
            // the track bounds so non-overflowing panes stay hidden and thumb
            // drag reaches the true edge.
            inset_content_span(vp_size.height, &mut content.height, self.inset);
        }
        if matches!(self.axis, ScrollbarAxis::Horizontal | ScrollbarAxis::Both)
        {
            inset_content_span(vp_size.width, &mut content.width, self.inset);
        }
        content
    }

    fn start_drag(&self) {
        self.inner.start_drag();
    }

    fn end_drag(&self) {
        self.inner.end_drag();
    }
}

pub(super) fn flowy_scrollbar<H: ScrollbarHandle + Clone + 'static>(
    id: ElementId,
    handle: &H,
    axis: ScrollbarAxis,
    theme: ResolvedTheme,
    mode: ScrollbarMode,
    inset: Pixels,
) -> AnyElement {
    let styles = scrollbar_styles_for(theme);
    if inset > px(0.) {
        let inset_handle = InsetScrollbarHandle {
            inner: handle.clone(),
            axis,
            inset,
        };
        Scrollbar::new(&inset_handle)
            .id(id)
            .axis(axis)
            .mode(mode)
            .styles(move |_| styles)
            .into_any_element()
    } else {
        Scrollbar::new(handle)
            .id(id)
            .axis(axis)
            .mode(mode)
            .styles(move |_| styles)
            .into_any_element()
    }
}
