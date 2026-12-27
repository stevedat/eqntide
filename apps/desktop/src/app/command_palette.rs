//! Fuzzy Command Palette (`Ctrl+Shift+K` / `Cmd+Shift+K` / `F1`) and Vision OCR launcher.
//!
//! Searches both built-in editor/navigation/OCR/accessibility actions and all canonical
//! `eqntide::catalog::ENTRIES` symbols and math structures without adding visual chrome
//! to the main window layout.

use super::{App, MatrixDialog, StartupFocus};
use crate::{
    runtime, theme,
    ui::{modal, scroll},
    Event,
};
use eframe::egui::{self, Vec2};
use eqntide::catalog::{COMMANDS, ENTRIES};
use std::collections::HashSet;

const PALETTE_WIDTH: f32 = 460.0;
const PALETTE_LIST_HEIGHT: f32 = 280.0;
const MAX_RESULTS: usize = 32;

/// Interactive state for the centered Command Palette modal.
#[derive(Clone, Debug, Default)]
pub(in crate::app) struct CommandPaletteState {
    pub(super) query: String,
    pub(super) selected: usize,
    pub(super) needs_focus: bool,
    pub(super) return_focus: Option<egui::Id>,
}

/// Built-in non-symbol actions executable from the Command Palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PaletteAction {
    OcrFromImage,
    CopyAltText,
    CopyLatex,
    CopyOmml,
    CopyMathml,
    InsertCustomMatrix,
    ClearEquation,
    TabEditor,
    TabBatch,
    TabSettings,
    TabAbout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PaletteHit {
    Action {
        action: PaletteAction,
        title: &'static str,
        subtitle: &'static str,
    },
    Template {
        label: &'static str,
        group: &'static str,
        source: &'static str,
    },
}

const BUILTIN_ACTIONS: &[(PaletteAction, &str, &str)] = &[
    (
        PaletteAction::OcrFromImage,
        "OCR Equation from Image…",
        "Transcribe PNG/JPEG/WebP via local/OpenAI Vision endpoint",
    ),
    (
        PaletteAction::CopyAltText,
        "Copy Spoken Alt-Text",
        "Copy natural accessibility description of current equation",
    ),
    (
        PaletteAction::CopyLatex,
        "Copy LaTeX",
        "Copy canonical LaTeX of current equation",
    ),
    (
        PaletteAction::CopyOmml,
        "Copy Word / NidoOffice OMML",
        "Copy native <m:oMath> XML of current equation",
    ),
    (
        PaletteAction::CopyMathml,
        "Copy MathML",
        "Copy W3C MathML XML of current equation",
    ),
    (
        PaletteAction::InsertCustomMatrix,
        "Insert Custom Matrix…",
        "Choose rows, columns, and delimiter fence",
    ),
    (
        PaletteAction::ClearEquation,
        "Clear Equation",
        "Reset current equation canvas",
    ),
    (
        PaletteAction::TabBatch,
        "Open Batch DOCX Converter (NidoOffice Smart)",
        "Switch to Batch DOCX tab",
    ),
    (
        PaletteAction::TabEditor,
        "Back to Equation Editor",
        "Switch to Equation Editor tab",
    ),
    (
        PaletteAction::TabSettings,
        "Open Settings",
        "Appearance, Vision OCR endpoint, and keyboard shortcuts",
    ),
    (
        PaletteAction::TabAbout,
        "Open About & Updates",
        "Version, error reports, and release updates",
    ),
];

/// Score `query` against `(primary, secondary)` using prefix, substring, and subsequence matching.
pub(super) fn fuzzy_score(query: &str, primary: &str, secondary: &str) -> Option<i32> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let p = primary.to_ascii_lowercase();
    let s = secondary.to_ascii_lowercase();
    if p == q || s == q {
        return Some(1000);
    }
    if p.starts_with(&q) {
        return Some(850 - p.len() as i32);
    }
    if s.starts_with(&q) {
        return Some(800 - s.len() as i32);
    }
    if let Some(pos) = p.find(&q) {
        return Some(650 - pos as i32);
    }
    if let Some(pos) = s.find(&q) {
        return Some(600 - pos as i32);
    }
    if is_subsequence(&q, &p) {
        return Some(350 - p.len() as i32);
    }
    if is_subsequence(&q, &s) {
        return Some(300 - s.len() as i32);
    }
    None
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut h_chars = haystack.chars();
    for nc in needle.chars() {
        if !h_chars.any(|hc| hc == nc) {
            return false;
        }
    }
    true
}

