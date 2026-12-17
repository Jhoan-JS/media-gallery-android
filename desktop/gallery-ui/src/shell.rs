use crate::connector_spawn::ConnectorSupervisor;
use crate::icons::{draw, Icon};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use eframe::egui::{
    self, Color32, ColorImage, Frame, Margin, RichText, Rounding, Sense, Stroke, TextEdit,
    TextureHandle, TextureOptions, Vec2,
};
use gallery_core::{
    format_bytes, percent, remaining_label, theme, vault_exists, Destination, DownloadQueue,
    DownloadRow, DownloadStatus, MediaCache, MediaItem, RgbaImage, SessionLockPrefs, SourceKind,
    StepOutcome, VaultError, VaultSession, ERROR_CHANGED, ERROR_NO_SPACE,
    STRICT_PASSPHRASE_MIN_LEN,
};

use crate::ipc_bridge::IpcRemote;
use crate::media_jobs::{
    start_video_play, start_video_seek, MediaJobs, ViewerOutcome, ViewerResult,
};
use crate::viewport_state::LocalViewports;

/// Result of a background Connect Tato / catalog sync job.
struct ConnectOutcome {
    session: VaultSession,
    media_cache: MediaCache,
    result: Result<(String, usize, usize), String>,
}

/// Approximate DESIGN.md rail breakpoint (600 dp wide, 340 dp high) in egui points.
const RAIL_MIN_WIDTH: f32 = 600.0;
const RAIL_MIN_HEIGHT: f32 = 340.0;
const RAIL_WIDTH: f32 = 104.0;
/// DESIGN.md 48 dp touch targets.
const TOUCH: f32 = 48.0;
const WAIT_FOR_MEDIA: &str = "Waiting for media…";

enum Screen {
    Unlock,
    Shell,
}

enum Overlay {
    None,
    SourcePicker,
    Filters,
    Import,
    Viewer,
    Settings,
}

#[derive(Clone, Copy)]
enum Action {
    Browse,
    OpenImport,
    OpenSources,
    SelectLocal,
    ClearSearch,
    ConnectTato,
}

pub struct GalleryApp {
    destination: Destination,
    screen: Screen,
    overlay: Overlay,
    vault_root: PathBuf,
    pin: String,
    passphrase: String,
    passphrase_confirm: String,
    /// On first create, optionally wrap with a strict passphrase.
    create_with_strict: bool,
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
    media_cache: MediaCache,
    download_queue: DownloadQueue,
    download_rows: Vec<DownloadRow>,
    download_notice: String,
    /// Optional live IPC remote (dropped between ops so mock can accept next client).
    library_items: Vec<MediaItem>,
    thumb_textures: HashMap<String, TextureHandle>,
    /// Keys that failed decode / fetch — show placeholder, do not spin forever.
    thumb_miss: HashMap<String, ()>,
    viewer_item: Option<MediaItem>,
    viewer_texture: Option<TextureHandle>,
    viewer_note: String,
    viewer_generation: u64,
    /// Presentation clock (ms) for the open video.
    video_pts_ms: u64,
    video_duration_ms: u64,
    video_playing: bool,
    video_buffered: u32,
    media_jobs: MediaJobs,
    /// Background Connect Tato job (keeps the egui thread responsive).
    connect_rx: Option<Receiver<ConnectOutcome>>,
    /// Spawns `gallery-connector` on Connect when none is listening; owns child lifetime.
    connector: Arc<Mutex<ConnectorSupervisor>>,
    lock_prefs: SessionLockPrefs,
    last_activity: Instant,
    was_minimized: bool,
    /// Settings form buffers for enabling/disabling strict mode.
    settings_phrase: String,
    settings_phrase_confirm: String,
    idle_mins_buf: String,
    /// Update/sync clicked while the vault key is still on a viewer worker.
    sync_after_idle: bool,
}

impl GalleryApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_design_theme(&cc.egui_ctx);
        let vault_root = default_vault_root();
        let exists = vault_exists(&vault_root);
        let strict = VaultSession::strict_enabled(&vault_root);
        let lock_prefs = SessionLockPrefs::load(&vault_root);
        Self {
            destination: Destination::Library,
            screen: Screen::Unlock,
            overlay: Overlay::None,
            vault_root: vault_root.clone(),
            pin: String::new(),
            passphrase: String::new(),
            passphrase_confirm: String::new(),
            create_with_strict: false,
            status: unlock_status_message(exists, strict),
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
            media_cache: MediaCache::new(),
            download_queue: DownloadQueue::new(),
            download_rows: Vec::new(),
            download_notice: String::new(),
            library_items: Vec::new(),
            thumb_textures: HashMap::new(),
            thumb_miss: HashMap::new(),
            viewer_item: None,
            viewer_texture: None,
            viewer_note: String::new(),
            viewer_generation: 0,
            video_pts_ms: 0,
            video_duration_ms: 0,
            video_playing: false,
            video_buffered: 0,
            media_jobs: MediaJobs::new(),
            connect_rx: None,
            connector: Arc::new(Mutex::new(ConnectorSupervisor::new())),
            lock_prefs: lock_prefs.clone(),
            last_activity: Instant::now(),
            was_minimized: false,
            settings_phrase: String::new(),
            settings_phrase_confirm: String::new(),
            idle_mins_buf: idle_mins_string(lock_prefs.idle_lock_secs),
            sync_after_idle: false,
        }
    }
}

impl eframe::App for GalleryApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_connect_job(ctx);
        self.poll_media_jobs(ctx);
        if self.unlocked {
            self.track_activity_and_maybe_lock(ctx);
        }
        match self.screen {
            Screen::Unlock => self.unlock_ui(ctx),
            Screen::Shell => {
                self.tick_downloads(ctx);
                self.shell_ui(ctx);
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.persist_active_viewport();
        if let Ok(mut supervisor) = self.connector.lock() {
            supervisor.shutdown_owned();
        }
    }
}

