//! egui/eframe GUI mirroring the original RapooGameDev pages.
//!
//! Modern dark look: rounded cards, a sidebar navigation and fixed
//! header/action bars. The visual style is installed once at startup in
//! [`run`]; the pages below only lay widgets out.
//!
//! eframe 0.38: implement `eframe::App` with `fn ui(&mut self, ui, frame)`.

use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use eframe::egui;

use crate::catalog::{Catalog, DeviceProfile};
use crate::config::Config;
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

/// Default DPI slider range; per-model limits come from the catalog's
/// capability JSON ([`DeviceProfile::dpi_range`]) and override it where known
/// (finding G14 — the hardcoded range ignored limits such as (200, 6200)
/// and (50, 45000) carried by 48 of the 75 catalog profiles).
const DPI_MIN: u32 = 50;
const DPI_MAX: u32 = 30000;

/// Reconnect attempts after a firmware flash: the device reboots into the
/// new firmware and may re-enumerate slowly, so the worker retries for a
/// few seconds instead of one 3 s shot (finding R3). The CLI's `cmd_update`
/// mirrors this loop.
const FLASH_RECONNECT_ATTEMPTS: u32 = 5;

// ---------------------------------------------------------------------------
// Device worker (finding G1).
//
// All device I/O runs on one worker thread: the Device is `Send` (it only
// holds an fd, paths and byte buffers), the UI posts `Job`s over a channel
// and drains `Outcome`s every frame. The window therefore never blocks on
// the 2 s exchange deadlines — including the multi-second refresh and the
// whole firmware transfer — and the busy spinner reflects real work (G9).
// ---------------------------------------------------------------------------

/// Commands the UI sends to the device worker.
enum Job {
    /// Discover + open + full read (initial connect, rescan, link switch).
    Connect {
        dongle: bool,
    },
    /// Re-read blocks, battery and firmware version.
    Refresh,
    /// Write every changed block (read-modify-write over the worker's snapshot).
    Apply(Settings),
    ReadBattery,
    ReadFwVersion,
    /// Non-blocking poll of a pushed status report.
    PollStatus,
    /// Parse a `*_Update.zip` off the UI thread.
    LoadPackage(PathBuf),
    Flash(Arc<FirmwarePackage>),
}

