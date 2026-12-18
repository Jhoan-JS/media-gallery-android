use crate::connector_spawn::ConnectorSupervisor;
use crate::icons::{draw, Icon};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use eframe::egui::{
    self, Color32, ColorImage, Frame, Margin, RichText, Rounding, Sense, Stroke, TextEdit,
    TextureHandle, TextureOptions, Vec2,
};
use gallery_core::catalog::MediaScope;
use gallery_core::download::Transfer;
use gallery_core::{
    format_bytes, percent, remaining_label, theme, vault_exists, Destination, DownloadRow,
    DownloadStatus, LibraryFilter, LibraryRow, MediaItem, PlaybackWatch, RgbaImage,
    SessionLockPrefs, SourceKind, VaultError, VaultSession, ERROR_CHANGED, ERROR_NO_SPACE,
    STRICT_PASSPHRASE_MIN_LEN,
};

use crate::ipc_bridge::{IpcRemote, SyncSummary};
use crate::media_jobs::{
    DownloadCommand, MediaJobs, ThumbFetchMode, ThumbOutcome, ViewerOutcome, ViewerResult,
};
use crate::thumb_policy::{disposition_for_thumb_result, ThumbDisposition};
use crate::viewport_state::LocalViewports;

/// Background Connect Tato / catalog sync events (Android `SYNC_CHANGED` parity).
enum ConnectEvent {
    /// Pages committed to the vault — UI may refresh the grid now.
    Progress { channels: usize, media: usize },
    Done {
        requested_from: SourceKind,
        result: gallery_core::Result<SyncSummary>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ThumbFallback {
    Pending,
    AfterSync,
}

/// Debounce Library refresh while pages land (Android MainActivity ~250 ms).
const SYNC_UI_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(250);

/// GPU thumb textures kept while scrolling (Android keeps ~16 MiB decoded bitmaps).
const THUMB_TEXTURE_CAP: usize = 768;
/// Prefetch rows below the viewport when idle (Android `PagedAdapter.viewport` +6).
const THUMB_PREFETCH_ROWS: usize = 2;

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

struct GridPage {
    scope: MediaScope,
    query: String,
    videos_only: bool,
    filter_key: String,
    total: usize,
    first: usize,
    items: Vec<MediaItem>,
    rows: Vec<LibraryRow>,
    tile_pitch: f32,
}

const SELECT_LIMIT: usize = 1000;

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
    download_transfer: Option<Transfer>,
    download_running: bool,
    offline_tab: bool,
    import_rx: Option<Receiver<gallery_core::Result<MediaItem>>>,
    download_rows: Vec<DownloadRow>,
    download_notice: String,
    /// Optional live IPC remote (dropped between ops so mock can accept next client).
    grid: Option<GridPage>,
    thumb_textures: HashMap<String, TextureHandle>,
    /// Keys that failed decode / fetch — show placeholder, do not spin forever.
    thumb_miss: HashMap<String, ()>,
    /// Items without a source preview that can get one from the original.
    thumb_fallback: HashMap<String, ThumbFallback>,
    viewer_item: Option<MediaItem>,
    viewer_texture: Option<TextureHandle>,
    viewer_note: String,
    viewer_generation: u64,
    /// Presentation clock (ms) for the open video.
    video_pts_ms: u64,
    video_duration_ms: u64,
    video_playing: bool,
    video_buffering: bool,
    video_ended: bool,
    video_drag_ms: Option<u64>,
    video_start_ms: u64,
    video_volume: f32,
    media_jobs: MediaJobs,
    /// Background Connect Tato job (keeps the egui thread responsive).
    connect_rx: Option<Receiver<ConnectEvent>>,
    /// Last time the Library grid was refreshed for an in-flight sync.
    sync_ui_at: Option<Instant>,
    sync_ui_dirty: bool,
    /// Spawns `gallery-connector` on Connect when none is listening; owns child lifetime.
    connector: Arc<Mutex<ConnectorSupervisor>>,
    lock_prefs: SessionLockPrefs,
    last_activity: Instant,
    was_minimized: bool,
    /// Settings form buffers for enabling/disabling strict mode.
    settings_phrase: String,
    settings_phrase_confirm: String,
    idle_mins_buf: String,
    thumb_retry: HashMap<String, (u8, Instant)>,
    thumb_order: VecDeque<String>,
    /// Cache keys currently painted — never evict these from GPU textures.
    thumb_retain: HashSet<String>,
    playback_checkpoint: Instant,
    selected: Vec<MediaItem>,
    select_anchor: Option<usize>,
    focus_index: Option<usize>,
    playback_watch: PlaybackWatch,
    watch_started: Instant,
    viewed_queued: bool,
    last_grid_cols: usize,
}

impl GalleryApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        Self::with_context(&cc.egui_ctx, default_vault_root())
    }

    fn with_context(ctx: &egui::Context, vault_root: PathBuf) -> Self {
        apply_design_theme(ctx);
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
            download_transfer: None,
            download_running: false,
            offline_tab: false,
            import_rx: None,
            download_rows: Vec::new(),
            download_notice: String::new(),
            grid: None,
            thumb_textures: HashMap::new(),
            thumb_miss: HashMap::new(),
            thumb_fallback: HashMap::new(),
            viewer_item: None,
            viewer_texture: None,
            viewer_note: String::new(),
            viewer_generation: 0,
            video_pts_ms: 0,
            video_duration_ms: 0,
            video_playing: false,
            video_buffering: false,
            video_ended: false,
            video_drag_ms: None,
            video_start_ms: 0,
            video_volume: 1.0,
            media_jobs: MediaJobs::new(),
            connect_rx: None,
            sync_ui_at: None,
            sync_ui_dirty: false,
            connector: Arc::new(Mutex::new(ConnectorSupervisor::new())),
            lock_prefs: lock_prefs.clone(),
            last_activity: Instant::now(),
            was_minimized: false,
            settings_phrase: String::new(),
            settings_phrase_confirm: String::new(),
            idle_mins_buf: idle_mins_string(lock_prefs.idle_lock_secs),
            thumb_retry: HashMap::new(),
            thumb_order: VecDeque::new(),
            thumb_retain: HashSet::new(),
            playback_checkpoint: Instant::now(),
            selected: Vec::new(),
            select_anchor: None,
            focus_index: None,
            playback_watch: PlaybackWatch::default(),
            watch_started: Instant::now(),
            viewed_queued: false,
            last_grid_cols: 4,
        }
    }
}

