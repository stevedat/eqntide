//! Canvas painting behavior.

use super::*;
use eframe::egui::emath::GuiRounding as _;

impl App {
    /// Renders the central editor workspace: equation canvas and bottom LaTeX source box.
    pub(in crate::app) fn draw_editor(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("latex-panel")
            .exact_size(LATEX_PANEL_HEIGHT)
            .show_separator_line(false)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                top: CONTENT_PADDING,
                ..Default::default()
            }))
            .show(ui, |ui| self.draw_latex_panel(ui));
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
                ui.add_enabled_ui(!self.draft_dirty, |ui| {
                    self.draw_canvas(ui);
                });
            });
        self.sync_editor_focus(ui);
    }

    /// Renders the scrollable interactive equation preview, placeholders, selection, and blinking caret.
    pub(in crate::app) fn draw_canvas(
        &mut self,
        ui: &mut egui::Ui,
    ) -> egui::scroll_area::ScrollAreaOutput<()> {
        self.sync_render(ui.ctx());
        // Keep the preview legible while editing an invalid/pending LaTeX draft,
        // but dim uniformly when disabled by a modal or blocking operation.
        if self.busy
            || self.pending.is_some()
            || self.matrix_dialog.is_some()
            || self.shortcut_conflict.is_some()
        {
            ui.set_opacity(ui.visuals().disabled_alpha());
        } else {
            ui.set_opacity(1.0);
        }
        let height = (ui.available_height() - 2.0 * theme::SPACE_LG).max(12.0);
        let pal = self.active_canvas_palette(ui.visuals().dark_mode);
        egui::Frame::new()
            .fill(pal.bg)
            .corner_radius(theme::SURFACE_CORNER_RADIUS)
            .stroke(Stroke::NONE)
            .inner_margin(theme::SPACE_LG)
            .show(ui, |ui| {
                Self::configure_canvas_scroll_style(ui, pal);

                let viewport_size =
                    Vec2::new(ui.available_width(), ui.available_height().min(height));
                let viewport_min = ui.next_widget_position();
                let canvas_hit_rect =
                    Rect::from_min_size(viewport_min, viewport_size).expand(theme::SPACE_LG);
                let scroll_id = ui.make_persistent_id(egui::IdSalt::new("formula-scroll"));
                let mut anchored_zoom = None;
                if ui.is_enabled() && ui.rect_contains_pointer(canvas_hit_rect) {
                    let steps = ctrl_wheel_steps(ui, scroll_id.with("ctrl-wheel-accum"));
                    if steps != 0 {
                        let old_zoom = self.zoom;
                        let new_zoom =
                            step_snapped_value(old_zoom, steps, 10.0, crate::settings::ZOOM_RANGE);
                        if (new_zoom - old_zoom).abs() > f32::EPSILON {
                            let old_offset = egui::scroll_area::State::load(ui.ctx(), scroll_id)
                                .map_or(Vec2::ZERO, |state| state.clamped_offset());
                            let pointer_pos = ui
                                .ctx()
                                .input(|input| input.pointer.interact_pos())
                                .unwrap_or(viewport_min);
                            let cursor_in_viewport =
                                (pointer_pos - viewport_min).clamp(Vec2::ZERO, viewport_size);
                            anchored_zoom = Some((old_zoom, old_offset, cursor_in_viewport));
                            self.zoom = new_zoom;
                            self.persisted.zoom = new_zoom;
                            self.settings_dirty = true;
                            self.schedule_zoom_reraster(ui.ctx(), Instant::now());
                            ui.ctx().request_repaint();
                        }
                    }
                }

                let scale = self.zoom * 96.0 / 72.0;
                let size = self
                    .rendered
                    .as_ref()
                    .map(|rendered| {
                        Vec2::new(
                            rendered.preview.preview.width_pt * scale,
                            rendered.preview.preview.height_pt * scale,
                        )
                    })
                    .unwrap_or(Vec2::new(60.0, 40.0));
                let content_size = size + Vec2::new(12.0, 20.0);
                let gutter = ui.spacing().scroll.allocated_width();
                // Start with the full viewport so two existing gutters cannot keep each other open.
                let overflows_x = content_size.x > viewport_size.x.ceil();
                let overflows_y = content_size.y > viewport_size.y.ceil();
                let scroll_x = overflows_x
                    || (overflows_y && content_size.x > (viewport_size.x - gutter).ceil());
                let scroll_y = overflows_y
                    || (overflows_x && content_size.y > (viewport_size.y - gutter).ceil());
                let mut scroll_area = egui::ScrollArea::new([scroll_x, scroll_y])
                    .id_salt("formula-scroll")
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .max_height(height)
                    .min_scrolled_height(0.0)
                    .auto_shrink([false, false]);
                if let Some((old_zoom, old_offset, cursor_in_viewport)) = anchored_zoom {
                    let effective_viewport = Vec2::new(
                        if scroll_y {
                            (viewport_size.x - gutter).max(1.0)
                        } else {
                            viewport_size.x
                        },
                        if scroll_x {
                            (viewport_size.y - gutter).max(1.0)
                        } else {
                            viewport_size.y
                        },
                    );
                    let next_offset = anchored_canvas_scroll_offset(
                        old_zoom,
                        self.zoom,
                        old_offset,
                        cursor_in_viewport.min(effective_viewport),
                        content_size,
                        effective_viewport,
                    );
                    scroll_area = scroll_area.scroll_offset(next_offset);
                }
                scroll_area.show_viewport(ui, |ui, viewport| {
                    // Only the formula contributes to scrollable content. Filling the
                    // viewport via allocate_space can round past its width at fractional DPI.
                    let (_, content_rect) = ui.allocate_space(content_size);
                    // Empty canvas space remains clickable without creating overflow.
                    let rect =
                        Rect::from_min_size(content_rect.min, viewport.size().max(content_size));
                    let response = ui.interact(
                        rect,
                        egui::Id::unique("equation-canvas"),
                        egui::Sense::click_and_drag(),
                    );
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::TextInput,
                            true,
                            "Visual equation editor",
                        )
                    });
                    let ppp = ui.ctx().pixels_per_point();
                    let origin = (rect.min + Vec2::new(4.0, 8.0)).round_to_pixels(ppp);
                    if let Some(texture) = &self.texture {
                        let tex_size = texture.size();
                        let is_pixel_matched = self.zoom_reraster_deadline.is_none()
                            && (tex_size[0] as f32 - size.x * ppp).abs() <= 2.0
                            && (tex_size[1] as f32 - size.y * ppp).abs() <= 2.0;
                        let paint_size = if is_pixel_matched {
                            Vec2::new(tex_size[0] as f32, tex_size[1] as f32) / ppp
                        } else {
                            size
                        };
                        ui.painter().image(
                            texture.id(),
                            Rect::from_min_size(origin, paint_size),
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            pal.ink,
                        );
                    }
                    if let Some(rendered) = &self.rendered {
                        for slot in &rendered.placeholders {
                            let slot_rect = Rect::from_min_size(
                                origin + Vec2::new(slot.x, slot.y) * scale,
                                Vec2::new(slot.width, slot.height) * scale,
                            );
                            Self::paint_placeholder(ui.painter(), slot_rect, pal);
                        }
                    }
                    if response.clicked() || response.drag_started() {
                        response.request_focus();
                    }
                    // Enter/Space also set clicked() for a focused egui widget.
                    // Only a real pointer click may cancel command entry or reposition the caret.
                    let pointer_clicked = response.clicked_by(egui::PointerButton::Primary);
                    if pointer_clicked || response.drag_started() {
                        self.dismiss_command_input();
                        self.latex_groups.clear();
                        self.expects_latex_group = false;
                    }
                    if response.drag_started() {
                        if let Some(pos) = ui.input(|input| input.pointer.press_origin()) {
                            if let Some(caret) = self.hit_test_caret(pos, origin, scale) {
                                self.editor.set_caret(caret, false);
                            }
                        }
                    }
                    if (pointer_clicked || response.dragged()) && !self.render_busy {
                        if let Some(pos) = response.interact_pointer_pos() {
                            if let Some(caret) = self.hit_test_caret(pos, origin, scale) {
                                let extend =
                                    ui.input(|input| input.modifiers.shift) || response.dragged();
                                if self
                                    .editor
                                    .node(caret.node)
                                    .is_some_and(|node| node.is_opaque())
                                {
                                    self.editor.select_node(caret.node);
                                } else {
                                    self.editor.set_caret(caret, extend);
                                }
                                if response.double_clicked() {
                                    self.editor.select_node(caret.node);
                                }
                            }
                        }
                    }
                    if let Some(selection_rect) = self.selection_rect(origin, scale) {
                        ui.painter().rect_filled(
                            selection_rect,
                            theme::CANVAS_OVERLAY_CORNER_RADIUS,
                            pal.selection_bg,
                        );
                    }
                    let has_canvas_focus =
                        response.has_focus() || ui.memory(|mem| mem.has_focus(response.id));
                    if has_canvas_focus && ui.is_enabled() {
                        ui.memory_mut(|mem| {
                            mem.set_focus_lock_filter(
                                response.id,
                                egui::EventFilter {
                                    tab: true,
                                    horizontal_arrows: true,
                                    vertical_arrows: true,
                                    escape: true,
                                },
                            )
                        });
                        if !self.keyboard_handled {
                            self.handle_canvas_keyboard(ui);
                            self.sync_render(ui.ctx());
                        }
                        let cursor = self
                            .caret_rect(origin, scale)
                            .unwrap_or(Rect::from_min_size(origin, Vec2::new(1.0, 24.0)));
                        if self.is_canvas_caret_visible(ui) {
                            let ppp = ui.ctx().pixels_per_point();
                            let snap = |coord: f32| (coord * ppp).round() / ppp;
                            let x = snap(cursor.left());
                            let top = snap(cursor.top());
                            let bottom = snap(cursor.bottom());
                            let caret_stroke = Stroke::new(
                                1.5,
                                if self.is_caret_in_text() {
                                    pal.text_caret
                                } else {
                                    pal.caret
                                },
                            );
                            ui.painter().line_segment(
                                [Pos2::new(x, top), Pos2::new(x, bottom)],
                                caret_stroke,
                            );
                            if let Some((left, right)) =
                                self.caret_underline_span(origin, scale, cursor.left())
                            {
                                ui.painter().line_segment(
                                    [
                                        Pos2::new(snap(left), bottom),
                                        Pos2::new(snap(right), bottom),
                                    ],
                                    caret_stroke,
                                );
                            }
                        }
                        ui.output_mut(|out| {
                            out.ime = Some(egui::output::IMEOutput {
                                purpose: egui::IMEPurpose::Normal,
                                rect,
                                cursor_rect: cursor,
                                should_interrupt_composition: false,
                            })
                        });
                        if !self.ime.is_empty() {
                            ui.painter().text(
                                cursor.right_bottom(),
                                egui::Align2::LEFT_TOP,
                                &self.ime,
                                egui::FontId::proportional(18.0),
                                pal.ime_fg,
                            );
                        }
                    } else {
                        self.caret_blink = None;
                    }
                    self.draw_mode_popup(ui, origin, scale);
                    self.keyboard_handled = false;
                    if self.command_input.is_some() && ui.is_enabled() {
                        let cursor = self
                            .caret_rect(origin, scale)
                            .unwrap_or(Rect::from_min_size(origin, Vec2::new(1.0, 24.0)));
                        self.draw_command_popup(ui, cursor.left_bottom() + Vec2::new(0.0, 6.0));
                    }
                })
            })
            .inner
    }

    /// Renders the synchronized multiline LaTeX source editor panel beneath the canvas.
    pub(in crate::app) fn draw_latex_panel(&mut self, ui: &mut egui::Ui) {
        let pal = self.active_canvas_palette(ui.visuals().dark_mode);
        let latex_id = Self::editor_focus_id(StartupFocus::Latex);
        let box_height = ui.available_height().clamp(24.0, LATEX_INPUT_HEIGHT);
        let latex_hit_rect = Rect::from_min_size(
            ui.next_widget_position(),
            Vec2::new(ui.available_width(), box_height),
        );
        if ui.is_enabled() && ui.rect_contains_pointer(latex_hit_rect) {
            let steps = ctrl_wheel_steps(ui, latex_id.with("ctrl-wheel-accum"));
            if steps != 0 {
                let next_font = step_snapped_value(
                    self.latex_font_pt,
                    steps,
                    2.0,
                    crate::settings::LATEX_FONT_PT_RANGE,
                );
                if (next_font - self.latex_font_pt).abs() > f32::EPSILON {
                    self.latex_font_pt = next_font;
                    self.persisted.latex_font_pt = next_font;
                    self.settings_dirty = true;
                }
            }
        }
        let frame_resp = egui::Frame::new()
            .fill(pal.bg)
            .corner_radius(theme::CONTROL_CORNER_RADIUS)
            .show(ui, |ui| {
                Self::configure_canvas_scroll_style(ui, pal);
                ui.spacing_mut().scroll.bar_outer_margin = 4.0;
                ui.visuals_mut().text_cursor.stroke = Stroke::new(1.5, pal.caret);
                ui.visuals_mut().selection.bg_fill = pal.selection_bg;
                ui.visuals_mut().selection.stroke = Stroke::new(1.0, pal.caret);
                egui::ScrollArea::vertical()
                    .id_salt("latex-scroll")
                    .max_height(box_height)
                    .min_scrolled_height(box_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let width = ui.available_width();
                        ui.add(
                            egui::TextEdit::multiline(&mut self.latex)
                                .id(latex_id)
                                .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                                    left: 8,
                                    right: 12,
                                    top: 6,
                                    bottom: 6,
                                }))
                                .desired_rows(1)
                                .desired_width(f32::INFINITY)
                                .min_size(Vec2::new(width, box_height))
                                .font(egui::FontId::monospace(self.latex_font_pt))
                                .text_color(pal.ink)
                                .hint_text(
                                    egui::RichText::new("Type LaTeX here…")
                                        .font(egui::FontId::monospace(self.latex_font_pt)),
                                ),
                        )
                    })
                    .inner
            });
        if frame_resp.inner.changed() {
            self.latex_ac_dismissed_prefix = None;
            self.latex_ac_selected = 0;
            self.mark_source_changed(Instant::now());
        }
        self.draw_latex_source_autocomplete(ui, latex_id, frame_resp.response.rect);
    }

    /// Floating `\command` autocomplete popover anchored above `LaTeX source` while typing a command.
    fn draw_latex_source_autocomplete(
        &mut self,
        ui: &mut egui::Ui,
        latex_id: egui::Id,
        panel_rect: Rect,
    ) {
        if !ui.is_enabled() || !ui.memory(|mem| mem.has_focus(latex_id)) {
            return;
        }
        let cursor_char = egui::TextEdit::load_state(ui.ctx(), latex_id)
            .and_then(|state| state.cursor.char_range())
            .map(|range| range.primary.index);
        let Some(cursor_idx) = cursor_char else {
            return;
        };
        let Some((cmd_start_byte, cmd_end_byte, prefix)) =
            active_latex_backslash_prefix(&self.latex, cursor_idx.into())
        else {
            self.latex_ac_dismissed_prefix = None;
            return;
        };
        if self.latex_ac_dismissed_prefix.as_deref() == Some(prefix.as_str()) {
            return;
        }
        let mut suggestions = crate::commands::suggestions(&prefix);
        suggestions.retain(|cmd| cmd.name != prefix);
        suggestions.truncate(6);
        if suggestions.is_empty() {
            return;
        }
        self.latex_ac_selected = self.latex_ac_selected.min(suggestions.len() - 1);

        if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.latex_ac_dismissed_prefix = Some(prefix);
            return;
        }
        let mut accepted: Option<crate::commands::Command> = None;
        if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Tab)) {
            accepted = suggestions.get(self.latex_ac_selected).copied();
        }

        let tokens = self.theme_tokens(ui);
        let popup_width = 270.0_f32.min(panel_rect.width());
        let popup_height = (suggestions.len() as f32 * 24.0 + 12.0).min(170.0);
        let popup_pos = egui::pos2(
            panel_rect.left() + 8.0,
            (panel_rect.top() - popup_height - 4.0).max(8.0),
        );
        egui::Area::new(egui::Id::unique("latex-source-autocomplete"))
            .order(egui::Order::Foreground)
            .fixed_pos(popup_pos)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style())
                    .fill(tokens.panel_bg)
                    .stroke(Stroke::new(1.0, tokens.border))
                    .corner_radius(theme::CONTROL_CORNER_RADIUS)
                    .show(ui, |ui| {
                        ui.set_width(popup_width);
                        for (idx, cmd) in suggestions.iter().enumerate() {
                            let selected = idx == self.latex_ac_selected;
                            let resp = ui.add_sized(
                                Vec2::new(popup_width, 22.0),
                                egui::Button::new(
                                    egui::RichText::new(format!(
                                        "\\{}  —  {}",
                                        cmd.name, cmd.label
                                    ))
                                    .small(),
                                )
                                .selected(selected)
                                .frame_when_inactive(selected),
                            );
                            if resp.clicked() {
                                accepted = Some(*cmd);
                            }
                        }
                    });
            });

        if let Some(cmd) = accepted {
            let (snippet, caret_rel_chars) = latex_completion_snippet(cmd);
            self.latex
                .replace_range(cmd_start_byte..cmd_end_byte, &snippet);
            let new_cursor_chars = self.latex[..cmd_start_byte].chars().count() + caret_rel_chars;
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), latex_id) {
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::one(
                        egui::text::CCursor::new(new_cursor_chars),
                    )));
                state.store(ui.ctx(), latex_id);
            }
            ui.memory_mut(|mem| mem.request_focus(latex_id));
            self.latex_ac_selected = 0;
            self.latex_ac_dismissed_prefix = None;
            self.mark_source_changed(Instant::now());
        }
    }

    pub(in crate::app::canvas) fn configure_canvas_scroll_style(
        ui: &mut egui::Ui,
        pal: CanvasPalette,
    ) {
        theme::apply_scrollbar_spacing(ui.spacing_mut());
        pal.apply_scrollbar_colors(ui.visuals_mut());
    }

    /// Paints an empty structural slot as an unfilled dashed 1:1 square matching cap height.
    pub(in crate::app) fn paint_placeholder(
        painter: &egui::Painter,
        rect: Rect,
        pal: CanvasPalette,
    ) {
        let side = rect.height().min(rect.width());
        let stroke_w = (side * 0.055).clamp(0.85, 1.5);
        // Strip layout sidebearings and half-stroke thickness so the outer painted dashed
        // square spans `side x side` flush from cap height down to the baseline.
        let horiz_bearing = ((rect.width() - side) * 0.5).max(0.0);
        let vert_bearing = ((rect.height() - side) * 0.5).max(0.0);
        let rect = rect.shrink2(Vec2::new(
            horiz_bearing + stroke_w * 0.5,
            vert_bearing + stroke_w * 0.5,
        ));
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            return;
        }
        let inner_side = rect.width().min(rect.height());
        let radius =
            (inner_side * 0.11).clamp(0.8, f32::from(theme::CANVAS_OVERLAY_CORNER_RADIUS.nw));
        if pal.placeholder_bg.a() > 0 {
            painter.rect_filled(rect, radius, pal.placeholder_bg);
        }
        paint_symmetric_dashed_rounded_rect(
            painter,
            rect,
            radius,
            Stroke::new(stroke_w, pal.placeholder_stroke),
        );
    }
}

