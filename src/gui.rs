//! egui/eframe GUI mirroring the original RapooGameDev pages.
//!
//! Modern dark look: rounded cards, a sidebar navigation and fixed
//! header/action bars. The visual style is installed once at startup in
//! [`run`]; the pages below only lay widgets out.
//!
//! eframe 0.38: implement `eframe::App` with `fn ui(&mut self, ui, frame)`.

use eframe::egui;

use crate::catalog::{Catalog, DeviceProfile};
use crate::device::{self, Device, Link};
use crate::eeprom::{BlockMap, Settings, DEBOUNCE_MS, STAGES};
use crate::firmware::{self, FirmwarePackage};
use crate::protocol::{code_to_hz, StatusReport, POLL_RATES};

// ---------------------------------------------------------------------------
// Palette — modern dark theme (navy background, blue accent).
// ---------------------------------------------------------------------------

const BG: egui::Color32 = egui::Color32::from_rgb(0x0d, 0x10, 0x17);
const PANEL: egui::Color32 = egui::Color32::from_rgb(0x14, 0x18, 0x22);
const CARD: egui::Color32 = egui::Color32::from_rgb(0x1a, 0x1f, 0x2b);
const CARD_HI: egui::Color32 = egui::Color32::from_rgb(0x23, 0x2a, 0x3a);
const STROKE: egui::Color32 = egui::Color32::from_rgb(0x2b, 0x33, 0x44);
const TEXT: egui::Color32 = egui::Color32::from_rgb(0xe8, 0xeb, 0xf2);
const WEAK: egui::Color32 = egui::Color32::from_rgb(0x8e, 0x99, 0xaf);
const ACCENT: egui::Color32 = egui::Color32::from_rgb(0x4c, 0x8d, 0xff);
const ACCENT_SOFT: egui::Color32 = egui::Color32::from_rgb(0x24, 0x3a, 0x63);
const OK: egui::Color32 = egui::Color32::from_rgb(0x4a, 0xde, 0x80);
const WARN: egui::Color32 = egui::Color32::from_rgb(0xfb, 0xbf, 0x24);
const ERR: egui::Color32 = egui::Color32::from_rgb(0xf8, 0x71, 0x71);

/// Corner radius for cards/panels.
const UI_RADIUS: u8 = 12;
/// Corner radius for interactive widgets (buttons, combos, sliders).
const WIDGET_RADIUS: u8 = 8;

fn radius(r: u8) -> egui::CornerRadius {
    egui::CornerRadius::same(r)
}

/// Pages of the app, mirroring the original tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Status,
    Dpi,
    Performance,
    Timing,
    Device,
    Firmware,
}

const TAB_NAMES: [(Tab, &str, &str); 6] = [
    (Tab::Status, "Status", "\u{25cf}"),
    (Tab::Dpi, "DPI", "\u{25c6}"),
    (Tab::Performance, "Performance", "\u{25b2}"),
    (Tab::Timing, "Timing", "\u{2666}"),
    (Tab::Device, "Device", "\u{25a0}"),
    (Tab::Firmware, "Firmware", "\u{2605}"),
];

/// Default DPI slider range (per-sensor tiers tighten it; the catalog's
/// default-config schema carries the real limits where known).
const DPI_MIN: u32 = 50;
const DPI_MAX: u32 = 30000;

pub struct RapooApp {
    // connection
    vid: u16,
    pid: u16,
    profile: DeviceProfile,
    device: Option<Device>,
    link: Option<Link>,

    // state
    settings: Settings,
    blocks: BlockMap,
    status: Option<StatusReport>,
    battery: Option<(u8, &'static str)>,
    fw_version: Option<u32>,
    error: Option<String>,
    log: Vec<String>,

    // ui
    tab: Tab,
    fw_package_path: String,
    fw_package: Option<FirmwarePackage>,
    busy: bool,
}

impl RapooApp {
    pub fn new() -> Self {
        let mut app = Self {
            vid: 0,
            pid: 0,
            profile: DeviceProfile::placeholder(),
            device: None,
            link: None,
            settings: Settings::default(),
            blocks: BlockMap::default(),
            status: None,
            battery: None,
            fw_version: None,
            error: None,
            log: vec![],
            tab: Tab::Status,
            fw_package_path: String::new(),
            fw_package: None,
            busy: false,
        };
        app.connect(false);
        app
    }

    fn log(&mut self, msg: impl Into<String>) {
        let m = msg.into();
        log::info!("{}", m);
        self.log.push(m);
        if self.log.len() > 200 {
            self.log.drain(..50);
        }
    }

