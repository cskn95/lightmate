//! CPU güç sınırı (Intel RAPL). GiMATE kaldırıldığından firmware'in CPU'yu sınırlayan parçası
//! kalmadı; bu modül aynı işi GIGABYTE'ın hâlâ kurulu imzalı sürücüsü `gdrv3.sys` üzerinden yapar.
//!
//! Sürücü `\\.\GIOV3` aygıtını sunar ve IOCTL `0xC3502584` ile tek bir MSR oku/yaz komutu verir
//! (ayrıntı: kesif/gdrv3-msr-protokol.md). Yalnızca iki MSR'ye dokunuruz: `0x606` (RAPL birimleri)
//! ve `0x610` (paket güç limiti) — ikisi de sürücünün kendi Intel yazma listesinde. Sürücünün
//! keyfi bellek eşleme komutlarına hiç dokunulmaz.

use std::ffi::c_void;

use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, StartServiceW,
    SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_STATUS,
};
use windows::Win32::System::IO::DeviceIoControl;

use crate::{Error, Result};

const SERVICE: windows::core::PCWSTR = w!("gdrv3");
const IOCTL_MSR: u32 = 0xC350_2584;
const MSR_RAPL_POWER_UNIT: u32 = 0x606;
const MSR_PKG_POWER_LIMIT: u32 = 0x610;

fn os<T>(r: windows::core::Result<T>) -> Result<T> {
    r.map_err(|e| Error::Os(e.to_string()))
}

/// Okunan/ayarlanan paket güç sınırları (watt) ve zaman penceresi (saniye).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    pub pl1_w: u32,
    pub pl2_w: u32,
    pub tau_s: f64,
    /// Firmware limiti kilitlemiş; yazma yok sayılır (yeniden başlatmaya kadar).
    pub locked: bool,
}

pub struct Cpu {
    handle: HANDLE,
}

