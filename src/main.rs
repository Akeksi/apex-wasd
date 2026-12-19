//! Apex WASD: analog W/A/S/D from a SteelSeries Apex Pro as a virtual Xbox controller.
#![windows_subsystem = "windows"]

mod config;
mod engine;
mod hook;
mod raster;
mod window;

use config::{Config, Gamma, KEY_NAMES, PAUSE_KEYS};
use egui::{self, Align2, Color32, CornerRadius, FontId, RichText, Sense, Stroke, Vec2};
use engine::{Calibration, Shared, Step};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, MessageBoxW, SetForegroundWindow, ShowWindow, MB_ICONERROR, SW_RESTORE, SW_SHOWNORMAL,
};

const TITLE: &str = "Apex WASD";
const DRIVER_URL: &str = "https://github.com/nefarius/ViGEmBus/releases/latest";
const BG: Color32 = Color32::from_rgb(24, 27, 33);
const CARD: Color32 = Color32::from_rgb(33, 37, 45);
const TRACK: Color32 = Color32::from_rgb(52, 58, 69);
const TEXT: Color32 = Color32::from_rgb(236, 239, 244);
const MUTED: Color32 = Color32::from_rgb(163, 171, 184);
const ORANGE: Color32 = Color32::from_rgb(255, 138, 61);
const GREEN: Color32 = Color32::from_rgb(94, 204, 137);
const RED: Color32 = Color32::from_rgb(255, 120, 112);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// False when a copy is already running; that window is brought forward instead.
fn first_instance() -> bool {
    unsafe {
        // The handle is kept for the life of the process on purpose.
        CreateMutexW(std::ptr::null(), 0, wide("Local\\ApexWasdMapper").as_ptr());
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return true;
        }
        let hwnd = FindWindowW(std::ptr::null(), wide(TITLE).as_ptr());
        if !hwnd.is_null() {
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
        }
        false
    }
}

fn main() {
    if !first_instance() {
        return;
    }
    let (cfg, message) = Config::load();
    apply_hook_settings(&cfg);
    let shared = Arc::new(Mutex::new(Shared::new(cfg.clone())));
    hook::start();
    engine::start(shared.clone());

    let ctx = egui::Context::default();
    style(&ctx);
    let app = App { shared, cfg, message, dirty: false, view: View::default() };
    if let Err(e) = window::run(TITLE, [440.0, 770.0], ctx, app) {
        let text = format!("The window couldn't be opened: {e}");
        unsafe { MessageBoxW(std::ptr::null_mut(), wide(&text).as_ptr(), wide(TITLE).as_ptr(), MB_ICONERROR) };
    }
}

/// Opens a web page in the default browser.
fn open_url(url: &str) {
    unsafe {
        ShellExecuteW(std::ptr::null_mut(), wide("open").as_ptr(), wide(url).as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL)
    };
}

fn apply_hook_settings(cfg: &Config) {
    hook::PAUSE_VK.store(cfg.pause_key().1, Relaxed);
    hook::BLOCK.store(cfg.block_digital_wasd, Relaxed);
    hook::SOUND.store(cfg.sound, Relaxed);
}

fn style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    // Only these shapes rely on smooth texture scaling, which the CPU drawing skips.
    ctx.tessellation_options_mut(|o| o.prerasterized_discs = false);
    ctx.style_mut_of(egui::Theme::Dark, |s| {
        s.visuals.panel_fill = BG;
        s.visuals.override_text_color = Some(TEXT);
        s.visuals.selection.bg_fill = ORANGE;
        s.visuals.slider_trailing_fill = true;
        s.visuals.widgets.inactive.bg_fill = TRACK;
        s.visuals.widgets.inactive.weak_bg_fill = TRACK;
        s.spacing.item_spacing = Vec2::new(8.0, 8.0);
        s.spacing.button_padding = Vec2::new(12.0, 6.0);
        for font in s.text_styles.values_mut() {
            font.size = font.size.max(13.0);
        }
    });
}

struct App {
    shared: Arc<Mutex<Shared>>,
    cfg: Config,
    message: Option<String>,
    dirty: bool,
    view: View,
}

/// What is on screen, rounded to what can be seen so that sensor noise doesn't redraw.
#[derive(Clone, Default, PartialEq)]
struct View {
    travel: [f32; 4],
    out: config::Output,
    hz: f32,
    paused: bool,
    error: Option<String>,
    pad_missing: bool,
    calibration: Option<Calibration>,
}

