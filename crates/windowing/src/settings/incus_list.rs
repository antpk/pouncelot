//! The Incus VM list of the add chooser (settings panel and, later, the
//! welcome screen), drawn from one [`IncusPicker`] without touching it.
//!
//! [`show`] draws the loading line, the message, the rows and the Refresh
//! button and reports what was clicked; the caller decides what a click
//! means. The row painting is shared with the capture card list, which stays
//! in `settings_panel.rs`.

use egui::{Color32, FontId, Pos2, Sense, Stroke, StrokeKind, Vec2};

use crate::incus_picker::{vm_label_with, IncusPicker, PickerRow};
use crate::overlay::{OVERLAY_TEXT, OVERLAY_TEXT_DIM};
use crate::settings_panel::{ACCENT, SOURCE_ROW_HEIGHT};

/// What the user clicked in the VM list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncusListClick {
    /// A VM row: its remote, project and instance.
    SelectVm(String, String, String),
    /// The Refresh button.
    Refresh,
}

/// How the suffix of an already-added VM reads. The settings chooser counts
/// the sources ("Already source 2"); the welcome screen does not show them,
/// so it says "Already added".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddedSuffix {
    /// "Already source N", N the 1-based source number.
    SourceNumber,
    /// "Already added".
    AlreadyAdded,
}

impl AddedSuffix {
    fn text(self, index: usize) -> String {
        match self {
            AddedSuffix::SourceNumber => format!("Already source {}", index + 1),
            AddedSuffix::AlreadyAdded => "Already added".to_string(),
        }
    }
}

/// Draw one row of an add chooser list into its allocated rect.
pub(crate) fn paint_chooser_row(
    ui: &egui::Ui,
    (rect, response): (egui::Rect, &egui::Response),
    label: String,
    (selectable, is_selected, dim): (bool, bool, bool),
    s: f32,
) {
    let radius = 8.0 * s;
    if response.hovered() && selectable {
        ui.painter().rect_filled(rect, radius, Color32::from_white_alpha(14));
    }
    if is_selected {
        ui.painter()
            .rect_stroke(rect, radius, Stroke::new(2.0 * s, ACCENT), StrokeKind::Inside);
    }
    let color = if is_selected {
        Color32::WHITE
    } else if dim {
        OVERLAY_TEXT_DIM
    } else {
        OVERLAY_TEXT
    };
    ui.painter().text(
        Pos2::new(rect.left() + 16.0 * s, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(21.0 * s),
        color,
    );
}

/// Draw the Incus VM list: the loading line while a list is being fetched,
/// the message when there is no list, then the rows and the Refresh button.
/// Returns what was clicked, if anything. `selected` is the highlighted VM
/// (remote, project, instance); `added` words the suffix of a VM that is
/// already a source; `list_height` is the list's largest height at scale 1.
pub fn show(
    ui: &mut egui::Ui,
    s: f32,
    picker: &IncusPicker,
    selected: Option<&(String, String, String)>,
    added: AddedSuffix,
    list_height: f32,
) -> Option<IncusListClick> {
    let mut click = None;
    if picker.is_loading() {
        ui.label(
            egui::RichText::new("Asking the Incus servers…")
                .size(18.0 * s)
                .color(OVERLAY_TEXT_DIM),
        );
        // The reply arrives on a channel; repaint so it shows without input.
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
    }
    if let Some(message) = picker.message() {
        ui.label(egui::RichText::new(message).size(18.0 * s).color(OVERLAY_TEXT_DIM));
    }
    let row_h = SOURCE_ROW_HEIGHT * s;
    let mut vm_click = None;
    egui::ScrollArea::vertical()
        .id_salt("settings-add-vms")
        .max_height(list_height * s)
        .show_rows(ui, row_h, picker.rows().len(), |ui, shown| {
            let row_w = ui.available_width();
            for row in &picker.rows()[shown] {
                let (rect, response) =
                    ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::click());
                let vm = match row {
                    PickerRow::Vm { remote, project, instance, added_as: None, .. } => {
                        Some((remote, project, instance))
                    }
                    _ => None,
                };
                let selectable = vm.is_some();
                let is_selected = vm.is_some_and(|(r, p, i)| {
                    selected.is_some_and(|sel| (&sel.0, &sel.1, &sel.2) == (r, p, i))
                });
                paint_chooser_row(
                    ui,
                    (rect, &response),
                    vm_label_with(row, &|index| added.text(index)),
                    (selectable, is_selected, !selectable),
                    s,
                );
                if let Some((r, p, i)) = vm.filter(|_| response.clicked()) {
                    vm_click =
                        Some(IncusListClick::SelectVm(r.clone(), p.clone(), i.clone()));
                }
            }
        });
    if vm_click.is_some() {
        click = vm_click;
    }
    if ui
        .button(egui::RichText::new("Refresh").size(18.0 * s))
        .clicked()
    {
        click = Some(IncusListClick::Refresh);
    }
    click
}
