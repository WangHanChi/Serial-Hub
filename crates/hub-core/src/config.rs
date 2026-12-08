//! Configuration file (spec §10).
//!
//! The whole program has a single JSON configuration file in the user's config directory.
//! Changes made in the GUI are written back immediately; unknown fields are ignored when reading
//! and missing fields get their defaults.

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use parking_lot::Mutex;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub const CONFIG_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub log: LogConfig,
    pub ui: UiConfig,
    pub boards: Vec<BoardConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            log: LogConfig::default(),
            ui: UiConfig::default(),
            boards: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogConfig {
    /// `None` means the default location: `serial-hub-logs` in the user's Documents folder.
    /// May start with `~`.
    pub dir: Option<String>,
    pub max_file_mb: u64,
    /// 0 keeps logs forever.
    pub retention_days: u32,
    pub raw_bin: bool,
    pub log_user_tx: bool,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self { dir: None, max_file_mb: 100, retention_days: 30, raw_bin: true, log_user_tx: true }
    }
}

impl LogConfig {
    pub fn resolved_dir(&self) -> PathBuf {
        match &self.dir {
            Some(d) if !d.trim().is_empty() => expand_tilde(d),
            _ => default_log_dir(),
        }
    }
}

/// Settings that only affect the interface (the Settings window).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    /// What closing the window does on Linux (D3); `None` asks every time.
    pub linux_close_action: Option<CloseAction>,
    /// Terminal font size in points; `None` uses the default of 14.
    pub font_size: Option<f32>,
    /// Scale of the whole interface; `None` is 1.0.
    pub ui_scale: Option<f32>,
    /// Interface theme; `None` follows the system.
    pub theme: Option<ThemePref>,
    /// Terminal font (a system font family name); `None` uses the built-in monospace font.
    pub terminal_font: Option<String>,
    /// Terminal color scheme name; `None` uses the default dark scheme.
    pub color_scheme: Option<String>,
    /// Custom terminal background, such as `"#1e1e1e"`; overrides the scheme's background.
    pub background: Option<String>,
    /// Custom terminal text color; overrides the scheme's foreground.
    pub foreground: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePref {
    System,
    Dark,
    Light,
}

/// Parses `#rrggbb` (the `#` is optional).
pub fn parse_hex_color(s: &str) -> Option<[u8; 3]> {
    let t = s.trim().trim_start_matches('#');
    if t.len() != 6 || !t.is_ascii() {
        return None;
    }
    let v = |i: usize| u8::from_str_radix(&t[i..i + 2], 16).ok();
    Some([v(0)?, v(2)?, v(4)?])
}

pub fn format_hex_color(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseAction {
    Quit,
    Hide,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BoardConfig {
    pub name: String,
    pub identity: Identity,
    pub serial: SerialSettings,
    pub terminal: TerminalSettings,
    pub auto_open: bool,
}

impl Default for BoardConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            identity: Identity::PortName { port: String::new() },
            serial: SerialSettings::default(),
            terminal: TerminalSettings::default(),
            auto_open: true,
        }
    }
}

/// How a board is bound to a physical port (spec §5.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Identity {
    /// VID:PID + serial number + interface number.
    UsbSerial {
        vid: HexU16,
        pid: HexU16,
        serial: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interface: Option<u8>,
    },
    /// VID:PID + physical USB location.
    UsbLocation {
        vid: HexU16,
        pid: HexU16,
        location: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interface: Option<u8>,
    },
    /// Port name (non-USB ports, or a pty path in tests).
    PortName { port: String },
}

impl fmt::Display for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Identity::UsbSerial { vid, pid, serial, interface } => {
                write!(f, "USB {vid}:{pid} serial {serial}")?;
                if let Some(i) = interface {
                    write!(f, " if{i:02x}")?;
                }
                Ok(())
            }
            Identity::UsbLocation { vid, pid, location, interface } => {
                write!(f, "USB {vid}:{pid} location {location}")?;
                if let Some(i) = interface {
                    write!(f, " if{i:02x}")?;
                }
                Ok(())
            }
            Identity::PortName { port } if port.trim().is_empty() => {
                f.write_str("(no port selected)")
            }
            Identity::PortName { port } => write!(f, "{port}"),
        }
    }
}

/// A u16 stored in JSON as a four-digit hex string (such as `"0403"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HexU16(pub u16);