impl GalleryApp {
    fn unlock_ui(&mut self, ctx: &egui::Context) {
        let exists = vault_exists(&self.vault_root);
        let strict = VaultSession::strict_enabled(&self.vault_root);

        egui::CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(color(theme::SURFACE))
                    .inner_margin(Margin::same(16.0)),
            )
            .show(ctx, |ui| {
                let space=((ui.available_height()-440.)*0.42).max(0.);
                egui::ScrollArea::vertical().show(ui,|ui|ui.vertical_centered(|ui| {
                    ui.add_space(space);
                    let (r,_)=ui.allocate_exact_size(Vec2::splat(64.),Sense::hover());
                    gallery_mark(ui,r.center(),56.);
                    ui.add_space(10.);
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

                    if exists && strict {
                        // Strict mode: passphrase only — no PIN unlock path (no bypass).
                        ui.label(
                            RichText::new("Strict passphrase")
                                .size(14.0)
                                .color(color(theme::TEXT)),
                        );
                        ui.add_space(6.0);
                        let edit = TextEdit::singleline(&mut self.passphrase)
                            .password(true)
                            .desired_width(280.0)
                            .hint_text("Vault passphrase");
                        let response = ui.add(edit.margin(Margin::symmetric(12.,12.)));
                        if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            self.submit_unlock();
                        }
                    } else {
                        ui.label(RichText::new(if exists{"Enter your PIN"}else{"Create a PIN"}).size(14.0).color(color(theme::TEXT)));
                        ui.add_space(6.0);
                        let edit = TextEdit::singleline(&mut self.pin)
                            .password(true)
                            .desired_width(280.0)
                            .hint_text("PIN");
                        let response = ui.add(edit.margin(Margin::symmetric(12.,12.)));
                        if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            self.submit_unlock();
                        }

                        if !exists {
                            ui.add_space(12.0);
                            ui.checkbox(
                                &mut self.create_with_strict,
                                RichText::new("Enable strict mode (separate passphrase)")
                                    .size(13.0)
                                    .color(color(theme::TEXT)),
                            );
                            if self.create_with_strict {
                                ui.add_space(8.0);
                                ui.label(
                                    RichText::new(format!(
                                        "≥{STRICT_PASSPHRASE_MIN_LEN} characters · no recovery if forgotten"
                                    ))
                                    .size(12.0)
                                    .color(color(theme::MUTED)),
                                );
                                ui.add_space(6.0);
                                ui.add(
                                    TextEdit::singleline(&mut self.passphrase)
                                        .password(true)
                                        .desired_width(280.0)
                                        .hint_text("Strict passphrase"),
                                );
                                ui.add_space(6.0);
                                ui.add(
                                    TextEdit::singleline(&mut self.passphrase_confirm)
                                        .password(true)
                                        .desired_width(280.0)
                                        .hint_text("Confirm passphrase"),
                                );
                            }
                        }
                    }

                    ui.add_space(16.0);
                    let label = if exists { "Unlock" } else { "Create vault" };
                    if accent_button(ui, label, Vec2::new(280.0, TOUCH)).clicked() {
                        self.submit_unlock();
                    }

                    ui.add_space(16.0);
                    ui.label(
                        RichText::new(&self.status)
                            .size(13.0)
                            .color(color(theme::MUTED)),
                    );
                }));
            });
    }

    fn submit_unlock(&mut self) {
        let exists = vault_exists(&self.vault_root);
        let strict = VaultSession::strict_enabled(&self.vault_root);

        let result = if exists && strict {
            if self.passphrase.is_empty() {
                self.status = "Strict passphrase required. There is no recovery.".into();
                return;
            }
            VaultSession::unlock_with_passphrase(&self.vault_root, self.passphrase.as_bytes())
        } else if exists {
            if self.pin.is_empty() {
                self.status = "PIN required.".into();
                return;
            }
            VaultSession::unlock_with_pin(&self.vault_root, self.pin.as_bytes())
        } else {
            if self.pin.is_empty() {
                self.status = "PIN required.".into();
                return;
            }
            let phrase = if self.create_with_strict {
                if self.passphrase.chars().count() < STRICT_PASSPHRASE_MIN_LEN {
                    self.status = format!(
                        "Strict passphrase must be at least {STRICT_PASSPHRASE_MIN_LEN} characters."
                    );
                    return;
                }
                if self.passphrase != self.passphrase_confirm {
                    self.status = "Passphrases do not match.".into();
                    return;
                }
                Some(self.passphrase.as_bytes())
            } else {
                None
            };
            match VaultSession::create(&self.vault_root, self.pin.as_bytes(), phrase) {
                Ok(session) => {
                    let _ = session.catalog().set_setting("created_by", "gallery-ui");
                    let _ = session
                        .catalog()
                        .set_setting("active_source", SourceKind::Local.key());
                    let _ = session
                        .catalog()
                        .upsert_channel(1, "On this device", "local");
                    let _ = self.lock_prefs.save(&self.vault_root);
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
                let _ = DownloadQueue::on_unlock(&session);
                let has_work = session.catalog().next_download().ok().flatten().is_some();
                self.session = Some(session);
                self.refresh_counts();
                self.refresh_download_rows();
                if has_work {
                    self.download_queue.wake();
                    self.download_notice = "Resuming your downloads.".into();
                }
                self.unlocked = true;
                self.pin.clear();
                self.passphrase.clear();
                self.passphrase_confirm.clear();
                self.status.clear();
                self.toast.clear();
                self.overlay = Overlay::None;
                self.last_activity = Instant::now();
                self.was_minimized = false;
                self.screen = Screen::Shell;
            }
            Err(VaultError::WrongCredentials) => {
                if strict {
                    self.status = "Incorrect passphrase. There is no recovery.".into();
                    self.passphrase.clear();
                } else {
                    self.status = "Incorrect PIN.".into();
                    self.pin.clear();
                }
            }
            Err(e) => {
                self.status = format!("Vault error: {e}");
            }
        }
    }

    fn track_activity_and_maybe_lock(&mut self, ctx: &egui::Context) {
        let (any_input, minimized) = ctx.input(|i| {
            let input = i.pointer.any_pressed()
                || i.pointer.any_released()
                || i.pointer.button_down(egui::PointerButton::Primary)
                || !i.keys_down.is_empty()
                || i.smooth_scroll_delta != Vec2::ZERO
                || !i.events.is_empty();
            let minimized = i.viewport().minimized.unwrap_or(false);
            (input, minimized)
        });
        if any_input {
            self.last_activity = Instant::now();
        }

        if self.lock_prefs.lock_on_minimize {
            if minimized && !self.was_minimized {
                self.was_minimized = true;
                self.lock();
                return;
            }
            if !minimized {
                self.was_minimized = false;
            }
        }

        let idle_secs = self.lock_prefs.idle_lock_secs;
        if idle_secs > 0 && self.last_activity.elapsed().as_secs() >= idle_secs {
            self.lock();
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
        if ctx.input(|i| i.key_pressed(egui::Key::Escape))
            && !matches!(self.overlay, Overlay::Viewer | Overlay::None)
        {
            self.overlay = Overlay::None;
            self.settings_phrase.clear();
            self.settings_phrase_confirm.clear();
        }
        let rect = ctx.screen_rect();
        let wide = rect.width() >= RAIL_MIN_WIDTH && rect.height() >= RAIL_MIN_HEIGHT;

        let viewer = matches!(self.overlay, Overlay::Viewer);
        if !viewer {
            egui::SidePanel::left("nav_rail")
                .exact_width(RAIL_WIDTH)
                .resizable(false)
                .show_separator_line(false)
                .frame(
                    Frame::none()
                        .fill(color(theme::SURFACE_RAISED))
                        .inner_margin(Margin::symmetric(8., 8.)),
                )
                .show(ctx, |ui| {
                    let large = wide && rect.height() >= 542.;
                    if large {
                        ui.add_space(10.);
                        let (logo, _) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), 48.),
                            Sense::hover(),
                        );
                        gallery_mark(ui, logo.center(), 40.);
                        ui.add_space(22.);
                    }
                    ui.spacing_mut().item_spacing.y = if large { 6. } else { 1. };
                    self.nav_destinations(ui);
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                        if rail_item(ui, Icon::Lock, "Lock", false, false) {
                            self.lock();
                        }
                        if rail_item(
                            ui,
                            Icon::Settings,
                            "Settings",
                            matches!(self.overlay, Overlay::Settings),
                            false,
                        ) {
                            self.overlay = Overlay::Settings;
                            self.settings_phrase.clear();
                            self.settings_phrase_confirm.clear();
                            self.idle_mins_buf = idle_mins_string(self.lock_prefs.idle_lock_secs);
                        }
                    });
                });
        }
        egui::CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(color(theme::SURFACE))
                    // DESIGN.md: viewer is full-screen; other pages keep content insets.
                    .inner_margin(if viewer {
                        Margin::symmetric(16.0, 8.0)
                    } else {
                        Margin::symmetric(20.0, 16.0)
                    }),
            )
            .show(ctx, |ui| match self.overlay {
                Overlay::SourcePicker => self.source_picker(ui),
                Overlay::Filters => self.filters_panel(ui),
                Overlay::Import => {
                    egui::ScrollArea::vertical().show(ui, |ui| self.import_panel(ui));
                }
                Overlay::Viewer => self.viewer_panel(ui),
                Overlay::Settings => {
                    egui::ScrollArea::vertical().show(ui, |ui| self.settings_panel(ui));
                }
                Overlay::None => self.destination_body(ui),
            });
    }

    fn nav_destinations(&mut self, ui: &mut egui::Ui) {
        for dest in Destination::ALL {
            if nav_button(
                ui,
                dest,
                self.destination == dest && !matches!(self.overlay, Overlay::Settings),
            ) {
                self.switch_destination(dest);
            }
        }
    }

    fn switch_destination(&mut self, dest: Destination) {
        if dest == self.destination && matches!(self.overlay, Overlay::None) {
            return;
        }
        let leaving = self.destination;
        self.persist_active_viewport();
        self.destination = dest;
        self.overlay = Overlay::None;
        self.toast.clear();
        if dest == Destination::Downloads {
            self.refresh_download_rows();
        }
        // Android parity: returning to Library refreshes Tato catalogue (newer media).
        if dest == Destination::Library
            && leaving != Destination::Library
            && self.source == SourceKind::Tato
            && self.unlocked
            && self.connect_rx.is_none()
        {
            self.connect_tato();
        }
    }

    fn destination_body(&mut self, ui: &mut egui::Ui) {
        match self.destination {
            Destination::Library => self.library_page(ui),
            Destination::Saved => {
                self.directory_header(ui, "Saved", self.source.label());
                if self.favorite_count == 0 {
                    if empty_block(
                        ui,
                        "No saved items",
                        "Your favorite photos and videos will appear here on this PC.",
                        &[("Browse library", Action::Browse)],
                    )
                    .is_some()
                    {
                        self.switch_destination(Destination::Library);
                    }
                } else {
                    ui.label(
                        RichText::new(format!("Saved on this PC · {}", self.favorite_count))
                            .size(14.0)
                            .color(color(theme::MUTED)),
                    );
                }
            }
            Destination::Downloads => self.downloads_page(ui),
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

    fn downloads_page(&mut self, ui: &mut egui::Ui) {
        self.directory_header(ui, "Downloads", self.source.label());

        // Prefer live catalog when the session is present; otherwise keep last
        // refreshed rows so a background download step cannot flash "Queue empty".
        let (total, pending, bytes) = self
            .session
            .as_ref()
            .and_then(|s| s.catalog().download_summary().ok())
            .unwrap_or_else(|| {
                let n = self.download_rows.len() as i64;
                let pend = self
                    .download_rows
                    .iter()
                    .filter(|r| {
                        matches!(r.status, DownloadStatus::Queued | DownloadStatus::Running)
                    })
                    .count() as i64;
                let prog = self.download_rows.iter().map(|r| r.progress).sum();
                (n, pend, prog)
            });
        let saved = self
            .session
            .as_ref()
            .and_then(|s| {
                s.catalog().list_media(None, 500).ok().map(|items| {
                    items
                        .iter()
                        .filter(|i| s.catalog().is_offline(i).unwrap_or(false))
                        .count()
                })
            })
            .unwrap_or(0);

        if self.download_rows.is_empty() && total == 0 {
            if !self.download_notice.is_empty() {
                ui.label(
                    RichText::new(&self.download_notice)
                        .size(13.0)
                        .color(color(theme::MUTED)),
                );
            }
            let body = if saved == 0 {
                "Open a photo or video in Library and choose Save offline.".into()
            } else {
                format!("{saved} saved offline on this PC. Open an item in Library to download another.")
            };
            if empty_block(
                ui,
                "No downloads in the queue",
                &body,
                &[("Browse library", Action::Browse)],
            )
            .is_some()
            {
                self.switch_destination(Destination::Library);
            }
            return;
        }

        let live = self.download_queue.running && pending > 0;
        let actions_enabled = total > 0;
        ui.horizontal_wrapped(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Download queue").size(16.0).strong());
                ui.label(
                    RichText::new(format!(
                        "{total} in queue · {saved} saved offline · {} transferred",
                        format_bytes(bytes)
                    ))
                    .size(13.0)
                    .color(color(theme::MUTED)),
                );
            });
            ui.add_space(12.0);
            ui.allocate_ui_with_layout(
                egui::vec2(242., TOUCH),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    let all_label = if live { "Pause all" } else { "Resume all" };
                    if ui
                        .add_enabled_ui(actions_enabled, |ui| {
                            accent_button(ui, all_label, Vec2::new(104.0, TOUCH))
                        })
                        .inner
                        .clicked()
                    {
                        if live {
                            self.pause_all_downloads();
                        } else {
                            self.resume_all_downloads();
                        }
                    }
                    if ui
                        .add_enabled(
                            actions_enabled,
                            egui::Button::new("Cancel queue")
                                .fill(Color32::TRANSPARENT)
                                .min_size(Vec2::new(96.0, TOUCH)),
                        )
                        .clicked()
                    {
                        self.cancel_all_downloads();
                    }
                },
            );
        });
        let notice = if !self.download_notice.is_empty() {
            self.download_notice.as_str()
        } else if live {
            "Downloads can resume after you pause or lock Gallery."
        } else {
            "Resume the queue to continue downloading."
        };
        ui.add_space(4.0);
        ui.label(RichText::new(notice).size(13.0).color(color(theme::MUTED)));
        ui.add_space(12.0);

        let rows = self.download_rows.clone();
        let transfer = self.download_queue.transfer().cloned();
        let mut action: Option<DlAction> = None;

        egui::ScrollArea::vertical().show(ui, |ui| {
            for row in &rows {
                let name = if row.name.is_empty() {
                    "Outside catalogue"
                } else {
                    row.name.as_str()
                };

                let current = row.status == DownloadStatus::Running && live;
                let label = if current {
                    "Downloading"
                } else {
                    match row.status {
                        DownloadStatus::Paused => "Paused",
                        DownloadStatus::Error => "Stopped",
                        DownloadStatus::Running => "Interrupted",
                        DownloadStatus::Queued => "Queued",
                    }
                };
                let pct = percent(row.progress, row.size);
                let mut detail = format!(
                    "{} / {}",
                    format_bytes(row.progress),
                    format_bytes(row.size)
                );
                if current {
                    if let Some(t) = &transfer {
                        if t.channel == row.channel && t.id == row.id {
                            let elapsed = t.started.elapsed().as_millis() as u64;
                            let speed = if elapsed > 0 {
                                ((t.bytes.saturating_sub(t.start_bytes)) as f64 * 1000.0
                                    / elapsed as f64) as u64
                            } else {
                                0
                            };
                            detail = format!(
                                "{detail} · {}/s · {}",
                                format_bytes(speed),
                                remaining_label(t.remaining_seconds())
                            );
                        }
                    }
                }
                let error_color = Color32::from_rgb(0xEA, 0xB4, 0xAC);
                let status_color = if row.status == DownloadStatus::Error {
                    error_color
                } else if current {
                    color(theme::ACCENT)
                } else {
                    color(theme::MUTED)
                };
                Frame::none()
                    .fill(color(theme::SURFACE_RAISED))
                    .stroke(Stroke::new(1.0_f32, color(theme::OUTLINE)))
                    .rounding(12.0)
                    .inner_margin(Margin::symmetric(16.0, 10.0))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        let wide = ui.available_width() >= 680.;
                        let info_width = if wide {
                            ui.available_width() - 305.
                        } else {
                            ui.available_width()
                        };
                        let mut layout = if wide {
                            egui::Layout::left_to_right(egui::Align::Center)
                        } else {
                            egui::Layout::top_down(egui::Align::Min)
                        };
                        layout.main_wrap = false;
                        ui.allocate_ui_with_layout(
                            egui::vec2(ui.available_width(), if wide { 62. } else { 116. }),
                            layout,
                            |ui| {
                                ui.allocate_ui_with_layout(
                                    egui::vec2(info_width, 62.),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.set_width(info_width);
                                        ui.horizontal(|ui| {
                                            let status = format!("{label} · {pct}%");
                                            let status_width = ui
                                                .painter()
                                                .layout_no_wrap(
                                                    status.clone(),
                                                    egui::FontId::proportional(13.0),
                                                    status_color,
                                                )
                                                .size()
                                                .x;
                                            let name_width = (ui.available_width()
                                                - status_width
                                                - ui.spacing().item_spacing.x)
                                                .max(1.0);
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(name_width, 22.0),
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(name)
                                                                .size(16.0)
                                                                .color(color(theme::TEXT)),
                                                        )
                                                        .truncate(),
                                                    )
                                                    .on_hover_text(name);
                                                },
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(status)
                                                            .size(13.0)
                                                            .color(status_color),
                                                    );
                                                },
                                            );
                                        });
                                        ui.add(
                                            egui::ProgressBar::new(pct as f32 / 100.0)
                                                .desired_width(ui.available_width())
                                                .desired_height(6.0)
                                                .fill(if row.status == DownloadStatus::Error {
                                                    error_color
                                                } else {
                                                    color(theme::ACCENT)
                                                })
                                                .animate(current),
                                        );
                                        ui.label(
                                            RichText::new(detail)
                                                .size(13.0)
                                                .color(color(theme::MUTED)),
                                        );
                                        if row.status == DownloadStatus::Error
                                            && !row.error.is_empty()
                                        {
                                            ui.label(
                                                RichText::new(download_error_label(&row.error))
                                                    .size(13.0)
                                                    .color(error_color),
                                            );
                                        }
                                    },
                                );
                                if wide {
                                    ui.add_space(10.);
                                }
                                ui.horizontal_wrapped(|ui| {
                                    let pausable = (row.status == DownloadStatus::Running
                                        || row.status == DownloadStatus::Queued)
                                        && live;
                                    let toggle = if pausable {
                                        "Pause"
                                    } else if row.status == DownloadStatus::Error {
                                        "Retry"
                                    } else {
                                        "Resume"
                                    };
                                    let control = |label, primary| {
                                        egui::Button::new(RichText::new(label).size(13.0).color(
                                            if primary {
                                                color(theme::ACCENT)
                                            } else {
                                                color(theme::MUTED)
                                            },
                                        ))
                                        .min_size(Vec2::splat(TOUCH))
                                        .fill(if primary {
                                            color(theme::SELECTED)
                                        } else {
                                            Color32::TRANSPARENT
                                        })
                                        .rounding(8.0)
                                    };
                                    if ui.add(control(toggle, true)).clicked() {
                                        action = Some(if pausable {
                                            DlAction::Pause(row.channel, row.id)
                                        } else {
                                            DlAction::Resume(row.channel, row.id)
                                        });
                                    }
                                    if ui.add(control("Download first", false)).clicked() {
                                        action = Some(DlAction::Prioritize(row.channel, row.id));
                                    }
                                    if ui.add(control("Cancel", false)).clicked() {
                                        action = Some(DlAction::Remove(row.channel, row.id));
                                    }
                                });
                            },
                        );
                    });
                ui.add_space(8.0);
            }
        });

        if let Some(act) = action {
            self.apply_download_action(act);
        }
    }

    fn library_page(&mut self, ui: &mut egui::Ui) {
        self.ensure_library_items();
        self.library_header(ui);
        if !self.toast.is_empty() {
            ui.add_space(8.);
            ui.horizontal(|ui| {
                if tool(ui, Icon::Close, "Dismiss", false, true).clicked() {
                    self.toast.clear();
                }
                ui.label(
                    RichText::new(&self.toast)
                        .size(13.)
                        .color(color(theme::MUTED)),
                );
            });
        }
        ui.add_space(12.);
        let view = self.viewports.view(self.source, Destination::Library);
        if self.library_items.is_empty() && view.search.trim().is_empty() && !view.videos_only {
            if self.session.is_none()
                && (self.connect_rx.is_some()
                    || self.media_jobs.thumb_busy()
                    || self.media_jobs.download_busy())
            {
                ui.centered_and_justified(|ui| {
                    ui.spinner();
                });
                return;
            }
            let action = if self.source.is_local() {
                empty_block(
                    ui,
                    "Your library is empty",
                    "Import photos and videos to keep encrypted copies on this PC.",
                    &[
                        ("Import files", Action::OpenImport),
                        ("View sources", Action::OpenSources),
                    ],
                )
            } else {
                empty_block(
                    ui,
                    "Bring your Tato library here",
                    "Open the Tato connector to browse photos and videos from your channels.",
                    &[
                        ("Connect Tato", Action::ConnectTato),
                        ("On this device", Action::SelectLocal),
                    ],
                )
            };
            if let Some(action) = action {
                self.run_action(action);
            }
        } else {
            self.library_grid(ui);
        }
    }

    fn library_grid(&mut self, ui: &mut egui::Ui) {
        let view = self.viewports.view(self.source, Destination::Library);
        let query = view.search.trim().to_lowercase();
        let visible: Vec<_> = self
            .library_items
            .iter()
            .filter(|item| matches_filter(item, &query, view.videos_only))
            .collect();
        if visible.is_empty() {
            if empty_block(
                ui,
                "No matches",
                "Try another name or remove the current filters.",
                &[("Clear filters", Action::ClearSearch)],
            )
            .is_some()
            {
                self.run_action(Action::ClearSearch);
            }
            return;
        }
        let mut open = None;
        let mut next_thumb = None;
        let gap = 6.;
        let output = egui::ScrollArea::vertical()
            .id_salt(("library-grid", self.source.key()))
            .vertical_scroll_offset(view.scroll_offset)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let width = ui.available_width().floor();
                let cols = ((width + gap) / 164.).floor().max(2.) as usize;
                let side = (width - gap * (cols - 1) as f32) / cols as f32;
                ui.spacing_mut().item_spacing = Vec2::splat(gap);
                for row in visible.chunks(cols) {
                    ui.horizontal(|ui| {
                        for item in row {
                            let (rect, response) =
                                ui.allocate_exact_size(Vec2::splat(side), Sense::click());
                            if !ui.is_rect_visible(rect) {
                                continue;
                            }
                            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                            response.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::WidgetType::Button,
                                    true,
                                    &item.name,
                                )
                            });
                            let key = item.cache_key();
                            if next_thumb.is_none()
                                && !self.thumb_miss.contains_key(&key)
                                && !self.thumb_textures.contains_key(&key)
                            {
                                next_thumb = Some((*item).clone());
                            }
                            let p = ui.painter();
                            p.rect_filled(rect, 8., color(theme::SURFACE_RAISED));
                            if let Some(tex) = self.thumb_textures.get(&key) {
                                let uv = cover_uv(tex.size_vec2());
                                egui::Image::new((tex.id(), rect.size()))
                                    .uv(uv)
                                    .rounding(8.)
                                    .paint_at(ui, rect);
                            } else {
                                draw(
                                    p,
                                    if item.is_video() {
                                        Icon::Play
                                    } else {
                                        Icon::Photos
                                    },
                                    rect.center(),
                                    32.,
                                    color(theme::MUTED),
                                );
                                if self.thumb_miss.contains_key(&key) {
                                    p.text(
                                        rect.center() + egui::vec2(0., 28.),
                                        egui::Align2::CENTER_CENTER,
                                        "No preview",
                                        egui::FontId::proportional(12.),
                                        color(theme::MUTED),
                                    );
                                }
                            }
                            if item.is_video() {
                                let time = if item.duration > 0 {
                                    format_timestamp_ms(item.duration as u64 * 1000)
                                } else {
                                    String::new()
                                };
                                let text = p.layout_no_wrap(
                                    time,
                                    egui::FontId::proportional(12.),
                                    Color32::WHITE,
                                );
                                let badge = egui::Rect::from_min_size(
                                    rect.min + Vec2::splat(8.),
                                    egui::vec2(
                                        if text.text().is_empty() {
                                            24.
                                        } else {
                                            28. + text.size().x
                                        },
                                        24.,
                                    ),
                                );
                                p.rect_filled(badge, 12., Color32::from_black_alpha(185));
                                draw(
                                    p,
                                    Icon::Play,
                                    badge.left_center() + egui::vec2(12., 0.),
                                    13.,
                                    Color32::WHITE,
                                );
                                p.galley(
                                    badge.left_center() + egui::vec2(21., -text.size().y / 2.),
                                    text,
                                    Color32::WHITE,
                                );
                            }
                            let hover = response.hovered() || response.has_focus();
                            if hover || !self.thumb_textures.contains_key(&key) {
                                let label = egui::Rect::from_min_max(
                                    rect.left_bottom() + egui::vec2(0., -32.),
                                    rect.max,
                                );
                                p.rect_filled(
                                    label,
                                    egui::Rounding {
                                        sw: 8.,
                                        se: 8.,
                                        ..Default::default()
                                    },
                                    Color32::from_black_alpha(185),
                                );
                                p.text(
                                    label.left_center() + egui::vec2(10., 0.),
                                    egui::Align2::LEFT_CENTER,
                                    truncate(&item.name, ((side - 28.) / 9.) as usize),
                                    egui::FontId::proportional(13.),
                                    color(theme::TEXT),
                                );
                            }
                            if hover {
                                p.rect_stroke(
                                    rect.shrink(1.),
                                    8.,
                                    Stroke::new(2.0_f32, color(theme::ACCENT)),
                                );
                            }
                            if response.clicked() {
                                open = Some((*item).clone());
                            }
                            response.on_hover_text(format!(
                                "{} · {}",
                                item.name,
                                format_bytes(item.size)
                            ));
                        }
                    });
                }
            });
        self.viewports
            .view_mut(self.source, Destination::Library)
            .scroll_offset = output.state.offset.y;
        if let Some(item) = open {
            self.open_viewer(ui.ctx(), item);
        } else {
            self.prefetch_one_thumb(next_thumb);
        }
    }

    fn library_header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.set_height(TOUCH);
            ui.label(RichText::new("Library").size(24.).color(color(theme::TEXT)));
            if !self.library_items.is_empty() && ui.available_width() > 430. {
                let view = self.viewports.view(self.source, Destination::Library);
                let query = view.search.trim().to_lowercase();
                let n = self
                    .library_items
                    .iter()
                    .filter(|item| matches_filter(item, &query, view.videos_only))
                    .count();
                ui.label(
                    RichText::new(if n == 1 {
                        "1 item".into()
                    } else {
                        format!("{n} items")
                    })
                    .size(14.)
                    .color(color(theme::MUTED)),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if tool(ui, Icon::Down, self.source.label(), true, false).clicked() {
                    self.overlay = Overlay::SourcePicker;
                }
                if self.source == SourceKind::Tato
                    && tool(
                        ui,
                        Icon::Restart,
                        if self.connect_rx.is_some() {
                            "Updating…"
                        } else {
                            "Update"
                        },
                        self.connect_rx.is_some(),
                        ui.available_width() < 320.,
                    )
                    .clicked()
                    && self.connect_rx.is_none()
                {
                    self.connect_tato();
                }
                if self.source.is_local()
                    && self.media_count > 0
                    && tool(
                        ui,
                        Icon::Add,
                        "Import files",
                        false,
                        ui.available_width() < 290.,
                    )
                    .clicked()
                {
                    self.overlay = Overlay::Import;
                }
            });
        });
        ui.add_space(8.);
        let view = self.viewports.view_mut(self.source, Destination::Library);
        ui.horizontal(|ui| {
            let label = if view.videos_only {
                "Videos"
            } else {
                "Filters"
            };
            let text = ui.painter().layout_no_wrap(
                label.into(),
                egui::FontId::proportional(15.),
                color(theme::TEXT),
            );
            let width = ui.available_width() - text.size().x - 58. - ui.spacing().item_spacing.x;
            let (r, _) = ui.allocate_exact_size(egui::vec2(width, TOUCH), Sense::hover());
            ui.painter()
                .rect_filled(r, 14., color(theme::SURFACE_RAISED));
            draw(
                ui.painter(),
                Icon::Search,
                r.left_center() + egui::vec2(24., 0.),
                20.,
                color(theme::MUTED),
            );
            let field = r.shrink2(egui::vec2(46., 0.));
            let mut editor = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(field)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            let resp = editor.add_sized(
                field.size(),
                TextEdit::singleline(&mut view.search)
                    .frame(false)
                    .vertical_align(egui::Align::Center)
                    .hint_text(RichText::new("Search by name").color(color(theme::MUTED))),
            );
            if resp.has_focus() {
                ui.painter()
                    .rect_stroke(r, 14., Stroke::new(1.0_f32, color(theme::ACCENT)));
            }
            if resp.changed() {
                view.scroll_offset = 0.;
            }
            if !view.search.is_empty() {
                let clear = egui::Rect::from_min_size(
                    r.right_top() - egui::vec2(48., 0.),
                    Vec2::splat(48.),
                );
                draw(
                    ui.painter(),
                    Icon::Close,
                    clear.center(),
                    17.,
                    color(theme::MUTED),
                );
                if ui
                    .interact(clear, ui.id().with("clear"), Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Clear search")
                    .clicked()
                {
                    view.search.clear();
                    view.scroll_offset = 0.;
                }
            }
            if tool(ui, Icon::Tune, label, view.videos_only, false).clicked() {
                self.overlay = Overlay::Filters;
            }
        });
    }

    fn sources_page(&mut self, ui: &mut egui::Ui) {
        self.directory_header(ui, "Sources", "Choose where to browse photos and videos.");
        egui::ScrollArea::vertical().show(ui, |ui| {
            self.source_rows(ui);
            ui.add_space(20.);
            ui.label(
                RichText::new("Tato connection")
                    .size(16.)
                    .color(color(theme::TEXT)),
            );
            ui.label(
                RichText::new(
                    "Connect starts gallery-connector next to gallery if needed (default IPC + auto secret). Or keep your own connector running.",
                )
                .size(13.)
                .color(color(theme::MUTED)),
            );
            ui.add_space(8.);
            if self.connect_rx.is_some() {
                ui.spinner();
            } else if accent_button(ui, "Connect Tato", egui::vec2(150., TOUCH)).clicked() {
                self.connect_tato();
            }
            if !self.toast.is_empty() {
                ui.label(RichText::new(&self.toast).color(color(theme::MUTED)));
            }
        });
    }

    fn source_rows(&mut self, ui: &mut egui::Ui) {
        for kind in SourceKind::ALL {
            let selected = self.source == kind;
            let (icon, detail) = match kind {
                SourceKind::Tato => (Icon::Chat, "Photos and videos from your channels"),
                SourceKind::Local => (Icon::Computer, "Encrypted files imported on this PC"),
                SourceKind::Telegram => (Icon::Layers, "Not available yet"),
            };
            let enabled = kind != SourceKind::Telegram;
            let (r, res) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), 74.),
                if enabled {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            res.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::SelectableLabel,
                    enabled,
                    selected,
                    kind.label(),
                )
            });
            let p = ui.painter();
            p.rect_filled(
                r,
                14.,
                color(if selected || (enabled && res.hovered()) {
                    theme::SELECTED
                } else {
                    theme::SURFACE_RAISED
                }),
            );
            if res.has_focus() {
                p.rect_stroke(r, 14., Stroke::new(1.0_f32, color(theme::ACCENT)));
            }
            let c = r.left_center();
            let ink = color(if enabled { theme::ACCENT } else { theme::MUTED });
            draw(p, icon, c + egui::vec2(32., 0.), 24., ink);
            p.text(
                c + egui::vec2(62., -11.),
                egui::Align2::LEFT_CENTER,
                kind.label(),
                egui::FontId::proportional(16.),
                if enabled { color(theme::TEXT) } else { ink },
            );
            p.text(
                c + egui::vec2(62., 12.),
                egui::Align2::LEFT_CENTER,
                detail,
                egui::FontId::proportional(13.),
                color(theme::MUTED),
            );
            if enabled {
                draw(
                    p,
                    if selected { Icon::Check } else { Icon::Next },
                    r.right_center() - egui::vec2(28., 0.),
                    20.,
                    ink,
                );
                if res
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    self.select_source(kind);
                    self.overlay = Overlay::None;
                    self.destination = Destination::Library;
                    self.toast.clear();
                }
            }
        }
    }

    fn viewer_panel(&mut self, ui: &mut egui::Ui) {
        let Some(item) = self.viewer_item.clone() else {
            self.close_viewer();
            return;
        };
        let is_video = item.is_video();
        let mut back = ui.input(|i| i.key_pressed(egui::Key::Escape));
        ui.horizontal(|ui| {
            back |= tool(ui, Icon::Back, "Back", false, true).clicked();
            let narrow = ui.available_width() < 540.;
            let width = (ui.available_width() - if narrow { 62. } else { 175. }).max(64.);
            ui.allocate_ui_with_layout(
                egui::vec2(width, TOUCH),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.spacing_mut().item_spacing.y = 1.;
                    ui.add(
                        egui::Label::new(
                            RichText::new(&item.name)
                                .size(22.)
                                .color(color(theme::TEXT)),
                        )
                        .truncate(),
                    )
                    .on_hover_text(&item.name);
                    let detail = format!(
                        "{}  ·  {}  ·  {}",
                        self.source.label(),
                        item.mime
                            .split('/')
                            .next_back()
                            .unwrap_or("")
                            .to_uppercase(),
                        format_bytes(item.size)
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(detail).size(13.).color(color(theme::MUTED)),
                        )
                        .truncate(),
                    );
                },
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if tool(ui, Icon::Download, "Save offline", true, narrow).clicked() {
                    self.enqueue_offline(item.clone());
                }
            });
        });
        if back {
            self.close_viewer();
            return;
        }
        if !self.toast.is_empty() {
            ui.label(
                RichText::new(&self.toast)
                    .size(13.)
                    .color(color(theme::MUTED)),
            );
        }
        let h = (ui.available_height() - if is_video { 62. } else { 0. }).max(1.);
        let (stage, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), h), Sense::hover());
        if let Some(tex) = &self.viewer_texture {
            let size = tex.size_vec2();
            let scale = (stage.width() / size.x)
                .min(stage.height() / size.y)
                .min(4.);
            let show = egui::Rect::from_center_size(stage.center(), size * scale);
            egui::Image::new((tex.id(), show.size())).paint_at(ui, show);
        }
        // Android Lite: small center spinner until first frame — no stall label.
        // Keep error / waiting copy; suppress empty / opening / playing chatter.
        if self.viewer_texture.is_none() {
            let note = self.viewer_note.as_str();
            let show_error = note.starts_with("Playback failed")
                || note == WAIT_FOR_MEDIA
                || note == "Vault locked.";
            if show_error {
                let text = ui.painter().layout(
                    note.into(),
                    egui::FontId::proportional(15.),
                    color(theme::TEXT),
                    stage.width().min(520.) - 24.,
                );
                let rect = egui::Rect::from_center_size(stage.center(), text.size());
                ui.painter()
                    .rect_filled(rect.expand(12.), 12., color(theme::SURFACE_RAISED));
                ui.painter().galley(rect.min, text, color(theme::TEXT));
            } else {
                let spinner_r =
                    egui::Rect::from_center_size(stage.center(), egui::vec2(28., 28.));
                ui.put(spinner_r, egui::Spinner::new());
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(50));
            }
        } else if self.viewer_note.starts_with("Playback failed") {
            let text = ui.painter().layout(
                self.viewer_note.clone(),
                egui::FontId::proportional(15.),
                color(theme::TEXT),
                stage.width().min(520.) - 24.,
            );
            let rect = egui::Rect::from_center_size(stage.center(), text.size());
            ui.painter()
                .rect_filled(rect.expand(12.), 12., color(theme::SURFACE_RAISED));
            ui.painter().galley(rect.min, text, color(theme::TEXT));
        }
        if is_video {
            ui.horizontal(|ui| {
                let (icon, label) = if self.video_playing {
                    (Icon::Pause, "Pause")
                } else {
                    (Icon::Play, "Play")
                };
                if tool(ui, icon, label, true, true).clicked() {
                    if self.video_playing {
                        self.pause_video();
                    } else {
                        self.play_video();
                    }
                }
                if tool(ui, Icon::Restart, "Restart", false, true).clicked() {
                    self.request_video_seek_ms(0);
                }
                ui.label(
                    RichText::new(format_timestamp_ms(self.video_pts_ms))
                        .monospace()
                        .size(14.),
                );
                let duration = self.video_duration_ms.max(1) as f32;
                let mut value = (self.video_pts_ms as f32 / duration).clamp(0., 1.);
                let duration_text = format_timestamp_ms(self.video_duration_ms);
                let label_width = ui
                    .painter()
                    .layout_no_wrap(
                        duration_text.clone(),
                        egui::FontId::monospace(14.),
                        color(theme::MUTED),
                    )
                    .size()
                    .x;
                ui.spacing_mut().slider_width = (ui.available_width() - label_width - 10.).max(80.);
                let scrub = ui.add(
                    egui::Slider::new(&mut value, 0.0..=1.0)
                        .show_value(false)
                        .trailing_fill(true),
                );
                if scrub.drag_stopped() || (scrub.changed() && !scrub.dragged()) {
                    self.request_video_seek_ms((value * duration) as u64);
                }
                ui.label(
                    RichText::new(duration_text)
                        .monospace()
                        .size(14.)
                        .color(color(theme::MUTED)),
                );
            });
        }
    }

    fn source_picker(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if tool(ui, Icon::Back, "Back", false, true).clicked() {
                self.overlay = Overlay::None;
            }
            ui.label(
                RichText::new("Choose a source")
                    .size(24.)
                    .color(color(theme::TEXT)),
            );
        });
        ui.add_space(16.);
        self.source_rows(ui);
    }

    fn filters_panel(&mut self, ui: &mut egui::Ui) {
        self.directory_header(ui, "Filters", self.source.label());
        let view = self.viewports.view_mut(self.source, Destination::Library);
        ui.label(RichText::new("Media type").size(16.));
        ui.add_space(8.);
        ui.horizontal(|ui| {
            for (value, label) in [(false, "All media"), (true, "Videos only")] {
                let selected = view.videos_only == value;
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(label).size(15.).color(color(if selected {
                                theme::ACCENT
                            } else {
                                theme::TEXT
                            })),
                        )
                        .selected(selected)
                        .fill(color(if selected {
                            theme::SELECTED
                        } else {
                            theme::SURFACE_RAISED
                        }))
                        .min_size(egui::vec2(124., TOUCH))
                        .rounding(18.),
                    )
                    .clicked()
                {
                    view.videos_only = value;
                    view.scroll_offset = 0.;
                }
            }
        });
        ui.add_space(22.);
        if accent_button(ui, "Done", egui::vec2(120., TOUCH)).clicked() {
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
            RichText::new("Gallery encrypts a copy on this PC and leaves the original in place.")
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
        self.library_items.clear();
        self.thumb_textures.clear();
        self.thumb_miss.clear();
        self.refresh_counts();
        self.toast.clear();
    }

    fn ensure_library_items(&mut self) {
        if !self.library_items.is_empty()
            || self.media_count == 0
            || self.source == SourceKind::Telegram
        {
            return;
        }
        let Some(session) = self.session.as_ref() else {
            return;
        };
        // Tato rows live under remote channels; local imports use channel 1.
        let items =         if self.source.is_local() {
            session
                .catalog()
                .list_media(Some(1), 5_000)
                .unwrap_or_default()
        } else {
            session
                .catalog()
                .list_media(None, 5_000)
                .unwrap_or_default()
                .into_iter()
                .filter(|m| {
                    // Exclude the local import channel when browsing Tato/Telegram.
                    m.channel != 1 || self.source.is_local()
                })
                .filter(|m| m.is_image() || m.is_video())
                .collect()
        };

        self.library_items = items;
    }

    fn prefetch_one_thumb(&mut self, visible: Option<MediaItem>) {
        if self.media_jobs.thumb_busy() || self.session.is_none() {
            return;
        }
        // Don't steal the session while Connect / viewer / download worker holds it.
        if self.connect_rx.is_some()
            || self.media_jobs.viewer_busy()
            || self.media_jobs.download_busy()
        {
            return;
        }
        let Some(item) = visible.or_else(|| {
            self.library_items
                .iter()
                .find(|i| {
                    let k = i.cache_key();
                    !self.thumb_textures.contains_key(&k) && !self.thumb_miss.contains_key(&k)
                })
                .cloned()
        }) else {
            return;
        };
        let Some(session) = self.session.take() else {
            return;
        };
        let cache = std::mem::take(&mut self.media_cache);
        self.media_jobs.start_thumb(session, cache, item);
    }

    fn connect_tato(&mut self) {
        if self.connect_rx.is_some() {
            self.toast = "Connect already in progress…".into();
            return;
        }
        let worker_busy = self.media_jobs.viewer_busy()
            || self.media_jobs.thumb_busy()
            || self.media_jobs.download_busy();
        match sync_start(self.unlocked, self.session.is_some(), worker_busy) {
            SyncStart::NeedsUnlock => {
                self.sync_after_idle = false;
                self.toast = "Unlock the vault first.".into();
                return;
            }
            SyncStart::QueueUntilIdle => {
                // #19 soft-cancel still holds the key after Back. The library
                // stays visible; do not call that a lock. Start sync on reclaim.
                if !self.sync_after_idle {
                    self.toast =
                        "Update queued — it will run when the viewer returns the vault.".into();
                }
                self.sync_after_idle = true;
                return;
            }
            SyncStart::Ready => {
                self.sync_after_idle = false;
            }
        }
        self.spawn_tato_sync();
    }

    fn maybe_start_queued_sync(&mut self) {
        if self.sync_after_idle && self.connect_rx.is_none() {
            self.connect_tato();
        }
    }

    fn spawn_tato_sync(&mut self) {
        let Some(session) = self.session.take() else {
            self.sync_after_idle = true;
            self.toast = "Update queued — it will run when the viewer returns the vault.".into();
            return;
        };
        let mut media_cache = std::mem::take(&mut self.media_cache);
        let (tx, rx) = mpsc::channel();
        self.connect_rx = Some(rx);
        self.toast = "Syncing Tato catalogue…".into();
        let connector = Arc::clone(&self.connector);

        thread::spawn(move || {
            let ensure = match connector.lock() {
                Ok(mut supervisor) => supervisor.ensure_connector(),
                Err(_) => Err("connector supervisor lock poisoned".into()),
            };
            let outcome = match ensure {
                Err(e) => ConnectOutcome {
                    session,
                    media_cache,
                    result: Err(e),
                },
                Ok(()) => match IpcRemote::connect_from_env() {
                    Ok(mut remote) => {
                        let account = remote.account().to_string();
                        // All dialogs/channels; page until Android Lite checkpoint.
                        match remote.sync_catalog(&session, &mut media_cache) {
                            Ok((channels, media)) => {
                                let _ = session
                                    .catalog()
                                    .set_setting("active_source", SourceKind::Tato.key());
                                ConnectOutcome {
                                    session,
                                    media_cache,
                                    result: Ok((account, channels, media)),
                                }
                            }
                            Err(e) => ConnectOutcome {
                                session,
                                media_cache,
                                result: Err(format!("Sync failed: {e}")),
                            },
                        }
                    }
                    Err(e) => ConnectOutcome {
                        session,
                        media_cache,
                        result: Err(format!(
                            "Could not reach gallery-connector after spawn/reuse. {e}"
                        )),
                    },
                },
            };
            let _ = tx.send(outcome);
        });
    }

    fn poll_connect_job(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.connect_rx.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(outcome) => {
                self.connect_rx = None;
                self.media_cache = outcome.media_cache;
                match outcome.result {
                    Ok((_account, channels, media)) => {
                        self.session = Some(outcome.session);
                        self.source = SourceKind::Tato;
                        self.library_items.clear();
                        self.thumb_textures.clear();
                        self.thumb_miss.clear();
                        self.refresh_counts();
                        self.destination = Destination::Library;
                        self.overlay = Overlay::None;
                        self.toast = format!(
                            "Synced {media} photos/videos across {channels} channels."
                        );
                    }
                    Err(e) => {
                        self.session = Some(outcome.session);
                        self.toast = e;
                    }
                }
                ctx.request_repaint();
            }
            Err(mpsc::TryRecvError::Empty) => {
                // Keep animating so the UI stays responsive while IPC syncs.
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.connect_rx = None;
                self.toast = "Connect job ended unexpectedly.".into();
            }
        }
    }

    fn open_viewer(&mut self, ctx: &egui::Context, item: MediaItem) {
        let _ = ctx;
        // Soft-cancel so an in-flight viewer returns the session; do not drop rx.
        self.media_jobs.cancel_viewer();
        self.toast.clear();
        self.viewer_item = Some(item.clone());
        self.viewer_texture = None;
        self.video_pts_ms = 0;
        self.video_duration_ms = u64::from(item.duration).saturating_mul(1000);
        // Videos autoplay in the same prepare→decode job (no separate Play wait).
        self.video_playing = item.is_video();
        self.video_buffered = 0;
        // Videos: spinner-only until first frame (Android Lite). Images keep a short note.
        self.viewer_note = if item.is_video() {
            String::new()
        } else {
            "Opening image…".into()
        };
        self.overlay = Overlay::Viewer;

        // Real session lock clears `unlocked`. A missing session while still
        // unlocked means Connect / thumb / download / viewer still holds the
        // key (common after leaving a playing video) — wait and retry.
        if !self.unlocked {
            self.viewer_note = "Vault locked.".into();
            return;
        }
        if self.connect_rx.is_some()
            || self.media_jobs.download_busy()
            || self.media_jobs.thumb_busy()
            || self.media_jobs.viewer_busy()
            || self.session.is_none()
        {
            self.viewer_note = WAIT_FOR_MEDIA.into();
            return;
        }

        let Some(session) = self.session.take() else {
            self.viewer_note = WAIT_FOR_MEDIA.into();
            return;
        };
        let cache = std::mem::take(&mut self.media_cache);
        self.viewer_generation = self.media_jobs.open_viewer(session, cache, item);
    }

    fn request_video_seek_ms(&mut self, target_ms: u64) {
        let Some(item) = self.viewer_item.clone() else {
            return;
        };
        if !item.is_video() {
            return;
        }
        self.video_playing = false;
        self.video_pts_ms = target_ms;
        if self.session.is_none()
            || self.media_jobs.viewer_busy()
            || self.media_jobs.download_busy()
            || self.media_jobs.thumb_busy()
            || self.connect_rx.is_some()
        {
            self.viewer_note = "Seek queued when the media worker is free…".into();
            return;
        }
        let Some(session) = self.session.take() else {
            return;
        };
        let cache = std::mem::take(&mut self.media_cache);
        self.viewer_note = format!("Seeking to {}…", format_timestamp_ms(target_ms));
        self.viewer_generation =
            start_video_seek(&mut self.media_jobs, session, cache, item, target_ms);
    }

    fn play_video(&mut self) {
        let Some(item) = self.viewer_item.clone() else {
            return;
        };
        if !item.is_video() {
            return;
        }
        if self.session.is_none()
            || self.media_jobs.viewer_busy()
            || self.media_jobs.download_busy()
            || self.media_jobs.thumb_busy()
            || self.connect_rx.is_some()
        {
            self.viewer_note = "Play waits for the media worker…".into();
            return;
        }
        let Some(session) = self.session.take() else {
            return;
        };
        let cache = std::mem::take(&mut self.media_cache);
        self.video_playing = true;
        self.viewer_note = "Playing…".into();
        // At/near EOS, restart from 0 (Play after natural end must not no-op).
        let mut from = self.video_pts_ms;
        if self.video_duration_ms > 0 && from + 250 >= self.video_duration_ms {
            from = 0;
            self.video_pts_ms = 0;
        }
        self.viewer_generation = start_video_play(&mut self.media_jobs, session, cache, item, from);
    }

    fn pause_video(&mut self) {
        self.video_playing = false;
        self.media_jobs.signal_viewer_cancel();
        self.viewer_note = "Paused.".into();
    }

    fn close_viewer(&mut self) {
        self.media_jobs.cancel_viewer();
        self.overlay = Overlay::None;
        self.viewer_item = None;
        self.viewer_texture = None;
        self.viewer_note.clear();
        self.video_pts_ms = 0;
        self.video_duration_ms = 0;
        self.video_playing = false;
        self.video_buffered = 0;
        // The grid reads its per-source scroll offset when the viewer closes.
    }

    fn poll_media_jobs(&mut self, ctx: &egui::Context) {
        if let Some(out) = self.media_jobs.poll_thumb() {
            self.session = Some(out.session);
            self.media_cache = out.media_cache;
            match out.image {
                Some(img) => {
                    if let Some(tex) =
                        texture_from_rgba(ctx, &format!("thumb-{}", out.cache_key), &img)
                    {
                        self.thumb_textures.insert(out.cache_key, tex);
                    } else {
                        self.thumb_miss.insert(out.cache_key, ());
                    }
                }
                None => {
                    self.thumb_miss.insert(out.cache_key.clone(), ());
                    let img = ColorImage::new([1, 1], color(theme::SURFACE_RAISED));
                    let tex = ctx.load_texture(
                        format!("thumb-miss-{}", out.cache_key),
                        img,
                        TextureOptions::LINEAR,
                    );
                    self.thumb_textures.insert(out.cache_key, tex);
                }
            }
            ctx.request_repaint();
        }

        while let Some(out) = self.media_jobs.poll_viewer() {
            match out {
                ViewerOutcome::VideoProgress {
                    generation,
                    note,
                    buffered_chunks,
                    pts_ms,
                    duration_ms,
                } => {
                    if generation == self.viewer_generation
                        || generation + 1 == self.viewer_generation
                    {
                        self.viewer_note = note;
                        self.video_buffered = buffered_chunks;
                        self.video_pts_ms = pts_ms;
                        if duration_ms > 0 {
                            self.video_duration_ms = duration_ms;
                        }
                        ctx.request_repaint();
                    }
                }
                ViewerOutcome::VideoFrame {
                    generation,
                    image,
                    pts_ms,
                    duration_ms,
                    buffered_chunks,
                } => {
                    if generation == self.viewer_generation
                        || generation + 1 == self.viewer_generation
                    {
                        if let Some(tex) = texture_from_rgba(ctx, "viewer-frame", &image) {
                            self.viewer_texture = Some(tex);
                        }
                        self.video_pts_ms = pts_ms;
                        if duration_ms > 0 {
                            self.video_duration_ms = duration_ms;
                        }
                        if buffered_chunks > 0 {
                            self.video_buffered = buffered_chunks;
                        }
                        ctx.request_repaint();
                    }
                }
                ViewerOutcome::Done {
                    generation,
                    session,
                    media_cache,
                    result,
                } => {
                    // Always reclaim the vault key first — even after Back/leave.
                    self.session = Some(session);
                    self.media_cache = media_cache;
                    if generation != self.viewer_generation
                        || !matches!(self.overlay, Overlay::Viewer)
                    {
                        continue;
                    }
                    match result {
                        ViewerResult::Image(img) => {
                            if let Some(tex) = texture_from_rgba(ctx, "viewer", &img) {
                                self.viewer_texture = Some(tex);
                                self.viewer_note.clear();
                            } else {
                                self.viewer_note =
                                    "Image decoded but texture upload failed.".into();
                            }
                        }
                        ViewerResult::Video {
                            frame,
                            pts_ms,
                            duration_ms,
                            note,
                            buffered_chunks,
                        } => {
                            self.video_buffered = buffered_chunks;
                            self.video_pts_ms = pts_ms;
                            if duration_ms > 0 {
                                self.video_duration_ms = duration_ms;
                            }
                            self.viewer_note = note;
                            self.video_playing = false;
                            if let Some(img) = frame {
                                if let Some(tex) = texture_from_rgba(ctx, "viewer-frame", &img) {
                                    self.viewer_texture = Some(tex);
                                }
                            }
                        }
                        ViewerResult::Failed(e) => {
                            self.video_playing = false;
                            if e != "cancelled" {
                                self.viewer_note = format!("Playback failed: {e}");
                            }
                        }
                    }
                    ctx.request_repaint();
                }
            }
        }

        if let Some(out) = self.media_jobs.poll_download() {
            self.session = Some(out.session);
            self.media_cache = out.media_cache;
            self.download_queue = out.queue;
            match out.step {
                Ok(StepOutcome::Idle) => {
                    self.refresh_counts();
                    self.refresh_download_rows();
                    if self.download_count == 0 {
                        self.download_notice.clear();
                    }
                }
                Ok(StepOutcome::Progress) | Ok(StepOutcome::Continue) => {
                    self.refresh_counts();
                    self.refresh_download_rows();
                    ctx.request_repaint();
                }
                Err(e) => {
                    self.download_notice = format!("Download error: {e}");
                    self.download_queue.running = false;
                    self.refresh_download_rows();
                }
            }
        }

        // Retry deferred viewer open once the session is free. Also recover the
        // old mis-label that showed "Vault locked." when the key was only lent
        // to a background worker (fixed in open_viewer; retry heals stuck UIs).
        if matches!(self.overlay, Overlay::Viewer)
            && self.unlocked
            && self.viewer_item.is_some()
            && self.session.is_some()
            && !self.media_jobs.viewer_busy()
            && !self.media_jobs.thumb_busy()
            && !self.media_jobs.download_busy()
            && self.connect_rx.is_none()
            && self.viewer_texture.is_none()
            && (self.viewer_note == WAIT_FOR_MEDIA || self.viewer_note == "Vault locked.")
        {
            if let Some(item) = self.viewer_item.clone() {
                self.open_viewer(ctx, item);
            }
        }

        if self.media_jobs.thumb_busy()
            || self.media_jobs.viewer_busy()
            || self.media_jobs.download_busy()
            || self.connect_rx.is_some()
            || self.sync_after_idle
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        self.maybe_start_queued_sync();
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
        self.connect_rx = None;
        self.session = None;
        self.unlocked = false;
        self.channel_count = 0;
        self.media_count = 0;
        self.download_count = 0;
        self.favorite_count = 0;
        self.pin.clear();
        self.passphrase.clear();
        self.passphrase_confirm.clear();
        self.settings_phrase.clear();
        self.settings_phrase_confirm.clear();
        self.toast.clear();
        self.download_notice.clear();
        self.download_rows.clear();
        self.download_queue = DownloadQueue::new();
        self.overlay = Overlay::None;
        self.library_items.clear();
        self.thumb_textures.clear();
        self.thumb_miss.clear();
        self.media_cache.clear_memory();
        // Discard without reclaim — the vault key is cleared with this lock.
        self.media_jobs.discard_viewer();
        self.media_jobs = MediaJobs::new();
        self.viewer_item = None;
        self.viewer_texture = None;
        self.viewer_note.clear();
        self.video_pts_ms = 0;
        self.video_duration_ms = 0;
        self.video_playing = false;
        self.video_buffered = 0;
        self.sync_after_idle = false;
        let strict = VaultSession::strict_enabled(&self.vault_root);
        self.status = if strict {
            "Vault locked. Enter strict passphrase to unlock. There is no recovery.".into()
        } else {
            "Vault locked. Enter PIN to unlock.".into()
        };
        self.screen = Screen::Unlock;
    }

    fn settings_panel(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new("Settings")
                .size(24.0)
                .color(color(theme::TEXT)),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new("Privacy and security")
                .size(14.0)
                .color(color(theme::ACCENT)),
        );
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

        ui.label(
            RichText::new("Session lock")
                .size(16.0)
                .color(color(theme::TEXT)),
        );
        ui.add_space(6.0);
        ui.checkbox(
            &mut self.lock_prefs.lock_on_minimize,
            RichText::new("Lock when minimized (clears vault key from RAM)")
                .size(14.0)
                .color(color(theme::TEXT)),
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Idle lock (minutes, 0 = off)")
                    .size(14.0)
                    .color(color(theme::TEXT)),
            );
            ui.add(
                TextEdit::singleline(&mut self.idle_mins_buf)
                    .desired_width(48.0)
                    .hint_text("5"),
            );
        });
        ui.add_space(8.0);
        if accent_button(ui, "Save lock options", Vec2::new(180.0, TOUCH - 8.0)).clicked() {
            let mins: u64 = self.idle_mins_buf.trim().parse().unwrap_or(0);
            self.lock_prefs.idle_lock_secs = mins.saturating_mul(60);
            self.idle_mins_buf = idle_mins_string(self.lock_prefs.idle_lock_secs);
            match self.lock_prefs.save(&self.vault_root) {
                Ok(()) => {
                    self.toast = "Lock options saved.".into();
                    self.last_activity = Instant::now();
                }
                Err(e) => self.toast = format!("Could not save lock options: {e}"),
            }
        }

        ui.add_space(24.0);
        ui.label(
            RichText::new("Strict mode")
                .size(16.0)
                .color(color(theme::TEXT)),
        );
        ui.add_space(4.0);
        let strict = self
            .session
            .as_ref()
            .map(|s| s.is_strict())
            .unwrap_or_else(|| VaultSession::strict_enabled(&self.vault_root));
        if strict {
            ui.label(
                RichText::new(
                    "Enabled · unlock requires your passphrase. There is no recovery if forgotten.",
                )
                .size(13.0)
                .color(color(theme::MUTED)),
            );
            ui.add_space(8.0);
            ui.add(
                TextEdit::singleline(&mut self.settings_phrase)
                    .password(true)
                    .desired_width(320.0)
                    .hint_text("Confirm passphrase to disable"),
            );
            ui.add_space(8.0);
            if quiet_button(ui, "Disable strict mode").clicked() {
                if let Some(session) = self.session.as_ref() {
                    match session.disable_strict(self.settings_phrase.as_bytes()) {
                        Ok(()) => {
                            self.settings_phrase.clear();
                            self.toast = "Strict mode disabled. PIN unlock restored.".into();
                        }
                        Err(VaultError::WrongCredentials) => {
                            self.toast = "Incorrect passphrase. Strict mode stays on.".into();
                            self.settings_phrase.clear();
                        }
                        Err(e) => self.toast = format!("Could not disable strict mode: {e}"),
                    }
                }
            }
        } else {
            ui.label(
                RichText::new(format!(
                    "Off · set a unique passphrase (≥{STRICT_PASSPHRASE_MIN_LEN} chars). No recovery path."
                ))
                .size(13.0)
                .color(color(theme::MUTED)),
            );
            ui.add_space(8.0);
            ui.add(
                TextEdit::singleline(&mut self.settings_phrase)
                    .password(true)
                    .desired_width(320.0)
                    .hint_text("New strict passphrase"),
            );
            ui.add_space(6.0);
            ui.add(
                TextEdit::singleline(&mut self.settings_phrase_confirm)
                    .password(true)
                    .desired_width(320.0)
                    .hint_text("Confirm passphrase"),
            );
            ui.add_space(8.0);
            if accent_button(ui, "Enable strict mode", Vec2::new(180.0, TOUCH - 8.0)).clicked() {
                if self.settings_phrase.chars().count() < STRICT_PASSPHRASE_MIN_LEN {
                    self.toast = format!(
                        "Passphrase must be at least {STRICT_PASSPHRASE_MIN_LEN} characters."
                    );
                } else if self.settings_phrase != self.settings_phrase_confirm {
                    self.toast = "Passphrases do not match.".into();
                } else if let Some(session) = self.session.as_ref() {
                    match session.enable_strict(self.settings_phrase.as_bytes()) {
                        Ok(()) => {
                            self.settings_phrase.clear();
                            self.settings_phrase_confirm.clear();
                            self.toast =
                                "Strict mode enabled. Next unlock needs this passphrase.".into();
                        }
                        Err(e) => self.toast = format!("Could not enable strict mode: {e}"),
                    }
                }
            }
        }

        ui.add_space(20.);
        ui.label(
            RichText::new("Source connections")
                .size(16.)
                .color(color(theme::TEXT)),
        );
        ui.label(
            RichText::new("Gallery pairs automatically with the local connector on this PC.")
                .size(13.)
                .color(color(theme::MUTED)),
        );
        ui.add_space(24.0);
        if quiet_button(ui, "Close").clicked() {
            self.overlay = Overlay::None;
            self.toast.clear();
        }
    }

    fn refresh_download_rows(&mut self) {
        self.download_rows = self
            .session
            .as_ref()
            .and_then(|s| s.catalog().list_downloads(48, 0).ok())
            .unwrap_or_default();
    }

    fn tick_downloads(&mut self, ctx: &egui::Context) {
        let _ = ctx;
        if !self.download_queue.running || self.session.is_none() {
            return;
        }
        if self.media_jobs.download_busy()
            || self.media_jobs.viewer_busy()
            || self.media_jobs.thumb_busy()
            || self.connect_rx.is_some()
        {
            return;
        }
        let Some(session) = self.session.take() else {
            return;
        };
        let cache = std::mem::take(&mut self.media_cache);
        let queue = std::mem::take(&mut self.download_queue);
        // Keep running flag: worker returns the queue with state.
        self.download_queue.running = true;
        self.media_jobs.start_download_step(session, cache, queue);
    }

    fn enqueue_offline(&mut self, item: MediaItem) {
        let Some(session) = self.session.as_ref() else {
            self.toast = "Media is loading. Try saving again in a moment.".into();
            return;
        };
        if session.catalog().is_offline(&item).unwrap_or(false) {
            self.toast = "Already saved offline.".into();
            return;
        }
        match session.catalog().enqueue_downloads(&[item.clone()]) {
            Ok(0) => {
                self.toast = "This item has changed or is already saved.".into();
            }
            Ok(n) => {
                self.download_queue.wake();
                self.refresh_counts();
                self.refresh_download_rows();
                self.destination = Destination::Downloads;
                self.overlay = Overlay::None;
                let pending = self
                    .download_rows
                    .iter()
                    .filter(|r| {
                        matches!(r.status, DownloadStatus::Queued | DownloadStatus::Running)
                    })
                    .count();
                self.download_notice = format!("Added {n} to the queue · {pending} pending.");
                self.toast = self.download_notice.clone();
            }
            Err(e) => self.toast = format!("Queue failed: {e}"),
        }
    }

    fn pause_all_downloads(&mut self) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let _ = self.download_queue.pause_all(session);
        self.download_notice = "Pause requested.".into();
        self.refresh_download_rows();
        self.refresh_counts();
    }

    fn resume_all_downloads(&mut self) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let _ = self.download_queue.resume_all(session);
        self.download_notice = "Resume requested.".into();
        self.refresh_download_rows();
        self.refresh_counts();
    }

    fn cancel_all_downloads(&mut self) {
        let Some(session) = self.session.take() else {
            return;
        };
        let _ = self
            .download_queue
            .cancel_all(&session, &mut self.media_cache);
        self.session = Some(session);
        self.download_notice = "Queue cancelled; partial ciphertext discarded.".into();
        self.refresh_download_rows();
        self.refresh_counts();
    }

    fn apply_download_action(&mut self, action: DlAction) {
        let Some(session) = self.session.take() else {
            return;
        };
        match action {
            DlAction::Pause(ch, id) => {
                let _ = self.download_queue.pause_one(&session, ch, id);
                self.download_notice = "Pause requested.".into();
            }
            DlAction::Resume(ch, id) => {
                let _ = self.download_queue.resume_one(&session, ch, id);
                self.download_notice = "Resume requested.".into();
            }
            DlAction::Remove(ch, id) => {
                let _ = self
                    .download_queue
                    .remove(&session, &mut self.media_cache, ch, id);
                self.download_notice = "Download cancelled.".into();
            }
            DlAction::Prioritize(ch, id) => {
                let _ = session.catalog().prioritize_download(ch, id);
                self.download_queue.wake();
                self.download_notice = "Moved to front of queue.".into();
            }
        }
        self.session = Some(session);
        self.refresh_download_rows();
        self.refresh_counts();
    }

    fn run_action(&mut self, action: Action) {
        match action {
            Action::Browse => self.switch_destination(Destination::Library),
            Action::ConnectTato => self.connect_tato(),
            Action::OpenImport => {
                self.select_source(SourceKind::Local);
                self.overlay = Overlay::Import;
            }
            Action::OpenSources => {
                self.destination = Destination::Sources;
                self.overlay = Overlay::None;
            }
            Action::SelectLocal => self.select_source(SourceKind::Local),
            Action::ClearSearch => {
                let view = self.viewports.view_mut(self.source, Destination::Library);
                view.videos_only = false;
                view.scroll_offset = 0.;
                view.search.clear();
            }
        }
    }
}

