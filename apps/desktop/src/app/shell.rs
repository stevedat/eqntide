//! Main window chrome: shell layout, navigation sidebar, footer controls, status bar, and window sizing.

use super::{App, Intent};
use crate::{
    palette, runtime, settings, theme,
    ui::{self, icons::UI_ICON_SIZE},
};
use eframe::egui::{self, AtomExt, Stroke, Vec2};
use std::time::Instant;

/// Minimum logical window size (width, height in DIP) enforced on native and Wayland viewports.
pub(crate) const MIN_WINDOW_SIZE: [f32; 2] = [1058.0, 570.0];
/// Shared vertical content margin (in DIP) applied across shell panels.
pub(super) const CONTENT_PADDING: i8 = theme::SPACE_MD as i8;
/// Logical dimensions of a single palette template button tile.
pub(super) const PALETTE_BUTTON_SIZE: Vec2 = Vec2::new(46.0, 32.0);
/// Spacing between adjacent palette tiles and action buttons.
pub(super) const PALETTE_GAP: f32 = theme::SPACE_XS;
/// Fixed number of template rows displayed inside the top palette ribbon.
pub(super) const PALETTE_ROWS: usize = 3;
/// Logical DIP width of the left navigation sidebar panel.
pub(super) const SIDEBAR_WIDTH: f32 = 210.0;
/// Logical DIP width of the sidebar when category labels are hidden.
pub(super) const SIDEBAR_COLLAPSED_WIDTH: f32 = 68.0;
/// Logical DIP height of the status bar including its navigation controls.
pub(super) const STATUS_BAR_HEIGHT: f32 = 40.0;
/// Logical DIP height of each category tile button in the left sidebar.
pub(super) const SIDEBAR_BUTTON_HEIGHT: f32 = 34.0;
/// Logical DIP size for category button icons in the left sidebar.
pub(super) const SIDEBAR_CATEGORY_ICON_SIZE: f32 = 20.0;
/// Total vertical height of the top palette ribbon panel including padding.
pub(super) const PALETTE_HEIGHT: f32 = PALETTE_ROWS as f32 * PALETTE_BUTTON_SIZE.y
    + (PALETTE_ROWS - 1) as f32 * PALETTE_GAP
    + 2.0 * CONTENT_PADDING as f32;
const FONT_SIZE_CONTROL_WIDTH: f32 = 96.0;
const ZOOM_CONTROL_WIDTH: f32 = 96.0;
const FOOTER_CONTROL_HEIGHT: f32 = theme::BUTTON_HEIGHT;
const STATUS_NAV_BUTTON_SIZE: f32 = 28.0;
const STATUS_SEPARATOR_HEIGHT: f32 = 20.0;