    /// Connect to a device (wired preferred unless `want_dongle`).
    fn connect(&mut self, want_dongle: bool) {
        let catalog = match Catalog::load() {
            Ok(c) => c,
            Err(e) => {
                self.error = Some(format!("catalog: {e}"));
                return;
            }
        };
        match device::pick(&catalog, want_dongle) {
            Ok(found) => {
                self.vid = found.node.vid;
                self.pid = found.node.pid;
                self.profile = catalog.resolve(self.vid, self.pid);
                self.link = Some(found.link);
                match Device::open(&found, &self.profile.name) {
                    Ok(dev) => {
                        self.device = Some(dev);
                        self.refresh();
                        self.error = None;
                        self.log(format!(
                            "connected: {} ({:04x}:{:04x}) via {:?} on {}",
                            self.profile.name,
                            self.vid,
                            self.pid,
                            found.link,
                            found.node.path.display()
                        ));
                    }
                    Err(e) => {
                        self.error = Some(format!("open: {e}"));
                        self.device = None;
                    }
                }
            }
            Err(e) => {
                self.error = Some(format!("discover: {e}"));
                self.device = None;
            }
        }
    }

    /// Re-read blocks, settings, battery and firmware version.
    fn refresh(&mut self) {
        let Some(dev) = self.device.as_mut() else {
            return;
        };
        match dev.read_blocks() {
            Ok(blocks) => {
                self.settings = Settings::from_blocks(&blocks);
                self.blocks = blocks;
            }
            Err(e) => self.error = Some(format!("read settings: {e}")),
        }
        if let Ok(b) = dev.battery() {
            self.battery = Some(b);
        }
        if let Ok(v) = dev.firmware_version() {
            self.fw_version = Some(v);
        }
    }

    /// Write every changed block (read-modify-write over the snapshot).
    fn apply(&mut self) {
        self.busy = true;
        let after = self.settings.clone();
        let res = self
            .device
            .as_mut()
            .map(|dev| dev.write_settings(&self.blocks, &after));
        match res {
            Some(Ok(changed)) => {
                self.log(format!("applied {} block write(s)", changed.len()));
                self.refresh();
            }
            Some(Err(e)) => self.error = Some(format!("apply: {e}")),
            None => {}
        }
        self.busy = false;
    }
}

impl Default for RapooApp {
    fn default() -> Self {
        Self::new()
    }
}

impl eframe::App for RapooApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let err = self.error.take();
        self.header(ui);
        self.sidebar(ui);
        self.action_bar(ui);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(egui::Margin::same(18)),
            )
            .show(ui, |ui| {
                if let Some(err) = err {
                    self.error_banner(ui, &err);
                    ui.add_space(12.0);
                }
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        match self.tab {
                            Tab::Status => self.page_status(ui),
                            Tab::Dpi => self.page_dpi(ui),
                            Tab::Performance => self.page_performance(ui),
                            Tab::Timing => self.page_timing(ui),
                            Tab::Device => self.page_device(ui),
                            Tab::Firmware => self.page_firmware(ui),
                        }
                        if !self.log.is_empty() {
                            ui.add_space(14.0);
                            self.log_card(ui);
                        }
                    });
            });
    }
}

