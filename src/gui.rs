//! egui/eframe GUI mirroring the original RapooGameDev pages.
//!
//! eframe 0.38: implement `eframe::App` with `fn ui(&mut self, ui, frame)`.

use eframe::egui;

use crate::catalog::{Catalog, DeviceProfile};
use crate::device::{self, Device, Link};
use crate::eeprom::{BlockMap, Settings, DEBOUNCE_MS, STAGES};
use crate::firmware::{self, FirmwarePackage};
use crate::protocol::{code_to_hz, StatusReport, POLL_RATES};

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

const TAB_NAMES: [(Tab, &str); 6] = [
    (Tab::Status, "Status"),
    (Tab::Dpi, "DPI"),
    (Tab::Performance, "Performance"),
    (Tab::Timing, "Timing"),
    (Tab::Device, "Device"),
    (Tab::Firmware, "Firmware"),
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
        egui::CentralPanel::default().show(ui, |ui| {
            self.top_bar(ui);
            ui.add_space(6.0);
            self.tab_bar(ui);
            ui.add_space(6.0);
            match self.tab {
                Tab::Status => self.page_status(ui),
                Tab::Dpi => self.page_dpi(ui),
                Tab::Performance => self.page_performance(ui),
                Tab::Timing => self.page_timing(ui),
                Tab::Device => self.page_device(ui),
                Tab::Firmware => self.page_firmware(ui),
            }
            if self.error.is_some() || !self.log.is_empty() {
                ui.add_space(6.0);
                self.log_panel(ui);
            }
        });
    }
}

