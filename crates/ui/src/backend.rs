//! Arayüzün donanımla konuştuğu tek yüzey. `Real` bu dizüstünün firmware'ine,
//! `Demo` ise hiçbir donanıma dokunmayan sahte bir makineye gider.

use std::thread::sleep;
use std::time::Duration;

use a16_core::charge::ChargeLimit;
use a16_core::gpu::GpuMode;
use a16_core::keyboard::Lighting;
use a16_core::perf::PerfMode;
use a16_core::PowerSource;
use a16_hw::keyboard::Keyboard;
use a16_hw::laptop::{self, DgpuOutcome, DgpuStep};
use a16_hw::{DgpuMemory, Error, Firmware, GpuProcess, Result};

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub power: PowerSource,
    pub gpu_mode: GpuMode,
    pub gpu_switchable: bool,
    pub charge: Option<ChargeLimit>,
    /// Fan durumları Performans profilini gösteriyor mu (okunabilen tek profil).
    pub performance_fans: bool,
    /// Fanlar en yüksek hıza sabitlenmiş mi.
    pub fan_max: bool,
    pub cpu_temp_c: u32,
    pub fan_rpm: (u32, u32),
    pub vram: Option<DgpuMemory>,
}

pub type Progress<'a> = &'a mut dyn FnMut(DgpuStep);

pub trait Backend {
    fn snapshot(&mut self) -> Result<Snapshot>;
    fn set_perf(&mut self, mode: PerfMode) -> Result<PerfMode>;
    fn set_charge(&mut self, limit: ChargeLimit) -> Result<()>;
    /// Fanları en yüksek hıza sabitler ya da denetimi `release_to` profiline geri verir.
    fn set_fan_max(&mut self, on: bool, release_to: PerfMode) -> Result<()>;
    /// Optimus ile yalnızca iGPU arasındaki, yeniden başlatma gerektirmeyen geçiş.
    fn gpu_live(&mut self, target: GpuMode, progress: Progress) -> Result<DgpuOutcome>;
    /// MUX'u yazar ve bilgisayarı yeniden başlatır.
    fn gpu_reboot(&mut self, target: GpuMode, progress: Progress) -> Result<()>;
    fn dgpu_users(&mut self) -> Result<Vec<GpuProcess>>;
    fn dgpu_memory(&mut self) -> Option<DgpuMemory>;
    /// Sonlandırılamayanları döndürür.
    fn terminate(&mut self, procs: &[GpuProcess]) -> Vec<GpuProcess>;
    /// Klavye denetleyicisi varsa "hep açık" durumunu döndürür.
    fn kb_always_on(&mut self) -> Result<bool>;
    fn kb_set_always_on(&mut self, on: bool) -> Result<()>;
    fn kb_apply(&mut self, lighting: Lighting) -> Result<()>;
}

pub struct Real {
    fw: Firmware,
    kb: Option<Keyboard>,
}

impl Real {
    pub fn connect() -> Result<Self> {
        Ok(Real {
            fw: Firmware::connect()?,
            kb: None,
        })
    }

    /// Klavye tutamacı ilk kullanımda açılır; bir hata sonrası bırakılıp yeniden açılır.
    fn with_kb<T>(&mut self, f: impl FnOnce(&Keyboard) -> Result<T>) -> Result<T> {
        if self.kb.is_none() {
            self.kb = Some(Keyboard::open()?);
        }
        let result = f(self.kb.as_ref().expect("az önce açıldı"));
        if result.is_err() {
            self.kb = None;
        }
        result
    }
}

impl Backend for Real {
    fn snapshot(&mut self) -> Result<Snapshot> {
        let s = laptop::status(&self.fw)?;
        let (auto, step, fixed) = s.fan_status_raw;
        Ok(Snapshot {
            power: s.power_source,
            gpu_mode: s.gpu_mode,
            gpu_switchable: s.power_ctl.can_gate_dgpu(),
            charge: s.charge_limit,
            performance_fans: PerfMode::guess_from_fan_status(auto, step, fixed)
                == Some(PerfMode::Performance),
            fan_max: PerfMode::fan_max_active(step, fixed),
            cpu_temp_c: s.cpu_temp_c,
            fan_rpm: s.fan_rpm,
            vram: if s.dgpu_present {
                self.dgpu_memory()
            } else {
                None
            },
        })
    }

    fn set_perf(&mut self, mode: PerfMode) -> Result<PerfMode> {
        laptop::set_perf_mode(&self.fw, mode)
    }

    fn set_charge(&mut self, limit: ChargeLimit) -> Result<()> {
        laptop::set_charge_limit(&self.fw, limit)
    }

    fn set_fan_max(&mut self, on: bool, release_to: PerfMode) -> Result<()> {
        laptop::set_fan_max(&self.fw, on, release_to)
    }

    fn gpu_live(&mut self, target: GpuMode, progress: Progress) -> Result<DgpuOutcome> {
        laptop::apply_gpu_mode_live(&self.fw, target, progress)
    }

    fn gpu_reboot(&mut self, target: GpuMode, progress: Progress) -> Result<()> {
        laptop::write_mux_for(&self.fw, target, progress)?;
        a16_hw::reboot()
    }

    fn dgpu_users(&mut self) -> Result<Vec<GpuProcess>> {
        laptop::dgpu_users()
    }

    fn dgpu_memory(&mut self) -> Option<DgpuMemory> {
        a16_hw::dgpu_memory().ok().flatten()
    }