#[derive(Clone, Copy)]
enum DlAction {
    Pause(i64, i64),
    Resume(i64, i64),
    Remove(i64, i64),
    Prioritize(i64, i64),
}

fn download_error_label(value: &str) -> String {
    if value == ERROR_NO_SPACE {
        "Free up disk space to continue.".into()
    } else if value == ERROR_CHANGED {
        "File changed on the source; re-queue to download again.".into()
    } else {
        value.to_string()
    }
}

fn truncate(s: &str, max: usize) -> String {
    let mut t = s.chars().take(max).collect::<String>();
    if s.chars().count() > max {
        t.push('…');
    }
    t
}

fn texture_from_rgba(ctx: &egui::Context, name: &str, img: &RgbaImage) -> Option<TextureHandle> {
    let w = img.width as usize;
    let h = img.height as usize;
    if img.pixels.len() != w * h * 4 {
        return None;
    }
    let color = ColorImage::from_rgba_unmultiplied([w, h], &img.pixels);
    Some(ctx.load_texture(name, color, TextureOptions::LINEAR))
}

fn matches_filter(item: &MediaItem, query: &str, videos_only: bool) -> bool {
    (!videos_only || item.is_video())
        && (query.is_empty() || item.name.to_lowercase().contains(query))
}

fn cover_uv(size: Vec2) -> egui::Rect {
    let short = size.x.min(size.y);
    egui::Rect::from_center_size(
        egui::pos2(0.5, 0.5),
        egui::vec2(short / size.x.max(1.), short / size.y.max(1.)),
    )
}

