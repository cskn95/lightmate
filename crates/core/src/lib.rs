//! Platformdan bağımsız alan türleri ve firmware değer tabloları.
//! Buradaki her sabit `kesif/BULGULAR.md` içindeki tablolardan gelir.

pub mod charge;
pub mod gpu;
pub mod keyboard;
pub mod perf;

/// Güç kaynağı. USB-PD ile şarj, üretici yazılımında pil gibi ele alınır.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerSource {
    Ac,
    Battery,
    UsbPd,
}

impl PowerSource {
    pub fn is_ac(self) -> bool {
        matches!(self, PowerSource::Ac)
    }
}
