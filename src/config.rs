//! Persistent user configuration.
//!
//! Stored as JSON at `$XDG_CONFIG_HOME/rapoo/config.json` (mirroring the
//! original app's per-device saved configurations, keyed by VID:PID).

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::eeprom::Settings;

/// Per-device saved configuration.
///
/// (The old `profile` field was never written nor read — the port targets
/// profile 0's absolute addresses, documented in `eeprom.rs`; finding B9.)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DeviceConfig {
    /// Model name at save time (for display).
    #[serde(default)]
    pub name: String,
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
        Self::load_from(&path)
    }

    /// Load from an explicit path. A missing file yields the default
    /// config; a corrupt or unreadable file is an error so callers decide
    /// how to degrade (finding B4 — the old `exists()` pre-check was a
    /// redundant TOCTOU; the read itself now decides).
    pub fn load_from(path: &std::path::Path) -> Result<Config> {
        let raw = match fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Config::default());
            }
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let cfg: Config =
            serde_json::from_str(&raw).with_context(|| format!("parsing {}", path.display()))?;
        Ok(cfg)
    }

    /// Write the file, creating the directory if needed.
    pub fn save(&self) -> Result<()> {
        let path = Self::path().context("no config directory found")?;
        self.save_to(&path)
    }

    /// Write to an explicit path atomically: serialize to a temp file, flush
    /// it, then rename over the target. `rename` is atomic within one
    /// filesystem, and the `sync_all` before it means the renamed file
    /// already holds the data, so a crash or power loss mid-write can never
    /// corrupt or empty an existing config (finding A6). The temp name carries
    /// the PID so two concurrent `rapoo set` processes do not interleave into
    /// the same inode before their renames.
    pub fn save_to(&self, path: &std::path::Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        let raw = serde_json::to_string_pretty(self)?;
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        {
            let mut f =
                fs::File::create(&tmp).with_context(|| format!("writing {}", tmp.display()))?;
            f.write_all(raw.as_bytes())
                .with_context(|| format!("writing {}", tmp.display()))?;
            f.sync_all()
                .with_context(|| format!("flushing {}", tmp.display()))?;
        }
        fs::rename(&tmp, path).with_context(|| format!("installing {}", path.display()))?;
        // fsync the parent directory so the rename itself is durable. Best
        // effort: some filesystems reject directory fsync.
        if let Some(parent) = path.parent() {
            if let Ok(dir) = fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }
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

    /// Atomic save: content lands intact and the temp file is renamed away
    /// (no leftover, no partial write visible under the final name).
    #[test]
    fn save_to_writes_atomically() {
        let dir = std::env::temp_dir().join("rapoo-config-test");
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("config.json");
        let mut c = Config::default();
        c.device_mut(0x24AE, 0x4433).name = "atomic".into();
        c.save_to(&path).unwrap();
        let back: Config = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(back.devices["24ae:4433"].name, "atomic");
        // the temp file must be gone (renamed over the target)
        assert!(!path.with_extension("json.tmp").exists());
        // overwriting an existing config works too
        c.device_mut(0x24AE, 0x4433).name = "atomic2".into();
        c.save_to(&path).unwrap();
        let back: Config = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(back.devices["24ae:4433"].name, "atomic2");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A missing config file loads as the default (no error).
    #[test]
    fn load_from_missing_file_is_default() {
        let c = Config::load_from(std::path::Path::new("/nonexistent/rapoo/config.json")).unwrap();
        assert!(c.devices.is_empty());
    }

    /// Coverage gap 3: a corrupt config is an error (so `rapoo config-show`
    /// can exit non-zero), while a partial JSON falls back to the serde
    /// defaults — the path `cmd_set` and the GUI apply rely on.
    #[test]
    fn load_from_corrupt_and_partial_files() {
        let dir = std::env::temp_dir().join("rapoo-config-load-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");

        fs::write(&path, "{ not json at all").unwrap();
        assert!(Config::load_from(&path).is_err(), "corrupt JSON must fail");

        fs::write(
            &path,
            "{\"devices\":{\"24ae:4433\":{\"name\":\"partial\"}}}",
        )
        .unwrap();
        let c = Config::load_from(&path).unwrap();
        let d = c.devices.get("24ae:4433").expect("entry present");
        assert_eq!(d.name, "partial");
        // every missing field falls back to its serde default
        assert!(d.settings.dpi.iter().all(|&v| v == 0));
        assert_eq!(d.fw_version, None);

        fs::write(&path, "{}").unwrap();
        let c = Config::load_from(&path).unwrap();
        assert!(c.devices.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