fn empty_block(
    ui: &mut egui::Ui,
    title: &str,
    body: &str,
    actions: &[(&str, Action)],
) -> Option<Action> {
    let mut chosen = None;
    let h = ui.available_height();
    let w = ui.available_width();
    ui.vertical_centered(|ui| {
        ui.add_space(((h - 245.) * 0.44).max(0.));
        if h >= 222. {
            let (r, _) = ui.allocate_exact_size(egui::vec2(128., 92.), Sense::hover());
            let c = r.center();
            let p = ui.painter();
            let icon = if title.contains("saved") {
                Icon::Heart
            } else if title.to_lowercase().contains("download") {
                Icon::Download
            } else if title.contains("matches") {
                Icon::Search
            } else {
                Icon::Photos
            };
            for (x, y, a, fill) in [
                (-17., -5., -0.21, theme::SURFACE_RAISED),
                (12., -4., 0.18, theme::OUTLINE),
                (0., 7., 0., theme::SELECTED),
            ] {
                let rotation = egui::emath::Rot2::from_angle(a);
                let points = [
                    (-32., -27.),
                    (32., -27.),
                    (37., -22.),
                    (37., 22.),
                    (32., 27.),
                    (-32., 27.),
                    (-37., 22.),
                    (-37., -22.),
                ]
                .iter()
                .map(|&(dx, dy)| c + egui::vec2(x, y) + rotation * egui::vec2(dx, dy))
                .collect();
                p.add(egui::Shape::convex_polygon(
                    points,
                    color(fill),
                    Stroke::new(1.5_f32, color(theme::SURFACE)),
                ));
            }
            draw(p, icon, c + egui::vec2(0., 7.), 32., color(theme::ACCENT));
            ui.add_space(10.);
        }
        ui.label(RichText::new(title).size(21.).color(color(theme::TEXT)));
        ui.label(RichText::new(body).size(14.).color(color(theme::MUTED)));
        if !actions.is_empty() {
            ui.add_space(14.);
            let width = actions
                .iter()
                .map(|(label, _)| {
                    ui.painter()
                        .layout_no_wrap(
                            label.to_string(),
                            egui::FontId::proportional(15.),
                            Color32::WHITE,
                        )
                        .size()
                        .x
                        + 32.
                })
                .sum::<f32>()
                + 8. * (actions.len() - 1) as f32;
            ui.allocate_ui_with_layout(
                egui::vec2(width.min(w), TOUCH),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    for (index, (label, action)) in actions.iter().enumerate() {
                        let len = ui
                            .painter()
                            .layout_no_wrap(
                                label.to_string(),
                                egui::FontId::proportional(15.),
                                Color32::WHITE,
                            )
                            .size()
                            .x
                            + 32.;
                        let button = if index == 0 {
                            accent_button(ui, label, egui::vec2(len, TOUCH))
                        } else {
                            ui.add(
                                egui::Button::new(
                                    RichText::new(*label).size(15.).color(color(theme::ACCENT)),
                                )
                                .min_size(egui::vec2(len, TOUCH))
                                .fill(color(theme::SURFACE_RAISED))
                                .rounding(16.),
                            )
                        };
                        if button.clicked() {
                            chosen = Some(*action);
                        }
                    }
                },
            );
        }
    });
    chosen
}

