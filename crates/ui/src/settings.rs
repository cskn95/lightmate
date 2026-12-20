//! Donanımdan geri okunamayan seçimlerin saklandığı küçük ayar dosyası.

use std::path::PathBuf;

use a16_core::keyboard::{Effect, Lighting, Rgb};
use a16_core::perf::PerfMode;
use a16_hw::desktop::Listen;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// Son seçilen performans modu; firmware bunu geri vermez.
    pub perf: Option<PerfMode>,
    pub kb_lit: bool,
    pub kb: Lighting,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            perf: None,
            kb_lit: true,
            kb: Lighting {
                effect: Effect::Static,
                color: Rgb {
                    r: 0x34,
                    g: 0xFF,
                    b: 0xBE,
                },
                brightness: 5,
                speed: 5,
            },
        }
    }
}

fn dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("a16-kontrol"))
}

fn path() -> Option<PathBuf> {
    Some(dir()?.join("ayarlar.txt"))
}

/// Motorun günlüğünü ve tuş dosyasını tuttuğu, oturumdan bağımsız klasör.
pub fn machine_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramData").unwrap_or_else(|| "C:\\ProgramData".into()))
        .join("A16Kontrol")
}

/// Arka plan motorunun sıradan tuş olarak dinlediği ek tuşlar: motorun klasöründeki
/// `tuslar.txt`, elle düzenlenir. Firmware olayıyla gelen tuşlar için gerekmez. Hiçbiri yazılı
/// değilse motor klavyeyi dinlemez.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Keys {
    /// Pencereyi açan tuşlar.
    pub open: Triggers,
    /// Performans modunu değiştiren tuşlar.
    pub perf: Triggers,
    /// Hiçbir tuş atanmamışken de özel tuşları günlüğe yaz (tuş kodunu öğrenmek için).
    pub listen: bool,
}

/// Bir işleve bağlı tuşlar. Aynı işlev birden çok yoldan gelebilir (ör. Fn'li ve Fn'siz basış
/// farklı kod gönderir); dosyada virgülle ayrılır ya da satır yinelenir. Fazlası atlanır.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Triggers([Option<Trigger>; 4]);

impl Triggers {
    fn add(&mut self, list: &str) {
        for trigger in list
            .split(',')
            .filter_map(|item| Trigger::parse(item.trim()))
        {
            if let Some(slot) = self.0.iter_mut().find(|slot| slot.is_none()) {
                *slot = Some(trigger);
            }
        }
    }

    #[cfg(test)]
    pub fn is_empty(self) -> bool {
        self.0.iter().all(Option::is_none)
    }

    fn any(self, pick: fn(Trigger) -> bool) -> bool {
        self.0.into_iter().flatten().any(pick)
    }

    /// Sıradan tuş olarak bağlanmış sanal tuş kodları.
    pub fn keys(self) -> impl Iterator<Item = u32> {
        self.0.into_iter().filter_map(|t| match t {
            Some(Trigger::Key(vk)) => Some(vk),
            _ => None,
        })
    }

    pub fn has_key(self, vk: u32) -> bool {
        self.keys().any(|key| key == vk)
    }

    pub fn has_hid(self, page: u16, report: &[u8]) -> bool {
        self.0
            .into_iter()
            .flatten()
            .any(|t| t.matches_hid(page, report))
    }
}

/// Bir tuşun motora ulaşma yolu. Dosyada `vk:83` ya da `hid:FF02:04 00 00 9A` diye yazılır.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// Sıradan tuş basışı: sanal tuş kodu (onaltılık).
    Key(u32),
    /// Klavyenin üreticiye özel HID raporu: kullanım sayfası ve raporun baştaki baytları.
    Hid { page: u16, data: [u8; 8], len: u8 },
}

impl Trigger {
    fn parse(value: &str) -> Option<Self> {
        match value.split_once(':') {
            Some(("vk", code)) => u32::from_str_radix(code.trim(), 16).ok().map(Trigger::Key),
            Some(("hid", rest)) => {
                let (page, bytes) = rest.split_once(':')?;
                let page = u16::from_str_radix(page.trim(), 16).ok()?;
                let mut data = [0u8; 8];
                let mut len = 0;
                for byte in bytes.split_whitespace() {
                    *data.get_mut(len)? = u8::from_str_radix(byte, 16).ok()?;
                    len += 1;
                }
                (len > 0).then_some(Trigger::Hid {
                    page,
                    data,
                    len: len as u8,
                })
            }
            _ => None,
        }
    }

    pub fn matches_hid(self, page: u16, report: &[u8]) -> bool {
        match self {
            Trigger::Hid { page: p, data, len } => {
                p == page && report.starts_with(&data[..usize::from(len)])
            }
            Trigger::Key(_) => false,
        }
    }
}

