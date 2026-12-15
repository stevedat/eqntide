//! Keyboard shortcut handling, canvas text/IME input, and inline LaTeX command popup.

use super::{App, Intent, StartupFocus};
use crate::{commands, palette, theme};
use eframe::egui::{self, Color32, Pos2};
use eqntide_editor::{Caret, Move};

mod completion;

impl App {
    /// Strips `Ctrl+H`, `Ctrl+K`, `Ctrl+U`, and `Ctrl+W` key presses before `egui::TextEdit`
    /// handles them as Emacs/Readline deletions when focus is outside the Equation Canvas.
    pub(in crate::app) fn suppress_text_edit_readline_chords(&self, ctx: &egui::Context) {
        if self.shortcut_capture.is_some() {
            return;
        }
        let canvas_focused =
            ctx.memory(|mem| mem.has_focus(Self::editor_focus_id(StartupFocus::Canvas)));
        let command_input_focused = self.command_input.is_some()
            && ctx.memory(|mem| mem.has_focus(egui::Id::unique("canvas-command-input")));
        if canvas_focused && !command_input_focused {
            return;
        }
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                !matches!(
                    event,
                    egui::Event::Key {
                        key: egui::Key::H | egui::Key::K | egui::Key::U | egui::Key::W,
                        pressed: true,
                        modifiers,
                        ..
                    } if modifiers.ctrl || (!cfg!(target_os = "macos") && modifiers.command)
                )
            });
        });
    }

    /// Processes keyboard, clipboard, IME, and text events while the equation canvas is focused.
    pub(in crate::app) fn handle_canvas_keyboard(&mut self, ui: &mut egui::Ui) {
        let events = ui.input(|input| input.events.clone());
        let before = self.editor.revision();
        for event in events {
            if let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = &event
            {
                if self.handle_command_key(*key, *modifiers) {
                    continue;
                }
            }
            match event {
                egui::Event::Copy => self.copy_selection_latex(ui.ctx()),
                egui::Event::Cut => {
                    self.command_input = None;
                    self.latex_groups.clear();
                    self.expects_latex_group = false;
                    if self.editor.selected_math().is_some() {
                        self.copy_selection_latex(ui.ctx());
                        self.editor.delete(true);
                    }
                }
                egui::Event::Paste(text) => {
                    self.command_input = None;
                    self.latex_groups.clear();
                    self.expects_latex_group = false;
                    if self.is_caret_in_text() {
                        self.editor.insert_text(&text);
                    } else if text.trim_start().starts_with('<') {
                        match eqntide::service::decode_input_to_mathml(&text, "auto") {
                            Ok(math) => self.editor.insert_math(&math),
                            Err(err) => self.status = err.to_string(),
                        }
                    } else if text.contains('\\') {
                        match eqntide::latex::parse_latex_to_mathml(&text) {
                            Ok(math) => self.editor.insert_math(&math),
                            Err(err) => self.status = err.to_string(),
                        }
                    } else {
                        self.editor.insert_text(&text);
                    }
                }
                egui::Event::Text(text) => {
                    if self.ime.is_empty() {
                        self.handle_canvas_text(&text);
                    }
                }
                egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => self.ime = text,
                egui::Event::WindowFocused(false) => self.ime.clear(),
                egui::Event::Ime(egui::ImeEvent::Commit(text)) => {
                    self.ime.clear();
                    self.handle_canvas_text(&text);
                }
                egui::Event::Ime(egui::ImeEvent::DeleteSurrounding {
                    before_chars,
                    after_chars,
                }) => {
                    for _ in 0..before_chars {
                        self.editor.delete(true);
                    }
                    for _ in 0..after_chars {
                        self.editor.delete(false);
                    }
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    use egui::Key;
                    if modifiers.command && !modifiers.alt && key == Key::Z {
                        if modifiers.shift {
                            self.editor.redo();
                        } else {
                            self.editor.undo();
                        }
                    } else if modifiers.command
                        && !modifiers.alt
                        && !modifiers.shift
                        && key == Key::Y
                    {
                        self.editor.redo();
                    } else if modifiers.command
                        && !modifiers.alt
                        && !modifiers.shift
                        && key == Key::A
                    {
                        self.editor.select_all();
                    } else if let Some(source) =
                        crate::shortcuts::ShortcutChord::from_egui_event(key, modifiers)
                            .filter(|chord| chord.is_valid_palette_chord())
                            .and_then(|chord| self.shortcuts.source_for(chord))
                    {
                        self.command_input = None;
                        self.latex_groups.clear();
                        self.expects_latex_group = false;
                        self.insert_template(source);
                    } else if !modifiers.command && self.ime.is_empty() {
                        match key {
                            Key::ArrowLeft => self.editor.move_caret(Move::Left, modifiers.shift),
                            Key::ArrowRight => self.editor.move_caret(Move::Right, modifiers.shift),
                            Key::ArrowUp => self.move_caret_vertically(false, modifiers.shift),
                            Key::ArrowDown => self.move_caret_vertically(true, modifiers.shift),
                            Key::Home => self.editor.move_caret(Move::Home, modifiers.shift),
                            Key::End => self.editor.move_caret(Move::End, modifiers.shift),
                            Key::Tab => self.editor.move_caret(
                                if modifiers.shift {
                                    Move::PreviousPlaceholder
                                } else {
                                    Move::NextPlaceholder
                                },
                                false,
                            ),
                            Key::Enter if !modifiers.alt => {
                                if !self.exit_text_run(self.editor.caret().node)
                                    && self.editor.insert_row_or_promote_fence()
                                {
                                    self.latex_groups.clear();
                                    self.expects_latex_group = false;
                                }
                            }
                            Key::Backspace => self.editor.delete(true),
                            Key::Delete => self.editor.delete(false),
                            Key::Escape => {
                                self.pending = Some(Intent::Close);
                                ui.ctx().input_mut(|input| {
                                    let _ = input.consume_key(modifiers, Key::Escape);
                                });
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        if self.editor.revision() != before {
            self.mark_canvas_changed();
        }
    }

    /// Returns `true` when the caret is currently positioned inside an `<mtext>` run.
    pub(in crate::app) fn is_caret_in_text(&self) -> bool {
        self.editor
            .node(self.editor.caret().node)
            .is_some_and(|node| node.tag == "mtext")
    }

    /// Applies typed canvas characters, opening `\command` popups, scripts, fractions, or braces.
    pub(in crate::app) fn handle_canvas_text(&mut self, text: &str) {
        for ch in text.chars() {
            if let Some(input) = &mut self.command_input {
                if ch.is_whitespace() && input.is_alphabetic_prefix() {
                    continue;
                }
                input.insert_char(ch);
                self.clear_command_error();
                continue;
            }
            if self.is_caret_in_text() {
                if !ch.is_control() {
                    self.editor.insert_text(&ch.to_string());
                }
                continue;
            }
            match ch {
                '\\' => {
                    self.expects_latex_group = false;
                    self.status.clear();
                    self.command_input = Some(commands::Input::opened());
                }
                '{' if self.expects_latex_group || !self.latex_groups.is_empty() => {
                    self.latex_groups.push(self.editor.caret().node);
                    self.expects_latex_group = false;
                }
                '}' if !self.latex_groups.is_empty() => self.close_latex_group(),
                '^' | '_' | '/' => {
                    let source = match ch {
                        '^' => "^{#?}",
                        '_' => "_{#?}",
                        _ => r"\frac{#?}{#?}",
                    };
                    if let Ok(template) = palette::template(source) {
                        self.editor.insert_template_wrapping_previous(&template);
                        self.mark_canvas_changed();
                    }
                    if ch != '/' {
                        self.expects_latex_group = true;
                    }
                }
                ch if ch.is_whitespace() => {}
                _ => {
                    self.expects_latex_group = false;
                    self.editor.insert_text(&ch.to_string());
                }
            }
        }
    }

    /// Moves the caret outside the `<mtext>` node `id` if it points to a text run.
    pub(in crate::app) fn exit_text_run(&mut self, id: u64) -> bool {
        if !self.editor.node(id).is_some_and(|node| node.tag == "mtext") {
            return false;
        }
        let Some(mut path) = self.editor.path(id) else {
            return false;
        };
        while let Some(index) = path.pop() {
            let Some(parent_id) = self.editor.id_at_path(&path) else {
                return false;
            };
            if self
                .editor
                .node(parent_id)
                .is_some_and(|node| node.is_row())
            {
                self.editor.set_caret(
                    Caret {
                        node: parent_id,
                        offset: index + 1,
                    },
                    false,
                );
                if self.latex_groups.last() == Some(&id) {
                    self.latex_groups.pop();
                }
                self.expects_latex_group = false;
                return true;
            }
        }
        false
    }

    /// Advances or exits the enclosing `{...}` scope captured on the canvas.
    pub(in crate::app) fn close_latex_group(&mut self) {
        let Some(start) = self.latex_groups.pop() else {
            return;
        };
        if self.exit_text_run(start) {
            return;
        }
        let Some(mut path) = self.editor.path(start) else {
            return;
        };
        while let Some(index) = path.pop() {
            let Some(parent_id) = self.editor.id_at_path(&path) else {
                return;
            };
            let Some(parent) = self.editor.node(parent_id) else {
                return;
            };
            if !matches!(
                parent.tag.as_str(),
                "mfrac"
                    | "mroot"
                    | "msqrt"
                    | "msub"
                    | "msup"
                    | "msubsup"
                    | "munder"
                    | "mover"
                    | "munderover"
            ) {
                continue;
            }
            if parent.tag == "mfrac" && index == 0 {
                if let Some(denom) = parent.children.get(1) {
                    self.expects_latex_group = true;
                    self.editor.set_caret(
                        Caret {
                            node: denom.id,
                            offset: 0,
                        },
                        false,
                    );
                }
                return;
            }
            while let Some(index) = path.pop() {
                let Some(id) = self.editor.id_at_path(&path) else {
                    return;
                };
                if self.editor.node(id).is_some_and(|node| node.is_row()) {
                    self.editor.set_caret(
                        Caret {
                            node: id,
                            offset: index + 1,
                        },
                        false,
                    );
                    return;
                }
            }
            return;
        }
    }
}
