//! Performans modu: fan profili ve GPU ayarları.

use crate::PowerSource;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerfMode {
    Silent,
    Balanced,
    /// Üretici yazılımındaki adı "Turbo". Fanları sabitlemez; EC'deki en serbest eğriyi yükler.
    Performance,
}

/// Fanları en yüksek hıza sabitleyen çağrılar, gönderim sırasıyla. Bu makinede
/// 2026-11'de FanToggle ile doğrulandı; firmware hız değerini dikkate almıyor,
/// sabit modda hangi değer yazılırsa yazılsın fanlar son hıza çıkıyor.
pub const FAN_MAX_CALLS: [(&str, u32); 5] = [
    ("SetAutoFanStatus", 0),
    ("SetStepFanStatus", 1),
    ("SetFixedFanStatus", 1),
    ("SetFixedFanSpeed", 229),
    ("SetGPUFanDuty", 100),
];

/// Bir profilin CPU güç sınırı (Intel RAPL). Donanıma `a16-hw::cpu` yazar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CpuLimits {
    /// Sürekli güç (PL1), watt.
    pub pl1_w: u32,
    /// Kısa süreli tavan (PL2), watt.
    pub pl2_w: u32,
    /// PL1 zaman penceresi, saniye.
    pub tau_s: f64,
}

/// Tüm profillerde kullanılan PL1 zaman penceresi (firmware öntanımıyla aynı).
const TAU_S: f64 = 56.0;

/// Bir mod için firmware'e gönderilen çağrılar, gönderim sırasıyla.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FanBlock {
    pub fan_mode_notify: u32,
    pub fixed_fan_status: u32,
    pub step_fan_status: u32,
    pub auto_fan_status: u32,
    pub nv_thermal_target: u32,
}

/// dGPU "yük altında" mı? Kullanım yüzdesi örneklerinden, kısa sıçramalarda ve yükleme
/// ekranlarında CPU sınırı gidip gelmesin diye gecikmeli karar verir. GiMATE'in kendi eşiği
/// bilinmiyor; buradaki değerler bizim seçimimiz.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DgpuLoad {
    loaded: bool,
    /// Şu anki durumun tersini gösteren art arda örnek sayısı.
    streak: u32,
}

impl DgpuLoad {
    /// Örnekleme aralığı (saniye); aşağıdaki sayılar buna göre.
    pub const SAMPLE_SECS: u64 = 5;
    /// Kullanım bu yüzdeye ulaşınca "yükte" sayılmaya aday.
    const LOADED_AT_PCT: u32 = 40;
    /// Kullanım bu yüzdenin altına inince "boşta" sayılmaya aday.
    const IDLE_BELOW_PCT: u32 = 15;
    /// Yüke geçiş için art arda örnek (10 sn), boşa dönüş için (30 sn).
    const SAMPLES_TO_LOAD: u32 = 2;
    const SAMPLES_TO_IDLE: u32 = 6;

    pub fn loaded(self) -> bool {
        self.loaded
    }

    /// Yeni bir kullanım örneği (yüzde); dGPU yoksa ya da okunamadıysa `None` (boş sayılır).
    /// Dönen değer güncel durumdur.
    pub fn observe(&mut self, utilization_pct: Option<u32>) -> bool {
        let pct = utilization_pct.unwrap_or(0);
        let (against, needed) = if self.loaded {
            (pct < Self::IDLE_BELOW_PCT, Self::SAMPLES_TO_IDLE)
        } else {
            (pct >= Self::LOADED_AT_PCT, Self::SAMPLES_TO_LOAD)
        };
        self.streak = if against { self.streak + 1 } else { 0 };
        if self.streak >= needed {
            self.loaded = !self.loaded;
            self.streak = 0;
        }
        self.loaded
    }
}

impl PerfMode {
    pub const ALL: [PerfMode; 3] = [PerfMode::Silent, PerfMode::Balanced, PerfMode::Performance];