impl window::Ui for App {
    fn poll(&mut self) -> bool {
        let fine = |v: f32| (v * 200.0).round() / 200.0;
        let view = {
            let mut s = self.shared.lock().unwrap();
            if std::mem::take(&mut s.calibrated) {
                self.cfg.sensor_index = s.cfg.sensor_index;
                self.cfg.rest = s.cfg.rest;
                self.cfg.full = s.cfg.full;
                self.message = Some("Calibration saved.".into());
                self.dirty = true;
            }
            View {
                travel: s.travel.map(fine),
                out: config::Output { steer: fine(s.out.steer), throttle: fine(s.out.throttle), brake: fine(s.out.brake) },
                hz: (s.hz / 5.0).round() * 5.0,
                paused: hook::PAUSED.load(Relaxed),
                error: s.sensor_error.clone().or_else(|| s.pad_error.clone()).or_else(|| {
                    hook::HOOK_FAILED.load(Relaxed).then(|| "Windows refused the keyboard hook, so keys can't be blocked.".into())
                }),
                pad_missing: s.pad_error.is_some(),
                calibration: s.calibration.clone(),
            }
        };
        // The calibration bar runs on time, so it always needs the next frame.
        let changed = view != self.view || view.calibration.is_some();
        self.view = view;
        changed
    }

    fn draw(&mut self, ctx: &egui::Context) {
        self.poll();
        let view = self.view.clone();
        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG).inner_margin(16)).show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                self.status(ui, &view);
                ui.add_space(4.0);
                if let Some(c) = &view.calibration {
                    self.calibration(ui, c);
                } else {
                    live(ui, &view);
                    ui.add_space(4.0);
                    self.settings(ui);
                    ui.label(RichText::new(concat!("Version ", env!("CARGO_PKG_VERSION"))).color(MUTED));
                }
            });
        });
        // Save once the mouse is up, not on every step of a slider drag.
        if self.dirty && !ctx.input(|i| i.pointer.any_down()) {
            self.save();
        }
    }
}

impl App {
    fn save(&mut self) {
        self.dirty = false;
        if let Err(e) = self.cfg.save() {
            self.message = Some(e);
        }
    }

    fn status(&mut self, ui: &mut egui::Ui, view: &View) {
        let paused = view.paused;
        let key = self.cfg.pause_key().0;
        let (colour, title, detail) = if let Some(e) = &view.error {
            (RED, "Not working", e.clone())
        } else if view.calibration.is_some() {
            (ORANGE, "Calibrating", "Analog output is off until this is done.".into())
        } else if paused {
            (MUTED, "Paused", format!("W A S D type normally. {key} resumes."))
        } else if view.hz == 0.0 {
            (MUTED, "Starting", "Connecting to the keyboard.".into())
        } else {
            (GREEN, "Analog on", format!("{key} pauses, also in game. {:.0} readings/s.", view.hz))
        };
        ui.horizontal(|ui| {
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
            ui.painter().circle_filled(dot.center(), 6.0, colour);
            ui.label(RichText::new(title).size(22.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (label, fill, text) = if paused { ("Resume", ORANGE, BG) } else { ("Pause", TRACK, TEXT) };
                let button = egui::Button::new(RichText::new(label).size(15.0).strong().color(text)).fill(fill);
                if ui.add_enabled(view.calibration.is_none(), button.min_size(Vec2::new(96.0, 34.0))).clicked() {
                    hook::toggle_pause();
                }
            });
        });
        ui.label(RichText::new(detail).color(if view.error.is_some() { RED } else { MUTED }));
        if view.pad_missing && ui.button("Get the ViGEmBus driver").clicked() {
            open_url(DRIVER_URL);
        }
        if let Some(m) = &self.message {
            ui.label(RichText::new(m).color(ORANGE));
        }
    }

    fn calibration(&mut self, ui: &mut egui::Ui, c: &Calibration) {
        card(ui, |ui| {
            let text = match c.step {
                Step::Rest => "Take your hands off the keyboard".to_owned(),
                Step::Press(k) => format!("Press {} all the way down and hold it", KEY_NAMES[k]),
                Step::Hold(k) => format!("Keep holding {}", KEY_NAMES[k]),
                Step::Release(k) => format!("Let go of {}", KEY_NAMES[k]),
                Step::Done => "Done".to_owned(),
            };
            ui.label(RichText::new(text).size(18.0).strong());
            bar(ui, c.progress(Instant::now()), false);
            if let Some(n) = &c.note {
                ui.label(RichText::new(n).color(ORANGE));
            }
            if ui.button("Cancel").clicked() {
                self.shared.lock().unwrap().calibration = None;
            }
        });
    }

