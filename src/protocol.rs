//! Rapoo vendor protocol (report 0xBA generation — verified against
//! RapooGameDevDriver 1.6.29, class FDeviceVT3PRO_HSDM[_Wireless]_BCut).
//!
//! Wire layout of one command (32 bytes on the hidraw fd, first byte is the
//! HID report id):
//!
//! ```text
//! [0]      0xBA            report id (vendor usage page 0xFF00, usage 0x0E)
//! [1]      target          0xFF = wired USB link, 0xA5 = 2.4 GHz (via dongle)
//! [2]      opcode          0xA4 read EEPROM, 0xA5 write, 0xAA battery,
//!                          0xA3 firmware version
//! [3]      length          bytes to read / bytes of data payload
//! [4..8]   address         EEPROM address, u32 little-endian
//! [8..]    data            payload (writes), rest zero-padded
//! ```
//!
//! Answers come back through GET_REPORT(Input) on the same report id:
//! `[status, echo x3, data...]` where status 0x01 = OK and 0x02 = busy
//! (poll again). Whether the kernel keeps the report-id prefix in the
//! GET_REPORT buffer varies, so [`parse_answer`] normalises both layouts.

/// HID report id of the vendor configuration channel.
pub const RID: u8 = 0xBA;

/// Opcodes.
pub const CMD_READ: u8 = 0xA4;
pub const CMD_WRITE: u8 = 0xA5;
pub const CMD_BATTERY: u8 = 0xAA;
pub const CMD_FW_VERSION: u8 = 0xA3;

/// Status bytes.
pub const ACK_OK: u8 = 0x01;
#[allow(dead_code)] // used by unit tests; the exchange engine inlines the check.
pub const ACK_BUSY: u8 = 0x02;

/// Connection-target byte (frame[1]).
pub const CONN_WIRED: u8 = 0xFF;
pub const CONN_DONGLE: u8 = 0xA5;

/// Total frame length on the wire, report id included.
pub const FRAME_LEN: usize = 32;
/// Maximum payload a single frame can carry.
pub const MAX_PAYLOAD: usize = FRAME_LEN - 8; // 24 bytes

/// Polling-rate raw codes <-> Hz (the driver's setReportRate switch table;
/// 8000 Hz exists on HSDM devices, 0x81).
pub const POLL_RATES: [(u32, u8); 7] = [
    (125, 0x08),
    (250, 0x04),
    (500, 0x02),
    (1000, 0x01),
    (2000, 0x84),
    (4000, 0x82),
    (8000, 0x81),
];

pub fn hz_to_code(hz: u32) -> Option<u8> {
    POLL_RATES.iter().find(|(h, _)| *h == hz).map(|(_, c)| *c)
}

pub fn code_to_hz(code: u8) -> Option<u32> {
    POLL_RATES.iter().find(|(_, c)| *c == code).map(|(h, _)| *h)
}

/// Human-readable charge state of an old-generation (0xBB) push
/// (finding A11): 1 = discharging, 2 = charging, anything else unknown.
pub fn charge_label(state: u8) -> &'static str {
    match state {
        1 => "discharging",
        2 => "charging",
        _ => "state unknown",
    }
}

/// Build a 32-byte command frame (report id included). Payloads longer than
/// [`MAX_PAYLOAD`] are truncated, and the length byte reflects what is
/// actually on the wire (finding B1 — it used to be written before the
/// clamp, overstating the payload).
pub fn build_frame(target: u8, cmd: u8, addr: u32, data: &[u8]) -> [u8; FRAME_LEN] {
    let mut f = [0u8; FRAME_LEN];
    f[0] = RID;
    f[1] = target;
    f[2] = cmd;
    let n = data.len().min(MAX_PAYLOAD);
    f[3] = n as u8;
    f[4..8].copy_from_slice(&addr.to_le_bytes());
    f[8..8 + n].copy_from_slice(&data[..n]);
    f
}