impl RapooApp {
    /// Fixed header: brand, device identity, live status pills, rescan.
    fn header(&mut self, ui: &mut egui::Ui) {
        let name = self.profile.name.clone();
        let vid = self.vid;
        let pid = self.pid;
        let link = self.link;
        let battery = self.battery;
        let fw = self.fw_version;
        let busy = self.busy;

        egui::Panel::top("header")
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::symmetric(18, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(ACCENT, egui::RichText::new("RAPOO").strong().size(17.0));
                    ui.separator();
                    ui.colored_label(TEXT, egui::RichText::new(&name).size(14.0));
                    ui.colored_label(
                        WEAK,
                        egui::RichText::new(format!("{:04x}:{:04x}", vid, pid))
                            .monospace()
                            .size(12.5),
                    );
                    ui.add_space(6.0);
                    match link {
                        Some(Link::Wired) => pill(ui, "WIRED · 0xFF", OK),
                        Some(Link::Dongle) => pill(ui, "2.4 GHz · 0xA5", ACCENT),
                        None => pill(ui, "NO DEVICE", WARN),
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Rescan").clicked() {
                            self.connect(false);
                        }
                        if busy {
                            ui.spinner();
                        }
                        if let Some(v) = fw {
                            pill(ui, &format!("FW {v}"), WEAK);
                        }
                        if let Some((pct, state)) = battery {
                            pill(
                                ui,
                                &format!("Battery {pct}% · {state}"),
                                battery_color(pct, true),
                            );
                        }
                    });
                });
            });
    }

    /// Fixed left sidebar: page navigation + connection summary.
    fn sidebar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("nav")
            .exact_size(200.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::symmetric(13, 14)),
            )
            .show(ui, |ui| {
                ui.colored_label(WEAK, egui::RichText::new("SETTINGS").strong().size(11.0));
                ui.add_space(10.0);
                for (tab, name, icon) in TAB_NAMES {
                    let selected = self.tab == tab;
                    let mut text = egui::RichText::new(format!("{icon}  {name}")).size(14.0);
                    if selected {
                        text = text.strong();
                    }
                    let btn =
                        egui::Button::selectable(selected, text).min_size(egui::vec2(168.0, 36.0));
                    if ui.add(btn).clicked() {
                        self.tab = tab;
                    }
                    ui.add_space(4.0);
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    egui::Frame::new()
                        .fill(CARD)
                        .stroke(egui::Stroke::new(1.0, STROKE))
                        .corner_radius(radius(UI_RADIUS))
                        .inner_margin(egui::Margin::same(11))
                        .show(ui, |ui| {
                            ui.colored_label(
                                WEAK,
                                egui::RichText::new("CONNECTION").strong().size(10.5),
                            );
                            ui.add_space(4.0);
                            match self.link {
                                Some(Link::Wired) => {
                                    ui.colored_label(
                                        OK,
                                        egui::RichText::new("Wired · USB").size(12.5),
                                    );
                                }
                                Some(Link::Dongle) => {
                                    ui.colored_label(
                                        ACCENT,
                                        egui::RichText::new("2.4 GHz · RF").size(12.5),
                                    );
                                }
                                None => {
                                    ui.colored_label(
                                        WARN,
                                        egui::RichText::new("No device").size(12.5),
                                    );
                                }
                            }
                            if self.device.is_some() {
                                ui.colored_label(
                                    WEAK,
                                    egui::RichText::new(format!(
                                        "{:04x}:{:04x}",
                                        self.vid, self.pid
                                    ))
                                    .monospace()
                                    .size(11.5),
                                );
                            }
                        });
                });
            });
    }

    /// Fixed bottom bar: global apply / re-read actions + last log line.
    fn action_bar(&mut self, ui: &mut egui::Ui) {
        let last = self.log.last().cloned();
        egui::Panel::bottom("actions")
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::symmetric(18, 9)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let apply = ui.add(
                        egui::Button::new(egui::RichText::new("Apply changes").strong())
                            .fill(ACCENT),
                    );
                    if apply.clicked() {
                        self.apply();
                    }
                    if ui.button("Re-read device").clicked() {
                        self.busy = true;
                        self.refresh();
                        self.busy = false;
                    }
                    if self.busy {
                        ui.spinner();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(line) = last.as_deref() {
                            ui.colored_label(
                                WEAK,
                                egui::RichText::new(line).monospace().size(12.0),
                            );
                        }
                    });
                });
            });
    }

    /// Rounded red banner for the current error (shown once, then cleared).
    fn error_banner(&self, ui: &mut egui::Ui, msg: &str) {
        egui::Frame::new()
            .fill(egui::Color32::from_rgb(0x33, 0x1c, 0x22))
            .stroke(egui::Stroke::new(1.0, ERR))
            .corner_radius(radius(UI_RADIUS))
            .inner_margin(egui::Margin::symmetric(14, 9))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(ERR, egui::RichText::new("Error").strong());
                    ui.colored_label(TEXT, msg);
                });
            });
    }

    fn page_status(&mut self, ui: &mut egui::Ui) {
        // Poll pushed reports every frame (non-blocking).
        let pushed = self.device.as_mut().and_then(|d| d.poll_status());
        if let Some(s) = pushed {
            self.status = Some(s);
        }

        card(ui, "Live status", |ui| {
            match &self.status {
                Some(s) => {
                    ui.horizontal(|ui| {
                        ui.colored_label(WEAK, "Battery");
                        ui.add_space(8.0);
                        let frac = (s.battery_pct.clamp(0, 100) as f32) / 100.0;
                        // `battery_valid == 0` means the level is valid.
                        let valid = s.battery_valid == 0;
                        ui.add(
                            egui::ProgressBar::new(frac)
                                .desired_width(240.0)
                                .fill(battery_color(s.battery_pct, valid))
                                .text(format!(
                                    "{}%  ·  {}",
                                    s.battery_pct,
                                    if valid { "valid" } else { "stale" }
                                ))
                                .animate(true),
                        );
                    });
                    ui.add_space(10.0);
                    kv_grid(
                        ui,
                        "status_kv",
                        &[
                            (
                                "Connection".to_string(),
                                if s.is_wired() { "wired" } else { "wireless" }.to_string(),
                            ),
                            (
                                "DPI stage".to_string(),
                                format!("{} ({}x{})", s.active_stage, s.dpi_x, s.dpi_y),
                            ),
                            (
                                "Polling".to_string(),
                                code_to_hz(s.polling_code)
                                    .map(|h| format!("{h} Hz"))
                                    .unwrap_or_else(|| format!("raw 0x{:02x}", s.polling_code)),
                            ),
                            ("Profile".to_string(), format!("{}", s.profile)),
                            (
                                "RF link".to_string(),
                                format!("connected={} · rssi={}", s.rf_connected, s.rf_rssi),
                            ),
                            ("Raw report".to_string(), hex(&s.raw)),
                        ],
                    );
                }
                None => {
                    ui.colored_label(
                        WEAK,
                        "No pushed status report yet — devices push about every 3 s, \
                         mostly over the dongle link. Use \"Refresh settings\" below.",
                    );
                }
            }
        });

        ui.add_space(14.0);
        card(ui, "On demand", |ui| {
            if self.device.is_some() {
                ui.horizontal(|ui| {
                    if ui.button("Read battery (0xAA)").clicked() {
                        self.busy = true;
                        let r = self.device.as_mut().map(|d| d.battery());
                        match r {
                            Some(Ok((pct, state))) => {
                                self.battery = Some((pct, state));
                                self.log(format!("battery {pct}% {state}"));
                            }
                            Some(Err(e)) => self.error = Some(format!("battery: {e}")),
                            None => {}
                        }
                        self.busy = false;
                    }
                    ui.add_space(6.0);
                    if ui.button("Read firmware version (0xA3)").clicked() {
                        self.busy = true;
                        let r = self.device.as_mut().map(|d| d.firmware_version());
                        match r {
                            Some(Ok(v)) => {
                                self.fw_version = Some(v);
                                self.log(format!("firmware version {v}"));
                            }
                            Some(Err(e)) => self.error = Some(format!("fw version: {e}")),
                            None => {}
                        }
                        self.busy = false;
                    }
                    ui.add_space(6.0);
                    if ui.button("Refresh settings").clicked() {
                        self.busy = true;
                        self.refresh();
                        self.busy = false;
                    }
                });
            } else {
                ui.colored_label(WARN, "No device connected — press Rescan in the header.");
            }
        });
    }

    fn page_dpi(&mut self, ui: &mut egui::Ui) {
        let mut dpi = self.settings.dpi;
        let mut dpi_y = self.settings.dpi_y;
        let mut active = self.settings.active_stage;
        let mut changed = false;
        let factory = self.profile.factory_dpi();

        card(ui, "DPI stages", |ui| {
            ui.colored_label(
                WEAK,
                "Per-stage sensitivity. Press \"Apply changes\" below to write them.",
            );
            ui.add_space(10.0);
            egui::Grid::new("dpi_grid")
                .num_columns(4)
                .spacing(egui::vec2(18.0, 8.0))
                .show(ui, |ui| {
                    ui.colored_label(WEAK, "Stage");
                    ui.colored_label(WEAK, "X (dpi)");
                    ui.colored_label(WEAK, "Y (dpi)");
                    ui.colored_label(WEAK, "");
                    ui.end_row();
                    for i in 0..STAGES {
                        let is_active = active == (i + 1) as u8;
                        ui.colored_label(
                            if is_active { ACCENT } else { TEXT },
                            format!("Stage {}", i + 1),
                        );
                        let mut x = dpi[i] as u32;
                        if ui
                            .add(
                                egui::DragValue::new(&mut x)
                                    .range(DPI_MIN..=DPI_MAX)
                                    .speed(10.0),
                            )
                            .changed()
                        {
                            dpi[i] = x as u16;
                            changed = true;
                        }
                        let mut y = dpi_y[i] as u32;
                        if ui
                            .add(
                                egui::DragValue::new(&mut y)
                                    .range(DPI_MIN..=DPI_MAX)
                                    .speed(10.0),
                            )
                            .changed()
                        {
                            dpi_y[i] = y as u16;
                            changed = true;
                        }
                        if is_active {
                            ui.colored_label(OK, "\u{25cf} active");
                        }
                        ui.end_row();
                    }
                });
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.colored_label(WEAK, "Active stage");
                ui.add_space(10.0);
                egui::ComboBox::from_id_salt("active_stage")
                    .selected_text(format!("Stage {active}"))
                    .show_ui(ui, |ui| {
                        for i in 1..=STAGES as u8 {
                            if ui
                                .selectable_value(&mut active, i, format!("Stage {i}"))
                                .clicked()
                            {
                                changed = true;
                            }
                        }
                    });
                ui.add_space(14.0);
                if !factory.is_empty() && ui.button("Load factory DPI").clicked() {
                    for (i, (x, y, _en)) in factory.iter().enumerate().take(STAGES) {
                        dpi[i] = *x as u16;
                        dpi_y[i] = *y as u16;
                    }
                    changed = true;
                }
            });
        });

        if changed {
            self.settings.dpi = dpi;
            self.settings.dpi_y = dpi_y;
            self.settings.active_stage = active;
        }
    }

    fn page_performance(&mut self, ui: &mut egui::Ui) {
        let rates: Vec<u32> = {
            let r = self.profile.report_rates();
            if r.is_empty() {
                POLL_RATES.iter().map(|(h, _)| *h).collect()
            } else {
                r
            }
        };
        let lod_options = self.profile.lod_options();

        let mut pw = self.settings.polling_wireless;
        let mut pc = self.settings.polling_wired;
        let mut sr = self.settings.scan_rate;
        let mut lod = self.settings.lod;
        let mut motion = self.settings.motion_sync;
        let mut snap = self.settings.straight_line;
        let mut ripple = self.settings.corrugation;
        let mut glass = self.settings.glass_mode;
        let mut ang = self.settings.sensor_angle;
        let mut changed = false;

        card(ui, "Polling rate", |ui| {
            ui.horizontal(|ui| {
                ui.colored_label(WEAK, "2.4 GHz slot");
                ui.add_space(10.0);
                egui::ComboBox::from_id_salt("poll_w")
                    .selected_text(format!("{pw} Hz"))
                    .show_ui(ui, |ui| {
                        for h in &rates {
                            if ui
                                .selectable_value(&mut pw, *h, format!("{h} Hz"))
                                .clicked()
                            {
                                changed = true;
                            }
                        }
                    });
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.colored_label(WEAK, "Cable slot");
                ui.add_space(10.0);
                egui::ComboBox::from_id_salt("poll_c")
                    .selected_text(format!("{pc} Hz"))
                    .show_ui(ui, |ui| {
                        for h in &rates {
                            if ui
                                .selectable_value(&mut pc, *h, format!("{h} Hz"))
                                .clicked()
                            {
                                changed = true;
                            }
                        }
                    });
            });
        });

        ui.add_space(14.0);
        card(ui, "Sensor", |ui| {
            ui.horizontal(|ui| {
                ui.colored_label(WEAK, "Key scan rate");
                ui.add_space(10.0);
                egui::ComboBox::from_id_salt("scan_rate")
                    .selected_text(scan_rate_label(sr))
                    .show_ui(ui, |ui| {
                        for i in 3..=6u8 {
                            if ui
                                .selectable_value(&mut sr, i, scan_rate_label(i))
                                .clicked()
                            {
                                changed = true;
                            }
                        }
                    });
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.colored_label(WEAK, "Lift-off distance");
                ui.add_space(10.0);
                if lod_options.is_empty() {
                    ui.add(
                        egui::DragValue::new(&mut lod)
                            .range(0..=11)
                            .prefix("level "),
                    );
                } else {
                    egui::ComboBox::from_id_salt("lod")
                        .selected_text(lod_label(&lod_options, lod))
                        .show_ui(ui, |ui| {
                            for (i, name) in lod_options.iter().enumerate() {
                                if ui
                                    .selectable_value(&mut lod, i as u8 + 1, name.clone())
                                    .clicked()
                                {
                                    changed = true;
                                }
                            }
                        });
                }
            });
            ui.add_space(12.0);
            ui.separator();
            ui.add_space(10.0);
            egui::Grid::new("sensor_checks")
                .num_columns(2)
                .spacing(egui::vec2(48.0, 8.0))
                .show(ui, |ui| {
                    if ui.checkbox(&mut motion, "Motion sync").changed() {
                        changed = true;
                    }
                    if ui.checkbox(&mut snap, "Straight-line correction").changed() {
                        changed = true;
                    }
                    ui.end_row();
                    if ui.checkbox(&mut ripple, "Ripple control").changed() {
                        changed = true;
                    }
                    if ui.checkbox(&mut glass, "Glass tracking").changed() {
                        changed = true;
                    }
                    ui.end_row();
                });
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.colored_label(WEAK, "Sensor angle");
                ui.add_space(10.0);
                if ui
                    .add(egui::Slider::new(&mut ang, -30..=30).suffix("\u{b0}"))
                    .changed()
                {
                    changed = true;
                }
            });
        });

        if changed {
            self.settings.polling_wireless = pw;
            self.settings.polling_wired = pc;
            self.settings.scan_rate = sr;
            self.settings.lod = lod;
            self.settings.motion_sync = motion;
            self.settings.straight_line = snap;
            self.settings.corrugation = ripple;
            self.settings.glass_mode = glass;
            self.settings.sensor_angle = ang;
        }
    }

    fn page_timing(&mut self, ui: &mut egui::Ui) {
        let mut press = self.settings.debounce_press;
        let mut release = self.settings.debounce_release;
        let mut sleep = self.settings.sleep_minutes;
        let mut changed = false;

        card(ui, "Button debounce", |ui| {
            ui.colored_label(WEAK, "Ignore period after a press/release event.");
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.colored_label(WEAK, "Press");
                ui.add_space(10.0);
                egui::ComboBox::from_id_salt("deb_press")
                    .selected_text(format!("{press} ms"))
                    .show_ui(ui, |ui| {
                        for ms in DEBOUNCE_MS {
                            if ui
                                .selectable_value(&mut press, ms, format!("{ms} ms"))
                                .clicked()
                            {
                                changed = true;
                            }
                        }
                    });
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.colored_label(WEAK, "Release");
                ui.add_space(10.0);
                egui::ComboBox::from_id_salt("deb_rel")
                    .selected_text(format!("{release} ms"))
                    .show_ui(ui, |ui| {
                        for ms in DEBOUNCE_MS {
                            if ui
                                .selectable_value(&mut release, ms, format!("{ms} ms"))
                                .clicked()
                            {
                                changed = true;
                            }
                        }
                    });
            });
        });

        ui.add_space(14.0);
        card(ui, "Sleep", |ui| {
            ui.horizontal(|ui| {
                ui.colored_label(WEAK, "Idle timeout");
                ui.add_space(10.0);
                if ui
                    .add(egui::Slider::new(&mut sleep, 1..=60).suffix(" min"))
                    .changed()
                {
                    changed = true;
                }
            });
        });

        if changed {
            self.settings.debounce_press = press;
            self.settings.debounce_release = release;
            self.settings.sleep_minutes = sleep;
        }
    }

    fn page_device(&mut self, ui: &mut egui::Ui) {
        let rows: Vec<(String, String)> = vec![
            ("Name".into(), self.profile.name.clone()),
            (
                "vid:pid".into(),
                format!("{:04x}:{:04x}", self.vid, self.pid),
            ),
            ("known pids".into(), pids_hex(&self.profile)),
            (
                "wired pid".into(),
                yes_no(self.profile.is_wired_pid(self.pid)).into(),
            ),
            (
                "dongle pid".into(),
                yes_no(self.profile.is_dongle_pid(self.pid)).into(),
            ),
            ("HSDM (4K)".into(), yes_no(self.profile.is_hsdm()).into()),
            (
                "wireless".into(),
                yes_no(self.profile.features_wireless()).into(),
            ),
            ("keyboard".into(), yes_no(self.profile.is_keyboard()).into()),
            ("DPI".into(), yes_no(self.profile.has_dpi()).into()),
            ("4K".into(), yes_no(self.profile.is_4k()).into()),
            ("pairing".into(), yes_no(self.profile.has_pair()).into()),
            ("OLED".into(), yes_no(self.profile.has_oled()).into()),
            ("lighting".into(), yes_no(self.profile.has_light()).into()),
            ("macro".into(), yes_no(self.profile.has_macro()).into()),
            ("device type".into(), option_u32(self.profile.device_type())),
            (
                "config version".into(),
                option_u64(self.profile.config_version),
            ),
        ];
        card(ui, "Model", |ui| {
            kv_grid(ui, "model_kv", &rows);
        });

        ui.add_space(14.0);
        let light = factory_light_summary(&self.profile);
        card(ui, "Factory lighting", |ui| match light {
            Some(text) => {
                ui.monospace(text);
            }
            None => {
                ui.colored_label(WEAK, "No factory lighting table in the catalog.");
            }
        });

        ui.add_space(14.0);
        let buttons = self.profile.base_functions();
        card(ui, "Button functions", |ui| {
            if buttons.is_empty() {
                ui.colored_label(WEAK, "No button table in the catalog for this device.");
            } else {
                egui::Grid::new("buttons")
                    .num_columns(2)
                    .striped(true)
                    .min_col_width(40.0)
                    .show(ui, |ui| {
                        for (index, name) in &buttons {
                            ui.colored_label(WEAK, format!("{index}"));
                            ui.colored_label(TEXT, name.as_str());
                            ui.end_row();
                        }
                    });
            }
        });
    }

    fn page_firmware(&mut self, ui: &mut egui::Ui) {
        let current = match self.fw_version {
            Some(v) => format!("{v}"),
            None => "unknown — read it from the device".to_string(),
        };

        card(ui, "Firmware", |ui| {
            ui.horizontal(|ui| {
                ui.colored_label(WEAK, "Current version");
                ui.add_space(10.0);
                ui.colored_label(TEXT, current);
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.colored_label(WEAK, "Package");
                ui.add_space(10.0);
                ui.text_edit_singleline(&mut self.fw_package_path);
            });
            ui.add_space(8.0);
            let pkg = self.fw_package.clone();
            let can_flash = pkg.is_some() && self.device.is_some();
            ui.horizontal(|ui| {
                if ui.button("Load package").clicked() {
                    let p = std::path::Path::new(&self.fw_package_path);
                    match FirmwarePackage::parse(p) {
                        Ok(parsed) => {
                            self.log(parsed.describe());
                            self.fw_package = Some(parsed);
                        }
                        Err(e) => self.error = Some(format!("package: {e}")),
                    }
                }
                ui.add_space(6.0);
                if ui
                    .add_enabled(can_flash, egui::Button::new("Flash"))
                    .clicked()
                {
                    if let (Some(pkg), Some(dev)) = (pkg, self.device.as_mut()) {
                        self.busy = true;
                        let res = firmware::flash(dev, &pkg);
                        let ver = dev.firmware_version().ok();
                        match res {
                            Ok(()) => self.log("flash complete"),
                            Err(e) => self.error = Some(format!("flash: {e}")),
                        }
                        if let Some(v) = ver {
                            self.fw_version = Some(v);
                        }
                        self.busy = false;
                    }
                }
            });
            ui.add_space(10.0);
            ui.colored_label(
                WEAK,
                egui::RichText::new(
                    "Note: the Windows updater switches the device into a bootloader PID \
                     before flashing; this port transfers over the firmware HID interface \
                     (0xFF0B).",
                )
                .size(12.5),
            );
        });
    }

    /// Recent activity, shown as the last card of the scrollable content.
    fn log_card(&self, ui: &mut egui::Ui) {
        let start = self.log.len().saturating_sub(8);
        card(ui, "Activity", |ui| {
            for line in &self.log[start..] {
                ui.colored_label(
                    WEAK,
                    egui::RichText::new(line.clone()).monospace().size(12.0),
                );
            }
        });
    }
}

