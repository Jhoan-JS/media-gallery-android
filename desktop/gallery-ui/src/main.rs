//! Empty Gallery Lite shell themed to Android DESIGN.md.
//!
//! Network and MTProto stay out of this binary. Connectors are separate
//! processes that will speak framed IPC later.

mod shell;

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