/// Return up to [`MAX_RESULTS`] fuzzy-ranked actions and catalog math templates matching `query`.
pub(super) fn search_palette(query: &str) -> Vec<PaletteHit> {
    let mut scored: Vec<(i32, PaletteHit)> = Vec::new();
    let trimmed = query.trim();

    for &(action, title, subtitle) in BUILTIN_ACTIONS {
        if let Some(score) = fuzzy_score(trimmed, title, subtitle) {
            // Slightly prefer built-in actions when query is empty or ties with a symbol.
            scored.push((
                score + 50,
                PaletteHit::Action {
                    action,
                    title,
                    subtitle,
                },
            ));
        }
    }

    if !trimmed.is_empty() {
        let mut seen_sources = HashSet::new();
        for entry in ENTRIES {
            let clean_source = entry.source.replace("#?", "");
            if let Some(score) = fuzzy_score(trimmed, entry.label, &clean_source) {
                if seen_sources.insert(entry.source) {
                    scored.push((
                        score,
                        PaletteHit::Template {
                            label: entry.label,
                            group: entry.group,
                            source: entry.source,
                        },
                    ));
                }
            }
        }
        for &(name, label, source) in COMMANDS {
            let clean_source = source.replace("#?", "");
            let score = fuzzy_score(trimmed, name, label)
                .into_iter()
                .chain(fuzzy_score(trimmed, label, &clean_source))
                .max();
            if let Some(score) = score {
                if seen_sources.insert(source) {
                    scored.push((
                        score,
                        PaletteHit::Template {
                            label,
                            group: "Command",
                            source,
                        },
                    ));
                }
            }
        }
    }

    scored.sort_by_key(|b| std::cmp::Reverse(b.0));
    scored.truncate(MAX_RESULTS);
    scored.into_iter().map(|(_, hit)| hit).collect()
}

