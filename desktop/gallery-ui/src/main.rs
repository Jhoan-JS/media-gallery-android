//! Gallery Lite shell themed to Android DESIGN.md.
//!
//! PIN unlock gates the local SQLCipher + AES-GCM vault. Network and MTProto
//! stay out of this binary; connectors are separate processes. IPC client
//! wiring (identity / channels) follows after the connector AuthKey phase.

mod shell;
mod viewport_state;

use eframe::egui;

// Keep the workspace IPC crate linked so the UI can adopt GalleryClient next.
const _: u32 = gallery_ipc::PROTOCOL_VERSION;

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