// ---------------------------------------------------------------------------
// Presentation helpers
// ---------------------------------------------------------------------------

/// Rounded status pill (fixed-height chip with a colored label).
fn pill(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    egui::Frame::new()
        .fill(CARD)
        .stroke(egui::Stroke::new(1.0, STROKE))
        .corner_radius(radius(99))
        .inner_margin(egui::Margin::symmetric(10, 3))
        .show(ui, |ui| {
            ui.colored_label(color, egui::RichText::new(text).strong().size(12.5));
        });
}

/// Rounded card with a title and consistent inner margins.
fn card(ui: &mut egui::Ui, title: &str, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(CARD)
        .stroke(egui::Stroke::new(1.0, STROKE))
        .corner_radius(radius(UI_RADIUS))
        .inner_margin(egui::Margin::same(16))
        .show(ui, |ui| {
            ui.colored_label(TEXT, egui::RichText::new(title).strong().size(15.0));
            ui.add_space(10.0);
            add_contents(ui);
        });
}

/// Two-column key/value grid (labels muted, values normal).
fn kv_grid(ui: &mut egui::Ui, id: &str, rows: &[(String, String)]) {
    egui::Grid::new(id)
        .num_columns(2)
        .min_col_width(130.0)
        .spacing(egui::vec2(24.0, 6.0))
        .show(ui, |ui| {
            for (k, v) in rows {
                ui.colored_label(WEAK, k.as_str());
                ui.colored_label(TEXT, v.as_str());
                ui.end_row();
            }
        });
}

