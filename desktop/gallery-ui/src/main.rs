//! Gallery Lite shell themed to Android DESIGN.md.
//!
//! PIN unlock gates the local SQLCipher + AES-GCM vault. Network and MTProto
//! stay out of this binary; connectors are separate processes. Thumbs / chunks
//! arrive over gallery-ipc only (MediaCache decrypts in RAM).

mod connector_spawn;
mod icons;
mod ipc_bridge;
mod media_jobs;
mod shell;
mod thumb_policy;
mod viewport_state;

use eframe::egui;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([640.0, 400.0])
            .with_title("Gallery Lite"),
        ..Default::default()
    };

    eframe::run_native(
        "Gallery Lite",
        options,
        Box::new(|cc| Ok(Box::new(shell::GalleryApp::new(cc)))),
    )
}
