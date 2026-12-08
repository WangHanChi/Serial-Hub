//! Board identity → physical port (spec §5.2).

use crate::config::{HexU16, Identity};
use crate::enumerate::PortInfo;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    #[error("no port matches {0}")]
    NotFound(String),
    #[error("several ports match {identity}: {candidates:?}; bind by USB location instead")]
    Ambiguous { identity: String, candidates: Vec<String> },
}

fn usb_matches(p: &PortInfo, vid: HexU16, pid: HexU16, interface: Option<u8>) -> bool {
    p.vid == Some(vid.0)
        && p.pid == Some(pid.0)
        && match interface {
            Some(i) => p.interface == Some(i),
            None => true,
        }
}

/// Finds the port name that currently matches the identity.
pub fn resolve(identity: &Identity, ports: &[PortInfo]) -> Result<String, ResolveError> {
    let candidates: Vec<&PortInfo> = match identity {
        Identity::UsbSerial { vid, pid, serial, interface } => ports
            .iter()
            .filter(|p| {
                usb_matches(p, *vid, *pid, *interface) && p.serial.as_deref() == Some(serial)
            })
            .collect(),
        Identity::UsbLocation { vid, pid, location, interface } => ports
            .iter()
            .filter(|p| {
                usb_matches(p, *vid, *pid, *interface) && p.location.as_deref() == Some(location)
            })
            .collect(),
        Identity::PortName { port } => {
            if let Some(p) = ports.iter().find(|p| p.name.eq_ignore_ascii_case(port)) {
                return Ok(p.name.clone());
            }
            // A path that exists but is not enumerated (pty, socat symlink, /dev/ttyS*) also counts.
            if !cfg!(windows) && !port.is_empty() && std::path::Path::new(port).exists() {
                return Ok(port.clone());
            }
            return Err(ResolveError::NotFound(identity.to_string()));
        }
    };
    match candidates.as_slice() {
        [one] => Ok(one.name.clone()),
        [] => Err(ResolveError::NotFound(identity.to_string())),
        many => Err(ResolveError::Ambiguous {
            identity: identity.to_string(),
            candidates: many.iter().map(|p| p.name.clone()).collect(),
        }),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub identity: Identity,
    /// Something the user must be told, such as "keep using the same USB socket".
    pub warning: Option<String>,
}

pub const FIXED_PORT_WARNING: &str = "This port has no usable unique serial number, so it is bound by USB location: keep it in the same USB socket (including hub ports) and bind it again if it moves.";

/// When adding a board, suggests a binding in the priority order of §5.2.
pub fn suggest(port: &PortInfo, all: &[PortInfo]) -> Suggestion {
    let (Some(vid), Some(pid)) = (port.vid, port.pid) else {
        return Suggestion {
            identity: Identity::PortName { port: port.name.clone() },
            warning: None,
        };
    };
    let (vid, pid) = (HexU16(vid), HexU16(pid));
    if let Some(serial) = &port.serial {
        let same = all
            .iter()
            .filter(|p| {
                p.vid == Some(vid.0)
                    && p.pid == Some(pid.0)
                    && p.serial.as_deref() == Some(serial)
                    && p.interface == port.interface
            })
            .count();
        if same <= 1 {
            return Suggestion {
                identity: Identity::UsbSerial {
                    vid,
                    pid,
                    serial: serial.clone(),
                    interface: port.interface,
                },
                warning: None,
            };
        }
    }
    if let Some(location) = &port.location {
        let why =
            if port.serial.is_some() { "Duplicate serial number" } else { "No serial number" };
        return Suggestion {
            identity: Identity::UsbLocation {
                vid,
                pid,
                location: location.clone(),
                interface: port.interface,
            },
            warning: Some(format!("{why}. {FIXED_PORT_WARNING}")),
        };
    }
    Suggestion {
        identity: Identity::PortName { port: port.name.clone() },
        warning: Some(
            "No serial number and no USB location, so it can only be bound by port name; bind it again if the port name changes.".into(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::enumerate::PortKind;

    fn usb(
        name: &str,
        vid: u16,
        pid: u16,
        serial: Option<&str>,
        iface: Option<u8>,
        loc: &str,
    ) -> PortInfo {
        PortInfo {
            name: name.into(),
            kind: Some(PortKind::Usb),
            vid: Some(vid),
            pid: Some(pid),
            serial: serial.map(String::from),
            interface: iface,
            location: Some(loc.into()),
            ..Default::default()
        }
    }

    #[test]
    fn unique_serial_survives_changing_usb_hole() {
        let before = vec![usb("COM5", 0x0403, 0x6001, Some("A10KXYZ1"), Some(0), "1-2")];
        let s = suggest(&before[0], &before);
        assert!(s.warning.is_none());
        assert!(matches!(s.identity, Identity::UsbSerial { .. }));
        // Moved to another USB socket, and the COM number changed too
        let after = vec![
            usb("COM3", 0x1A86, 0x7523, None, Some(0), "1-1"),
            usb("COM9", 0x0403, 0x6001, Some("A10KXYZ1"), Some(0), "1-4.2"),
        ];
        assert_eq!(resolve(&s.identity, &after).unwrap(), "COM9");
    }

    #[test]
    fn duplicate_serial_suggests_location_with_warning() {
        let ports = vec![
            usb("COM5", 0x10C4, 0xEA60, Some("0001"), Some(0), "1-2"),
            usb("COM6", 0x10C4, 0xEA60, Some("0001"), Some(0), "1-3"),
        ];
        let s = suggest(&ports[1], &ports);
        assert_eq!(
            s.identity,
            Identity::UsbLocation {
                vid: HexU16(0x10C4),
                pid: HexU16(0xEA60),
                location: "1-3".into(),
                interface: Some(0)
            }
        );
        let w = s.warning.unwrap();
        assert!(w.contains("Duplicate serial number") && w.contains("same USB socket"), "{w}");
        assert_eq!(resolve(&s.identity, &ports).unwrap(), "COM6");
    }

    #[test]
    fn ch340_without_serial_uses_location() {
        let ports = vec![usb("/dev/ttyUSB0", 0x1A86, 0x7523, None, Some(0), "3-1.4")];
        let s = suggest(&ports[0], &ports);
        assert!(matches!(s.identity, Identity::UsbLocation { .. }));
        assert!(s.warning.unwrap().contains("No serial number"));
    }

    #[test]
    fn ft4232_channels_are_told_apart_by_interface() {
        let ports: Vec<PortInfo> = (0..4)
            .map(|i| {
                usb(&format!("/dev/ttyUSB{i}"), 0x0403, 0x6011, Some("FT4XYZ"), Some(i), "1-1")
            })
            .collect();
        for (i, p) in ports.iter().enumerate() {
            let s = suggest(p, &ports);
            assert!(s.warning.is_none(), "channel {i}: {:?}", s.warning);
            assert_eq!(resolve(&s.identity, &ports).unwrap(), format!("/dev/ttyUSB{i}"));
        }
    }

    /// Real hardware: 8086 Consultancy PicoUART6, six CDC-ACM channels sharing serial FA638,
    /// interfaces 0x00, 0x02…0x0A.
    #[test]
    fn picouart6_six_channels_share_serial() {
        let ports: Vec<PortInfo> = (0..6u8)
            .map(|i| {
                usb(&format!("/dev/ttyACM{i}"), 0x3171, 0x0060, Some("FA638"), Some(i * 2), "1-3")
            })
            .collect();
        for (i, p) in ports.iter().enumerate() {
            let s = suggest(p, &ports);
            assert!(s.warning.is_none());
            assert_eq!(resolve(&s.identity, &ports).unwrap(), format!("/dev/ttyACM{i}"));
        }
        let last = suggest(&ports[5], &ports).identity.to_string();
        assert!(last.ends_with("if0a"), "interface numbers are hex, as in Linux by-id: {last}");
    }

    #[test]
    fn port_name_binding() {
        let ports =
            vec![PortInfo { name: "COM1".into(), kind: Some(PortKind::Pci), ..Default::default() }];
        let s = suggest(&ports[0], &ports);
        assert_eq!(s.identity, Identity::PortName { port: "COM1".into() });
        assert_eq!(resolve(&Identity::PortName { port: "com1".into() }, &ports).unwrap(), "COM1");
    }

    #[cfg(unix)]
    #[test]
    fn port_name_accepts_existing_path_and_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("real");
        std::fs::write(&target, b"").unwrap();
        let link = dir.path().join("ttyBOARD-A");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let id = Identity::PortName { port: link.to_string_lossy().into() };
        assert_eq!(resolve(&id, &[]).unwrap(), link.to_string_lossy());
        std::fs::remove_file(&target).unwrap();
        assert!(matches!(resolve(&id, &[]), Err(ResolveError::NotFound(_))));
    }

    #[test]
    fn not_found_and_ambiguous_are_explained() {
        let id = Identity::UsbSerial {
            vid: HexU16(0x0403),
            pid: HexU16(0x6001),
            serial: "X".into(),
            interface: None,
        };
        let e = resolve(&id, &[]).unwrap_err();
        assert!(e.to_string().contains("no port matches"));
        let ports = vec![
            usb("COM1", 0x0403, 0x6001, Some("X"), Some(0), "1-1"),
            usb("COM2", 0x0403, 0x6001, Some("X"), Some(1), "1-1"),
        ];
        match resolve(&id, &ports) {
            Err(ResolveError::Ambiguous { candidates, .. }) => {
                assert_eq!(candidates, ["COM1", "COM2"])
            }
            other => panic!("{other:?}"),
        }
    }
}
