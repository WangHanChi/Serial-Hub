//! Serial port enumeration (spec §5.1).
//!
//! Only reads what the OS provides and **never opens a port**: some USB-UARTs toggle DTR/RTS on
//! open, which resets the board.

use serde::Serialize;

use crate::chipdb::{self, ChipFamily};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum PortKind {
    Usb,
    Pci,
    Bluetooth,
    Other,
}

impl PortKind {
    pub fn label(self) -> &'static str {
        match self {
            PortKind::Usb => "USB",
            PortKind::Pci => "PCI",
            PortKind::Bluetooth => "Bluetooth",
            PortKind::Other => "Other",
        }
    }
}

/// Permission state of a Linux device file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum PortAccess {
    ReadWrite,
    /// No read/write permission; `group` is the device file's group (usually `dialout`).
    Denied {
        group: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct PortInfo {
    /// `COM5`, `/dev/ttyUSB0`, `/dev/cu.usbserial-A10K`
    pub name: String,
    pub kind: Option<PortKind>,
    #[serde(serialize_with = "hex_opt")]
    pub vid: Option<u16>,
    #[serde(serialize_with = "hex_opt")]
    pub pid: Option<u16>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub serial: Option<String>,
    /// USB interface number (tells the channels of multi-channel chips such as the FT4232 apart).
    pub interface: Option<u8>,
    /// Physical USB location, such as `1-2.3`.
    pub location: Option<String>,
    pub chip: Option<ChipFamily>,
    /// Windows friendly name, such as `USB-SERIAL CH340 (COM5)`.
    pub friendly_name: Option<String>,
    /// Driver: "vendor version" on Windows, the kernel driver name on Linux.
    pub driver: Option<String>,
    /// Windows location path, such as `PCIROOT(0)#PCI(1400)#USBROOT(0)#USB(2)#USB(3)`.
    pub location_path: Option<String>,
    pub by_id: Option<String>,
    pub by_path: Option<String>,
    pub access: Option<PortAccess>,
}

/// In JSON, VID/PID are four-digit hex strings (`"067b"`), as in the configuration file.
fn hex_opt<S: serde::Serializer>(v: &Option<u16>, s: S) -> Result<S::Ok, S::Error> {
    match v {
        Some(n) => s.serialize_str(&format!("{n:04x}")),
        None => s.serialize_none(),
    }
}

impl PortInfo {
    pub fn vid_pid(&self) -> Option<String> {
        Some(format!("{:04X}:{:04X}", self.vid?, self.pid?))
    }

    pub fn is_usb(&self) -> bool {
        self.kind == Some(PortKind::Usb)
    }

    /// A one-line description for people.
    pub fn summary(&self) -> String {
        let mut s = self.name.clone();
        if let Some(fn_) = &self.friendly_name {
            s.push_str(&format!(" — {fn_}"));
        } else if let Some(p) = &self.product {
            s.push_str(&format!(" — {p}"));
        }
        if let Some(vp) = self.vid_pid() {
            s.push_str(&format!(" [{vp}]"));
        }
        s
    }
}

/// Lists all current serial ports. On failure, returns an empty list and logs a warning (a
/// failed enumeration must not stop the program).
pub fn list_ports() -> Vec<PortInfo> {
    let raw = match serialport::available_ports() {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("failed to enumerate serial ports: {e}");
            Vec::new()
        }
    };
    let mut ports: Vec<PortInfo> = raw.into_iter().filter_map(from_serialport).collect();
    ports.retain(|p| !platform::is_phantom(&p.name));
    platform::augment(&mut ports);
    for p in &mut ports {
        if let (Some(v), Some(pid)) = (p.vid, p.pid) {
            p.chip = chipdb::identify(v, pid, p.driver.as_deref());
        }
    }
    ports.sort_by_key(|p| natural_key(&p.name));
    ports
}

fn from_serialport(p: serialport::SerialPortInfo) -> Option<PortInfo> {
    // On macOS only /dev/cu.* is listed, not tty.* (spec §5.1).
    if cfg!(target_os = "macos") && p.port_name.starts_with("/dev/tty.") {
        return None;
    }
    let mut info = PortInfo { name: p.port_name, ..Default::default() };
    match p.port_type {
        serialport::SerialPortType::UsbPort(u) => {
            info.kind = Some(PortKind::Usb);
            info.vid = Some(u.vid);
            info.pid = Some(u.pid);
            info.serial = u.serial_number.filter(|s| !s.trim().is_empty());
            info.manufacturer = u.manufacturer;
            info.product = u.product;
            info.interface = u.interface;
            info.location = u.location.map(|l| format_location(l.bus_id(), l.port_chain()));
        }
        serialport::SerialPortType::PciPort => info.kind = Some(PortKind::Pci),
        serialport::SerialPortType::BluetoothPort => info.kind = Some(PortKind::Bluetooth),
        serialport::SerialPortType::Unknown => info.kind = Some(PortKind::Other),
    }
    Some(info)
}