impl Keys {
    pub fn load() -> Self {
        std::fs::read_to_string(machine_dir().join("tuslar.txt"))
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    /// Motorun klavyeden dinlemesi gerekenler: tuş kancası yalnızca sıradan tuşa bağlı bir işlev
    /// varsa, HID raporları yalnızca rapora bağlı bir işlev varsa. Keşifte ikisi de açılır.
    pub fn input(self) -> Listen {
        let any =
            |pick: fn(Trigger) -> bool| self.listen || self.open.any(pick) || self.perf.any(pick);
        Listen {
            keys: any(|t| matches!(t, Trigger::Key(_))),
            hid: any(|t| matches!(t, Trigger::Hid { .. })),
        }
    }

    fn parse(text: &str) -> Self {
        let mut keys = Keys::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "open" => keys.open.add(value),
                "perf" => keys.perf.add(value),
                "listen" => keys.listen = value == "true",
                _ => {}
            }
        }
        keys
    }
}

fn perf_name(mode: PerfMode) -> &'static str {
    match mode {
        PerfMode::Silent => "silent",
        PerfMode::Balanced => "balanced",
        PerfMode::Performance => "performance",
    }
}

impl Settings {
    pub fn load() -> Self {
        path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    /// Kaydedilemezse yalnızca bir sonraki açılışta seçimler hatırlanmaz.
    pub fn save(&self) {
        if let Some(p) = path() {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(p, self.serialize());
        }
    }

    fn serialize(&self) -> String {
        let c = self.kb.color;
        format!(
            "perf={}\nkb_lit={}\nkb_effect={}\nkb_color={:02X}{:02X}{:02X}\nkb_brightness={}\nkb_speed={}\n",
            self.perf.map(perf_name).unwrap_or(""),
            self.kb_lit,
            self.kb.effect.name(),
            c.r,
            c.g,
            c.b,
            self.kb.brightness,
            self.kb.speed,
        )
    }

    /// Tanınmayan ya da bozuk satırlar atlanır; o alan varsayılanında kalır.
    fn parse(text: &str) -> Self {
        let mut s = Settings::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                // "turbo": bu profilin önceki sürümlerdeki adı.
                "perf" if value == "turbo" => s.perf = Some(PerfMode::Performance),
                "perf" => s.perf = PerfMode::ALL.into_iter().find(|m| perf_name(*m) == value),
                "kb_lit" => s.kb_lit = value != "false",
                "kb_effect" => s.kb.effect = Effect::from_name(value).unwrap_or(s.kb.effect),
                "kb_color" => s.kb.color = Rgb::from_hex(value).unwrap_or(s.kb.color),
                "kb_brightness" => {
                    s.kb.brightness = value.parse().unwrap_or(s.kb.brightness).min(10)
                }
                "kb_speed" => s.kb.speed = value.parse().unwrap_or(s.kb.speed).min(10),
                _ => {}
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_file() {
        let text = "open=hid:FF02:04 00 00 91\nperf=vk:83, hid:FF02:04 00 00 9a\nperf=vk:84\nlisten=true\nbozuk\n";
        let keys = Keys::parse(text);
        assert!(keys.open.has_hid(0xFF02, &[4, 0, 0, 0x91]));
        assert!(!keys.open.has_key(0x83));
        assert_eq!(keys.perf.keys().collect::<Vec<_>>(), [0x83, 0x84]);
        assert!(keys.perf.has_hid(0xFF02, &[4, 0, 0, 0x9A, 0, 0]));
        assert!(!keys.perf.has_hid(0xFF02, &[4, 0, 0, 0x9B]));
        assert!(!keys.perf.has_hid(0xFF00, &[4, 0, 0, 0x9A]));
        assert!(!keys.perf.has_hid(0xFF02, &[4, 0]));
        assert_eq!(
            keys.input(),
            Listen {
                keys: true,
                hid: true
            }
        );
        assert_eq!(Keys::parse("open=\nperf=\n").input(), Listen::default());
        // Yalnızca HID'e bağlıyken tuş kancası kurulmaz.
        let hid_only = Keys::parse("open=hid:FF02:04 00 00 91\nperf=hid:FF02:04 00 00 84\n");
        assert_eq!(
            hid_only.input(),
            Listen {
                keys: false,
                hid: true
            }
        );
        assert_eq!(
            Keys::parse("perf=vk:83").input(),
            Listen {
                keys: true,
                hid: false
            }
        );
        assert!(Keys::parse("open=hid:FF02:").open.is_empty());
        assert!(Keys::parse("open=83").open.is_empty());
    }

    #[test]
    fn round_trip() {
        let s = Settings {
            perf: Some(PerfMode::Balanced),
            kb_lit: false,
            kb: Lighting {
                effect: Effect::CyclePulse,
                color: Rgb {
                    r: 0xCE,
                    g: 0,
                    b: 0xFF,
                },
                brightness: 1,
                speed: 7,
            },
        };
        assert_eq!(Settings::parse(&s.serialize()), s);
    }

    #[test]
    fn broken_lines_keep_defaults() {
        let s = Settings::parse("perf=ludicrous\nkb_color=zzz\nkb_brightness=99\nnonsense\n");
        assert_eq!(s.perf, None);
        assert_eq!(s.kb.color, Settings::default().kb.color);
        assert_eq!(s.kb.brightness, 10);
    }
}