    fn settings(&mut self, ui: &mut egui::Ui) {
        let before = self.cfg.clone();
        card(ui, |ui| {
            ui.label(RichText::new("Feel").size(15.0).strong());
            let c = &mut self.cfg;
            let curve = "1.00 follows the key. Higher is gentler at the start of the press, lower reacts sooner.";
            slider(ui, "Steering curve", &mut c.gamma.steer, 0.4..=3.0, curve);
            slider(ui, "Throttle curve", &mut c.gamma.throttle, 0.4..=3.0, curve);
            slider(ui, "Brake curve", &mut c.gamma.brake, 0.4..=3.0, curve);
            slider(ui, "Smoothing", &mut c.smoothing, 0.0..=0.9, "Evens out jitter, but adds a little delay.");
            slider(ui, "Skip game deadzone", &mut c.steer_antideadzone, 0.0..=0.3, "Raise this if light steering does nothing and the game has no deadzone setting.");
            if ui.button("Reset feel").clicked() {
                c.gamma = Gamma::default();
                c.smoothing = 0.0;
                c.steer_antideadzone = 0.0;
            }
        });
        ui.add_space(4.0);
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Pause key");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("pause_key").selected_text(self.cfg.pause_key().0).show_ui(ui, |ui| {
                        for (name, label, _) in PAUSE_KEYS {
                            ui.selectable_value(&mut self.cfg.toggle_key, name.to_owned(), label);
                        }
                    });
                });
            });
            ui.checkbox(&mut self.cfg.sound, "Beep when pausing and resuming");
            if ui.button("Calibrate keys").clicked() {
                self.message = None;
                self.shared.lock().unwrap().calibration = Some(Calibration::new(Instant::now()));
            }
        });
        if self.cfg != before {
            self.dirty = true;
            self.message = None;
            apply_hook_settings(&self.cfg);
            self.shared.lock().unwrap().cfg = self.cfg.clone();
        }
    }
}

fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(CARD).corner_radius(10).inner_margin(14).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
}

fn slider(ui: &mut egui::Ui, label: &str, value: &mut f32, range: std::ops::RangeInclusive<f32>, help: &str) {
    ui.horizontal(|ui| {
        let left = egui::Layout::left_to_right(egui::Align::Center);
        ui.allocate_ui_with_layout(Vec2::new(140.0, 20.0), left, |ui| {
            ui.set_min_width(140.0);
            ui.label(label).on_hover_text(help);
        });
        ui.spacing_mut().slider_width = (ui.available_width() - 70.0).max(80.0);
        ui.add(egui::Slider::new(value, range).fixed_decimals(2).step_by(0.05)).on_hover_text(help);
    });
}

/// A level bar; `centred` fills left or right from the middle for -1..1.
fn bar(ui: &mut egui::Ui, value: f32, centred: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 14.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(4), TRACK);
    let x = |t: f32| rect.left() + t * rect.width();
    let (from, to) = if centred { (0.5f32, 0.5 + value / 2.0) } else { (0.0, value) };
    let fill = egui::Rect::from_x_y_ranges(x(from.min(to))..=x(from.max(to)), rect.y_range());
    if fill.width() > 0.5 {
        p.rect_filled(fill, CornerRadius::same(4), ORANGE);
    }
    if centred {
        p.vline(rect.center().x, rect.y_range(), Stroke::new(2.0, TEXT));
    }
}

fn live(ui: &mut egui::Ui, view: &View) {
    card(ui, |ui| {
        for (label, value, centred) in [
            ("Steering", view.out.steer, true),
            ("Throttle", view.out.throttle, false),
            ("Brake", view.out.brake, false),
        ] {
            ui.horizontal(|ui| {
                ui.label(label);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let pct = (value * 100.0).round() as i32;
                    ui.label(RichText::new(format!("{pct}%")).monospace());
                });
            });
            bar(ui, value, centred);
        }
        ui.add_space(4.0);
        // How deep each key is, shown even while paused.
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 24.0) / 4.0;
            for (k, name) in KEY_NAMES.iter().enumerate() {
                let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 44.0), Sense::hover());
                let p = ui.painter();
                p.rect_filled(rect, CornerRadius::same(6), TRACK);
                let mut level = rect;
                level.set_top(rect.bottom() - 5.0);
                level.set_right(rect.left() + rect.width() * view.travel[k]);
                p.rect_filled(level, CornerRadius::same(2), GREEN);
                p.text(rect.center() - Vec2::new(0.0, 2.0), Align2::CENTER_CENTER, name, FontId::proportional(17.0), TEXT);
            }
        });
    });
}
