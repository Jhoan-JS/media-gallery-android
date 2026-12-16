use std::path::PathBuf;

use eframe::egui::{
    self, Color32, Frame, Margin, RichText, Rounding, Sense, Stroke, TextEdit, Vec2,
};
use gallery_core::{theme, vault_exists, Destination, SourceKind, VaultError, VaultSession};

use crate::viewport_state::LocalViewports;

/// Approximate DESIGN.md rail breakpoint (600 dp wide, 340 dp high) in egui points.
const RAIL_MIN_WIDTH: f32 = 600.0;
const RAIL_MIN_HEIGHT: f32 = 340.0;
const RAIL_WIDTH: f32 = 148.0;
/// DESIGN.md 48 dp touch targets.
const TOUCH: f32 = 48.0;

enum Screen {
    Unlock,
    Shell,
}

enum Overlay {
    None,
    SourcePicker,
    Filters,
    Import,
}

#[derive(Clone, Copy)]
enum Action {
    OpenImport,
    OpenSources,
    SelectLocal,
    ClearSearch,
}

pub struct GalleryApp {
    destination: Destination,
    screen: Screen,
    overlay: Overlay,
    vault_root: PathBuf,
    pin: String,
    status: String,
    unlocked: bool,
    session: Option<VaultSession>,
    source: SourceKind,
    viewports: LocalViewports,
    channel_count: i64,
    media_count: i64,
    download_count: i64,
    favorite_count: i64,
    import_path: String,
    toast: String,
}

impl GalleryApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_design_theme(&cc.egui_ctx);
        let vault_root = default_vault_root();
        let exists = vault_exists(&vault_root);
        Self {
            destination: Destination::Library,
            screen: Screen::Unlock,
            overlay: Overlay::None,
            vault_root,
            pin: String::new(),
            status: if exists {
                "Enter PIN to unlock the local vault.".into()
            } else {
                "Choose a PIN to create the encrypted vault on this device.".into()
            },
            unlocked: false,
            session: None,
            source: SourceKind::Local,
            viewports: LocalViewports::default(),
            channel_count: 0,
            media_count: 0,
            download_count: 0,
            favorite_count: 0,
            import_path: String::new(),
            toast: String::new(),
        }
    }
}

impl eframe::App for GalleryApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        match self.screen {
            Screen::Unlock => self.unlock_ui(ctx),
            Screen::Shell => self.shell_ui(ctx),
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.persist_active_viewport();
    }
}

impl GalleryApp {
    fn unlock_ui(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(color(theme::SURFACE))
                    .inner_margin(Margin::same(32.0)),
            )
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(48.0);
                    ui.label(
                        RichText::new("Gallery Lite")
                            .size(28.0)
                            .color(color(theme::ACCENT)),
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Encrypted local library")
                            .size(14.0)
                            .color(color(theme::MUTED)),
                    );
                    ui.add_space(32.0);

