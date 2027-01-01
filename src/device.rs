//! Device session: discovery of Rapoo config interfaces and the exchange
//! engine (ported from the reference Linux driver, verified against Windows
//! driver 1.6.29 and live on a 24ae:4433 device).
//!
//! Two link behaviours were observed and are handled separately:
//! - 50 ms gap between exchanges (the Windows driver sleeps 50 ms after
//!   every command);
//! - Dongle (RF, target 0xA5): the reference driver's handshake — busy
//!   (0x02) shows up within ~4 ms and an OK only counts after busy was
//!   seen, otherwise the frame was lost by the dongle and is resent (up to
//!   4 sends, 2 s total deadline); even a clean busy->OK sequence can hand
//!   back the *previous* answer (~1 in 200 frames), so every block read is
//!   checked against a battery query (whose answer can never look like a
//!   block answer, byte 1 != 0) as a staleness marker.
//! - Wired (USB, target 0xFF): answers arrive within ~1-9 ms and the busy
//!   phase is intermittent — a firmware-version query answers OK directly,
//!   and busy markers last ~2 ms, less than one poll tick. The first OK is
//!   therefore accepted; an OK identical to the answer retained before the
//!   send may be stale and is accepted only after a settle window (the
//!   bytes are the same either way).
//! - every write is read back and resent on mismatch (writes can be lost).

use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

use crate::eeprom::{BlockMap, Settings};
use crate::hidraw::{self, Hidraw, HidrawNode};
use crate::protocol::{self, CONN_DONGLE, CONN_WIRED, FRAME_LEN};

/// Exchange timing (seconds), from the reference driver.
const GAP: Duration = Duration::from_millis(50);
const ACCEPT: Duration = Duration::from_millis(100);
const SENDS: usize = 4;
/// Wired-only: settle window for an OK identical to the retained answer,
/// and the budget before a stuck-busy frame is resent.
const SETTLE: Duration = Duration::from_millis(50);
const BUDGET: Duration = Duration::from_millis(300);
const STALE_RETRIES: usize = 4;
const POLL_TICK: Duration = Duration::from_millis(2);

/// How the device is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// Direct USB cable: target byte 0xFF.
    Wired,
    /// Via the 2.4 GHz dongle: target byte 0xA5.
    Dongle,
}

impl Link {
    pub fn target(self) -> u8 {
        match self {
            Link::Wired => CONN_WIRED,
            Link::Dongle => CONN_DONGLE,
        }
    }
}

/// A discovered Rapoo device (one hidraw config interface).
#[derive(Debug, Clone)]
pub struct FoundDevice {
    pub node: HidrawNode,
    pub link: Link,
}

/// Find every hidraw node exposing the 0xBA vendor report. Nodes whose PID
/// is a known dongle PID (0x12xx/0x16xx/0x18xx) are `Dongle` links, the rest
/// are `Wired`.
pub fn discover() -> Result<Vec<FoundDevice>> {
    let nodes = hidraw::enumerate()?;
    let mut out = vec![];
    for node in nodes {
        if !hidraw::descriptor_has_report(&node, protocol::RID) {
            continue;
        }
        let link = if (0x1200..=0x18FF).contains(&node.pid) {
            Link::Dongle
        } else {
            Link::Wired
        };
        out.push(FoundDevice { node, link });
    }
    Ok(out)
}

/// Pick the best device: prefer a wired mouse link, then a dongle.
pub fn pick(catalog: &crate::catalog::Catalog, want_dongle: bool) -> Result<FoundDevice> {
    let found = discover()?;
    if found.is_empty() {
        bail!("no Rapoo device found (VID 24AE with report 0xBA)");
    }
    let named = |d: &FoundDevice| catalog.resolve(d.node.vid, d.node.pid).name.clone();
    let is_dongle = |d: &FoundDevice| d.link == Link::Dongle;

    let chosen = if want_dongle {
        found
            .iter()
            .find(|d| is_dongle(d))
            .or(found.iter().find(|d| !is_dongle(d)))
            .cloned()
    } else {
        found
            .iter()
            .find(|d| !is_dongle(d))
            .or(found.iter().find(|d| is_dongle(d)))
            .cloned()
    };
    let chosen = chosen.context("no usable Rapoo interface")?;
    log::debug!(
        "picked {} via {:?} on {}",
        named(&chosen),
        chosen.link,
        chosen.node.path.display()
    );
    Ok(chosen)
}