fn gallery_mark(ui: &egui::Ui, at: egui::Pos2, size: f32) {
    let p = ui.painter();
    let d = size * 0.07;
    p.rect_filled(
        egui::Rect::from_center_size(at + egui::vec2(-d, -d), Vec2::splat(size * 0.84)),
        9.,
        color(theme::ACCENT),
    );
    p.rect(
        egui::Rect::from_center_size(at + Vec2::splat(d), Vec2::splat(size * 0.9)),
        9.,
        color(theme::SELECTED),
        Stroke::new(2.0_f32, color(theme::SURFACE_RAISED)),
    );
    draw(
        p,
        Icon::Photos,
        at + Vec2::splat(d),
        size * 0.60,
        color(theme::ACCENT),
    );
}

fn nav_button(ui: &mut egui::Ui, dest: Destination, selected: bool) -> bool {
    let icon = match dest {
        Destination::Library => Icon::Photos,
        Destination::Saved => Icon::Heart,
        Destination::Downloads => Icon::Download,
        Destination::Sources => Icon::Layers,
    };
    rail_item(ui, icon, dest.label(), selected, true)
}

fn rail_item(ui: &mut egui::Ui, icon: Icon, label: &str, selected: bool, primary: bool) -> bool {
    let tall = ui.ctx().screen_rect().height() >= 542.;
    let h = if !tall {
        52.
    } else if primary {
        70.
    } else {
        60.
    };
    let (r, res) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), Sense::click());
    res.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, label)
    });
    let res = res.on_hover_cursor(egui::CursorIcon::PointingHand);
    let ink = if selected || res.hovered() {
        color(theme::ACCENT)
    } else {
        color(theme::MUTED)
    };
    let c = r.center() - egui::vec2(0., 10.);
    if selected || res.hovered() || res.has_focus() {
        ui.painter().rect(
            egui::Rect::from_center_size(c, egui::vec2(62., if tall { 34. } else { 28. })),
            18.,
            color(theme::SELECTED),
            if res.has_focus() {
                Stroke::new(1.0_f32, ink)
            } else {
                Stroke::NONE
            },
        );
    }
    draw(ui.painter(), icon, c, if tall { 23. } else { 20. }, ink);
    ui.painter().text(
        r.center() + egui::vec2(0., if tall { 18. } else { 13. }),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(13.),
        ink,
    );
    res.clicked()
}

