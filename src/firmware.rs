//! Firmware packages and the update engine.
//!
//! Package layout (extracted from the original app's `Update/Local` tree):
//! each model directory holds a `*_Update.zip` containing
//! `manifest.json` (`{"manifest":{"application":{"bin_file":..., "dat_file":...}}}`),
//! the firmware image `.bin` and a settings blob `.dat`.
//!
//! The Windows updater (FirmwareExe + blhost.exe) switches the device into
//! a bootloader PID (`sendBootloadPid` / `searchBootloadDevice`), transfers
//! the image and verifies a checksum ("Checksum error!!"). The exact
//! bootload handshake is not fully reversed from the binary; this engine
//! transfers over the device's firmware HID interface (usage page 0xFF0B,
//! reports 0x2A data 60 B / 0x2C status 16 B / 0x2D command 16 B), which the
//! vendor interface exposes alongside the config channel, and reports
//! clearly when the device does not acknowledge.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use zip::ZipArchive;

use crate::device::Device;
use crate::hidraw::{self, Hidraw};

/// `manifest.json` inside an update package.
#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub manifest: ManifestInner,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ManifestInner {
    pub application: Application,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Application {
    pub bin_file: String,
    pub dat_file: String,
}

/// A parsed update package.
#[derive(Debug, Clone)]
pub struct FirmwarePackage {
    pub source: PathBuf,
    #[allow(dead_code)] // kept for manifest inspection; parse uses it internally.
    pub manifest: Manifest,
    pub bin: Vec<u8>,
    pub dat: Vec<u8>,
}

impl FirmwarePackage {
    /// Parse a `*_Update.zip` package.
    pub fn parse(path: &Path) -> Result<FirmwarePackage> {
        let file = File::open(path)
            .with_context(|| format!("opening firmware package {}", path.display()))?;
        let mut zip =
            ZipArchive::new(file).with_context(|| format!("reading zip {}", path.display()))?;

        let manifest_bytes = {
            let mut f = zip
                .by_name("manifest.json")
                .context("manifest.json missing from package")?;
            let mut buf = Vec::new();
            f.read_to_end(&mut buf)?;
            buf
        };
        let manifest: Manifest =
            serde_json::from_slice(&manifest_bytes).context("parsing manifest.json")?;

        let mut bin = Vec::new();
        zip.by_name(&manifest.manifest.application.bin_file)
            .with_context(|| {
                format!(
                    "{} missing from package",
                    manifest.manifest.application.bin_file
                )
            })?
            .read_to_end(&mut bin)?;

        let mut dat = Vec::new();
        if let Ok(mut f) = zip.by_name(&manifest.manifest.application.dat_file) {
            let _ = f.read_to_end(&mut dat);
        }

        Ok(FirmwarePackage {
            source: path.to_path_buf(),
            manifest,
            bin,
            dat,
        })
    }

    pub fn bin_crc32(&self) -> u32 {
        crc32(&self.bin)
    }

    /// Human-readable summary line.
    pub fn describe(&self) -> String {
        format!(
            "{}: bin {} bytes (crc32 {:08x}), dat {} bytes",
            self.source.display(),
            self.bin.len(),
            self.bin_crc32(),
            self.dat.len()
        )
    }
}