/// `bus 1, chain [2, 3]` → `1-2.3` (as Linux sysfs writes it).
pub fn format_location(bus: &str, chain: &[u8]) -> String {
    let chain: Vec<String> = chain.iter().map(|n| n.to_string()).collect();
    if chain.is_empty() { bus.to_string() } else { format!("{bus}-{}", chain.join(".")) }
}

/// Sorts COM2 before COM10.
fn natural_key(s: &str) -> (String, u64) {
    let digits: String = s.chars().rev().take_while(|c| c.is_ascii_digit()).collect();
    let n: u64 = digits.chars().rev().collect::<String>().parse().unwrap_or(0);
    (s[..s.len() - digits.len()].to_string(), n)
}

#[cfg(target_os = "linux")]
mod platform {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    use super::{PortAccess, PortInfo};

    /// The 8250 driver creates many `ttyS*` up front; those without hardware have `type` 0
    /// (PORT_UNKNOWN) and are not listed.
    pub fn is_phantom(name: &str) -> bool {
        let Some(base) = Path::new(name).file_name().map(|b| b.to_string_lossy().to_string())
        else {
            return false;
        };
        if !base.starts_with("ttyS") {
            return false;
        }
        std::fs::read_to_string(format!("/sys/class/tty/{base}/type"))
            .map(|t| t.trim() == "0")
            .unwrap_or(false)
    }

    pub fn augment(ports: &mut [PortInfo]) {
        let by_id = read_links("/dev/serial/by-id");
        let by_path = read_links("/dev/serial/by-path");
        for p in ports {
            let dev = canonical(Path::new(&p.name));
            p.by_id = by_id.get(&dev).cloned();
            p.by_path = by_path.get(&dev).cloned();
            p.driver = kernel_driver(&p.name);
            p.access = Some(access_of(&p.name));
        }
    }

    fn canonical(p: &Path) -> PathBuf {
        p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
    }

    /// Symlink directory → {real device path: link path}. With several links to one device, the
    /// shortest wins.
    fn read_links(dir: &str) -> HashMap<PathBuf, String> {
        let mut out: HashMap<PathBuf, String> = HashMap::new();
        let Ok(rd) = std::fs::read_dir(dir) else { return out };
        for e in rd.flatten() {
            let link = e.path();
            let target = canonical(&link);
            let s = link.to_string_lossy().to_string();
            out.entry(target)
                .and_modify(|cur| {
                    if s.len() < cur.len() {
                        *cur = s.clone();
                    }
                })
                .or_insert(s);
        }
        out
    }

    /// `/sys/class/tty/ttyUSB0/device/driver` → `pl2303`.
    fn kernel_driver(name: &str) -> Option<String> {
        let base = Path::new(name).file_name()?.to_string_lossy().to_string();
        let link = std::fs::read_link(format!("/sys/class/tty/{base}/device/driver")).ok()?;
        Some(link.file_name()?.to_string_lossy().to_string())
    }

    pub fn access_of(name: &str) -> PortAccess {
        use std::ffi::CString;
        use std::os::unix::fs::MetadataExt;
        let Ok(c) = CString::new(name) else { return PortAccess::Denied { group: None } };
        // SAFETY: c is a valid NUL-terminated string.
        let ok = unsafe { libc::access(c.as_ptr(), libc::R_OK | libc::W_OK) } == 0;
        if ok {
            return PortAccess::ReadWrite;
        }
        let group = std::fs::metadata(name).ok().and_then(|m| group_name(m.gid()));
        PortAccess::Denied { group }
    }

    fn group_name(gid: u32) -> Option<String> {
        let text = std::fs::read_to_string("/etc/group").ok()?;
        text.lines().find_map(|l| {
            let mut it = l.split(':');
            let name = it.next()?;
            let _pw = it.next()?;
            let id: u32 = it.next()?.parse().ok()?;
            (id == gid).then(|| name.to_string())
        })
    }
}

#[cfg(windows)]
mod platform {
    //! Adds the friendly name, driver vendor and version, and location path from SetupAPI.
    use std::collections::HashMap;
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
    use windows_sys::Win32::Devices::Properties::{
        DEVPKEY_Device_DriverProvider, DEVPKEY_Device_DriverVersion,
    };
    use windows_sys::Win32::System::Registry::{KEY_READ, RegCloseKey, RegQueryValueExW};

    use super::PortInfo;

    pub fn is_phantom(_name: &str) -> bool {
        false
    }

    #[derive(Default)]
    struct Extra {
        friendly: Option<String>,
        driver: Option<String>,
        location_path: Option<String>,
    }