/// Build a frame with an explicit length field (used by CMD_BATTERY, which
/// carries no payload but a zero length).
pub fn build_frame_len(target: u8, cmd: u8, addr: u32, length: u8) -> [u8; FRAME_LEN] {
    let mut f = [0u8; FRAME_LEN];
    f[0] = RID;
    f[1] = target;
    f[2] = cmd;
    f[3] = length;
    f[4..8].copy_from_slice(&addr.to_le_bytes());
    f
}

/// Outcome of parsing one GET_REPORT answer buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)] // answer-classification API; exercised by unit tests.
pub enum Answer {
    /// status 0x02 — device busy, poll again.
    Busy,
    /// status 0x01 — OK; payload starts at index 4 (after the 3 echo bytes).
    Ok { payload: Vec<u8> },
    /// Any other status byte.
    Other(u8),
}

/// Normalise a raw GET_REPORT buffer (report id may or may not be kept by
/// the kernel) and classify the answer.
#[allow(dead_code)] // kept for the answer API; device.rs inlines the hot path.
pub fn parse_answer(buf: &[u8]) -> Answer {
    let mut b = buf;
    if !b.is_empty() && b[0] == RID {
        b = &b[1..];
    }
    if b.is_empty() {
        return Answer::Other(0);
    }
    match b[0] {
        ACK_BUSY => Answer::Busy,
        ACK_OK => Answer::Ok {
            // A normal answer is [status, echo x3, data]. On this device
            // family the echo bytes are zero (live-verified), so the echo
            // is not usable for staleness detection — device.rs compares
            // whole answers instead (finding B2). Short answers are
            // tolerated instead of panicking on `b[4..]`.
            payload: if b.len() >= 4 {
                b[4..].to_vec()
            } else {
                Vec::new()
            },
        },
        other => Answer::Other(other),
    }
}

// --------------------------------------------------------------------------
// Periodic status reports (pushed by the device, no command needed).
// --------------------------------------------------------------------------

/// Report ids used for pushed status.
pub const STATUS_REPORT_NEW: u8 = 0x07; // nRF54L / A-HUB generation
pub const STATUS_REPORT_OLD: u8 = 0xBB; // older RapooGameDev generation

/// Parsed periodic status report (input report 0x07, per the A-HUB spec).
/// Byte numbers in the spec include the report-id byte; here fields are
/// payload-relative.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatusReport {
    /// Low nibble: 0 = wireless (2.4G link active), 2 = wired.
    pub connection: u8,
    /// High nibble: sensor class (model mapping not yet decoded).
    pub sensor_class: u8,
    /// Active DPI stage, 0-based.
    pub active_stage: u8,
    pub dpi_x: u16,
    pub dpi_y: u16,
    /// 0 = battery level valid.
    pub battery_valid: u8,
    pub battery_pct: u8,
    /// Charge state of old-generation (0xBB) pushes: 0 = unknown,
    /// 1 = discharging, 2 = charging. Stays 0 for full 0x07 reports, whose
    /// state travels on the battery query instead (finding A11).
    pub charge_state: u8,
    pub backlight_mode: u8,
    pub scan_rate_index: u8,
    /// Raw polling code of the active link.
    pub polling_code: u8,
    pub profile: u8,
    pub usb_pid: u16,
    pub key_wheel_type: u8,
    pub rf_type: u8,
    pub sensor_mode: u8,
    pub rf_connected: bool,
    pub rf_rssi: u8,
    /// True when this report is a full 0x07 status (payload >= 18) and every
    /// field above is decoded. Older/unknown generations (e.g. the 0xBB
    /// battery push) only carry the battery, so consumers must not present
    /// the defaulted fields as real state (finding A8).
    pub full_status: bool,
    /// Raw payload (kept for older/unknown report ids).
    pub raw: Vec<u8>,
}

impl StatusReport {
    /// True when the device reports itself on the wired link.
    pub fn is_wired(&self) -> bool {
        self.connection & 0x0F == 0x02
    }

