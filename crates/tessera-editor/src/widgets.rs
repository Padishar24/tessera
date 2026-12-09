//! Building blocks shared by the settings and the shortcuts window, so
//! that both look alike: a row of page tabs and framed groups.

use eframe::egui;

/// A tab of the row of pages at the top; `true` when clicked.
pub fn tab(ui: &mut egui::Ui, selected: bool, title: &str) -> bool {
    let text = egui::RichText::new(title).size(14.0);
    ui.add(egui::Button::selectable(selected, text)).clicked()
}

/// A heading and a frame around `add`, `max_width` wide at most (less in
/// a narrow window), so that the groups of a page line up.
pub fn group(ui: &mut egui::Ui, title: &str, max_width: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(10.0);
    ui.label(egui::RichText::new(title).strong().size(15.0));
    ui.add_space(2.0);
    egui::Frame::group(ui.style())
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width().min(max_width));
            add(ui);
        });
}