                    ui.label(RichText::new("PIN").size(14.0).color(color(theme::TEXT)));
                    ui.add_space(6.0);
                    let edit = TextEdit::singleline(&mut self.pin)
                        .password(true)
                        .desired_width(240.0)
                        .hint_text("PIN");
                    let response = ui.add(edit);
                    if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        self.submit_pin();
                    }
                    ui.add_space(16.0);

                    let exists = vault_exists(&self.vault_root);
                    let label = if exists { "Unlock" } else { "Create vault" };
                    if accent_button(ui, label, Vec2::new(240.0, 36.0)).clicked() {
                        self.submit_pin();
                    }

                    ui.add_space(16.0);
                    ui.label(
                        RichText::new(&self.status)
                            .size(13.0)
                            .color(color(theme::MUTED)),
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(format!("Vault: {}", self.vault_root.display()))
                            .size(11.0)
                            .color(color(theme::OUTLINE)),
                    );
                });
            });
    }

    fn submit_pin(&mut self) {
        if self.pin.is_empty() {
            self.status = "PIN required.".into();
            return;
        }
        let pin = self.pin.as_bytes();
        let result = if vault_exists(&self.vault_root) {
            VaultSession::unlock_with_pin(&self.vault_root, pin)
        } else {
            match VaultSession::create(&self.vault_root, pin, None) {
                Ok(session) => {
                    let _ = session.catalog().set_setting("created_by", "gallery-ui");
                    let _ = session
                        .catalog()
                        .set_setting("active_source", SourceKind::Local.key());
                    let _ = session
                        .catalog()
                        .upsert_channel(1, "On this device", "local");
                    Ok(session)
                }
                Err(e) => Err(e),
            }
        };

        match result {
            Ok(session) => {
                if let Ok(Some(saved)) = session.catalog().setting("active_source") {
                    if let Some(kind) = SourceKind::parse(&saved) {
                        self.source = kind;
                    }
                }
                self.viewports.hydrate_from_session(self.source, &session);
                self.session = Some(session);
                self.refresh_counts();
                self.unlocked = true;
                self.pin.clear();
                self.status.clear();
                self.toast.clear();
                self.overlay = Overlay::None;
                self.screen = Screen::Shell;
            }
            Err(VaultError::WrongCredentials) => {
                self.status = "Incorrect PIN.".into();
                self.pin.clear();
            }
            Err(e) => {
                self.status = format!("Vault error: {e}");
            }
        }
    }

    fn refresh_counts(&mut self) {
        let Some(session) = self.session.as_ref() else {
            self.channel_count = 0;
            self.media_count = 0;
            self.download_count = 0;
            self.favorite_count = 0;
            return;
        };
        let cat = session.catalog();
        self.channel_count = cat.channel_count().unwrap_or(0);
        self.media_count = cat.media_count().unwrap_or(0);
        self.download_count = cat.download_count().unwrap_or(0);
        self.favorite_count = cat.favorite_count().unwrap_or(0);
    }

    fn shell_ui(&mut self, ctx: &egui::Context) {
        let rect = ctx.screen_rect();
        let wide = rect.width() >= RAIL_MIN_WIDTH && rect.height() >= RAIL_MIN_HEIGHT;

        if wide {
            egui::SidePanel::left("nav_rail")
                .exact_width(RAIL_WIDTH)
                .resizable(false)
                .frame(panel_frame())
                .show(ctx, |ui| {
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new("Gallery")
                            .size(18.0)
                            .color(color(theme::ACCENT)),
                    );
                    ui.add_space(16.0);
                    self.nav_destinations(ui);
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                        ui.add_space(12.0);
                        if quiet_button(ui, "Lock").clicked() {
                            self.lock();
                        }
                    });
                });
        } else {
            egui::TopBottomPanel::bottom("nav_bar")
                .exact_height(72.0)
                .frame(panel_frame())
                .show(ctx, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        self.nav_destinations(ui);
                    });
                });
        }

        egui::CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(color(theme::SURFACE))
                    .inner_margin(Margin::symmetric(20.0, 16.0)),
            )
            .show(ctx, |ui| {
                match self.overlay {
                    Overlay::SourcePicker => self.source_picker(ui),
                    Overlay::Filters => self.filters_panel(ui),
                    Overlay::Import => self.import_panel(ui),
                    Overlay::None => self.destination_body(ui),
                }
            });
    }

    fn nav_destinations(&mut self, ui: &mut egui::Ui) {
        for dest in Destination::ALL {
            if nav_button(ui, dest, self.destination == dest) {
                self.switch_destination(dest);
            }
            ui.add_space(4.0);
        }
    }

    fn switch_destination(&mut self, dest: Destination) {
        if dest == self.destination {
            return;
        }
        self.persist_active_viewport();
        self.destination = dest;
        self.overlay = Overlay::None;
        self.toast.clear();
    }

    fn destination_body(&mut self, ui: &mut egui::Ui) {
        match self.destination {
            Destination::Library => self.library_page(ui),
            Destination::Saved => {
                self.directory_header(ui, "Saved", self.source.label());
                if self.favorite_count == 0 {
                    let action = empty_block(
                        ui,
                        "No saved items",
                        "Favorites stay on this PC. They are not synced with your phone.",
                        &[],
                    );
                    let _ = action;
                } else {
                    ui.label(
                        RichText::new(format!("{} saved item(s)", self.favorite_count))
                            .size(14.0)
                            .color(color(theme::MUTED)),
                    );
                }
            }
            Destination::Downloads => {
                self.directory_header(ui, "Downloads", self.source.label());
                if self.download_count == 0 {
                    let _ = empty_block(
                        ui,
                        "No downloads",
                        "Offline copies queued from a source will appear here.",
                        &[],
                    );
                } else {
                    ui.label(
                        RichText::new(format!("{} download(s) in queue", self.download_count))
                            .size(14.0)
                            .color(color(theme::MUTED)),
                    );
                }
            }
            Destination::Sources => self.sources_page(ui),
        }
    }

    fn directory_header(&self, ui: &mut egui::Ui, title: &str, section: &str) {
        ui.label(RichText::new(title).size(24.0).color(color(theme::TEXT)));
        ui.add_space(4.0);
        ui.label(
            RichText::new(section)
                .size(14.0)
                .color(color(theme::ACCENT)),
        );
        ui.add_space(8.0);
        ui.separator();
        ui.add_space(16.0);
    }

    fn library_page(&mut self, ui: &mut egui::Ui) {
        self.library_header(ui);
        ui.add_space(8.0);
        ui.separator();
        ui.add_space(16.0);

        if !self.toast.is_empty() {
            ui.label(
                RichText::new(&self.toast)
                    .size(13.0)
                    .color(color(theme::ACCENT)),
            );
            ui.add_space(12.0);
        }

        let empty = self.media_count == 0;
        let searching = !self
            .viewports
            .view(self.source, Destination::Library)
            .search
            .trim()
            .is_empty();

        let action = if empty && searching {
            empty_block(
                ui,
                "No matches",
                "Try a different search or clear filters.",
                &[("Clear search", Action::ClearSearch)],
            )
        } else if empty {
            if self.source.is_local() {
                empty_block(
                    ui,
                    "Nothing here yet",
                    "Import local files or set up a source. Connectors stay in a separate process — this gallery never dials the network.",
                    &[
                        ("Import local files", Action::OpenImport),
                        ("Set up a source", Action::OpenSources),
                    ],
                )
            } else {
                empty_block(
                    ui,
                    "Nothing here yet",
                    "This source is not connected on this PC yet. Set it up from Sources, or switch to On this device.",
                    &[
                        ("Set up this source", Action::OpenSources),
                        ("Switch to On this device", Action::SelectLocal),
                    ],
                )
            }
        } else {
            ui.label(
                RichText::new(format!(
                    "{} item(s) in catalog · {} channel(s) · viewport pos {}",
                    self.media_count,
                    self.channel_count,
                    self.viewports
                        .view(self.source, Destination::Library)
                        .list_position
                ))
                .size(13.0)
                .color(color(theme::MUTED)),
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new(
                    "Grid playback arrives with the thumbs/chunks phase. Scroll position is already saved on this PC.",
                )
                .size(13.0)
                .color(color(theme::MUTED)),
            );
            None
        };

        if let Some(action) = action {
            self.run_action(action);
        }
    }

    fn library_header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Library")
                    .size(24.0)
                    .color(color(theme::TEXT)),
            );
            ui.add_space(12.0);
            let source_label = format!("{} ▾", self.source.label());
            if chip_button(ui, &source_label).clicked() {
                self.overlay = Overlay::SourcePicker;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if chip_button(ui, "Filters").clicked() {
                    self.overlay = Overlay::Filters;
                }
            });
        });
        ui.add_space(10.0);

        let view = self.viewports.view_mut(self.source, Destination::Library);
        let search = TextEdit::singleline(&mut view.search)
            .desired_width(f32::INFINITY)
            .hint_text("Search by name")
            .frame(true);
        ui.add_sized([ui.available_width(), TOUCH - 8.0], search);
    }

    fn sources_page(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new("Sources")
                .size(24.0)
                .color(color(theme::TEXT)),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new("On this PC")
                .size(14.0)
                .color(color(theme::ACCENT)),
        );
        ui.add_space(8.0);
        ui.separator();
        ui.add_space(12.0);

        if !self.toast.is_empty() {
            ui.label(
                RichText::new(&self.toast)
                    .size(13.0)
                    .color(color(theme::ACCENT)),
            );
            ui.add_space(12.0);
        }

        let mut chosen: Option<SourceKind> = None;
        let mut setup: Option<SourceKind> = None;
        for kind in SourceKind::ALL {
            let selected = kind == self.source;
            let detail = kind.detail(selected);
            if link_row(ui, kind.label(), detail) {
                if kind.is_local() || selected {
                    chosen = Some(kind);
                } else {
                    setup = Some(kind);
                }
            }
        }

        ui.add_space(16.0);
        if accent_button(ui, "Set up Tato connector", Vec2::new(220.0, TOUCH - 8.0)).clicked() {
            self.toast =
                "connector-tato IPC arrives in the next phase. AuthKey stays in the connector process."
                    .into();
        }

        if let Some(kind) = chosen {
            self.select_source(kind);
        }
        if let Some(kind) = setup {
            self.toast = format!(
                "{} is not connected yet. Use a separate connector process — gallery stays offline.",
                kind.label()
            );
        }
    }

    fn source_picker(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new("Change source")
                .size(20.0)
                .color(color(theme::TEXT)),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new("Libraries on this PC are independent of your phone.")
                .size(13.0)
                .color(color(theme::MUTED)),
        );
        ui.add_space(16.0);

        let mut chosen = None;
        for kind in SourceKind::ALL {
            let selected = kind == self.source;
            if link_row(ui, kind.label(), kind.detail(selected)) {
                chosen = Some(kind);
            }
        }

        ui.add_space(16.0);
        if quiet_button(ui, "Close").clicked() {
            self.overlay = Overlay::None;
        }

        if let Some(kind) = chosen {
            self.select_source(kind);
            self.overlay = Overlay::None;
            self.destination = Destination::Library;
        }
    }

    fn filters_panel(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new("Filters")
                .size(20.0)
                .color(color(theme::TEXT)),
        );
        ui.add_space(8.0);
        ui.label(
            RichText::new("Local to this PC — not synced with the phone.")
                .size(13.0)
                .color(color(theme::MUTED)),
        );
        ui.add_space(16.0);

        {
            let view = self.viewports.view_mut(self.source, Destination::Library);
            ui.checkbox(
                &mut view.videos_only,
                RichText::new("Videos only (stub)")
                    .size(15.0)
                    .color(color(theme::TEXT)),
            );
        }

        ui.add_space(16.0);
        if accent_button(ui, "Done", Vec2::new(120.0, TOUCH - 8.0)).clicked() {
            self.overlay = Overlay::None;
            self.persist_active_viewport();
        }
    }

    fn import_panel(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new("Import local files")
                .size(20.0)
                .color(color(theme::TEXT)),
        );
        ui.add_space(8.0);
        ui.label(
            RichText::new(
                "Encrypt a copy into the vault. The original file stays where it is. No plaintext temp files.",
            )
            .size(13.0)
            .color(color(theme::MUTED)),
        );
        ui.add_space(16.0);

        ui.label(
            RichText::new("File path")
                .size(14.0)
                .color(color(theme::TEXT)),
        );
        ui.add_space(4.0);
        ui.add(
            TextEdit::singleline(&mut self.import_path)
                .desired_width(f32::INFINITY)
                .hint_text(r"C:\Videos\clip.mp4  or  /home/you/clip.mp4"),
        );
        ui.add_space(16.0);

        ui.horizontal(|ui| {
            if accent_button(ui, "Import into vault", Vec2::new(180.0, TOUCH - 8.0)).clicked() {
                self.run_import();
            }
            if quiet_button(ui, "Cancel").clicked() {
                self.overlay = Overlay::None;
                self.import_path.clear();
            }
        });

        if !self.toast.is_empty() {
            ui.add_space(12.0);
            ui.label(
                RichText::new(&self.toast)
                    .size(13.0)
                    .color(color(theme::ACCENT)),
            );
        }
    }

    fn run_import(&mut self) {
        let path = PathBuf::from(self.import_path.trim());
        if self.import_path.trim().is_empty() {
            self.toast = "Enter a file path to import.".into();
            return;
        }
        if !path.is_file() {
            self.toast = format!("File not found: {}", path.display());
            return;
        }
        if self.session.is_none() {
            self.toast = "Vault is locked.".into();
            return;
        }
        let id = format!(
            "import-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        );
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file")
            .to_string();

        let import_result = {
            let session = self.session.as_ref().unwrap();
            session.import_file(&path, &id).and_then(|bytes| {
                session
                    .catalog()
                    .upsert_channel(1, "On this device", "local")?;
                session
                    .catalog()
                    .insert_media_stub(1, &id, &name, bytes as i64)?;
                session
                    .catalog()
                    .set_setting("active_source", SourceKind::Local.key())?;
                Ok(bytes)
            })
        };

        match import_result {
            Ok(bytes) => {
                self.toast = format!("Imported {name} ({bytes} bytes) into the vault.");
                self.overlay = Overlay::None;
                self.import_path.clear();
                self.source = SourceKind::Local;
                self.refresh_counts();
            }
            Err(e) => self.toast = format!("Import failed: {e}"),
        }
    }

    fn select_source(&mut self, kind: SourceKind) {
        if kind == self.source {
            return;
        }
        self.persist_active_viewport();
        self.source = kind;
        if let Some(session) = self.session.as_ref() {
            let _ = session.catalog().set_setting("active_source", kind.key());
            self.viewports.hydrate_from_session(kind, session);
        }
        self.refresh_counts();
        self.toast = format!("Source: {}", kind.label());
    }

    fn persist_active_viewport(&mut self) {
        let source = self.source;
        let dest = self.destination;
        {
            let view = self.viewports.view_mut(source, dest);
            if view.list_position < 0 {
                view.list_position = 0;
            }
        }
        if let Some(session) = self.session.as_ref() {
            let _ = self.viewports.persist(source, dest, session);
        }
    }

    fn lock(&mut self) {
        self.persist_active_viewport();
        self.session = None;
        self.unlocked = false;
        self.channel_count = 0;
        self.media_count = 0;
        self.download_count = 0;
        self.favorite_count = 0;
        self.pin.clear();
        self.toast.clear();
        self.overlay = Overlay::None;
        self.status = "Vault locked. Enter PIN to unlock.".into();
        self.screen = Screen::Unlock;
    }

    fn run_action(&mut self, action: Action) {
        match action {
            Action::OpenImport => {
                self.source = SourceKind::Local;
                self.overlay = Overlay::Import;
            }
            Action::OpenSources => {
                self.destination = Destination::Sources;
                self.overlay = Overlay::None;
            }
            Action::SelectLocal => self.select_source(SourceKind::Local),
            Action::ClearSearch => {
                self.viewports
                    .view_mut(self.source, Destination::Library)
                    .search
                    .clear();
            }
        }
    }
}

