//! hidraw transport: enumeration of Rapoo nodes and low-level HID report
//! I/O (GET_REPORT / SET_REPORT via ioctl, interrupt reads via read()).
//!
//! This mirrors the proven approach of the reference Linux drivers: Rapoo
//! config interfaces expose no OUT endpoint, so the kernel routes hidraw
//! writes through a SET_REPORT control transfer, and device answers to
//! EEPROM commands come back through GET_REPORT(Input) — polled with the
//! HIDIOCGINPUT ioctl.

use std::fs;
use std::io;
use std::os::unix::io::RawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};

/// One hidraw node with its USB identity and report descriptor.
#[derive(Debug, Clone)]
pub struct HidrawNode {
    pub path: PathBuf,
    pub vid: u16,
    pub pid: u16,
    pub descriptor: Vec<u8>,
}

fn ioc(direction: u32, ty: u8, nr: u8, size: u32) -> libc::c_ulong {
    ((direction as u64) << 30) | ((size as u64) << 16) | ((ty as u64) << 8) | (nr as u64)
}

#[allow(dead_code)] // feature-report ioctl kept for API completeness.
fn hidiocgfeature(size: usize) -> libc::c_ulong {
    ioc(3, b'H', 0x07, size as u32)
}
fn hidiocginput(size: usize) -> libc::c_ulong {
    ioc(3, b'H', 0x0A, size as u32)
}
#[allow(dead_code)]
fn hidioscfeature(size: usize) -> libc::c_ulong {
    ioc(3, b'H', 0x06, size as u32)
}

/// Enumerate every hidraw node with a readable uevent, in numeric order
/// (hidraw2 before hidraw10), with VID/PID and the raw report descriptor.
pub fn enumerate() -> Result<Vec<HidrawNode>> {
    let base = Path::new("/sys/class/hidraw");
    let mut nodes: Vec<(u32, HidrawNode)> = vec![];
    let entries = fs::read_dir(base).context("reading /sys/class/hidraw")?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let rest = name.strip_prefix("hidraw").unwrap_or("");
        let Ok(num) = rest.parse::<u32>() else {
            continue;
        };
        let dev = base.join(&name).join("device");
        let uevent = fs::read_to_string(dev.join("uevent")).unwrap_or_default();
        let mut vid = 0u16;
        let mut pid = 0u16;
        for line in uevent.lines() {
            if let Some(v) = line.strip_prefix("HID_ID=") {
                // format: bus:vid:pid  e.g. 0003:24AE:4433
                let parts: Vec<&str> = v.split(':').collect();
                if parts.len() == 3 {
                    vid = u16::from_str_radix(parts[1], 16).unwrap_or(0);
                    pid = u16::from_str_radix(parts[2], 16).unwrap_or(0);
                }
            }
        }
        if vid == 0 {
            continue;
        }
        let descriptor = fs::read(dev.join("report_descriptor")).unwrap_or_default();
        nodes.push((
            num,
            HidrawNode {
                path: PathBuf::from(format!("/dev/{}", name)),
                vid,
                pid,
                descriptor,
            },
        ));
    }
    nodes.sort_by_key(|(n, _)| *n);
    Ok(nodes.into_iter().map(|(_, n)| n).collect())
}

/// True when the report descriptor declares a given report id anywhere
/// (the cheap `85 <rid>` item check used by the reference driver).
pub fn descriptor_has_report(node: &HidrawNode, rid: u8) -> bool {
    node.descriptor
        .windows(2)
        .any(|w| w[0] == 0x85 && w[1] == rid)
}

/// Per-report-id layout collected from a vendor report descriptor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportInfo {
    pub id: u8,
    pub in_bytes: usize,
    pub out_bytes: usize,
    pub feature_bytes: usize,
}

/// Rapoo vendor usage pages: 0xFF00 carries the config interface (0xBA/0xBB/
/// 0xBC), 0xFF0B the firmware interface (0x2A..0x2D).
pub const VENDOR_PAGE_CONFIG: u16 = 0xFF00;
pub const VENDOR_PAGE_FIRMWARE: u16 = 0xFF0B;

fn is_vendor_page(page: u16) -> bool {
    page == VENDOR_PAGE_CONFIG || page == VENDOR_PAGE_FIRMWARE
}

