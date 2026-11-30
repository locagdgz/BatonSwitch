//! Talking to monitors over DDC/CI.
//!
//! Only the computer whose input the monitor is currently showing can reach
//! it: on an inactive input the monitor ignores DDC (verified on the Redmi
//! A27Q, where an inactive DP port stops answering entirely).

use std::thread::sleep;
use std::time::Duration;

use anyhow::{anyhow, Result};
use ddc_hi::{Ddc, Display};

/// MCCS VCP codes BatonSwitch uses.
pub mod vcp {
    pub const BRIGHTNESS: u8 = 0x10;
    pub const CONTRAST: u8 = 0x12;
    pub const INPUT_SOURCE: u8 = 0x60;
    pub const VOLUME: u8 = 0x62;
    pub const POWER_MODE: u8 = 0xD6;
}

const TRIES: usize = 3;
const RETRY_DELAY: Duration = Duration::from_millis(60);

pub struct Monitor {
    /// Backend-specific id (for example `/dev/i2c-8` on Linux).
    pub backend_id: String,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub manufacturer: Option<String>,
    display: Display,
}

impl Monitor {
    /// Every monitor that answers DDC/CI right now. Laptop panels and
    /// monitors behind DDC-blocking docks simply don't show up.
    pub fn enumerate() -> Vec<Monitor> {
        Display::enumerate()
            .into_iter()
            .map(|display| {
                let info = &display.info;
                Monitor {
                    backend_id: info.id.clone(),
                    model: info.model_name.clone(),
                    serial: info.serial_number.clone(),
                    manufacturer: info.manufacturer_id.clone(),
                    display,
                }
            })
            .collect()
    }

    pub fn label(&self) -> String {
        match (&self.manufacturer, &self.model) {
            (Some(mfg), Some(model)) => format!("{mfg} {model}"),
            (None, Some(model)) => model.clone(),
            _ => self.backend_id.clone(),
        }
    }

    /// Does this monitor match a config entry's `match` string?
    pub fn matches(&self, pattern: &str) -> bool {
        let p = pattern.to_lowercase();
        [&self.model, &self.serial, &Some(self.backend_id.clone())]
            .into_iter()
            .flatten()
            .any(|v| v.to_lowercase().contains(&p))
    }

    /// Read a VCP feature as (current, maximum).
    pub fn get(&mut self, code: u8) -> Result<(u16, u16)> {
        retry(|| {
            self.display
                .handle
                .get_vcp_feature(code)
                .map(|v| (v.value(), v.maximum()))
                .map_err(|e| anyhow!("read VCP 0x{code:02X}: {e}"))
        })
    }

    pub fn set(&mut self, code: u8, value: u16) -> Result<()> {
        retry(|| {
            self.display
                .handle
                .set_vcp_feature(code, value)
                .map_err(|e| anyhow!("write VCP 0x{code:02X}={value}: {e}"))
        })
    }

    /// The input code currently shown. Monitors put the code in the low byte.
    pub fn input(&mut self) -> Result<u16> {
        Ok(self.get(vcp::INPUT_SOURCE)?.0 & 0xFF)
    }

    pub fn set_input(&mut self, code: u16) -> Result<()> {
        // Many monitors drop off the bus mid-switch and never ack, so a
        // single write is the right call: retrying could flip it back.
        self.display
            .handle
            .set_vcp_feature(vcp::INPUT_SOURCE, code)
            .map_err(|e| anyhow!("switch input to 0x{code:02X}: {e}"))
    }

    /// Input codes listed in the capabilities string, e.g. `60( 11 0F 10)`.
    pub fn supported_inputs(&mut self) -> Result<Vec<u16>> {
        let raw = self.capabilities()?;
        Ok(parse_vcp_values(&raw, vcp::INPUT_SOURCE))
    }

    pub fn capabilities(&mut self) -> Result<String> {
        let bytes = retry(|| {
            self.display
                .handle
                .capabilities_string()
                .map_err(|e| anyhow!("read capabilities: {e}"))
        })?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

fn retry<T>(mut f: impl FnMut() -> Result<T>) -> Result<T> {
    let mut last = None;
    for attempt in 0..TRIES {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) => {
                last = Some(e);
                if attempt + 1 < TRIES {
                    sleep(RETRY_DELAY);
                }
            }
        }
    }
    Err(last.unwrap())
}

/// Pull the value list for one VCP code out of an MCCS capabilities string.
/// Tolerant of the sloppy spacing real monitors send.
pub fn parse_vcp_values(caps: &str, code: u8) -> Vec<u16> {
    let upper = caps.to_uppercase();
    let Some(vcp_start) = upper.find("VCP(") else {
        return vec![];
    };
    let body = &upper[vcp_start + 4..];
    let bytes = body.as_bytes();
    let target = format!("{code:02X}");

    let mut i = 0;
    let mut depth = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            c if depth == 0 && c.is_ascii_hexdigit() => {
                let end = (i..bytes.len())
                    .find(|&j| !bytes[j].is_ascii_hexdigit())
                    .unwrap_or(bytes.len());
                let token = &body[i..end];
                if token == target && bytes.get(end) == Some(&b'(') {
                    let close = body[end + 1..]
                        .find(')')
                        .map(|k| end + 1 + k)
                        .unwrap_or(body.len());
                    return body[end + 1..close]
                        .split_whitespace()
                        .filter_map(|t| u16::from_str_radix(t, 16).ok())
                        .collect();
                }
                i = end;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    vec![]
}

/// Human name for a standard MCCS input code.
pub fn input_name(code: u16) -> String {
    match code {
        0x01 => "VGA-1".into(),
        0x02 => "VGA-2".into(),
        0x03 => "DVI-1".into(),
        0x04 => "DVI-2".into(),
        0x0F => "DisplayPort-1".into(),
        0x10 => "DisplayPort-2".into(),
        0x11 => "HDMI-1".into(),
        0x12 => "HDMI-2".into(),
        0x1B => "USB-C".into(),
        other => format!("Input 0x{other:02X}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REDMI_A27Q: &str = "(prot(monitor)type(lcd)MStarcmds(01 02 03 07 0C E3 F3)vcp(02 04 05 08 10 12 14(05080B)16 18 1A 52 CC(020D)60( 11 0F 10) AA(01 02) AC AE B2 B6 C6 C8 C9 D6(01 05)  DF 62 FD)mccs_ver(2.1)mswhql(1))";

    #[test]
    fn parses_redmi_inputs() {
        assert_eq!(parse_vcp_values(REDMI_A27Q, 0x60), vec![0x11, 0x0F, 0x10]);
    }

    #[test]
    fn parses_other_lists_and_missing_codes() {
        assert_eq!(parse_vcp_values(REDMI_A27Q, 0xAA), vec![0x01, 0x02]);
        assert_eq!(parse_vcp_values(REDMI_A27Q, 0xD6), vec![0x01, 0x05]);
        assert!(parse_vcp_values(REDMI_A27Q, 0x10).is_empty());
        assert!(parse_vcp_values(REDMI_A27Q, 0x99).is_empty());
    }

    #[test]
    fn does_not_match_codes_inside_cmds_list() {
        // "cmds(01 02 03 ...)" comes before vcp( and must not be read as VCP 0x02.
        assert!(parse_vcp_values(REDMI_A27Q, 0x02).is_empty());
    }
}