/// Whether Update/sync may take the vault key.
///
/// A real lock clears `unlocked`. After leaving a video the key is only lent
/// to the worker until [`crate::media_jobs::MediaJobs::poll_viewer`] returns it
/// (#19). That state must queue sync, not report "Unlock the vault first."
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncStart {
    NeedsUnlock,
    QueueUntilIdle,
    Ready,
}

fn sync_start(unlocked: bool, session_present: bool, worker_busy: bool) -> SyncStart {
    if !unlocked {
        SyncStart::NeedsUnlock
    } else if !session_present || worker_busy {
        SyncStart::QueueUntilIdle
    } else {
        SyncStart::Ready
    }
}

fn tool(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    active: bool,
    icon_only: bool,
) -> egui::Response {
    let ink = if active {
        color(theme::ACCENT)
    } else {
        color(theme::TEXT)
    };
    let text = ui
        .painter()
        .layout_no_wrap(label.into(), egui::FontId::proportional(15.), ink);
    let w = if icon_only {
        TOUCH
    } else {
        text.size().x + 58.
    };
    let (r, res) = ui.allocate_exact_size(egui::vec2(w, TOUCH), Sense::click());
    res.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    let res = res.on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if active || res.hovered() {
        color(theme::SELECTED)
    } else {
        color(theme::SURFACE_RAISED)
    };
    ui.painter().rect(
        r,
        14.,
        fill,
        if res.has_focus() {
            Stroke::new(1.0_f32, ink)
        } else {
            Stroke::NONE
        },
    );
    draw(
        ui.painter(),
        icon,
        r.left_center() + egui::vec2(24., 0.),
        21.,
        ink,
    );
    if !icon_only {
        ui.painter().galley(
            r.left_center() + egui::vec2(42., -text.size().y / 2.),
            text,
            ink,
        );
        res
    } else {
        res.on_hover_text(label)
    }
}