fn empty_block(
    ui: &mut egui::Ui,
    title: &str,
    body: &str,
    actions: &[(&str, Action)],
) -> Option<Action> {
    ui.label(RichText::new(title).size(18.0).color(color(theme::TEXT)));
    ui.add_space(8.0);
    ui.label(RichText::new(body).size(14.0).color(color(theme::MUTED)));
    let mut chosen = None;
    if !actions.is_empty() {
        ui.add_space(20.0);
        ui.horizontal_wrapped(|ui| {
            for (label, action) in actions {
                if accent_button(ui, label, Vec2::new(0.0, TOUCH - 8.0)).clicked() {
                    chosen = Some(*action);
                }
                ui.add_space(8.0);
            }
        });
    }
    chosen
}

fn link_row(ui: &mut egui::Ui, name: &str, detail: &str) -> bool {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 58.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if response.hovered() {
            painter.rect(
                rect,
                Rounding::same(6.0),
                color(theme::SELECTED),
                Stroke::NONE,
            );
        }
        painter.text(
            egui::pos2(rect.left() + 12.0, rect.top() + 12.0),
            egui::Align2::LEFT_TOP,
            name,
            egui::FontId::proportional(16.0),
            color(theme::TEXT),
        );
        if !detail.is_empty() {
            painter.text(
                egui::pos2(rect.left() + 12.0, rect.top() + 32.0),
                egui::Align2::LEFT_TOP,
                detail,
                egui::FontId::proportional(13.0),
                color(theme::MUTED),
            );
        }
        painter.hline(
            rect.left()..=rect.right(),
            rect.bottom(),
            Stroke::new(1.0_f32, color(theme::OUTLINE)),
        );
    }
    response.clicked()
}

