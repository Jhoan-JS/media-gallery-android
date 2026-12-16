use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Instant;

use eframe::egui::{
    self, Color32, ColorImage, Frame, Margin, RichText, Rounding, Sense, Stroke, TextEdit,
    TextureHandle, TextureOptions, Vec2,
};
use gallery_core::{
    format_bytes, percent, remaining_label, theme, vault_exists, Destination, DownloadQueue,
    DownloadRow, DownloadStatus, MediaCache, MediaItem, RgbaImage, SessionLockPrefs, SourceKind,
    StepOutcome, VaultError, VaultSession, ERROR_CHANGED, ERROR_NO_SPACE, STRICT_PASSPHRASE_MIN_LEN,
};
use gallery_ipc::default_secret_path;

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
    Viewer,
    Settings,
}

#[derive(Clone, Copy)]
enum Action {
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
    lock_prefs: SessionLockPrefs,
    last_activity: Instant,
    was_minimized: bool,
    /// Settings form buffers for enabling/disabling strict mode.
    settings_phrase: String,
    settings_phrase_confirm: String,
    idle_mins_buf: String,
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
            lock_prefs: lock_prefs.clone(),
            last_activity: Instant::now(),
            was_minimized: false,
            settings_phrase: String::new(),
            settings_phrase_confirm: String::new(),
            idle_mins_buf: idle_mins_string(lock_prefs.idle_lock_secs),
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
                        let response = ui.add(edit);
                        if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            self.submit_unlock();
                        }
                    } else {
                        ui.label(RichText::new("PIN").size(14.0).color(color(theme::TEXT)));
                        ui.add_space(6.0);
                        let edit = TextEdit::singleline(&mut self.pin)
                            .password(true)
                            .desired_width(240.0)
                            .hint_text("PIN");
                        let response = ui.add(edit);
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
                    if accent_button(ui, label, Vec2::new(240.0, 36.0)).clicked() {
                        self.submit_unlock();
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
                let has_work = session
                    .catalog()
                    .next_download()
                    .ok()
                    .flatten()
                    .is_some();
                self.session = Some(session);
                self.refresh_counts();
                self.refresh_download_rows();
                if has_work {
                    self.download_queue.wake();
                    self.download_notice =
                        "Resuming offline downloads after unlock (IPC → encrypted vault).".into();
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
                        ui.add_space(4.0);
                        if quiet_button(ui, "Settings").clicked() {
                            self.overlay = Overlay::Settings;
                            self.settings_phrase.clear();
                            self.settings_phrase_confirm.clear();
                            self.idle_mins_buf = idle_mins_string(self.lock_prefs.idle_lock_secs);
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
                        if quiet_button(ui, "Settings").clicked() {
                            self.overlay = Overlay::Settings;
                            self.settings_phrase.clear();
                            self.settings_phrase_confirm.clear();
                            self.idle_mins_buf = idle_mins_string(self.lock_prefs.idle_lock_secs);
                        }
                        if quiet_button(ui, "Lock").clicked() {
                            self.lock();
                        }
                    });
                });
        }

        let viewer = matches!(self.overlay, Overlay::Viewer);
        egui::CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(color(theme::SURFACE))
                    // DESIGN.md: viewer is full-screen; other pages keep content insets.
                    .inner_margin(if viewer {
                        Margin::symmetric(12.0, 10.0)
                    } else {
                        Margin::symmetric(20.0, 16.0)
                    }),
            )
            .show(ctx, |ui| {
                match self.overlay {
                    Overlay::SourcePicker => self.source_picker(ui),
                    Overlay::Filters => self.filters_panel(ui),
                    Overlay::Import => self.import_panel(ui),
                    Overlay::Viewer => self.viewer_panel(ui),
                    Overlay::Settings => self.settings_panel(ui),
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
        if dest == Destination::Downloads {
            self.refresh_download_rows();
        }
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
                        matches!(
                            r.status,
                            DownloadStatus::Queued | DownloadStatus::Running
                        )
                    })
                    .count() as i64;
                let prog = self.download_rows.iter().map(|r| r.progress).sum();
                (n, pend, prog)
            });
        let saved = self
            .session
            .as_ref()
            .and_then(|s| {
                s.catalog()
                    .list_media(None, 500)
                    .ok()
                    .map(|items| {
                        items
                            .iter()
                            .filter(|i| s.catalog().is_offline(i).unwrap_or(false))
                            .count()
                    })
            })
            .unwrap_or(0);

        if total == 0 && self.download_rows.is_empty() {
            ui.label(
                RichText::new(format!(
                    "Queue empty · {saved} saved offline on this PC"
                ))
                .size(14.0)
                .color(color(theme::MUTED)),
            );
        } else {
            ui.label(
                RichText::new(format!(
                    "{pending} queued · {total} in list · {saved} saved · {}",
                    format_bytes(bytes)
                ))
                .size(14.0)
                .color(color(theme::MUTED)),
            );
        }
        ui.add_space(8.0);

        let live = self.download_queue.running && pending > 0;
        ui.horizontal(|ui| {
            let all_label = if live { "Pause all" } else { "Resume all" };
            if accent_button(ui, all_label, Vec2::new(140.0, TOUCH - 8.0)).clicked() && total > 0 {
                if live {
                    self.pause_all_downloads();
                } else {
                    self.resume_all_downloads();
                }
            }
            ui.add_space(8.0);
            if quiet_button(ui, "Cancel queue").clicked() && total > 0 {
                self.cancel_all_downloads();
            }
        });
        ui.add_space(8.0);

        let notice = if !self.download_notice.is_empty() {
            self.download_notice.clone()
        } else if total == 0 {
            "Offline copies use connector IPC → AES-GCM vault chunks. No plaintext temps."
                .into()
        } else if live {
            "Downloading… progress is chunk-aligned (128 KiB) and resumable after pause or unlock."
                .into()
        } else {
            "Queue stopped. Resume all, or open a file and choose Save offline.".into()
        };
        ui.label(
            RichText::new(notice)
                .size(12.0)
                .color(color(theme::MUTED)),
        );
        ui.add_space(12.0);

        if self.download_rows.is_empty() && total == 0 {
            let _ = empty_block(
                ui,
                "No downloads",
                "From the viewer, choose Save offline. Bytes stream over IPC into the encrypted vault.",
                &[],
            );
            return;
        }

        let rows = self.download_rows.clone();
        let transfer = self.download_queue.transfer().cloned();
        let mut action: Option<DlAction> = None;

        egui::ScrollArea::vertical().show(ui, |ui| {
            for row in &rows {
                ui.add_space(6.0);
                let name = if row.name.is_empty() {
                    "Outside catalogue"
                } else {
                    row.name.as_str()
                };
                ui.label(
                    RichText::new(name)
                        .size(16.0)
                        .color(color(theme::TEXT)),
                );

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
                ui.label(
                    RichText::new(format!("{label} · {pct}%"))
                        .size(13.0)
                        .color(color(theme::MUTED)),
                );
                let bar = egui::ProgressBar::new(pct as f32 / 100.0)
                    .desired_width(ui.available_width())
                    .animate(current);
                ui.add(bar);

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
                ui.label(
                    RichText::new(detail)
                        .size(12.0)
                        .color(color(theme::MUTED)),
                );
                if row.status == DownloadStatus::Error && !row.error.is_empty() {
                    ui.label(
                        RichText::new(download_error_label(&row.error))
                            .size(13.0)
                            .color(Color32::from_rgb(0xE0, 0x6C, 0x75)),
                    );
                }

                ui.horizontal(|ui| {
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
                    if quiet_button(ui, toggle).clicked() {
                        action = Some(if pausable {
                            DlAction::Pause(row.channel, row.id)
                        } else {
                            DlAction::Resume(row.channel, row.id)
                        });
                    }
                    if quiet_button(ui, "Download first").clicked() {
                        action = Some(DlAction::Prioritize(row.channel, row.id));
                    }
                    if quiet_button(ui, "Cancel").clicked() {
                        action = Some(DlAction::Remove(row.channel, row.id));
                    }
                });
                ui.separator();
            }
        });

        if let Some(act) = action {
            self.apply_download_action(act);
        }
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
                    "Connect the Tato connector over IPC (Sources → Connect Tato), or switch to On this device.",
                    &[
                        ("Connect Tato (IPC)", Action::ConnectTato),
                        ("Sources", Action::OpenSources),
                        ("On this device", Action::SelectLocal),
                    ],
                )
            }
        } else {
            ui.label(
                RichText::new(format!(
                    "{} item(s) · {} channel(s) · decrypt-in-RAM · no plaintext temps",
                    self.media_count, self.channel_count,
                ))
                .size(13.0)
                .color(color(theme::MUTED)),
            );
            ui.add_space(10.0);
            self.library_grid(ui);
            None
        };

        if let Some(action) = action {
            self.run_action(action);
        }
    }

    fn library_grid(&mut self, ui: &mut egui::Ui) {
        self.ensure_library_items();
        if self.library_items.is_empty() {
            ui.label(
                RichText::new("Catalog has rows but none matched this source filter.")
                    .size(13.0)
                    .color(color(theme::MUTED)),
            );
            return;
        }

        let mut open: Option<MediaItem> = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            let width = ui.available_width();
            let cell = 120.0;
            let cols = ((width / (cell + 8.0)).floor() as usize).max(1);
            let items = self.library_items.clone();
            for row in items.chunks(cols) {
                ui.horizontal(|ui| {
                    for item in row {
                        let wanted = Vec2::new(cell, cell + 28.0);
                        let (rect, response) = ui.allocate_exact_size(wanted, Sense::click());
                        ui.painter()
                            .rect_filled(rect, 4.0, color(theme::SURFACE_RAISED));
                        if let Some(tex) = self.thumb_textures.get(&item.cache_key()) {
                            let img = rect.shrink2(Vec2::new(4.0, 18.0));
                            ui.painter().image(
                                tex.id(),
                                img,
                                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        } else {
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                "…",
                                egui::FontId::proportional(18.0),
                                color(theme::MUTED),
                            );
                        }
                        ui.painter().text(
                            egui::pos2(rect.left() + 4.0, rect.bottom() - 14.0),
                            egui::Align2::LEFT_BOTTOM,
                            truncate(&item.name, 14),
                            egui::FontId::proportional(11.0),
                            color(theme::TEXT),
                        );
                        if response.clicked() {
                            open = Some(item.clone());
                        }
                    }
                });
                ui.add_space(8.0);
            }
        });

        // Prefetch missing thumbs (one per frame to stay responsive).
        self.prefetch_one_thumb(ui.ctx());

        if let Some(item) = open {
            self.open_viewer(ui.ctx(), item);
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
        ui.label(
            RichText::new(format!(
                "Start connector-tato --mock or --serve in another terminal (IPC secret auto-pairs at {}). Optional GALLERY_IPC_ENDPOINT:",
                default_secret_path().display()
            ))
            .size(13.0)
            .color(color(theme::MUTED)),
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if accent_button(ui, "Connect Tato (IPC)", Vec2::new(200.0, TOUCH - 8.0)).clicked() {
                self.connect_tato();
            }
            if quiet_button(ui, "How to run connector").clicked() {
                self.toast = format!(
                    "connector-tato --mock (CI) or --serve (AuthKey). Secret auto: {}. Gallery never reads authkey.bin.",
                    default_secret_path().display()
                );
            }
        });

        if let Some(kind) = chosen {
            self.select_source(kind);
        }
        if let Some(kind) = setup {
            if kind == SourceKind::Tato {
                self.toast =
                    "Tato uses a separate connector process. Click Connect Tato (IPC) after --mock/--serve."
                        .into();
            } else {
                self.toast = format!(
                    "{} is not connected yet. Use a separate connector process — gallery stays offline.",
                    kind.label()
                );
            }
        }
    }

    fn viewer_panel(&mut self, ui: &mut egui::Ui) {
        // DESIGN.md: viewer gets the full screen; Back restores grid position.
        ui.horizontal(|ui| {
            if quiet_button(ui, "← Back").clicked() {
                self.close_viewer();
            }
            ui.add_space(12.0);
            let title = self
                .viewer_item
                .as_ref()
                .map(|i| i.name.as_str())
                .unwrap_or("Viewer");
            ui.label(
                RichText::new(title)
                    .size(24.0)
                    .color(color(theme::TEXT)),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if accent_button(ui, "Save offline", Vec2::new(140.0, TOUCH - 8.0)).clicked() {
                    if let Some(item) = self.viewer_item.clone() {
                        self.enqueue_offline(item);
                    }
                }
            });
        });
        ui.add_space(6.0);
        if let Some(item) = &self.viewer_item {
            ui.label(
                RichText::new(format!(
                    "{} · {} · rev {} · decrypt-in-RAM · no plaintext temp",
                    item.mime,
                    format_bytes(item.size),
                    if item.revision.is_empty() {
                        "(none)"
                    } else {
                        &item.revision
                    }
                ))
                .size(13.0)
                .color(color(theme::MUTED)),
            );
        }

        let is_video = self
            .viewer_item
            .as_ref()
            .map(|i| i.is_video())
            .unwrap_or(false);

        if is_video {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let play_label = if self.video_playing { "Pause" } else { "Play" };
                if accent_button(ui, play_label, Vec2::new(88.0, TOUCH - 8.0)).clicked() {
                    if self.video_playing {
                        self.pause_video();
                    } else {
                        self.play_video();
                    }
                }
                if quiet_button(ui, "Restart").clicked() {
                    self.request_video_seek_ms(0);
                }
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!(
                        "{} / {} · {} chunk(s)",
                        format_timestamp_ms(self.video_pts_ms),
                        format_timestamp_ms(self.video_duration_ms),
                        self.video_buffered
                    ))
                    .size(13.0)
                    .color(color(theme::MUTED)),
                );
            });
            ui.add_space(6.0);
            let dur = self.video_duration_ms.max(1) as f32;
            let mut t = (self.video_pts_ms as f32 / dur).clamp(0.0, 1.0);
            let scrub = ui.add(
                egui::Slider::new(&mut t, 0.0..=1.0)
                    .show_value(false)
                    .trailing_fill(true),
            );
            if scrub.drag_stopped() {
                let ms = (t * dur) as u64;
                self.request_video_seek_ms(ms);
            }
        }

        ui.add_space(10.0);

        if let Some(tex) = &self.viewer_texture {
            let avail = ui.available_size();
            let size = tex.size_vec2();
            let scale = (avail.x / size.x)
                .min(avail.y / size.y.max(1.0))
                .clamp(0.05, 4.0);
            let show = size * scale;
            ui.allocate_ui_with_layout(
                avail,
                egui::Layout::centered_and_justified(egui::Direction::TopDown),
                |ui| {
                    ui.image((tex.id(), show));
                },
            );
        } else if !self.viewer_note.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new(&self.viewer_note)
                        .size(14.0)
                        .color(color(theme::MUTED)),
                );
            });
        }
        if !self.viewer_note.is_empty() && self.viewer_texture.is_some() {
            ui.add_space(6.0);
            ui.label(
                RichText::new(&self.viewer_note)
                    .size(12.0)
                    .color(color(theme::MUTED)),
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
                RichText::new("Videos only")
                    .size(15.0)
                    .color(color(theme::TEXT)),
            );
        }

        ui.add_space(16.0);
        if accent_button(ui, "Done", Vec2::new(120.0, TOUCH - 8.0)).clicked() {
            self.overlay = Overlay::None;
            self.library_items.clear();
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
        self.library_items.clear();
        self.thumb_textures.clear();
        self.thumb_miss.clear();
        self.refresh_counts();
        self.toast = format!("Source: {}", kind.label());
    }

    fn ensure_library_items(&mut self) {
        if !self.library_items.is_empty() {
            return;
        }
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let videos_only = self
            .viewports
            .view(self.source, Destination::Library)
            .videos_only;
        // Tato rows live under remote channels; local imports use channel 1.
        let mut items = if self.source.is_local() {
            session.catalog().list_media(Some(1), 200).unwrap_or_default()
        } else {
            session
                .catalog()
                .list_media(None, 200)
                .unwrap_or_default()
                .into_iter()
                .filter(|m| {
                    // Exclude the local import channel when browsing Tato/Telegram.
                    m.channel != 1 || self.source.is_local()
                })
                .collect()
        };
        if videos_only {
            items.retain(|m| m.is_video());
        }
        self.library_items = items;
    }

    fn prefetch_one_thumb(&mut self, ctx: &egui::Context) {
        let _ = ctx;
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
        let Some(item) = self
            .library_items
            .iter()
            .find(|i| {
                let k = i.cache_key();
                !self.thumb_textures.contains_key(&k) && !self.thumb_miss.contains_key(&k)
            })
            .cloned()
        else {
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
        let Some(session) = self.session.take() else {
            self.toast = "Unlock the vault first.".into();
            return;
        };
        let mut media_cache = std::mem::take(&mut self.media_cache);
        let (tx, rx) = mpsc::channel();
        self.connect_rx = Some(rx);
        self.toast = "Connecting to Tato (background)…".into();

        thread::spawn(move || {
            let outcome = match IpcRemote::connect_from_env() {
                Ok(mut remote) => {
                    let account = remote.account().to_string();
                    match remote.sync_catalog(&session, &mut media_cache, 8) {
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
                    result: Err(format!("IPC connect failed: {e}")),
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
                    Ok((account, channels, media)) => {
                        self.session = Some(outcome.session);
                        self.source = SourceKind::Tato;
                        self.library_items.clear();
                        self.thumb_textures.clear();
                        self.thumb_miss.clear();
                        self.refresh_counts();
                        self.destination = Destination::Library;
                        self.overlay = Overlay::None;
                        self.toast = format!(
                            "Connected as {account}: {channels} channel(s), {media} media. Thumbs load on demand."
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
        self.media_jobs.cancel_viewer();
        self.viewer_item = Some(item.clone());
        self.viewer_texture = None;
        self.video_pts_ms = 0;
        self.video_duration_ms = u64::from(item.duration).saturating_mul(1000);
        self.video_playing = false;
        self.video_buffered = 0;
        self.viewer_note = if item.is_video() {
            "Opening video — progressive H.264 decode (chunk 0 first)…".into()
        } else {
            "Loading image (background IPC → vault ciphertext → RAM decrypt)…".into()
        };
        self.overlay = Overlay::Viewer;

        if self.connect_rx.is_some() || self.media_jobs.download_busy() || self.media_jobs.thumb_busy()
        {
            // Wait until session is free; poll will retry via note.
            self.viewer_note =
                "Waiting for background Connect/download/thumb to finish, then opening…".into();
            return;
        }

        let Some(session) = self.session.take() else {
            self.viewer_note = "Vault locked.".into();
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
        let from = self.video_pts_ms;
        self.viewer_generation =
            start_video_play(&mut self.media_jobs, session, cache, item, from);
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
        // Restore grid scroll position for this PC.
        let _ = self.viewports.view(self.source, Destination::Library);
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
                    self.session = Some(session);
                    self.media_cache = media_cache;
                    if generation != self.viewer_generation {
                        continue;
                    }
                    match result {
                        ViewerResult::Image(img) => {
                            if let Some(tex) = texture_from_rgba(ctx, "viewer", &img) {
                                self.viewer_texture = Some(tex);
                                self.viewer_note.clear();
                            } else {
                                self.viewer_note = "Image decoded but texture upload failed.".into();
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

        // Retry deferred viewer open once the session is free.
        if matches!(self.overlay, Overlay::Viewer)
            && self.viewer_item.is_some()
            && self.session.is_some()
            && !self.media_jobs.viewer_busy()
            && self.viewer_texture.is_none()
            && self.viewer_note.contains("Waiting for background")
        {
            if let Some(item) = self.viewer_item.clone() {
                self.open_viewer(ctx, item);
            }
        }

        if self.media_jobs.thumb_busy()
            || self.media_jobs.viewer_busy()
            || self.media_jobs.download_busy()
            || self.connect_rx.is_some()
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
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
        self.media_jobs.cancel_viewer();
        self.media_jobs = MediaJobs::new();
        self.viewer_item = None;
        self.viewer_texture = None;
        self.viewer_note.clear();
        self.video_pts_ms = 0;
        self.video_duration_ms = 0;
        self.video_playing = false;
        self.video_buffered = 0;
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
            RichText::new("Session lock · strict mode · IPC pairing")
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
                            self.toast =
                                "Strict mode disabled. PIN unlock restored.".into();
                        }
                        Err(VaultError::WrongCredentials) => {
                            self.toast =
                                "Incorrect passphrase. Strict mode stays on.".into();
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

        ui.add_space(24.0);
        ui.label(
            RichText::new("IPC pairing")
                .size(16.0)
                .color(color(theme::TEXT)),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!(
                "Auto-managed secret (shared with connector-tato):\n{}",
                default_secret_path().display()
            ))
            .size(13.0)
            .color(color(theme::MUTED)),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(
                "Override with GALLERY_IPC_SECRET or GALLERY_IPC_SECRET_FILE if needed (CI).",
            )
            .size(12.0)
            .color(color(theme::OUTLINE)),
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
            self.toast = "Unlock the vault first.".into();
            return;
        };
        if session.catalog().is_offline(&item).unwrap_or(false) {
            self.toast = "Already saved offline in the encrypted vault.".into();
            return;
        }
        match session.catalog().enqueue_downloads(&[item.clone()]) {
            Ok(0) => {
                self.toast = "Nothing to queue (missing, changed, or already offline).".into();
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
                        matches!(
                            r.status,
                            DownloadStatus::Queued | DownloadStatus::Running
                        )
                    })
                    .count();
                self.download_notice = format!(
                    "Queued {n} · {pending} in Downloads (IPC → vault ciphertext)."
                );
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
            Action::ConnectTato => self.connect_tato(),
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

fn texture_from_rgba(
    ctx: &egui::Context,
    name: &str,
    img: &RgbaImage,
) -> Option<TextureHandle> {
    let w = img.width as usize;
    let h = img.height as usize;
    if img.pixels.len() != w * h * 4 {
        return None;
    }
    let color = ColorImage::from_rgba_unmultiplied([w, h], &img.pixels);
    Some(ctx.load_texture(name, color, TextureOptions::LINEAR))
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

    // DESIGN.md: 48 dp touch targets; labels may wrap to two lines.
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width().max(72.0), TOUCH),
        Sense::click(),
    );

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect(rect, Rounding::same(6.0), fill, Stroke::NONE);
        let galley = painter.layout(
            label.to_string(),
            egui::FontId::proportional(14.0),
            text_color,
            rect.width() - 8.0,
        );
        let pos = egui::pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        );
        painter.galley(pos, galley, text_color);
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