/// Whether a wired OK answer may be accepted now.
///
/// - `busy`: a non-OK marker (0x02 busy / 0x00 pending) preceded this OK —
///   fresh by the handshake.
/// - `before`: the answer retained before the frame was sent. An OK that
///   differs from it is fresh; an identical one may be stale, so it is
///   accepted only once `waited` reaches SETTLE — the bytes are the same
///   either way.
fn wired_accept(busy: bool, before: Option<&[u8]>, resp: &[u8], waited: Duration) -> bool {
    busy || before.is_none_or(|b| b != resp) || waited >= SETTLE
}

/// One open config interface with the exchange engine.
pub struct Device {
    hid: Hidraw,
    link: Link,
    #[allow(dead_code)] // kept for diagnostics; the GUI shows the catalog name.
    profile_name: String,
    last_done: Instant,
    last_resp: Option<Vec<u8>>,
}

impl Device {
    pub fn open(found: &FoundDevice, profile_name: &str) -> Result<Device> {
        let hid = Hidraw::open(&found.node.path)
            .with_context(|| format!("opening {}", found.node.path.display()))?;
        Ok(Device {
            hid,
            link: found.link,
            profile_name: profile_name.to_string(),
            last_done: Instant::now() - GAP,
            last_resp: None,
        })
    }

    pub fn path(&self) -> String {
        self.hid.path().display().to_string()
    }

    pub fn link(&self) -> Link {
        self.link
    }

    #[allow(dead_code)] // kept for diagnostics API completeness.
    pub fn profile_name(&self) -> &str {
        &self.profile_name
    }

    // ------------------------------------------------------------------
    // Low-level exchange
    // ------------------------------------------------------------------

    fn get_input(&self) -> std::io::Result<Vec<u8>> {
        self.hid.get_report_input(protocol::RID, 33)
    }

    /// Send one frame and return the normalised 31-byte answer
    /// `[status, echo x3, data...]` (report id stripped), using the exchange
    /// rules of the active link.
    fn request(&mut self, frame: &[u8; FRAME_LEN]) -> Result<Vec<u8>> {
        match self.link {
            Link::Wired => self.request_wired(frame),
            Link::Dongle => self.request_dongle(frame),
        }
    }

    /// Dongle (RF) exchange — the reference driver's handshake: busy (0x02)
    /// within ~4 ms, an OK only counts after busy was seen, otherwise the
    /// frame was lost and is resent (up to SENDS, 2 s total).
    fn request_dongle(&mut self, frame: &[u8; FRAME_LEN]) -> Result<Vec<u8>> {
        // gap between exchanges
        let wait = self.last_done.elapsed();
        if wait < GAP {
            std::thread::sleep(GAP - wait);
        }

        let deadline = Instant::now() + Duration::from_secs(2);
        for send in 0..SENDS {
            self.hid
                .write_output(protocol::RID, &frame[1..])
                .context("sending frame")?;
            let sent = Instant::now();
            let mut busy = false;
            loop {
                std::thread::sleep(POLL_TICK);
                let resp = self.get_input().context("reading answer")?;
                let mut norm = resp;
                if !norm.is_empty() && norm[0] == protocol::RID {
                    norm = norm[1..].to_vec();
                }
                if norm.is_empty() {
                    // Nothing at all within ACCEPT: the frame was lost (or
                    // the device never heard it — e.g. it ignores RF while
                    // plugged in). Resend, up to SENDS.
                    if sent.elapsed() >= ACCEPT {
                        log::debug!(
                            "dongle: no answer within {}ms, resend #{}",
                            ACCEPT.as_millis(),
                            send + 1
                        );
                        break;
                    }
                    continue;
                }
                if norm[0] != protocol::ACK_OK {
                    busy = true;
                    // Busy that never resolves into an OK: resend after
                    // BUDGET so a deaf link cannot hang the engine.
                    if sent.elapsed() >= BUDGET {
                        log::debug!("dongle: stuck busy, resend #{}", send + 1);
                        break;
                    }
                    continue;
                }
                if busy {
                    self.last_done = Instant::now();
                    self.last_resp = Some(norm.clone());
                    return Ok(norm);
                }
                // OK without ever going busy: the frame was lost (its OK is
                // the *previous* command's answer). Resend, up to SENDS.
                if sent.elapsed() >= ACCEPT {
                    log::debug!(
                        "frame lost (no busy within {}ms), resend #{}",
                        ACCEPT.as_millis(),
                        send + 1
                    );
                    break;
                }
            }
            self.last_done = Instant::now();
            if Instant::now() >= deadline {
                break;
            }
        }
        bail!("no answer from the device (asleep? move it / replug and retry)")
    }

