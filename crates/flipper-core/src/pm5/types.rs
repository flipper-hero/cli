//! Clean-room PM5 NG command IDs, wire struct parsers, and JSON-friendly models.

use serde::Serialize;

use crate::error::{Error, Result};

pub const CMD_DEBUG_PRINT_STRING: u16 = 0x0100;
pub const CMD_VERSION: u16 = 0x0107;
pub const CMD_STATUS: u16 = 0x0108;
pub const CMD_PING: u16 = 0x0109;
pub const CMD_CAPABILITIES: u16 = 0x0112;
pub const CMD_PM5_RGB_SET: u16 = 0x0178;
pub const CMD_PM5_BWM_AUTOOFF: u16 = 0x017B;
pub const CMD_PM5_BWM_WIFI: u16 = 0x017C;
pub const CMD_PM5_BWM_BLE_NAME: u16 = 0x017F;
pub const CMD_PM5_POWERSAVE: u16 = 0x0180;
pub const CMD_PM5_BWM_POWERSAVE: u16 = 0x0181;
pub const CMD_PM5_BWM_WIFI_PS: u16 = 0x0182;
pub const CMD_PM5_BWM_BLE: u16 = 0x0183;
pub const CMD_PM5_BWM_GET_BATTERY: u16 = 0x0184;
pub const CMD_CEP_STATUS: u16 = 0x0185;
pub const CMD_PM5_RTTTL: u16 = 0x0186;
pub const CMD_HF_ISO14443A_READER: u16 = 0x0385;
pub const CMD_MEASURE_ANTENNA_TUNING: u16 = 0x0400;

pub const BWM_AUTOOFF_ACTION_GET: u8 = 0x01;
pub const BWM_AUTOOFF_ACTION_SET: u8 = 0x02;
pub const BWM_AUTOOFF_KEEP_U8: u8 = 0xFF;
pub const BWM_AUTOOFF_KEEP_U32: u32 = 0xFFFF_FFFF;

pub const BWM_WIFI_ACTION_START: u8 = 0x00;
pub const BWM_WIFI_ACTION_STOP: u8 = 0x01;
pub const BWM_WIFI_ACTION_STATUS: u8 = 0x02;

pub const BWM_BLE_NAME_ACTION_GET: u8 = 0x00;
pub const BWM_BLE_NAME_ACTION_SET: u8 = 0x01;
pub const BWM_BLE_NAME_MAX_LEN: usize = 15;

pub const BWM_POWERSAVE_ACTION_GET: u8 = 0x00;
pub const BWM_POWERSAVE_ACTION_SET: u8 = 0x01;

pub const BWM_WIFI_PS_ACTION_GET: u8 = 0x00;
pub const BWM_WIFI_PS_ACTION_SET: u8 = 0x01;
pub const BWM_WIFI_STATE_OFF: u8 = 0xFF;

pub const BWM_BLE_ACTION_STATUS: u8 = 0x00;
pub const BWM_BLE_ACTION_ENABLE: u8 = 0x01;
pub const BWM_BLE_ACTION_PAIRING: u8 = 0x02;
pub const BWM_BLE_ACTION_KEY: u8 = 0x03;
pub const BWM_BLE_ACTION_FORGET: u8 = 0x04;

pub const ISO14A_CONNECT: u32 = 1 << 0;
pub const ISO14A_CLEARTRACE: u32 = 1 << 17;

pub const PM3_SUCCESS: i8 = 0;

/// Strips ANSI CSI/escape sequences and normalizes line endings.
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        if ch != '\r' {
            out.push(ch);
        }
    }
    out
}