impl RapooApp {
    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Rapoo");
            ui.add_space(8.0);
            ui.label(&self.profile.name);
            ui.separator();
            if let Some(link) = self.link {
                ui.label(match link {
                    Link::Wired => "wired (0xFF)",
                    Link::Dongle => "2.4 GHz dongle (0xA5)",
                });
            }
            ui.separator();
            ui.label(format!("{:04x}:{:04x}", self.vid, self.pid));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Rescan").clicked() {
                    self.connect(false);
                }
                if let Some((pct, state)) = self.battery {
                    ui.monospace(format!("Battery {pct}% ({state})"));
                }
                if let Some(v) = self.fw_version {
                    ui.monospace(format!("FW {v}"));
                }
                if self.busy {
                    ui.spinner();
                }
            });
        });
        if let Some(err) = self.error.take() {
            ui.colored_label(egui::Color32::from_rgb(220, 80, 80), err);
        }
    }

    fn tab_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            for (tab, name) in TAB_NAMES {
                if ui.selectable_label(self.tab == tab, name).clicked() {
                    self.tab = tab;
                }
            }
        });
    }

    fn page_status(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.strong("Live status");
            ui.separator();
            // Poll pushed reports every frame (non-blocking).
            let pushed = self.device.as_mut().and_then(|d| d.poll_status());
            if let Some(s) = pushed {
                self.status = Some(s);
            }
            match &self.status {
                Some(s) => {
                    ui.monospace(format!("raw       : {}", hex(&s.raw)));
                    ui.monospace(format!(
                        "connection: {}",
                        if s.is_wired() { "wired" } else { "wireless" }
                    ));
                    ui.monospace(format!(
                        "battery   : {}% (valid={})",
                        s.battery_pct, s.battery_valid
                    ));
                    ui.monospace(format!(
                        "dpi stage : {} ({}x{})",
                        s.active_stage, s.dpi_x, s.dpi_y
                    ));
                    ui.monospace(format!(
                        "polling   : {}",
                        code_to_hz(s.polling_code)
                            .map(|h| format!("{} Hz", h))
                            .unwrap_or_else(|| format!("raw 0x{:02x}", s.polling_code))
                    ));
                    ui.monospace(format!("profile   : {}", s.profile));
                    ui.monospace(format!(
                        "rf        : connected={} rssi={}",
                        s.rf_connected, s.rf_rssi
                    ));
                }
                None => {
                    ui.label(
                        "No pushed status report received yet (devices push ~every 3 s; \
                         some only over the dongle link).",
                    );
                }
            }
        });
        ui.add_space(6.0);
        ui.group(|ui| {
            ui.strong("On demand");
            ui.separator();
            if self.device.is_some() {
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
                if ui.button("Refresh settings").clicked() {
                    self.busy = true;
                    self.refresh();
                    self.busy = false;
                }
            } else {
                ui.label("No device connected.");
            }
        });
    }

    fn page_dpi(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.strong("DPI stages");
            ui.separator();
            let mut dpi = self.settings.dpi;
            let mut dpi_y = self.settings.dpi_y;
            let mut active = self.settings.active_stage;
            let mut changed = false;
            for i in 0..STAGES {
                ui.horizontal(|ui| {
                    ui.label(format!("Stage {}", i + 1));
                    let mut x = dpi[i] as u32;
                    if ui
                        .add(
                            egui::DragValue::new(&mut x)
                                .range(DPI_MIN..=DPI_MAX)
                                .speed(10.0)
                                .suffix(" dpi"),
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
                                .speed(10.0)
                                .suffix(" dpi Y"),
                        )
                        .changed()
                    {
                        dpi_y[i] = y as u16;
                        changed = true;
                    }
                    if active == (i + 1) as u8 {
                        ui.colored_label(egui::Color32::from_rgb(120, 200, 120), "<- active");
                    }
                });
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Active stage");
                egui::ComboBox::from_id_salt("active_stage")
                    .selected_text(format!("{}", active))
                    .show_ui(ui, |ui| {
                        for i in 1..=STAGES as u8 {
                            if ui
                                .selectable_value(&mut active, i, format!("{}", i))
                                .clicked()
                            {
                                changed = true;
                            }
                        }
                    });
                let factory = self.profile.factory_dpi();
                if !factory.is_empty() && ui.button("Load factory DPI").clicked() {
                    for (i, (x, y, _en)) in factory.iter().enumerate().take(STAGES) {
                        dpi[i] = *x as u16;
                        dpi_y[i] = *y as u16;
                    }
                    changed = true;
                }
            });
            if changed {
                self.settings.dpi = dpi;
                self.settings.dpi_y = dpi_y;
                self.settings.active_stage = active;
            }
        });
        self.apply_bar(ui);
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

        ui.group(|ui| {
            ui.strong("Polling rate");
            ui.separator();
            let mut pw = self.settings.polling_wireless;
            let mut pc = self.settings.polling_wired;
            let mut changed = false;
            ui.horizontal(|ui| {
                ui.label("2.4 GHz slot");
                egui::ComboBox::from_id_salt("poll_w")
                    .selected_text(format!("{}", pw))
                    .show_ui(ui, |ui| {
                        for h in &rates {
                            if ui
                                .selectable_value(&mut pw, *h, format!("{} Hz", h))
                                .clicked()
                            {
                                changed = true;
                            }
                        }
                    });
            });
            ui.horizontal(|ui| {
                ui.label("Cable slot");
                egui::ComboBox::from_id_salt("poll_c")
                    .selected_text(format!("{}", pc))
                    .show_ui(ui, |ui| {
                        for h in &rates {
                            if ui
                                .selectable_value(&mut pc, *h, format!("{} Hz", h))
                                .clicked()
                            {
                                changed = true;
                            }
                        }
                    });
            });

            ui.add_space(6.0);
            ui.strong("Key scan rate");
            let mut sr = self.settings.scan_rate;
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

            ui.add_space(6.0);
            ui.strong("Lift-off distance");
            let mut lod = self.settings.lod;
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

            ui.add_space(6.0);
            let mut motion = self.settings.motion_sync;
            if ui.checkbox(&mut motion, "Motion sync").changed() {
                self.settings.motion_sync = motion;
            }
            let mut snap = self.settings.straight_line;
            if ui.checkbox(&mut snap, "Straight-line correction").changed() {
                self.settings.straight_line = snap;
            }
            let mut ripple = self.settings.corrugation;
            if ui.checkbox(&mut ripple, "Ripple control").changed() {
                self.settings.corrugation = ripple;
            }
            let mut glass = self.settings.glass_mode;
            if ui.checkbox(&mut glass, "Glass tracking").changed() {
                self.settings.glass_mode = glass;
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Sensor angle");
                let mut ang = self.settings.sensor_angle;
                if ui
                    .add(egui::Slider::new(&mut ang, -30..=30).suffix("°"))
                    .changed()
                {
                    self.settings.sensor_angle = ang;
                }
            });

            if changed {
                self.settings.polling_wireless = pw;
                self.settings.polling_wired = pc;
                self.settings.scan_rate = sr;
                self.settings.lod = lod;
            }
        });
        self.apply_bar(ui);
    }

    fn page_timing(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.strong("Debounce");
            ui.separator();
            let mut press = self.settings.debounce_press;
            let mut release = self.settings.debounce_release;
            let mut changed = false;
            ui.horizontal(|ui| {
                ui.label("Press");
                egui::ComboBox::from_id_salt("deb_press")
                    .selected_text(format!("{} ms", press))
                    .show_ui(ui, |ui| {
                        for ms in DEBOUNCE_MS {
                            if ui
                                .selectable_value(&mut press, ms, format!("{} ms", ms))
                                .clicked()
                            {
                                changed = true;
                            }
                        }
                    });
            });
            ui.horizontal(|ui| {
                ui.label("Release");
                egui::ComboBox::from_id_salt("deb_rel")
                    .selected_text(format!("{} ms", release))
                    .show_ui(ui, |ui| {
                        for ms in DEBOUNCE_MS {
                            if ui
                                .selectable_value(&mut release, ms, format!("{} ms", ms))
                                .clicked()
                            {
                                changed = true;
                            }
                        }
                    });
            });
            ui.add_space(6.0);
            ui.strong("Sleep");
            let mut sleep = self.settings.sleep_minutes;
            if ui
                .add(egui::Slider::new(&mut sleep, 1..=60).suffix(" min"))
                .changed()
            {
                self.settings.sleep_minutes = sleep;
            }
            if changed {
                self.settings.debounce_press = press;
                self.settings.debounce_release = release;
            }
        });
        self.apply_bar(ui);
    }

    fn page_device(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.strong("Model");
            ui.separator();
            ui.monospace(format!("name    : {}", self.profile.name));
            ui.monospace(format!("vid:pid : {:04x}:{:04x}", self.vid, self.pid));
            ui.monospace(format!("pids    : {}", pids_hex(&self.profile)));
            ui.monospace(format!(
                "wired   : {}",
                yes_no(self.profile.is_wired_pid(self.pid))
            ));
            ui.monospace(format!(
                "dongle  : {}",
                yes_no(self.profile.is_dongle_pid(self.pid))
            ));
            ui.monospace(format!("hsdm    : {}", yes_no(self.profile.is_hsdm())));
            ui.monospace(format!(
                "wireless: {}",
                yes_no(self.profile.features_wireless())
            ));
            ui.monospace(format!("keyboard: {}", yes_no(self.profile.is_keyboard())));
            ui.monospace(format!("dpi     : {}", yes_no(self.profile.has_dpi())));
            ui.monospace(format!("4K      : {}", yes_no(self.profile.is_4k())));
            ui.monospace(format!("pair    : {}", yes_no(self.profile.has_pair())));
            ui.monospace(format!("oled    : {}", yes_no(self.profile.has_oled())));
            ui.monospace(format!("light   : {}", yes_no(self.profile.has_light())));
            ui.monospace(format!("macro   : {}", yes_no(self.profile.has_macro())));
            ui.monospace(format!(
                "devtype : {}",
                option_u32(self.profile.device_type())
            ));
            ui.monospace(format!(
                "config v: {}",
                option_u64(self.profile.config_version)
            ));
        });
        ui.add_space(6.0);
        ui.group(|ui| {
            ui.strong("Factory lighting");
            ui.separator();
            match factory_light_summary(&self.profile) {
                Some(text) => ui.monospace(text),
                None => ui.label("No factory lighting table in the catalog."),
            }
        });
        ui.add_space(6.0);
        ui.group(|ui| {
            ui.strong("Button functions");
            ui.separator();
            let bf = self.profile.base_functions();
            if bf.is_empty() {
                ui.label("No button table in the catalog for this device.");
            } else {
                egui::Grid::new("buttons").striped(true).show(ui, |ui| {
                    for (index, name) in &bf {
                        ui.monospace(format!("{}", index));
                        ui.label(name);
                        ui.end_row();
                    }
                });
            }
        });
    }

    fn page_firmware(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.strong("Firmware");
            ui.separator();
            match self.fw_version {
                Some(v) => ui.monospace(format!("current version: {v}")),
                None => ui.label("current version: unknown (read it from the Status page)"),
            };
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Package:");
                ui.text_edit_singleline(&mut self.fw_package_path);
            });
            ui.horizontal(|ui| {
                let pkg = self.fw_package.clone();
                let can_flash = pkg.is_some() && self.device.is_some();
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
            ui.add_space(4.0);
            ui.colored_label(
                egui::Color32::GRAY,
                "Note: the Windows updater switches the device into a bootloader PID before \
                 flashing; this port transfers over the firmware HID interface (0xFF0B).",
            );
        });
    }

    fn apply_bar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Apply").clicked() {
                self.apply();
            }
            if ui.button("Re-read device").clicked() {
                self.busy = true;
                self.refresh();
                self.busy = false;
            }
        });
    }

    fn log_panel(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.strong("Log");
            ui.separator();
            let start = self.log.len().saturating_sub(8);
            for line in &self.log[start..] {
                ui.monospace(line);
            }
        });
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
    v.map(|v| v.to_string()).unwrap_or_else(|| "—".into())
}

fn option_u32(v: Option<u32>) -> String {
    v.map(|v| v.to_string()).unwrap_or_else(|| "—".into())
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

/// Launch the GUI (called from `main` for the `gui` subcommand).
pub fn run() -> eframe::Result {
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([820.0, 640.0])
            .with_title("Rapoo"),
        ..Default::default()
    };
    eframe::run_native(
        "Rapoo",
        native_options,
        Box::new(|_cc| Ok(Box::new(RapooApp::new()))),
    )
}

impl DeviceProfile {
    /// Placeholder used before a device is connected.
    pub fn placeholder() -> Self {
        DeviceProfile {
            name: "—".into(),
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