impl eframe::App for GalleryApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_connect_job(ctx);
        self.poll_media_jobs(ctx);
        self.poll_import(ctx);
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
        self.save_playback();
        self.persist_active_viewport();
        if let Some(session) = &self.session {
            session.revoke();
        }
        self.media_jobs = MediaJobs::new();
        if let Ok(mut supervisor) = self.connector.try_lock() {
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
                    let _ = session.set_active_source(SourceKind::Local);
                    let _ = self.lock_prefs.save(&self.vault_root);
                    Ok(session)
                }
                Err(e) => Err(e),
            }
        };

        match result {
            Ok(session) => {
                let kind = session
                    .active_source()
                    .ok()
                    .flatten()
                    .filter(|kind| matches!(kind, SourceKind::Local | SourceKind::Tato))
                    .unwrap_or(SourceKind::Local);
                let session = match session.for_source(kind) {
                    Ok(session) => session,
                    Err(error) => {
                        self.status = format!("Could not open the library: {error}");
                        return;
                    }
                };
                self.source = kind;
                self.viewports.hydrate_from_session(kind, &session);
                self.session = Some(session);
                self.refresh_counts();
                self.refresh_download_rows();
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
        self.thumb_retain.clear();
        if ctx.input(|i| i.key_pressed(egui::Key::Escape))
            && !matches!(self.overlay, Overlay::Viewer | Overlay::None)
        {
            self.overlay = Overlay::None;
            self.settings_phrase.clear();
            self.settings_phrase_confirm.clear();
        } else if ctx.input(|i| i.key_pressed(egui::Key::Escape))
            && matches!(self.overlay, Overlay::None)
            && !self.selected.is_empty()
        {
            self.clear_selection();
        }
        if matches!(self.overlay, Overlay::None)
            && matches!(
                self.destination,
                Destination::Library | Destination::Saved | Destination::Downloads
            )
        {
            self.handle_grid_keys(ctx);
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
        if self.thumb_retain.is_empty() {
            self.media_jobs
                .retain_thumbnails(&self.thumb_retain, &self.thumb_retain);
        }
    }

    fn nav_destinations(&mut self, ui: &mut egui::Ui) {
        for dest in Destination::ALL {
            if nav_button(
                ui,
                dest,
                self.destination == dest && !matches!(self.overlay, Overlay::Settings),
            ) {
                self.switch_destination(ui.ctx(), dest);
            }
        }
    }

    fn switch_destination(&mut self, ctx: &egui::Context, dest: Destination) {
        if dest == self.destination && matches!(self.overlay, Overlay::None) {
            return;
        }
        let leaving = self.destination;
        if matches!(self.overlay, Overlay::Viewer) {
            self.close_viewer();
        }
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
            self.connect_tato(ctx, false);
        }
    }

    fn destination_body(&mut self, ui: &mut egui::Ui) {
        match self.destination {
            Destination::Library => self.library_page(ui),
            Destination::Saved => {
                self.directory_header(ui, "Saved", self.source.label());
                if self.prepare_grid(MediaScope::Saved) == 0 {
                    if empty_block(
                        ui,
                        "No saved items",
                        "Mark a photo or video as a favorite in the viewer.",
                        &[("Browse library", Action::Browse)],
                    )
                    .is_some()
                    {
                        self.switch_destination(ui.ctx(), Destination::Library);
                    }
                } else {
                    self.media_grid(ui, MediaScope::Saved);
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

        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.offline_tab, false, "Queue");
            ui.selectable_value(&mut self.offline_tab, true, "Available offline");
        });
        ui.add_space(12.);
        if self.offline_tab {
            if self.prepare_grid(MediaScope::Offline) == 0 {
                empty_block(
                    ui,
                    "No offline media",
                    "Save a photo or video to open it offline.",
                    &[],
                );
            } else {
                self.media_grid(ui, MediaScope::Offline);
            }
            return;
        }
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
            .and_then(|session| {
                session
                    .catalog()
                    .count_media(MediaScope::Offline, "", false)
                    .ok()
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
                self.switch_destination(ui.ctx(), Destination::Library);
            }
            return;
        }

        let live = self.download_running && pending > 0;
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
        let transfer = self.download_transfer.clone();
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
        self.library_header(ui);
        let count = self.prepare_grid(MediaScope::Library);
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
        if count == 0
            && view.search.trim().is_empty()
            && view.filter.active_count() == 0
            && !view.videos_only
        {
            if self.connect_rx.is_some() {
                ui.vertical_centered(|ui| {
                    ui.add_space(48.);
                    ui.spinner();
                    ui.add_space(12.);
                    ui.label(
                        RichText::new("Updating library…")
                            .size(14.)
                            .color(color(theme::MUTED)),
                    );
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
                self.run_action(ui.ctx(), action);
            }
        } else {
            self.media_grid(ui, MediaScope::Library);
        }
        self.selection_bar(ui);
    }

    fn media_grid(&mut self, ui: &mut egui::Ui, scope: MediaScope) {
        let dest = self.destination;
        let total = self.prepare_grid(scope);
        if total == 0 {
            if empty_block(
                ui,
                "No matches",
                "Try another name or remove the current filters.",
                &[("Clear filters", Action::ClearSearch)],
            )
            .is_some()
            {
                self.run_action(ui.ctx(), Action::ClearSearch);
            }
            return;
        }
        let view = self.viewports.view(self.source, dest);
        let filter = {
            let mut filter = view.filter.clone();
            filter.query = view.search.clone();
            if view.videos_only && filter.type_filter == 0 {
                filter.type_filter = 2;
            }
            filter
        };
        let gap = 6.;
        let width = ui.available_width().floor().max(60.);
        let cols = ((width + gap) / 164.).floor().max(1.) as usize;
        self.last_grid_cols = cols;
        let side = ((width - gap * (cols - 1) as f32) / cols as f32).max(1.);
        let pitch = side + gap;
        let Some(grid) = self.grid.as_mut() else {
            return;
        };
        let Some(session) = &self.session else { return };
        let mut scroll = view.scroll_offset;
        if grid.tile_pitch != pitch {
            if view.anchor_id > 0 {
                let position = session
                    .catalog()
                    .library_position(scope, &filter, view.anchor_channel, view.anchor_id)
                    .ok()
                    .flatten()
                    .unwrap_or(view.list_position);
                let anchored = (position.max(0) as usize).min(total - 1);
                scroll = (anchored / cols) as f32 * pitch + view.anchor_offset.clamp(0., pitch);
            }
            grid.tile_pitch = pitch;
        }
        let mut open = None;
        let mut select_click: Option<(usize, MediaItem, bool, bool)> = None;
        let mut needed_thumbs: Vec<MediaItem> = Vec::new();
        let mut visible_keys = HashSet::new();
        let mut painted_end = 0usize;
        let mut query_error = None;
        ui.spacing_mut().item_spacing = Vec2::splat(gap);
        let output = egui::ScrollArea::vertical()
            .id_salt(("media-grid", self.source.key(), dest))
            .vertical_scroll_offset(scroll)
            .auto_shrink([false, false])
            .show_rows(ui, side, total.div_ceil(cols), |ui, rows| {
                let start = (rows.start * cols).min(total);
                let end = (rows.end * cols).min(total);
                if start >= end {
                    return;
                }
                painted_end = end;
                if start < grid.first || end > grid.first + grid.items.len() {
                    let first = start / 128 * 128;
                    let limit = (end - first).max(128);
                    match session.catalog().query_library(
                        scope,
                        &filter,
                        limit as i64,
                        first as i64,
                    ) {
                        Ok(rows) => {
                            grid.first = first;
                            grid.items = rows.iter().map(|row| row.item.clone()).collect();
                            grid.rows = rows;
                        }
                        Err(error) => {
                            query_error = Some(error);
                            return;
                        }
                    }
                }
                let first = start.saturating_sub(grid.first).min(grid.items.len());
                let last = end.saturating_sub(grid.first).min(grid.items.len());
                let mut tile_index = first;
                for row in grid.items[first..last].chunks(cols) {
                    ui.horizontal(|ui| {
                        for item in row {
                            let index = grid.first + tile_index;
                            tile_index += 1;
                            let mark = grid.rows.get(tile_index.saturating_sub(1)).cloned();
                            let selected = self
                                .selected
                                .iter()
                                .any(|chosen| chosen.cache_key() == item.cache_key());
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
                            visible_keys.insert(key.clone());
                            if self.thumb_textures.contains_key(&key) {
                                // Touch LRU via fields only — avoid &mut self while grid is borrowed.
                                if let Some(pos) = self.thumb_order.iter().position(|k| k == &key) {
                                    self.thumb_order.remove(pos);
                                    self.thumb_order.push_back(key.clone());
                                }
                            } else if !self.thumb_miss.contains_key(&key)
                                && !self.thumb_textures.contains_key(&key)
                                && self.thumb_fallback.get(&key) != Some(&ThumbFallback::AfterSync)
                                && !self.media_jobs.thumb_inflight(&key)
                                && thumb_retry_due(ui.ctx(), self.thumb_retry.get(&key))
                            {
                                // Inline thumb_wanted — grid is already mutably borrowed.
                                needed_thumbs.push(item.clone());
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
                            if selected {
                                p.rect_filled(rect, 8., Color32::from_black_alpha(90));
                                let badge =
                                    egui::Rect::from_center_size(rect.center(), Vec2::splat(28.));
                                p.circle_filled(badge.center(), 14., color(theme::ACCENT));
                                draw(p, Icon::Check, badge.center(), 14., color(theme::ON_ACCENT));
                            }
                            if mark.as_ref().is_some_and(LibraryRow::show_viewed_mark) {
                                let seen = egui::Rect::from_min_size(
                                    rect.min + Vec2::splat(8.),
                                    egui::vec2(58., 20.),
                                );
                                p.rect_filled(seen, 4., Color32::from_black_alpha(200));
                                p.text(
                                    seen.center(),
                                    egui::Align2::CENTER_CENTER,
                                    "Viewed",
                                    egui::FontId::proportional(11.),
                                    color(theme::TEXT),
                                );
                            }
                            if let Some(mark) = mark.as_ref().filter(|row| row.in_progress()) {
                                let bar = egui::Rect::from_min_max(
                                    rect.left_bottom() + egui::vec2(0., -3.),
                                    rect.right_bottom(),
                                );
                                p.rect_filled(bar, 0., Color32::from_black_alpha(120));
                                let fill = egui::Rect::from_min_size(
                                    bar.min,
                                    egui::vec2(
                                        bar.width() * f32::from(mark.progress_percent()) / 100.,
                                        bar.height(),
                                    ),
                                );
                                p.rect_filled(fill, 0., color(theme::ACCENT));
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
                                let mods = ui.input(|i| i.modifiers);
                                select_click = Some((
                                    index,
                                    item.clone(),
                                    mods.ctrl || mods.command,
                                    mods.shift,
                                ));
                            }
                            if response.secondary_clicked() {
                                select_click = Some((index, item.clone(), true, false));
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
        let viewport = self.viewports.view_mut(self.source, dest);
        viewport.scroll_offset = output.state.offset.y;
        let row = (viewport.scroll_offset / pitch).floor().max(0.) as usize;
        let index = (row * cols).min(total - 1);
        if let Some(item) = index
            .checked_sub(grid.first)
            .and_then(|index| grid.items.get(index))
        {
            viewport.anchor_channel = item.channel;
            viewport.anchor_id = item.id;
            viewport.list_position = index as i64;
            viewport.anchor_offset = (viewport.scroll_offset - row as f32 * pitch).max(0.);
        }
        if let Some(error) = query_error {
            self.toast = format!("Library query failed: {error}");
        }
        // Prefetch a couple of rows below the viewport (Android idle +6 items).
        let mut nearby_keys = HashSet::new();
        if let Some(grid) = self.grid.as_ref() {
            let ahead_end = (painted_end + cols * THUMB_PREFETCH_ROWS)
                .min(grid.first + grid.items.len())
                .min(total);
            if painted_end < ahead_end {
                let from = painted_end.saturating_sub(grid.first);
                let to = ahead_end.saturating_sub(grid.first).min(grid.items.len());
                for item in &grid.items[from..to] {
                    let key = item.cache_key();
                    if !visible_keys.contains(&key)
                        && self.thumb_wanted(ui.ctx(), &key)
                        && !self.thumb_fallback.contains_key(&key)
                        && !self.media_jobs.thumb_inflight(&key)
                    {
                        needed_thumbs.push(item.clone());
                    }
                    nearby_keys.insert(key);
                }
            }
        }
        self.media_jobs
            .retain_thumbnails(&visible_keys, &nearby_keys);
        self.thumb_retain = visible_keys;
        if let Some((index, item, toggle, range)) = select_click {
            if range || toggle || !self.selected.is_empty() {
                self.apply_select_click(index, item, range);
            } else {
                self.focus_index = Some(index);
                self.open_viewer(ui.ctx(), item);
            }
        } else if let Some(item) = open {
            self.open_viewer(ui.ctx(), item);
        } else {
            self.prefetch_thumbs(ui.ctx(), needed_thumbs);
        }
        if matches!(scope, MediaScope::Saved | MediaScope::Offline) {
            self.selection_bar(ui);
        }
    }

    fn library_header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.set_height(TOUCH);
            ui.label(RichText::new("Library").size(24.).color(color(theme::TEXT)));
            if ui.available_width() > 430. && self.media_count > 0 {
                ui.label(
                    RichText::new(format!("{} items", self.media_count))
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
                    self.connect_tato(ui.ctx(), false);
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
            let active = view.filter.active_count();
            let label_owned = if view.filter.videos_only() || view.videos_only {
                if active > 1 {
                    format!("Videos · {active}")
                } else {
                    "Videos".into()
                }
            } else if active > 0 {
                format!("Filters · {active}")
            } else {
                "Filters".into()
            };
            let label = label_owned.as_str();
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
                view.reset_position();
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
                    view.reset_position();
                }
            }
            if tool(
                ui,
                Icon::Tune,
                label,
                view.filter.active_count() > 0 || view.videos_only,
                false,
            )
            .clicked()
            {
                self.overlay = Overlay::Filters;
            }
        });
        ui.horizontal(|ui| {
            if quiet_button(
                ui,
                if self.selected.is_empty() {
                    "Select"
                } else {
                    "Selecting"
                },
            )
            .clicked()
            {
                let index = self.focus_index.unwrap_or(0);
                if let Some(item) = self.item_at(index) {
                    self.apply_select_click(index, item, false);
                }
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
                self.connect_tato(ui.ctx(), true);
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
                if !self.source.is_local() {
                    let offline = self
                        .session
                        .as_ref()
                        .is_some_and(|s| s.catalog().is_offline(&item).unwrap_or(false));
                    if offline {
                        if tool(ui, Icon::Close, "Remove offline copy", false, true).clicked() {
                            self.send_download(DownloadCommand::RemoveOffline(item.clone()));
                        }
                    } else if tool(ui, Icon::Download, "Save offline", true, true).clicked() {
                        self.enqueue_offline(item.clone());
                    }
                }
                if let Some(session) = self.session.as_ref() {
                    let favorite = session.catalog().favorite(&item).unwrap_or(false);
                    let label = if favorite {
                        "Remove favorite"
                    } else {
                        "Add favorite"
                    };
                    if ui
                        .selectable_label(favorite, if favorite { "★" } else { "☆" })
                        .on_hover_text(label)
                        .clicked()
                    {
                        match session.catalog().set_favorite(&item, !favorite) {
                            Ok(()) => {
                                self.grid = None;
                                self.refresh_counts();
                            }
                            Err(error) => {
                                self.toast = format!("Could not change favorite: {error}")
                            }
                        }
                    }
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
        let (bounds, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width().max(1.), ui.available_height().max(1.)),
            Sense::hover(),
        );
        let (stage, controls) = viewer_rects(bounds, is_video);
        if is_video {
            let dpi = ui.ctx().pixels_per_point();
            self.media_jobs.set_video_render_size(
                (stage.width() * dpi).max(1.).round() as u32,
                (stage.height() * dpi).max(1.).round() as u32,
            );
        }
        if let Some(tex) = &self.viewer_texture {
            let size = tex.size_vec2();
            let scale = (stage.width() / size.x)
                .min(stage.height() / size.y)
                .min(4.);
            let show = egui::Rect::from_center_size(stage.center(), size * scale);
            egui::Image::new((tex.id(), show.size())).paint_at(ui, show);
        }
        let failed = self.viewer_note.starts_with("Playback failed");
        if failed || (self.viewer_texture.is_none() && self.viewer_note == "Vault locked.") {
            let mut overlay = ui.new_child(egui::UiBuilder::new().max_rect(stage.shrink(16.)));
            overlay.set_clip_rect(ui.clip_rect().intersect(stage));
            overlay.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(&self.viewer_note).color(color(theme::TEXT)));
                    if failed && ui.button("Retry").clicked() {
                        if let Some(item) = self.viewer_item.clone() {
                            let position = self.video_pts_ms;
                            self.open_viewer(ui.ctx(), item);
                            if position > 0 {
                                self.request_video_seek_ms(position);
                            }
                        }
                    }
                });
            });
        } else if self.viewer_texture.is_none() || (is_video && self.video_buffering) {
            let spinner = egui::Rect::from_center_size(stage.center(), egui::vec2(28., 28.));
            let mut overlay = ui.new_child(egui::UiBuilder::new().max_rect(spinner));
            overlay.set_clip_rect(ui.clip_rect().intersect(stage));
            overlay.put(spinner, egui::Spinner::new());
        }
        if let Some(controls) = controls {
            let mut bar = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(controls)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            bar.set_clip_rect(ui.clip_rect().intersect(controls));
            let ui = &mut bar;
            let (icon, label) = if self.video_playing {
                (Icon::Pause, "Pause")
            } else {
                (Icon::Play, "Play")
            };
            if tool(ui, icon, label, true, true).clicked() {
                if self.video_playing {
                    self.pause_video();
                } else {
                    self.play_video(ui.ctx());
                }
            }
            if tool(ui, Icon::Restart, "Restart", false, true).clicked() {
                self.request_video_seek_ms(0);
            }
            let audio = if self.video_volume > 0. {
                "Mute"
            } else {
                "Unmute"
            };
            if ui.button(audio).clicked() {
                self.video_volume = if self.video_volume > 0. { 0. } else { 1. };
                self.media_jobs.set_video_volume(self.video_volume);
            }
            let position = self.video_drag_ms.unwrap_or(self.video_pts_ms);
            ui.label(
                RichText::new(format_timestamp_ms(position))
                    .monospace()
                    .size(14.),
            );
            let duration = self.video_duration_ms.max(1);
            let mut value = position.min(duration);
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
            let remaining_width = ui.available_width();
            ui.spacing_mut().slider_width = (remaining_width - label_width - 22.).max(12.);
            let scrub = ui.add_enabled(
                self.video_duration_ms > 0,
                egui::Slider::new(&mut value, 0..=duration)
                    .show_value(false)
                    .trailing_fill(true),
            );
            if scrub.drag_stopped() || (scrub.changed() && !scrub.dragged()) {
                self.video_drag_ms = None;
                self.request_video_seek_ms(value);
            } else if scrub.dragged() {
                self.video_drag_ms = Some(value);
            }
            ui.label(
                RichText::new(duration_text)
                    .monospace()
                    .size(14.)
                    .color(color(theme::MUTED)),
            );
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
        self.directory_header(ui, "Filter and sort", self.source.label());
        let mut reset = false;
        let mut done = false;
        {
            let view = self.viewports.view_mut(self.source, Destination::Library);
            egui::ScrollArea::vertical().show(ui, |ui| {
                filter_combo(
                    ui,
                    "File type",
                    &mut view.filter.type_filter,
                    &[(0, "All files"), (1, "Images"), (2, "Videos")],
                );
                filter_combo(
                    ui,
                    "Sort order",
                    &mut view.filter.sort,
                    &[
                        (0, "Newest first"),
                        (1, "Oldest first"),
                        (2, "Largest first"),
                        (3, "Smallest first"),
                        (4, "Longest videos first"),
                        (5, "Name · A–Z"),
                        (6, "Last opened"),
                    ],
                );
                filter_combo(
                    ui,
                    "Archive",
                    &mut view.filter.archive,
                    &[
                        (0, "Library"),
                        (1, "Archived only"),
                        (2, "Include archived"),
                    ],
                );
                filter_combo(
                    ui,
                    "Watch status",
                    &mut view.filter.watched,
                    &[(0, "All"), (1, "Unwatched videos"), (2, "Watched videos")],
                );
                filter_combo(
                    ui,
                    "Availability",
                    &mut view.filter.availability,
                    &[(0, "All"), (1, "Saved offline"), (2, "Not saved")],
                );
                ui.checkbox(&mut view.filter.duplicates, "Duplicates only");
                ui.add_space(8.);
                ui.label(RichText::new("Date").size(14.).color(color(theme::MUTED)));
                ui.horizontal_wrapped(|ui| {
                    if quiet_button(ui, "Any time").clicked() {
                        apply_date_preset(&mut view.filter, 0);
                    }
                    if quiet_button(ui, "Last 7 days").clicked() {
                        apply_date_preset(&mut view.filter, 1);
                    }
                    if quiet_button(ui, "Last 30 days").clicked() {
                        apply_date_preset(&mut view.filter, 2);
                    }
                    if quiet_button(ui, "This year").clicked() {
                        apply_date_preset(&mut view.filter, 3);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("From");
                    ui.add(egui::DragValue::new(&mut view.filter.from).speed(3600));
                    ui.label("Until");
                    ui.add(egui::DragValue::new(&mut view.filter.until).speed(3600));
                });
                ui.label(
                    RichText::new("Date values are unix seconds, matching Android.")
                        .size(12.)
                        .color(color(theme::MUTED)),
                );
                filter_combo(
                    ui,
                    "Orientation",
                    &mut view.filter.shape,
                    &[(0, "Any"), (1, "Landscape"), (2, "Portrait"), (3, "Square")],
                );
                filter_combo(
                    ui,
                    "Format",
                    &mut view.filter.format,
                    &[
                        (0, "Any"),
                        (1, "JPEG"),
                        (2, "PNG"),
                        (3, "WebP"),
                        (4, "GIF"),
                        (5, "MP4"),
                        (6, "WebM"),
                        (7, "MKV"),
                    ],
                );
                ui.label(
                    RichText::new("Size (MiB)")
                        .size(14.)
                        .color(color(theme::MUTED)),
                );
                let mut min_mib = view.filter.min_bytes / 1_048_576;
                let mut max_mib = view.filter.max_bytes / 1_048_576;
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut min_mib)
                            .prefix("Min ")
                            .range(0..=1_000_000),
                    );
                    ui.add(
                        egui::DragValue::new(&mut max_mib)
                            .prefix("Max ")
                            .range(0..=1_000_000),
                    );
                });
                view.filter.min_bytes = min_mib.saturating_mul(1_048_576);
                view.filter.max_bytes = max_mib.saturating_mul(1_048_576);
                ui.label(
                    RichText::new("Duration (seconds)")
                        .size(14.)
                        .color(color(theme::MUTED)),
                );
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut view.filter.min_seconds).prefix("Min "));
                    ui.add(egui::DragValue::new(&mut view.filter.max_seconds).prefix("Max "));
                });
                if let Err(error) = view.filter.check() {
                    ui.label(RichText::new(error.to_string()).color(color(theme::MUTED)));
                }
                view.videos_only = view.filter.videos_only();
            });
        }
        ui.add_space(16.);
        ui.horizontal(|ui| {
            if quiet_button(ui, "Reset").clicked() {
                reset = true;
            }
            if accent_button(ui, "Done", egui::vec2(120., TOUCH)).clicked() {
                done = true;
            }
        });
        if reset {
            let view = self.viewports.view_mut(self.source, Destination::Library);
            view.filter = LibraryFilter::default();
            view.videos_only = false;
            view.reset_position();
        }
        if done {
            let view = self.viewports.view_mut(self.source, Destination::Library);
            if view.filter.check().is_ok() {
                view.reset_position();
                self.overlay = Overlay::None;
                self.persist_active_viewport();
            } else {
                self.toast = "Review the ranges and filters.".into();
            }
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
        if self.import_rx.is_some() {
            return;
        }
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let path = PathBuf::from(self.import_path.trim());
        if path.as_os_str().is_empty() {
            self.toast = "Choose the path to a photo or video.".into();
            return;
        }
        let access = session.worker_access();
        let cancel = self.media_jobs.background_cancel();
        let (tx, rx) = mpsc::channel();
        self.import_rx = Some(rx);
        self.toast = "Importing into the encrypted vault…".into();
        thread::spawn(move || {
            let result = access.open().and_then(|session| {
                session
                    .for_source(SourceKind::Local)?
                    .import_local_file(&path, &cancel)
            });
            let _ = tx.send(result);
        });
    }

    fn poll_import(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.import_rx.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(item)) => {
                self.import_rx = None;
                self.select_source(SourceKind::Local);
                self.grid = None;
                self.refresh_counts();
                self.overlay = Overlay::None;
                self.import_path.clear();
                self.toast = format!("Imported {} into the vault.", item.name);
            }
            Ok(Err(error)) => {
                self.import_rx = None;
                self.toast = format!("Import failed: {error}");
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(50))
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.import_rx = None;
                self.toast = "Import worker stopped.".into();
            }
        }
    }

    fn select_source(&mut self, kind: SourceKind) {
        if kind == self.source || !matches!(kind, SourceKind::Local | SourceKind::Tato) {
            return;
        }
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let next = match session.for_source(kind) {
            Ok(next) => next,
            Err(error) => {
                self.toast = format!("Could not open source: {error}");
                return;
            }
        };
        self.close_viewer();
        self.persist_active_viewport();
        self.media_jobs = MediaJobs::new();
        self.connect_rx = None;
        self.sync_ui_at = None;
        self.sync_ui_dirty = false;
        self.import_rx = None;
        self.source = kind;
        let _ = next.set_active_source(kind);
        self.viewports.hydrate_from_session(kind, &next);
        self.session = Some(next);
        self.grid = None;
        self.thumb_textures.clear();
        self.thumb_miss.clear();
        self.thumb_fallback.clear();
        self.thumb_retry.clear();
        self.thumb_order.clear();
        self.thumb_retain.clear();
        self.download_notice.clear();
        self.download_transfer = None;
        self.download_running = false;
        self.refresh_counts();
        self.refresh_download_rows();
        self.toast.clear();
    }

    fn current_filter(&self) -> LibraryFilter {
        let view = self.viewports.view(self.source, self.destination);
        let mut filter = view.filter.clone();
        filter.query = view.search.clone();
        if view.videos_only && filter.type_filter == 0 {
            filter.type_filter = 2;
        }
        filter
    }

    fn prepare_grid(&mut self, scope: MediaScope) -> usize {
        let view = self.viewports.view(self.source, self.destination);
        let filter = self.current_filter();
        let filter_key = filter.key();
        if let Some(grid) = &self.grid {
            if grid.scope == scope && grid.filter_key == filter_key {
                return grid.total;
            }
        }
        let Some(session) = self.session.as_ref() else {
            return 0;
        };
        match session.catalog().count_library(scope, &filter) {
            Ok(total) => {
                let total = total.max(0) as usize;
                self.grid = Some(GridPage {
                    scope,
                    query: view.search,
                    videos_only: filter.videos_only(),
                    filter_key,
                    total,
                    first: 0,
                    items: Vec::new(),
                    rows: Vec::new(),
                    tile_pitch: 0.,
                });
                total
            }
            Err(error) => {
                self.toast = format!("Library query failed: {error}");
                0
            }
        }
    }

    fn thumb_wanted(&self, ctx: &egui::Context, key: &str) -> bool {
        !self.thumb_miss.contains_key(key)
            && !self.thumb_textures.contains_key(key)
            && thumb_retry_due(ctx, self.thumb_retry.get(key))
    }

    fn remember_thumb_texture(
        &mut self,
        key: String,
        texture: TextureHandle,
        retain: &HashSet<String>,
    ) {
        if let Some(pos) = self.thumb_order.iter().position(|k| k == &key) {
            self.thumb_order.remove(pos);
        }
        self.thumb_order.push_back(key.clone());
        self.thumb_textures.insert(key, texture);
        while self.thumb_order.len() > THUMB_TEXTURE_CAP {
            let Some(oldest) = self.thumb_order.front().cloned() else {
                break;
            };
            if retain.contains(&oldest) {
                // Keep visible tiles; rotate so we can still drop far-off ones.
                if self.thumb_order.iter().all(|k| retain.contains(k)) {
                    break;
                }
                self.thumb_order.pop_front();
                self.thumb_order.push_back(oldest);
                continue;
            }
            self.thumb_order.pop_front();
            self.thumb_textures.remove(&oldest);
        }
    }

    /// Fill the Android-sized grid preview pool as catalogue tiles appear.
    fn prefetch_thumbs(&mut self, ctx: &egui::Context, needed: Vec<MediaItem>) {
        if self.media_jobs.viewer_busy() {
            return;
        }
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let access = session.worker_access();
        let connector = Arc::clone(&self.connector);
        let syncing = self.connect_rx.is_some();
        for item in needed {
            if self.media_jobs.thumb_slots_free() == 0 {
                break;
            }
            let key = item.cache_key();
            let mode = match self.thumb_fallback.get(&key) {
                None => ThumbFetchMode::PreviewOnly,
                Some(ThumbFallback::Pending) if self.thumb_retain.contains(&key) => {
                    ThumbFetchMode::Fallback { syncing }
                }
                Some(_) => continue,
            };
            self.media_jobs
                .start_thumb(access.clone(), Arc::clone(&connector), item, mode, ctx);
        }
    }

    fn connect_tato(&mut self, ctx: &egui::Context, show_library: bool) {
        if self.connect_rx.is_some() {
            return;
        }
        let Some(_) = self.session.as_ref() else {
            self.toast = "Unlock the vault first.".into();
            return;
        };
        // Switch to Tato Library before paging so committed rows are visible
        // immediately (Android stays on the source while SyncService writes).
        let requested_from = self.source;
        if self.source != SourceKind::Tato {
            self.select_source(SourceKind::Tato);
            if self.source != SourceKind::Tato {
                return;
            }
            self.destination = Destination::Library;
        }
        if show_library && self.destination != Destination::Library {
            self.persist_active_viewport();
            self.destination = Destination::Library;
            self.overlay = Overlay::None;
        }
        let Some(session) = self.session.as_ref() else {
            self.toast = "Unlock the vault first.".into();
            return;
        };
        let access = session.worker_access();
        let (tx, rx) = mpsc::channel();
        self.media_jobs.cancel_thumbnails();
        self.thumb_miss.clear();
        self.thumb_fallback.clear();
        self.thumb_retry.clear();
        self.connect_rx = Some(rx);
        self.sync_ui_at = None;
        self.sync_ui_dirty = false;
        self.toast = "Connecting to Tato and updating the library…".into();
        let connector = Arc::clone(&self.connector);
        let cancel = self.media_jobs.background_cancel();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let progress_tx = tx.clone();
            let mut first_page = true;
            let result = access.open().and_then(|session| {
                let tato = session.for_source(SourceKind::Tato)?;
                let mut remote = IpcRemote::connect(&connector, Arc::clone(&cancel))?;
                remote.sync_catalog(
                    &tato,
                    &cancel,
                    |progress| {
                        let _ = progress_tx.send(ConnectEvent::Progress {
                            channels: progress.channels,
                            media: progress.media,
                        });
                        if first_page && progress.media > 0 {
                            first_page = false;
                            ctx.request_repaint();
                        }
                    },
                    || IpcRemote::connect(&connector, Arc::clone(&cancel)),
                )
            });
            let _ = tx.send(ConnectEvent::Done {
                requested_from,
                result,
            });
            ctx.request_repaint();
        });
    }

    fn poll_connect_job(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.connect_rx.as_ref() else {
            return;
        };
        let mut last_progress = None;
        let mut done = None;
        for event in rx.try_iter() {
            match event {
                ConnectEvent::Progress { channels, media } => {
                    last_progress = Some((channels, media));
                }
                ConnectEvent::Done {
                    requested_from,
                    result,
                } => {
                    done = Some((requested_from, result));
                }
            }
        }

        if let Some((channels, media)) = last_progress {
            self.toast = format!("Updating… {media} photos/videos across {channels} channels.");
            self.sync_ui_dirty |= media > 0;
        }

        if let Some((requested_from, result)) = done {
            self.connect_rx = None;
            self.sync_ui_at = None;
            self.sync_ui_dirty = false;
            self.thumb_miss.clear();
            self.thumb_retry.clear();
            for stage in self.thumb_fallback.values_mut() {
                *stage = ThumbFallback::Pending;
            }
            self.refresh_library_after_sync_progress();
            match result {
                Ok(SyncSummary {
                    channels,
                    media,
                    unavailable,
                }) => {
                    if requested_from == self.source
                        && self.source != SourceKind::Tato
                        && !matches!(self.overlay, Overlay::Viewer)
                    {
                        self.select_source(SourceKind::Tato);
                        self.destination = Destination::Library;
                    }
                    self.toast = if unavailable == 0 {
                        format!("Synced {media} photos/videos across {channels} channels.")
                    } else {
                        format!("Sync incomplete. Updated {media} photos/videos. {channels} channels completed. {unavailable} dialogs unavailable.")
                    };
                }
                Err(error) => self.toast = format!("Sync failed: {error}"),
            }
            ctx.request_repaint();
            return;
        }

        let mut next_poll = std::time::Duration::from_millis(100);
        if self.sync_ui_dirty {
            let remaining = self
                .sync_ui_at
                .map(|at| SYNC_UI_DEBOUNCE.saturating_sub(at.elapsed()))
                .unwrap_or_default();
            if remaining.is_zero() {
                self.refresh_library_after_sync_progress();
                self.sync_ui_at = Some(Instant::now());
                self.sync_ui_dirty = false;
            } else {
                next_poll = next_poll.min(remaining);
            }
        }
        ctx.request_repaint_after(next_poll);
    }

    fn open_viewer(&mut self, ctx: &egui::Context, item: MediaItem) {
        self.clear_thumb_status(&item.cache_key());
        self.save_playback();
        self.media_jobs.cancel_viewer();
        self.viewer_generation = 0;
        self.toast.clear();
        self.viewer_texture = None;
        self.viewer_note.clear();
        if let Some(session) = self.session.as_ref() {
            let _ = session.catalog().mark_opened(&item);
        }
        self.playback_watch = PlaybackWatch::default();
        self.watch_started = Instant::now();
        self.viewed_queued = item.is_video()
            && self
                .session
                .as_ref()
                .and_then(|session| session.catalog().library_row(&item).ok().flatten())
                .is_some_and(|row| row.viewed);
        self.video_start_ms = self
            .session
            .as_ref()
            .and_then(|session| session.catalog().playback_position(&item).ok().flatten())
            .unwrap_or(0);
        self.video_pts_ms = self.video_start_ms;
        self.playback_checkpoint = Instant::now();
        self.video_duration_ms = u64::from(item.duration).saturating_mul(1000);
        self.playback_watch.duration(self.video_duration_ms);
        self.video_playing = item.is_video();
        self.video_buffering = item.is_video();
        self.video_ended = false;
        self.video_drag_ms = None;
        self.viewer_item = Some(item);
        self.overlay = Overlay::Viewer;
        self.try_start_viewer(ctx);
    }

    fn try_start_viewer(&mut self, ctx: &egui::Context) {
        let Some(item) = self.viewer_item.clone() else {
            return;
        };
        if !self.unlocked {
            self.viewer_note = "Vault locked.".into();
            return;
        }
        if self.media_jobs.viewer_busy() || self.session.is_none() {
            self.viewer_note = WAIT_FOR_MEDIA.into();
            return;
        }
        let Some(session) = self.session.as_ref() else {
            return;
        };
        self.viewer_note.clear();
        self.viewer_generation = self.media_jobs.open_viewer(
            session.worker_access(),
            Arc::clone(&self.connector),
            item,
            self.video_start_ms,
            self.video_playing,
            self.video_volume,
            ctx.clone(),
        );
    }

    fn request_video_seek_ms(&mut self, target_ms: u64) {
        if !self.viewer_item.as_ref().is_some_and(MediaItem::is_video) {
            return;
        }
        self.video_start_ms = target_ms;
        self.video_ended = false;
        self.video_buffering = true;
        self.playback_watch.reset_sample();
        self.media_jobs.seek_video(target_ms);
    }

    fn play_video(&mut self, ctx: &egui::Context) {
        if self.video_ended {
            self.request_video_seek_ms(0);
        }
        self.video_playing = true;
        self.media_jobs.set_video_playing(true);
        if !self.media_jobs.viewer_busy() {
            self.video_start_ms = self.video_pts_ms;
            self.try_start_viewer(ctx);
        }
    }

    fn pause_video(&mut self) {
        self.video_playing = false;
        self.media_jobs.set_video_playing(false);
    }

    fn save_playback(&self) {
        if let (Some(session), Some(item)) = (&self.session, &self.viewer_item) {
            if item.is_video() && self.video_duration_ms > 0 && self.viewer_texture.is_some() {
                let _ = session.catalog().save_playback(
                    item,
                    self.video_pts_ms,
                    self.video_duration_ms,
                    self.video_ended,
                );
            }
        }
    }

    fn close_viewer(&mut self) {
        self.save_playback();
        self.media_jobs.cancel_viewer();
        self.overlay = Overlay::None;
        self.viewer_item = None;
        self.viewer_texture = None;
        self.viewer_note.clear();
        self.video_pts_ms = 0;
        self.video_duration_ms = 0;
        self.video_playing = false;
        self.video_buffering = false;
        self.video_ended = false;
        self.video_drag_ms = None;
        self.playback_watch = PlaybackWatch::default();
        self.viewed_queued = false;
        self.grid = None;
        // The grid reads its per-source scroll offset when the viewer closes.
    }

    fn refresh_library_after_sync_progress(&mut self) {
        self.refresh_counts();
        if self.destination != Destination::Library {
            return;
        }
        let view = self.viewports.view(self.source, Destination::Library);
        let Some(session) = self.session.as_ref() else {
            self.grid = None;
            return;
        };
        let mut filter = view.filter.clone();
        filter.query = view.search.clone();
        if view.videos_only && filter.type_filter == 0 {
            filter.type_filter = 2;
        }
        let Ok(total) = session
            .catalog()
            .count_library(MediaScope::Library, &filter)
        else {
            self.grid = None;
            return;
        };
        let total = total.max(0) as usize;
        if let Some(grid) = self.grid.as_mut() {
            if grid.scope == MediaScope::Library && grid.filter_key == filter.key() {
                grid.total = total;
                // Rows from another channel can change the order inside this
                // window. Re-query them while retaining textures and scroll.
                grid.items.clear();
                grid.rows.clear();
                return;
            }
        }
        self.grid = None;
    }

    fn clear_thumb_status(&mut self, key: &str) {
        self.thumb_retry.remove(key);
        self.thumb_miss.remove(key);
        self.thumb_fallback.remove(key);
    }

    fn apply_thumb_outcome(&mut self, ctx: &egui::Context, out: ThumbOutcome) {
        let key = out.cache_key;
        let prior = self.thumb_retry.get(&key).map(|(n, _)| *n).unwrap_or(0);
        match disposition_for_thumb_result(&out.image, prior) {
            ThumbDisposition::Ready => {
                self.clear_thumb_status(&key);
                if let Ok(Some(img)) = out.image {
                    if let Some(texture) = texture_from_rgba(ctx, "grid-thumbnail", &img) {
                        let retain = self.thumb_retain.clone();
                        self.remember_thumb_texture(key, texture, &retain);
                    }
                }
            }
            ThumbDisposition::Ignore => {}
            ThumbDisposition::SoftRetry { attempt, after } => {
                self.thumb_miss.remove(&key);
                self.thumb_retry
                    .insert(key, (attempt, Instant::now() + after));
                ctx.request_repaint_after(after);
            }
            ThumbDisposition::Absent => {
                self.thumb_retry.remove(&key);
                match out.mode {
                    ThumbFetchMode::PreviewOnly => {
                        self.thumb_fallback.insert(key, ThumbFallback::Pending);
                    }
                    ThumbFetchMode::Fallback { syncing: true } => {
                        let stage = if self.connect_rx.is_some() {
                            ThumbFallback::AfterSync
                        } else {
                            ThumbFallback::Pending
                        };
                        self.thumb_fallback.insert(key, stage);
                    }
                    ThumbFetchMode::Fallback { syncing: false } => {
                        self.thumb_fallback.remove(&key);
                        self.thumb_miss.insert(key, ());
                    }
                }
            }
            ThumbDisposition::HardMiss => {
                self.thumb_retry.remove(&key);
                self.thumb_fallback.remove(&key);
                self.thumb_miss.insert(key, ());
            }
        }
    }

    fn poll_media_jobs(&mut self, ctx: &egui::Context) {
        while let Some(out) = self.media_jobs.poll_thumb() {
            self.apply_thumb_outcome(ctx, out);
        }

        while let Some(out) = self.media_jobs.poll_viewer() {
            match out {
                ViewerOutcome::Video(update) => {
                    if update.generation != self.viewer_generation
                        || !matches!(self.overlay, Overlay::Viewer)
                        || self.viewer_note == WAIT_FOR_MEDIA
                    {
                        continue;
                    }
                    if let Some(frame) = update.frame {
                        if let Some(image) = rgba_color_image(&frame) {
                            if let Some(texture) = &mut self.viewer_texture {
                                texture.set(image, TextureOptions::LINEAR);
                            } else {
                                self.viewer_texture = Some(ctx.load_texture(
                                    "viewer-frame",
                                    image,
                                    TextureOptions::LINEAR,
                                ));
                            }
                        }
                    }
                    self.video_pts_ms = update.position_ms;
                    if update.duration_ms > 0 {
                        self.video_duration_ms = update.duration_ms;
                    }
                    self.video_buffering = update.buffering;
                    self.video_ended = update.ended;
                    self.playback_watch.duration(self.video_duration_ms);
                    if !self.viewed_queued
                        && self.playback_watch.sample(
                            self.watch_started.elapsed().as_millis() as u64,
                            self.video_pts_ms,
                            self.video_playing && !self.video_buffering,
                        )
                    {
                        if let (Some(session), Some(item)) = (&self.session, &self.viewer_item) {
                            let _ = session.catalog().mark_viewed(item, true);
                            self.viewed_queued = true;
                        }
                    }
                    if update.ended {
                        let was_playing = self.video_playing;
                        self.video_playing = false;
                        if was_playing {
                            self.save_playback();
                        }
                    } else if self.playback_checkpoint.elapsed().as_secs() >= 5 {
                        self.save_playback();
                        self.playback_checkpoint = Instant::now();
                    }
                    ctx.request_repaint();
                }
                ViewerOutcome::Done { generation, result } => {
                    if generation != self.viewer_generation
                        || !matches!(self.overlay, Overlay::Viewer)
                    {
                        continue;
                    }
                    match result {
                        ViewerResult::Image(img) => {
                            if let Some(item) = &self.viewer_item {
                                self.clear_thumb_status(&item.cache_key());
                            }
                            if let Some(tex) = texture_from_rgba(ctx, "viewer", &img) {
                                self.viewer_texture = Some(tex);
                                self.viewer_note.clear();
                            } else {
                                self.viewer_note =
                                    "Image decoded but texture upload failed.".into();
                            }
                        }
                        ViewerResult::Stopped => {}
                        ViewerResult::Failed(e) => {
                            self.video_playing = false;
                            self.video_buffering = false;
                            self.viewer_note = format!("Playback failed: {e}");
                        }
                    }
                    ctx.request_repaint();
                }
            }
        }

        let mut changed_downloads = false;
        while let Some(outcome) = self.media_jobs.poll_download() {
            self.download_transfer = outcome.transfer;
            self.download_running = outcome.running;
            if let Some(notice) = outcome.notice {
                if matches!(self.overlay, Overlay::Viewer) {
                    self.toast = notice.clone();
                }
                self.download_notice = notice;
            }
            changed_downloads = true;
        }
        if changed_downloads {
            if self.offline_tab && self.destination == Destination::Downloads {
                self.grid = None;
            }
            self.refresh_counts();
            self.refresh_download_rows();
        }

        if matches!(self.overlay, Overlay::Viewer)
            && self.viewer_note == WAIT_FOR_MEDIA
            && self.session.is_some()
            && !self.media_jobs.viewer_busy()
        {
            self.try_start_viewer(ctx);
        }

        if self.media_jobs.thumb_busy() || self.connect_rx.is_some() {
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
        self.save_playback();
        self.persist_active_viewport();
        self.connect_rx = None;
        self.sync_ui_at = None;
        self.sync_ui_dirty = false;
        self.import_rx = None;
        if let Some(session) = self.session.take() {
            session.revoke();
        }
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
        self.download_transfer = None;
        self.download_running = false;
        self.overlay = Overlay::None;
        self.grid = None;
        self.thumb_textures.clear();
        self.thumb_miss.clear();
        self.thumb_fallback.clear();
        self.thumb_order.clear();
        self.thumb_retry.clear();
        self.thumb_retain.clear();
        self.media_jobs = MediaJobs::new();
        self.viewer_item = None;
        self.viewer_texture = None;
        self.viewer_note.clear();
        self.video_pts_ms = 0;
        self.video_duration_ms = 0;
        self.video_playing = false;
        self.video_buffering = false;
        self.video_ended = false;
        self.video_drag_ms = None;
        self.clear_selection();
        self.playback_watch = PlaybackWatch::default();
        self.viewed_queued = false;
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
            .and_then(|s| s.catalog().list_downloads(1_000, 0).ok())
            .unwrap_or_default();
    }

    fn tick_downloads(&mut self, ctx: &egui::Context) {
        if let Some(session) = &self.session {
            self.media_jobs.start_downloads(
                session.worker_access(),
                Arc::clone(&self.connector),
                ctx.clone(),
            );
        }
    }

    fn send_download(&mut self, command: DownloadCommand) {
        if !self.media_jobs.download_command(command) {
            self.toast = "Downloads are unavailable. Reopen the library and try again.".into();
        }
    }

    fn enqueue_offline(&mut self, item: MediaItem) {
        self.send_download(DownloadCommand::Enqueue(item));
    }

    fn pause_all_downloads(&mut self) {
        self.send_download(DownloadCommand::PauseAll);
    }

    fn resume_all_downloads(&mut self) {
        self.send_download(DownloadCommand::ResumeAll);
    }

    fn cancel_all_downloads(&mut self) {
        self.send_download(DownloadCommand::CancelAll);
    }

    fn apply_download_action(&mut self, action: DlAction) {
        use DownloadCommand::*;
        let command = match action {
            DlAction::Pause(ch, id) => Pause(ch, id),
            DlAction::Resume(ch, id) => Resume(ch, id),
            DlAction::Remove(ch, id) => Cancel(ch, id),
            DlAction::Prioritize(ch, id) => Prioritize(ch, id),
        };
        self.send_download(command);
    }

    fn clear_selection(&mut self) {
        self.selected.clear();
        self.select_anchor = None;
    }

    fn grid_scope(&self) -> Option<MediaScope> {
        match self.destination {
            Destination::Library => Some(MediaScope::Library),
            Destination::Saved => Some(MediaScope::Saved),
            Destination::Downloads if self.offline_tab => Some(MediaScope::Offline),
            _ => None,
        }
    }

    fn item_at(&self, index: usize) -> Option<MediaItem> {
        if let Some(grid) = self.grid.as_ref() {
            if let Some(item) = index
                .checked_sub(grid.first)
                .and_then(|offset| grid.items.get(offset))
            {
                return Some(item.clone());
            }
        }
        let scope = self.grid_scope()?;
        let session = self.session.as_ref()?;
        session
            .catalog()
            .query_library(scope, &self.current_filter(), 1, index as i64)
            .ok()
            .and_then(|rows| rows.into_iter().next().map(|row| row.item))
    }

    fn apply_select_click(&mut self, index: usize, item: MediaItem, range: bool) {
        self.focus_index = Some(index);
        if range {
            if let Some(anchor) = self.select_anchor {
                let (start, end) = if anchor <= index {
                    (anchor, index)
                } else {
                    (index, anchor)
                };
                for at in start..=end {
                    if self.selected.len() >= SELECT_LIMIT {
                        self.toast = format!("Select up to {SELECT_LIMIT} items.");
                        break;
                    }
                    if let Some(next) = self.item_at(at) {
                        if !self
                            .selected
                            .iter()
                            .any(|chosen| chosen.cache_key() == next.cache_key())
                        {
                            self.selected.push(next);
                        }
                    }
                }
                return;
            }
        }
        if let Some(pos) = self
            .selected
            .iter()
            .position(|chosen| chosen.cache_key() == item.cache_key())
        {
            self.selected.remove(pos);
        } else if self.selected.len() >= SELECT_LIMIT {
            self.toast = format!("Select up to {SELECT_LIMIT} items.");
            return;
        } else {
            self.selected.push(item);
        }
        self.select_anchor = Some(index);
    }

    fn select_all_visible(&mut self) {
        let Some(scope) = self.grid_scope() else {
            return;
        };
        let Some(session) = self.session.as_ref() else {
            return;
        };
        match session
            .catalog()
            .query_library(scope, &self.current_filter(), SELECT_LIMIT as i64, 0)
        {
            Ok(rows) => {
                self.selected = rows.into_iter().map(|row| row.item).collect();
                self.select_anchor = self.selected.first().map(|_| 0);
                self.toast = if self.selected.len() == SELECT_LIMIT {
                    format!("Selected the first {SELECT_LIMIT} items.")
                } else {
                    format!("Selected {} items.", self.selected.len())
                };
            }
            Err(error) => self.toast = format!("Could not select items: {error}"),
        }
    }

    fn download_selected(&mut self) {
        let items = self.selected.clone();
        if items.is_empty() {
            return;
        }
        for item in items {
            self.enqueue_offline(item);
        }
        self.toast = format!(
            "Queued {} item(s) for offline download.",
            self.selected.len()
        );
        self.clear_selection();
        self.refresh_counts();
        self.refresh_download_rows();
    }

    fn mark_selected_viewed(&mut self) {
        let items = self.selected.clone();
        let Some(session) = self.session.as_ref() else {
            return;
        };
        for item in &items {
            let _ = session.catalog().mark_opened(item);
            if item.is_video() {
                let _ = session.catalog().mark_viewed(item, true);
            }
        }
        self.grid = None;
        self.toast = format!("Marked {} item(s) as viewed.", items.len());
    }

    fn favorite_selected(&mut self) {
        let items = self.selected.clone();
        let Some(session) = self.session.as_ref() else {
            return;
        };
        for item in &items {
            let _ = session.catalog().set_favorite(item, true);
        }
        self.grid = None;
        self.refresh_counts();
        self.toast = format!("Saved {} item(s).", items.len());
    }

    fn archive_selected(&mut self) {
        let items = self.selected.clone();
        let Some(session) = self.session.as_ref() else {
            return;
        };
        for item in &items {
            let _ = session.catalog().set_archived(item, true);
        }
        self.clear_selection();
        self.grid = None;
        self.refresh_counts();
        self.toast = format!("Archived {} item(s).", items.len());
    }

    fn selection_bar(&mut self, ui: &mut egui::Ui) {
        if self.selected.is_empty() {
            return;
        }
        ui.add_space(8.);
        Frame::none()
            .fill(color(theme::SURFACE_RAISED))
            .inner_margin(Margin::symmetric(12., 8.))
            .rounding(12.)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("{} selected", self.selected.len()))
                            .size(15.)
                            .color(color(theme::TEXT)),
                    );
                    if accent_button(ui, "Download", egui::vec2(110., TOUCH)).clicked() {
                        self.download_selected();
                    }
                    if quiet_button(ui, "Favorite").clicked() {
                        self.favorite_selected();
                    }
                    if quiet_button(ui, "Mark viewed").clicked() {
                        self.mark_selected_viewed();
                    }
                    if quiet_button(ui, "Archive").clicked() {
                        self.archive_selected();
                    }
                    if quiet_button(ui, "Select all").clicked() {
                        self.select_all_visible();
                    }
                    if quiet_button(ui, "Clear").clicked() {
                        self.clear_selection();
                    }
                });
            });
    }

    fn handle_grid_keys(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() {
            return;
        }
        let total = self.grid.as_ref().map(|grid| grid.total).unwrap_or(0);
        if total == 0 {
            return;
        }
        let cols = self.last_grid_cols.max(1);
        if ctx.input(|i| i.modifiers.command || i.modifiers.ctrl)
            && ctx.input(|i| i.key_pressed(egui::Key::A))
        {
            self.select_all_visible();
            return;
        }
        let mut focus = self.focus_index.unwrap_or(0).min(total - 1);
        let mut moved = false;
        if ctx.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
            focus = (focus + 1).min(total - 1);
            moved = true;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
            focus = focus.saturating_sub(1);
            moved = true;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
            focus = (focus + cols).min(total - 1);
            moved = true;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
            focus = focus.saturating_sub(cols);
            moved = true;
        }
        if moved {
            self.focus_index = Some(focus);
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Space)) {
            if let Some(item) = self.item_at(self.focus_index.unwrap_or(focus)) {
                self.apply_select_click(self.focus_index.unwrap_or(focus), item, false);
            }
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
            if let Some(item) = self.item_at(self.focus_index.unwrap_or(focus)) {
                self.open_viewer(ctx, item);
            }
        }
    }

    fn run_action(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Browse => self.switch_destination(ctx, Destination::Library),
            Action::ConnectTato => self.connect_tato(ctx, true),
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
                view.filter = LibraryFilter::default();
                view.reset_position();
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
    rgba_color_image(img).map(|color| ctx.load_texture(name, color, TextureOptions::LINEAR))
}

