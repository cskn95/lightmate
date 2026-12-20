use std::fmt;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    /// Firmware arayüzü yönetici yetkisi ister.
    AccessDenied,
    /// Beklenen aygıt ya da WMI sınıfı bu makinede yok.
    NotFound(&'static str),
    /// Bir firmware metodu hata döndürdü.
    Firmware {
        method: String,
        detail: String,
    },
    /// Bir güvenlik kilidi işlemi engelledi.
    Refused(String),
    Hid(String),
    Os(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::AccessDenied => write!(f, "erişim reddedildi: yönetici olarak çalıştırın"),
            Error::NotFound(what) => write!(f, "bulunamadı: {what}"),
            Error::Firmware { method, detail } => write!(f, "{method} başarısız: {detail}"),
            Error::Refused(why) => write!(f, "işlem yapılmadı: {why}"),
            Error::Hid(e) => write!(f, "klavye HID hatası: {e}"),
            Error::Os(e) => write!(f, "sistem hatası: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<hidapi::HidError> for Error {
    fn from(e: hidapi::HidError) -> Self {
        Error::Hid(e.to_string())
    }
}