    fn terminate(&mut self, procs: &[GpuProcess]) -> Vec<GpuProcess> {
        laptop::terminate_gpu_processes(procs)
            .into_iter()
            .map(|(p, _)| p)
            .collect()
    }

    fn kb_always_on(&mut self) -> Result<bool> {
        self.with_kb(|kb| kb.always_on())
    }

    fn kb_set_always_on(&mut self, on: bool) -> Result<()> {
        self.with_kb(|kb| kb.set_always_on(on))
    }

    fn kb_apply(&mut self, lighting: Lighting) -> Result<()> {
        self.with_kb(|kb| kb.apply(lighting))
    }
}

/// Hiçbir donanıma dokunmayan sahte makine: `--demo` ile arayüzü denemek için.
pub struct Demo {
    power: PowerSource,
    gpu: GpuMode,
    charge: ChargeLimit,
    perf: PerfMode,
    fan_max: bool,
    always_on: bool,
    procs: Vec<GpuProcess>,
}

impl Demo {
    pub fn new() -> Self {
        let proc = |pid, name: &str, mib| GpuProcess {
            pid,
            name: name.into(),
            memory_mib: Some(mib),
        };
        Demo {
            power: PowerSource::Ac,
            gpu: GpuMode::Optimus,
            charge: ChargeLimit::Pct80,
            perf: PerfMode::Balanced,
            fan_max: false,
            always_on: false,
            procs: vec![
                proc(9312, r"C:\llm\llama-server.exe", 11_840),
                proc(
                    4408,
                    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                    612,
                ),
                proc(
                    15720,
                    r"C:\Users\demo\AppData\Local\Discord\Discord.exe",
                    284,
                ),
                proc(
                    2260,
                    r"C:\Program Files\NVIDIA Corporation\NVIDIA App\CEF\NVIDIA Overlay.exe",
                    96,
                ),
            ],
        }
    }

    fn used_mib(&self) -> u32 {
        420 + self.procs.iter().filter_map(|p| p.memory_mib).sum::<u32>()
    }
}

fn pause(ms: u64) {
    sleep(Duration::from_millis(ms));
}

impl Backend for Demo {
    fn snapshot(&mut self) -> Result<Snapshot> {
        Ok(Snapshot {
            power: self.power,
            gpu_mode: self.gpu,
            gpu_switchable: true,
            charge: Some(self.charge),
            performance_fans: !self.fan_max && self.perf == PerfMode::Performance,
            fan_max: self.fan_max,
            cpu_temp_c: 47,
            fan_rpm: match (self.fan_max, self.perf) {
                (true, _) => (5480, 5320),
                (false, PerfMode::Silent) => (0, 0),
                (false, _) => (2140, 2080),
            },
            vram: self.dgpu_memory(),
        })
    }

    fn set_perf(&mut self, mode: PerfMode) -> Result<PerfMode> {
        pause(250);
        self.perf = mode.effective(self.power);
        Ok(self.perf)
    }

    fn set_charge(&mut self, limit: ChargeLimit) -> Result<()> {
        pause(250);
        self.charge = limit;
        Ok(())
    }

    fn set_fan_max(&mut self, on: bool, _release_to: PerfMode) -> Result<()> {
        pause(250);
        self.fan_max = on;
        Ok(())
    }

    fn gpu_live(&mut self, target: GpuMode, progress: Progress) -> Result<DgpuOutcome> {
        if target == self.gpu {
            return Ok(DgpuOutcome::Unchanged);
        }
        if target == GpuMode::IgpuOnly && !self.procs.is_empty() {
            return Ok(DgpuOutcome::Busy(self.procs.clone()));
        }
        progress(DgpuStep::PowerCommandSent);
        pause(600);
        if target == GpuMode::Optimus {
            progress(DgpuStep::WaitingForDriver);
            pause(1800);
        }
        progress(DgpuStep::ScanningDevices);
        pause(700);
        progress(DgpuStep::Verifying);
        pause(400);
        self.gpu = target;
        Ok(DgpuOutcome::Changed)
    }

    fn gpu_reboot(&mut self, target: GpuMode, _progress: Progress) -> Result<()> {
        pause(800);
        self.gpu = target;
        Err(Error::Refused(
            "deneme modunda bilgisayar yeniden başlatılmaz".into(),
        ))
    }

    fn dgpu_users(&mut self) -> Result<Vec<GpuProcess>> {
        pause(300);
        Ok(if self.gpu == GpuMode::IgpuOnly {
            Vec::new()
        } else {
            self.procs.clone()
        })
    }

    fn dgpu_memory(&mut self) -> Option<DgpuMemory> {
        (self.gpu != GpuMode::IgpuOnly).then(|| DgpuMemory {
            used_mib: self.used_mib(),
            total_mib: 16_303,
        })
    }

    fn terminate(&mut self, procs: &[GpuProcess]) -> Vec<GpuProcess> {
        pause(900);
        self.procs.retain(|p| procs.iter().all(|k| k.pid != p.pid));
        Vec::new()
    }

    fn kb_always_on(&mut self) -> Result<bool> {
        Ok(self.always_on)
    }

    fn kb_set_always_on(&mut self, on: bool) -> Result<()> {
        self.always_on = on;
        Ok(())
    }

    fn kb_apply(&mut self, _lighting: Lighting) -> Result<()> {
        Ok(())
    }
}
