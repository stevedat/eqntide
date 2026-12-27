//! Background event draining, debounced LaTeX parsing, and async raster render sync.

use super::{session::format_status_with_report, App, Intent, CANVAS_FONT_PT, PLACEHOLDER_ATTR};
use crate::{
    batch, commands,
    update::{self, UpdateCheckOutcome, UpdateState},
    Event, Rendered,
};
use eframe::egui::{self, Color32, Vec2};
use eqntide::MathNode;
use eqntide_editor::Editor;
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

impl App {
    /// Services nonvisual work without depending on an OS redraw being delivered.
    pub(crate) fn process_background(&mut self, ctx: &egui::Context) {
        self.process_events(ctx);
        if ctx.input(|input| {
            !input.raw.focused
                || input.viewport().minimized == Some(true)
                || input.viewport().occluded == Some(true)
        }) {
            self.caret_blink = None;
            self.request_latex_parse(ctx);
        }
        self.drain_before_close(ctx);
    }

    /// Drains all queued background and IPC [`Event`] messages for the current frame.
    pub(super) fn process_events(&mut self, ctx: &egui::Context) {
        self.tx.clear_native_wake();
        while let Ok(event) = self.rx.try_recv() {
            crate::idle_diagnostics::count("background-event");
            match event {
                Event::Launch(args) => {
                    if args == ["--idle-report"] && crate::idle_diagnostics::enabled() {
                        crate::idle_diagnostics::finish();
                        continue;
                    }
                    if args.is_empty() || self.bridge_ready {
                        self.handle_launch_args(args, ctx);
                    } else {
                        self.startup.extend(args);
                    }
                }
                Event::Window(request) => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    self.handle_window_request(request);
                }
                Event::Bridge(result) => match result {
                    Ok(handle) => {
                        self.bridge_status = if handle.is_some() {
                            "Bridge: hosted by desktop"
                        } else {
                            "Bridge: external CLI/service"
                        }
                        .into();
                        self.bridge = handle;
                        self.sync_error_report_dir();
                        self.bridge_ready = true;
                        self.sync_bridge_target();
                        let args = std::mem::take(&mut self.startup);
                        if !args.is_empty() {
                            self.handle_launch_args(args, ctx);
                        }
                    }
                    Err(err) => {
                        self.bridge_status = err;
                        self.status = "Standalone editing remains available. Free port 17890, then retry the bridge.".into();
                    }
                },
                Event::Latex(generation, result) => {
                    if self.latex_parsing == Some(generation) {
                        self.latex_parsing = None;
                    }
                    if generation != self.latex_generation || !self.draft_dirty {
                        continue;
                    }
                    match result {
                        Ok(math) => {
                            self.preview_mended = None;
                            if self.editor.math() != math {
                                self.editor.replace(&math);
                                self.render_key += 1;
                            }
                            // Keep the user's source, spacing and cursor position while typing.
                            self.draft_dirty = false;
                            self.latex_error = None;
                        }
                        Err(error) => self.latex_error = Some(error),
                    }
                }
                Event::LatexMendedPreview(generation, mended) => {
                    if generation == self.latex_generation
                        && self.draft_dirty
                        && self.preview_mended.as_ref() != Some(&mended)
                    {
                        self.preview_mended = Some(mended);
                        self.render_key += 1;
                    }
                }
                Event::VisionOcr(result) => {
                    self.vision_ocr_busy = false;
                    match result {
                        Ok(verified) => match MathNode::parse(&verified.mathml) {
                            Ok(math) => {
                                self.tab = 0;
                                self.editor.replace(&math);
                                self.preview_mended = None;
                                self.mark_canvas_changed();
                                self.status = format!(
                                    "Vision OCR verified ({}): {}",
                                    verified.nidooffice_recommended, verified.alt_text
                                );
                            }
                            Err(err) => {
                                self.status = format!("Vision OCR MathML load failed: {err}");
                            }
                        },
                        Err(err) if err == "cancelled" => {
                            self.status.clear();
                        }
                        Err(err) => {
                            self.status = err;
                        }
                    }
                }
                Event::Render(key, result) => {
                    self.render_busy = false;
                    if key == self.render_key {
                        match result {
                            Ok(mut rendered) => {
                                let image = std::mem::take(&mut rendered.image);
                                if let Some(texture) = &mut self.texture {
                                    texture.set(image, egui::TextureOptions::LINEAR);
                                } else {
                                    self.texture = Some(ctx.load_texture(
                                        "equation",
                                        image,
                                        egui::TextureOptions::LINEAR,
                                    ));
                                }
                                self.rendered = Some(rendered);
                                self.rendered_raster_scale = Some(self.requested_raster_scale);
                            }
                            Err(err) => {
                                let xml = self.editor.math().to_xml();
                                let saved = self.record_editor_error(
                                    "render",
                                    &err,
                                    None,
                                    None,
                                    None,
                                    Some("mathml"),
                                    Some(&xml),
                                );
                                self.status = format_status_with_report(
                                    format!("Render error: {err}"),
                                    saved.as_deref(),
                                );
                                self.texture = None;
                                self.rendered = None;
                                self.rendered_raster_scale = None;
                            }
                        }
                    }
                }
                Event::Session(id, result) => {
                    if self.loading_session.as_ref() != Some(&id) {
                        continue;
                    }
                    self.loading_session = None;
                    self.busy = false;
                    match result {
                        Ok(value) => {
                            if value["state"].as_str() != Some("waiting") {
                                self.status = format!(
                                    "Session {id} is no longer waiting; current work retained."
                                );
                                continue;
                            }
                            let session_op = value["operation"].as_str();
                            let source_app = value["source_app"].as_str();
                            if self.load_math_with_session(
                                value["mathml"].as_str().unwrap_or(""),
                                value["latex"].as_str(),
                                value["font_pt"].as_f64().map(|font| font as f32),
                                Some((&id, session_op, source_app)),
                            ) {
                                if let Some(mode) = value["target_mode"]
                                    .as_str()
                                    .filter(|mode| *mode == "omml" || *mode == "mathtype")
                                {
                                    self.target = mode.into();
                                    self.saved_mode = self.target.clone();
                                }
                                self.session_omml_disabled_reason = match source_app {
                                    Some("wps_slides") => {
                                        Some("OMML insertion is not supported in WPS Slides.")
                                    }
                                    Some("powerpoint") => {
                                        Some("OMML insertion is not supported in PowerPoint.")
                                    }
                                    _ => None,
                                };
                                if self.session_omml_disabled_reason.is_some() {
                                    self.target = "mathtype".into();
                                    self.saved_mode = self.target.clone();
                                }
                                self.session = Some(id);
                                self.session_operation = session_op.map(str::to_owned);
                                self.session_source_app = source_app.map(str::to_owned);
                                if !self.queue.is_empty() && self.pending.is_none() {
                                    self.pending = Some(Intent::Next);
                                }
                                self.status = "Office session — Save to return".into();
                            }
                        }
                        Err(err) => {
                            let saved = self.record_editor_error(
                                "session_fetch",
                                &err,
                                Some(&id),
                                None,
                                None,
                                None,
                                None,
                            );
                            self.status = format_status_with_report(
                                format!("Session {id} unavailable: {err}"),
                                saved.as_deref(),
                            );
                        }
                    }
                }
                Event::Finished(result) => {
                    self.busy = false;
                    match result {
                        Ok(()) => {
                            self.flush_settings();
                            let math = self.editor.math();
                            self.saved_xml = math.to_xml();
                            self.saved_empty = math.children.is_empty();
                            self.saved_font = self.font_pt;
                            self.saved_mode = self.target.clone();
                            self.draft_dirty = false;
                            let had_session = self.session.take().is_some();
                            self.session_operation = None;
                            self.session_source_app = None;
                            if matches!(self.pending, Some(Intent::Close)) {
                                self.begin_close(ctx);
                            } else if !self.queue.is_empty() {
                                self.load_next();
                            } else if had_session {
                                self.begin_close(ctx);
                            } else {
                                self.pending = None;
                                self.status = "Saved.".into();
                            }
                        }
                        Err(err) => {
                            let xml = self.editor.math().to_xml();
                            let saved = self.record_editor_error(
                                "session_finish",
                                &err,
                                None,
                                None,
                                None,
                                Some("mathml"),
                                Some(&xml),
                            );
                            self.status = format_status_with_report(err, saved.as_deref());
                            self.pending = None;
                        }
                    }
                }
                Event::Paths(paths) => self.add_files(paths),
                #[cfg(target_os = "linux")]
                Event::FileDrag(event) => self.file_drag.handle_wayland(event, ctx.zoom_factor()),
                #[cfg(test)]
                Event::BackgroundImage(path) => self.set_background_image_from_path(&path, ctx),
                Event::BackgroundImportStarted(seq) => {
                    if seq == self.background_import_seq {
                        self.background_importing = true;
                        self.background_error = None;
                    }
                }
                Event::BackgroundImported(seq, result) => {
                    self.finish_background_import(seq, result, ctx);
                }
                Event::Batch(item_idx, result) => {
                    self.batch_run.completed += 1;
                    let outcome = match result {
                        Ok(outcome) => {
                            for (total, value) in self.batch_run.totals.iter_mut().zip([
                                outcome.found,
                                outcome.converted,
                                outcome.skipped,
                                outcome.errors,
                            ]) {
                                *total += value;
                            }
                            if let Some(entry) = self.batch_entries.get_mut(item_idx) {
                                entry.state.last_output =
                                    Some(batch::BatchRowOutput::from_conversion(
                                        &entry.item,
                                        Path::new(&outcome.output_path),
                                        &self.batch_run.target,
                                        self.batch_run.overwrite,
                                        &self.batch_run.timestamp,
                                    ));
                            }
                            batch::BatchOutcome::Completed {
                                counts: [
                                    outcome.found,
                                    outcome.converted,
                                    outcome.skipped,
                                    outcome.errors,
                                ],
                                output_path: PathBuf::from(outcome.output_path),
                            }
                        }
                        Err(err) => {
                            self.batch_run.document_failures += 1;
                            if let Some(entry) = self.batch_entries.get_mut(item_idx) {
                                entry.state.last_output = None;
                            }
                            batch::BatchOutcome::Failed(err)
                        }
                    };
                    if let Some(entry) = self.batch_entries.get_mut(item_idx) {
                        entry.outcome = outcome;
                    }
                }
                Event::BatchReportSaved(path) => {
                    self.batch_run.error_report_path = Some(path);
                }
                Event::BatchDone => {
                    self.batch_run.running = false;
                    for entry in &mut self.batch_entries {
                        if entry.outcome == batch::BatchOutcome::Waiting {
                            entry.outcome = batch::BatchOutcome::Stopped;
                        }
                    }
                    let base_status = if self.batch_run.stop.load(Ordering::Relaxed) {
                        "Batch stopped."
                    } else {
                        "Batch finished."
                    };
                    self.status = format_status_with_report(
                        base_status,
                        self.batch_run.error_report_path.as_deref(),
                    );
                }
                Event::UpdateCheck(seq, result) => {
                    if seq == self.update_check_seq {
                        self.update_notice = None;
                        self.update_state = match result {
                            Ok(UpdateCheckOutcome::UpToDate) => UpdateState::UpToDate,
                            Ok(UpdateCheckOutcome::Available(release)) => {
                                UpdateState::Available(release)
                            }
                            Err(err) => UpdateState::Error(err),
                        };
                    }
                }
                Event::UpdateDownloadProgress(seq, progress) => {
                    if seq == self.update_check_seq {
                        if let UpdateState::Downloading { release, .. } = &self.update_state {
                            self.update_state = UpdateState::Downloading {
                                release: release.clone(),
                                progress,
                            };
                        }
                    }
                }
                Event::UpdateVerifying(seq) => {
                    if seq == self.update_check_seq {
                        if let UpdateState::Downloading { release, .. } = &self.update_state {
                            self.update_state = UpdateState::Verifying(release.clone());
                        }
                    }
                }
                Event::UpdateInstalling(seq) => {
                    if seq == self.update_check_seq {
                        let active_release = match &self.update_state {
                            UpdateState::Downloading { release, .. }
                            | UpdateState::Verifying(release) => Some(release.clone()),
                            _ => None,
                        };
                        if let Some(release) = active_release {
                            self.update_state = UpdateState::Installing(release);
                        }
                    }
                }
                Event::UpdateInstallFinished(seq, result) => {
                    if seq == self.update_check_seq {
                        let active_release = match &self.update_state {
                            UpdateState::Downloading { release, .. }
                            | UpdateState::Verifying(release)
                            | UpdateState::Installing(release) => Some(release.clone()),
                            _ => None,
                        };
                        match result {
                            Ok(update::UpdateInstallOutcome::Cancelled) => {
                                self.update_notice = Some("Update cancelled.".into());
                                if let Some(release) = active_release {
                                    self.update_state = UpdateState::Available(release);
                                } else {
                                    self.update_state = UpdateState::Idle;
                                }
                            }
                            Ok(update::UpdateInstallOutcome::ReadyToRestart(maybe_exe)) => {
                                self.perform_update_restart(ctx, maybe_exe);
                            }
                            Err(err) => {
                                self.update_notice = None;
                                self.update_state = UpdateState::Error(err);
                            }
                        }
                    }
                }
                Event::ErrorReportDir(path) => {
                    self.persisted.error_report_dir = path
                        .to_str()
                        .and_then(crate::settings::sanitize_error_report_dir);
                    self.settings_dirty = true;
                    self.sync_error_report_dir();
                    self.flush_settings();
                }
            }
        }
    }

    /// Starts a manual GitHub Release check off-thread unless one is already in flight.
    pub(super) fn start_update_check(&mut self) {
        if matches!(
            self.update_state,
            UpdateState::Checking
                | UpdateState::Downloading { .. }
                | UpdateState::Verifying(_)
                | UpdateState::Installing(_)
        ) {
            return;
        }
        self.update_check_seq = self.update_check_seq.wrapping_add(1);
        self.update_notice = None;
        self.update_state = UpdateState::Checking;
        update::spawn_update_check(self.tx.clone(), self.update_check_seq);
    }

    /// Starts downloading, verifying, and installing `release` on a background thread.
    pub(super) fn start_update_install(&mut self, release: update::UpdateRelease) {
        if matches!(
            self.update_state,
            UpdateState::Checking
                | UpdateState::Downloading { .. }
                | UpdateState::Verifying(_)
                | UpdateState::Installing(_)
        ) {
            return;
        }
        self.update_check_seq = self.update_check_seq.wrapping_add(1);
        self.update_notice = None;
        self.update_cancel = std::sync::Arc::new(AtomicBool::new(false));
        self.update_state = UpdateState::Downloading {
            release: release.clone(),
            progress: update::UpdateProgress {
                downloaded: 0,
                total: None,
            },
        };
        update::spawn_update_download_and_install(
            self.tx.clone(),
            self.update_check_seq,
            release,
            self.update_cancel.clone(),
        );
    }

    /// Drops the single-instance lock, spawns `maybe_exe` on Linux, and exits cleanly.
    pub(super) fn perform_update_restart(
        &mut self,
        ctx: &egui::Context,
        maybe_exe: Option<PathBuf>,
    ) {
        self.flush_settings();
        self.bridge.take();
        self._instance.take();
        if let Some(exe_path) = maybe_exe {
            if let Err(err) = std::process::Command::new(&exe_path).spawn() {
                self.update_state =
                    UpdateState::Error(format!("Updated successfully, but restart failed: {err}"));
                return;
            }
        }
        self.allow_close = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Synchronizes the active output target mode (`omml` or `mathtype`) with the local bridge.
    pub(super) fn sync_bridge_target(&self) {
        if let Some(ref server) = self.bridge {
            let _ = server.session_manager().set_target_mode(&self.target);
            return;
        }
        if !self.bridge_ready || cfg!(test) {
            return;
        }
        let target = self.target.clone();
        std::thread::spawn(move || {
            let _ = crate::runtime::post("/target", &serde_json::json!({ "target_mode": target }));
        });
    }

    /// Pops a ready debounced LaTeX parse job when the typing deadline has elapsed.
    pub(super) fn take_latex_request(&mut self, now: Instant) -> Option<(u64, String)> {
        if !self.draft_dirty || self.latex_parsing.is_some() || now < self.latex_deadline? {
            return None;
        }
        self.latex_deadline = None;
        self.latex_parsing = Some(self.latex_generation);
        Some((self.latex_generation, self.latex.clone()))
    }

    /// Validates and parses desktop LaTeX source into an editable [`MathNode`] tree.
    pub(super) fn parse_desktop_latex(source: &str) -> Result<MathNode, String> {
        if source.trim().is_empty() {
            return Ok(MathNode::new("math"));
        }
        commands::validate_desktop_latex(source)?;
        let math = eqntide::latex::parse_latex_to_mathml(source).map_err(|err| err.to_string())?;
        Editor::try_new(&math).map(|_| math).map_err(str::to_owned)
    }

    /// Spawns a background LaTeX parse thread once the debounce window expires.
    pub(super) fn request_latex_parse(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if let Some((generation, source)) = self.take_latex_request(now) {
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let result = Self::parse_desktop_latex(&source);
                if result.is_err() && !source.trim().is_empty() {
                    if let Ok(mended) = eqntide::parse_latex_for_preview(&source) {
                        if Editor::try_new(&mended).is_ok() {
                            let _ = tx.send(Event::LatexMendedPreview(generation, mended));
                        }
                    }
                }
                let _ = tx.send(Event::Latex(generation, result));
            });
        }
        if let Some(deadline) = self.latex_deadline.filter(|_| self.latex_parsing.is_none()) {
            ctx.request_repaint_after(deadline.saturating_duration_since(now));
        }
    }

    /// Marks the LaTeX source box as having unparsed edits and schedules a debounced parse.
    pub(super) fn mark_source_changed(&mut self, now: Instant) {
        self.dismiss_command_input();
        self.latex_groups.clear();
        self.expects_latex_group = false;
        self.draft_dirty = true;
        self.latex_generation += 1;
        self.latex_deadline = Some(now + Duration::from_millis(180));
        self.latex_error = None;
        self.status.clear();
    }

    /// Synchronizes the LaTeX buffer and bumps `render_key` after a visual canvas edit.
    pub(super) fn mark_canvas_changed(&mut self) {
        self.render_key += 1;
        self.latex = self.editor.math().to_latex();
        self.preview_mended = None;
        self.draft_dirty = false;
        self.latex_generation += 1;
        self.latex_deadline = None;
        self.latex_error = None;
        self.command_error = None;
        self.status.clear();
    }

    /// Returns `true` when the active equation differs from the initial/saved baseline.
    ///
    /// Starting with an empty equation (`saved_empty`) and remaining empty (or returning to empty)
    /// does not count as dirty even if font size or target mode changed, whereas clearing a
    /// pre-existing equation does count as dirty.
    pub(super) fn is_dirty(&self) -> bool {
        let current_empty = self.latex.trim().is_empty()
            && self.command_input.is_none()
            && (self.editor.math().children.is_empty() || self.draft_dirty);
        if self.saved_empty && current_empty {
            return false;
        }
        self.draft_dirty
            || self.command_input.is_some()
            || self.editor.math().to_xml() != self.saved_xml
            || self.font_pt != self.saved_font
            || self.target != self.saved_mode
    }

    /// Computes the target raster scale matching 1 texel = 1 physical display pixel.
    pub(super) fn target_canvas_raster_scale(&self, ctx: &egui::Context) -> f32 {
        let ppp = ctx.pixels_per_point().max(1.0);
        self.zoom * (96.0 / 72.0) * ppp / eqntide::render::PX_PER_PT
    }

    /// Schedules a debounced re-rasterization after a zoom or display-scale change.
    pub(super) fn schedule_zoom_reraster(&mut self, ctx: &egui::Context, now: Instant) {
        self.zoom_reraster_deadline = Some(now + super::ZOOM_RERASTER_DELAY);
        ctx.request_repaint_after(super::ZOOM_RERASTER_DELAY);
    }

    /// Advances any pending zoom/DPI re-rasterization timer and bumps `render_key` once settled.
    pub(super) fn poll_zoom_reraster(&mut self, ctx: &egui::Context, now: Instant) {
        let target_scale = self.target_canvas_raster_scale(ctx);
        if let Some(deadline) = self.zoom_reraster_deadline {
            if now >= deadline {
                self.zoom_reraster_deadline = None;
                if self
                    .rendered_raster_scale
                    .is_none_or(|prev| (prev - target_scale).abs() > 1e-3)
                {
                    self.render_key += 1;
                }
            } else {
                ctx.request_repaint_after(deadline.saturating_duration_since(now));
            }
        } else if !self.render_busy
            && self.requested_key == self.render_key
            && self
                .rendered_raster_scale
                .is_some_and(|prev| (prev - target_scale).abs() > 1e-3)
        {
            self.schedule_zoom_reraster(ctx, now);
        }
    }

    /// Rasterizes the current equation with placeholder boxes and sends an `Event::Render`.
    pub(super) fn request_render(&mut self, ctx: &egui::Context) {
        if self.render_busy || self.requested_key == self.render_key {
            return;
        }
        self.zoom_reraster_deadline = None;
        self.render_busy = true;
        self.requested_key = self.render_key;
        let key = self.render_key;
        let font = CANVAS_FONT_PT;
        let mut math = self
            .preview_mended
            .clone()
            .unwrap_or_else(|| self.editor.math());
        fn inject_placeholders(node: &mut MathNode) {
            if eqntide_editor::is_opaque_tag(&node.tag) {
                node.text = format!("[{}]", node.tag);
                node.tag = "mtext".into();
                node.children.clear();
                node.attrs.clear();
                return;
            }
            if node.children.is_empty() && matches!(node.tag.as_str(), "math" | "mtd" | "msqrt") {
                let mut slot = MathNode::leaf("mi", "□");
                slot.attrs.push((PLACEHOLDER_ATTR.into(), "true".into()));
                node.children.push(slot);
                return;
            }
            if node.text.is_empty()
                && node.children.is_empty()
                && matches!(
                    node.tag.as_str(),
                    "math" | "mrow" | "mtd" | "mi" | "mn" | "mtext"
                )
            {
                node.tag = "mi".into();
                node.text = "□".into();
                node.attrs.push((PLACEHOLDER_ATTR.into(), "true".into()));
            }
            for child in &mut node.children {
                inject_placeholders(child);
            }
        }
        inject_placeholders(&mut math);
        // The root is always a container, including the initially empty equation.
        if math.tag != "math" {
            math = MathNode::with_children("math", vec![math]);
        }
        let raster_scale = self.target_canvas_raster_scale(ctx);
        self.requested_raster_scale = raster_scale;
        let max_side_px = ctx
            .input(|input| input.max_texture_side)
            .clamp(1, u32::MAX as usize) as u32;
        let render_started = crate::idle_diagnostics::enabled().then(Instant::now);
        let result = eqntide::render::render_interactive_alpha_bounded(
            &math,
            font,
            raster_scale,
            max_side_px,
        )
        .map_err(|err| err.to_string())
        .map(|(mut mask, preview)| {
            let placeholders: Vec<_> = preview
                .regions
                .iter()
                .filter(|region| {
                    region
                        .path
                        .iter()
                        .try_fold(&math, |node, &index| node.children.get(index))
                        .is_some_and(|node| {
                            node.attrs.iter().any(|(key, _)| key == PLACEHOLDER_ATTR)
                        })
                })
                .cloned()
                .collect();
            clear_placeholder_alpha(&mut mask, &preview.preview, &placeholders);
            let pixels = mask
                .alpha
                .into_iter()
                .map(Color32::from_white_alpha)
                .collect();
            let image = egui::ColorImage {
                size: [mask.width as usize, mask.height as usize],
                source_size: Vec2::new(mask.width as f32, mask.height as f32),
                pixels,
            };
            Rendered {
                placeholders,
                image,
                preview,
            }
        });
        if let (Some(started), Ok(rendered)) = (render_started, &result) {
            crate::idle_diagnostics::trace(
                "equation-render",
                started.elapsed().as_micros() as u64,
                serde_json::json!({
                    "zoom": self.zoom,
                    "raster_scale": raster_scale,
                    "tex_w": rendered.image.size[0],
                    "tex_h": rendered.image.size[1],
                }),
            );
        }
        let _ = self.tx.send_local(Event::Render(key, result));
    }

    /// Triggers an immediate render and drains the resulting local texture event if stale.
    pub(super) fn sync_render(&mut self, ctx: &egui::Context) {
        let pass_nr = ctx.cumulative_pass_nr();
        if self.last_zoom_poll_pass != Some(pass_nr) {
            self.last_zoom_poll_pass = Some(pass_nr);
            self.poll_zoom_reraster(ctx, Instant::now());
        }
        if !self.render_busy && self.requested_key != self.render_key {
            self.request_render(ctx);
            self.process_events(ctx);
        }
    }
}

fn clear_placeholder_alpha(
    mask: &mut eqntide::render::AlphaMask,
    preview: &eqntide::render::Preview,
    placeholders: &[eqntide::render::HitRegion],
) {
    let width = mask.width as usize;
    let height = mask.height as usize;
    if width == 0 || height == 0 || preview.width_pt <= 0.0 || preview.height_pt <= 0.0 {
        return;
    }
    let scale_x = width as f32 / preview.width_pt;
    let scale_y = height as f32 / preview.height_pt;
    for slot in placeholders {
        let min_x = ((slot.x * scale_x).floor().max(0.0) as usize).min(width);
        let max_x = ((slot.x + slot.width) * scale_x)
            .ceil()
            .clamp(0.0, width as f32) as usize;
        let min_y = ((slot.y * scale_y).floor().max(0.0) as usize).min(height);
        let max_y = ((slot.y + slot.height) * scale_y)
            .ceil()
            .clamp(0.0, height as f32) as usize;
        if min_x < max_x && min_y < max_y {
            for y in min_y..max_y {
                let row_start = y * width;
                mask.alpha[row_start + min_x..row_start + max_x].fill(0);
            }
        }
    }
}