/// Walk a report descriptor and collect report layouts for the Rapoo vendor
/// usage pages (0xFF00 config, 0xFF0B firmware). Global items (report id/size/
/// count) persist across collections; Push/Pop are tracked as the HID spec
/// requires. A report id's accumulation is flushed when the usage page enters
/// or leaves a vendor page, or when a new report id starts.
pub fn parse_vendor_reports(descriptor: &[u8]) -> Vec<ReportInfo> {
    let mut out: Vec<ReportInfo> = vec![];
    let mut usage_page: u16 = 0;
    let mut rid: u8 = 0;
    let mut size: u32 = 0;
    let mut count: u32 = 0;
    let mut stack: Vec<(u8, u32, u32)> = vec![];
    let mut current: Option<ReportInfo> = None;

    let flush = |current: &mut Option<ReportInfo>, out: &mut Vec<ReportInfo>| {
        if let Some(mut info) = current.take() {
            // Main items accumulate *bits* (report size is in bits); convert
            // to whole bytes, rounding up for bit-level tail fields.
            info.in_bytes = info.in_bytes.div_ceil(8);
            info.out_bytes = info.out_bytes.div_ceil(8);
            info.feature_bytes = info.feature_bytes.div_ceil(8);
            if info.id != 0 && (info.in_bytes > 0 || info.out_bytes > 0 || info.feature_bytes > 0) {
                out.push(info);
            }
        }
    };

    let mut i = 0usize;
    while i < descriptor.len() {
        let b = descriptor[i];
        if b == 0xFE {
            // long item: 0xFE, data-size, long-tag, data
            if i + 1 >= descriptor.len() {
                break;
            }
            i += 3 + descriptor[i + 1] as usize;
            continue;
        }
        let tag = b & 0xFC;
        let blen_raw = b & 0x03;
        let blen = if blen_raw == 3 { 4 } else { blen_raw as usize };
        if i + 1 + blen > descriptor.len() {
            break;
        }
        let data = if blen == 0 {
            0u32
        } else {
            let mut v: u32 = 0;
            for k in (0..blen).rev() {
                v = (v << 8) | descriptor[i + 1 + k] as u32;
            }
            v
        };
        match tag {
            0x04 => {
                // usage page (global)
                let new_page = data as u16;
                if new_page != usage_page
                    && (is_vendor_page(usage_page) || is_vendor_page(new_page))
                {
                    // Entering or leaving a vendor section: close the report.
                    flush(&mut current, &mut out);
                    rid = 0;
                }
                usage_page = new_page;
            }
            0x84 => {
                // report id (global)
                if rid != 0 && data != rid as u32 && is_vendor_page(usage_page) {
                    flush(&mut current, &mut out);
                }
                rid = data as u8;
            }
            0x74 => size = data,                    // report size
            0x94 => count = data,                   // report count
            0xA4 => stack.push((rid, size, count)), // push
            0xB4 => {
                if let Some(p) = stack.pop() {
                    rid = p.0;
                    size = p.1;
                    count = p.2;
                }
            }
            0x80 | 0x90 | 0xB0 => {
                // main items: input / output / feature
                if is_vendor_page(usage_page) && rid != 0 {
                    let info = current.get_or_insert_with(|| ReportInfo {
                        id: rid,
                        ..Default::default()
                    });
                    match tag {
                        0x80 => info.in_bytes += (size as usize) * (count as usize),
                        0x90 => info.out_bytes += (size as usize) * (count as usize),
                        _ => info.feature_bytes += (size as usize) * (count as usize),
                    }
                }
            }
            _ => {}
        }
        i += 1 + blen;
    }
    flush(&mut current, &mut out);
    out
}

/// An open hidraw file description with report I/O helpers.
pub struct Hidraw {
    fd: RawFd,
    path: PathBuf,
}

/// Transport abstraction for the config interface, so the exchange engine
/// in `device.rs` can be exercised against scripted answers without
/// hardware (coverage gap 1). [`Hidraw`] is the production implementation.
pub trait Transport: Send {
    /// GET_REPORT(Input) for a numbered report, with the same report-id
    /// semantics as [`Hidraw::get_report_input`].
    fn get_report_input(&self, rid: u8, len: usize) -> io::Result<Vec<u8>>;
    /// Output report, as [`Hidraw::write_output`].
    fn write_output(&self, rid: u8, payload: &[u8]) -> io::Result<()>;
    /// Non-blocking read of a pushed report, as [`Hidraw::read_report`].
    fn read_report(&self, timeout: Duration) -> io::Result<Option<Vec<u8>>>;
    /// The underlying node path (diagnostics).
    fn path(&self) -> &Path;
}

impl Transport for Hidraw {
    fn get_report_input(&self, rid: u8, len: usize) -> io::Result<Vec<u8>> {
        Hidraw::get_report_input(self, rid, len)
    }
    fn write_output(&self, rid: u8, payload: &[u8]) -> io::Result<()> {
        Hidraw::write_output(self, rid, payload)
    }
    fn read_report(&self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        Hidraw::read_report(self, timeout)
    }
    fn path(&self) -> &Path {
        Hidraw::path(self)
    }
}