/// Battery color by charge level (muted when the reading is stale).
fn battery_color(pct: u8, valid: bool) -> egui::Color32 {
    if !valid {
        WEAK
    } else if pct >= 60 {
        OK
    } else if pct >= 25 {
        WARN
    } else {
        ERR
    }
}

fn hex(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{:02x}", x))
        .collect::<Vec<_>>()
        .join(" ")
}

fn yes_no(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "no"
    }
}

fn option_u64(v: Option<u64>) -> String {
    v.map(|v| v.to_string())
        .unwrap_or_else(|| "\u{2014}".into())
}

fn option_u32(v: Option<u32>) -> String {
    v.map(|v| v.to_string())
        .unwrap_or_else(|| "\u{2014}".into())
}

/// One line per mode of the factory lighting table, if the catalog has one.
fn factory_light_summary(profile: &DeviceProfile) -> Option<String> {
    let modes = profile.default_config.get("light")?.as_array()?;
    let mut out = String::new();
    for (i, m) in modes.iter().enumerate() {
        let model = m.get("model").and_then(|v| v.as_u64()).unwrap_or(i as u64);
        let brightness = m.get("brightness").and_then(|v| v.as_u64()).unwrap_or(0);
        let speed = m.get("speed").and_then(|v| v.as_u64()).unwrap_or(0);
        let colors: Vec<String> = m
            .get("colors")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|c| c.as_str())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        out.push_str(&format!(
            "mode {:<2} brightness {} speed {} colors {}\n",
            model,
            brightness,
            speed,
            colors.join(",")
        ));
    }
    Some(out.trim_end().to_string())
}

