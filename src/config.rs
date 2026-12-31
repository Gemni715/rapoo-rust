//! Persistent user configuration.
//!
//! Stored as JSON at `$XDG_CONFIG_HOME/rapoo/config.json` (mirroring the
//! original app's per-device saved configurations, keyed by VID:PID).

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::eeprom::Settings;

/// Per-device saved configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DeviceConfig {
    /// Model name at save time (for display).
    #[serde(default)]
    pub name: String,
    /// Onboard profile index the settings belong to (0-based).
    #[serde(default)]
    pub profile: u32,
    /// Last saved settings snapshot.
    #[serde(default)]
    pub settings: Settings,
    /// Raw firmware version (0xA3 answer) at last save/flash — used to
    /// decide whether an update is needed.
    #[serde(default)]
    pub fw_version: Option<u32>,
}

/// The whole configuration file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub devices: BTreeMap<String, DeviceConfig>,
}

impl Config {
    /// Configuration file path (None when the platform dir is unknown).
    pub fn path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("rapoo").join("config.json"))
    }

    /// Load, or an empty default when the file does not exist yet.
    pub fn load() -> Result<Config> {
        let path = Self::path().context("no config directory found")?;
        if !path.exists() {
            return Ok(Config::default());
        }
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let cfg: Config = serde_json::from_str(&raw)
            .with_context(|| format!("parsing {}", path.display()))?;
        Ok(cfg)
    }

    /// Write the file, creating the directory if needed.
    pub fn save(&self) -> Result<()> {
        let path = Self::path().context("no config directory found")?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        let raw = serde_json::to_string_pretty(self)?;
        fs::write(&path, raw).with_context(|| format!("writing {}", path.display()))?;
        Ok(())
    }

    /// Key for a VID:PID pair.
    pub fn key(vid: u16, pid: u16) -> String {
        format!("{:04x}:{:04x}", vid, pid)
    }

    /// Get (or create) the entry for a device.
    pub fn device_mut(&mut self, vid: u16, pid: u16) -> &mut DeviceConfig {
        let k = Self::key(vid, pid);
        self.devices.entry(k).or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_format() {
        assert_eq!(Config::key(0x24AE, 0x4433), "24ae:4433");
    }

    #[test]
    fn config_round_trips_through_json() {
        let mut c = Config::default();
        c.device_mut(0x24AE, 0x4433).name = "test".into();
        c.device_mut(0x24AE, 0x4433).settings.dpi[0] = 800;
        let raw = serde_json::to_string(&c).unwrap();
        let back: Config = serde_json::from_str(&raw).unwrap();
        assert_eq!(back.devices["24ae:4433"].name, "test");
        assert_eq!(back.devices["24ae:4433"].settings.dpi[0], 800);
    }

    #[test]
    fn empty_config_has_no_devices() {
        let c = Config::default();
        assert!(c.devices.is_empty());
    }
}