fn accent_button(ui: &mut egui::Ui, label: &str, min: Vec2) -> egui::Response {
    let mut btn = egui::Button::new(
        RichText::new(label)
            .color(color(theme::ON_ACCENT))
            .size(15.0),
    )
    .fill(color(theme::ACCENT))
    .rounding(16.);
    if min.x > 0.0 {
        btn = btn.min_size(min.max(egui::vec2(0., TOUCH)));
    } else {
        btn = btn.min_size(Vec2::new(0.0, min.y.max(TOUCH)));
    }
    ui.add(btn).on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn quiet_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(14.0).color(color(theme::MUTED)))
            .min_size(Vec2::splat(TOUCH))
            .fill(Color32::TRANSPARENT),
    )
}

fn apply_design_theme(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.visuals.dark_mode = true;
    style.visuals.override_text_color = Some(color(theme::TEXT));
    style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, color(theme::OUTLINE));
    style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, color(theme::OUTLINE));
    style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, color(theme::ACCENT));
    style.visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, color(theme::ACCENT));
    style.visuals.widgets.inactive.rounding = Rounding::same(10.);
    style.visuals.widgets.hovered.rounding = Rounding::same(10.);
    style.visuals.widgets.active.rounding = Rounding::same(10.);
    style.visuals.window_rounding = Rounding::same(18.);
    style.visuals.hyperlink_color = color(theme::ACCENT);
    style.visuals.warn_fg_color = color(theme::ACCENT);
    style.visuals.error_fg_color = Color32::from_rgb(234, 180, 172);
    style
        .text_styles
        .insert(egui::TextStyle::Body, egui::FontId::proportional(15.));
    style
        .text_styles
        .insert(egui::TextStyle::Button, egui::FontId::proportional(15.));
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

