//! Bounded batch outcome details with modal keyboard navigation and focus restoration.

use super::App;
use crate::{
    batch::BatchOutcome,
    runtime, theme,
    ui::{modal, scroll, widgets},
};
use eframe::egui;

impl App {
    /// Show complete document feedback without letting long diagnostics expand queue rows.
    pub(super) fn draw_batch_details(&mut self, ctx: &egui::Context) {
        let modal_id = egui::Id::unique("batch-outcome-details");
        let Some((index, return_id)) = self.batch_details else {
            modal::clear_focus_state(ctx, modal_id);
            return;
        };
        let Some(entry) = self.batch_entries.get(index) else {
            self.batch_details = None;
            modal::clear_focus_state(ctx, modal_id);
            return;
        };
        let previous = modal::read_focus_state(ctx, modal_id);
        let escape = modal::handle_escape(ctx, previous.as_ref(), true);
        modal::apply_focus_navigation(ctx, previous.as_ref());
        let source = entry.item.input.display().to_string();
        let outcome = entry.outcome.clone();
        let mut close = escape;
        let mut close_id = None;
        let mut open_nido_id = None;
        let width = (ctx.content_rect().width() - 80.0).clamp(240.0, 580.0);
        let height = (ctx.content_rect().height() - 180.0).clamp(80.0, 300.0);
        let response = egui::Modal::new(modal_id)
            .frame(modal::modal_frame(&ctx.style_of(ctx.theme())))
            .area(egui::Modal::default_area(modal_id).default_width(width))
            .show(ctx, |ui| {
                ui.set_width(width);
                let tokens = self.theme_tokens(ui);
                ui.heading("Document details");
                ui.add_space(theme::SPACE_MD);
                scroll::show_styled_scroll_area(
                    ui,
                    tokens,
                    egui::ScrollArea::vertical()
                        .id_salt("batch-details-scroll")
                        .max_height(height),
                    |ui| {
                        ui.set_max_width(
                            width - theme::CONTENT_SCROLLBAR_GAP - theme::EDITOR_SCROLLBAR_WIDTH,
                        );
                        ui.add(egui::Label::new(format!("Source: {source}")).wrap());
                        ui.label(outcome.label());
                        match &outcome {
                            BatchOutcome::Completed {
                                counts,
                                output_path,
                            } => {
                                ui.add(
                                    egui::Label::new(format!(
                                        "Equations: {} found, {} converted, {} skipped, {} errors",
                                        counts[0], counts[1], counts[2], counts[3]
                                    ))
                                    .wrap(),
                                );
                                ui.add(
                                    egui::Label::new(format!("Output: {}", output_path.display()))
                                        .wrap(),
                                );
                                if counts[3] > 0 {
                                    ui.label(
                                        "See the saved error report for equation diagnostics.",
                                    );
                                }
                            }
                            BatchOutcome::Failed(error) => {
                                ui.add(egui::Label::new(error).wrap());
                            }
                            _ => {}
                        }
                    },
                );
                ui.add_space(theme::SPACE_MD);
                ui.horizontal(|ui| {
                    let button = widgets::standard_button(ui, "Close");
                    close_id = Some(button.id);
                    close |= button.clicked();
                    if let BatchOutcome::Completed { output_path, .. } = &outcome {
                        let open_btn = widgets::standard_button(ui, "Open in NidoOffice")
                            .on_hover_text(output_path.display().to_string());
                        open_nido_id = Some(open_btn.id);
                        if open_btn.clicked() {
                            if let Err(error) = runtime::open_in_nidooffice(output_path) {
                                self.status = error;
                            }
                        }
                    }
                });
            });
        if close || response.should_close() {
            self.batch_details = None;
            modal::clear_focus_state(ctx, modal_id);
            ctx.memory_mut(|memory| memory.request_focus(return_id));
        } else {
            let mut button_ids: Vec<egui::Id> = close_id.into_iter().collect();
            if let Some(id) = open_nido_id {
                button_ids.push(id);
            }
            modal::store_focus_state(
                ctx,
                modal_id,
                previous.is_none(),
                modal::ModalFocusState {
                    layer_id: Some(response.response.layer_id),
                    tab_ids: button_ids.clone(),
                    button_ids,
                    default_id: close_id,
                },
            );
        }
    }
}
