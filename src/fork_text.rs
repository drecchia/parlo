//! Parlo (fork): labels, hints and tooltips for the fork's own screens.
//!
//! The fork's screens call these instead of egui, so when upstream moves its
//! interface to another text call, or bans one (its `clippy.toml` did, for
//! right-to-left text), this file changes and the features do not.
//!
//! Right-to-left text is reordered as `crate::bidi` does it. Only functions
//! that `crate::bidi` has had for long are used, so that a feature still on
//! an older upstream compiles with the same file.

use egui::{FontSelection, WidgetText};

fn right_to_left(text: &WidgetText) -> bool {
    text.text().chars().any(crate::bidi::is_rtl)
}

/// `text` in visual order when it holds a right-to-left letter, laid out
/// within `width`; as it is otherwise.
fn ordered(ui: &egui::Ui, text: WidgetText, width: f32) -> WidgetText {
    if !right_to_left(&text) {
        return text;
    }
    let align = ui.layout().horizontal_align();
    let job = text.into_layout_job(ui.style(), FontSelection::Default, align);
    let mut job = std::sync::Arc::unwrap_or_clone(job);
    job.wrap.max_width = width;
    crate::bidi::layout_job(ui, job).into()
}

/// A label that wraps at the width left.
#[allow(
    clippy::disallowed_methods,
    reason = "the text is already in visual order, as in crate::bidi::label_widget; \
              `expect` would fail on an upstream without the rule"
)]
pub fn label(ui: &egui::Ui, text: impl Into<WidgetText>) -> egui::Label {
    egui::Label::new(ordered(ui, text.into(), ui.available_width())).wrap()
}

/// A label of what `crate::bidi` laid out already.
#[allow(
    clippy::disallowed_methods,
    reason = "the galley is already in visual order; `expect` would fail on an \
              upstream without the rule"
)]
pub fn laid_out(galley: std::sync::Arc<egui::Galley>) -> egui::Label {
    egui::Label::new(galley)
}

/// A text field's hint.
pub trait FieldExt {
    /// `egui::TextEdit::hint_text`, in visual order.
    #[must_use]
    fn fork_hint(self, ui: &egui::Ui, text: impl Into<WidgetText>) -> Self;
}

impl FieldExt for egui::TextEdit<'_> {
    #[allow(
        clippy::disallowed_methods,
        reason = "the text is already in visual order, as in crate::bidi::bidi_hint_text; \
                  `expect` would fail on an upstream without the rule"
    )]
    fn fork_hint(self, ui: &egui::Ui, text: impl Into<WidgetText>) -> Self {
        self.hint_text(ordered(ui, text.into(), ui.available_width()))
    }
}

/// A widget's tooltip.
pub trait TipExt {
    /// `egui::Response::on_hover_text`, in visual order.
    fn tip(self, text: impl Into<WidgetText>) -> Self;
    /// `egui::Response::on_disabled_hover_text`, in visual order.
    fn disabled_tip(self, text: impl Into<WidgetText>) -> Self;
}

#[allow(
    clippy::disallowed_methods,
    reason = "only text that needs no reordering reaches egui's own call, as in \
              crate::bidi::bidi_hover_text; `expect` would fail on an upstream \
              without the rule"
)]
impl TipExt for egui::Response {
    fn tip(self, text: impl Into<WidgetText>) -> Self {
        let text = text.into();
        if !right_to_left(&text) {
            return self.on_hover_text(text);
        }
        self.on_hover_ui(|ui| tooltip(ui, text))
    }

    fn disabled_tip(self, text: impl Into<WidgetText>) -> Self {
        let text = text.into();
        if !right_to_left(&text) {
            return self.on_disabled_hover_text(text);
        }
        self.on_disabled_hover_ui(|ui| tooltip(ui, text))
    }
}

/// A tooltip's content, no wider than egui makes its own.
fn tooltip(ui: &mut egui::Ui, text: WidgetText) {
    ui.set_max_width(ui.spacing().tooltip_width);
    ui.add(label(ui, text));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ordered_in_a_frame(text: &str) -> WidgetText {
        let ctx = egui::Context::default();
        let mut out = WidgetText::default();
        let mut text = Some(WidgetText::from(text));
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            if let Some(text) = text.take() {
                out = ordered(ui, text, 200.0);
            }
        });
        output.textures_delta.clear();
        out
    }

    #[test]
    fn only_right_to_left_text_is_laid_out_here() {
        assert!(matches!(
            ordered_in_a_frame("Prefix, such as Bot:"),
            WidgetText::Text(_)
        ));
        assert!(matches!(
            ordered_in_a_frame("\u{5e9}\u{5dc}\u{5d5}\u{5dd}"),
            WidgetText::Galley(_)
        ));
    }
}
