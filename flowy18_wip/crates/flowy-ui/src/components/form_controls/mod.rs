//! Controlled inputs and selection controls. Domain values stay in the caller.

mod a11y_element;
mod editors;
mod rich_textarea;
mod selection;
#[cfg(test)]
mod tests;
mod text_fields;

pub use gpui_kit::base::input::{
    InlineToken, InlineTokenClickEvent, InlineTokenContext, InlineTokenError,
    InlineTokenHoverEvent, InlineTokenSpan, InputContent,
};

pub use a11y_element::A11yElement;
pub use editors::{
    EDITOR_PADDING_X, EDITOR_PADDING_Y, InputFieldElement, InputMode,
    editor_paddings, text_area_with_padding, text_input,
};
pub use rich_textarea::{
    InlineTokenAppearance, InlineTokenHandlers, RichTextarea,
    TextareaCaretAnchor,
};
pub use selection::{
    Choice, RadioGroup, SelectField, Switch, Tabs, disclosure,
};
pub use text_fields::{SearchField, TextAreaField, TextField};
