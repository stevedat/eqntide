//! Desktop event contracts and repaint-aware delivery.

use crate::{settings, update};
use eqntide::render::InteractivePreview;
use eqntide_bridge::{DesktopWindowRequest, ServerHandle};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

type NativeWake = Box<dyn Fn() + Send + Sync>;

/// Thread-safe event sender that optionally triggers an egui repaint upon delivery.
pub(crate) struct EventSender<T = Event> {
    pub(crate) channel: mpsc::Sender<T>,
    repaint: Arc<std::sync::OnceLock<eframe::egui::Context>>,
    native_wake: Arc<std::sync::OnceLock<NativeWake>>,
    native_pending: Arc<AtomicBool>,
}

impl<T> Clone for EventSender<T> {
    fn clone(&self) -> Self {
        Self {
            channel: self.channel.clone(),
            repaint: self.repaint.clone(),
            native_wake: self.native_wake.clone(),
            native_pending: self.native_pending.clone(),
        }
    }
}

impl<T> EventSender<T> {
    /// Deliver events or configure repaint notifications.
    pub(crate) fn new(channel: mpsc::Sender<T>) -> Self {
        Self {
            channel,
            repaint: Default::default(),
            native_wake: Default::default(),
            native_pending: Default::default(),
        }
    }

    /// Deliver events or configure repaint notifications.
    pub(crate) fn send(&self, event: T) -> Result<(), mpsc::SendError<T>> {
        self.channel.send(event)?;
        if let Some(wake) = self.native_wake.get() {
            if !self.native_pending.swap(true, Ordering::AcqRel) {
                wake();
            }
        } else if let Some(ctx) = self.repaint.get() {
            ctx.request_repaint();
        }
        Ok(())
    }

    /// Deliver events or configure repaint notifications.
    pub(crate) fn send_local(&self, event: T) -> Result<(), mpsc::SendError<T>> {
        self.channel.send(event)
    }

    /// Acknowledges a native notification before draining the corresponding event batch.
    pub(crate) fn clear_native_wake(&self) {
        self.native_pending.store(false, Ordering::Release);
    }

    /// Installs an event-loop wake that cannot be merged with an unserved UI repaint.
    pub(crate) fn attach_native(&self, wake: impl Fn() + Send + Sync + 'static) {
        let _ = self.native_wake.set(Box::new(wake));
    }

    /// Deliver events or configure repaint notifications.
    pub(crate) fn attach(&self, ctx: eframe::egui::Context) {
        let _ = self.repaint.set(ctx);
    }
}

/// Completed interactive equation render payload for the canvas.
pub(crate) struct Rendered {
    pub(crate) placeholders: Vec<eqntide::render::HitRegion>,
    pub(crate) preview: InteractivePreview,
    pub(crate) image: eframe::egui::ColorImage,
}

/// Background-thread events delivered to the desktop UI event loop.
pub(crate) enum Event {
    Launch(Vec<String>),
    Window(DesktopWindowRequest),
    Bridge(Result<Option<ServerHandle>, String>),
    Render(u64, Result<Rendered, String>),
    Latex(
        u64,
        Result<eqntide::MathNode, String>,
        Option<eqntide::MathNode>,
    ),
    VisionOcr(Result<eqntide::VerifiedLatex, String>),
    Session(String, Result<serde_json::Value, String>),
    Finished(Result<(), String>),
    Paths(Vec<std::path::PathBuf>),
    #[cfg(target_os = "linux")]
    FileDrag(smithay_clipboard::file_drag::Event),
    #[cfg(test)]
    BackgroundImage(std::path::PathBuf),
    BackgroundImportStarted(u64),
    BackgroundImported(u64, Result<settings::PreparedBackground, String>),
    Batch(usize, Result<crate::batch::ConvertDocumentResponse, String>),
    BatchReportSaved(std::path::PathBuf),
    BatchDone,
    UpdateCheck(u64, Result<update::UpdateCheckOutcome, String>),
    UpdateDownloadProgress(u64, update::UpdateProgress),
    UpdateVerifying(u64),
    UpdateInstalling(u64),
    UpdateInstallFinished(u64, Result<update::UpdateInstallOutcome, String>),
    ErrorReportDir(std::path::PathBuf),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn background_delivery_wakes_even_with_an_unserved_ui_repaint() {
        let (channel, receiver) = mpsc::channel();
        let sender = EventSender::new(channel);
        let ctx = eframe::egui::Context::default();
        sender.attach(ctx.clone());
        let wakes = Arc::new(AtomicUsize::new(0));
        let sink = wakes.clone();
        sender.attach_native(move || {
            sink.fetch_add(1, Ordering::SeqCst);
        });
        ctx.request_repaint();
        sender.send(1).unwrap();
        sender.clone().send(2).unwrap();
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        sender.clear_native_wake();
        sender.send(4).unwrap();
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
        assert_eq!(receiver.recv().unwrap(), 1);
        assert_eq!(receiver.recv().unwrap(), 2);
        assert_eq!(receiver.recv().unwrap(), 4);
        sender.send_local(3).unwrap();
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
        assert_eq!(receiver.recv().unwrap(), 3);
    }
}