fn viewer_rects(bounds: egui::Rect, is_video: bool) -> (egui::Rect, Option<egui::Rect>) {
    if !is_video {
        return (bounds, None);
    }
    let bottom = (bounds.bottom() - 8.).max(bounds.top());
    let top = (bottom - TOUCH).max(bounds.top());
    let controls = egui::Rect::from_min_max(
        egui::pos2(bounds.left(), top),
        egui::pos2(bounds.right(), bottom),
    );
    let stage = egui::Rect::from_min_max(
        bounds.min,
        egui::pos2(bounds.right(), (top - 8.).max(bounds.top())),
    );
    (stage, Some(controls))
}

fn rgba_color_image(img: &RgbaImage) -> Option<ColorImage> {
    let w = img.width as usize;
    let h = img.height as usize;
    if w == 0 || h == 0 || img.pixels.len() != w.checked_mul(h)?.checked_mul(4)? {
        return None;
    }
    Some(ColorImage::from_rgba_unmultiplied([w, h], &img.pixels))
}

fn thumb_retry_due(ctx: &egui::Context, retry: Option<&(u8, Instant)>) -> bool {
    let Some((_, ready_at)) = retry else {
        return true;
    };
    let remaining = ready_at.saturating_duration_since(Instant::now());
    if !remaining.is_zero() {
        ctx.request_repaint_after(remaining);
    }
    remaining.is_zero()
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

fn filter_combo(ui: &mut egui::Ui, label: &str, value: &mut i32, options: &[(i32, &str)]) {
    let selected = options
        .iter()
        .find(|(choice, _)| *choice == *value)
        .map(|(_, name)| *name)
        .unwrap_or("Any");
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(14.).color(color(theme::MUTED)));
        egui::ComboBox::from_id_salt(label)
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for (choice, name) in options {
                    ui.selectable_value(value, *choice, *name);
                }
            });
    });
    ui.add_space(6.);
}

