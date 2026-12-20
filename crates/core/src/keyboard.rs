//! Klavye aydınlatma paketleri (USB HID, 9 baytlık feature report).

pub const VENDOR_ID: u16 = 0x0414;
pub const PRODUCT_ID: u16 = 0x8105;
/// 9 baytlık feature report'u taşıyan arayüzün kullanım sayfası (MI_03).
pub const USAGE_PAGE: u16 = 0xFF01;
pub const REPORT_LEN: usize = 9;

pub const CMD_SET_EFFECT: u8 = 0x08;
pub const CMD_SET_POWER_SAVING: u8 = 0x0A;
pub const CMD_SET_CUSTOM_COLOR: u8 = 0x14;
pub const CMD_GET_FIRMWARE: u8 = 0x80;
pub const CMD_GET_POWER_SAVING: u8 = 0x8A;

/// Özel renkten sonra efekt paketinden önce beklenen süre (ms).
pub const COLOR_SETTLE_MS: u64 = 25;
/// Sorgu paketinden sonra yanıt okunmadan önce beklenen süre (ms).
pub const QUERY_SETTLE_MS: u64 = 10;

/// Renk dizini 9 = `CMD_SET_CUSTOM_COLOR` ile yazılan özel renk.
const COLOR_INDEX_CUSTOM: u8 = 9;
/// Özel renk yuvası 1 = klavye.
const COLOR_SLOT_KEYBOARD: u8 = 1;

pub const MAX_LEVEL: u8 = 10;
const SPEED_BY_LEVEL: [u8; 11] = [10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 1];
const BRIGHTNESS_BY_LEVEL: [u8; 11] = [0, 5, 10, 15, 20, 24, 32, 35, 40, 45, 50];

pub type Report = [u8; REPORT_LEN];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Static,
    Pulse,
    Cycle,
    RgbPulse,
    CyclePulse,
}

impl Effect {
    pub const ALL: [Effect; 5] = [
        Effect::Static,
        Effect::Pulse,
        Effect::Cycle,
        Effect::RgbPulse,
        Effect::CyclePulse,
    ];

    fn device_code(self) -> u8 {
        match self {
            Effect::Static => 1,
            Effect::Pulse => 2,
            Effect::Cycle => 3,
            Effect::RgbPulse => 4,
            Effect::CyclePulse => 5,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Effect::Static => "static",
            Effect::Pulse => "pulse",
            Effect::Cycle => "cycle",
            Effect::RgbPulse => "rgb-pulse",
            Effect::CyclePulse => "cycle-pulse",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.name() == s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const BLACK: Rgb = Rgb { r: 0, g: 0, b: 0 };

    /// "RRGGBB" veya "#RRGGBB".
    pub fn from_hex(s: &str) -> Option<Self> {
        let s = s.strip_prefix('#').unwrap_or(s);
        if s.len() != 6 {
            return None;
        }
        let v = u32::from_str_radix(s, 16).ok()?;
        Some(Rgb {
            r: (v >> 16) as u8,
            g: (v >> 8) as u8,
            b: v as u8,
        })
    }
}

/// Klavyenin tam görünümü. Seviyeler 0..=10; taşan değer 10'a sabitlenir.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lighting {
    pub effect: Effect,
    pub color: Rgb,
    pub brightness: u8,
    pub speed: u8,
}

impl Lighting {
    /// Ayrı bir kapatma komutu yok; üretici yazılımı siyah Static gönderir.
    pub fn off() -> Self {
        Lighting {
            effect: Effect::Static,
            color: Rgb::BLACK,
            brightness: 0,
            speed: 0,
        }
    }

    /// Sırayla gönderilecek iki paket: önce renk, `COLOR_SETTLE_MS` sonra efekt.
    pub fn reports(self) -> [Report; 2] {
        let bri = BRIGHTNESS_BY_LEVEL[usize::from(self.brightness.min(MAX_LEVEL))];
        let spd = SPEED_BY_LEVEL[usize::from(self.speed.min(MAX_LEVEL))];
        [
            report([
                CMD_SET_CUSTOM_COLOR,
                0,
                COLOR_SLOT_KEYBOARD,
                self.color.r,
                self.color.g,
                self.color.b,
                0,
            ]),
            report([
                CMD_SET_EFFECT,
                0,
                self.effect.device_code(),
                spd,
                bri,
                COLOR_INDEX_CUSTOM,
                0,
            ]),
        ]
    }
}

pub fn query(cmd: u8) -> Report {
    report([cmd, 0, 0, 0, 0, 0, 0])
}

/// `always_on = true`: boşta sönme kapalı.
pub fn set_power_saving(always_on: bool) -> Report {
    report([CMD_SET_POWER_SAVING, u8::from(always_on), 0, 0, 0, 0, 0])
}

/// `CMD_GET_FIRMWARE` yanıtından sürüm (örn. 0x0CDB).
pub fn parse_firmware(reply: &Report) -> u16 {
    u16::from(reply[2]) << 8 | u16::from(reply[3])
}

/// `CMD_GET_POWER_SAVING` yanıtından "hep açık" bayrağı.
pub fn parse_power_saving(reply: &Report) -> bool {
    reply[2] == 1
}

/// Bayt 0 rapor kimliği (0), bayt 1..=7 yük, bayt 8 sağlama.
fn report(payload: [u8; 7]) -> Report {
    let sum = payload.iter().fold(0u8, |acc, b| acc.wrapping_add(*b));
    let mut r = [0u8; REPORT_LEN];
    r[1..8].copy_from_slice(&payload);
    r[8] = 0xFF - sum;
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendor_profile_example() {
        // Kayıtlı profil: renk CE00FF, Static, hız 7, parlaklık 5.
        let l = Lighting {
            effect: Effect::Static,
            color: Rgb::from_hex("CE00FF").unwrap(),
            brightness: 5,
            speed: 7,
        };
        let [color, effect] = l.reports();
        assert_eq!(
            color,
            [0x00, 0x14, 0x00, 0x01, 0xCE, 0x00, 0xFF, 0x00, 0x1D]
        );
        assert_eq!(
            effect,
            [0x00, 0x08, 0x00, 0x01, 0x03, 0x18, 0x09, 0x00, 0xD2]
        );
    }

    #[test]
    fn levels_are_clamped() {
        let l = Lighting {
            effect: Effect::Cycle,
            color: Rgb::BLACK,
            brightness: 99,
            speed: 99,
        };
        let [_, effect] = l.reports();
        assert_eq!(effect[4], 1);
        assert_eq!(effect[5], 50);
    }

    #[test]
    fn firmware_parse() {
        let reply = [0x00, 0x80, 0x0C, 0xDB, 0x00, 0, 0, 0, 0];
        assert_eq!(parse_firmware(&reply), 0x0CDB);
    }

    #[test]
    fn hex_parse() {
        assert_eq!(
            Rgb::from_hex("#34FFBE"),
            Some(Rgb {
                r: 0x34,
                g: 0xFF,
                b: 0xBE
            })
        );
        assert_eq!(Rgb::from_hex("34FFB"), None);
    }
}
