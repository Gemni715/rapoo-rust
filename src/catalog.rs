//! Device catalog for Rapoo gaming devices.
//!
//! The data (`data/catalog.json`) was extracted from the original Windows
//! app (RapooGameDev.exe v1.6.29): 75 device profiles merged from the
//! embedded *default-config* JSONs (per-device factory settings, VID/PID,
//! config schema) and *capability* JSONs (feature flags, button function
//! names, polling-rate tables, sensor options).
//!
//! Devices whose VID:PID is not in the catalog (newer models) still work in
//! "generic" mode: the protocol is probed live and settings are exposed
//! based on what the EEPROM actually contains.

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value;

/// One known device model.
///
/// The catalog JSON was extracted from the Windows app and uses camelCase
/// keys (`wiredPids`, `donglePids`, `configVersion`, `defaultConfig`); the
/// rename keeps the multi-word fields populated (finding G2 — without it
/// they silently fell back to `#[serde(default)]` and the Device page,
/// factory DPI and keyboard detection degraded).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceProfile {
    /// Human-readable model name, e.g. "VT1PRO MAX HSDM".
    pub name: String,
    /// USB vendor id (always 0x24AE for this family).
    #[serde(default)]
    pub vid: u64,
    /// All known PIDs (wired + wireless + dongle).
    #[serde(default)]
    pub pids: Vec<u64>,
    /// PIDs seen when connected by cable.
    #[serde(default)]
    pub wired_pids: Vec<u64>,
    /// PIDs seen on the 2.4 GHz dongle.
    #[serde(default)]
    pub dongle_pids: Vec<u64>,
    /// Factory config schema version (1 or 2).
    #[serde(default)]
    pub config_version: Option<u64>,
    /// Factory default user-config JSON (dpi/key/settings schema).
    #[serde(default)]
    pub default_config: Value,
    /// Capability JSON (hasLight/isHSDM/baseFunctions/report/...).
    #[serde(default)]
    pub capability: Value,
}

impl DeviceProfile {
    /// Vendor id of the profile (all Rapoo models share 0x24AE).
    #[allow(dead_code)] // kept for API completeness; node.vid is used live instead.
    pub fn vid(&self) -> u16 {
        self.vid as u16
    }

    pub fn matches(&self, vid: u16, pid: u16) -> bool {
        self.vid == vid as u64 && self.pids.contains(&(pid as u64))
    }

    pub fn is_wired_pid(&self, pid: u16) -> bool {
        self.wired_pids.contains(&(pid as u64))
    }

    pub fn is_dongle_pid(&self, pid: u16) -> bool {
        self.dongle_pids.contains(&(pid as u64))
    }

    /// `deviceType` from the capability JSON (1 = mouse as far as observed).
    pub fn device_type(&self) -> Option<u32> {
        self.capability
            .get("deviceType")
            .and_then(Value::as_u64)
            .map(|v| v as u32)
    }

    /// True when the factory config describes per-key lighting (keyboards).
    pub fn is_keyboard(&self) -> bool {
        let dc = &self.default_config;
        dc.get("keyLight").is_some()
            || dc.get("lightModel").is_some()
            || dc.get("lightMonochromatic").is_some()
            || self.pids.iter().any(|p| (0x4000..=0x40ff).contains(p))
    }