fn apply_date_preset(filter: &mut LibraryFilter, preset: i32) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let day = now - now.rem_euclid(86_400);
    match preset {
        0 => {
            filter.from = 0;
            filter.until = 0;
        }
        1 => {
            filter.from = day.saturating_sub(6 * 86_400);
            filter.until = day + 86_400;
        }
        2 => {
            filter.from = day.saturating_sub(29 * 86_400);
            filter.until = day + 86_400;
        }
        3 => {
            // Approximate year start as 365-day window ending tomorrow; close enough for comfort filters.
            filter.from = day.saturating_sub(364 * 86_400);
            filter.until = day + 86_400;
        }
        _ => {}
    }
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
    fn viewer_controls_are_anchored_below_the_video_area() {
        let bounds = egui::Rect::from_min_size(egui::pos2(35., 80.), egui::vec2(1000., 500.));
        let (stage, controls) = viewer_rects(bounds, true);
        let controls = controls.unwrap();
        assert_eq!(controls.bottom(), bounds.bottom() - 8.);
        assert_eq!(controls.height(), TOUCH);
        assert!(stage.bottom() < controls.top());
        assert_eq!(stage.top(), bounds.top());
    }

    #[test]
    fn searchable_gallery_grid_loads_a_page_and_restores_anchor() {
        let ctx = egui::Context::default();
        let root = std::env::temp_dir().join(format!(
            "gallery-grid-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let mut app = GalleryApp::with_context(&ctx, root.clone());
        let session = VaultSession::create(&root, b"4242", None).unwrap();
        let channel = session.catalog().ensure_channel("test", "Fixture").unwrap();
        for id in 1..=200 {
            session
                .catalog()
                .upsert_media(&MediaItem {
                    id,
                    channel,
                    name: format!("Fixture {id:03}"),
                    mime: "image/png".into(),
                    size: 0,
                    date: id,
                    width: 1,
                    height: 1,
                    duration: 0,
                    revision: "v1".into(),
                    content_key: String::new(),
                })
                .unwrap();
        }
        app.session = Some(session);
        app.source = SourceKind::Tato;
        app.unlocked = true;
        app.refresh_counts();
        let view = app.viewports.view_mut(app.source, app.destination);
        view.search = "fixture".into();
        view.anchor_channel = channel;
        view.anchor_id = 5;
        view.list_position = 195;
        let visible = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(850., 500.));
        let frame = ctx.run(
            egui::RawInput {
                screen_rect: Some(visible),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| app.media_grid(ui, MediaScope::Library));
            },
        );
        assert!(!frame.shapes.is_empty());
        let grid = app.grid.as_ref().unwrap();
        assert_eq!(grid.total, 200);
        assert!(grid.first > 0 && grid.items.len() < grid.total);
        let view = app.viewports.view(app.source, app.destination);
        assert!(view.anchor_id > 0 && view.anchor_id < 40);
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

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
    fn thumbnails_try_cached_fallback_during_sync_and_retry_it_afterward() {
        let ctx = egui::Context::default();
        let root =
            std::env::temp_dir().join(format!("gallery-thumb-lifecycle-{}", std::process::id()));
        let mut app = GalleryApp::with_context(&ctx, root);
        let (tx, rx) = mpsc::channel();
        app.connect_rx = Some(rx);

        let key = "fixture:1:1:v1";
        let absent = |mode| ThumbOutcome {
            cache_key: key.into(),
            image: Ok(None),
            mode,
        };
        app.apply_thumb_outcome(&ctx, absent(ThumbFetchMode::PreviewOnly));
        assert_eq!(app.thumb_fallback[key], ThumbFallback::Pending);
        app.apply_thumb_outcome(&ctx, absent(ThumbFetchMode::Fallback { syncing: true }));
        assert_eq!(app.thumb_fallback[key], ThumbFallback::AfterSync);
        assert!(!app.thumb_miss.contains_key(key));

        tx.send(ConnectEvent::Done {
            requested_from: SourceKind::Tato,
            result: Ok(SyncSummary {
                channels: 1,
                media: 1,
                unavailable: 0,
            }),
        })
        .unwrap();
        app.poll_connect_job(&ctx);
        assert_eq!(app.thumb_fallback[key], ThumbFallback::Pending);

        // A queued cache-only result may reach the UI just after Done.
        app.apply_thumb_outcome(&ctx, absent(ThumbFetchMode::Fallback { syncing: true }));
        assert_eq!(app.thumb_fallback[key], ThumbFallback::Pending);
        assert!(!app.thumb_miss.contains_key(key));
        app.apply_thumb_outcome(&ctx, absent(ThumbFetchMode::Fallback { syncing: false }));
        assert!(!app.thumb_fallback.contains_key(key));
        assert!(app.thumb_miss.contains_key(key));
    }

    #[test]
    fn sync_refresh_reloads_the_visible_rows_even_without_another_event() {
        let ctx = egui::Context::default();
        let root = std::env::temp_dir().join(format!("gallery-sync-grid-{}", std::process::id()));
        let session = VaultSession::create(&root, b"4242", None).unwrap();
        let channel = session.catalog().ensure_channel("test", "Fixture").unwrap();
        let mut item = MediaItem {
            id: 1,
            channel,
            name: "Fixture".into(),
            mime: "image/png".into(),
            size: 0,
            date: 1,
            width: 1,
            height: 1,
            duration: 0,
            revision: "v1".into(),
            content_key: String::new(),
        };
        session.catalog().upsert_media(&item).unwrap();
        let mut app = GalleryApp::with_context(&ctx, root.clone());
        app.source = SourceKind::Tato;
        app.session = Some(session);
        assert_eq!(app.prepare_grid(MediaScope::Library), 1);
        let grid = app.grid.as_mut().unwrap();
        grid.tile_pitch = 100.;
        grid.items.push(item.clone());
        grid.rows.push(LibraryRow {
            item: item.clone(),
            viewed: false,
            favorite: false,
            later: false,
            archived: false,
            opened: false,
            position_ms: 0,
            duration_ms: 0,
            completed: false,
        });
        item.id = 2;
        item.date = 2;
        app.session
            .as_ref()
            .unwrap()
            .catalog()
            .upsert_media(&item)
            .unwrap();

        let (tx, rx) = mpsc::channel();
        app.connect_rx = Some(rx);
        app.sync_ui_at = Some(Instant::now() + SYNC_UI_DEBOUNCE);
        tx.send(ConnectEvent::Progress {
            channels: 1,
            media: 2,
        })
        .unwrap();
        app.poll_connect_job(&ctx);
        assert!(app.sync_ui_dirty);
        assert_eq!(app.grid.as_ref().unwrap().items[0].id, 1);

        app.sync_ui_at = Some(Instant::now() - SYNC_UI_DEBOUNCE);
        app.poll_connect_job(&ctx);
        let grid = app.grid.as_ref().unwrap();
        assert!(!app.sync_ui_dirty);
        assert_eq!(grid.total, 2);
        assert!(grid.items.is_empty());
        assert_eq!(grid.tile_pitch, 100.);
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
