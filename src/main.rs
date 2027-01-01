//! rapoo — Linux port of RapooGameDev (Rapoo gaming device software).
//!
//! CLI + GUI over the Rapoo vendor protocol (report 0xBA, verified against
//! Windows driver 1.6.29). Subcommands mirror the original app's functions.

mod catalog;
mod config;
mod device;
mod eeprom;
mod firmware;
mod gui;
mod hidraw;
mod protocol;

use std::process::ExitCode;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};

use crate::catalog::Catalog;
use crate::config::Config;
use crate::device::{Device, Link};
use crate::eeprom::{Settings, DEBOUNCE_MS};
use crate::firmware::FirmwarePackage;
use crate::protocol::{code_to_hz, hz_to_code, StatusReport};

#[derive(Parser)]
#[command(
    name = "rapoo",
    version,
    about = "Rapoo device software for Linux (port of RapooGameDev)"
)]
struct Cli {
    /// Select the 2.4 GHz dongle link instead of the wired one.
    #[arg(long, global = true)]
    dongle: bool,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List connected Rapoo hidraw nodes and catalog matches.
    List,
    /// Show device information (model, firmware, battery, link).
    Info {
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
    },
    /// Read settings (all, or the given fields).
    Get {
        /// Field names, e.g. dpi.1 polling.wireless sleep.
        #[arg(trailing_var_arg = true)]
        fields: Vec<String>,
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
    },
    /// Set one setting: `rapoo set <field> <value>`.
    Set {
        /// Field name (dpi.1..dpi.7, dpi.active, polling.wireless,
        /// polling.cable, scan, lod, motion, snap, ripple, glass, angle,
        /// debounce.press, debounce.release, sleep).
        field: String,
        /// New value. Negative values are accepted (e.g. `angle -30`);
        /// prefix with `--` only if the value itself starts with a dash.
        #[arg(allow_hyphen_values = true)]
        value: String,
    },
    /// Live-monitor pushed status reports (Ctrl-C to stop).
    Monitor {
        /// Refresh interval in seconds for on-demand queries (1 or more).
        #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u64).range(1..))]
        interval: u64,
    },
    /// Open the graphical interface.
    Gui,
    /// Firmware: `rapoo update <pkg.zip>` or `rapoo update --list [dir]`.
    Update {
        /// Package path (zip). Omitted with --list to scan directories.
        package: Option<std::path::PathBuf>,
        /// List available packages instead of flashing.
        #[arg(long)]
        list: bool,
        /// Directory to scan for packages (with --list).
        #[arg(long)]
        dir: Option<std::path::PathBuf>,
        /// Flash even when the version looks unchanged.
        #[arg(long)]
        force: bool,
    },
    /// Dump a raw EEPROM region: `rapoo dump <addr> <len>`.
    Dump {
        /// Address (hex or decimal).
        addr: String,
        /// Length in bytes.
        len: usize,
    },
    /// Show the saved user configuration file.
    ConfigShow,
}

fn main() -> ExitCode {
    // Restore SIGPIPE's default disposition. Rust's std sets it to
    // SIG_IGN, so `rapoo list | head` would panic with "broken pipe"
    // instead of dying quietly on SIGPIPE (exit 141) like any Unix tool.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    env_logger::init();
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            let mut src = e.root_cause();
            while let Some(c) = src.source() {
                eprintln!("  caused by: {c}");
                src = c;
            }
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    match cli.cmd {
        Cmd::List => cmd_list(),
        Cmd::Info { json } => cmd_info(cli.dongle, json),
        Cmd::Get { fields, json } => {
            // `trailing_var_arg` swallows a `--json` placed after the field
            // names (finding B11); split it back out so both orders work.
            let (fields, json) = split_trailing_json(fields, json);
            cmd_get(cli.dongle, &fields, json)
        }
        Cmd::Set { field, value } => cmd_set(cli.dongle, &field, &value),
        Cmd::Monitor { interval } => cmd_monitor(cli.dongle, interval),
        Cmd::Gui => gui::run(cli.dongle).map_err(|e| anyhow::anyhow!("gui: {e}")),
        Cmd::Update {
            package,
            list,
            dir,
            force,
        } => cmd_update(package, list, dir, force, cli.dongle),
        Cmd::Dump { addr, len } => cmd_dump(cli.dongle, &addr, len),
        Cmd::ConfigShow => cmd_config_show(),
    }
}