/// Extract an active `\<2+ letters>` command prefix directly preceding `cursor_char`.
pub(in crate::app) fn active_latex_backslash_prefix(
    source: &str,
    cursor_char: usize,
) -> Option<(usize, usize, String)> {
    let end_byte = source
        .char_indices()
        .nth(cursor_char)
        .map_or(source.len(), |(idx, _)| idx);
    let before = &source[..end_byte];
    let bytes = before.as_bytes();
    let mut start = bytes.len();
    while start > 0 && bytes[start - 1].is_ascii_alphabetic() {
        start -= 1;
    }
    let word_len = bytes.len() - start;
    if word_len < 2 || start == 0 || bytes[start - 1] != b'\\' {
        return None;
    }
    // Ignore escaped double backslashes (`\\alpha`).
    let mut bs = 0usize;
    let mut j = start - 1;
    while j > 0 && bytes[j - 1] == b'\\' {
        bs += 1;
        j -= 1;
    }
    if !bs.is_multiple_of(2) {
        return None;
    }
    Some((start - 1, end_byte, before[start..].to_owned()))
}

/// Convert a catalog template entry into a clean LaTeX snippet and relative cursor offset.
fn latex_completion_snippet(cmd: crate::commands::Command) -> (String, usize) {
    let cleaned = cmd.source.replace("#?", "");
    if cleaned.starts_with('\\') {
        if let Some(first_empty_brace) = cleaned.find("{}") {
            let cursor_chars = cleaned[..first_empty_brace + 1].chars().count();
            return (cleaned, cursor_chars);
        }
        let len = cleaned.chars().count();
        return (cleaned, len);
    }
    let fallback = format!("\\{}", cmd.name);
    let len = fallback.chars().count();
    (fallback, len)
}

