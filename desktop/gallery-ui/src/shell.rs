use std::path::PathBuf;

use eframe::egui::{self, Color32, Frame, Margin, RichText, Rounding, Sense, Stroke, TextEdit, Vec2};
use gallery_core::{theme, vault_exists, Destination, VaultError, VaultSession};

/// Approximate DESIGN.md rail breakpoint (600 dp) in egui points.
const RAIL_MIN_WIDTH: f32 = 600.0;
const RAIL_WIDTH: f32 = 148.0;

enum Screen {
    Unlock,
    Shell,
}

pub struct GalleryApp {
    destination: Destination,
    screen: Screen,
    vault_root: PathBuf,
    pin: String,
    status: String,
    unlocked: bool,
    /// Held after unlock so smoke tests can prove the vault is live (catalog setting).
    session: Option<VaultSession>,
    channel_count: i64,
}

impl GalleryApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_design_theme(&cc.egui_ctx);
        let vault_root = default_vault_root();
        let exists = vault_exists(&vault_root);
        Self {
            destination: Destination::Library,
            screen: Screen::Unlock,
            vault_root,
            pin: String::new(),
            status: if exists {
                "Enter PIN to unlock the local vault.".into()
            } else {
                "Choose a PIN to create the encrypted vault on this device.".into()
            },
            unlocked: false,
            session: None,
            channel_count: 0,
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
                    ui.add(edit);
                    ui.add_space(16.0);

                    let exists = vault_exists(&self.vault_root);
                    let label = if exists { "Unlock" } else { "Create vault" };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(label)
                                    .color(color(theme::ON_ACCENT))
                                    .size(15.0),
                            )
                            .fill(color(theme::ACCENT))
                            .min_size(Vec2::new(240.0, 36.0)),
                        )
                        .clicked()
                    {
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
                    let _ = session.catalog().upsert_channel(1, "On this device", "");
                    Ok(session)
                }
                Err(e) => Err(e),
            }
        };

        match result {
            Ok(session) => {
                self.channel_count = session.catalog().channel_count().unwrap_or(0);
                self.session = Some(session);
                self.unlocked = true;
                self.pin.clear();
                self.status.clear();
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

    fn shell_ui(&mut self, ctx: &egui::Context) {
        let wide = ctx.screen_rect().width() >= RAIL_MIN_WIDTH;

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
                    for dest in Destination::ALL {
                        if nav_button(ui, dest, self.destination == dest) {
                            self.destination = dest;
                        }
                        ui.add_space(4.0);
                    }
                    ui.add_space(24.0);
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Lock")
                                    .size(13.0)
                                    .color(color(theme::MUTED)),
                            )
                            .fill(Color32::TRANSPARENT),
                        )
                        .clicked()
                    {
                        self.lock();
                    }
                });
        } else {
            egui::TopBottomPanel::bottom("nav_bar")
                .exact_height(64.0)
                .frame(panel_frame())
                .show(ctx, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        for dest in Destination::ALL {
                            if nav_button(ui, dest, self.destination == dest) {
                                self.destination = dest;
                            }
                        }
                    });
                });
        }

        egui::CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(color(theme::SURFACE))
                    .inner_margin(Margin::same(24.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(
                        RichText::new(self.destination.label())
                            .size(24.0)
                            .color(color(theme::TEXT)),
                    );
                    if self.destination == Destination::Library {
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new("On this device")
                                .size(14.0)
                                .color(color(theme::MUTED)),
                        );
                    }
                });
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(24.0);
                if self.unlocked {
                    ui.label(
                        RichText::new(format!(
                            "Vault unlocked · {} channel(s) in catalog",
                            self.channel_count
                        ))
                        .size(13.0)
                        .color(color(theme::ACCENT)),
                    );
                    ui.add_space(16.0);
                }
                empty_state(ui, self.destination);
            });
    }

    fn lock(&mut self) {
        self.session = None;
        self.unlocked = false;
        self.channel_count = 0;
        self.pin.clear();
        self.status = "Vault locked. Enter PIN to unlock.".into();
        self.screen = Screen::Unlock;
    }
}

fn default_vault_root() -> PathBuf {
    if let Ok(custom) = std::env::var("GALLERY_VAULT") {
        return PathBuf::from(custom);
    }
    dirs_next_data()
}

/// Minimal XDG / Windows-ish data dir without pulling an extra crate if possible.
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

fn empty_state(ui: &mut egui::Ui, destination: Destination) {
    let (title, body) = match destination {
        Destination::Library => (
            "Nothing here yet",
            "Import local files or set up a source. Connectors stay in a separate process.",
        ),
        Destination::Saved => (
            "No saved items",
            "Favorites and saved media will show up here once the library is in use.",
        ),
        Destination::Downloads => (
            "No downloads",
            "Offline copies queued from a source will appear in this tab.",
        ),
        Destination::Sources => (
            "No sources connected",
            "Tato and other connectors will register here over IPC. Gallery never dials the network.",
        ),
    };

    ui.label(RichText::new(title).size(18.0).color(color(theme::TEXT)));
    ui.add_space(8.0);
    ui.label(RichText::new(body).size(14.0).color(color(theme::MUTED)));
}

/// Returns true when the destination was clicked.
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

    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width().max(72.0), 40.0), Sense::click());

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
    style.visuals.widgets.noninteractive.fg_stroke =
        Stroke::new(1.0_f32, color(theme::TEXT));
    style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, color(theme::TEXT));
    style.visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, color(theme::ACCENT));
    style.visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, color(theme::ACCENT));
    style.visuals.selection.bg_fill = color(theme::SELECTED);
    style.visuals.selection.stroke = Stroke::new(1.0_f32, color(theme::ACCENT));
    style.visuals.widgets.inactive.bg_fill = color(theme::SURFACE_RAISED);
    style.visuals.widgets.hovered.bg_fill = color(theme::SELECTED);
    style.visuals.widgets.active.bg_fill = color(theme::SELECTED);
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    ctx.set_style(style);
}

fn color(c: theme::ColorRgb) -> Color32 {
    Color32::from_rgb(c.r, c.g, c.b)
}