impl Cpu {
    /// Sürücüyü (gerekirse başlatıp) açar. Yönetici yetkisi ister.
    pub fn open() -> Result<Self> {
        ensure_service_running()?;
        let handle = unsafe {
            CreateFileW(
                w!("\\\\.\\GIOV3"),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .map_err(|e| match e.code().0 as u32 {
            0x8007_0005 => Error::AccessDenied,
            _ => Error::Os(format!("gdrv3 aygıtı açılamadı: {e}")),
        })?;
        Ok(Cpu { handle })
    }

    /// Tek MSR komutu. `op` 1 = oku, 0 = yaz. 32 baytlık arabellek (bkz. protokol).
    fn msr(&self, op: u64, index: u32, value: u64) -> Result<u64> {
        let mut buf = [0u8; 32];
        buf[0..8].copy_from_slice(&op.to_le_bytes());
        buf[8..16].copy_from_slice(&u64::from(index).to_le_bytes());
        if op == 0 {
            buf[16..20].copy_from_slice(&((value & 0xFFFF_FFFF) as u32).to_le_bytes());
            buf[24..28].copy_from_slice(&((value >> 32) as u32).to_le_bytes());
        }
        let mut returned = 0u32;
        os(unsafe {
            DeviceIoControl(
                self.handle,
                IOCTL_MSR,
                Some(buf.as_ptr() as *const c_void),
                buf.len() as u32,
                Some(buf.as_mut_ptr() as *mut c_void),
                buf.len() as u32,
                Some(&mut returned),
                None,
            )
        })?;
        let lo = u32::from_le_bytes(buf[16..20].try_into().unwrap());
        let hi = u32::from_le_bytes(buf[24..28].try_into().unwrap());
        Ok(u64::from(lo) | (u64::from(hi) << 32))
    }

    pub fn read_msr(&self, index: u32) -> Result<u64> {
        self.msr(1, index, 0)
    }

    fn write_msr(&self, index: u32, value: u64) -> Result<()> {
        self.msr(0, index, value).map(|_| ())
    }

    /// RAPL birimleri: watt/birim ve saniye/birim.
    fn units(&self) -> Result<(f64, f64)> {
        let u = self.read_msr(MSR_RAPL_POWER_UNIT)?;
        let watt = 0.5f64.powi((u & 0xF) as i32);
        let time = 0.5f64.powi(((u >> 16) & 0xF) as i32);
        Ok((watt, time))
    }

    /// Şu anki paket güç sınırlarını okur.
    pub fn read_limits(&self) -> Result<Limits> {
        let (watt, time) = self.units()?;
        let raw = self.read_msr(MSR_PKG_POWER_LIMIT)?;
        Ok(Limits {
            pl1_w: ((raw & 0x7FFF) as f64 * watt).round() as u32,
            pl2_w: (((raw >> 32) & 0x7FFF) as f64 * watt).round() as u32,
            tau_s: decode_tau((raw >> 17) & 0x7F, time),
            locked: (raw >> 63) & 1 == 1,
        })
    }

    /// Paket güç sınırlarını yazar (oku-değiştir-yaz). PL1/PL2 etkin+clamp, zaman penceresi `tau_s`.
    /// Kilitliyse yazmaz, `Refused` döner.
    pub fn set_limits(&self, pl1_w: u32, pl2_w: u32, tau_s: f64) -> Result<()> {
        let (watt, time) = self.units()?;
        let raw = self.read_msr(MSR_PKG_POWER_LIMIT)?;
        if (raw >> 63) & 1 == 1 {
            return Err(Error::Refused(
                "paket güç limiti firmware tarafından kilitli".into(),
            ));
        }
        let pl1 = ((f64::from(pl1_w) / watt).round() as u64) & 0x7FFF;
        let pl2 = ((f64::from(pl2_w) / watt).round() as u64) & 0x7FFF;
        let win = encode_tau(tau_s, time);
        // PL1: [14:0] güç, 15 etkin, 16 clamp, [23:17] pencere.
        // PL2: [46:32] güç, 47 etkin, 48 clamp, [55:49] pencere. 63 kilit korunur.
        let keep = raw & (1 << 63);
        let new = keep
            | pl1
            | (1 << 15)
            | (1 << 16)
            | (win << 17)
            | (pl2 << 32)
            | (1 << 47)
            | (1 << 48)
            | (win << 49);
        self.write_msr(MSR_PKG_POWER_LIMIT, new)
    }
}

impl Drop for Cpu {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

/// RAPL zaman penceresi kodu → saniye. Kod: [6:5] = Z, [4:0] = Y → `2^Y * (1 + Z/4) * birim`.
fn decode_tau(field: u64, time_unit: f64) -> f64 {
    let y = (field & 0x1F) as i32;
    let z = (field >> 5) & 3;
    2f64.powi(y) * (1.0 + z as f64 / 4.0) * time_unit
}

/// Saniye → RAPL zaman penceresi kodu (7 bit). Y aralığa sıkıştırılır.
fn encode_tau(tau_s: f64, time_unit: f64) -> u64 {
    let ratio = (tau_s / time_unit).max(1.0);
    let y = ratio.log2().floor().clamp(0.0, 31.0) as u64;
    // Z: 2^Y ile 2^(Y+1) arası dörtte birlik en yakın adım.
    let base = 2f64.powi(y as i32) * time_unit;
    let z = (((tau_s / base) - 1.0) * 4.0).round().clamp(0.0, 3.0) as u64;
    (z << 5) | y
}

/// gdrv3 servisi çalışmıyorsa başlatır.
fn ensure_service_running() -> Result<()> {
    unsafe {
        let scm = OpenSCManagerW(None, None, SC_MANAGER_CONNECT)
            .map_err(|e| Error::Os(format!("servis yöneticisi açılamadı: {e}")))?;
        let result = (|| {
            let svc = OpenServiceW(scm, SERVICE, SERVICE_START | SERVICE_QUERY_STATUS)
                .map_err(|e| match e.code().0 as u32 {
                    0x8007_0005 => Error::AccessDenied,
                    0x8007_0424 => Error::NotFound("gdrv3 sürücüsü (GIGABYTE)"),
                    _ => Error::Os(format!("gdrv3 servisi açılamadı: {e}")),
                })?;
            let mut status = SERVICE_STATUS::default();
            let running = QueryServiceStatus(svc, &mut status).is_ok()
                && status.dwCurrentState == SERVICE_RUNNING;
            if !running {
                // Zaten başlıyorsa StartService ERROR_SERVICE_ALREADY_RUNNING döndürebilir; sorun değil.
                if let Err(e) = StartServiceW(svc, None) {
                    if e.code().0 as u32 != 0x8007_0420 {
                        let _ = CloseServiceHandle(svc);
                        return Err(Error::Os(format!("gdrv3 başlatılamadı: {e}")));
                    }
                }
            }
            let _ = CloseServiceHandle(svc);
            Ok(())
        })();
        let _ = CloseServiceHandle(scm);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tau_round_trip() {
        // time_unit ~ 0.000977 s (0.5^10) tipik Intel değeri.
        let unit = 0.5f64.powi(10);
        for &s in &[0.001, 0.008, 0.028, 0.056, 0.1] {
            let code = encode_tau(s, unit);
            let back = decode_tau(code, unit);
            // kodlama kaba; iki kat içinde olmalı.
            assert!(back > s * 0.5 && back < s * 2.0, "{s} -> {back}");
        }
    }

    #[test]
    fn write_value_layout() {
        // 15 bitlik güç alanları ve etkin/clamp bitleri doğru yere gidiyor mu (birim = 0.125 W).
        let watt = 0.125;
        let pl1 = ((65.0f64 / watt).round() as u64) & 0x7FFF;
        assert_eq!(pl1, 520);
        let new: u64 = pl1 | (1 << 15) | (1 << 16);
        assert_eq!(new & 0x7FFF, 520);
        assert_eq!((new >> 15) & 1, 1);
    }
}