/// Connect helper: pick + open a device, returning it with its catalog name.
fn connect(dongle: bool) -> Result<(Device, String, u16, u16)> {
    let catalog = Catalog::load()?;
    let found = device::pick(&catalog, dongle)?;
    let profile = catalog.resolve(found.node.vid, found.node.pid);
    let dev = Device::open(&found, &profile.name)?;
    Ok((dev, profile.name, found.node.vid, found.node.pid))
}

/// `Get`'s `trailing_var_arg` swallows a `--json` placed after the field
/// names (`rapoo get dpi.1 --json`); split it back out so both orders work
/// (finding B11).
fn split_trailing_json(mut fields: Vec<String>, mut json: bool) -> (Vec<String>, bool) {
    if fields.iter().any(|f| f == "--json") {
        fields.retain(|f| f != "--json");
        json = true;
    }
    (fields, json)
}

// ---------------------------------------------------------------------------
// subcommands
// ---------------------------------------------------------------------------

fn cmd_list() -> Result<()> {
    let catalog = Catalog::load()?;
    let nodes = hidraw::enumerate()?;
    println!(
        "{:<10} {:<6} {:<6} {:<28} {:<8} reports",
        "node", "vid", "pid", "model", "link"
    );
    for n in &nodes {
        if n.vid != 0x24AE {
            continue;
        }
        let has_ba = hidraw::descriptor_has_report(n, protocol::RID);
        let profile = catalog.resolve(n.vid, n.pid);
        let link = if (0x1200..=0x18FF).contains(&n.pid) {
            "dongle"
        } else {
            "wired"
        };
        let reports: Vec<String> = hidraw::parse_vendor_reports(&n.descriptor)
            .into_iter()
            .map(|r| format!("{:02X}({}i/{}o)", r.id, r.in_bytes, r.out_bytes))
            .collect();
        println!(
            "{:<10} {:04X}   {:04X}   {:<28} {:<8} {}{}",
            n.path.display(),
            n.vid,
            n.pid,
            profile.name,
            link,
            reports.join(" "),
            if has_ba { "" } else { "  [no 0xBA]" }
        );
    }
    Ok(())
}

fn cmd_info(dongle: bool, json: bool) -> Result<()> {
    let (mut dev, name, vid, pid) = connect(dongle)?;
    let fw = dev.firmware_version().ok();
    let bat = dev.battery().ok();
    let settings = dev.read_settings().ok();
    if json {
        let mut map = serde_json::Map::new();
        map.insert("name".into(), serde_json::Value::String(name.clone()));
        map.insert("vid".into(), serde_json::Value::from(vid));
        map.insert("pid".into(), serde_json::Value::from(pid));
        map.insert(
            "link".into(),
            serde_json::Value::String(format!("{:?}", dev.link())),
        );
        map.insert("path".into(), serde_json::Value::String(dev.path()));
        map.insert("fw_version".into(), serde_json::Value::String(opt_u32(fw)));
        map.insert(
            "battery".into(),
            match bat {
                Some((pct, state)) => {
                    let mut m = serde_json::Map::new();
                    m.insert("pct".into(), serde_json::Value::from(pct));
                    m.insert("state".into(), serde_json::Value::String(state.to_string()));
                    serde_json::Value::Object(m)
                }
                None => serde_json::Value::Null,
            },
        );
        if let Some(s) = settings {
            map.insert("settings".into(), serde_json::to_value(s)?);
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::Value::Object(map))?
        );
        return Ok(());
    }
    println!("model    : {name}");
    println!("vid:pid  : {vid:04X}:{pid:04X}");
    println!("link     : {:?} ({})", dev.link(), dev.link().target());
    println!("path     : {}", dev.path());
    println!("fw ver   : {}", opt_u32(fw));
    println!(
        "battery  : {}",
        match bat {
            Some((pct, state)) => format!("{pct}% {state}"),
            None => "n/a".into(),
        }
    );
    if let Some(s) = settings {
        println!("settings : {}", serde_json::to_string(&s)?);
    }
    Ok(())
}