fn pids_hex(p: &DeviceProfile) -> String {
    p.pids
        .iter()
        .map(|x| format!("{:04x}", x))
        .collect::<Vec<_>>()
        .join(" ")
}

fn scan_rate_label(idx: u8) -> String {
    match idx {
        3 => "1000 Hz".into(),
        4 => "2000 Hz".into(),
        5 => "4000 Hz".into(),
        6 => "8000 Hz".into(),
        other => format!("index {}", other),
    }
}

fn lod_label(options: &[String], idx: u8) -> String {
    options
        .get(idx as usize)
        .cloned()
        .unwrap_or_else(|| format!("level {}", idx))
}

/// Install the modern dark style (rounded corners, custom palette, spacing).
fn modernize_style(style: &mut egui::Style) {
    style.spacing.item_spacing = egui::vec2(10.0, 8.0);
    style.spacing.window_margin = egui::Margin::same(16);
    style.spacing.button_padding = egui::vec2(14.0, 7.0);
    style.spacing.menu_margin = egui::Margin::same(10);
    style.spacing.slider_rail_height = 10.0;
    style.spacing.extra_text_line_spacing = 3.0;

    let v = &mut style.visuals;
    v.dark_mode = true;
    v.window_fill = BG;
    v.panel_fill = PANEL;
    v.faint_bg_color = CARD;
    v.extreme_bg_color = BG;
    v.window_stroke = egui::Stroke::new(1.0, STROKE);
    v.window_corner_radius = radius(14);
    v.menu_corner_radius = radius(10);
    v.weak_text_color = Some(WEAK);
    v.weak_text_alpha = 0.9;
    v.hyperlink_color = ACCENT;
    v.warn_fg_color = WARN;
    v.error_fg_color = ERR;
    v.button_frame = true;
    v.collapsing_header_frame = false;
    v.indent_has_left_vline = true;
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    v.selection.bg_fill = ACCENT_SOFT;
    v.selection.stroke = egui::Stroke::new(1.0, ACCENT);
    v.grid.striped = true;
    v.grid.stripe_fill = Some(egui::Color32::from_rgb(0x1e, 0x24, 0x31));

    // Rounded, modern widgets.
    v.widgets.inactive.bg_fill = egui::Color32::from_rgb(0x21, 0x27, 0x34);
    v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, STROKE);
    v.widgets.inactive.corner_radius = radius(WIDGET_RADIUS);
    v.widgets.hovered.bg_fill = CARD_HI;
    v.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, egui::Color32::from_rgb(0x3d, 0x4a, 0x66));
    v.widgets.hovered.corner_radius = radius(WIDGET_RADIUS);
    v.widgets.active.bg_fill = egui::Color32::from_rgb(0x2c, 0x37, 0x50);
    v.widgets.active.bg_stroke = egui::Stroke::new(1.0, ACCENT);
    v.widgets.active.corner_radius = radius(WIDGET_RADIUS);
    v.widgets.open.bg_fill = CARD_HI;
    v.widgets.open.corner_radius = radius(WIDGET_RADIUS);
    v.widgets.noninteractive.corner_radius = radius(WIDGET_RADIUS);
}