    pub fn augment(ports: &mut [PortInfo]) {
        let extra = query();
        for p in ports {
            if let Some(e) = extra.get(&p.name.to_ascii_uppercase()) {
                p.friendly_name = e.friendly.clone();
                p.driver = e.driver.clone();
                p.location_path = e.location_path.clone();
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Converts a UTF-16 buffer (possibly REG_MULTI_SZ) to a string, taking the first part.
    fn from_wide(buf: &[u8]) -> Option<String> {
        let u16s: Vec<u16> =
            buf.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        let end = u16s.iter().position(|&c| c == 0).unwrap_or(u16s.len());
        let s = String::from_utf16_lossy(&u16s[..end]);
        (!s.is_empty()).then_some(s)
    }

    fn query() -> HashMap<String, Extra> {
        let mut out = HashMap::new();
        // SAFETY: used as documented for SetupAPI; every buffer size comes from the API and the device
        // info set is freed at the end.
        unsafe {
            let set = SetupDiGetClassDevsW(&GUID_DEVCLASS_PORTS, null(), null_mut(), DIGCF_PRESENT);
            if set == -1 {
                return out;
            }
            let mut i = 0;
            loop {
                let mut data: SP_DEVINFO_DATA = std::mem::zeroed();
                data.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
                if SetupDiEnumDeviceInfo(set, i, &mut data) == 0 {
                    break;
                }
                i += 1;
                let Some(port) = port_name(set, &data) else { continue };
                let provider = dev_prop(set, &data, &DEVPKEY_Device_DriverProvider);
                let version = dev_prop(set, &data, &DEVPKEY_Device_DriverVersion);
                let driver = match (provider, version) {
                    (Some(p), Some(v)) => Some(format!("{p} {v}")),
                    (p, v) => p.or(v),
                };
                out.insert(
                    port.to_ascii_uppercase(),
                    Extra {
                        friendly: reg_prop(set, &data, SPDRP_FRIENDLYNAME),
                        driver,
                        location_path: reg_prop(set, &data, SPDRP_LOCATION_PATHS),
                    },
                );
            }
            SetupDiDestroyDeviceInfoList(set);
        }
        out
    }

    unsafe fn port_name(set: HDEVINFO, data: &SP_DEVINFO_DATA) -> Option<String> {
        unsafe {
            let key = SetupDiOpenDevRegKey(set, data, DICS_FLAG_GLOBAL, 0, DIREG_DEV, KEY_READ);
            if key.is_null() || key as isize == -1 {
                return None;
            }
            let name = wide("PortName");
            let mut buf = [0u8; 256];
            let mut len = buf.len() as u32;
            let rc = RegQueryValueExW(
                key,
                name.as_ptr(),
                null(),
                null_mut(),
                buf.as_mut_ptr(),
                &mut len,
            );
            RegCloseKey(key);
            if rc != 0 {
                return None;
            }
            from_wide(&buf[..len as usize])
        }
    }

    unsafe fn reg_prop(set: HDEVINFO, data: &SP_DEVINFO_DATA, prop: u32) -> Option<String> {
        unsafe {
            let mut buf = vec![0u8; 1024];
            let mut need = 0u32;
            let ok = SetupDiGetDeviceRegistryPropertyW(
                set,
                data,
                prop,
                null_mut(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut need,
            );
            if ok == 0 {
                return None;
            }
            from_wide(&buf[..(need as usize).min(buf.len())])
        }
    }

    unsafe fn dev_prop(
        set: HDEVINFO,
        data: &SP_DEVINFO_DATA,
        key: &windows_sys::Win32::Foundation::DEVPROPKEY,
    ) -> Option<String> {
        unsafe {
            let mut buf = vec![0u8; 512];
            let mut need = 0u32;
            let mut ty = 0u32;
            let ok = SetupDiGetDevicePropertyW(
                set,
                data,
                key,
                &mut ty,
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut need,
                0,
            );
            if ok == 0 {
                return None;
            }
            from_wide(&buf[..(need as usize).min(buf.len())])
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod platform {
    pub fn is_phantom(_name: &str) -> bool {
        false
    }
    pub fn augment(_ports: &mut [super::PortInfo]) {}
}

#[cfg(target_os = "linux")]
pub use platform::access_of;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_format_matches_sysfs() {
        assert_eq!(format_location("1", &[2, 3]), "1-2.3");
        assert_eq!(format_location("3", &[4]), "3-4");
        assert_eq!(format_location("1", &[]), "1");
    }

    #[test]
    fn json_uses_hex_ids() {
        let p = PortInfo {
            name: "x".into(),
            vid: Some(0x067B),
            pid: Some(0x23A3),
            ..Default::default()
        };
        let j = serde_json::to_value(&p).unwrap();
        assert_eq!(j["vid"], "067b");
        assert_eq!(j["pid"], "23a3");
    }

    #[test]
    fn natural_sort() {
        let mut v = ["COM10", "COM2", "COM1"].map(String::from).to_vec();
        v.sort_by_key(|s| natural_key(s));
        assert_eq!(v, ["COM1", "COM2", "COM10"]);
    }

    /// Enumeration must not open ports: with a pty held open exclusively by someone else,
    /// enumeration still succeeds and does not disturb it.
    #[cfg(unix)]
    #[test]
    fn enumeration_does_not_open_ports() {
        let (_master, slave) = serialport::TTYPort::pair().unwrap();
        assert!(slave.exclusive());
        let before = std::time::Instant::now();
        let _ = list_ports();
        assert!(before.elapsed() < std::time::Duration::from_secs(5));
        // The slave is still exclusive; nobody touched it
        assert!(slave.exclusive());
    }
}