impl App {
    /// Open or toggle the Command Palette when `Ctrl+Shift+K` / `Cmd+Shift+K` or `F1` is pressed.
    pub(super) fn handle_command_palette_shortcut(&mut self, ctx: &egui::Context) {
        if self.busy
            || self.pending.is_some()
            || self.matrix_dialog.is_some()
            || self.shortcut_capture.is_some()
            || self.shortcut_conflict.is_some()
            || self.batch_details.is_some()
        {
            return;
        }
        let triggered = ctx.input_mut(|input| {
            input.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::K,
            ) || input.consume_key(egui::Modifiers::NONE, egui::Key::F1)
        });
        if triggered {
            if let Some(open) = self.command_palette.take() {
                if let Some(id) = open.return_focus {
                    ctx.memory_mut(|mem| mem.request_focus(id));
                }
            } else {
                let return_focus = ctx.memory(|mem| mem.focused());
                self.command_palette = Some(CommandPaletteState {
                    query: String::new(),
                    selected: 0,
                    needs_focus: true,
                    return_focus,
                });
            }
        }
    }

    /// Render the centered fuzzy Command Palette modal when open.
    pub(super) fn draw_command_palette(&mut self, ctx: &egui::Context) {
        let modal_id = egui::Id::unique("command-palette-modal");
        let input_id = egui::Id::unique("command-palette-input");
        let Some(mut state) = self.command_palette.take() else {
            return;
        };

        let escape_pressed =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if escape_pressed {
            if let Some(id) = state.return_focus {
                ctx.memory_mut(|mem| mem.request_focus(id));
            }
            return;
        }

        let hits = search_palette(&state.query);
        if hits.is_empty() {
            state.selected = 0;
        } else {
            state.selected = state.selected.min(hits.len() - 1);
        }

        if !hits.is_empty() {
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown))
            {
                state.selected = (state.selected + 1) % hits.len();
            } else if ctx
                .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp))
            {
                state.selected = (state.selected + hits.len() - 1) % hits.len();
            }
        }
        let enter_pressed =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));

        let mut chosen: Option<PaletteHit> = if enter_pressed {
            hits.get(state.selected).copied()
        } else {
            None
        };

        let tokens = crate::theme::ThemeTokens::for_mode_with_background_and_accent(
            ctx.theme() == egui::Theme::Dark,
            self.is_image_background_active(),
            self.background_opacity,
            self.active_accent_seed(),
        );
        let width = (ctx.content_rect().width() - 64.0).clamp(300.0, PALETTE_WIDTH);
        let response = egui::Modal::new(modal_id)
            .frame(modal::modal_frame(&ctx.style_of(ctx.theme())))
            .area(egui::Modal::default_area(modal_id).default_width(width))
            .show(ctx, |ui| {
                ui.set_width(width);
                let prev_query = state.query.clone();
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut state.query)
                        .id(input_id)
                        .desired_width(f32::INFINITY)
                        .hint_text(
                            "Type a command or math symbol (e.g. ocr, alt, xrightarrow, matrix)…",
                        ),
                );
                if state.needs_focus {
                    edit.request_focus();
                    state.needs_focus = false;
                }
                if state.query != prev_query {
                    state.selected = 0;
                }
                ui.add_space(theme::SPACE_SM);
                if hits.is_empty() {
                    ui.label(
                        egui::RichText::new("No matching commands or symbols.")
                            .small()
                            .color(tokens.text_muted),
                    );
                } else {
                    scroll::show_styled_scroll_area(
                        ui,
                        tokens,
                        egui::ScrollArea::vertical()
                            .id_salt("command-palette-scroll")
                            .max_height(PALETTE_LIST_HEIGHT),
                        |ui| {
                            ui.set_width(ui.available_width());
                            for (idx, hit) in hits.iter().enumerate() {
                                let is_selected = idx == state.selected;
                                let (title, subtitle) = match *hit {
                                    PaletteHit::Action {
                                        title, subtitle, ..
                                    } => (title.to_owned(), subtitle.to_owned()),
                                    PaletteHit::Template {
                                        label,
                                        group,
                                        source,
                                    } => (
                                        format!("{label}  ({})", source.replace("#?", "")),
                                        group.to_owned(),
                                    ),
                                };
                                let btn = crate::ui::widgets::with_selectable_style(
                                    ui,
                                    tokens,
                                    is_selected,
                                    |ui| {
                                        ui.add_sized(
                                            Vec2::new(ui.available_width(), 34.0),
                                            egui::Button::new(
                                                egui::RichText::new(format!("{title}\n{subtitle}"))
                                                    .small(),
                                            )
                                            .frame_when_inactive(is_selected),
                                        )
                                    },
                                );
                                if btn.clicked() {
                                    chosen = Some(*hit);
                                }
                            }
                        },
                    );
                }
            });

        if let Some(hit) = chosen {
            self.execute_palette_hit(ctx, hit);
        } else if response.should_close() {
            if let Some(id) = state.return_focus {
                ctx.memory_mut(|mem| mem.request_focus(id));
            }
        } else {
            self.command_palette = Some(state);
        }
    }

    pub(super) fn execute_palette_hit(&mut self, ctx: &egui::Context, hit: PaletteHit) {
        match hit {
            PaletteHit::Template { source, .. } => {
                self.tab = 0;
                self.insert_template(source);
                self.pending_focus_restore = Some(StartupFocus::Canvas);
            }
            PaletteHit::Action { action, .. } => match action {
                PaletteAction::OcrFromImage => self.spawn_vision_ocr_picker(),
                PaletteAction::CopyAltText => {
                    let spoken = eqntide::mathml_to_alt_text(&self.editor.math());
                    if spoken.is_empty() {
                        self.status = "Equation is empty — nothing to describe.".into();
                    } else {
                        ctx.copy_text(spoken.clone());
                        self.status = format!("Copied spoken alt-text: {spoken}");
                    }
                }
                PaletteAction::CopyLatex => {
                    let tex = self.editor.math().to_latex();
                    ctx.copy_text(tex);
                    self.status = "Copied LaTeX to clipboard.".into();
                }
                PaletteAction::CopyOmml => match eqntide::mathml_to_omml_xml(&self.editor.math()) {
                    Ok(omml) => {
                        ctx.copy_text(omml);
                        self.status = "Copied OMML XML to clipboard.".into();
                    }
                    Err(err) => self.status = format!("OMML export failed: {err}"),
                },
                PaletteAction::CopyMathml => {
                    ctx.copy_text(self.editor.math().to_xml());
                    self.status = "Copied MathML XML to clipboard.".into();
                }
                PaletteAction::InsertCustomMatrix => {
                    self.tab = 0;
                    self.matrix_dialog = Some(MatrixDialog::default());
                }
                PaletteAction::ClearEquation => {
                    self.tab = 0;
                    self.editor.replace(&eqntide::MathNode::new("math"));
                    self.preview_mended = None;
                    self.mark_canvas_changed();
                }
                PaletteAction::TabEditor => self.return_to_editor(),
                PaletteAction::TabBatch => self.tab = 1,
                PaletteAction::TabSettings => self.tab = 2,
                PaletteAction::TabAbout => self.tab = 3,
            },
        }
    }

    /// Open a native image picker and run Vision OCR in the background using configured endpoint/model.
    pub(super) fn spawn_vision_ocr_picker(&mut self) {
        if self.vision_ocr_busy {
            return;
        }
        let tx = self.tx.clone();
        let endpoint = self.persisted.vision_url.clone();
        let model = self.persisted.vision_model.clone();
        self.vision_ocr_busy = true;
        self.status = "Select an equation image for Vision OCR…".into();
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_title("Choose Equation Image (PNG / JPEG / WebP)")
                .add_filter("Images", &["png", "jpg", "jpeg", "webp"])
                .pick_file();
            let result = match picked {
                Some(path) => {
                    runtime::ocr_equation_from_image(&path, endpoint.as_deref(), model.as_deref())
                }
                None => Err("cancelled".into()),
            };
            let _ = tx.send(Event::VisionOcr(result));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_palette_fuzzy_search_ranks_actions_and_catalog_templates() {
        let default_hits = search_palette("");
        assert!(!default_hits.is_empty());
        assert!(matches!(default_hits[0], PaletteHit::Action { .. }));

        let ocr_hits = search_palette("ocr");
        assert!(matches!(
            ocr_hits.first(),
            Some(PaletteHit::Action {
                action: PaletteAction::OcrFromImage,
                ..
            })
        ));

        let arrow_hits = search_palette("xrightarrow");
        assert!(arrow_hits.iter().any(|hit| matches!(
            hit,
            PaletteHit::Template { source, .. } if source.contains("xrightarrow")
        )));
    }
}