impl Hidraw {
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let fd = unsafe {
            libc::open(
                path.as_ref().to_string_lossy().as_ptr() as *const libc::c_char,
                libc::O_RDWR | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            fd,
            path: path.as_ref().to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn ioctl_buf(&self, req: libc::c_ulong, buf: &mut [u8]) -> io::Result<usize> {
        let ret = unsafe { libc::ioctl(self.fd, req, buf.as_mut_ptr() as *mut libc::c_void) };
        if ret < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(ret as usize)
        }
    }

    /// GET_REPORT(Input) for a numbered report. Returns the payload with the
    /// report-id prefix stripped when the kernel kept it (both layouts are
    /// observed in the wild; see the reference drivers).
    pub fn get_report_input(&self, rid: u8, len: usize) -> io::Result<Vec<u8>> {
        let mut buf = vec![0u8; len + 1];
        buf[0] = rid;
        let ret = self.ioctl_buf(hidiocginput(len + 1), &mut buf)?;
        buf.truncate(ret.max(1));
        if !buf.is_empty() && buf[0] == rid {
            buf.remove(0);
        }
        Ok(buf)
    }

    /// GET_REPORT(Feature).
    #[allow(dead_code)] // feature reports unused by the protocol; kept complete.
    pub fn get_report_feature(&self, rid: u8, len: usize) -> io::Result<Vec<u8>> {
        let mut buf = vec![0u8; len + 1];
        buf[0] = rid;
        let ret = self.ioctl_buf(hidiocgfeature(len + 1), &mut buf)?;
        buf.truncate(ret.max(1));
        if !buf.is_empty() && buf[0] == rid {
            buf.remove(0);
        }
        Ok(buf)
    }

    /// SET_REPORT(Feature).
    #[allow(dead_code)]
    pub fn set_report_feature(&self, rid: u8, data: &[u8]) -> io::Result<()> {
        let mut buf = Vec::with_capacity(data.len() + 1);
        buf.push(rid);
        buf.extend_from_slice(data);
        self.ioctl_buf(hidioscfeature(buf.len()), &mut buf)?;
        Ok(())
    }

    /// Send an output report: the kernel routes hidraw writes through a
    /// SET_REPORT control transfer when the device has no OUT endpoint.
    pub fn write_output(&self, rid: u8, payload: &[u8]) -> io::Result<()> {
        let mut buf = Vec::with_capacity(payload.len() + 1);
        buf.push(rid);
        buf.extend_from_slice(payload);
        let n = unsafe { libc::write(self.fd, buf.as_ptr() as *const libc::c_void, buf.len()) };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else if n as usize != buf.len() {
            // partial write: the kernel accepted fewer bytes than we sent
            Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "hidraw write was partial",
            ))
        } else {
            Ok(())
        }
    }

    /// Read an incoming (pushed) input report with a timeout.
    /// Returns None on timeout.
    pub fn read_report(&self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        let mut pfd = libc::pollfd {
            fd: self.fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = timeout.as_millis() as libc::c_int;
        let ret = unsafe { libc::poll(&mut pfd, 1, ms) };
        if ret <= 0 {
            return Ok(None);
        }
        let mut buf = vec![0u8; 64];
        let n = unsafe { libc::read(self.fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::WouldBlock {
                return Ok(None);
            }
            return Err(e);
        }
        buf.truncate(n as usize);
        Ok(Some(buf))
    }
}

impl Drop for Hidraw {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.fd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerates_nodes_without_panic() {
        let nodes = enumerate().unwrap();
        for n in &nodes {
            assert!(n.vid > 0);
        }
    }

    #[test]
    fn parses_descriptor_report_ids() {
        // Descriptor fragment in the shape of the live VT-series devices:
        // vendor page 0xFF00 usage 0x0E with report id 0xBA, 31 bytes in+out.
        let desc: Vec<u8> = vec![
            0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, // mouse collection
            0x85, 0x02, 0x75, 0x08, 0x95, 0x08, 0x81, 0x02, // some input
            0xC0, 0x06, 0x00, 0xFF, // usage page 0xFF00
            0x09, 0x0E, // usage 0x0E
            0xA1, 0x01, // collection application
            0x85, 0xBA, // report id 0xBA
            0x75, 0x08, // report size 8
            0x95, 0x1F, // report count 31
            0x09, 0x01, 0x81, 0x00, // usage, input
            0x09, 0x01, 0x91, 0x00, // usage, output
            0xC0, // end collection
            0x06, 0x0B, 0xFF, // usage page 0xFF0B (fw) -> flushes
            0x0A, 0x04, 0x01, 0xA1, 0x01, 0x85, 0x2A, 0x75, 0x08, 0x95, 0x3C, 0x09, 0x60, 0x81,
            0x02, 0xC0,
        ];
        let reports = parse_vendor_reports(&desc);
        let ba = reports.iter().find(|r| r.id == 0xBA).expect("0xBA present");
        assert_eq!(ba.in_bytes, 31);
        assert_eq!(ba.out_bytes, 31);
        let fw = reports.iter().find(|r| r.id == 0x2A).expect("0x2A present");
        assert_eq!(fw.in_bytes, 60);
    }

    #[test]
    fn descriptor_has_report_check() {
        let node = HidrawNode {
            path: PathBuf::from("/dev/hidrawX"),
            vid: 0x24AE,
            pid: 0x4433,
            descriptor: vec![0x85, 0xBA, 0x75, 0x08],
        };
        assert!(descriptor_has_report(&node, 0xBA));
        assert!(!descriptor_has_report(&node, 0xCC));
    }
}