fn cstr(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn format_hex_spaced(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Pm5Capabilities {
    pub version: u8,
    pub baudrate: u32,
    pub bigbuf_size: u32,
    pub via_fpc: bool,
    pub via_usb: bool,
    pub hw_available_fpga_flash: bool,
    pub hw_available_i2c_eeprom: bool,
    pub is_pm5: bool,
    pub is_pm5_std_ant: bool,
    pub max_cmd_data_size: u16,
    pub em_size: u16,
    pub em_allocated: bool,
    pub compiled_with_bwm: bool,
    pub compiled_with_cep: bool,
}

impl Pm5Capabilities {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 13 {
            return Err(Error::UnexpectedResponse);
        }
        let version = data[0];
        let baudrate = u32::from_le_bytes([data[1], data[2], data[3], data[4]]);
        let bigbuf_size = u32::from_le_bytes([data[5], data[6], data[7], data[8]]);
        let bits = u32::from_le_bytes([data[9], data[10], data[11], data[12]]);
        let max_cmd_data_size = if data.len() >= 15 {
            u16::from_le_bytes([data[13], data[14]])
        } else {
            512
        };
        let em_size = if data.len() >= 17 {
            u16::from_le_bytes([data[15], data[16]])
        } else {
            0
        };
        let flags2 = data.get(17).copied().unwrap_or(0);

        Ok(Self {
            version,
            baudrate,
            bigbuf_size,
            via_fpc: (bits & (1 << 0)) != 0,
            via_usb: (bits & (1 << 1)) != 0,
            hw_available_fpga_flash: (bits & (1 << 26)) != 0,
            hw_available_i2c_eeprom: (bits & (1 << 27)) != 0,
            is_pm5: (bits & (1 << 28)) != 0,
            is_pm5_std_ant: (bits & (1 << 29)) != 0,
            max_cmd_data_size,
            em_size,
            em_allocated: (flags2 & (1 << 0)) != 0,
            compiled_with_bwm: (flags2 & (1 << 1)) != 0,
            compiled_with_cep: (flags2 & (1 << 2)) != 0,
        })
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Pm5Version {
    pub chip_id: u32,
    pub section_size: u32,
    pub flash_size: u32,
    pub arm_text: String,
    pub bootrom: Option<String>,
    pub os: Option<String>,
    pub fpga_usercode: Option<String>,
}

impl Pm5Version {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 12 {
            return Err(Error::UnexpectedResponse);
        }
        let chip_id = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        let section_size = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
        let text_len = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
        if data.len() < 12 + text_len {
            return Err(Error::UnexpectedResponse);
        }
        let raw_text = cstr(&data[12..12 + text_len]);
        let arm_text = strip_ansi(&raw_text).trim().to_owned();
        let flash_size = if data.len() >= 12 + text_len + 4 {
            let off = 12 + text_len;
            u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
        } else {
            0
        };

        let mut bootrom = None;
        let mut os = None;
        let mut fpga_usercode = None;
        for line in arm_text.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("Bootrom....") {
                bootrom = Some(rest.trim().to_owned());
            } else if let Some(rest) = trimmed.strip_prefix("OS.........") {
                os = Some(rest.trim().to_owned());
            } else if let Some(rest) = trimmed.strip_prefix("Usercode...") {
                fpga_usercode = Some(rest.trim().to_owned());
            }
        }

        Ok(Self {
            chip_id,
            section_size,
            flash_size,
            arm_text,
            bootrom,
            os,
            fpga_usercode,
        })
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Pm5Battery {
    pub bwm_present: bool,
    pub gauge_ok: bool,
    pub soc_pct: u16,
    pub voltage_mv: u16,
    pub current_ma: i16,
    pub remaining_mah: u16,
    pub full_charge_mah: u16,
    pub design_cap_mah: u16,
    pub temp_c: f32,
    pub charger_fault: u8,
    pub charge_status: String,
    pub health_pct: u8,
}

impl Pm5Battery {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 19 {
            return Err(Error::UnexpectedResponse);
        }
        let bwm_present = data[0] != 0;
        let gauge_ok = data[1] != 0;
        let soc_pct = u16::from_le_bytes([data[2], data[3]]);
        let voltage_mv = u16::from_le_bytes([data[4], data[5]]);
        let current_ma = i16::from_le_bytes([data[6], data[7]]);
        let remaining_mah = u16::from_le_bytes([data[8], data[9]]);
        let full_charge_mah = u16::from_le_bytes([data[10], data[11]]);
        let design_cap_mah = u16::from_le_bytes([data[12], data[13]]);
        let temp_c10 = i16::from_le_bytes([data[14], data[15]]);
        let charger_fault = data[16];
        let charge_status = match data[17] {
            0 => "not_charging",
            1 => "pre_charge",
            2 => "charging",
            3 => "done",
            _ => "unknown",
        }
        .to_owned();
        let health_pct = data[18];

        Ok(Self {
            bwm_present,
            gauge_ok,
            soc_pct,
            voltage_mv,
            current_ma,
            remaining_mah,
            full_charge_mah,
            design_cap_mah,
            temp_c: f32::from(temp_c10) / 10.0,
            charger_fault,
            charge_status,
            health_pct,
        })
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Pm5CepStatus {
    pub cep_active: bool,
    pub battery: Pm5Battery,
    pub fw_version: String,
}

impl Pm5CepStatus {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 44 {
            return Err(Error::UnexpectedResponse);
        }
        Ok(Self {
            cep_active: data[0] != 0,
            battery: Pm5Battery::parse(&data[1..20])?,
            fw_version: cstr(&data[20..44]),
        })
    }
}

fn esp_tx_power_dbm(level: u8) -> Option<i8> {
    match level {
        0..=14 => Some(-24 + (level as i8) * 3),
        15 => Some(20),
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Pm5BleStatus {
    pub enabled: Option<bool>,
    pub state: String,
    pub bonding: Option<bool>,
    pub passkey: Option<String>,
    pub txp_adv_dbm: Option<i8>,
    pub txp_conn_dbm: Option<i8>,
    pub address: Option<String>,
    pub name: String,
    pub bonded_count: Option<u8>,
}

impl Pm5BleStatus {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 34 {
            return Err(Error::UnexpectedResponse);
        }
        let enabled = match data[0] {
            0xFF => None,
            v => Some(v != 0),
        };
        let state = match data[1] {
            0 => "off",
            1 => "advertising",
            2 => "connected",
            _ => "unknown",
        }
        .to_owned();
        let bonding = match data[2] {
            0xFF => None,
            v => Some(v != 0),
        };
        let passkey_bytes = &data[3..9];
        let passkey = if passkey_bytes.iter().all(|b| b.is_ascii_digit()) {
            Some(String::from_utf8_lossy(passkey_bytes).into_owned())
        } else {
            None
        };
        let txp_adv_dbm = esp_tx_power_dbm(data[9]);
        let txp_conn_dbm = esp_tx_power_dbm(data[10]);
        let addr_bytes = &data[11..17];
        let address = if addr_bytes.iter().all(|&b| b == 0xFF) {
            None
        } else {
            Some(
                addr_bytes
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<Vec<_>>()
                    .join(":"),
            )
        };
        let name = cstr(&data[17..33]);
        let bonded_count = match data[33] {
            0xFF => None,
            v => Some(v),
        };
        Ok(Self {
            enabled,
            state,
            bonding,
            passkey,
            txp_adv_dbm,
            txp_conn_dbm,
            address,
            name,
            bonded_count,
        })
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Pm5WifiStatus {
    pub connected: bool,
    pub state: u8,
    pub state_name: String,
    pub ip: Option<String>,
}

impl Pm5WifiStatus {
    pub fn parse_status(data: &[u8]) -> Result<Self> {
        if data.len() < 5 {
            return Err(Error::UnexpectedResponse);
        }
        let state = data[0];
        let ip_raw = u32::from_le_bytes([data[1], data[2], data[3], data[4]]);
        let ip = if ip_raw == 0 {
            None
        } else {
            Some(format!("{}.{}.{}.{}", data[1], data[2], data[3], data[4]))
        };
        let state_name = match state {
            0 => "disconnected",
            1 => "connecting",
            2 => "connected",
            3 => "reconnecting",
            4 => "stopped",
            BWM_WIFI_STATE_OFF => "off",
            _ => "unknown",
        }
        .to_owned();
        Ok(Self {
            connected: state == 2 && ip.is_some(),
            state,
            state_name,
            ip,
        })
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Pm5AutoOffStatus {
    pub enabled: bool,
    pub idle_s: u32,
    pub idle_now_s: u32,
    pub link: u8,
    pub ble_live: u8,
    pub usb: bool,
    pub usb_seen: bool,
    pub persisted: bool,
    pub unplug_enabled: bool,
}

impl Pm5AutoOffStatus {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 15 {
            return Err(Error::UnexpectedResponse);
        }
        Ok(Self {
            enabled: data[0] != 0,
            idle_s: u32::from_le_bytes([data[1], data[2], data[3], data[4]]),
            idle_now_s: u32::from_le_bytes([data[5], data[6], data[7], data[8]]),
            link: data[9],
            ble_live: data[10],
            usb: data[11] != 0,
            usb_seen: data[12] != 0,
            persisted: data[13] != 0,
            unplug_enabled: data[14] != 0,
        })
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Pm5AntennaTuning {
    pub lf_134_mv: u32,
    pub lf_125_mv: u32,
    pub lf_configured_mv: u32,
    pub hf_mv: u32,
    pub peak_mv: u32,
    pub peak_divisor: u32,
    pub peak_khz: f32,
    pub configured_divisor: i32,
    pub lf_ok: bool,
    pub hf_ok: bool,
    pub sweep: Vec<u8>,
}

impl Pm5AntennaTuning {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 284 {
            return Err(Error::UnexpectedResponse);
        }
        let u32_at = |off: usize| {
            u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
        };
        let lf_134_mv = u32_at(0);
        let lf_125_mv = u32_at(4);
        let lf_configured_mv = u32_at(8);
        let hf_mv = u32_at(12);
        let peak_mv = u32_at(16);
        let peak_divisor = u32_at(20);
        let configured_divisor = i32::from_le_bytes([data[24], data[25], data[26], data[27]]);
        let peak_khz = 12_000.0 / (peak_divisor as f32 + 1.0);
        let sweep = data[28..284].to_vec();

        Ok(Self {
            lf_134_mv,
            lf_125_mv,
            lf_configured_mv,
            hf_mv,
            peak_mv,
            peak_divisor,
            peak_khz,
            configured_divisor,
            lf_ok: lf_125_mv >= 10_000 || peak_mv >= 10_000,
            hf_ok: hf_mv >= 5_000,
            sweep,
        })
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Iso14aCard {
    pub uid_hex: String,
    pub uid_bytes: Vec<u8>,
    pub atqa_wire: [u8; 2],
    pub atqa_hex: String,
    pub sak: u8,
    pub sak_hex: String,
    pub ats_hex: Option<String>,
    pub select_status: u8,
}

impl Iso14aCard {
    /// Parses a `CMD_HF_ISO14443A_READER` reply (`iso14a_raw_resp_t` + `iso14a_card_select_t`).
    /// Returns `Ok(None)` when no card was detected (`sel == 0`).
    pub fn parse_reader_reply(data: &[u8]) -> Result<Option<Self>> {
        // iso14a_raw_resp_t = len(2) + sel(1) + rfu(1) = 4 bytes
        if data.len() < 4 {
            return Err(Error::UnexpectedResponse);
        }
        let select_status = data[2];
        if select_status == 0 {
            return Ok(None);
        }
        // iso14a_card_select_t = uid[10] + uidlen(1) + atqa[2] + sak(1) + ats_len(1) + ats[256] = 271 bytes
        let card = &data[4..];
        if card.len() < 15 {
            return Err(Error::UnexpectedResponse);
        }
        let uid_len = usize::from(card[10]).min(10);
        if uid_len == 0 {
            return Ok(None);
        }
        let uid_bytes = card[..uid_len].to_vec();
        let atqa_wire = [card[11], card[12]];
        // Standard display & Flipper NFC v4 ATQA order is MSB first: [atqa[1], atqa[0]].
        let atqa_msb = [atqa_wire[1], atqa_wire[0]];
        let sak = card[13];
        let ats_len = usize::from(card[14]).min(card.len().saturating_sub(15));
        let ats_hex = if ats_len > 0 {
            Some(format_hex_spaced(&card[15..15 + ats_len]))
        } else {
            None
        };

        Ok(Some(Self {
            uid_hex: format_hex_spaced(&uid_bytes),
            uid_bytes,
            atqa_wire,
            atqa_hex: format_hex_spaced(&atqa_msb),
            sak,
            sak_hex: format!("{sak:02X}"),
            ats_hex,
            select_status,
        }))
    }

    /// Formats the read tag as a Flipper Zero `.nfc` v4 ISO14443-3A file.
    pub fn to_flipper_nfc(&self) -> String {
        let atqa_msb = [self.atqa_wire[1], self.atqa_wire[0]];
        format!(
            "Filetype: Flipper NFC device\n\
             Version: 4\n\
             # Generated from Proxmark 5 ISO14443-A read\n\
             Device type: ISO14443-3A\n\
             UID: {}\n\
             ATQA: {}\n\
             SAK: {:02X}\n",
            format_hex_spaced(&self.uid_bytes),
            format_hex_spaced(&atqa_msb),
            self.sak,
        )
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Pm5Info {
    pub version: Pm5Version,
    pub capabilities: Pm5Capabilities,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery: Option<Pm5Battery>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cep: Option<Pm5CepStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ble: Option<Pm5BleStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wifi: Option<Pm5WifiStatus>,
}