    /// Parsing entry point. `rid` is the report id as seen by hidraw reads
    /// (with or without the id prefix already stripped — both are accepted:
    /// buffers shorter than the full status layout are treated as raw).
    pub fn parse(rid: u8, payload: &[u8]) -> StatusReport {
        let mut r = StatusReport {
            raw: payload.to_vec(),
            ..Default::default()
        };
        match rid {
            STATUS_REPORT_NEW if payload.len() >= 18 => {
                r.full_status = true;
                r.connection = payload[0] & 0x0F;
                r.sensor_class = payload[0] >> 4;
                r.active_stage = payload[1];
                r.dpi_x = u16::from_le_bytes([payload[2], payload[3]]);
                r.dpi_y = u16::from_le_bytes([payload[4], payload[5]]);
                r.battery_valid = payload[6];
                r.battery_pct = payload[7];
                r.backlight_mode = payload[8];
                r.scan_rate_index = payload[9];
                r.polling_code = payload[10];
                r.profile = payload[11];
                r.usb_pid = u16::from_le_bytes([payload[12], payload[13]]);
                r.key_wheel_type = payload[14];
                r.rf_type = payload[15];
                r.sensor_mode = payload[16];
                r.rf_connected = payload[17] & 0x80 != 0;
                r.rf_rssi = payload[17] & 0x7F;
            }
            _ => {
                // Older generation (0xBB battery push) or unknown: expose raw
                // bytes. Live-verified layout (docs/TECNICO.md): the battery
                // travels in the FINAL pair — `payload[len-2]` is the charge
                // state (1 = discharging, 2 = charging) and `payload[len-1]`
                // the percent; `payload[0]` is a fixed 0xB0 marker, not the
                // level (finding A11 — the old heuristic clamped that marker
                // 0xB0 to 100 and read 100% only by coincidence).
                if rid == STATUS_REPORT_OLD {
                    if payload.len() >= 2 {
                        r.charge_state = payload[payload.len() - 2];
                        r.battery_pct = payload[payload.len() - 1].min(100);
                        // 0 = valid, the same convention as the 0x07 layout
                        // (finding G11 — the GUI renders `battery_valid == 0`
                        // as a valid level, so marking this 1 made every old
                        // push render as "stale").
                        r.battery_valid = 0;
                    } else {
                        // Too short to carry the battery pair: mark the level
                        // as not usable (1 = invalid, the 0x07 convention)
                        // instead of defaulting to a misleading "0% valid".
                        r.battery_valid = 1;
                    }
                }
            }
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_layout_matches_live_probe() {
        // Recorded from probe3.py against the live device (24ae:4433):
        // read 0x600, 4 bytes -> BA FF A4 04 00 06 00 00 ...
        let f = build_frame(CONN_WIRED, CMD_READ, 0x600, &[]);
        assert_eq!(f[0], 0xBA);
        assert_eq!(f[1], 0xFF);
        assert_eq!(f[2], 0xA4);
        assert_eq!(f[3], 0);
        assert_eq!(f[4..8], [0x00, 0x06, 0x00, 0x00]);
        assert_eq!(f.len(), 32);
    }

    #[test]
    fn write_frame_carries_payload_at_offset_8() {
        let f = build_frame(CONN_WIRED, CMD_WRITE, 0x898, &[0x01, 0x00]);
        assert_eq!(f[2], 0xA5);
        assert_eq!(f[3], 2);
        assert_eq!(f[4..8], [0x98, 0x08, 0x00, 0x00]);
        assert_eq!(f[8..10], [0x01, 0x00]);
        assert!(f[10..].iter().all(|&b| b == 0));
    }

    /// B1 regression: the length byte must reflect the truncated payload,
    /// not the full input length.
    #[test]
    fn oversize_payload_clamps_length_byte() {
        let big = [0xAAu8; MAX_PAYLOAD + 6];
        let f = build_frame(CONN_WIRED, CMD_WRITE, 0x600, &big);
        assert_eq!(f[3] as usize, MAX_PAYLOAD);
        assert_eq!(f[8..8 + MAX_PAYLOAD], big[..MAX_PAYLOAD]);
        assert!(f[8 + MAX_PAYLOAD..].iter().all(|&b| b == 0));
    }

    #[test]
    fn parses_ok_answer_without_report_id() {
        // [status, echo x3, data...] — the echo bytes are zero on this
        // device family (finding B2: the old fixture modelled a non-zero
        // echo that the hardware never sends).
        let buf = [0x01u8, 0, 0, 0, 0x11, 0x22, 0x33, 0x44];
        match parse_answer(&buf) {
            Answer::Ok { payload } => assert_eq!(payload, [0x11, 0x22, 0x33, 0x44]),
            _ => panic!("expected Ok"),
        }
    }

    #[test]
    fn parses_ok_answer_with_report_id_prefix() {
        let mut buf = vec![RID];
        buf.extend([0x01u8, 0, 0, 0, 0x64, 0x02]);
        match parse_answer(&buf) {
            Answer::Ok { payload } => assert_eq!(payload, [0x64, 0x02]),
            _ => panic!("expected Ok"),
        }
    }

    #[test]
    fn busy_is_detected() {
        assert_eq!(parse_answer(&[RID, ACK_BUSY, 0, 0, 0]), Answer::Busy);
        assert_eq!(parse_answer(&[ACK_BUSY]), Answer::Busy);
    }

    /// L1 regression: a short OK answer (fewer than 4 bytes after the
    /// status) must yield an empty payload instead of panicking on `b[4..]`.
    #[test]
    fn short_ok_answers_do_not_panic() {
        match parse_answer(&[ACK_OK]) {
            Answer::Ok { payload } => assert!(payload.is_empty()),
            _ => panic!("expected Ok"),
        }
        match parse_answer(&[RID, ACK_OK, 0, 0]) {
            Answer::Ok { payload } => assert!(payload.is_empty()),
            _ => panic!("expected Ok"),
        }
        match parse_answer(&[ACK_OK, 0xFF, 0xA4]) {
            Answer::Ok { payload } => assert!(payload.is_empty()),
            _ => panic!("expected Ok"),
        }
    }

    #[test]
    fn polling_code_table() {
        assert_eq!(hz_to_code(125), Some(0x08));
        assert_eq!(hz_to_code(4000), Some(0x82));
        assert_eq!(hz_to_code(8000), Some(0x81));
        assert_eq!(code_to_hz(0x82), Some(4000));
        assert_eq!(code_to_hz(0x00), None);
    }

    #[test]
    fn status_report_0x07_layout() {
        // Byte 0 of the spec table is the report id; payload starts at byte 1.
        let payload = [
            0x02, // conProtocol wired
            0x01, // active stage
            0x90, 0x01, // dpi x 400
            0x90, 0x01, // dpi y 400
            0x00, // battery valid
            100,  // pct
            0x00, // backlight
            0x03, // scan idx
            0x82, // polling 4000
            0x00, // profile
            0x33, 0x44, // usb pid
            0x00, 0x00, // key/wheel, rf type
            0x00, // sensor mode
            0x00, // rf status
        ];
        let r = StatusReport::parse(STATUS_REPORT_NEW, &payload);
        assert!(r.is_wired());
        assert_eq!(r.active_stage, 1);
        assert_eq!(r.dpi_x, 400);
        assert_eq!(r.battery_pct, 100);
        assert_eq!(r.polling_code, 0x82);
    }

    /// G11 regression: old-generation 0xBB pushes must be marked valid
    /// (`battery_valid == 0`), matching the struct contract and the GUI.
    /// A11: the battery travels in the final pair (state, percent) — the
    /// recorded live push `bb b0 71 b0 04 02 64` decodes to charging @ 100%.
    #[test]
    fn old_battery_push_is_valid() {
        let r = StatusReport::parse(STATUS_REPORT_OLD, &[0xB0, 0x71, 0xB0, 0x04, 0x02, 0x32]);
        assert_eq!(
            r.battery_pct, 50,
            "percent is the last byte, not the 0xB0 marker"
        );
        assert_eq!(r.charge_state, 2, "state is the second-to-last byte");
        assert_eq!(r.battery_valid, 0);
        assert!(!r.full_status);
        // A payload too short to carry the pair is left undecoded.
        let short = StatusReport::parse(STATUS_REPORT_OLD, &[87]);
        assert_eq!(short.battery_pct, 0);
        assert_eq!(short.battery_valid, 1);
    }
}
