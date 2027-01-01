//! Virtual EEPROM memory map and the typed `Settings` view over it.
//!
//! Settings live in up to 8 profiles (base 0x600, +1024 bytes each). This
//! port reads and writes profile 0's absolute addresses (base 0x600) —
//! live probes show profile 1 does not answer and profile 2 reads all
//! 0xFF, so per-profile storage exists on the hardware but the Windows
//! driver itself targets profile 0. Offsets below are relative to 0x600
//! unless marked GLOBAL. The block addresses/lengths are exactly the ones
//! the Windows driver 1.6.29 uses for read-modify-write, so unknown
//! neighbour bytes are preserved on every write.

/// Base address of profile 0.
pub const PROFILE0_BASE: u32 = 0x600;
/// Distance between profile bases.
pub const PROFILE_STEP: u32 = 0x400; // 1024
/// Number of onboard profiles.
pub const N_PROFILES: u32 = 8;

/// Address of profile `p` (clamped to the known range).
pub fn profile_base(p: u32) -> u32 {
    PROFILE0_BASE + PROFILE_STEP * p.min(N_PROFILES - 1)
}

// ---------------------------------------------------------------------------
// Block addresses (profile 0), with the exact block length the Windows
// driver reads/writes. Offsets relative to 0x600 in comments.
// ---------------------------------------------------------------------------

/// 0x880 (off 640..643): [0]=polling 2.4GHz, [1]=?, [2]=polling cable, [3]=?
pub const ADDR_PERF: u32 = 0x880;
pub const LEN_PERF: usize = 4;

/// 0x884 (off 644..647): [0]=lift-off index (LOD), [1]=motion sync, [2..3]=?
pub const ADDR_SENSOR: u32 = 0x884;
pub const LEN_SENSOR: usize = 4;

/// 0x888 (off 648..663): 7 x u16le DPI X list, [14]=enabled-stage count-1,
/// [15]=?
pub const ADDR_DPI_X: u32 = 0x888;
pub const LEN_DPI_X: usize = 16;

/// 0x898 (off 664..667): [0]=active DPI stage (0-based), [1..3]=?
pub const ADDR_DPI_CUR: u32 = 0x898;
pub const LEN_DPI_CUR: usize = 4;

/// 0x8C0 (off 704..707): [0]=press debounce ms, [1]=release debounce ms,
/// [2]=sleep minutes, [3]=correction *disable* flags (bit0 angle-snap off,
/// bit1 ripple off).
pub const ADDR_TIMING: u32 = 0x8C0;
pub const LEN_TIMING: usize = 4;

/// 0x8C4 (off 708..711): [0]=sensor angle (signed), [1]=glass tracking,
/// [2..3]=?
pub const ADDR_ANGLE: u32 = 0x8C4;
pub const LEN_ANGLE: usize = 4;

/// 0x8C8 (off 712..727): 7 x u16le DPI Y list, same layout as ADDR_DPI_X.
pub const ADDR_DPI_Y: u32 = 0x8C8;
pub const LEN_DPI_Y: usize = 16;

/// Wireless RF bytes, profile-relative (not covered by the driver blocks —
/// written individually, read-preserved):
/// off 728 = RF strategy (0 adaptive, 1 maximum), 729 = low-battery light,
/// 730 = DC switch, 732..738 = per-polling-slot sensor presets.
pub const OFF_RF_STRENGTHEN: u32 = 728;
pub const OFF_LOW_BATTERY_LIGHT: u32 = 729;
#[allow(dead_code)] // offsets documented from the driver; not yet exposed.
pub const OFF_DC_SWITCH: u32 = 730;
#[allow(dead_code)]
pub const OFF_SENSOR_PRESETS: u32 = 732;

/// Communication protocol — GLOBAL offset 96 (0x60): 0 = Turbo, 2 = Initial.
pub const GLOBAL_COMM_PROTOCOL: u32 = 96;

/// Key debounce choices in ms (the driver's setMouseParameter table).
pub const DEBOUNCE_MS: [u8; 7] = [1, 2, 4, 8, 16, 24, 32];