fn paint_symmetric_dashed_rounded_rect(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    stroke: Stroke,
) {
    let corner_radius = radius
        .min(rect.width() * 0.5)
        .min(rect.height() * 0.5)
        .max(0.0);
    let left_cx = rect.left() + corner_radius;
    let right_cx = rect.right() - corner_radius;
    let top_cy = rect.top() + corner_radius;
    let bottom_cy = rect.bottom() - corner_radius;

    let mut loop_pts: Vec<Pos2> = Vec::with_capacity(24);
    let mut push_arc = |center: Pos2, start_angle: f32, end_angle: f32, steps: usize| -> usize {
        for step in 0..=steps {
            let ratio = step as f32 / steps as f32;
            let angle = start_angle + (end_angle - start_angle) * ratio;
            let pt = Pos2::new(
                center.x + corner_radius * angle.cos(),
                center.y + corner_radius * angle.sin(),
            );
            if loop_pts.last().is_none_or(|prev| prev.distance(pt) > 1e-4) {
                loop_pts.push(pt);
            }
        }
        loop_pts.len() - 1
    };

    // Walk clockwise starting at the top-left corner's 45-degree midpoint so every
    // corner and edge receives identical symmetric dash placement.
    let frac_pi_4 = std::f32::consts::FRAC_PI_4;
    let half_pi = std::f32::consts::FRAC_PI_2;
    let pi = std::f32::consts::PI;
    push_arc(Pos2::new(left_cx, top_cy), pi + frac_pi_4, 1.5 * pi, 2);
    let top_right_mid_idx = push_arc(
        Pos2::new(right_cx, top_cy),
        1.5 * pi,
        1.5 * pi + frac_pi_4,
        2,
    );
    push_arc(
        Pos2::new(right_cx, top_cy),
        1.5 * pi + frac_pi_4,
        2.0 * pi,
        2,
    );
    let bottom_right_mid_idx = push_arc(Pos2::new(right_cx, bottom_cy), 0.0, frac_pi_4, 2);
    push_arc(Pos2::new(right_cx, bottom_cy), frac_pi_4, half_pi, 2);
    let bottom_left_mid_idx = push_arc(
        Pos2::new(left_cx, bottom_cy),
        half_pi,
        half_pi + frac_pi_4,
        2,
    );
    push_arc(Pos2::new(left_cx, bottom_cy), half_pi + frac_pi_4, pi, 2);
    push_arc(Pos2::new(left_cx, top_cy), pi, pi + frac_pi_4, 2);

    if loop_pts.len() < 2 {
        return;
    }
    let mut cum_len = Vec::with_capacity(loop_pts.len());
    cum_len.push(0.0);
    for idx in 1..loop_pts.len() {
        let seg_len = loop_pts[idx - 1].distance(loop_pts[idx]);
        cum_len.push(cum_len[idx - 1] + seg_len);
    }
    let total_len = *cum_len.last().unwrap_or(&0.0);
    if total_len <= 0.0 {
        return;
    }

    let side_anchors = [
        0.0,
        cum_len[top_right_mid_idx],
        cum_len[bottom_right_mid_idx],
        cum_len[bottom_left_mid_idx],
        total_len,
    ];
    let mut edge_dashes = Vec::with_capacity(4);
    for idx in 0..4 {
        let edge_start = side_anchors[idx];
        let edge_end = side_anchors[idx + 1];
        let edge_len = edge_end - edge_start;
        let cycles = if edge_len < 13.0 {
            1usize
        } else if edge_len < 26.0 {
            2usize
        } else {
            3usize
        };
        let period = edge_len / cycles as f32;
        let dash = period * 0.58;
        edge_dashes.push(dash);
        for cycle in 1..cycles {
            let center = edge_start + cycle as f32 * period;
            emit_loop_dash_span(
                painter,
                &loop_pts,
                &cum_len,
                center - dash * 0.5,
                center + dash * 0.5,
                stroke,
            );
        }
    }

    // Emit the 4 corner brackets wrapping symmetrically around each corner midpoint.
    for idx in 0..4 {
        let corner_pos = side_anchors[idx];
        let prev_half = edge_dashes[(idx + 3) % 4] * 0.5;
        let next_half = edge_dashes[idx] * 0.5;
        if idx == 0 {
            emit_loop_dash_span(
                painter,
                &loop_pts,
                &cum_len,
                total_len - prev_half,
                total_len,
                stroke,
            );
            emit_loop_dash_span(painter, &loop_pts, &cum_len, 0.0, next_half, stroke);
        } else {
            emit_loop_dash_span(
                painter,
                &loop_pts,
                &cum_len,
                corner_pos - prev_half,
                corner_pos + next_half,
                stroke,
            );
        }
    }
}