    /// Wired (USB) exchange. The device answers within ~1-9 ms; its busy
    /// phase is intermittent (a firmware-version query answers OK with no
    /// busy at all, and busy markers last ~2 ms — less than one poll tick),
    /// so the first OK is accepted. The input report keeps the previous
    /// answer: an OK identical to the one retained before the send may be
    /// stale and is accepted only after SETTLE (the bytes are the same
    /// either way). Frames that produce no answer at all are resent.
    fn request_wired(&mut self, frame: &[u8; FRAME_LEN]) -> Result<Vec<u8>> {
        // The answer retained before the send doubles as a staleness marker.
        let before = match self.get_input() {
            Ok(v) if !v.is_empty() => Some(v),
            _ => None,
        };

        let deadline = Instant::now() + Duration::from_secs(2);
        for send in 0..SENDS {
            // gap between exchanges
            let wait = self.last_done.elapsed();
            if wait < GAP {
                std::thread::sleep(GAP - wait);
            }
            self.hid
                .write_output(protocol::RID, &frame[1..])
                .context("sending frame")?;
            let sent = Instant::now();
            let mut busy = false;
            let mut answer: Option<Vec<u8>> = None;
            loop {
                std::thread::sleep(POLL_TICK);
                // The outer deadline also applies inside the poll: once data
                // has been seen, empty answers used to loop forever (the
                // outer deadline is only checked after this loop breaks).
                if Instant::now() >= deadline {
                    break;
                }
                let resp = self.get_input().context("reading answer")?;
                let mut norm = resp;
                if !norm.is_empty() && norm[0] == protocol::RID {
                    norm = norm[1..].to_vec();
                }
                if norm.is_empty() {
                    // Nothing at all: the device is asleep or the frame was
                    // lost. Resend after ACCEPT — also after data was seen,
                    // since a seen answer may have been stale or the real
                    // answer may still be missing.
                    if sent.elapsed() >= ACCEPT {
                        log::debug!(
                            "wired: no answer within {}ms, resend #{}",
                            ACCEPT.as_millis(),
                            send + 1
                        );
                        break;
                    }
                    continue;
                }
                if norm[0] != protocol::ACK_OK {
                    // 0x02 busy (or 0x00 pending): the device is working.
                    busy = true;
                    if sent.elapsed() >= BUDGET {
                        log::debug!("wired: stuck busy, resend #{}", send + 1);
                        break;
                    }
                    continue;
                }
                if wired_accept(busy, before.as_deref(), &norm, sent.elapsed()) {
                    answer = Some(norm);
                    break;
                }
            }
            self.last_done = Instant::now();
            if let Some(ans) = answer {
                self.last_resp = Some(ans.clone());
                return Ok(ans);
            }
            if Instant::now() >= deadline {
                break;
            }
        }
        bail!("no answer from the device (asleep? move it / replug and retry)")
    }

    fn frame(&self, cmd: u8, addr: u32, data: &[u8]) -> [u8; FRAME_LEN] {
        protocol::build_frame(self.link.target(), cmd, addr, data)
    }

    fn frame_len(&self, cmd: u8, addr: u32, length: u8) -> [u8; FRAME_LEN] {
        protocol::build_frame_len(self.link.target(), cmd, addr, length)
    }

    /// Battery query. Its answer carries the charge state in byte 1 (1 =
    /// discharging, 2 = charging), where block answers carry 0 — so it also
    /// serves as the staleness marker.
    fn battery_resp(&mut self) -> Option<Vec<u8>> {
        for _ in 0..STALE_RETRIES {
            let resp = self
                .request(&self.frame_len(protocol::CMD_BATTERY, 0, 0))
                .ok()?;
            if resp.len() >= 3 && resp[1] != 0 {
                return Some(resp);
            }
        }
        None
    }

