//! Accessibility state wrapper preserving single-node element identity.

use gpui::{App, ElementId, ParentElement, Styled, Window, accesskit};

/// Adds semantic states missing from GPUI's fluent ARIA API without introducing a second node.
#[must_use]
pub struct A11yElement<E> {
    element: E,
    busy: bool,
    invalid: bool,
    disabled: bool,
    toggled: Option<bool>,
}
impl<E> A11yElement<E> {
    pub const fn new(element: E) -> Self {
        Self {
            element,
            busy: false,
            invalid: false,
            disabled: false,
            toggled: None,
        }
    }
    /// Marks a toggle button as pressed (`true`) or not pressed (`false`).
    pub const fn toggled(mut self, value: Option<bool>) -> Self {
        self.toggled = value;
        self
    }
    pub const fn busy(mut self, value: bool) -> Self {
        self.busy = value;
        self
    }
    pub const fn invalid(mut self, value: bool) -> Self {
        self.invalid = value;
        self
    }
    pub const fn disabled(mut self, value: bool) -> Self {
        self.disabled = value;
        self
    }
}
impl<E> std::fmt::Debug for A11yElement<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("A11yElement")
            .field("busy", &self.busy)
            .field("invalid", &self.invalid)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}
impl<E: Styled> Styled for A11yElement<E> {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        self.element.style()
    }
}
impl<E: gpui::InteractiveElement> gpui::InteractiveElement for A11yElement<E> {
    fn interactivity(&mut self) -> &mut gpui::Interactivity {
        self.element.interactivity()
    }
}
impl<E: gpui::InteractiveElement> gpui::StatefulInteractiveElement
    for A11yElement<E>
{
}
impl<E: ParentElement> ParentElement for A11yElement<E> {
    fn extend(&mut self, elements: impl IntoIterator<Item = gpui::AnyElement>) {
        self.element.extend(elements);
    }
}
impl<E: gpui::Element> gpui::Element for A11yElement<E> {
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;
    fn id(&self) -> Option<ElementId> {
        self.element.id()
    }
    fn source_location(
        &self,
    ) -> Option<&'static std::panic::Location<'static>> {
        self.element.source_location()
    }
    fn a11y_role(&self) -> Option<accesskit::Role> {
        self.element.a11y_role()
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        self.element.write_a11y_info(node);
        if self.busy {
            node.set_busy();
        }
        if self.invalid {
            node.set_invalid(accesskit::Invalid::True);
        }
        if self.disabled {
            node.set_disabled();
        }
        if let Some(pressed) = self.toggled {
            node.set_toggled(if pressed {
                accesskit::Toggled::True
            } else {
                accesskit::Toggled::False
            });
        }
    }
    fn a11y_synthetic_children(
        &mut self,
        state: &mut Self::PrepaintState,
        builder: &mut gpui::A11ySubtreeBuilder<'_>,
    ) {
        self.element.a11y_synthetic_children(state, builder);
    }
    fn request_layout(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        self.element.request_layout(id, inspector, window, cx)
    }
    fn prepaint(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<gpui::Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.element
            .prepaint(id, inspector, bounds, state, window, cx)
    }
    fn paint(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<gpui::Pixels>,
        layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element
            .paint(id, inspector, bounds, layout, prepaint, window, cx);
    }
}