    /// Pilde ve USB-PD'de Performans yok; üretici yazılımı Dengeli'ye indirir.
    pub fn effective(self, source: PowerSource) -> PerfMode {
        if !source.is_ac() && self == PerfMode::Performance {
            PerfMode::Balanced
        } else {
            self
        }
    }

    /// Performans tuşunun sıradaki modu: Sessiz → Dengeli → Performans → Sessiz.
    /// Bu güç kaynağında kullanılamayan mod atlanır.
    pub fn next_in_cycle(self, source: PowerSource) -> PerfMode {
        let at = Self::ALL.iter().position(|m| *m == self).unwrap_or(0);
        (1..=Self::ALL.len())
            .map(|step| Self::ALL[(at + step) % Self::ALL.len()])
            .find(|m| m.effective(source) == *m)
            .unwrap_or(self)
    }

    pub fn fan_block(self) -> FanBlock {
        let (notify, auto, thermal) = match self {
            PerfMode::Silent => (0, 0, 1),
            PerfMode::Balanced => (1, 0, 0),
            PerfMode::Performance => (2, 1, 0),
        };
        FanBlock {
            fan_mode_notify: notify,
            fixed_fan_status: 0,
            step_fan_status: 0,
            auto_fan_status: auto,
            nv_thermal_target: thermal,
        }
    }

    /// Bu profilin CPU güç sınırı. GiMATE profille birlikte PL yazıyordu; bu makinede
    /// firmware profil değişince PL'yi değiştirmiyor (üç profilde de 80/82 ölçüldü), bu yüzden
    /// bizim yazmamız gerekiyor. Değerler GIGABYTE'ın kendi GA6DVH tablosundan; chassis
    /// termaline göre üretici tarafından ayarlı. Pilde Performans'a ulaşılmaz (önce Dengeli'ye
    /// iner).
    ///
    /// `dgpu_loaded`: tablonun "double" sütunu. dGPU yük altındayken üretici sürekli gücü
    /// (PL1) sert düşürür; Performans'taki 40 W, firmware'in aynı profilde NVIDIA Dynamic
    /// Boost'a verdiği CPU hedefiyle (ATPP 40 W) aynıdır. CPU bu hedefin üstünde kalırsa
    /// Dynamic Boost GPU'dan güç geri alır.
    pub fn cpu_limits(self, source: PowerSource, dgpu_loaded: bool) -> CpuLimits {
        let (pl1_w, pl2_w) = match (self, source.is_ac(), dgpu_loaded) {
            (PerfMode::Silent, true, false) => (45, 65),
            (PerfMode::Silent, true, true) => (20, 65),
            (PerfMode::Silent, false, false) => (45, 45),
            (PerfMode::Silent, false, true) => (15, 30),
            (PerfMode::Balanced, true, false) => (65, 82),
            (PerfMode::Balanced, true, true) => (25, 82),
            (PerfMode::Balanced, false, false) => (65, 65),
            (PerfMode::Balanced, false, true) => (20, 55),
            (PerfMode::Performance, _, false) => (70, 82),
            (PerfMode::Performance, _, true) => (40, 82),
        };
        CpuLimits {
            pl1_w,
            pl2_w,
            tau_s: TAU_S,
        }
    }

    /// Okunan PL1/PL2 hangi profilin hangi sütunu (dGPU boşta / yükte)? Tablodaki hiçbir
    /// hücreye uymuyorsa `None`: değer elle yazılmış ya da firmware öntanımıdır, dokunulmaz.
    pub fn from_cpu_limits(pl1_w: u32, pl2_w: u32, source: PowerSource) -> Option<(PerfMode, bool)> {
        Self::ALL
            .into_iter()
            .flat_map(|mode| [(mode, false), (mode, true)])
            .find(|&(mode, loaded)| {
                let l = mode.cpu_limits(source, loaded);
                (l.pl1_w, l.pl2_w) == (pl1_w, pl2_w)
            })
    }

    /// `SetNvPowerConfig` boost değeri (0/1). Yalnızca dGPU varken gönderilir.
    pub fn nv_boost(self, source: PowerSource) -> u32 {
        u32::from(source.is_ac() && self == PerfMode::Performance)
    }