fn nav_button(ui: &mut egui::Ui, dest: Destination, selected: bool) -> bool {
    let fill = if selected {
        color(theme::SELECTED)
    } else {
        Color32::TRANSPARENT
    };
    let text_color = if selected {
        color(theme::ACCENT)
    } else {
        color(theme::TEXT)
    };
    let label = dest.label();

    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width().max(72.0), TOUCH),
        Sense::click(),
    );

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect(rect, Rounding::same(6.0), fill, Stroke::NONE);
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(14.0),
            text_color,
        );
    }

    if selected {
        response.clone().on_hover_text(format!("{label} (selected)"));
    }
    response.clicked()
}

fn accent_button(ui: &mut egui::Ui, label: &str, min: Vec2) -> egui::Response {
    let mut btn = egui::Button::new(
        RichText::new(label)
            .color(color(theme::ON_ACCENT))
            .size(15.0),
    )
    .fill(color(theme::ACCENT));
    if min.x > 0.0 {
        btn = btn.min_size(min);
    } else {
        btn = btn.min_size(Vec2::new(0.0, min.y.max(36.0)));
    }
    ui.add(btn)
}

fn chip_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(14.0).color(color(theme::TEXT)))
            .fill(color(theme::SURFACE_RAISED))
            .stroke(Stroke::new(1.0_f32, color(theme::OUTLINE)))
            .min_size(Vec2::new(0.0, TOUCH - 8.0)),
    )
}