fn cmd_get(dongle: bool, fields: &[String], json: bool) -> Result<()> {
    let (mut dev, name, _vid, _pid) = connect(dongle)?;
    let settings = dev.read_settings()?;
    let selected: Vec<(&str, String)> = if fields.is_empty() {
        all_fields(&settings)
    } else {
        let mut out = vec![];
        for f in fields {
            out.push((f.as_str(), field_get(&settings, f)?));
        }
        out
    };
    if json {
        let mut map = serde_json::Map::new();
        for (k, v) in &selected {
            map.insert((*k).to_string(), serde_json::Value::String(v.clone()));
        }
        println!(
            "{}",
            serde_json::to_string(&serde_json::Value::Object(map))?
        );
        return Ok(());
    }
    println!("# {name}");
    for (k, v) in selected {
        println!("{:<20} {}", k, v);
    }
    Ok(())
}

fn cmd_set(dongle: bool, field: &str, value: &str) -> Result<()> {
    let (mut dev, name, vid, pid) = connect(dongle)?;
    let blocks = dev.read_blocks()?;
    let mut settings = Settings::from_blocks(&blocks);
    let before = field_get(&settings, field)?;
    field_set(&mut settings, field, value)?;
    let after = field_get(&settings, field)?;
    // Reject an out-of-range DPI before the hardware silently ignores it and
    // the verify step fails with an opaque "verify failed" (finding A3). The
    // catalog carries per-model limits; the GUI already enforces them.
    let catalog = Catalog::load()?;
    if let Some((min, max)) = catalog.resolve(vid, pid).dpi_range() {
        if let Some(v) = dpi_value_for(field, &settings) {
            if v < min || v > max {
                bail!("{field} = {v} is outside this model's DPI range {min}..={max}");
            }
        }
    }
    let changed = match dev.write_settings(&blocks, &settings) {
        Ok(n) => n,
        Err(e) => {
            // A DPI write that fails verification on hardware that silently
            // ignored the value: point at the model's documented range when
            // the catalog knows it, so the failure is actionable (finding
            // A3, second half).
            if dpi_value_for(field, &settings).is_some() {
                if let Some((min, max)) = catalog.resolve(vid, pid).dpi_range() {
                    eprintln!(
                        "hint: {name} accepts dpi {min}..={max} (this model's documented range)"
                    );
                }
            }
            return Err(e);
        }
    };
    // Save to the user config mirror. Exit-code contract (finding A7): the
    // device write above is the primary operation, so a failed config save
    // is reported ("config NOT saved") but does NOT fail the command — the
    // value really was applied to the device. Scripts should treat the
    // printed line, not just the exit code, when the mirror matters.
    let mut cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            log::warn!("config load failed, starting fresh: {e:#}");
            Config::default()
        }
    };
    {
        let entry = cfg.device_mut(vid, pid);
        entry.name = name.clone();
        entry.settings = settings.clone();
    }
    let saved = cfg.save().is_ok();
    println!(
        "{name}: {field} {before} -> {after} ({} block write(s), {})",
        changed.len(),
        if saved {
            "config saved"
        } else {
            "config NOT saved"
        }
    );
    Ok(())
}