/// Results the worker sends back. `Status`, `FlashProgress` and `Warned` are
/// *non-terminal* — they do not complete a posted job — everything else is.
enum Outcome {
    Connected {
        vid: u16,
        pid: u16,
        profile: DeviceProfile,
        link: Link,
        settings: Settings,
        battery: Option<(u8, &'static str)>,
        fw_version: Option<u32>,
        warnings: Vec<String>,
    },
    /// Discovery/open failed: the UI clears all device state (finding G3b).
    Disconnected {
        error: Option<String>,
    },
    Refreshed {
        settings: Settings,
        /// False when the settings read failed: `settings` then holds
        /// defaults and the UI must keep its last known values (R1).
        settings_ok: bool,
        battery: Option<(u8, &'static str)>,
        fw_version: Option<u32>,
        warnings: Vec<String>,
    },
    Applied {
        settings: Settings,
        changed: usize,
    },
    Battery((u8, &'static str)),
    FwVersion(u32),
    Status(StatusReport),
    Package(Arc<FirmwarePackage>),
    FlashProgress(usize, usize),
    /// Flash finished. When the device re-enumerated, `reconnected`
    /// carries its *fresh* identity and a full read, so the UI never keeps
    /// pre-flash values and the next apply does not write against a stale
    /// baseline (findings B13/B14).
    Flashed {
        fw_version: Option<u32>,
        reconnected: Option<FlashReconnect>,
    },
    Failed {
        stage: &'static str,
        msg: String,
    },
    Warned(String),
}

/// Fresh post-flash session state reported to the UI.
struct FlashReconnect {
    vid: u16,
    pid: u16,
    profile: DeviceProfile,
    link: Link,
    settings: Settings,
    battery: Option<(u8, &'static str)>,
    warnings: Vec<String>,
}

impl Outcome {
    fn terminal(&self) -> bool {
        !matches!(
            self,
            Outcome::Status(_) | Outcome::FlashProgress(..) | Outcome::Warned(_)
        )
    }
}

/// One open device session plus the identity needed to report it.
struct Session {
    dev: Device,
    vid: u16,
    pid: u16,
    profile: DeviceProfile,
    link: Link,
}

fn connect_session(catalog: &Catalog, want_dongle: bool) -> Result<Session> {
    let found = device::pick(catalog, want_dongle)?;
    let vid = found.node.vid;
    let pid = found.node.pid;
    let profile = catalog.resolve(vid, pid);
    let dev = Device::open(&found, &profile.name)?;
    Ok(Session {
        dev,
        vid,
        pid,
        profile,
        link: found.link,
    })
}

/// Result of a full read: blocks + settings + battery + firmware version,
/// with partial failures reported as warnings instead of killing the read
/// (finding G3c). `settings_ok` tells the caller whether `read_blocks`
/// succeeded: when false, `blocks`/`settings` are defaults and must not be
/// presented as the device state nor adopted as the write baseline
/// (finding R1 — a sleeping device used to clobber pending edits).
struct ReadSnapshot {
    blocks: BlockMap,
    settings: Settings,
    settings_ok: bool,
    battery: Option<(u8, &'static str)>,
    fw_version: Option<u32>,
    warnings: Vec<String>,
}

fn read_all(dev: &mut Device) -> ReadSnapshot {
    let mut warnings = vec![];
    let (blocks, settings_ok) = match dev.read_blocks() {
        Ok(b) => (b, true),
        Err(e) => {
            warnings.push(format!("read settings: {e:#}"));
            (BlockMap::default(), false)
        }
    };
    let settings = Settings::from_blocks(&blocks);
    let battery = match dev.battery() {
        Ok(b) => Some(b),
        Err(e) => {
            warnings.push(format!("battery: {e:#}"));
            None
        }
    };
    let fw_version = match dev.firmware_version() {
        Ok(v) => Some(v),
        Err(e) => {
            warnings.push(format!("fw version: {e:#}"));
            None
        }
    };
    ReadSnapshot {
        blocks,
        settings,
        settings_ok,
        battery,
        fw_version,
        warnings,
    }
}

/// Persist the applied settings for this device (finding G6, mirroring the
/// CLI's `cmd_set`): the GUI now keeps `rapoo config-show` in sync.
fn save_settings_config(
    vid: u16,
    pid: u16,
    name: &str,
    settings: &Settings,
    tx: &mpsc::Sender<Outcome>,
) {
    let mut cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            log::warn!("config load failed, starting fresh: {e:#}");
            Config::default()
        }
    };
    {
        let entry = cfg.device_mut(vid, pid);
        entry.name = name.to_string();
        entry.settings = settings.clone();
    }
    if let Err(e) = cfg.save() {
        let _ = tx.send(Outcome::Warned(format!("config save: {e:#}")));
    }
}

fn spawn_worker(want_dongle: bool) -> (mpsc::Sender<Job>, mpsc::Receiver<Outcome>) {
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (out_tx, out_rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("rapoo-device".into())
        .spawn(move || worker(cmd_rx, out_tx, want_dongle))
        .expect("spawning the device worker thread");
    (cmd_tx, out_rx)
}

/// The worker loop: runs on its own thread and exits when every `Job`
/// sender has been dropped (window closed). The catalog is parsed once per
/// process instead of on every rescan (finding G12).
fn worker(cmd_rx: mpsc::Receiver<Job>, tx: mpsc::Sender<Outcome>, mut want_dongle: bool) {
    let catalog = Catalog::load().ok();
    let mut session: Option<Session> = None;
    let mut blocks = BlockMap::default();

    for job in cmd_rx {
        let Some(catalog) = &catalog else {
            let _ = tx.send(Outcome::Failed {
                stage: "catalog",
                msg: "embedded catalog failed to parse".into(),
            });
            continue;
        };
        match job {
            Job::Connect { dongle } => {
                want_dongle = dongle;
                match connect_session(catalog, dongle) {
                    Ok(mut sess) => {
                        let snap = read_all(&mut sess.dev);
                        blocks = snap.blocks;
                        let _ = tx.send(Outcome::Connected {
                            vid: sess.vid,
                            pid: sess.pid,
                            profile: sess.profile.clone(),
                            link: sess.link,
                            settings: snap.settings,
                            battery: snap.battery,
                            fw_version: snap.fw_version,
                            warnings: snap.warnings,
                        });
                        session = Some(sess);
                    }
                    Err(e) => {
                        session = None;
                        let _ = tx.send(Outcome::Disconnected {
                            error: Some(format!("{e:#}")),
                        });
                    }
                }
            }
            Job::Refresh => match session.as_mut() {
                None => {
                    let _ = tx.send(Outcome::Failed {
                        stage: "refresh",
                        msg: "no device connected".into(),
                    });
                }
                Some(sess) => {
                    let snap = read_all(&mut sess.dev);
                    // Only advance the write baseline on a successful read:
                    // a sleeping device used to reset it to defaults, which
                    // made the next apply compare defaults against defaults
                    // and write nothing (finding R1).
                    if snap.settings_ok {
                        blocks = snap.blocks;
                    }
                    let _ = tx.send(Outcome::Refreshed {
                        settings: snap.settings,
                        settings_ok: snap.settings_ok,
                        battery: snap.battery,
                        fw_version: snap.fw_version,
                        warnings: snap.warnings,
                    });
                }
            },
            Job::Apply(desired) => match session.as_mut() {
                None => {
                    let _ = tx.send(Outcome::Failed {
                        stage: "apply",
                        msg: "no device connected".into(),
                    });
                }
                Some(sess) => match sess.dev.write_settings(&blocks, &desired) {
                    Ok(changed) => {
                        // Refresh the held snapshot (best effort); the GUI
                        // used to re-read everything after applying.
                        match sess.dev.read_blocks() {
                            Ok(b) => blocks = b,
                            Err(e) => {
                                let _ =
                                    tx.send(Outcome::Warned(format!("re-read after apply: {e:#}")));
                            }
                        }
                        save_settings_config(sess.vid, sess.pid, &sess.profile.name, &desired, &tx);
                        let _ = tx.send(Outcome::Applied {
                            settings: desired,
                            changed: changed.len(),
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(Outcome::Failed {
                            stage: "apply",
                            msg: format!("{e:#}"),
                        });
                    }
                },
            },
            Job::ReadBattery => match session.as_mut() {
                None => {
                    let _ = tx.send(Outcome::Failed {
                        stage: "battery",
                        msg: "no device connected".into(),
                    });
                }
                Some(sess) => match sess.dev.battery() {
                    Ok(b) => {
                        let _ = tx.send(Outcome::Battery(b));
                    }
                    Err(e) => {
                        let _ = tx.send(Outcome::Failed {
                            stage: "battery",
                            msg: format!("{e:#}"),
                        });
                    }
                },
            },
            Job::ReadFwVersion => match session.as_mut() {
                None => {
                    let _ = tx.send(Outcome::Failed {
                        stage: "fw version",
                        msg: "no device connected".into(),
                    });
                }
                Some(sess) => match sess.dev.firmware_version() {
                    Ok(v) => {
                        let _ = tx.send(Outcome::FwVersion(v));
                    }
                    Err(e) => {
                        let _ = tx.send(Outcome::Failed {
                            stage: "fw version",
                            msg: format!("{e:#}"),
                        });
                    }
                },
            },
            Job::PollStatus => {
                if let Some(sess) = session.as_mut() {
                    if let Some(s) = sess.dev.poll_status() {
                        let _ = tx.send(Outcome::Status(s));
                    }
                }
            }
            Job::LoadPackage(path) => match FirmwarePackage::parse(&path) {
                Ok(pkg) => {
                    let _ = tx.send(Outcome::Package(Arc::new(pkg)));
                }
                Err(e) => {
                    let _ = tx.send(Outcome::Failed {
                        stage: "package",
                        msg: format!("{e:#}"),
                    });
                }
            },
            Job::Flash(pkg) => match session.as_mut() {
                None => {
                    let _ = tx.send(Outcome::Failed {
                        stage: "flash",
                        msg: "no device connected".into(),
                    });
                }
                Some(sess) => match firmware::flash_with(&mut sess.dev, &pkg, |done, total| {
                    let _ = tx.send(Outcome::FlashProgress(done, total));
                }) {
                    Ok(()) => {
                        // The device reboots into the new firmware and may
                        // re-enumerate slowly: retry for a few seconds
                        // instead of one 3 s shot (finding R3), mirroring
                        // the CLI's `cmd_update`. On success the block
                        // snapshot is re-read too, so the next apply does
                        // not write against a pre-flash baseline
                        // (finding B14).
                        let mut reconnected = None;
                        let mut last_err = None;
                        for _ in 0..FLASH_RECONNECT_ATTEMPTS {
                            std::thread::sleep(Duration::from_secs(1));
                            match connect_session(catalog, want_dongle) {
                                Ok(sess2) => {
                                    reconnected = Some(sess2);
                                    break;
                                }
                                Err(e) => last_err = Some(e),
                            }
                        }
                        match reconnected {
                            Some(mut sess2) => {
                                let snap = read_all(&mut sess2.dev);
                                blocks = snap.blocks;
                                let fw_version = snap.fw_version;
                                if let Some(v) = fw_version {
                                    // remember the flashed version under the
                                    // *reconnected* identity: a firmware
                                    // update can change the PID (B5).
                                    let mut cfg = Config::load().unwrap_or_default();
                                    cfg.device_mut(sess2.vid, sess2.pid).fw_version = Some(v);
                                    let _ = cfg.save();
                                }
                                let rc = FlashReconnect {
                                    vid: sess2.vid,
                                    pid: sess2.pid,
                                    profile: sess2.profile.clone(),
                                    link: sess2.link,
                                    settings: snap.settings,
                                    battery: snap.battery,
                                    warnings: snap.warnings,
                                };
                                session = Some(sess2);
                                let _ = tx.send(Outcome::Flashed {
                                    fw_version,
                                    reconnected: Some(rc),
                                });
                            }
                            None => {
                                session = None;
                                let _ = tx.send(Outcome::Warned(format!(
                                    "reconnect after flash: {}",
                                    last_err
                                        .map(|e| format!("{e:#}"))
                                        .unwrap_or_else(|| "device did not reappear".into())
                                )));
                                let _ = tx.send(Outcome::Flashed {
                                    fw_version: None,
                                    reconnected: None,
                                });
                            }
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Outcome::Failed {
                            stage: "flash",
                            msg: format!("{e:#}"),
                        });
                    }
                },
            },
        }
    }
}

pub struct RapooApp {
    // connection (the Device itself lives on the worker thread — finding G1)
    connected: bool,
    vid: u16,
    pid: u16,
    profile: DeviceProfile,
    link: Option<Link>,
    want_dongle: bool,

    // worker plumbing
    cmd_tx: mpsc::Sender<Job>,
    out_rx: mpsc::Receiver<Outcome>,
    in_flight: usize,

    // state
    settings: Settings,
    status: Option<StatusReport>,
    battery: Option<(u8, &'static str)>,
    fw_version: Option<u32>,
    fw_progress: Option<(usize, usize)>,
    error: Option<String>,
    log: Vec<String>,

    // catalog-derived lists, computed once per connection instead of being
    // re-parsed every frame (finding G12)
    report_rates: Vec<u32>,
    lod_options: Vec<String>,
    factory_dpi: Vec<(u32, u32, bool)>,
    base_functions: Vec<(i64, String)>,
    factory_light: Option<String>,
    dpi_range: (u32, u32),

    // ui
    tab: Tab,
    fw_package_path: String,
    fw_package: Option<Arc<FirmwarePackage>>,
}

impl RapooApp {
    pub fn new(want_dongle: bool) -> Self {
        let (cmd_tx, out_rx) = spawn_worker(want_dongle);
        let mut app = Self {
            connected: false,
            vid: 0,
            pid: 0,
            profile: DeviceProfile::placeholder(),
            link: None,
            want_dongle,
            cmd_tx,
            out_rx,
            in_flight: 0,
            settings: Settings::default(),
            status: None,
            battery: None,
            fw_version: None,
            fw_progress: None,
            error: None,
            log: vec![],
            report_rates: Vec::new(),
            lod_options: Vec::new(),
            factory_dpi: Vec::new(),
            base_functions: Vec::new(),
            factory_light: None,
            dpi_range: (DPI_MIN, DPI_MAX),
            tab: Tab::Status,
            fw_package_path: String::new(),
            fw_package: None,
        };
        app.refresh_catalog_cache();
        // Connect asynchronously: the first frame paints immediately and
        // discovery runs off the UI thread (findings G1, G9).
        app.post(Job::Connect {
            dongle: want_dongle,
        });
        app
    }

    fn post(&mut self, job: Job) {
        self.in_flight += 1;
        if self.cmd_tx.send(job).is_err() {
            self.in_flight -= 1;
            self.error = Some("worker thread is gone".into());
        }
    }

    fn log(&mut self, msg: impl Into<String>) {
        let m = msg.into();
        log::info!("{}", m);
        self.log.push(m);
        if self.log.len() > 200 {
            self.log.drain(..50);
        }
    }

    /// Compute every catalog-derived list once per connection instead of
    /// re-parsing the capability JSON every frame (finding G12), including
    /// the per-model DPI slider limits (finding G14).
    fn refresh_catalog_cache(&mut self) {
        let p = &self.profile;
        let rates = p.report_rates();
        self.report_rates = if rates.is_empty() {
            POLL_RATES.iter().map(|(h, _)| *h).collect()
        } else {
            rates
        };
        self.lod_options = p.lod_options();
        self.factory_dpi = p.factory_dpi();
        self.base_functions = p.base_functions();
        self.factory_light = factory_light_summary(p);
        self.dpi_range = p.dpi_range().unwrap_or((DPI_MIN, DPI_MAX));
    }

    /// Apply everything the worker reported since the last frame. Errors set
    /// here are drawn in this same frame (finding G10 — nothing is set after
    /// the banner was already taken).
    fn drain_outcomes(&mut self) {
        while let Ok(outcome) = self.out_rx.try_recv() {
            self.apply_outcome(outcome);
        }
    }

    /// Fold one worker outcome into the UI state. Split out of
    /// `drain_outcomes` so synthetic outcomes can be unit-tested without a
    /// device (coverage gap 2).
    fn apply_outcome(&mut self, outcome: Outcome) {
        if outcome.terminal() {
            self.in_flight = self.in_flight.saturating_sub(1);
        }
        match outcome {
            Outcome::Connected {
                vid,
                pid,
                profile,
                link,
                settings,
                battery,
                fw_version,
                warnings,
            } => {
                self.connected = true;
                self.vid = vid;
                self.pid = pid;
                self.profile = profile;
                self.link = Some(link);
                self.settings = settings;
                self.battery = battery;
                self.fw_version = fw_version;
                // fresh session: no pushed report yet, and nothing stale
                // from a previous device survives (finding G8).
                self.status = None;
                self.fw_progress = None;
                self.error = None;
                self.refresh_catalog_cache();
                self.log(format!(
                    "connected: {} ({:04x}:{:04x}) via {link:?}",
                    self.profile.name, vid, pid
                ));
                for w in warnings {
                    self.log(format!("warning: {w}"));
                }
            }
            Outcome::Disconnected { error } => {
                self.connected = false;
                self.vid = 0;
                self.pid = 0;
                self.profile = DeviceProfile::placeholder();
                self.link = None;
                self.settings = Settings::default();
                self.status = None;
                self.battery = None;
                self.fw_version = None;
                self.fw_progress = None;
                self.refresh_catalog_cache();
                self.error = error;
                self.log("disconnected");
            }
            Outcome::Refreshed {
                settings,
                settings_ok,
                battery,
                fw_version,
                warnings,
            } => {
                if settings_ok {
                    self.settings = settings;
                    self.log("device refreshed");
                } else {
                    // Keep the last known values instead of presenting the
                    // defaults of a failed read as the device state, and do
                    // not destroy the user's pending edits (finding R1).
                    self.log("refresh: settings unreadable — keeping last known values");
                }
                if battery.is_some() {
                    self.battery = battery;
                }
                if fw_version.is_some() {
                    self.fw_version = fw_version;
                }
                for w in warnings {
                    self.log(format!("warning: {w}"));
                }
            }
            Outcome::Applied { settings, changed } => {
                self.settings = settings;
                self.log(format!("applied {changed} block write(s)"));
            }
            Outcome::Battery((pct, state)) => {
                self.battery = Some((pct, state));
                self.log(format!("battery {pct}% {state}"));
            }
            Outcome::FwVersion(v) => {
                self.fw_version = Some(v);
                self.log(format!("firmware version {v}"));
            }
            Outcome::Status(s) => {
                self.status = Some(s);
            }
            Outcome::Package(pkg) => {
                let desc = pkg.describe();
                self.fw_package = Some(pkg);
                self.log(desc);
            }
            Outcome::FlashProgress(done, total) => {
                self.fw_progress = Some((done, total));
            }
            Outcome::Flashed {
                fw_version,
                reconnected,
            } => {
                self.fw_progress = None;
                match reconnected {
                    Some(rc) => {
                        // The device re-enumerated: adopt its fresh identity
                        // and the freshly read settings — no pre-flash value
                        // survives (finding B13).
                        self.connected = true;
                        self.vid = rc.vid;
                        self.pid = rc.pid;
                        self.profile = rc.profile;
                        self.link = Some(rc.link);
                        self.settings = rc.settings;
                        self.battery = rc.battery;
                        self.fw_version = fw_version;
                        self.status = None;
                        self.error = None;
                        self.refresh_catalog_cache();
                        self.log("flash complete — device reconnected");
                        for w in rc.warnings {
                            self.log(format!("warning: {w}"));
                        }
                    }
                    None => {
                        // Reconnect failed: clear every device value so no
                        // stale pre-flash state is presented as current
                        // (finding B14).
                        self.connected = false;
                        self.vid = 0;
                        self.pid = 0;
                        self.profile = DeviceProfile::placeholder();
                        self.link = None;
                        self.settings = Settings::default();
                        self.battery = None;
                        self.fw_version = fw_version;
                        self.status = None;
                        self.fw_progress = None;
                        self.refresh_catalog_cache();
                        self.log("flash complete — device did not reconnect; press Rescan");
                    }
                }
            }
            Outcome::Failed { stage, msg } => {
                let line = format!("{stage}: {msg}");
                // Accumulate so two jobs failing between two frames do not
                // hide the first error from the banner (finding R4); the log
                // already keeps every line.
                match self.error.take() {
                    Some(prev) => self.error = Some(format!("{prev}; {line}")),
                    None => self.error = Some(line),
                }
                self.log(format!("error ({stage}): {msg}"));
            }
            Outcome::Warned(msg) => {
                self.log(format!("warning: {msg}"));
            }
        }
    }

    /// Demand-driven repaints: poll the worker while a job is in flight and
    /// push status ~1/s while viewing the Status tab. Connected on other
    /// tabs and when disconnected, nothing is scheduled — the GUI stays at
    /// 0 fps idle (finding G13; the animated progress bar used to force 60 fps).
    fn schedule_repaint(&self, ctx: &egui::Context) {
        if self.in_flight > 0 {
            ctx.request_repaint_after(Duration::from_millis(50));
        } else if self.connected && self.tab == Tab::Status {
            ctx.request_repaint_after(Duration::from_secs(1));
            let _ = self.cmd_tx.send(Job::PollStatus);
        }
    }
}

impl Default for RapooApp {
    fn default() -> Self {
        Self::new(false)
    }
}

impl eframe::App for RapooApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.drain_outcomes();
        self.schedule_repaint(ui.ctx());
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
    /// Fixed header: brand, device identity, live status pills, link switch
    /// and rescan. Both post jobs to the worker (nothing blocks — G1).
    fn header(&mut self, ui: &mut egui::Ui) {
        let name = self.profile.name.clone();
        let vid = self.vid;
        let pid = self.pid;
        let link = self.link;
        let battery = self.battery;
        let fw = self.fw_version;
        let busy = self.in_flight > 0;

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
                            self.post(Job::Connect {
                                dongle: self.want_dongle,
                            });
                        }
                        // Link switch (finding G4): the GUI could previously
                        // never reach the dongle even with `--dongle`.
                        if ui
                            .button(if self.want_dongle {
                                "Use wired"
                            } else {
                                "Use dongle"
                            })
                            .clicked()
                        {
                            self.want_dongle = !self.want_dongle;
                            self.post(Job::Connect {
                                dongle: self.want_dongle,
                            });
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
                            if self.connected {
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
    /// Both actions post jobs to the worker (G1); they are disabled while a
    /// job is in flight or no device is connected (finding G15 — Apply used
    /// to be a silent no-op without a device).
    fn action_bar(&mut self, ui: &mut egui::Ui) {
        let last = self.log.last().cloned();
        let busy = self.in_flight > 0;
        egui::Panel::bottom("actions")
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .inner_margin(egui::Margin::symmetric(18, 9)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let apply = ui.add_enabled(
                        self.connected && !busy,
                        egui::Button::new(egui::RichText::new("Apply changes").strong())
                            .fill(ACCENT),
                    );
                    if apply.clicked() {
                        let desired = self.settings.clone();
                        self.post(Job::Apply(desired));
                    }
                    let reread = ui
                        .add_enabled(self.connected && !busy, egui::Button::new("Re-read device"));
                    if reread.clicked() {
                        self.post(Job::Refresh);
                    }
                    if busy {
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
        // Pushed reports arrive via the worker (PolStatus, ~1/s while this
        // tab is visible — finding G1/G13); nothing blocks or polls per frame.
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
                                )),
                            // no `.animate(true)`: it forced a repaint every
                            // frame (~60 fps) whenever the level was < 100%
                            // (finding G13). Updates arrive with the 1/s poll.
                        );
                    });
                    ui.add_space(10.0);
                    if s.full_status {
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
                    } else {
                        // Older/unknown generation (e.g. the 0xBB battery
                        // push): only the battery is decoded, so do not
                        // present the defaulted fields as real state
                        // (finding A8). The charge state is decoded from the
                        // push's final pair (finding A11).
                        ui.colored_label(
                            WEAK,
                            format!(
                                "Partial push — this device generation only reports the \
                                 battery: {}% ({}).",
                                s.battery_pct,
                                crate::protocol::charge_label(s.charge_state)
                            ),
                        );
                        kv_grid(ui, "status_kv", &[("Raw report".to_string(), hex(&s.raw))]);
                    }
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
            if self.connected {
                ui.horizontal(|ui| {
                    let idle = self.in_flight == 0;
                    if ui
                        .add_enabled(idle, egui::Button::new("Read battery (0xAA)"))
                        .clicked()
                    {
                        self.post(Job::ReadBattery);
                    }
                    ui.add_space(6.0);
                    if ui
                        .add_enabled(idle, egui::Button::new("Read firmware version (0xA3)"))
                        .clicked()
                    {
                        self.post(Job::ReadFwVersion);
                    }
                    ui.add_space(6.0);
                    if ui
                        .add_enabled(idle, egui::Button::new("Refresh settings"))
                        .clicked()
                    {
                        self.post(Job::Refresh);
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
        let factory = self.factory_dpi.clone();
        let (dpi_min, dpi_max) = self.dpi_range;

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
                                    .range(dpi_min..=dpi_max)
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
                                    .range(dpi_min..=dpi_max)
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
        let rates = self.report_rates.clone();
        let lod_options = self.lod_options.clone();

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
                // The stored field is i8 (-128..127, what the CLI accepts);
                // the slider keeps the practical window documented in
                // eeprom.rs — deliberate, not a bug.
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
        card(ui, "Factory lighting", |ui| {
            match self.factory_light.as_ref() {
                Some(text) => {
                    ui.monospace(text);
                }
                None => {
                    ui.colored_label(WEAK, "No factory lighting table in the catalog.");
                }
            }
        });

        ui.add_space(14.0);
        let buttons = self.base_functions.clone();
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
            // The package is held behind an Arc: loading and flashing post
            // jobs to the worker, so the window never freezes during the
            // transfer and a progress bar tracks it (finding G5). Cloning the
            // Arc costs one refcount bump instead of a deep Vec copy per
            // frame (finding G12). Flash is gated by `in_flight` like every
            // other job button: `connected` stays true during a flash, so
            // without the gate a second click would enqueue a redundant
            // re-flash behind the first (finding R2).
            let can_flash = self.fw_package.is_some() && self.connected && self.in_flight == 0;
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(self.in_flight == 0, egui::Button::new("Load package"))
                    .clicked()
                {
                    self.post(Job::LoadPackage(PathBuf::from(&self.fw_package_path)));
                }
                ui.add_space(6.0);
                if ui
                    .add_enabled(can_flash, egui::Button::new("Flash"))
                    .clicked()
                {
                    if let Some(pkg) = self.fw_package.clone() {
                        self.fw_progress = None;
                        self.post(Job::Flash(pkg));
                    }
                }
            });
            if let Some((done, total)) = self.fw_progress {
                ui.add_space(10.0);
                ui.add(
                    egui::ProgressBar::new(done as f32 / total.max(1) as f32)
                        .desired_width(240.0)
                        .text(format!("{done}/{total} chunks")),
                );
            }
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

/// Display label for a lift-off distance index. The stored `lod` is 1-based
/// into the model-specific mm scale (see `eeprom.rs`), so option `i` displays
/// as `options[i - 1]` — the write and the read agree (finding G7; the old
/// 0-based lookup made every selection display the next option).
fn lod_label(options: &[String], idx: u8) -> String {
    match idx.checked_sub(1).and_then(|i| options.get(i as usize)) {
        Some(name) => name.clone(),
        None => format!("level {}", idx),
    }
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
/// `want_dongle` carries the global `--dongle` flag (finding G4 — it used to
/// be discarded, making the dongle link unreachable from the GUI).
pub fn run(want_dongle: bool) -> eframe::Result {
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
            Ok(Box::new(RapooApp::new(want_dongle)))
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

    /// G7 regression: the stored `lod` is 1-based into the option list, so
    /// selecting option `i` (stored as `i + 1`) must display option `i`.
    #[test]
    fn lod_label_is_one_based() {
        let opts = vec!["0.7mm".to_string(), "1mm".to_string()];
        assert_eq!(lod_label(&opts, 1), "0.7mm");
        assert_eq!(lod_label(&opts, 2), "1mm");
        // 0 and out-of-range fall back to the raw level
        assert_eq!(lod_label(&opts, 0), "level 0");
        assert_eq!(lod_label(&opts, 5), "level 5");
    }

    /// G1 smoke test: the worker answers a Connect job with either a
    /// Connected or a Disconnected outcome (hardware-dependent) and never
    /// hangs or panics.
    #[test]
    fn worker_answers_connect() {
        let (tx, rx) = spawn_worker(false);
        tx.send(Job::Connect { dongle: false }).unwrap();
        let outcome = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("worker answered the connect job");
        assert!(matches!(
            outcome,
            Outcome::Connected { .. } | Outcome::Disconnected { .. }
        ));
    }

    /// Build an app with no worker thread: the channels exist but nobody
    /// listens, so outcomes are fed through `apply_outcome` directly
    /// (coverage gap 2).
    fn app_without_worker() -> RapooApp {
        let (cmd_tx, _cmd_rx) = mpsc::channel();
        let (_out_tx, out_rx) = mpsc::channel();
        let mut app = RapooApp {
            connected: false,
            vid: 0,
            pid: 0,
            profile: DeviceProfile::placeholder(),
            link: None,
            want_dongle: false,
            cmd_tx,
            out_rx,
            in_flight: 0,
            settings: Settings::default(),
            status: None,
            battery: None,
            fw_version: None,
            fw_progress: None,
            error: None,
            log: vec![],
            report_rates: Vec::new(),
            lod_options: Vec::new(),
            factory_dpi: Vec::new(),
            base_functions: Vec::new(),
            factory_light: None,
            dpi_range: (DPI_MIN, DPI_MAX),
            tab: Tab::Status,
            fw_package_path: String::new(),
            fw_package: None,
        };
        app.refresh_catalog_cache();
        app
    }

    /// Gap 2: Disconnected clears every device value and records the error.
    #[test]
    fn disconnected_clears_all_state() {
        let mut app = app_without_worker();
        app.connected = true;
        app.vid = 0x24AE;
        app.pid = 0x4433;
        app.link = Some(Link::Wired);
        app.settings.dpi[0] = 1600;
        app.battery = Some((55, "discharging"));
        app.fw_version = Some(125);
        app.fw_progress = Some((2, 5));
        app.in_flight = 1;

        app.apply_outcome(Outcome::Disconnected {
            error: Some("no device".into()),
        });

        assert!(!app.connected);
        assert_eq!(app.vid, 0);
        assert_eq!(app.pid, 0);
        assert_eq!(
            app.profile.name,
            DeviceProfile::placeholder().name,
            "profile must reset to the placeholder"
        );
        assert!(app.link.is_none());
        assert_eq!(app.settings, Settings::default());
        assert!(app.battery.is_none());
        assert!(app.fw_version.is_none());
        assert!(app.fw_progress.is_none());
        assert_eq!(app.error.as_deref(), Some("no device"));
        assert_eq!(app.in_flight, 0, "terminal outcome completes the job");
    }

    /// Gap 2 / B13: a flash that reconnects adopts the fresh identity and
    /// settings; nothing pre-flash survives.
    #[test]
    fn flashed_reconnected_applies_fresh_identity() {
        let mut app = app_without_worker();
        // pre-flash state
        app.connected = true;
        app.vid = 0x24AE;
        app.pid = 0x4433;
        app.settings.dpi[0] = 800;
        app.battery = Some((10, "discharging"));
        app.fw_version = Some(100);
        app.fw_progress = Some((5, 5));

        let mut new_settings = Settings::default();
        new_settings.dpi[0] = 3200;
        app.apply_outcome(Outcome::Flashed {
            fw_version: Some(126),
            reconnected: Some(FlashReconnect {
                vid: 0x24AE,
                pid: 0x9999, // a firmware update can change the PID
                profile: DeviceProfile::placeholder(),
                link: Link::Wired,
                settings: new_settings.clone(),
                battery: Some((100, "charging")),
                warnings: vec!["battery read retry".into()],
            }),
        });

        assert!(app.connected);
        assert_eq!(app.pid, 0x9999, "identity must come from the reconnect");
        assert_eq!(
            app.settings, new_settings,
            "settings must be the fresh read"
        );
        assert_eq!(app.battery, Some((100, "charging")));
        assert_eq!(app.fw_version, Some(126));
        assert!(app.fw_progress.is_none());
        assert!(app.log.iter().any(|l| l.contains("reconnected")));
        assert!(
            app.log.iter().any(|l| l.contains("battery read retry")),
            "reconnect warnings must reach the log"
        );
    }

    /// Gap 2 / B14: a flash that does not reconnect clears every device
    /// value so stale pre-flash state is never presented as current.
    #[test]
    fn flashed_without_reconnect_clears_state() {
        let mut app = app_without_worker();
        app.connected = true;
        app.vid = 0x24AE;
        app.pid = 0x4433;
        app.link = Some(Link::Wired);
        app.settings.dpi[0] = 800;
        app.battery = Some((10, "discharging"));
        app.fw_version = Some(100);
        app.fw_progress = Some((5, 5));

        app.apply_outcome(Outcome::Flashed {
            fw_version: None,
            reconnected: None,
        });

        assert!(!app.connected);
        assert_eq!(app.vid, 0);
        assert_eq!(app.pid, 0);
        assert!(app.link.is_none());
        assert_eq!(app.settings, Settings::default());
        assert!(app.battery.is_none());
        assert!(app.fw_version.is_none());
        assert!(app.fw_progress.is_none());
        assert!(app.log.iter().any(|l| l.contains("did not reconnect")));
    }

    /// Gap 2: only terminal outcomes complete an in-flight job; progress,
    /// warnings and pushed status do not.
    #[test]
    fn in_flight_counts_only_terminal_outcomes() {
        let mut app = app_without_worker();
        app.in_flight = 5;

        // non-terminal: no decrement
        app.apply_outcome(Outcome::FlashProgress(1, 4));
        app.apply_outcome(Outcome::Warned("transient".into()));
        assert_eq!(app.in_flight, 5);

        // terminal: one decrement each
        app.apply_outcome(Outcome::Battery((50, "charging")));
        app.apply_outcome(Outcome::FwVersion(7));
        assert_eq!(app.in_flight, 3);
    }

    /// R1 regression: a refresh whose settings read failed must not clobber
    /// the last known values (e.g. the user's pending edits) with the
    /// defaults of the failed read.
    #[test]
    fn refreshed_failure_keeps_settings() {
        let mut app = app_without_worker();
        app.connected = true;
        app.settings.dpi[0] = 1600;
        app.settings.dpi[1] = 800;
        app.in_flight = 1;

        app.apply_outcome(Outcome::Refreshed {
            settings: Settings::default(), // defaults of the failed read
            settings_ok: false,
            battery: None,
            fw_version: None,
            warnings: vec![],
        });

        assert_eq!(app.settings.dpi[0], 1600, "last known dpi.1 kept");
        assert_eq!(app.settings.dpi[1], 800, "last known dpi.2 kept");
        assert_eq!(app.in_flight, 0, "terminal outcome completes the job");
        assert!(
            app.log
                .iter()
                .any(|l| l.contains("keeping last known values")),
            "must log the fallback: {:?}",
            app.log
        );

        // And the successful path still adopts the new settings.
        let mut s = Settings::default();
        s.dpi[0] = 3200;
        app.apply_outcome(Outcome::Refreshed {
            settings: s,
            settings_ok: true,
            battery: None,
            fw_version: None,
            warnings: vec![],
        });
        assert_eq!(app.settings.dpi[0], 3200);
    }

    /// R4 regression: two failures arriving between frames must not hide the
    /// first error — the banner accumulates them.
    #[test]
    fn failed_errors_accumulate() {
        let mut app = app_without_worker();
        app.in_flight = 2;

        app.apply_outcome(Outcome::Failed {
            stage: "read",
            msg: "first".into(),
        });
        assert_eq!(app.error.as_deref(), Some("read: first"));

        app.apply_outcome(Outcome::Failed {
            stage: "apply",
            msg: "second".into(),
        });
        assert_eq!(
            app.error.as_deref(),
            Some("read: first; apply: second"),
            "the second failure must not hide the first"
        );
        assert_eq!(app.in_flight, 0);
        // the log keeps every line separately
        assert!(app.log.iter().any(|l| l.contains("first")));
        assert!(app.log.iter().any(|l| l.contains("second")));
    }
}