fn unlock_status_message(exists: bool, strict: bool) -> String {
    if !exists {
        "Choose a PIN to create the encrypted vault on this device.".into()
    } else if strict {
        "Strict mode · enter passphrase to unlock. There is no recovery.".into()
    } else {
        "Enter PIN to unlock the local vault.".into()
    }
}

fn idle_mins_string(secs: u64) -> String {
    (secs / 60).to_string()
}

fn format_timestamp_ms(ms: u64) -> String {
    let total_secs = ms / 1000;
    let m = total_secs / 60;
    let s = total_secs % 60;
    format!("{m}:{s:02}")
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

#[cfg(test)]
mod presentation_tests {
    use super::*;

    #[test]
    fn thumbnails_crop_about_center_without_stretching() {
        for size in [
            egui::vec2(960., 540.),
            egui::vec2(100., 400.),
            Vec2::splat(128.),
        ] {
            let uv = cover_uv(size);
            assert_eq!(uv.center(), egui::pos2(0.5, 0.5));
            assert!((uv.width() * size.x - uv.height() * size.y).abs() < 0.001);
            assert_eq!(uv.width().max(uv.height()), 1.);
        }
    }

    #[test]
    fn media_name_and_type_filters_combine() {
        let item = MediaItem {
            id: 1,
            channel: 2,
            name: "Vídeo Verde.mp4".into(),
            mime: "video/mp4".into(),
            size: 120,
            date: 0,
            width: 1280,
            height: 720,
            duration: 9,
            revision: String::new(),
            content_key: String::new(),
        };
        assert!(matches_filter(&item, "vídeo", true));
        assert!(!matches_filter(&item, "other", false));
        let image = MediaItem {
            mime: "image/jpeg".into(),
            name: "Verde.jpg".into(),
            ..item
        };
        assert!(!matches_filter(&image, "verde", true));
        assert!(matches_filter(&image, "verde", false));
    }

    #[test]
    fn update_after_viewer_queues_until_the_session_returns() {
        assert_eq!(
            sync_start(false, false, false),
            SyncStart::NeedsUnlock,
            "a locked vault is the only Unlock path"
        );
        // Library still showing, key lent to the viewer after Back.
        assert_eq!(sync_start(true, false, true), SyncStart::QueueUntilIdle);
        assert_eq!(sync_start(true, false, false), SyncStart::QueueUntilIdle);
        assert_eq!(sync_start(true, true, true), SyncStart::QueueUntilIdle);
        assert_eq!(sync_start(true, true, false), SyncStart::Ready);
    }
}