pub const STAGES: usize = 7;

// ---------------------------------------------------------------------------
// Typed settings view
// ---------------------------------------------------------------------------

/// All typed settings of one profile, decoded from the driver's blocks.
/// Fields not covered by the blocks (RF strategy etc.) are `Option` and are
/// written individually when set.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    /// DPI per stage (X axis; Y is written to the same value by default).
    pub dpi: [u16; STAGES],
    /// DPI Y per stage (differs from X only when the user set it).
    pub dpi_y: [u16; STAGES],
    /// Active stage, 1-based (UI convention; stored 0-based).
    pub active_stage: u8,
    /// Polling rate of the 2.4 GHz slot, Hz.
    pub polling_wireless: u32,
    /// Polling rate of the cable slot, Hz.
    pub polling_wired: u32,
    /// Raw polling code bytes exactly as read ([PERF[0], PERF[2]]). They
    /// are written back unchanged when the rate was not modified, so codes
    /// outside the known table survive a read-modify-write.
    pub perf_poll_raw: [u8; 2],
    /// Key scan rate UI index (3..6 = 1000..8000 Hz). Stored in the PERF
    /// block byte 1 (profile offset 641), per the reference driver's
    /// getAllPerfCfg layout.
    pub scan_rate: u8,
    /// Lift-off distance index (1-based into a model-specific mm scale).
    pub lod: u8,
    pub motion_sync: bool,
    /// Straight-line correction (stored as *disable* bit0).
    pub straight_line: bool,
    /// Ripple/jitter correction (stored as *disable* bit1).
    pub corrugation: bool,
    /// Sensor angle offset, signed -128..127 (UI range -30..30 degrees).
    pub sensor_angle: i8,
    /// Glass tracking mode.
    pub glass_mode: bool,
    /// Key press debounce, ms.
    pub debounce_press: u8,
    /// Key release debounce, ms.
    pub debounce_release: u8,
    /// Wireless sleep timeout, minutes.
    pub sleep_minutes: u8,
    /// RF strategy (profile+728): false = adaptive, true = maximum.
    pub rf_maximum: Option<bool>,
    /// Low-battery alert light (profile+729).
    pub low_battery_light: Option<bool>,
    /// Communication protocol (global 96): 0 Turbo, 2 Initial.
    pub comm_protocol: Option<u8>,
}

impl Settings {
    /// Decode settings from the seven driver blocks.
    pub fn from_blocks(blocks: &BlockMap) -> Settings {
        let mut s = Settings::default();

        let perf = &blocks[ADDR_PERF];
        s.perf_poll_raw = [perf[0], perf[2]];
        s.polling_wireless = crate::protocol::code_to_hz(perf[0]).unwrap_or(1000);
        s.polling_wired = crate::protocol::code_to_hz(perf[2]).unwrap_or(1000);
        // Key scan rate index lives in PERF[1] (profile offset 641; the
        // reference driver reads it from the same 8-byte perf block).
        s.scan_rate = perf[1];

        let sensor = &blocks[ADDR_SENSOR];
        s.lod = sensor[0];
        s.motion_sync = sensor[1] != 0;

        let dx = &blocks[ADDR_DPI_X];
        for i in 0..STAGES {
            s.dpi[i] = u16::from_le_bytes([dx[i * 2], dx[i * 2 + 1]]);
        }
        let dy = &blocks[ADDR_DPI_Y];
        for i in 0..STAGES {
            s.dpi_y[i] = u16::from_le_bytes([dy[i * 2], dy[i * 2 + 1]]);
        }

        // Active stage. The stored byte is 0..7 in practice, but garbage
        // (e.g. 0xFF from a virgin EEPROM) must not panic in debug or wrap
        // differently in release — saturate instead.
        s.active_stage = blocks[ADDR_DPI_CUR][0].saturating_add(1);

        let timing = &blocks[ADDR_TIMING];
        s.debounce_press = timing[0];
        s.debounce_release = timing[1];
        s.sleep_minutes = timing[2];
        s.straight_line = timing[3] & 0x01 == 0;
        s.corrugation = timing[3] & 0x02 == 0;

        s.sensor_angle = blocks[ADDR_ANGLE][0] as i8;
        s.glass_mode = blocks[ADDR_ANGLE][1] != 0;

        s
    }