    /// Read a block, rejecting stale answers (the reference driver's logic).
    pub fn read_block(&mut self, addr: u32, length: usize) -> Result<Vec<u8>> {
        // The length byte is u8, and the largest answer after stripping is
        // 31 bytes ([status, echo×3, data]) — beyond that no answer can ever
        // satisfy `need` and the call would retry until the deadline.
        if length > 27 {
            bail!("read length {length} exceeds one report (max 27)");
        }
        // Reads carry the length in byte 3 with no payload.
        let frame = self.frame_len(protocol::CMD_READ, addr, length as u8);
        // A valid answer carries status + 3 echo bytes + the payload. A
        // SHORT answer is a misattributed one — e.g. a delayed battery OK
        // from the previous exchange landing after this frame's busy marker
        // (observed on the sleeping wireless mouse, ~94 ms late) — so it is
        // treated like a stale answer and retried with the marker.
        let need = 4 + length;

        if self.last_resp.is_none() {
            // First exchange of this process: plant a recognisable answer.
            self.battery_resp();
        }
        let mut prev = self.last_resp.clone();

        let mut resp = self.request(&frame)?;
        for _ in 0..STALE_RETRIES {
            if resp.len() >= need && prev.as_deref() != Some(resp.as_slice()) {
                let payload = resp[4..4 + length].to_vec();
                return Ok(payload);
            }
            let marker = self.battery_resp();
            match marker {
                Some(m) => {
                    prev = Some(m);
                    resp = self.request(&frame)?;
                }
                None => {
                    // No usable marker: settle for two identical reads.
                    let again = self.request(&frame)?;
                    if again == resp && resp.len() >= need {
                        return Ok(resp[4..4 + length].to_vec());
                    }
                    prev = Some(resp.clone());
                    resp = again;
                }
            }
        }
        bail!("device keeps returning stale or short data for 0x{addr:03X} — retry")
    }

    /// Write a block and read it back; resend on mismatch.
    pub fn write_block(&mut self, addr: u32, data: &[u8]) -> Result<()> {
        let mut back: Vec<u8> = vec![];
        for attempt in 0..STALE_RETRIES {
            self.request(&self.frame(protocol::CMD_WRITE, addr, data))?;
            back = self.read_block(addr, data.len())?;
            if back == data {
                return Ok(());
            }
            log::debug!(
                "write verify failed at 0x{addr:03X} (attempt {}): wrote {} read {}",
                attempt + 1,
                hex(data),
                hex(&back)
            );
        }
        bail!(
            "verify failed at 0x{addr:03X}: wrote {} read back {}",
            hex(data),
            hex(&back)
        )
    }

    /// Read every driver block into a BlockMap.
    pub fn read_blocks(&mut self) -> Result<BlockMap> {
        let mut blocks = vec![];
        for (addr, len) in crate::eeprom::BlockMap::ALL {
            blocks.push((addr, self.read_block(addr, len)?));
        }
        Ok(BlockMap::new(&blocks))
    }

    /// Read one byte.
    #[allow(dead_code)] // kept for the byte-level API; blocks cover live use.
    pub fn read_byte(&mut self, addr: u32) -> Result<u8> {
        Ok(self.read_block(addr, 1)?[0])
    }

    /// Write one byte (read-modify-write via the containing block when it
    /// is one of the driver blocks; otherwise a direct 1-byte write).
    #[allow(dead_code)]
    pub fn write_byte(&mut self, addr: u32, value: u8) -> Result<()> {
        self.write_block(addr, &[value])
    }

    /// Read an arbitrary region in 8-byte chunks (like probe3.py).
    pub fn read_region(&mut self, addr: u32, len: usize) -> Result<Vec<u8>> {
        let mut out = vec![];
        let mut off = 0usize;
        while off < len {
            let chunk = (8).min(len - off);
            // checked arithmetic: `addr + off` used to overflow u32 near
            // the top of the address space (panic in debug, wrong address
            // in release).
            let at = u64::from(addr)
                .checked_add(off as u64)
                .and_then(|v| u32::try_from(v).ok())
                .context("region address overflows u32")?;
            match self.read_block(at, chunk) {
                Ok(c) => out.extend_from_slice(&c),
                Err(e) => {
                    log::warn!("region read at 0x{:03X} failed: {}", at, e);
                    out.extend(std::iter::repeat_n(b'?', chunk));
                }
            }
            off += chunk;
        }
        Ok(out)
    }