fn quiet_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(13.0).color(color(theme::MUTED)))
            .fill(Color32::TRANSPARENT),
    )
}

fn panel_frame() -> Frame {
    Frame::none()
        .fill(color(theme::SURFACE_RAISED))
        .stroke(Stroke::new(1.0_f32, color(theme::OUTLINE)))
        .inner_margin(Margin::symmetric(12.0, 8.0))
}

fn apply_design_theme(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.visuals.dark_mode = true;
    style.visuals.panel_fill = color(theme::SURFACE_RAISED);
    style.visuals.window_fill = color(theme::SURFACE);
    style.visuals.extreme_bg_color = color(theme::SURFACE);
    style.visuals.faint_bg_color = color(theme::SURFACE_RAISED);
    style.visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, color(theme::TEXT));
    style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, color(theme::TEXT));
    style.visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, color(theme::ACCENT));
    style.visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, color(theme::ACCENT));
    style.visuals.selection.bg_fill = color(theme::SELECTED);
    style.visuals.selection.stroke = Stroke::new(1.0_f32, color(theme::ACCENT));
    style.visuals.widgets.inactive.bg_fill = color(theme::SURFACE_RAISED);
    style.visuals.widgets.hovered.bg_fill = color(theme::SELECTED);
    style.visuals.widgets.active.bg_fill = color(theme::SELECTED);
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(12.0, 8.0);
    ctx.set_style(style);
}

fn color(c: theme::ColorRgb) -> Color32 {
    Color32::from_rgb(c.r, c.g, c.b)
}

fn default_vault_root() -> PathBuf {
    if let Ok(custom) = std::env::var("GALLERY_VAULT") {
        return PathBuf::from(custom);
    }
    dirs_next_data()
}

fn dirs_next_data() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("LOCALAPPDATA") {
            return PathBuf::from(appdata).join("GalleryLite").join("vault");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("gallery-lite")
            .join("vault");
    }
    std::env::temp_dir().join("gallery-lite-vault")
}