/// Launch the GUI (called from `main` for the `gui` subcommand).
pub fn run() -> eframe::Result {
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 720.0])
            .with_min_inner_size([800.0, 600.0])
            .with_title("Rapoo"),
        ..Default::default()
    };
    eframe::run_native(
        "Rapoo",
        native_options,
        Box::new(|cc| {
            cc.egui_ctx.set_theme(egui::ThemePreference::Dark);
            cc.egui_ctx.all_styles_mut(modernize_style);
            Ok(Box::new(RapooApp::new()))
        }),
    )
}

impl DeviceProfile {
    /// Placeholder used before a device is connected.
    pub fn placeholder() -> Self {
        DeviceProfile {
            name: "\u{2014}".into(),
            vid: 0x24AE,
            pids: vec![],
            wired_pids: vec![],
            dongle_pids: vec![],
            config_version: None,
            default_config: serde_json::Value::Null,
            capability: serde_json::Value::Null,
        }
    }

    /// Whether the catalog describes this model as wireless (dongle PIDs).
    pub fn features_wireless(&self) -> bool {
        self.capability
            .get("isWireLess")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
            || !self.dongle_pids.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_rate_labels() {
        assert_eq!(scan_rate_label(3), "1000 Hz");
        assert_eq!(scan_rate_label(6), "8000 Hz");
        assert_eq!(scan_rate_label(0), "index 0");
    }

    #[test]
    fn lod_label_fallback() {
        let opts = vec!["0.7mm".to_string(), "1mm".to_string()];
        assert_eq!(lod_label(&opts, 0), "0.7mm");
        assert_eq!(lod_label(&opts, 5), "level 5");
    }
}