fn emit_loop_dash_span(
    painter: &egui::Painter,
    loop_pts: &[Pos2],
    cum_len: &[f32],
    start_s: f32,
    end_s: f32,
    stroke: Stroke,
) {
    let total_len = *cum_len.last().unwrap_or(&0.0);
    let span_start = start_s.clamp(0.0, total_len);
    let span_end = end_s.clamp(0.0, total_len);
    if span_end <= span_start + 1e-4 {
        return;
    }
    for idx in 0..loop_pts.len() - 1 {
        let seg_start = cum_len[idx];
        let seg_end = cum_len[idx + 1];
        let seg_len = seg_end - seg_start;
        if seg_len <= 1e-5 || seg_end <= span_start || seg_start >= span_end {
            continue;
        }
        let ratio_a = ((span_start - seg_start) / seg_len).clamp(0.0, 1.0);
        let ratio_b = ((span_end - seg_start) / seg_len).clamp(0.0, 1.0);
        if ratio_b <= ratio_a + 1e-4 {
            continue;
        }
        let pt_a = loop_pts[idx].lerp(loop_pts[idx + 1], ratio_a);
        let pt_b = loop_pts[idx].lerp(loop_pts[idx + 1], ratio_b);
        painter.line_segment([pt_a, pt_b], stroke);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latex_source_prefix_detector_handles_commands_and_escapes() {
        assert_eq!(
            active_latex_backslash_prefix(r"x + \fra", 8),
            Some((4, 8, "fra".to_owned()))
        );
        assert_eq!(active_latex_backslash_prefix(r"x + \\fra", 9), None);
        assert_eq!(active_latex_backslash_prefix(r"\f", 2), None);
        assert_eq!(active_latex_backslash_prefix("alpha beta", 5), None);
    }
}