    // ------------------------------------------------------------------
    // High-level operations
    // ------------------------------------------------------------------

    /// (battery percent, charge state).
    pub fn battery(&mut self) -> Result<(u8, &'static str)> {
        let resp = self
            .battery_resp()
            .context("no battery answer from the device")?;
        let state = match resp[1] {
            1 => "discharging",
            2 => "charging",
            _ => "unknown",
        };
        Ok((resp[2].min(100), state))
    }

    /// Firmware version as a raw u32 (opcode 0xA3).
    pub fn firmware_version(&mut self) -> Result<u32> {
        let resp = self.request(&self.frame_len(protocol::CMD_FW_VERSION, 0, 0))?;
        if resp.len() < 5 {
            bail!("short firmware-version answer: {}", hex(&resp));
        }
        Ok(u32::from_le_bytes([resp[1], resp[2], resp[3], resp[4]]))
    }

    /// Read + decode all typed settings.
    pub fn read_settings(&mut self) -> Result<Settings> {
        Ok(Settings::from_blocks(&self.read_blocks()?))
    }

    /// Non-blocking poll of a pushed status report (0x07 / 0xBB / 0xBC).
    /// Returns None when nothing arrived.
    pub fn poll_status(&mut self) -> Option<crate::protocol::StatusReport> {
        let buf = self.hid.read_report(Duration::ZERO).ok().flatten()?;
        if buf.is_empty() {
            return None;
        }
        let rid = buf[0];
        Some(crate::protocol::StatusReport::parse(rid, &buf[1..]))
    }

    /// Write every block that differs, in address order, verifying each;
    /// then apply the individual RF/protocol byte writes.
    pub fn write_settings(&mut self, before: &BlockMap, after: &Settings) -> Result<Vec<u32>> {
        let new_blocks = after.clone().into_blocks(before.clone());
        let mut changed = vec![];
        for (addr, _) in crate::eeprom::BlockMap::ALL {
            if before.get(addr) != new_blocks.get(addr) {
                self.write_block(addr, new_blocks.get(addr))?;
                changed.push(addr);
            }
        }
        for (addr, value) in after.extra_writes() {
            self.write_block(addr, &[value])?;
            changed.push(addr);
        }
        Ok(changed)
    }
}

fn hex(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{:02x}", x))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_finds_the_live_device() {
        // Runs meaningfully only on a machine with a connected Rapoo device.
        let found = discover().unwrap();
        for f in &found {
            assert_eq!(f.node.vid, 0x24AE);
            assert!(hidraw::descriptor_has_report(&f.node, protocol::RID));
        }
    }

    #[test]
    fn link_targets() {
        assert_eq!(Link::Wired.target(), 0xFF);
        assert_eq!(Link::Dongle.target(), 0xA5);
    }

    #[test]
    fn hex_format() {
        assert_eq!(hex(&[0x01, 0xAB]), "01 ab");
    }

    #[test]
    fn wired_accept_rules() {
        // busy handshake seen -> fresh regardless of retention
        assert!(wired_accept(
            true,
            Some(&[0x01, 0x00]),
            &[0x01, 0x02, 0x64],
            Duration::ZERO
        ));
        // no retained answer (cold start) -> accept
        assert!(wired_accept(false, None, &[0x01], Duration::ZERO));
        // differs from the retained answer -> fresh
        assert!(wired_accept(
            false,
            Some(&[0x01, 0x00, 0x00]),
            &[0x01, 0x02, 0x64],
            Duration::ZERO
        ));
        // identical, too early -> wait
        assert!(!wired_accept(
            false,
            Some(&[0x01, 0x02, 0x64]),
            &[0x01, 0x02, 0x64],
            Duration::from_millis(10)
        ));
        // identical, settled -> accept (same value either way)
        assert!(wired_accept(
            false,
            Some(&[0x01, 0x02, 0x64]),
            &[0x01, 0x02, 0x64],
            SETTLE
        ));
    }
}