/// Standard CRC-32 (ISO-HDLC), used for package integrity reporting.
pub fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for i in 0..256u32 {
        let mut c = i;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        table[i as usize] = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

// ---------------------------------------------------------------------------
// Firmware HID interface
// ---------------------------------------------------------------------------

const FW_RID_DATA: u8 = 0x2A; // 60-byte data reports (in/out/feature)
const FW_RID_STATUS: u8 = 0x2C; // 16-byte status input
const FW_RID_CMD: u8 = 0x2D; // 16-byte command in/out

const FW_CHUNK: usize = 56; // payload per 60-byte report (4-byte header)
const FW_DATA_LEN: usize = 60;
const FW_CMD_LEN: usize = 16;

/// Commands sent on report 0x2D.
const CMD_FW_START: u8 = 0x01;
#[allow(dead_code)] // chunks travel on 0x2A directly; kept for the command table.
const CMD_FW_CHUNK: u8 = 0x02;
const CMD_FW_END: u8 = 0x03;

/// Find the firmware hidraw node of the device that owns `config_node`.
fn find_fw_node(vid: u16, pid: u16) -> Result<PathBuf> {
    for node in hidraw::enumerate()? {
        if node.vid == vid && node.pid == pid && hidraw::descriptor_has_report(&node, FW_RID_DATA) {
            return Ok(node.path);
        }
    }
    bail!(
        "no firmware interface (report 0x{FW_RID_DATA:02X}) found for {:04x}:{:04x}",
        vid,
        pid
    )
}

/// Best-effort firmware transfer over the firmware HID interface.
///
/// Protocol (structure mirrored from the 0xBA channel; the exact bootload
/// handshake of the Windows updater is not fully reversed):
/// 1. `0x2D` start command with the image length;
/// 2. chunks of 56 bytes on `0x2A` (`[seq u16le, len u16le, data]`);
/// 3. status polled on `0x2C` (`[status, seq u16le, ...]`, status 0x01 = ok);
/// 4. `0x2D` end command with the CRC-32.
pub fn flash(dev: &mut Device, pkg: &FirmwarePackage) -> Result<()> {
    flash_with(dev, pkg, &mut |_, _| {})
}

/// As [`flash`], additionally reporting chunk progress as `(done, total)`
/// after every chunk — used by the GUI worker to drive a progress bar off
/// the UI thread (finding G5).
pub fn flash_with(
    dev: &mut Device,
    pkg: &FirmwarePackage,
    mut progress: impl FnMut(usize, usize),
) -> Result<()> {
    let vid = 0x24AEu16;
    let pid = dev_pid(dev)?;
    let fw_path = find_fw_node(vid, pid)?;
    log::info!("firmware interface: {}", fw_path.display());
    let fw = Hidraw::open(&fw_path).context("opening firmware interface")?;

    let crc = pkg.bin_crc32();

    // 1) start
    let mut cmd = [0u8; FW_CMD_LEN];
    cmd[0] = CMD_FW_START;
    cmd[1..5].copy_from_slice(
        &u32::try_from(pkg.bin.len())
            .context("image larger than 4 GiB")?
            .to_le_bytes(),
    );
    cmd[5..9].copy_from_slice(&crc.to_le_bytes());
    fw.write_output(FW_RID_CMD, &cmd)
        .context("sending FW start")?;
    wait_status(&fw)?;

    // 2) chunks
    let total = pkg.bin.len().div_ceil(FW_CHUNK);
    let start = Instant::now();
    for (i, chunk) in pkg.bin.chunks(FW_CHUNK).enumerate() {
        let seq = u16::try_from(i).context("too many chunks: sequence number wraps")?;
        let mut payload = [0u8; FW_DATA_LEN];
        payload[0..2].copy_from_slice(&seq.to_le_bytes());
        payload[2..4].copy_from_slice(&(chunk.len() as u16).to_le_bytes());
        payload[4..4 + chunk.len()].copy_from_slice(chunk);
        fw.write_output(FW_RID_DATA, &payload)
            .with_context(|| format!("sending chunk {}/{}", i + 1, total))?;
        progress(i + 1, total);
        // Light pacing: the device needs time to commit each chunk.
        std::thread::sleep(Duration::from_millis(4));
        if i % 64 == 63 {
            log::debug!("firmware chunk {}/{}", i + 1, total);
        }
    }

    // 3) end + verify
    let mut cmd = [0u8; FW_CMD_LEN];
    cmd[0] = CMD_FW_END;
    cmd[1..5].copy_from_slice(&crc.to_le_bytes());
    fw.write_output(FW_RID_CMD, &cmd)
        .context("sending FW end")?;
    wait_status(&fw)?;

    log::info!(
        "transfer complete in {:.1}s — device rebooting",
        start.elapsed().as_secs_f32()
    );
    Ok(())
}

/// Extract the status byte from a firmware-interface status report.
/// `Hidraw::get_report_input` already strips the report id when the kernel
/// keeps it, so normally the first byte IS the status. Strip one leading
/// byte only when it is the RID itself (defensive against kernels that
/// keep it); statuses are 0x00/0x01/0x02 and never equal the RID (0x2C).
fn status_from(buf: &[u8]) -> Option<u8> {
    let mut b = buf;
    if b.first() == Some(&FW_RID_STATUS) {
        b = &b[1..];
    }
    b.first().copied()
}

/// Wait for the firmware interface to accept a step. The live device
/// answers `0x01` (done) or `0x00` (idle — it reports this between steps),
/// so both count as success; `0x02` is busy and `anything else` is an
/// error (finding B3 — the old `expected` parameter was always 0, which
/// made the accepted set implicit).
fn wait_status(fw: &Hidraw) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(buf) = fw.get_report_input(FW_RID_STATUS, FW_CMD_LEN) {
            if let Some(status) = status_from(&buf) {
                if status == 0x00 || status == 0x01 {
                    return Ok(());
                }
                if status != 0x02 {
                    // non-busy unexpected status: treat as done-with-error
                    bail!("firmware interface status 0x{:02X}", status);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    bail!("no status from the firmware interface (timeout)")
}

/// PID of the device behind a config session (from its hidraw node).
fn dev_pid(dev: &Device) -> Result<u16> {
    // The Device stores the node path; recover the pid from sysfs.
    let path = dev.path();
    let name = path
        .rsplit('/')
        .next()
        .context("device path without a node name")?;
    let uevent = std::fs::read_to_string(format!("/sys/class/hidraw/{}/device/uevent", name))
        .with_context(|| format!("reading uevent of {}", name))?;
    for line in uevent.lines() {
        if let Some(v) = line.strip_prefix("HID_ID=") {
            let parts: Vec<&str> = v.split(':').collect();
            if parts.len() == 3 {
                return u16::from_str_radix(parts[2], 16).context("parsing pid");
            }
        }
    }
    bail!("no HID_ID in uevent of {}", name)
}

/// Scan a directory tree for `*_Update.zip` packages, one per model dir.
pub fn find_packages(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut out = vec![];
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().map(|e| e == "zip").unwrap_or(false) {
                out.push(p);
            }
        }
    }
    walk(dir, &mut out);
    out.sort();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_known_values() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"a"), 0xE8B7_BE43);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn parses_a_real_package() {
        // The original app ships packages next to the binary; use one if present.
        let candidates = [
            "/home/m1uryci0/Downloads/Rapoo/RapooGameDev/Update/Local/vt350s/VT350S_Update.zip",
            "/home/m1uryci0/Downloads/Rapoo/RapooGameDev/Update/Local/VTNEWDEVICE/VT9PRO_Update.zip",
        ];
        for c in candidates {
            let p = Path::new(c);
            if p.exists() {
                let pkg = FirmwarePackage::parse(p).unwrap();
                assert!(!pkg.bin.is_empty());
                assert!(pkg.describe().contains("bin"));
                return;
            }
        }
        log::warn!("no firmware package available for testing");
    }

    /// M1 regression: the report id must be stripped at most once (it is
    /// already removed by `get_report_input` when the kernel keeps it).
    #[test]
    fn status_from_strips_rid_once() {
        // kernel stripped the RID: first byte is already the status
        assert_eq!(status_from(&[0x01, 0x00, 0x00]), Some(0x01));
        assert_eq!(status_from(&[0x00, 0x00, 0x00]), Some(0x00));
        assert_eq!(status_from(&[0x02, 0x00, 0x00]), Some(0x02));
        // kernel kept the RID: strip exactly one byte
        assert_eq!(status_from(&[FW_RID_STATUS, 0x01]), Some(0x01));
        assert_eq!(status_from(&[FW_RID_STATUS]), None);
        assert_eq!(status_from(&[]), None);
    }
}