impl fmt::Display for HexU16 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04X}", self.0)
    }
}

impl Serialize for HexU16 {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&format!("{:04x}", self.0))
    }
}

impl<'de> Deserialize<'de> for HexU16 {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            S(String),
            N(u16),
        }
        match Raw::deserialize(d)? {
            Raw::N(n) => Ok(HexU16(n)),
            Raw::S(s) => {
                let t = s.trim().trim_start_matches("0x").trim_start_matches("0X");
                u16::from_str_radix(t, 16)
                    .map(HexU16)
                    .map_err(|_| serde::de::Error::custom(format!("not a valid hex ID: {s}")))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SerialSettings {
    pub baud: u32,
    pub data_bits: u8,
    pub parity: Parity,
    pub stop_bits: u8,
    pub flow: FlowControl,
}

impl Default for SerialSettings {
    fn default() -> Self {
        Self {
            baud: 115_200,
            data_bits: 8,
            parity: Parity::None,
            stop_bits: 1,
            flow: FlowControl::None,
        }
    }
}

impl SerialSettings {
    /// For example `115200 8N1`.
    pub fn short(&self) -> String {
        let p = match self.parity {
            Parity::None => 'N',
            Parity::Odd => 'O',
            Parity::Even => 'E',
        };
        let f = match self.flow {
            FlowControl::None => "",
            FlowControl::RtsCts => " RTS/CTS",
            FlowControl::XonXoff => " XON/XOFF",
        };
        format!("{} {}{}{}{}", self.baud, self.data_bits, p, self.stop_bits, f)
    }

    pub fn validate(&self) -> std::result::Result<(), String> {
        if !(300..=4_000_000).contains(&self.baud) {
            return Err(format!("baud {} out of range (300 to 4,000,000)", self.baud));
        }
        if !(5..=8).contains(&self.data_bits) {
            return Err(format!("invalid data bits {} (5 to 8)", self.data_bits));
        }
        if !(1..=2).contains(&self.stop_bits) {
            return Err(format!("invalid stop bits {} (1 or 2)", self.stop_bits));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Parity {
    None,
    Odd,
    Even,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowControl {
    None,
    RtsCts,
    XonXoff,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalSettings {
    pub enter: LineEnding,
    pub backspace: BackspaceKey,
    pub local_echo: bool,
    pub scrollback: usize,
    /// Delay between characters when sending a file (milliseconds).
    pub char_delay_ms: u32,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            enter: LineEnding::Cr,
            backspace: BackspaceKey::Del,
            local_echo: false,
            scrollback: 10_000,
            char_delay_ms: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineEnding {
    Cr,
    Lf,
    Crlf,
}

impl LineEnding {
    pub fn bytes(self) -> &'static [u8] {
        match self {
            LineEnding::Cr => b"\r",
            LineEnding::Lf => b"\n",
            LineEnding::Crlf => b"\r\n",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackspaceKey {
    /// 0x7F
    Del,
    /// 0x08
    Bs,
}

impl BackspaceKey {
    pub fn byte(self) -> u8 {
        match self {
            BackspaceKey::Del => 0x7F,
            BackspaceKey::Bs => 0x08,
        }
    }
}

// ---------------------------------------------------------------------------
// Paths

/// Default configuration path: `%APPDATA%\serial-hub\config.json` on Windows,
/// `~/.config/serial-hub/config.json` on Linux, and
/// `~/Library/Application Support/serial-hub/config.json` on macOS.
pub fn default_config_path() -> PathBuf {
    directories::BaseDirs::new()
        .map(|b| b.config_dir().join("serial-hub").join("config.json"))
        .unwrap_or_else(|| PathBuf::from("serial-hub-config.json"))
}

/// Directory for the program's own data (diagnostic log, single-instance lock).
///
/// The `SERIAL_HUB_DATA_DIR` environment variable overrides it: automated tests use it so they
/// write nothing into the user's folders and do not interfere with a serial-hub the user is
/// running.
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("SERIAL_HUB_DATA_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    directories::BaseDirs::new()
        .map(|b| b.data_local_dir().join("serial-hub"))
        .unwrap_or_else(|| PathBuf::from("serial-hub-data"))
}

pub fn default_log_dir() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|u| u.document_dir().map(|d| d.join("serial-hub-logs")))
        .or_else(|| directories::BaseDirs::new().map(|b| b.home_dir().join("serial-hub-logs")))
        .unwrap_or_else(|| PathBuf::from("serial-hub-logs"))
}

pub fn expand_tilde(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\"))
        && let Some(b) = directories::BaseDirs::new()
    {
        return b.home_dir().join(rest);
    }
    if p == "~"
        && let Some(b) = directories::BaseDirs::new()
    {
        return b.home_dir().to_path_buf();
    }
    PathBuf::from(p)
}

// ---------------------------------------------------------------------------
// Reading and writing

impl Config {
    pub fn from_json(s: &str) -> Result<Self> {
        let cfg: Config =
            serde_json::from_str(s).context("the configuration file is not valid JSON")?;
        Ok(cfg)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("Config always serializes")
    }

    /// Checks the configuration for consistency and returns every problem (empty if none).
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut names = std::collections::HashSet::new();
        for b in &self.boards {
            if b.name.trim().is_empty() {
                out.push("a board has no name".into());
            } else if !names.insert(b.name.as_str()) {
                out.push(format!("duplicate board name: {}", b.name));
            }
            if let Err(e) = b.serial.validate() {
                out.push(format!("{}: {e}", b.name));
            }
        }
        out
    }
}

/// Holds the configuration path and current contents; every change goes through here and is
/// written back to the file immediately.
pub struct ConfigStore {
    path: PathBuf,
    current: Mutex<Config>,
}

impl ConfigStore {
    /// Reads the configuration file, creating a default one if it does not exist.
    pub fn load_or_create(path: &Path) -> Result<Self> {
        let cfg = if path.exists() {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("failed to read configuration file {}", path.display()))?;
            Config::from_json(&text)
                .with_context(|| format!("configuration file {}", path.display()))?
        } else {
            let cfg = Config::default();
            write_atomic(path, cfg.to_json().as_bytes())?;
            cfg
        };
        Ok(Self { path: path.to_path_buf(), current: Mutex::new(cfg) })
    }

    /// In memory only, never written to a file (for tests).
    pub fn in_memory(cfg: Config) -> Self {
        Self { path: PathBuf::new(), current: Mutex::new(cfg) }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get(&self) -> Config {
        self.current.lock().clone()
    }

    /// Changes the configuration and writes it back to the file.
    pub fn update<R>(&self, f: impl FnOnce(&mut Config) -> R) -> Result<R> {
        let mut g = self.current.lock();
        let r = f(&mut g);
        if !self.path.as_os_str().is_empty() {
            write_atomic(&self.path, g.to_json().as_bytes())?;
        }
        Ok(r)
    }
}

/// Writes a temporary file and renames it, so a crash mid-write cannot leave a broken file.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("failed to create directory {}", dir.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, data).with_context(|| format!("failed to write {}", tmp.display()))?;
    std::fs::rename(&tmp, path)
        .with_context(|| format!("failed to rename to {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The spec §10 example, unchanged.
    const SPEC_EXAMPLE: &str = r#"{
  "version": 1,
  "log": { "dir": "~/Documents/serial-hub-logs", "max_file_mb": 100, "retention_days": 30, "raw_bin": true, "log_user_tx": true },
  "boards": [
    {
      "name": "board-A",
      "identity": { "kind": "usb_serial", "vid": "0403", "pid": "6001", "serial": "A10KXYZ1", "interface": 0 },
      "serial": { "baud": 115200, "data_bits": 8, "parity": "none", "stop_bits": 1, "flow": "none" },
      "terminal": { "enter": "cr", "backspace": "del", "local_echo": false, "scrollback": 10000 },
      "auto_open": true
    }
  ]
}"#;

    #[test]
    fn spec_example_parses_completely() {
        let c = Config::from_json(SPEC_EXAMPLE).unwrap();
        assert_eq!(c.version, 1);
        assert_eq!(c.log.dir.as_deref(), Some("~/Documents/serial-hub-logs"));
        let b = &c.boards[0];
        assert_eq!(b.name, "board-A");
        assert_eq!(
            b.identity,
            Identity::UsbSerial {
                vid: HexU16(0x0403),
                pid: HexU16(0x6001),
                serial: "A10KXYZ1".into(),
                interface: Some(0)
            }
        );
        assert_eq!(b.serial.baud, 115_200);
        assert_eq!(b.terminal.enter, LineEnding::Cr);
        assert_eq!(b.terminal.backspace, BackspaceKey::Del);
        assert!(b.auto_open);
        assert!(c.problems().is_empty(), "{:?}", c.problems());
    }

    #[test]
    fn round_trip_is_equivalent() {
        let c = Config::from_json(SPEC_EXAMPLE).unwrap();
        let again = Config::from_json(&c.to_json()).unwrap();
        assert_eq!(c, again);
    }

    /// Unknown fields (from other versions or hand-edited files) are ignored and not written back.
    #[test]
    fn missing_fields_use_defaults_and_unknown_fields_are_ignored() {
        let c = Config::from_json(
            r#"{"other":{"port":1234},"flag":true,
                "boards":[{"name":"x","what":1,"extra_port":4321}],
                "future_field":{"a":1}}"#,
        )
        .unwrap();
        assert_eq!(c.log.max_file_mb, 100);
        let b = &c.boards[0];
        assert_eq!(b.serial, SerialSettings::default());
        assert!(b.auto_open);
        assert!(!c.to_json().contains("extra_port"));
    }

    #[test]
    fn identity_kinds_parse() {
        let loc: Identity = serde_json::from_str(
            r#"{"kind":"usb_location","vid":"1a86","pid":"7523","location":"1-2.3"}"#,
        )
        .unwrap();
        assert_eq!(
            loc,
            Identity::UsbLocation {
                vid: HexU16(0x1A86),
                pid: HexU16(0x7523),
                location: "1-2.3".into(),
                interface: None
            }
        );
        let p: Identity = serde_json::from_str(r#"{"kind":"port_name","port":"COM1"}"#).unwrap();
        assert_eq!(p, Identity::PortName { port: "COM1".into() });
        assert!(
            serde_json::from_str::<Identity>(
                r#"{"kind":"usb_serial","vid":"zz","pid":"1","serial":"a"}"#
            )
            .is_err()
        );
    }

    #[test]
    fn problems_are_reported() {
        let mut c = Config::default();
        let mut b = BoardConfig { name: "a".into(), ..Default::default() };
        c.boards.push(b.clone());
        b.serial.baud = 10;
        c.boards.push(b);
        let p = c.problems();
        assert!(p.iter().any(|s| s.contains("duplicate board name")));
        assert!(p.iter().any(|s| s.contains("baud")));
    }

    #[test]
    fn missing_file_creates_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("config.json");
        let store = ConfigStore::load_or_create(&path).unwrap();
        assert!(path.exists());
        assert_eq!(store.get(), Config::default());
        store.update(|c| c.log.max_file_mb = 7).unwrap();
        let again = ConfigStore::load_or_create(&path).unwrap();
        assert_eq!(again.get().log.max_file_mb, 7);
    }

    #[test]
    fn ui_settings_round_trip_and_colors() {
        let c = Config::from_json(
            r##"{"ui":{"font_size":16,"ui_scale":1.25,"theme":"light","terminal_font":"DejaVu Sans Mono","color_scheme":"solarized_dark","background":"#002b36"}}"##,
        )
        .unwrap();
        assert_eq!(c.ui.font_size, Some(16.0));
        assert_eq!(c.ui.ui_scale, Some(1.25));
        assert_eq!(c.ui.theme, Some(ThemePref::Light));
        assert_eq!(c.ui.terminal_font.as_deref(), Some("DejaVu Sans Mono"));
        assert_eq!(Config::from_json(&c.to_json()).unwrap(), c);
        assert_eq!(parse_hex_color("#002b36"), Some([0x00, 0x2b, 0x36]));
        assert_eq!(parse_hex_color("FFFFFF"), Some([255, 255, 255]));
        assert_eq!(parse_hex_color("#12345"), None);
        assert_eq!(parse_hex_color("#zzzzzz"), None);
        assert_eq!(format_hex_color([0x1e, 0x1e, 0x1e]), "#1e1e1e");
    }

    #[test]
    fn tilde_expands_to_home() {
        let p = expand_tilde("~/abc");
        assert!(p.ends_with("abc"));
        assert!(!p.to_string_lossy().starts_with('~'));
        assert_eq!(expand_tilde("/x/y"), PathBuf::from("/x/y"));
    }
}
