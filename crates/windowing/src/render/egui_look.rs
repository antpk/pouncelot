//! The look of everything egui draws: its fonts and default style.
//!
//! egui changes its default style from time to time. egui 0.35 to 0.38 made
//! rows taller, buttons wider and rounder, texts brighter and animations
//! slower. Our forms and menus are laid out for the values of egui 0.34, so
//! they are written down here and no longer depend on egui's version.

use egui::{vec2, Color32, CornerRadius, Stroke};

/// A new egui context with Pouncelot's fonts and style. Every context that
/// draws something for the user is made here.
pub fn new_context() -> egui::Context {
    let ctx = egui::Context::default();
    ctx.set_fonts(egui::FontDefinitions::default());
    // Without a system theme in the input, egui uses the dark one.
    ctx.style_mut_of(egui::Theme::Dark, apply);
    ctx
}

/// An input box as high as with egui 0.34. Since then egui makes it at least as
/// high as a button, with the text at the top, and gives it the buttons'
/// padding, one point less above and below. Every input box goes through here.
pub fn text_field(field: egui::TextEdit<'_>) -> impl egui::Widget + '_ {
    move |ui: &mut egui::Ui| {
        let button_height = std::mem::take(&mut ui.spacing_mut().interact_size.y);
        let response = ui.add(field.margin(egui::Margin::symmetric(4, 2)));
        ui.spacing_mut().interact_size.y = button_height;
        response
    }
}

fn apply(style: &mut egui::Style) {
    style.animation_time = 0.1;

    let spacing = &mut style.spacing;
    spacing.item_spacing = vec2(8.0, 3.0);
    spacing.button_padding = vec2(4.0, 1.0);
    spacing.interact_size = vec2(40.0, 18.0);
    spacing.scroll.kinetic.rubber_band = false;

    let widgets = &mut style.visuals.widgets;
    let look = |widget: &mut egui::style::WidgetVisuals, radius: u8, fill: u8, text: Stroke| {
        widget.corner_radius = CornerRadius::same(radius);
        widget.weak_bg_fill = Color32::from_gray(fill);
        widget.fg_stroke = text;
    };
    look(&mut widgets.noninteractive, 2, 27, Stroke::new(1.0, Color32::from_gray(140)));
    look(&mut widgets.inactive, 2, 60, Stroke::new(1.0, Color32::from_gray(180)));
    look(&mut widgets.hovered, 3, 70, Stroke::new(1.5, Color32::from_gray(240)));
    look(&mut widgets.active, 2, 55, Stroke::new(2.0, Color32::WHITE));
    look(&mut widgets.open, 2, 45, Stroke::new(1.0, Color32::from_gray(210)));
}

/// One egui frame for a test that draws nothing on the graphics card. egui
/// panics in debug builds when nobody takes its font pictures.
#[cfg(test)]
pub fn run_frame(ctx: &egui::Context, input: egui::RawInput, ui: impl FnMut(&mut egui::Ui)) -> egui::FullOutput {
    let mut output = ctx.run_ui(input, ui);
    output.textures_delta.clear();
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An update of egui must not change the size of our forms.
    #[test]
    fn widgets_keep_their_heights() {
        let mut heights = [0.0; 3];
        let ctx = new_context();
        let _ = run_frame(&ctx, egui::RawInput::default(), |ui| {
            // As in a form at scale 1: buttons are 32 points high.
            ui.spacing_mut().interact_size.y = 32.0;
            for font in ui.style_mut().text_styles.values_mut() {
                font.size = 21.0;
            }
            let mut text = "text".to_string();
            heights = [
                ui.label("text").rect.height(),
                ui.add(text_field(egui::TextEdit::singleline(&mut text))).rect.height(),
                ui.button("text").rect.height(),
            ];
            assert_eq!(ui.spacing().interact_size.y, 32.0, "only the field itself is changed");
        });
        let [label, field, button] = heights;
        assert_eq!((label, button), (24.0, 32.0));
        assert!((28.0..29.0).contains(&field), "{field}");
        assert_eq!(ctx.style_of(egui::Theme::Dark).spacing.item_spacing.y, 3.0);
    }
}