    /// Encode settings back into the driver blocks, preserving every byte
    /// whose meaning is unconfirmed (read-modify-write semantics).
    pub fn into_blocks(self, base: BlockMap) -> BlockMap {
        let mut blocks = base;

        // PERF: [0] wireless polling, [1] key scan rate, [2] cable polling,
        // [3] unknown (preserved). The polling bytes are rewritten only when
        // the rate actually changed since the read, so codes outside the
        // known table survive untouched (read-modify-write semantics);
        // the decoded value of an unknown code falls back to 1000 Hz, which
        // is exactly what `from_blocks` reports, so an untouched read
        // compares equal and keeps the raw byte.
        let keep_w = crate::protocol::code_to_hz(self.perf_poll_raw[0]).unwrap_or(1000)
            == self.polling_wireless;
        let keep_c = crate::protocol::code_to_hz(self.perf_poll_raw[1]).unwrap_or(1000)
            == self.polling_wired;
        blocks.get_mut(ADDR_PERF)[0] = if keep_w {
            self.perf_poll_raw[0]
        } else {
            crate::protocol::hz_to_code(self.polling_wireless).unwrap_or(0x01)
        };
        blocks.get_mut(ADDR_PERF)[1] = self.scan_rate;
        blocks.get_mut(ADDR_PERF)[2] = if keep_c {
            self.perf_poll_raw[1]
        } else {
            crate::protocol::hz_to_code(self.polling_wired).unwrap_or(0x01)
        };

        // SENSOR: preserve [2..3].
        blocks.get_mut(ADDR_SENSOR)[0] = self.lod;
        blocks.get_mut(ADDR_SENSOR)[1] = u8::from(self.motion_sync);

        // DPI X list.
        for (i, v) in self.dpi.iter().enumerate() {
            blocks.get_mut(ADDR_DPI_X)[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
        }
        // DPI Y list.
        for (i, v) in self.dpi_y.iter().enumerate() {
            blocks.get_mut(ADDR_DPI_Y)[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
        }

        // Active stage (0-based), preserve [1..3].
        blocks.get_mut(ADDR_DPI_CUR)[0] = self.active_stage.saturating_sub(1);

        // TIMING: preserve nothing unknown here; flags are *disable* bits.
        blocks.get_mut(ADDR_TIMING)[0] = self.debounce_press;
        blocks.get_mut(ADDR_TIMING)[1] = self.debounce_release;
        blocks.get_mut(ADDR_TIMING)[2] = self.sleep_minutes;
        let mut flags = 0u8;
        if !self.straight_line {
            flags |= 0x01;
        }
        if !self.corrugation {
            flags |= 0x02;
        }
        blocks.get_mut(ADDR_TIMING)[3] = flags;

        // ANGLE: preserve [2..3], set angle and glass.
        blocks.get_mut(ADDR_ANGLE)[0] = self.sensor_angle as u8;
        blocks.get_mut(ADDR_ANGLE)[1] = u8::from(self.glass_mode);

        blocks
    }

    /// Individual (non-block) writes this settings object implies:
    /// (address, value) pairs for RF/protocol bytes.
    pub fn extra_writes(&self) -> Vec<(u32, u8)> {
        let mut out = vec![];
        if let Some(v) = self.rf_maximum {
            out.push((profile_base(0) + OFF_RF_STRENGTHEN, u8::from(v)));
        }
        if let Some(v) = self.low_battery_light {
            out.push((profile_base(0) + OFF_LOW_BATTERY_LIGHT, u8::from(v)));
        }
        if let Some(v) = self.comm_protocol {
            out.push((GLOBAL_COMM_PROTOCOL, v));
        }
        out
    }
}

/// The seven driver blocks, keyed by address, each with its exact length.
#[derive(Debug, Clone, Default)]
pub struct BlockMap {
    perf: [u8; LEN_PERF],
    sensor: [u8; LEN_SENSOR],
    dpi_x: [u8; LEN_DPI_X],
    dpi_cur: [u8; LEN_DPI_CUR],
    timing: [u8; LEN_TIMING],
    angle: [u8; LEN_ANGLE],
    dpi_y: [u8; LEN_DPI_Y],
}

impl BlockMap {
    pub const ALL: [(u32, usize); 7] = [
        (ADDR_PERF, LEN_PERF),
        (ADDR_SENSOR, LEN_SENSOR),
        (ADDR_DPI_X, LEN_DPI_X),
        (ADDR_DPI_CUR, LEN_DPI_CUR),
        (ADDR_TIMING, LEN_TIMING),
        (ADDR_ANGLE, LEN_ANGLE),
        (ADDR_DPI_Y, LEN_DPI_Y),
    ];

    pub fn new(blocks: &[(u32, Vec<u8>)]) -> BlockMap {
        let mut m = BlockMap::default();
        for &(addr, ref data) in blocks {
            m.set(addr, data);
        }
        m
    }

    fn slot(&mut self, addr: u32) -> Option<&mut [u8]> {
        match addr {
            ADDR_PERF => Some(&mut self.perf),
            ADDR_SENSOR => Some(&mut self.sensor),
            ADDR_DPI_X => Some(&mut self.dpi_x),
            ADDR_DPI_CUR => Some(&mut self.dpi_cur),
            ADDR_TIMING => Some(&mut self.timing),
            ADDR_ANGLE => Some(&mut self.angle),
            ADDR_DPI_Y => Some(&mut self.dpi_y),
            _ => None,
        }
    }

    pub fn set(&mut self, addr: u32, data: &[u8]) {
        if let Some(slot) = self.slot(addr) {
            let n = data.len().min(slot.len());
            slot[..n].copy_from_slice(&data[..n]);
        }
    }

    pub fn get(&self, addr: u32) -> &[u8] {
        match addr {
            ADDR_PERF => &self.perf,
            ADDR_SENSOR => &self.sensor,
            ADDR_DPI_X => &self.dpi_x,
            ADDR_DPI_CUR => &self.dpi_cur,
            ADDR_TIMING => &self.timing,
            ADDR_ANGLE => &self.angle,
            ADDR_DPI_Y => &self.dpi_y,
            _ => &[],
        }
    }

    pub fn get_mut(&mut self, addr: u32) -> &mut [u8] {
        match addr {
            ADDR_PERF => &mut self.perf,
            ADDR_SENSOR => &mut self.sensor,
            ADDR_DPI_X => &mut self.dpi_x,
            ADDR_DPI_CUR => &mut self.dpi_cur,
            ADDR_TIMING => &mut self.timing,
            ADDR_ANGLE => &mut self.angle,
            ADDR_DPI_Y => &mut self.dpi_y,
            _ => &mut [],
        }
    }

    #[allow(dead_code)] // kept for block-validation API completeness.
    pub fn contains(&self, addr: u32) -> bool {
        matches!(
            addr,
            ADDR_PERF
                | ADDR_SENSOR
                | ADDR_DPI_X
                | ADDR_DPI_CUR
                | ADDR_TIMING
                | ADDR_ANGLE
                | ADDR_DPI_Y
        )
    }
}

impl std::ops::Index<u32> for BlockMap {
    type Output = [u8];
    fn index(&self, addr: u32) -> &Self::Output {
        self.get(addr)
    }
}

impl std::ops::IndexMut<u32> for BlockMap {
    fn index_mut(&mut self, addr: u32) -> &mut Self::Output {
        self.get_mut(addr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_blocks() -> BlockMap {
        let blocks = vec![
            (ADDR_PERF, vec![0x82, 0x00, 0x01, 0x00]),
            (ADDR_SENSOR, vec![0x02, 0x01, 0x00, 0x00]),
            (
                ADDR_DPI_X,
                vec![
                    0x90, 0x01, 0xA0, 0x01, // hmm: 400 = 0x0190
                    0x90, 0x01, 0x90, 0x01, 0x90, 0x01, 0x90, 0x01, 0x06, 0x00, 0x00,
                ],
            ),
            (ADDR_DPI_CUR, vec![0x01, 0x00, 0x00, 0x00]),
            (ADDR_TIMING, vec![0x08, 0x08, 0x0F, 0x00]),
            (ADDR_ANGLE, vec![0x00, 0x00, 0x00, 0x00]),
            (
                ADDR_DPI_Y,
                vec![
                    0x90, 0x01, 0x90, 0x01, 0x90, 0x01, 0x90, 0x01, 0x90, 0x01, 0x90, 0x01, 0x00,
                    0x00, 0x00, 0x00,
                ],
            ),
        ];
        BlockMap::new(&blocks)
    }

    #[test]
    fn decode_settings_from_blocks() {
        let s = Settings::from_blocks(&sample_blocks());
        assert_eq!(s.polling_wireless, 4000);
        assert_eq!(s.polling_wired, 1000);
        assert_eq!(s.lod, 2);
        assert!(s.motion_sync);
        assert_eq!(s.dpi[0], 400);
        assert_eq!(s.active_stage, 2); // stored 1 -> UI 2
        assert_eq!(s.debounce_press, 8);
        assert_eq!(s.sleep_minutes, 15);
        assert!(s.straight_line);
        assert!(s.corrugation);
    }

    #[test]
    fn round_trip_preserves_unknown_bytes() {
        let base = sample_blocks();
        let mut s = Settings::from_blocks(&base);
        s.dpi[0] = 800;
        s.polling_wireless = 1000;
        s.motion_sync = false;
        s.straight_line = false;

        let out = s.into_blocks(base.clone());
        // unknown PERF[1]/[3] preserved
        assert_eq!(out.get(ADDR_PERF)[1], 0x00);
        assert_eq!(out.get(ADDR_PERF)[3], 0x00);
        // changed values
        assert_eq!(out.get(ADDR_PERF)[0], 0x01); // 1000 Hz
        assert_eq!(
            u16::from_le_bytes([out.get(ADDR_DPI_X)[0], out.get(ADDR_DPI_X)[1]]),
            800
        );
        assert_eq!(out.get(ADDR_SENSOR)[1], 0);
        // disable flags: straight_line off -> bit0 set
        assert_eq!(out.get(ADDR_TIMING)[3] & 0x01, 0x01);
        assert_eq!(out.get(ADDR_TIMING)[3] & 0x02, 0x00);
        // untouched fields survive
        assert_eq!(out.get(ADDR_TIMING)[2], 15);
    }

    #[test]
    fn active_stage_is_one_based_in_ui() {
        let base = sample_blocks();
        let mut s = Settings::from_blocks(&base);
        assert_eq!(s.active_stage, 2);
        s.active_stage = 1;
        let out = s.into_blocks(base);
        assert_eq!(out.get(ADDR_DPI_CUR)[0], 0);
    }

    #[test]
    fn extra_writes_use_profile_base() {
        let s = Settings {
            rf_maximum: Some(true),
            comm_protocol: Some(2),
            ..Default::default()
        };
        let w = s.extra_writes();
        assert!(w.contains(&(0x600 + 728, 1u8)));
        assert!(w.contains(&(96, 2u8)));
    }

    /// M2 regression: polling codes outside the known table must survive
    /// an unrelated `set` (read-modify-write semantics).
    #[test]
    fn unknown_polling_code_survives_writeback() {
        let blocks = vec![
            (ADDR_PERF, vec![0x83, 0x00, 0x77, 0x00]),
            (ADDR_SENSOR, vec![0x02, 0x01, 0x00, 0x00]),
            (ADDR_DPI_X, vec![0; 14]),
            (ADDR_DPI_CUR, vec![0x00, 0x00, 0x00, 0x00]),
            (ADDR_TIMING, vec![0x08, 0x08, 0x0F, 0x00]),
            (ADDR_ANGLE, vec![0x00, 0x00, 0x00, 0x00]),
            (ADDR_DPI_Y, vec![0; 14]),
        ];
        let base = BlockMap::new(&blocks);
        // 0x83/0x77 are outside the table; they fall back to 1000 Hz.
        let s = Settings::from_blocks(&base);
        assert_eq!(s.polling_wireless, 1000);
        assert_eq!(s.polling_wired, 1000);
        assert_eq!(s.perf_poll_raw, [0x83, 0x77]);
        // untouched rates: raw codes preserved on write-back
        let out = s.clone().into_blocks(base.clone());
        assert_eq!(out.get(ADDR_PERF)[0], 0x83);
        assert_eq!(out.get(ADDR_PERF)[2], 0x77);
        // changed rate: rewritten with the new code, the other preserved
        let mut s2 = Settings::from_blocks(&base);
        s2.polling_wireless = 2000;
        let out2 = s2.into_blocks(base);
        assert_eq!(out2.get(ADDR_PERF)[0], 0x84);
        assert_eq!(out2.get(ADDR_PERF)[2], 0x77);
    }

    /// Scan rate round-trips through the PERF block byte 1 (offset 641):
    /// read back from the block, written back on apply.
    #[test]
    fn scan_rate_roundtrips_via_perf_block() {
        let blocks = vec![
            (ADDR_PERF, vec![0x01, 0x03, 0x01, 0x00]),
            (ADDR_SENSOR, vec![0x02, 0x01, 0x00, 0x00]),
            (ADDR_DPI_X, vec![0; 14]),
            (ADDR_DPI_CUR, vec![0x00, 0x00, 0x00, 0x00]),
            (ADDR_TIMING, vec![0x08, 0x08, 0x0F, 0x00]),
            (ADDR_ANGLE, vec![0x00, 0x00, 0x00, 0x00]),
            (ADDR_DPI_Y, vec![0; 14]),
        ];
        let base = BlockMap::new(&blocks);
        let s = Settings::from_blocks(&base);
        assert_eq!(s.scan_rate, 3);
        // untouched: the stored index survives
        let out = s.clone().into_blocks(base.clone());
        assert_eq!(out.get(ADDR_PERF)[1], 3);
        // changed: rewritten
        let mut s2 = s.clone();
        s2.scan_rate = 5;
        let out2 = s2.into_blocks(base);
        assert_eq!(out2.get(ADDR_PERF)[1], 5);
        // the polling bytes are untouched by a scan-only change
        assert_eq!(out2.get(ADDR_PERF)[0], 0x01);
        assert_eq!(out2.get(ADDR_PERF)[2], 0x01);
    }

    /// L3 regression: a garbage active-stage byte must not panic (debug)
    /// or wrap to 0 (release).
    #[test]
    fn active_stage_byte_255_is_saturating() {
        let blocks = vec![
            (ADDR_PERF, vec![0x01, 0x00, 0x01, 0x00]),
            (ADDR_SENSOR, vec![0x02, 0x01, 0x00, 0x00]),
            (ADDR_DPI_X, vec![0; 14]),
            (ADDR_DPI_CUR, vec![0xFF, 0x00, 0x00, 0x00]),
            (ADDR_TIMING, vec![0x08, 0x08, 0x0F, 0x00]),
            (ADDR_ANGLE, vec![0x00, 0x00, 0x00, 0x00]),
            (ADDR_DPI_Y, vec![0; 14]),
        ];
        let s = Settings::from_blocks(&BlockMap::new(&blocks));
        assert_eq!(s.active_stage, 255);
    }

    /// L7 regression: a partial settings JSON must load with defaults for
    /// the missing fields instead of failing the whole config file.
    #[test]
    fn partial_settings_json_loads_with_defaults() {
        let cfg: crate::config::Config =
            serde_json::from_str(r#"{"devices":{"24ae:4433":{"settings":{"lod":3}}}}"#).unwrap();
        let s = &cfg.devices["24ae:4433"].settings;
        assert_eq!(s.lod, 3);
        assert_eq!(s.polling_wireless, 0);
        assert_eq!(s.perf_poll_raw, [0, 0]);
    }
}
