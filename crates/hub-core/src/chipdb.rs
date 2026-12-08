//! USB-UART chip family table (spec §5.1).

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ChipFamily {
    Ftdi,
    Cp210x,
    Ch34x,
    Pl2303,
    CdcAcm,
}

impl ChipFamily {
    pub fn label(self) -> &'static str {
        match self {
            ChipFamily::Ftdi => "FTDI",
            ChipFamily::Cp210x => "CP210x",
            ChipFamily::Ch34x => "CH340/CH9102",
            ChipFamily::Pl2303 => "PL2303",
            ChipFamily::CdcAcm => "CDC-ACM",
        }
    }

    /// Whether chips of this family usually carry a unique serial number (affects the §5.2 binding
    /// suggestion).
    pub fn usually_has_serial(self) -> bool {
        !matches!(self, ChipFamily::Ch34x)
    }
}

/// Chip family from VID:PID; `driver` is the driver name the OS reports (Linux `cdc_acm`, Windows
/// `usbser`),
/// used to recognize CDC-ACM devices that have no fixed VID.
pub fn identify(vid: u16, pid: u16, driver: Option<&str>) -> Option<ChipFamily> {
    let by_id = match vid {
        0x0403 => Some(ChipFamily::Ftdi),
        0x10C4 if matches!(pid, 0xEA60 | 0xEA61 | 0xEA63 | 0xEA70 | 0xEA71 | 0xEA7A | 0xEA7B) => {
            Some(ChipFamily::Cp210x)
        }
        0x1A86
            if matches!(
                pid,
                0x7522 | 0x7523 | 0x5523 | 0x55D2 | 0x55D3 | 0x55D4 | 0x55D5 | 0x55D8
            ) =>
        {
            Some(ChipFamily::Ch34x)
        }
        0x067B => Some(ChipFamily::Pl2303),
        _ => None,
    };
    by_id.or_else(|| {
        let d = driver?.to_ascii_lowercase();
        (d == "cdc_acm" || d == "usbser" || d.contains("usbser.sys") || d == "appleusbacm")
            .then_some(ChipFamily::CdcAcm)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_family_is_recognized() {
        assert_eq!(identify(0x0403, 0x6001, None), Some(ChipFamily::Ftdi));
        assert_eq!(identify(0x0403, 0x6011, None), Some(ChipFamily::Ftdi)); // FT4232
        assert_eq!(identify(0x10C4, 0xEA60, None), Some(ChipFamily::Cp210x));
        assert_eq!(identify(0x1A86, 0x7523, None), Some(ChipFamily::Ch34x));
        assert_eq!(identify(0x1A86, 0x55D4, None), Some(ChipFamily::Ch34x)); // CH9102
        assert_eq!(identify(0x067B, 0x2303, None), Some(ChipFamily::Pl2303));
        assert_eq!(identify(0x067B, 0x23A3, None), Some(ChipFamily::Pl2303)); // PL2303GC
        assert_eq!(identify(0x2E8A, 0x000A, Some("cdc_acm")), Some(ChipFamily::CdcAcm));
        assert_eq!(identify(0x2E8A, 0x000A, Some("usbser")), Some(ChipFamily::CdcAcm));
        assert_eq!(identify(0x1234, 0x5678, None), None);
        // Silicon Labs devices that are not UARTs must not be taken for CP210x
        assert_eq!(identify(0x10C4, 0x8846, None), None);
    }

    #[test]
    fn ch340_usually_lacks_serial() {
        assert!(!ChipFamily::Ch34x.usually_has_serial());
        assert!(ChipFamily::Ftdi.usually_has_serial());
    }
}