    pub fn has_light(&self) -> bool {
        self.capability
            .get("hasLight")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| self.default_config.get("light").is_some())
    }

    pub fn has_dpi(&self) -> bool {
        self.capability
            .get("hasCurrentDpi")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| self.default_config.get("dpi").is_some())
    }

    pub fn is_hsdm(&self) -> bool {
        self.capability
            .get("isHSDM")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub fn is_4k(&self) -> bool {
        self.capability
            .get("is4K")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub fn has_pair(&self) -> bool {
        self.capability
            .get("hasPair")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub fn has_oled(&self) -> bool {
        self.capability
            .get("hasOled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    pub fn has_macro(&self) -> bool {
        self.capability
            .get("MaxMacroLenth")
            .and_then(Value::as_u64)
            .map(|v| v > 0)
            .unwrap_or_else(|| {
                self.default_config
                    .get("leftKeyMacro")
                    .and_then(Value::as_u64)
                    .map(|v| v > 0)
                    .unwrap_or(false)
            })
    }

    /// Named button functions: (index, name), e.g. (9, "Left").
    pub fn base_functions(&self) -> Vec<(i64, String)> {
        self.capability
            .get("baseFunctions")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|e| {
                        let index = e.get("index")?.as_i64()?;
                        let name = e.get("name")?.as_str()?.to_string();
                        Some((index, name))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Polling-rate options in Hz from the capability report table,
    /// e.g. [125, 250, 500, 1000, 2000, 4000, 8000].
    pub fn report_rates(&self) -> Vec<u32> {
        self.capability
            .get("report")
            .and_then(|r| r.get("value"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_u64())
                    .map(|v| v as u32)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Lift-off distance options in mm, e.g. ["0.7mm", "1mm", "2mm"].
    pub fn lod_options(&self) -> Vec<String> {
        self.capability
            .get("sensor")
            .and_then(|s| s.get("optionalValue"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .map(|s| s.to_string())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Per-model DPI limits from the capability JSON, `(min, max)`, e.g.
    /// (50, 26000). `None` when the catalog carries no limits for the model.
    pub fn dpi_range(&self) -> Option<(u32, u32)> {
        let dpi = self.capability.get("dpi")?;
        let min = dpi.get("minValue").and_then(Value::as_u64)? as u32;
        let max = dpi.get("maxValue").and_then(Value::as_u64)? as u32;
        (min <= max && min >= 1).then_some((min, max))
    }

    /// Factory DPI stages (x, y, enabled) from the default config, if any.
    pub fn factory_dpi(&self) -> Vec<(u32, u32, bool)> {
        self.default_config
            .get("dpi")
            .and_then(|d| d.get("dpiValue"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|e| {
                        let x = e.get("currentXValue").and_then(Value::as_u64).unwrap_or(0) as u32;
                        let y = e.get("currentYValue").and_then(Value::as_u64).unwrap_or(0) as u32;
                        let en = e.get("enable").and_then(Value::as_bool).unwrap_or(true);
                        (x, y, en)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// The full catalog: every model known to the original app.
#[derive(Debug, Clone, Deserialize)]
pub struct Catalog {
    /// Vendor id shared by every profile (asserted by tests).
    #[serde(default)]
    #[allow(dead_code)]
    pub vid: u64,
    pub profiles: Vec<DeviceProfile>,
}

impl Catalog {
    /// Load the embedded catalog (compiled into the binary).
    pub fn load() -> Result<Catalog> {
        let raw = include_str!("../data/catalog.json");
        let catalog: Catalog =
            serde_json::from_str(raw).context("parsing embedded device catalog")?;
        Ok(catalog)
    }

    /// Find the profile matching a VID:PID.
    pub fn find(&self, vid: u16, pid: u16) -> Option<&DeviceProfile> {
        self.profiles.iter().find(|p| p.matches(vid, pid))
    }

    /// Find a profile by exact model name.
    #[allow(dead_code)] // kept for the catalog API; used by scripts/tests.
    pub fn find_by_name(&self, name: &str) -> Option<&DeviceProfile> {
        self.profiles
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name))
    }

    /// Synthesize a profile for an unknown VID:PID (generic mode).
    pub fn generic(&self, vid: u16, pid: u16) -> DeviceProfile {
        DeviceProfile {
            name: format!("Rapoo device {:04x}:{:04x}", vid, pid),
            vid: vid as u64,
            pids: vec![pid as u64],
            wired_pids: vec![pid as u64],
            dongle_pids: vec![],
            config_version: None,
            default_config: Value::Null,
            capability: Value::Null,
        }
    }

    /// Resolve the profile for a VID:PID, falling back to generic mode.
    pub fn resolve(&self, vid: u16, pid: u16) -> DeviceProfile {
        self.find(vid, pid)
            .cloned()
            .unwrap_or_else(|| self.generic(vid, pid))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_loads_with_profiles() {
        let c = Catalog::load().unwrap();
        assert!(c.profiles.len() >= 70, "expected the full model list");
        assert_eq!(c.vid, 0x24AE);
    }

    #[test]
    fn finds_known_model() {
        let c = Catalog::load().unwrap();
        // 0x4402 belongs to exactly one profile; several other pids (e.g.
        // 0x4414) are shared by several models and resolve to the first.
        let p = c.find(0x24AE, 0x4402).expect("VT0PRO 4K wired pid");
        assert_eq!(p.name, "VT0PRO 4K");
        assert!(p.is_hsdm());
        assert!(p.has_dpi());
        assert!(p.report_rates().contains(&4000));
    }

    #[test]
    fn base_functions_have_names() {
        let c = Catalog::load().unwrap();
        let p = c.find(0x24AE, 0x4414).unwrap();
        let bf = p.base_functions();
        assert!(bf.iter().any(|(_, n)| n == "Left"));
        assert!(bf.iter().any(|(_, n)| n == "DPI+"));
    }

    #[test]
    fn unknown_pid_falls_back_to_generic() {
        let c = Catalog::load().unwrap();
        let p = c.resolve(0x24AE, 0x4433); // newer model, not in v1.6.29 catalog
        assert!(p.name.contains("4433"));
        assert!(p.pids.contains(&0x4433));
    }

    /// G2 regression: the catalog JSON is camelCase; the multi-word fields
    /// must populate instead of silently defaulting.
    #[test]
    fn camel_case_keys_populate_all_fields() {
        let c = Catalog::load().unwrap();
        let p = c.find(0x24AE, 0x4402).expect("VT0PRO 4K wired pid");
        assert_eq!(p.config_version, Some(2), "configVersion must parse");
        assert!(p.is_wired_pid(0x4402), "wiredPids must parse");
        assert!(
            p.default_config.get("dpi").is_some(),
            "defaultConfig must parse"
        );
        // at least one model must describe dongle PIDs
        assert!(
            c.profiles.iter().any(|p| !p.dongle_pids.is_empty()),
            "some profile must carry donglePids"
        );
    }

    /// G14 support: per-model DPI slider limits parse from capability.
    #[test]
    fn dpi_range_parses() {
        let c = Catalog::load().unwrap();
        let p = c.find(0x24AE, 0x4402).unwrap();
        let (min, max) = p.dpi_range().expect("VT0PRO 4K has dpi limits");
        assert_eq!((min, max), (50, 26000));
        // an unknown model has no limits (generic mode)
        let g = c.generic(0x24AE, 0x4433);
        assert!(g.dpi_range().is_none());
    }

    #[test]
    fn keyboard_detection() {
        let c = Catalog::load().unwrap();
        let k = c.find(0x24AE, 0x4063).unwrap(); // V700-RGB
        assert!(k.is_keyboard());
        let m = c.find(0x24AE, 0x4414).unwrap(); // VT1PRO MAX HSDM
        assert!(!m.is_keyboard());
    }
}
