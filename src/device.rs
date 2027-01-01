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
use crate::hidraw::{self, Hidraw, HidrawNode, Transport};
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

/// One open config interface with the exchange engine. The transport is a
/// trait object so tests can drive the engine with scripted answers
/// (coverage gap 1); production uses [`crate::hidraw::Hidraw`].
pub struct Device {
    hid: Box<dyn Transport>,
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
            hid: Box::new(hid),
            link: found.link,
            profile_name: profile_name.to_string(),
            last_done: Instant::now() - GAP,
            last_resp: None,
        })
    }

    /// Test-only: build a device over a scripted transport (coverage gap
    /// 1). The gap timer starts expired so exchanges do not sleep first.
    #[cfg(test)]
    fn for_test(link: Link, hid: Box<dyn Transport>) -> Device {
        Device {
            hid,
            link,
            profile_name: "test".into(),
            last_done: Instant::now() - GAP,
            last_resp: None,
        }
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
        // One frame carries at most MAX_PAYLOAD bytes; `build_frame` would
        // silently truncate anything larger, so fail loudly instead (the
        // verify step below could not detect the lost tail). Current callers
        // only pass blocks <= 16 bytes; this guards the API edge (finding A9).
        if data.len() > protocol::MAX_PAYLOAD {
            bail!(
                "write block of {} bytes exceeds one report (max {})",
                data.len(),
                protocol::MAX_PAYLOAD
            );
        }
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

    /// Read an arbitrary region in 8-byte chunks (like probe3.py). Failed
    /// chunks are filled with `b'?'` and the number of failures is
    /// returned, so callers can report an incomplete dump instead of
    /// presenting unread bytes as valid data (finding B7).
    pub fn read_region(&mut self, addr: u32, len: usize) -> Result<(Vec<u8>, usize)> {
        let mut out = vec![];
        let mut failed = 0usize;
        let mut off = 0usize;
        while off < len {
            let chunk = (8).min(len - off);
            // checked arithmetic: `addr + off` overflows u32 near the top
            // of the address space. An overflowing chunk is counted as
            // failed (filled with `?`) instead of failing the whole dump,
            // so a readable prefix is still reported (finding A5).
            let at = u64::from(addr)
                .checked_add(off as u64)
                .and_then(|v| u32::try_from(v).ok());
            match at {
                Some(at) => match self.read_block(at, chunk) {
                    Ok(c) => out.extend_from_slice(&c),
                    Err(e) => {
                        failed += 1;
                        log::warn!("region read at 0x{at:03X} failed: {e}");
                        out.extend(std::iter::repeat_n(b'?', chunk));
                    }
                },
                None => {
                    failed += 1;
                    log::warn!("region address 0x{addr:03X}+{off} overflows u32");
                    out.extend(std::iter::repeat_n(b'?', chunk));
                }
            }
            off += chunk;
        }
        Ok((out, failed))
    }

    // ------------------------------------------------------------------
    // High-level operations
    // ------------------------------------------------------------------

    /// (battery percent, charge state).
    pub fn battery(&mut self) -> Result<(u8, &'static str)> {
        // `battery_resp()` validates the freshness marker (byte 1 != 0). A
        // model reporting charge-state 0 (full/unknown) fails that check on
        // every answer, so fall back to accepting any well-formed answer and
        // report the state as "unknown" instead of claiming no answer ever
        // arrived (finding A10).
        if let Some(resp) = self.battery_resp() {
            let state = match resp[1] {
                1 => "discharging",
                2 => "charging",
                _ => "unknown",
            };
            return Ok((resp[2].min(100), state));
        }
        for _ in 0..STALE_RETRIES {
            let resp = self.request(&self.frame_len(protocol::CMD_BATTERY, 0, 0))?;
            if resp.len() >= 3 {
                return Ok((resp[2].min(100), "unknown"));
            }
        }
        bail!("no battery answer from the device")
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

    // ------------------------------------------------------------------
    // Mock-transport tests for the exchange engine (coverage gap 1): the
    // busy->OK handshake, the stale-answer settle window and the give-up
    // path are pinned without hardware.
    // ------------------------------------------------------------------

    /// Scripted transport: every `get_report_input` pops one queued
    /// answer; once the queue is exhausted it replays `idle` (or returns
    /// empty when there is no idle answer — a deaf device).
    struct MockTransport {
        queue: std::cell::RefCell<std::collections::VecDeque<Vec<u8>>>,
        idle: std::cell::RefCell<Vec<u8>>,
        path: std::path::PathBuf,
    }

    impl MockTransport {
        fn new(answers: Vec<Vec<u8>>) -> Self {
            MockTransport {
                queue: std::cell::RefCell::new(answers.into()),
                idle: std::cell::RefCell::new(vec![]),
                path: std::path::PathBuf::from("/dev/hidraw-mock"),
            }
        }

        /// Answer served forever once the queue runs dry.
        fn with_idle(mut self, idle: Vec<u8>) -> Self {
            *self.idle.get_mut() = idle;
            self
        }
    }

    impl Transport for MockTransport {
        fn get_report_input(&self, _rid: u8, _len: usize) -> std::io::Result<Vec<u8>> {
            let mut q = self.queue.borrow_mut();
            if let Some(v) = q.pop_front() {
                return Ok(v);
            }
            Ok(self.idle.borrow().clone())
        }
        fn write_output(&self, _rid: u8, _payload: &[u8]) -> std::io::Result<()> {
            Ok(())
        }
        fn read_report(&self, _timeout: Duration) -> std::io::Result<Option<Vec<u8>>> {
            Ok(None)
        }
        fn path(&self) -> &std::path::Path {
            &self.path
        }
    }

    /// A normal OK answer: status + zero echo + data (the live layout).
    fn ok_answer(tag: u8) -> Vec<u8> {
        vec![protocol::ACK_OK, 0, 0, 0, tag]
    }

    fn read_frame(link: Link) -> [u8; FRAME_LEN] {
        protocol::build_frame(link.target(), protocol::CMD_READ, 0x600, &[])
    }

    /// Wired: the first OK that differs from the retained answer is fresh
    /// and accepted immediately (no busy handshake needed).
    #[test]
    fn wired_accepts_first_fresh_ok() {
        let stale = ok_answer(0xAA);
        let fresh = ok_answer(0xBB);
        let t = MockTransport::new(vec![stale, fresh.clone()]);
        let mut dev = Device::for_test(Link::Wired, Box::new(t));
        let resp = dev.request(&read_frame(Link::Wired)).unwrap();
        assert_eq!(resp, fresh);
        assert_eq!(dev.last_resp, Some(fresh));
    }

    /// Wired: an OK identical to the retained answer is stale and only
    /// accepted once the settle window has passed.
    #[test]
    fn wired_stale_ok_waits_for_settle() {
        let same = ok_answer(0xAA);
        let t = MockTransport::new(vec![same.clone(), same.clone()]).with_idle(same.clone());
        let mut dev = Device::for_test(Link::Wired, Box::new(t));
        let t0 = Instant::now();
        let resp = dev.request(&read_frame(Link::Wired)).unwrap();
        assert_eq!(resp, same);
        assert!(
            t0.elapsed() >= SETTLE,
            "stale OK must wait the settle window, took {:?}",
            t0.elapsed()
        );
    }

    /// Dongle: busy (0x02) followed by OK is the fresh handshake.
    #[test]
    fn dongle_busy_then_ok_is_accepted() {
        let busy = vec![protocol::ACK_BUSY];
        let ok = ok_answer(0xAA);
        let t = MockTransport::new(vec![busy, ok.clone()]);
        let mut dev = Device::for_test(Link::Dongle, Box::new(t));
        let resp = dev.request(&read_frame(Link::Dongle)).unwrap();
        assert_eq!(resp, ok);
        assert_eq!(dev.last_resp, Some(ok));
    }

    /// Both links give up after SENDS when the device answers nothing at
    /// all (asleep / frame lost every time).
    #[test]
    fn exchange_gives_up_on_a_deaf_device() {
        for link in [Link::Wired, Link::Dongle] {
            let t = MockTransport::new(vec![]); // every answer empty
            let mut dev = Device::for_test(link, Box::new(t));
            let t0 = Instant::now();
            assert!(
                dev.request(&read_frame(link)).is_err(),
                "{link:?} must fail"
            );
            // at least one ACCEPT window elapsed before giving up
            assert!(t0.elapsed() >= ACCEPT);
        }
    }

    /// B7: `read_region` returns the data plus the number of failed
    /// chunks; a fully deaf device fails every chunk.
    #[test]
    fn read_region_reports_failed_chunks() {
        // Success path: plant a battery marker, then answer the block read.
        // Scripted order: battery request consumes [retained, battery-ok],
        // the block read consumes [retained, data-ok].
        let retained = vec![0x01u8, 0, 0, 0, 0x00];
        let battery_ok = vec![0x01u8, 0x02, 100, 0, 0]; // state=charging, 100%
        let data_ok: Vec<u8> = {
            let mut v = vec![0x01u8, 0, 0, 0];
            v.extend(0x11..=0x18);
            v
        };
        let t = MockTransport::new(vec![
            retained.clone(),
            battery_ok.clone(),
            retained.clone(),
            data_ok.clone(),
        ]);
        let mut dev = Device::for_test(Link::Wired, Box::new(t));
        let (data, failed) = dev.read_region(0x600, 8).unwrap();
        assert_eq!(failed, 0);
        assert_eq!(data, data_ok[4..]);

        // Failure path: the block read gets no answer -> one failed chunk.
        let t = MockTransport::new(vec![retained, battery_ok]); // then empty
        let mut dev = Device::for_test(Link::Wired, Box::new(t));
        let (data, failed) = dev.read_region(0x600, 8).unwrap();
        assert_eq!(failed, 1);
        assert_eq!(data, vec![b'?'; 8]);
    }

    /// A5: a chunk whose address overflows u32 is counted as failed instead
    /// of failing the whole dump, so a readable prefix is still reported.
    #[test]
    fn read_region_counts_overflowed_chunk_as_failed() {
        let retained = vec![0x01u8, 0, 0, 0, 0x00];
        let battery_ok = vec![0x01u8, 0x02, 100, 0, 0];
        let data_ok: Vec<u8> = {
            let mut v = vec![0x01u8, 0, 0, 0];
            v.extend(0x11..=0x18);
            v
        };
        let t = MockTransport::new(vec![
            retained.clone(),
            battery_ok.clone(),
            retained.clone(),
            data_ok.clone(),
        ]);
        let mut dev = Device::for_test(Link::Wired, Box::new(t));
        // 0xFFFFFFF8 + 8 overflows u32: chunk 1 (0xFFFFFFF8) reads, chunk 2
        // (0x1_0000_0000) overflows and is counted as failed.
        let (data, failed) = dev.read_region(0xFFFFFFF8, 16).unwrap();
        assert_eq!(failed, 1, "only the overflowing chunk fails");
        assert_eq!(&data[..8], &data_ok[4..], "first chunk is readable");
        assert_eq!(&data[8..], &[b'?'; 8], "overflowed chunk is '?'");
    }

    /// A9: write_block rejects payloads larger than one report instead of
    /// silently truncating them (build_frame would clamp to MAX_PAYLOAD and
    /// the verify step could not detect the lost tail).
    #[test]
    fn write_block_rejects_oversize_payload() {
        let t = MockTransport::new(vec![]);
        let mut dev = Device::for_test(Link::Wired, Box::new(t));
        let big = vec![0xAAu8; protocol::MAX_PAYLOAD + 1]; // 25 bytes
        let err = dev.write_block(0x600, &big).unwrap_err();
        assert!(
            err.to_string().contains("exceeds one report"),
            "unexpected error: {err:#}"
        );
        // exactly MAX_PAYLOAD passes the guard (the deaf mock then fails the
        // exchange with a different error).
        let exact = vec![0xAAu8; protocol::MAX_PAYLOAD];
        let err2 = dev.write_block(0x600, &exact).unwrap_err();
        assert!(
            !err2.to_string().contains("exceeds one report"),
            "MAX_PAYLOAD must not trip the oversize guard: {err2:#}"
        );
    }
}