fn cmd_monitor(dongle: bool, interval: u64) -> Result<()> {
    let (mut dev, name, _vid, _pid) = connect(dongle)?;
    println!("monitoring {name} ({:?}) — Ctrl-C to stop", dev.link());
    let mut last: Option<StatusReport> = None;
    let mut ticks = 0u64;
    // the CLI documents `interval` in SECONDS; the loop ticks every 50 ms,
    // so convert once (saturating: a huge interval must not overflow).
    let every = interval.max(1).saturating_mul(20);
    // Consecutive on-demand-query failures: a disconnected or deaf device
    // used to make this loop spin silently forever (finding A1). After
    // MONITOR_MAX_MISSES misses in a row, report and exit non-zero.
    let mut misses = 0u32;
    const MONITOR_MAX_MISSES: u32 = 3;
    loop {
        if let Some(s) = dev.poll_status() {
            if last.as_ref() != Some(&s) {
                if s.full_status {
                    println!(
                        "status: conn={} battery={}% stage={} polling={}Hz profile={}",
                        if s.is_wired() { "wired" } else { "wireless" },
                        s.battery_pct,
                        s.active_stage,
                        code_to_hz(s.polling_code)
                            .map(|h| h.to_string())
                            .unwrap_or_else(|| format!("0x{:02X}", s.polling_code)),
                        s.profile
                    );
                } else {
                    // Older/unknown generation: only the battery is decoded;
                    // do not present the defaulted fields as real state
                    // (finding A8). The charge state comes from the final
                    // pair of the push (finding A11).
                    println!(
                        "status: battery={}% {} (partial push)",
                        s.battery_pct,
                        crate::protocol::charge_label(s.charge_state)
                    );
                }
                last = Some(s);
            }
        }
        ticks += 1;
        if ticks.is_multiple_of(every) {
            match dev.battery() {
                Ok((pct, state)) => {
                    misses = 0;
                    println!("battery: {pct}% {state}");
                }
                Err(e) => {
                    misses += 1;
                    if misses >= MONITOR_MAX_MISSES {
                        bail!("device stopped responding after {misses} queries: {e:#}");
                    }
                    eprintln!("warning: device query {misses}/{MONITOR_MAX_MISSES} failed: {e:#}");
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn cmd_update(
    package: Option<std::path::PathBuf>,
    list: bool,
    dir: Option<std::path::PathBuf>,
    force: bool,
    dongle: bool,
) -> Result<()> {
    if list {
        let dirs: Vec<std::path::PathBuf> = match dir {
            Some(d) => vec![d],
            None => vec![
                std::path::PathBuf::from("Update/Local"),
                std::path::PathBuf::from("/usr/share/rapoo/firmware"),
                std::path::PathBuf::from(
                    "/home/m1uryci0/Downloads/Rapoo/RapooGameDev/Update/Local",
                ),
            ],
        };
        let mut found = vec![];
        for d in &dirs {
            if d.is_dir() {
                found.extend(firmware::find_packages(d)?);
            }
        }
        if found.is_empty() {
            println!("no firmware packages found in:");
            for d in &dirs {
                println!("  {}", d.display());
            }
            return Ok(());
        }
        for p in found {
            match FirmwarePackage::parse(&p) {
                Ok(pkg) => println!("{}", pkg.describe()),
                Err(e) => println!("{}: ERROR {e}", p.display()),
            }
        }
        return Ok(());
    }

    if dir.is_some() {
        eprintln!("warning: --dir only applies with --list — ignoring");
    }

    let package = package.context("provide a package zip (or --list to scan)")?;
    let pkg = FirmwarePackage::parse(&package)?;
    println!("package: {}", pkg.describe());

    let (mut dev, _name, vid, pid) = connect(dongle)?;
    let current = dev.firmware_version().ok();
    println!("current firmware version: {}", opt_u32(current));

    let mut cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => {
            log::warn!("config load failed, starting fresh: {e:#}");
            Config::default()
        }
    };
    let known = cfg
        .devices
        .get(&Config::key(vid, pid))
        .and_then(|d| d.fw_version);
    if !force && current.is_some() && known == current {
        println!(
            "already up to date (last flashed version {}); use --force to reflash",
            opt_u32(known)
        );
        return Ok(());
    }

    firmware::flash(&mut dev, &pkg)?;
    // The device reboots into the new firmware. Reconnecting is best
    // effort (finding B5): a hard `?` here made a *successful* flash exit
    // non-zero and skipped the config save, so the next run saw the old
    // version and reflashed the same package. The device may re-enumerate
    // slowly: retry a few 1 s attempts instead of one 3 s shot (finding
    // R3, mirroring the GUI worker's flash reconnect).
    const RECONNECT_ATTEMPTS: u32 = 5;
    let mut saved_version = false;
    let mut last_err = None;
    for _ in 0..RECONNECT_ATTEMPTS {
        std::thread::sleep(std::time::Duration::from_secs(1));
        match connect(dongle) {
            Ok((mut dev2, _n2, v2, p2)) => {
                let new_ver = dev2.firmware_version().ok();
                println!("firmware version after update: {}", opt_u32(new_ver));
                if let Some(v) = new_ver {
                    // Key by the *reconnected* identity: a firmware update can
                    // change the PID (finding B5).
                    cfg.device_mut(v2, p2).fw_version = Some(v);
                    saved_version = true;
                }
                last_err = None;
                break;
            }
            Err(e) => last_err = Some(e),
        }
    }
    if let Some(e) = last_err {
        println!("flash complete, but the device did not re-enumerate: {e:#}");
        println!("replug it and run `rapoo info` to confirm the new version");
    }
    if saved_version {
        if let Err(e) = cfg.save() {
            log::warn!("saving user config failed: {e:#}");
        }
    }
    Ok(())
}

fn cmd_dump(dongle: bool, addr: &str, len: usize) -> Result<()> {
    let addr = parse_u32(addr)?;
    if len == 0 {
        // Distinct from "all chunks failed": a zero length is a typo, not a
        // deaf device (finding A4).
        bail!("dump length must be at least 1 byte");
    }
    // guard against runaway reads: each 8-byte chunk costs one exchange
    // (~50 ms), so a huge length would take hours without feedback.
    const MAX_DUMP: usize = 1 << 20; // 1 MiB
    if len > MAX_DUMP {
        bail!("dump length {len} exceeds 1 MiB");
    }
    let (mut dev, _name, _vid, _pid) = connect(dongle)?;
    let (data, failed) = dev.read_region(addr, len)?;
    let chunks = data.len().div_ceil(8);
    if failed == chunks {
        bail!("all {chunks} region chunks failed to read — device asleep? move it / replug");
    }
    if failed > 0 {
        // Never present unread chunks as valid data (finding B7).
        eprintln!("warning: {failed}/{chunks} chunks unreadable (shown as '?')");
    }
    for (i, chunk) in data.chunks(16).enumerate() {
        let hexstr: Vec<String> = chunk.iter().map(|b| format!("{:02X}", b)).collect();
        let ascii: String = chunk
            .iter()
            .map(|b| {
                if b.is_ascii_graphic() || *b == b' ' {
                    (*b as char).to_string()
                } else {
                    ".".into()
                }
            })
            .collect();
        println!(
            "{:04X}  {:<48}  {}",
            u64::from(addr) + i as u64 * 16,
            hexstr.join(" "),
            ascii
        );
    }
    Ok(())
}

fn cmd_config_show() -> Result<()> {
    let path = Config::path().context("no config directory")?;
    // Propagate load errors (finding B10 — a corrupt config must exit
    // non-zero so scripts can detect it). A missing file loads as the
    // default and exits 0.
    let c = Config::load().with_context(|| format!("loading {}", path.display()))?;
    println!("{}", serde_json::to_string_pretty(&c)?);
    Ok(())
}

// ---------------------------------------------------------------------------
// field mapping
// ---------------------------------------------------------------------------

fn all_fields(s: &Settings) -> Vec<(&'static str, String)> {
    let mut out = vec![];
    for i in 0..crate::eeprom::STAGES {
        out.push((leak_field(&format!("dpi.{}", i + 1)), s.dpi[i].to_string()));
        out.push((
            leak_field(&format!("dpi.y.{}", i + 1)),
            s.dpi_y[i].to_string(),
        ));
    }
    out.push((leak_field("dpi.active"), s.active_stage.to_string()));
    out.push((
        leak_field("polling.wireless"),
        s.polling_wireless.to_string(),
    ));
    out.push((leak_field("polling.cable"), s.polling_wired.to_string()));
    out.push((leak_field("scan"), s.scan_rate.to_string()));
    out.push((leak_field("lod"), s.lod.to_string()));
    out.push((leak_field("motion"), bool_str(s.motion_sync)));
    out.push((leak_field("snap"), bool_str(s.straight_line)));
    out.push((leak_field("ripple"), bool_str(s.corrugation)));
    out.push((leak_field("glass"), bool_str(s.glass_mode)));
    out.push((leak_field("angle"), s.sensor_angle.to_string()));
    out.push((leak_field("debounce.press"), s.debounce_press.to_string()));
    out.push((
        leak_field("debounce.release"),
        s.debounce_release.to_string(),
    ));
    out.push((leak_field("sleep"), s.sleep_minutes.to_string()));
    out
}

fn field_get(s: &Settings, name: &str) -> Result<String> {
    match name {
        "dpi.active" => Ok(s.active_stage.to_string()),
        "polling.wireless" => Ok(s.polling_wireless.to_string()),
        "polling.cable" => Ok(s.polling_wired.to_string()),
        "scan" => Ok(s.scan_rate.to_string()),
        "lod" => Ok(s.lod.to_string()),
        "motion" => Ok(bool_str(s.motion_sync)),
        "snap" => Ok(bool_str(s.straight_line)),
        "ripple" => Ok(bool_str(s.corrugation)),
        "glass" => Ok(bool_str(s.glass_mode)),
        "angle" => Ok(s.sensor_angle.to_string()),
        "debounce.press" => Ok(s.debounce_press.to_string()),
        "debounce.release" => Ok(s.debounce_release.to_string()),
        "sleep" => Ok(s.sleep_minutes.to_string()),
        other => {
            if let Some(stage) = other.strip_prefix("dpi.y.") {
                let idx: usize = stage.parse().context("dpi.y.<1..7>")?;
                if idx == 0 || idx > crate::eeprom::STAGES {
                    bail!("dpi.y index out of range");
                }
                Ok(s.dpi_y[idx - 1].to_string())
            } else if let Some(stage) = other.strip_prefix("dpi.") {
                let idx: usize = stage.parse().context("dpi.<1..7>")?;
                if idx == 0 || idx > crate::eeprom::STAGES {
                    bail!("dpi index out of range (1..={})", crate::eeprom::STAGES);
                }
                Ok(s.dpi[idx - 1].to_string())
            } else {
                bail!(
                    "unknown field '{other}' (try: dpi.1..dpi.7, dpi.y.1..dpi.y.7, dpi.active, \
                     polling.wireless, polling.cable, scan, lod, motion, snap, ripple, glass, \
                     angle, debounce.press, debounce.release, sleep)"
                )
            }
        }
    }
}

fn field_set(s: &mut Settings, name: &str, value: &str) -> Result<()> {
    match name {
        "dpi.active" => {
            let v: u8 = value.parse().context("1..7")?;
            if !(1..=7).contains(&v) {
                bail!("dpi.active must be 1..7");
            }
            s.active_stage = v;
        }
        "polling.wireless" | "polling.cable" => {
            let hz: u32 = value.parse().context("Hz value, e.g. 1000")?;
            let code = hz_to_code(hz)
                .context("not a known polling rate (125/250/500/1000/2000/4000/8000)")?;
            let _ = code;
            if name == "polling.wireless" {
                s.polling_wireless = hz;
            } else {
                s.polling_wired = hz;
            }
        }
        "scan" => {
            // accepts an index 3..6 or a Hz value (1000/2000/4000/8000).
            // The index form must be tried first: "4" also parses as u32
            // and would fall into the Hz map, which rejects it.
            let idx: u8 = match value.parse::<u8>() {
                Ok(i) if (3..=6).contains(&i) => i,
                _ => match value
                    .parse::<u32>()
                    .context("scan index 3..6 or Hz 1000/2000/4000/8000")?
                {
                    1000 => 3,
                    2000 => 4,
                    4000 => 5,
                    8000 => 6,
                    other => {
                        bail!("scan must be index 3..6 or Hz 1000/2000/4000/8000 (got {other})")
                    }
                },
            };
            s.scan_rate = idx;
        }
        "lod" => {
            let v: u8 = value.parse().context("level 0..11")?;
            if v > 11 {
                bail!("lod must be 0..11 (got {v})");
            }
            s.lod = v;
        }
        "motion" => s.motion_sync = parse_bool(value)?,
        "snap" => s.straight_line = parse_bool(value)?,
        "ripple" => s.corrugation = parse_bool(value)?,
        "glass" => s.glass_mode = parse_bool(value)?,
        "angle" => {
            let v: i8 = value.parse().context("-128..127")?;
            s.sensor_angle = v;
        }
        "debounce.press" | "debounce.release" => {
            let ms: u8 = value.parse().context("ms from the debounce table")?;
            if !DEBOUNCE_MS.contains(&ms) {
                bail!("debounce must be one of {:?}", DEBOUNCE_MS);
            }
            if name == "debounce.press" {
                s.debounce_press = ms;
            } else {
                s.debounce_release = ms;
            }
        }
        "sleep" => {
            let v: u8 = value.parse().context("minutes 1..60")?;
            if v == 0 || v > 60 {
                bail!("sleep must be 1..60 minutes");
            }
            s.sleep_minutes = v;
        }
        other => {
            if let Some(stage) = other.strip_prefix("dpi.y.") {
                let idx: usize = stage.parse().context("dpi.y.<1..7>")?;
                if idx == 0 || idx > crate::eeprom::STAGES {
                    bail!("dpi.y index out of range");
                }
                let v: u16 = value.parse().context("DPI value")?;
                s.dpi_y[idx - 1] = v;
            } else if let Some(stage) = other.strip_prefix("dpi.") {
                let idx: usize = stage.parse().context("dpi.<1..7>")?;
                if idx == 0 || idx > crate::eeprom::STAGES {
                    bail!("dpi index out of range");
                }
                let v: u16 = value.parse().context("DPI value")?;
                s.dpi[idx - 1] = v;
                s.dpi_y[idx - 1] = v; // keep X/Y in sync unless dpi.y.N is set
            } else {
                bail!("unknown field '{other}'");
            }
        }
    }
    Ok(())
}

/// The DPI value a `set` field writes, for range validation (finding A3).
/// `None` for non-DPI fields and for `dpi.active` (an index, not a DPI).
fn dpi_value_for(field: &str, s: &Settings) -> Option<u32> {
    if field == "dpi.active" {
        return None;
    }
    if let Some(stage) = field.strip_prefix("dpi.y.") {
        let idx: usize = stage.parse().ok()?;
        return idx
            .checked_sub(1)
            .and_then(|i| s.dpi_y.get(i))
            .map(|&v| u32::from(v));
    }
    if let Some(stage) = field.strip_prefix("dpi.") {
        let idx: usize = stage.parse().ok()?;
        return idx
            .checked_sub(1)
            .and_then(|i| s.dpi.get(i))
            .map(|&v| u32::from(v));
    }
    None
}

fn parse_bool(v: &str) -> Result<bool> {
    match v.to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" => Ok(true),
        "0" | "off" | "false" | "no" => Ok(false),
        _ => bail!("expected on/off/true/false/1/0, got '{v}'"),
    }
}

fn bool_str(b: bool) -> String {
    if b {
        "on".into()
    } else {
        "off".into()
    }
}

fn opt_u32(v: Option<u32>) -> String {
    v.map(|v| v.to_string()).unwrap_or_else(|| "n/a".into())
}

fn parse_u32(s: &str) -> Result<u32> {
    // Carry the argument in the error (finding B12 — a bare "invalid digit
    // found in string" did not say which input failed).
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).with_context(|| format!("parsing address {s:?}"))
    } else {
        s.parse::<u32>()
            .with_context(|| format!("parsing address {s:?}"))
    }
}

/// Leaky helper: turn a formatted String into a `&'static str` for the
/// field table (fields are fixed names, so leaking is fine here).
fn leak_field(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

// Link is used by cmd_info via dev.link(); keep the import meaningful.
#[allow(dead_code)]
fn _link_ref(_l: Link) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_bool_values() {
        assert!(parse_bool("on").unwrap());
        assert!(!parse_bool("off").unwrap());
        assert!(parse_bool("TRUE").unwrap());
        assert!(!parse_bool("0").is_err());
    }

    #[test]
    fn parse_u32_hex_and_dec() {
        assert_eq!(parse_u32("0x600").unwrap(), 0x600);
        assert_eq!(parse_u32("1536").unwrap(), 1536);
        assert!(parse_u32("zz").is_err());
    }

    #[test]
    fn field_get_set_roundtrip() {
        let mut s = Settings::default();
        s.dpi[0] = 800;
        s.dpi_y[0] = 800;
        field_set(&mut s, "dpi.1", "1600").unwrap();
        assert_eq!(s.dpi[0], 1600);
        assert_eq!(field_get(&s, "dpi.1").unwrap(), "1600");
        field_set(&mut s, "dpi.y.1", "400").unwrap();
        assert_eq!(field_get(&s, "dpi.y.1").unwrap(), "400");
        field_set(&mut s, "polling.wireless", "4000").unwrap();
        assert_eq!(s.polling_wireless, 4000);
        field_set(&mut s, "scan", "8000").unwrap();
        assert_eq!(s.scan_rate, 6);
        field_set(&mut s, "motion", "off").unwrap();
        assert!(!s.motion_sync);
        field_set(&mut s, "sleep", "15").unwrap();
        assert_eq!(s.sleep_minutes, 15);
    }

    #[test]
    fn field_errors() {
        let mut s = Settings::default();
        assert!(field_set(&mut s, "dpi.8", "400").is_err());
        assert!(field_set(&mut s, "nope", "1").is_err());
        assert!(field_set(&mut s, "sleep", "0").is_err());
        assert!(field_set(&mut s, "debounce.press", "3").is_err()); // 3 not in table
    }

    /// H1 regression: the index form ("3".."6") must be accepted even
    /// though it also parses as u32; the Hz form must keep working.
    #[test]
    fn scan_accepts_index_and_hz() {
        let mut s = Settings::default();
        field_set(&mut s, "scan", "3").unwrap();
        assert_eq!(s.scan_rate, 3);
        field_set(&mut s, "scan", "6").unwrap();
        assert_eq!(s.scan_rate, 6);
        field_set(&mut s, "scan", "8000").unwrap();
        assert_eq!(s.scan_rate, 6);
        field_set(&mut s, "scan", "1000").unwrap();
        assert_eq!(s.scan_rate, 3);
        assert!(field_set(&mut s, "scan", "2").is_err()); // out of index range
        assert!(field_set(&mut s, "scan", "7").is_err());
        assert!(field_set(&mut s, "scan", "500").is_err()); // not a known Hz
        assert!(field_set(&mut s, "scan", "zz").is_err());
    }

    /// L5 regression: lod must stay inside the documented 0..11 range.
    #[test]
    fn lod_range_validated() {
        let mut s = Settings::default();
        field_set(&mut s, "lod", "11").unwrap();
        assert_eq!(s.lod, 11);
        assert!(field_set(&mut s, "lod", "12").is_err());
        assert!(field_set(&mut s, "lod", "200").is_err());
    }

    /// B11 regression: a trailing `--json` swallowed by `trailing_var_arg`
    /// must be split back out so `rapoo get dpi.1 --json` works.
    #[test]
    fn trailing_json_flag_is_split_out() {
        let (fields, json) = split_trailing_json(vec!["dpi.1".into(), "--json".into()], false);
        assert_eq!(fields, vec!["dpi.1".to_string()]);
        assert!(json);
        // already-first `--json` stays untouched
        let (fields, json) = split_trailing_json(vec!["dpi.1".into()], true);
        assert_eq!(fields, vec!["dpi.1".to_string()]);
        assert!(json);
        // no flag at all
        let (fields, json) = split_trailing_json(vec![], false);
        assert!(fields.is_empty());
        assert!(!json);
    }

    /// B12: parse errors carry the offending argument.
    #[test]
    fn parse_u32_errors_carry_context() {
        let err = parse_u32("zz").unwrap_err();
        assert!(
            format!("{err:#}").contains("zz"),
            "error must name the input: {err:#}"
        );
    }
}