impl App {
    /// Renders the window chrome (status bar, sidebar, palette ribbon, footer) and active tab content.
    pub(super) fn draw_shell(&mut self, ui: &mut egui::Ui) {
        self.sync_icon_scale(ui.ctx());
        self.save_clicked = false;
        self.keyboard_handled = false;
        self.reset_mode_popup_if_inactive(ui);
        if self.tab == 0
            && !self.draft_dirty
            && !self.busy
            && self.pending.is_none()
            && self.matrix_dialog.is_none()
            && self.command_palette.is_none()
            && self.shortcut_conflict.is_none()
            && self.batch_details.is_none()
            && ui.is_enabled()
            && ui.memory(|mem| mem.has_focus(egui::Id::unique("equation-canvas")))
            && !ui.input(|input| {
                input.pointer.any_pressed()
                    || input.pointer.any_released()
                    || input.pointer.any_down()
            })
        {
            self.handle_canvas_keyboard(ui);
            self.keyboard_handled = true;
        }
        self.sync_render(ui.ctx());
        self.ensure_background_texture(ui.ctx());
        self.sync_accent_style(ui.ctx());
        self.paint_app_background(ui);
        let tokens = self.theme_tokens(ui);
        let status_rect =
            egui::Panel::bottom("app-status")
                .exact_size(STATUS_BAR_HEIGHT)
                .frame(egui::Frame::NONE.fill(tokens.panel_bg).inner_margin(
                    egui::Margin::symmetric(theme::SPACE_LG as i8, theme::SPACE_XS as i8),
                ))
                .show_separator_line(false)
                .show(ui, |ui| self.draw_status_bar(ui))
                .response
                .rect;
        let sidebar_rect = if self.tab == 0 {
            Some(
                egui::Panel::left("app-sidebar")
                    .exact_size(if self.persisted.sidebar_collapsed {
                        SIDEBAR_COLLAPSED_WIDTH
                    } else {
                        SIDEBAR_WIDTH
                    })
                    .resizable(false)
                    .frame(egui::Frame::NONE.fill(tokens.panel_bg).inner_margin(
                        egui::Margin::symmetric(theme::SPACE_LG as i8, CONTENT_PADDING),
                    ))
                    .show_separator_line(false)
                    .show(ui, |ui| {
                        ui.add_enabled_ui(
                            !self.busy
                                && self.pending.is_none()
                                && self.matrix_dialog.is_none()
                                && self.command_palette.is_none()
                                && self.shortcut_conflict.is_none()
                                && self.batch_details.is_none(),
                            |ui| self.draw_sidebar(ui),
                        );
                    })
                    .response
                    .rect,
            )
        } else {
            None
        };
        let footer_rect = if self.tab == 1 || self.tab == 0 || self.session.is_some() {
            Some(
                egui::Panel::bottom("app-footer")
                    .exact_size(56.0)
                    .frame(egui::Frame::NONE.fill(tokens.panel_bg).inner_margin(
                        egui::Margin::symmetric(theme::SPACE_LG as i8, CONTENT_PADDING),
                    ))
                    .show_separator_line(false)
                    .show(ui, |ui| {
                        if self.tab == 1 {
                            self.draw_batch_footer(ui);
                        } else {
                            self.draw_footer(ui);
                        }
                    })
                    .response
                    .rect,
            )
        } else {
            None
        };
        let palette_rect = if self.tab == 0 {
            Some(
                egui::Panel::top("templates-panel")
                    .exact_size(PALETTE_HEIGHT)
                    .frame(egui::Frame::NONE.fill(tokens.panel_bg).inner_margin(
                        egui::Margin::symmetric(theme::SPACE_LG as i8, CONTENT_PADDING),
                    ))
                    .show_separator_line(false)
                    .show(ui, |ui| {
                        ui.add_enabled_ui(
                            !self.busy
                                && self.pending.is_none()
                                && self.matrix_dialog.is_none()
                                && self.command_palette.is_none()
                                && self.shortcut_conflict.is_none()
                                && self.batch_details.is_none(),
                            |ui| self.draw_palette(ui),
                        );
                    })
                    .response
                    .rect,
            )
        } else {
            None
        };
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(tokens.app_bg)
                    .inner_margin(egui::Margin::symmetric(
                        theme::SPACE_LG as i8,
                        if self.tab == 1 {
                            theme::SPACE_LG as i8
                        } else {
                            CONTENT_PADDING
                        },
                    )),
            )
            .show(ui, |ui| {
                ui.add_enabled_ui(
                    !self.busy
                        && self.pending.is_none()
                        && self.matrix_dialog.is_none()
                        && self.command_palette.is_none()
                        && self.shortcut_conflict.is_none()
                        && self.batch_details.is_none(),
                    |ui| match self.tab {
                        0 => self.draw_editor(ui),
                        1 => self.draw_batch_tab(ui),
                        2 => self.draw_settings_tab(ui),
                        3 => self.draw_about_tab(ui),
                        _ => self.draw_editor(ui),
                    },
                );
            });
        self.reset_mode_popup_if_inactive(ui);
        let divider_stroke = Stroke::new(1.0, tokens.border);
        ui.painter().hline(
            status_rect.x_range(),
            status_rect.min.y + 0.5,
            divider_stroke,
        );
        if let Some(rect) = sidebar_rect {
            ui.painter()
                .vline(rect.max.x - 0.5, rect.y_range(), divider_stroke);
        }
        if let Some(rect) = palette_rect {
            ui.painter()
                .hline(rect.x_range(), rect.max.y - 0.5, divider_stroke);
        }
        if let Some(rect) = footer_rect {
            ui.painter()
                .hline(rect.x_range(), rect.min.y + 0.5, divider_stroke);
        }
    }

    /// Renders category buttons with optional labels in the left sidebar.
    fn draw_sidebar(&mut self, ui: &mut egui::Ui) {
        let tokens = self.theme_tokens(ui);
        let enabled = ui.is_enabled();
        let button_size = Vec2::new(ui.available_width(), SIDEBAR_BUTTON_HEIGHT);
        egui::Grid::new("sidebar-categories")
            .num_columns(1)
            .spacing(Vec2::splat(theme::SPACE_SM))
            .show(ui, |ui| {
                ui.spacing_mut().button_padding = Vec2::new(theme::SPACE_LG, theme::SPACE_XS);
                for group in palette::UI_GROUPS {
                    let selected = self.category == group.id;
                    let icon_color = tokens.icon_tint(selected, enabled);
                    let image = self.ui_icons.sidebar_image(
                        ui.ctx(),
                        group.icons[0],
                        self.icon_style,
                        SIDEBAR_CATEGORY_ICON_SIZE,
                        icon_color,
                    );
                    let button = if self.persisted.sidebar_collapsed {
                        egui::Button::new(image)
                    } else {
                        egui::Button::new((
                            image,
                            egui::Atom::default().atom_size(Vec2::new(theme::SPACE_LG, 0.0)),
                            group.label,
                            egui::Atom::grow(),
                        ))
                    };
                    let response = ui::widgets::with_selectable_style(ui, tokens, selected, |ui| {
                        ui.add(
                            button
                                .frame_when_inactive(selected)
                                .gap(0.0)
                                .wrap_mode(egui::TextWrapMode::Extend)
                                .min_size(button_size),
                        )
                    });
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::Role::Button,
                            enabled,
                            selected,
                            group.label,
                        )
                    });
                    let response = if self.persisted.sidebar_collapsed {
                        response.on_hover_text(group.label)
                    } else {
                        response
                    };
                    if response.clicked() {
                        if !selected {
                            self.category = group.id.into();
                            self.persisted.category = self.category.clone();
                            self.settings_dirty = true;
                        }
                        self.pending_focus_restore = Some(self.active_editor_focus);
                    }
                    ui.end_row();
                }
            });
    }

    /// Renders the footer with output controls, history, and save.
    fn draw_footer(&mut self, ui: &mut egui::Ui) {
        let tokens = self.theme_tokens(ui);
        ui.add_enabled_ui(
            !self.busy
                && self.pending.is_none()
                && self.matrix_dialog.is_none()
                && self.command_palette.is_none()
                && self.shortcut_conflict.is_none()
                && self.batch_details.is_none(),
            |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_MD;
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let color = ui.visuals().widgets.inactive.fg_stroke.color;
                    let caption =
                        |text: &str| egui::RichText::new(text).font(font.clone()).color(color);
                    for (choice, label) in [("mathtype", "MathType"), ("omml", "OMML")] {
                        let selected = self.target == choice;
                        let enabled = choice != "omml" || self.omml_disabled_reason().is_none();
                        let resp = ui
                            .add_enabled_ui(enabled, |ui| {
                                ui::widgets::with_selectable_style(ui, tokens, selected, |ui| {
                                    ui::widgets::standard_button(ui, label)
                                })
                            })
                            .inner;
                        if let Some(reason) = self.omml_disabled_reason().filter(|_| !enabled) {
                            resp.clone().on_disabled_hover_text(reason);
                        }
                        if resp.clicked() {
                            if !selected {
                                self.target = choice.into();
                                self.persisted.target = self.target.clone();
                                self.settings_dirty = true;
                                self.sync_bridge_target();
                            }
                            self.pending_focus_restore = Some(self.active_editor_focus);
                        }
                    }
                    ui::widgets::section_separator(ui, tokens);
                    ui.label(caption("Font size"));
                    let (font_resp, font_wheel_changed) = ui::widgets::level_drag_value(
                        ui,
                        tokens,
                        "footer-font-size",
                        f64::from(4.0 / FONT_SIZE_CONTROL_WIDTH),
                        Some(1.0),
                        settings::FONT_PT_RANGE,
                        &mut self.font_pt,
                        "Click and drag left/right, or scroll to adjust",
                        |ui, font_pt, speed| {
                            ui.add(
                                egui::DragValue::from_get_set(|value| {
                                    if let Some(value) = value {
                                        *font_pt = value.round() as f32;
                                    }
                                    f64::from(*font_pt)
                                })
                                .range(settings::FONT_PT_RANGE)
                                .min_size(Vec2::new(FONT_SIZE_CONTROL_WIDTH, FOOTER_CONTROL_HEIGHT))
                                .speed(speed)
                                .max_decimals(1)
                                .suffix(" pt"),
                            )
                        },
                    );
                    if font_resp.changed() || font_wheel_changed {
                        self.render_key += 1;
                        self.persisted.font_pt = self.font_pt;
                        self.settings_dirty = true;
                    }
                    if font_resp.drag_stopped() && !font_resp.has_focus() {
                        self.pending_focus_restore = Some(self.active_editor_focus);
                    }
                    ui.label(caption("Zoom"));
                    let (zoom_resp, zoom_wheel_changed) = ui::widgets::level_drag_value(
                        ui,
                        tokens,
                        "footer-zoom",
                        f64::from(1.0 / ZOOM_CONTROL_WIDTH),
                        Some(10.0),
                        settings::ZOOM_RANGE,
                        &mut self.zoom,
                        "Click and drag left/right, or scroll to adjust",
                        |ui, zoom, speed| {
                            ui.add(
                                egui::DragValue::from_get_set(|value| {
                                    if let Some(value) = value {
                                        *zoom = ((value * 10.0).round() / 10.0) as f32;
                                    }
                                    f64::from(*zoom)
                                })
                                .range(settings::ZOOM_RANGE)
                                .min_size(Vec2::new(ZOOM_CONTROL_WIDTH, FOOTER_CONTROL_HEIGHT))
                                .speed(speed)
                                .custom_formatter(|value, _| {
                                    format!("{:.0}%", (value * 100.0).round())
                                })
                                .custom_parser(|text| {
                                    text.trim()
                                        .trim_end_matches('%')
                                        .trim()
                                        .parse::<f64>()
                                        .ok()
                                        .map(|pct| pct / 100.0)
                                }),
                            )
                        },
                    );
                    if zoom_resp.changed() || zoom_wheel_changed {
                        self.persisted.zoom = self.zoom;
                        self.settings_dirty = true;
                        self.schedule_zoom_reraster(ui.ctx(), Instant::now());
                    }
                    if crate::idle_diagnostics::enabled() {
                        let rect = zoom_resp.rect;
                        self.footer_zoom_rect =
                            Some([rect.left(), rect.top(), rect.right(), rect.bottom()]);
                    }
                    if zoom_resp.drag_stopped() && !zoom_resp.has_focus() {
                        self.pending_focus_restore = Some(self.active_editor_focus);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.draw_save_button(ui);
                    });
                });
            },
        );
    }

    /// Renders sidebar and secondary-view navigation at the start of the status row.
    fn draw_status_navigation(&mut self, ui: &mut egui::Ui) {
        ui.add_enabled_ui(
            !self.busy
                && self.pending.is_none()
                && self.matrix_dialog.is_none()
                && self.command_palette.is_none()
                && self.shortcut_conflict.is_none()
                && self.batch_details.is_none(),
            |ui| {
                let (icon, label) = if self.tab != 0 {
                    ("pencil", "Back to editor")
                } else if self.persisted.sidebar_collapsed {
                    ("layout-sidebar-left-expand", "Show sidebar labels")
                } else {
                    ("layout-sidebar-left-collapse", "Hide sidebar labels")
                };
                if self.status_icon_button(ui, icon, label, false).clicked() {
                    if self.tab != 0 {
                        self.return_to_editor();
                    } else {
                        self.persisted.sidebar_collapsed = !self.persisted.sidebar_collapsed;
                        self.settings_dirty = true;
                        self.pending_focus_restore = Some(self.active_editor_focus);
                    }
                }
                self.draw_status_separator(ui);
                for (tab, icon, label) in [
                    (1, "file-type-docx", "Batch DOCX"),
                    (2, "settings", "Settings"),
                    (3, "info-circle", "About"),
                ] {
                    if self
                        .status_icon_button(ui, icon, label, self.tab == tab)
                        .clicked()
                    {
                        self.tab = tab;
                    }
                }
            },
        );
    }

    fn status_icon_button(
        &mut self,
        ui: &mut egui::Ui,
        icon: &'static str,
        label: &str,
        selected: bool,
    ) -> egui::Response {
        let tokens = self.theme_tokens(ui);
        let tint = tokens.icon_tint(selected, ui.is_enabled());
        let image = self.ui_icons.image(ui.ctx(), icon, UI_ICON_SIZE, tint);
        let response = ui::widgets::with_selectable_style(ui, tokens, selected, |ui| {
            ui.spacing_mut().button_padding = Vec2::splat(theme::SPACE_SM);
            ui.add(
                egui::Button::new(image)
                    .selected(selected)
                    .frame_when_inactive(selected)
                    .min_size(Vec2::splat(STATUS_NAV_BUTTON_SIZE))
                    .corner_radius(theme::CONTROL_CORNER_RADIUS),
            )
        });
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
        });
        response.on_hover_text(label)
    }

    fn draw_status_separator(&self, ui: &mut egui::Ui) {
        let (rect, _) = ui.allocate_exact_size(
            Vec2::new(1.0, STATUS_SEPARATOR_HEIGHT),
            egui::Sense::hover(),
        );
        ui.painter().vline(
            rect.center().x,
            rect.y_range(),
            Stroke::new(1.0, self.theme_tokens(ui).border),
        );
    }

    /// Renders bottom navigation, bridge state, queued sessions, errors, and warnings.
    pub(super) fn draw_status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_XS;
            self.draw_status_navigation(ui);
            self.draw_status_separator(ui);
            ui.add_space(theme::SPACE_XS);
            let dot_color = self.theme_tokens(ui).accent;
            let (dot_rect, dot_response) =
                ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
            if ui.is_rect_visible(dot_rect) {
                let center = dot_rect.center();
                if self.bridge_ready {
                    ui.painter().circle_filled(center, 4.0, dot_color);
                } else {
                    ui.painter()
                        .circle_stroke(center, 3.5, Stroke::new(1.5, dot_color));
                }
            }
            dot_response.on_hover_text(&self.bridge_status);
            if !self.bridge_ready && ui::widgets::compact_button(ui, "Retry").clicked() {
                runtime::start_bridge(self.tx.clone());
                self.pending_focus_restore = Some(self.active_editor_focus);
            }
            if !self.queue.is_empty()
                && ui::widgets::compact_button(ui, &format!("Next session ({})", self.queue.len()))
                    .clicked()
            {
                self.pending = Some(Intent::Next);
                self.pending_focus_restore = Some(self.active_editor_focus);
            }
            let target_warning = if self.tab == 0 {
                let cache_hit = self.warning_cache.as_ref().is_some_and(
                    |(cached_key, cached_gen, cached_target, _)| {
                        *cached_key == self.render_key
                            && *cached_gen == self.latex_generation
                            && *cached_target == self.target
                    },
                );
                if !cache_hit {
                    let math = self.editor.math();
                    let computed = if self.target == "mathtype" {
                        eqntide::check_mathtype_unsupported(&math)
                            .or_else(|| eqntide::check_mathtype_unsupported_latex(&self.latex))
                            .map(|unsupported| {
                                format!("Warning: {unsupported} is not supported in MathType.")
                            })
                    } else {
                        eqntide::check_omml_unsupported(&math)
                            .or_else(|| eqntide::check_omml_unsupported_latex(&self.latex))
                            .map(|unsupported| {
                                if eqntide::check_mathtype_unsupported(&math)
                                    .or_else(|| eqntide::check_mathtype_unsupported_latex(&self.latex))
                                    .is_some()
                                {
                                    format!("Warning: {unsupported} is not supported in OMML or MathType.")
                                } else {
                                    format!(
                                        "Warning: {unsupported} is not supported in OMML. Switch target to MathType to insert."
                                    )
                                }
                            })
                    };
                    self.warning_cache = Some((
                        self.render_key,
                        self.latex_generation,
                        self.target.clone(),
                        computed,
                    ));
                }
                self.warning_cache
                    .as_ref()
                    .and_then(|(_, _, _, cached_msg)| cached_msg.clone())
            } else {
                None
            };
            let active_latex_error = if self.tab == 0 {
                self.command_error
                    .as_deref()
                    .filter(|_| self.command_input.is_some())
                    .or(self.latex_error.as_deref())
            } else {
                None
            };
            if let Some(latex_error) = active_latex_error {
                let error = format!("LaTeX error: {latex_error}");
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&error).color(ui.visuals().error_fg_color),
                    )
                    .truncate(),
                )
                .on_hover_text(error);
            } else if self.tab == 0 && self.draft_dirty {
                ui.label("Updating equation…");
            } else if self.vision_ocr_busy {
                ui.label("Running Vision OCR…");
            } else if self.background_importing {
                ui.label("Importing background image…");
            } else if let Some(warning) = target_warning {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&warning).color(ui.visuals().error_fg_color),
                    )
                    .truncate(),
                )
                .on_hover_text(warning);
            } else if let Some(summary) = (self.tab == 1).then(|| self.batch_run.summary()).flatten() {
                ui.add(egui::Label::new(&summary).truncate()).on_hover_text(summary);
            } else if !self.status.is_empty() {
                ui.add(egui::Label::new(&self.status).truncate())
                    .on_hover_text(&self.status);
            }
        });
    }

    /// Enforces [`MIN_WINDOW_SIZE`] when viewport size or maximize/fullscreen state changes.
    pub(super) fn enforce_window_minimum_if_needed(&mut self, ctx: &egui::Context) {
        let state = ctx.input(|input| {
            let viewport = input.viewport();
            let size = viewport.inner_rect.unwrap_or(input.viewport_rect()).size();
            let fullscreen_or_max =
                viewport.maximized == Some(true) || viewport.fullscreen == Some(true);
            (size, fullscreen_or_max)
        });
        if self
            .last_enforced_viewport
            .is_some_and(|(prev_size, prev_flag)| {
                prev_flag == state.1
                    && (prev_size.x - state.0.x).abs() < 0.5
                    && (prev_size.y - state.0.y).abs() < 0.5
            })
        {
            return;
        }
        self.last_enforced_viewport = Some(state);
        Self::enforce_window_minimum(ctx);
    }

    /// Disables built-in global `egui` UI zoom, quit shortcuts, and automatic window-theme sync across all backends.
    pub(super) fn configure_egui_options(ctx: &egui::Context) {
        ctx.options_mut(|options| {
            options.zoom_with_keyboard = false;
            options.quit_shortcuts.clear();
            options.sync_window_theme = false;
        });
    }

    /// Applies [`MIN_WINDOW_SIZE`] viewport commands on non-maximized windows.
    pub(super) fn enforce_window_minimum(ctx: &egui::Context) {
        let request = ctx.input(|input| {
            let viewport = input.viewport();
            if viewport.maximized == Some(true) || viewport.fullscreen == Some(true) {
                return None;
            }
            // Wayland does not provide native inner_rect; the UI viewport still has its size.
            let size = viewport.inner_rect.unwrap_or(input.viewport_rect()).size();
            // Respect a physically smaller display, avoiding resize loops with the compositor.
            let minimum =
                Vec2::from(MIN_WINDOW_SIZE).min(viewport.monitor_size.unwrap_or(Vec2::INFINITY));
            let required = size.max(minimum);
            (required.x > size.x + 0.5 || required.y > size.y + 0.5).then_some((minimum, required))
        });
        if let Some((minimum, required)) = request {
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(minimum));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(required));
        }
    }
}
