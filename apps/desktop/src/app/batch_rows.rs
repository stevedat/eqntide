//! Virtualized batch row chrome, folder selection, and output actions.

use super::App;
use crate::{
    batch, runtime,
    theme::{self, ThemeTokens},
    ui::{self, icons::UI_ICON_SIZE},
};
use eframe::egui::{self, Rect, Stroke, Vec2};
use std::path::Path;

const TREE_LEFT_INSET: f32 = theme::SPACE_MD;

impl App {
    /// Paint subtle folder-tree guides without row dividers.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_batch_row_chrome(
        ui: &egui::Ui,
        tokens: ThemeTokens,
        rect: Rect,
        depth: usize,
        indent_step: f32,
        guide: Option<&batch::TreeGuide>,
        has_expanded_children: bool,
    ) {
        let painter = ui.painter();
        let tree_stroke = Stroke::new(1.0, tokens.border_hover.gamma_multiply(0.5));
        let disclosure_center = theme::COMPACT_BUTTON_HEIGHT * 0.5;

        if let Some(guide) = guide {
            for (ancestor_depth, &continues) in guide.ancestor_continues.iter().enumerate() {
                if continues {
                    let x = rect.left()
                        + TREE_LEFT_INSET
                        + ancestor_depth as f32 * indent_step
                        + disclosure_center;
                    painter.vline(x, rect.y_range(), tree_stroke);
                }
            }
            if depth > 0 {
                let parent_x = rect.left()
                    + TREE_LEFT_INSET
                    + (depth - 1) as f32 * indent_step
                    + disclosure_center;
                let mid_y = rect.center().y;
                let v_end = if guide.is_last_sibling {
                    mid_y
                } else {
                    rect.bottom()
                };
                painter.vline(parent_x, rect.top()..=v_end, tree_stroke);
                painter.hline(
                    parent_x
                        ..=(rect.left() + TREE_LEFT_INSET + depth as f32 * indent_step
                            - theme::SPACE_SM),
                    mid_y,
                    tree_stroke,
                );
            }
        }

        if has_expanded_children {
            let trunk_x =
                rect.left() + TREE_LEFT_INSET + depth as f32 * indent_step + disclosure_center;
            let trunk_start =
                (rect.center().y + theme::COMPACT_BUTTON_HEIGHT * 0.5).min(rect.bottom());
            painter.vline(trunk_x, trunk_start..=rect.bottom(), tree_stroke);
        }
    }

    /// Renders a collapsible directory row in the batch folder tree with aggregate selection.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_batch_tree_group_row(
        &mut self,
        ui: &mut egui::Ui,
        tokens: ThemeTokens,
        key: &str,
        label: &str,
        hover_path: Option<&str>,
        depth: usize,
        collapsed: bool,
        descendant_indices: &[usize],
        indent_step: f32,
        row_height: f32,
        guide: Option<&batch::TreeGuide>,
    ) {
        let total_desc = descendant_indices.len();
        let selected_desc = descendant_indices
            .iter()
            .filter(|&&idx| self.batch_entries[idx].state.selected)
            .count();
        let mut all_checked = total_desc > 0 && selected_desc == total_desc;
        let partial = selected_desc > 0 && selected_desc < total_desc;
        let folder_icon = self.ui_icons.image(
            ui.ctx(),
            if collapsed { "folder" } else { "folder-open" },
            UI_ICON_SIZE,
            tokens.text_muted,
        );

        let hover_background = ui.painter().add(egui::Shape::Noop);
        let resp = ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), row_height),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                let item_spacing = ui.spacing().item_spacing.x;
                ui.spacing_mut().item_spacing.x = 0.0;
                let indent = TREE_LEFT_INSET + depth as f32 * indent_step;
                if indent > 0.0 {
                    ui.add_space(indent);
                }
                if self
                    .draw_batch_disclosure(ui, tokens, key, label, collapsed)
                    .clicked()
                {
                    if collapsed {
                        self.batch_collapsed_dirs.remove(key);
                    } else {
                        self.batch_collapsed_dirs.insert(key.to_owned());
                    }
                }
                ui.add_enabled_ui(!self.batch_run.running, |ui| {
                    if self
                        .draw_batch_checkbox(ui, tokens, &mut all_checked, partial, label)
                        .changed()
                    {
                        let target = all_checked;
                        for &idx in descendant_indices {
                            self.batch_entries[idx].state.selected = target;
                        }
                    }
                });
                let (icon_slot, icon_response) = ui.allocate_exact_size(
                    Vec2::splat(theme::COMPACT_BUTTON_HEIGHT),
                    egui::Sense::hover(),
                );
                paint_batch_control_feedback(ui, tokens, &icon_response);
                folder_icon.paint_at(ui, icon_slot);
                ui.add_space(theme::SPACE_SM);
                ui.spacing_mut().item_spacing.x = item_spacing;
                let group_output_dir = hover_path.and_then(|source_dir| {
                    descendant_indices.iter().find_map(|&idx| {
                        let out = self.batch_entries[idx].state.last_output.as_ref()?;
                        let root_out = out.root_output_dir.as_deref()?;
                        let source_root = self.batch_entries[idx].item.source_root.as_deref()?;
                        let rel = Path::new(source_dir)
                            .strip_prefix(source_root)
                            .unwrap_or(Path::new(""));
                        Some(if rel.as_os_str().is_empty() {
                            root_out.to_path_buf()
                        } else {
                            root_out.join(rel)
                        })
                    })
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(dir_path) = group_output_dir.as_deref() {
                        self.draw_batch_output_action(ui, tokens, dir_path);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let lbl = ui
                            .add(egui::Label::new(egui::RichText::new(label).strong()).truncate());
                        if let Some(hover) = hover_path {
                            lbl.on_hover_text(hover);
                        }
                    });
                });
            },
        );
        paint_batch_row_hover(ui, tokens, hover_background, resp.response.rect);
        Self::paint_batch_row_chrome(
            ui,
            tokens,
            resp.response.rect,
            depth,
            indent_step,
            guide,
            !collapsed && !descendant_indices.is_empty(),
        );
    }

    /// Renders a single `.docx` item row in the folder tree.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_batch_file_row(
        &mut self,
        ui: &mut egui::Ui,
        tokens: ThemeTokens,
        idx: usize,
        display_str: &str,
        depth: usize,
        indent_step: f32,
        row_height: f32,
        guide: Option<&batch::TreeGuide>,
    ) {
        let full_path = self.batch_entries[idx].item.input.display().to_string();
        let outcome = self.batch_entries[idx].outcome.clone();
        let mut checked = self.batch_entries[idx].state.selected;
        let output_meta = self.batch_entries[idx].state.last_output.clone();

        let hover_background = ui.painter().add(egui::Shape::Noop);
        let resp = ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), row_height),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                let item_spacing = ui.spacing().item_spacing.x;
                ui.spacing_mut().item_spacing.x = 0.0;
                let indent = TREE_LEFT_INSET + depth as f32 * indent_step;
                if indent > 0.0 {
                    ui.add_space(indent);
                }
                ui.allocate_exact_size(
                    Vec2::splat(theme::COMPACT_BUTTON_HEIGHT),
                    egui::Sense::hover(),
                );
                ui.add_enabled_ui(!self.batch_run.running, |ui| {
                    if self
                        .draw_batch_checkbox(ui, tokens, &mut checked, false, display_str)
                        .changed()
                    {
                        self.batch_entries[idx].state.selected = checked;
                    }
                });
                let file_icon =
                    self.ui_icons
                        .image(ui.ctx(), "file", UI_ICON_SIZE, tokens.text_muted);
                let (icon_slot, icon_response) = ui.allocate_exact_size(
                    Vec2::splat(theme::COMPACT_BUTTON_HEIGHT),
                    egui::Sense::hover(),
                );
                paint_batch_control_feedback(ui, tokens, &icon_response);
                file_icon.paint_at(ui, icon_slot);
                ui.add_space(theme::SPACE_SM);
                ui.spacing_mut().item_spacing.x = item_spacing;
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(out) = output_meta.as_ref() {
                        if out.root_output_dir.is_none() {
                            self.draw_batch_output_action(ui, tokens, &out.file_dir);
                        }
                    }
                    if let batch::BatchOutcome::Completed { output_path, .. } = &outcome {
                        if ui::widgets::compact_button(ui, "NidoOffice")
                            .on_hover_text(format!("Open {} in NidoOffice", output_path.display()))
                            .clicked()
                        {
                            if let Err(error) = runtime::open_in_nidooffice(output_path) {
                                self.status = error;
                            }
                        }
                    }
                    if outcome.has_details() {
                        let details = ui::widgets::compact_button(ui, "Details");
                        if details.clicked() {
                            self.batch_details = Some((idx, details.id));
                        }
                    }
                    let status_color = if outcome.has_errors() {
                        tokens.error_fg
                    } else {
                        tokens.text_muted
                    };
                    ui.add_sized(
                        Vec2::new(138.0, theme::COMPACT_BUTTON_HEIGHT),
                        egui::Label::new(
                            egui::RichText::new(outcome.label())
                                .small()
                                .color(status_color),
                        )
                        .truncate(),
                    );
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let name_color = if checked {
                            tokens.text_primary
                        } else {
                            tokens.text_disabled
                        };
                        ui.add(
                            egui::Label::new(egui::RichText::new(display_str).color(name_color))
                                .truncate(),
                        )
                        .on_hover_text(&full_path);
                    });
                });
            },
        );
        paint_batch_row_hover(ui, tokens, hover_background, resp.response.rect);
        Self::paint_batch_row_chrome(
            ui,
            tokens,
            resp.response.rect,
            depth,
            indent_step,
            guide,
            false,
        );
    }

    fn draw_batch_checkbox(
        &mut self,
        ui: &mut egui::Ui,
        tokens: ThemeTokens,
        checked: &mut bool,
        partial: bool,
        label: &str,
    ) -> egui::Response {
        let enabled = ui.is_enabled();
        ui::widgets::without_double_dimming(ui, enabled, |_| {});
        let (rect, mut response) = ui.allocate_exact_size(
            Vec2::splat(theme::COMPACT_BUTTON_HEIGHT),
            egui::Sense::click(),
        );
        if response.clicked() {
            *checked = !*checked;
            response.mark_changed();
        }
        if response.clicked_by(egui::PointerButton::Primary) {
            response.surrender_focus();
        }
        let accessible_name = format!("Select {label}");
        response.widget_info(|| {
            if partial {
                egui::WidgetInfo::labeled(egui::Role::CheckBox, enabled, &accessible_name)
            } else {
                egui::WidgetInfo::selected(
                    egui::Role::CheckBox,
                    enabled,
                    *checked,
                    &accessible_name,
                )
            }
        });
        paint_batch_control_feedback(ui, tokens, &response);
        let marked = *checked || partial;
        let tint = if !enabled {
            if marked {
                tokens.disabled_accent()
            } else {
                tokens.text_disabled
            }
        } else if marked {
            tokens.selected_fg
        } else {
            tokens.text_muted
        };
        let icon = if partial {
            "square-minus"
        } else if *checked {
            "square-check"
        } else {
            "square"
        };
        self.ui_icons
            .image(ui.ctx(), icon, UI_ICON_SIZE, tint)
            .paint_at(ui, rect);
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(accessible_name)
    }

    fn draw_batch_disclosure(
        &mut self,
        ui: &mut egui::Ui,
        tokens: ThemeTokens,
        key: &str,
        label: &str,
        collapsed: bool,
    ) -> egui::Response {
        let (rect, _) = ui.allocate_exact_size(
            Vec2::splat(theme::COMPACT_BUTTON_HEIGHT),
            egui::Sense::hover(),
        );
        let response = ui
            .interact(
                rect,
                egui::Id::unique(("batch-disclosure", key)),
                egui::Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if response.clicked_by(egui::PointerButton::Primary) {
            response.surrender_focus();
        }
        let action = if collapsed { "Expand" } else { "Collapse" };
        let accessible_name = format!("{action} {label}");
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &accessible_name)
        });
        paint_batch_control_feedback(ui, tokens, &response);
        let icon = if collapsed {
            "chevron-right"
        } else {
            "chevron-down"
        };
        self.ui_icons
            .image(ui.ctx(), icon, UI_ICON_SIZE, tokens.text_muted)
            .paint_at(ui, rect);
        response.on_hover_text(accessible_name)
    }

    /// Draw the compact output action with its shared theme-aware folder icon.
    fn draw_batch_output_action(
        &mut self,
        ui: &mut egui::Ui,
        tokens: ThemeTokens,
        directory: &Path,
    ) {
        let icon = self.ui_icons.image(
            ui.ctx(),
            "folder-open",
            UI_ICON_SIZE,
            tokens.icon_tint(false, ui.is_enabled()),
        );
        let response = ui
            .scope(|ui| {
                ui.spacing_mut().button_padding = Vec2::new(theme::SPACE_MD, 3.0);
                ui.add(
                    egui::Button::new((icon, "Open folder"))
                        .min_size(Vec2::new(0.0, theme::COMPACT_BUTTON_HEIGHT)),
                )
            })
            .inner
            .on_hover_text(directory.display().to_string());
        if response.clicked() {
            if let Err(error) = runtime::open_folder(directory) {
                self.status = error;
            }
        }
    }
}

fn paint_batch_row_hover(
    ui: &egui::Ui,
    tokens: ThemeTokens,
    background: egui::layers::ShapeIdx,
    rect: Rect,
) {
    if ui.rect_contains_pointer(rect.intersect(ui.clip_rect())) {
        ui.painter().set(
            background,
            egui::Shape::rect_filled(
                rect,
                theme::CONTROL_CORNER_RADIUS,
                tokens.control_hover_bg.gamma_multiply(0.35),
            ),
        );
    }
}

fn paint_batch_control_feedback(ui: &egui::Ui, tokens: ThemeTokens, response: &egui::Response) {
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(
            response.rect,
            theme::CONTROL_CORNER_RADIUS,
            tokens.control_hover_bg,
        );
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect,
            theme::CONTROL_CORNER_RADIUS,
            Stroke::new(1.0, tokens.accent),
            egui::StrokeKind::Inside,
        );
    }
}