    /// Fanlar en yüksek hıza sabitlenmiş mi (bkz. `FAN_MAX_CALLS`).
    pub fn fan_max_active(step: u32, fixed: u32) -> bool {
        step == 1 && fixed == 1
    }

    /// Fan sabitlemesi kaldırılırken gönderilecek çağrılar: denetim, bu modun
    /// EC'deki eğrisine geri döner.
    pub fn fan_release_calls(self) -> [(&'static str, u32); 3] {
        let fan = self.fan_block();
        [
            ("SetFixedFanStatus", fan.fixed_fan_status),
            ("SetStepFanStatus", fan.step_fan_status),
            ("SetAutoFanStatus", fan.auto_fan_status),
        ]
    }

    /// Okunan fan durumlarından tahmin. Sessiz ve Dengeli aynı durumları
    /// verdiği için ikisi ayırt edilemez; o durumda `None`.
    pub fn guess_from_fan_status(auto: u32, step: u32, fixed: u32) -> Option<PerfMode> {
        match (auto, step, fixed) {
            (1, 0, 0) => Some(PerfMode::Performance),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn performance_drops_on_battery() {
        assert_eq!(
            PerfMode::Performance.effective(PowerSource::Battery),
            PerfMode::Balanced
        );
        assert_eq!(
            PerfMode::Performance.effective(PowerSource::UsbPd),
            PerfMode::Balanced
        );
        assert_eq!(
            PerfMode::Performance.effective(PowerSource::Ac),
            PerfMode::Performance
        );
        assert_eq!(
            PerfMode::Silent.effective(PowerSource::Battery),
            PerfMode::Silent
        );
    }

    #[test]
    fn cpu_limits_track_mode_and_source() {
        use PerfMode::*;
        // Priz: profil arttıkça sürekli güç artar.
        assert_eq!(Silent.cpu_limits(PowerSource::Ac, false).pl1_w, 45);
        assert_eq!(Balanced.cpu_limits(PowerSource::Ac, false).pl1_w, 65);
        assert_eq!(Performance.cpu_limits(PowerSource::Ac, false).pl1_w, 70);
        // Pilde PL2 kısılır (kısa süreli tavan düşer).
        assert!(
            Silent.cpu_limits(PowerSource::Battery, false).pl2_w
                < Silent.cpu_limits(PowerSource::Ac, false).pl2_w
        );
        assert!(
            Balanced.cpu_limits(PowerSource::Battery, false).pl2_w
                < Balanced.cpu_limits(PowerSource::Ac, false).pl2_w
        );
        // Zaman penceresi her profilde firmware öntanımıyla aynı.
        assert_eq!(Balanced.cpu_limits(PowerSource::Ac, false).tau_s, 56.0);
        for m in PerfMode::ALL {
            for s in [PowerSource::Ac, PowerSource::Battery, PowerSource::UsbPd] {
                let idle = m.cpu_limits(s, false);
                let loaded = m.cpu_limits(s, true);
                // PL1 ≤ PL2 her zaman.
                for l in [idle, loaded] {
                    assert!(l.pl1_w <= l.pl2_w, "{m:?}/{s:?}: {} > {}", l.pl1_w, l.pl2_w);
                }
                // dGPU yükteyken sürekli güç düşer, kısa süreli tavan yükselmez.
                assert!(loaded.pl1_w < idle.pl1_w, "{m:?}/{s:?}");
                assert!(loaded.pl2_w <= idle.pl2_w, "{m:?}/{s:?}");
            }
        }
        // Dynamic Boost'un Performans profilindeki CPU hedefi (ATPP) 40 W.
        assert_eq!(Performance.cpu_limits(PowerSource::Ac, true).pl1_w, 40);
    }

    #[test]
    fn cpu_limits_identify_their_table_cell() {
        // Her hücre kendi (profil, sütun) çiftine geri çözülmeli; yoksa motor yanlış profile yazar.
        for s in [PowerSource::Ac, PowerSource::Battery, PowerSource::UsbPd] {
            for m in PerfMode::ALL {
                // Pilde Performans uygulanmaz; değerleri prizdekiyle aynı kalır.
                for loaded in [false, true] {
                    let l = m.cpu_limits(s, loaded);
                    assert_eq!(
                        PerfMode::from_cpu_limits(l.pl1_w, l.pl2_w, s),
                        Some((m, loaded)),
                        "{m:?}/{s:?}/{loaded}"
                    );
                }
            }
        }
        // Firmware öntanımı ve elle yazılmış değerler tabloda yok.
        assert_eq!(PerfMode::from_cpu_limits(80, 82, PowerSource::Ac), None);
        assert_eq!(PerfMode::from_cpu_limits(55, 82, PowerSource::Ac), None);
        // Prizdeki Dengeli değeri pilde bir hücre değil.
        assert_eq!(PerfMode::from_cpu_limits(65, 82, PowerSource::Battery), None);
    }

    #[test]
    fn dgpu_load_needs_sustained_samples() {
        let mut load = DgpuLoad::default();
        assert!(!load.loaded());
        // Tek sıçrama yetmez.
        assert!(!load.observe(Some(95)));
        assert!(!load.observe(Some(10)));
        assert!(!load.observe(Some(95)));
        // Art arda ikinci yüksek örnekte yüke geçer.
        assert!(load.observe(Some(60)));
        // Ara bölge ve kısa düşüşler (yükleme ekranı) durumu bozmaz.
        for pct in [30, 5, 5, 5, 5, 5, 20] {
            assert!(load.observe(Some(pct)), "{pct}");
        }
        // Art arda altı düşük örnekte (dGPU'nun kaybolması dahil) boşa döner.
        for _ in 0..5 {
            assert!(load.observe(None));
        }
        assert!(!load.observe(Some(0)));
        // Eşiğin altındaki sürekli yük (CPU'ya bağlı oyun) boşta sayılır.
        for _ in 0..10 {
            assert!(!load.observe(Some(39)));
        }
    }

    #[test]
    fn boost_only_performance_on_ac() {
        assert_eq!(PerfMode::Performance.nv_boost(PowerSource::Ac), 1);
        assert_eq!(PerfMode::Performance.nv_boost(PowerSource::Battery), 0);
        assert_eq!(PerfMode::Balanced.nv_boost(PowerSource::Ac), 0);
    }

    #[test]
    fn key_cycle_skips_unavailable_modes() {
        use PerfMode::*;
        let ac = PowerSource::Ac;
        assert_eq!(Silent.next_in_cycle(ac), Balanced);
        assert_eq!(Balanced.next_in_cycle(ac), Performance);
        assert_eq!(Performance.next_in_cycle(ac), Silent);
        let battery = PowerSource::Battery;
        assert_eq!(Silent.next_in_cycle(battery), Balanced);
        assert_eq!(Balanced.next_in_cycle(battery), Silent);
        assert_eq!(Performance.next_in_cycle(battery), Silent);
    }

    #[test]
    fn fan_max_round_trip() {
        // Sabitleme çağrılarının bıraktığı durum "maks" olarak okunmalı,
        // her modun bırakma çağrıları da onu kaldırmalı.
        let get = |calls: &[(&str, u32)], name: &str| calls.iter().find(|c| c.0 == name).unwrap().1;
        assert!(PerfMode::fan_max_active(
            get(&FAN_MAX_CALLS, "SetStepFanStatus"),
            get(&FAN_MAX_CALLS, "SetFixedFanStatus"),
        ));
        for mode in PerfMode::ALL {
            let release = mode.fan_release_calls();
            assert!(!PerfMode::fan_max_active(
                get(&release, "SetStepFanStatus"),
                get(&release, "SetFixedFanStatus"),
            ));
        }
        // Profil okuması sabitleme sırasında yanılmamalı.
        assert_eq!(PerfMode::guess_from_fan_status(0, 1, 1), None);
    }
}
