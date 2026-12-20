//! Firmware çağrılarının özellik düzeyinde birleşimi.

use std::thread::sleep;
use std::time::{Duration, SystemTime};

use a16_core::charge::ChargeLimit;
use a16_core::gpu::{
    GpuMode, MuxMode, PowerCtlCapability, GPU_POST_KILL_DELAY_MS, MUX_RAW_MAX, MUX_WRITE_SETTLE_MS,
    NV_DRIVER_READY_MS, NV_OFF_RETRY_DELAY_MS, NV_OFF_SCAN_DELAY_MS, NV_POWER_OFF, NV_POWER_ON,
    NV_POWER_SETTLE_MS, NV_POWER_TOLERANCE_MS,
};
use a16_core::perf::{CpuLimits, PerfMode, FAN_MAX_CALLS};
use a16_core::PowerSource;

use crate::{
    ac_line_online, dgpu_present, gpu_compute_processes, nvidia_dds_enabled, rescan_devices,
    start_nvidia_services, Error, Firmware, GpuProcess, Result,
};

#[derive(Debug)]
pub struct Status {
    pub power_source: PowerSource,
    pub mux: MuxMode,
    pub dgpu_present: bool,
    pub gpu_mode: GpuMode,
    pub power_ctl: PowerCtlCapability,
    pub external_display: bool,
    /// (politika, durdurma yüzdesi) ham değerleri.
    pub charge_raw: (u32, u32),
    pub charge_limit: Option<ChargeLimit>,
    /// (auto, step, fixed) ham fan durumları.
    pub fan_status_raw: (u32, u32, u32),
    pub cpu_temp_c: u32,
    pub fan_rpm: (u32, u32),
}

/// USB-PD ile şarj üretici yazılımında pil sayılır.
pub fn power_source(fw: &Firmware) -> Result<PowerSource> {
    if fw.get("getPdChargeInStatus")? == 1 {
        Ok(PowerSource::UsbPd)
    } else if ac_line_online() {
        Ok(PowerSource::Ac)
    } else {
        Ok(PowerSource::Battery)
    }
}

pub fn status(fw: &Firmware) -> Result<Status> {
    let mux = MuxMode::from_raw(fw.get("GetPEG2orSG2")?);
    let dgpu = dgpu_present()?;
    let charge_raw = (fw.get("GetChargePolicy")?, fw.get("GetChargeStop")?);
    Ok(Status {
        power_source: power_source(fw)?,
        mux,
        dgpu_present: dgpu,
        gpu_mode: GpuMode::from_state(mux, dgpu),
        power_ctl: PowerCtlCapability::from_raw(fw.get("getAiPowerCtlCapability")?),
        external_display: fw.get("getSecondDisplay")? == 1,
        charge_raw,
        charge_limit: ChargeLimit::from_raw(charge_raw.0, charge_raw.1),
        fan_status_raw: (
            fw.get("GetAutoFanStatus")?,
            fw.get("GetStepFanStatus")?,
            fw.get("GetFixedFanStatus")?,
        ),
        cpu_temp_c: fw.get("getCpuTemp")?,
        fan_rpm: (fw.get("getRpm1")?, fw.get("getRpm2")?),
    })
}

pub fn set_charge_limit(fw: &Firmware, limit: ChargeLimit) -> Result<()> {
    let (policy, stop) = limit.to_raw();
    fw.set("SetChargePolicy", policy)?;
    fw.set("SetChargeStop", stop)?;
    Ok(())
}

/// Üretici yazılımının sırasıyla: GPU boost, sonra fan bloğu, sonra CPU güç sınırı.
/// CPU PL1/PL2, GiMATE gibi her profille yazılır (firmware bunu kendisi değiştirmiyor);
/// GIGABYTE'ın gdrv3.sys sürücüsü üzerinden. Sürücü yoksa CPU adımı atlanır, fan/GPU çalışır.
/// Dönen değer gerçekte uygulanan moddur (pilde Performans, Dengeli'ye iner).
/// Fanlar sabitlenmişse profil değişse de sabit kalır.
pub fn set_perf_mode(fw: &Firmware, requested: PerfMode) -> Result<PerfMode> {
    let keep_fan_max = fan_max(fw)?;
    let source = power_source(fw)?;
    let mode = requested.effective(source);
    if dgpu_present()? {
        fw.set("SetNvPowerConfig", mode.nv_boost(source))?;
    }
    let fan = mode.fan_block();
    fw.set("SetFanModeNotify", fan.fan_mode_notify)?;
    fw.set("SetFixedFanStatus", fan.fixed_fan_status)?;
    fw.set("SetStepFanStatus", fan.step_fan_status)?;
    fw.set("SetAutoFanStatus", fan.auto_fan_status)?;
    fw.set("SetNvThermalTarget", fan.nv_thermal_target)?;
    if keep_fan_max {
        // Fan bloğu sabitlemeyi kaldırır; yeniden kurulur.
        set_fan_max(fw, true, mode)?;
    }
    apply_cpu_limits(mode, source)?;
    Ok(mode)
}

/// Profilin CPU güç sınırını gdrv3.sys üzerinden yazar. Sürücü bu makinede yoksa
/// (GIGABYTE sürücüsü kaldırılmışsa) sessizce atlanır — fan/GPU profili yine uygulanır.
/// Kilit gibi gerçek hatalar yukarı taşınır.
///
/// Her zaman "dGPU boşta" değeri yazılır: dGPU'nun yükte olup olmadığını arka plan motoru
/// izler ve gerekiyorsa birkaç saniye içinde `sync_cpu_limits` ile "yükte" değerine geçirir.
fn apply_cpu_limits(mode: PerfMode, source: PowerSource) -> Result<()> {
    let limits = mode.cpu_limits(source, false);
    match crate::cpu::Cpu::open() {
        Ok(cpu) => cpu.set_limits(limits.pl1_w, limits.pl2_w, limits.tau_s),
        Err(Error::NotFound(_)) => Ok(()),
        Err(e) => Err(e),
    }
}

/// CPU sınırını dGPU'nun yük durumuna uydurur: sınır şu an bir profilin "dGPU boşta" değerinde
/// ve dGPU yükteyse aynı profilin "yükte" değerine geçirir, ya da tersi. Yazdıysa profili ve
/// yeni sınırı döndürür.
///
/// Profil, okunan sınırın kendisinden tanınır (saklanan ayardan değil): böylece pencere, komut
/// satırı ya da tuş profili az önce değiştirmişse onların yazdığı değerle yarışılmaz. Tablodaki
/// hiçbir hücreye uymayan sınır (elle yazılmış, firmware öntanımı) olduğu gibi bırakılır.
pub fn sync_cpu_limits(
    cpu: &crate::cpu::Cpu,
    source: PowerSource,
    dgpu_loaded: bool,
) -> Result<Option<(PerfMode, CpuLimits)>> {
    let now = cpu.read_limits()?;
    let Some((mode, column)) = PerfMode::from_cpu_limits(now.pl1_w, now.pl2_w, source) else {
        return Ok(None);
    };
    if column == dgpu_loaded {
        return Ok(None);
    }
    let want = mode.cpu_limits(source, dgpu_loaded);
    cpu.set_limits(want.pl1_w, want.pl2_w, want.tau_s)?;
    Ok(Some((mode, want)))
}

/// Fanlar en yüksek hıza sabitlenmiş mi.
pub fn fan_max(fw: &Firmware) -> Result<bool> {
    Ok(PerfMode::fan_max_active(
        fw.get("GetStepFanStatus")?,
        fw.get("GetFixedFanStatus")?,
    ))
}

/// Fanları en yüksek hıza sabitler ya da denetimi `release_to` modunun eğrisine geri verir.
/// Performans profilini değiştirmez.
pub fn set_fan_max(fw: &Firmware, on: bool, release_to: PerfMode) -> Result<()> {
    if on {
        for (method, value) in FAN_MAX_CALLS {
            fw.set(method, value)?;
        }
    } else {
        for (method, value) in release_to.fan_release_calls() {
            fw.set(method, value)?;
        }
    }
    Ok(())
}

// --- dGPU gücü ---

/// Güç komutundan sonra dGPU'nun görünmesi / kaybolması için en fazla bekleme.
const PRESENCE_POLL_MS: u64 = 500;
const PRESENCE_POLL_TRIES: u32 = 20;

/// Uzun süren geçişte arayüze bildirilen adımlar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DgpuStep {
    /// Önceki güç komutundan bu yana yeterli süre geçmesi bekleniyor (ms).
    WaitingTolerance(u64),
    PowerCommandSent,
    WaitingForDriver,
    ScanningDevices,
    Verifying,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DgpuOutcome {
    /// Zaten istenen durumdaydı; hiçbir şey yazılmadı.
    Unchanged,
    Changed,
    /// dGPU'yu kullanan süreçler var; kapatılmadı.
    Busy(Vec<GpuProcess>),
}

/// Üretici yazılımının kilitleri: yetenek yoksa, MUX okunamıyorsa ya da ayrık moddaysa dokunma.
fn check_can_gate(fw: &Firmware) -> Result<()> {
    if !PowerCtlCapability::from_raw(fw.get("getAiPowerCtlCapability")?).can_gate_dgpu() {
        return Err(Error::Refused(
            "firmware dGPU güç kontrolünü desteklemiyor".into(),
        ));
    }
    let raw = fw.get("GetPEG2orSG2")?;
    if raw > MUX_RAW_MAX {
        return Err(Error::Refused(format!(
            "MUX durumu bilinmiyor (ham değer {raw})"
        )));
    }
    if MuxMode::from_raw(raw) == MuxMode::Discrete {
        return Err(Error::Refused(
            "MUX ayrık modda; dGPU gücü değiştirilemez".into(),
        ));
    }
    Ok(())
}

/// Son güç komutunun zamanı süreçler arasında bir damga dosyasının değişim zamanıyla tutulur.
fn stamp_path() -> std::path::PathBuf {
    std::env::temp_dir().join("a16ctl-nvpower.stamp")
}

fn wait_tolerance(progress: &mut dyn FnMut(DgpuStep)) {
    let elapsed = std::fs::metadata(stamp_path())
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok());
    let tolerance = Duration::from_millis(NV_POWER_TOLERANCE_MS);
    if let Some(remaining) = elapsed.and_then(|e| tolerance.checked_sub(e)) {
        progress(DgpuStep::WaitingTolerance(remaining.as_millis() as u64));
        sleep(remaining);
    }
}

fn send_nv_power(fw: &Firmware, value: u32, progress: &mut dyn FnMut(DgpuStep)) -> Result<()> {
    wait_tolerance(progress);
    // Damga yazılamazsa yalnızca bir sonraki bekleme atlanır; komutu engellemez.
    let _ = std::fs::write(stamp_path(), b"");
    fw.set("SetNvPowerConfig", value)?;
    progress(DgpuStep::PowerCommandSent);
    sleep(Duration::from_millis(NV_POWER_SETTLE_MS));
    Ok(())
}

fn wait_for_presence(want: bool) -> Result<bool> {
    for _ in 0..PRESENCE_POLL_TRIES {
        if dgpu_present()? == want {
            return Ok(true);
        }
        sleep(Duration::from_millis(PRESENCE_POLL_MS));
    }
    Ok(false)
}

pub fn dgpu_power_on(fw: &Firmware, progress: &mut dyn FnMut(DgpuStep)) -> Result<DgpuOutcome> {
    check_can_gate(fw)?;
    if dgpu_present()? {
        return Ok(DgpuOutcome::Unchanged);
    }
    send_nv_power(fw, NV_POWER_ON, progress)?;
    progress(DgpuStep::WaitingForDriver);
    sleep(Duration::from_millis(NV_DRIVER_READY_MS));
    progress(DgpuStep::ScanningDevices);
    rescan_devices()?;
    start_nvidia_services();
    progress(DgpuStep::Verifying);
    if !wait_for_presence(true)? {
        // Üretici yazılımı da aygıt görünmezse bir kez daha tarar.
        rescan_devices()?;
        if !wait_for_presence(true)? {
            return Err(Error::Firmware {
                method: "SetNvPowerConfig".into(),
                detail: "komut gönderildi ama dGPU aygıt listesinde görünmedi".into(),
            });
        }
    }
    Ok(DgpuOutcome::Changed)
}

pub fn dgpu_power_off(fw: &Firmware, progress: &mut dyn FnMut(DgpuStep)) -> Result<DgpuOutcome> {
    check_can_gate(fw)?;
    if fw.get("getSecondDisplay")? == 1 {
        return Err(Error::Refused(
            "harici ekran takılı; dGPU kapatılmaz".into(),
        ));
    }
    if nvidia_dds_enabled() {
        return Err(Error::Refused(
            "iç ekran NVIDIA DDS ile dGPU'ya bağlı".into(),
        ));
    }
    if !dgpu_present()? {
        return Ok(DgpuOutcome::Unchanged);
    }
    let users = dgpu_users()?;
    if !users.is_empty() {
        return Ok(DgpuOutcome::Busy(users));
    }
    send_nv_power(fw, NV_POWER_OFF, progress)?;
    sleep(Duration::from_millis(NV_OFF_SCAN_DELAY_MS));
    progress(DgpuStep::ScanningDevices);
    rescan_devices()?;
    if dgpu_present()? {
        // Üretici yazılımı aygıt hâlâ görünüyorsa komutu bir kez yineler.
        fw.set("SetNvPowerConfig", NV_POWER_OFF)?;
        sleep(Duration::from_millis(NV_OFF_RETRY_DELAY_MS));
    }
    progress(DgpuStep::Verifying);
    if !wait_for_presence(false)? {
        return Err(Error::Firmware {
            method: "SetNvPowerConfig".into(),
            detail: "komut gönderildi ama dGPU aygıt listesinde kaldı".into(),
        });
    }
    Ok(DgpuOutcome::Changed)
}

// --- GPU modu (MUX dahil) ve süreç temizliği ---

/// dGPU'yu kullanan süreçler: Windows'un GPU bellek sayaçlarında görünenler ile
/// üretici yazılımının baktığı `nvidia-smi` listesinin birleşimi.
pub fn dgpu_users() -> Result<Vec<GpuProcess>> {
    let mut users = crate::dgpu_memory_processes()?;
    // nvidia-smi çalışmazsa sayaçların gördüğüyle yetinilir.
    for p in gpu_compute_processes().unwrap_or_default() {
        if p.pid != std::process::id() && users.iter().all(|u| u.pid != p.pid) {
            users.push(p);
        }
    }
    Ok(users)
}

/// Verilen süreçleri sonlandırır; sonlandırılamayanları hatasıyla döndürür.
/// Ardından sürücünün belleği bırakması için üretici yazılımının beklediği kadar bekler.
pub fn terminate_gpu_processes(procs: &[GpuProcess]) -> Vec<(GpuProcess, Error)> {
    let failed: Vec<_> = procs
        .iter()
        .filter_map(|p| {
            crate::terminate_process(p.pid)
                .err()
                .map(|e| (p.clone(), e))
        })
        .collect();
    sleep(Duration::from_millis(GPU_POST_KILL_DELAY_MS));
    failed
}

/// Optimus ile yalnızca iGPU arasındaki canlı geçiş.
pub fn apply_gpu_mode_live(
    fw: &Firmware,
    target: GpuMode,
    progress: &mut dyn FnMut(DgpuStep),
) -> Result<DgpuOutcome> {
    match target {
        GpuMode::Optimus => dgpu_power_on(fw, progress),
        GpuMode::IgpuOnly => dgpu_power_off(fw, progress),
        GpuMode::DgpuOnly => Err(Error::Refused(
            "yalnızca dGPU modu yeniden başlatma gerektirir".into(),
        )),
    }
}

/// Hedef modun MUX değerini yazar; yeniden başlatınca geçerli olur.
///
/// Üretici yazılımı ayrık moda geçerken dGPU gücüne dokunmaz ve firmware'in onu açmasına
/// güvenir. Burada, dGPU kapalıyken ayrık moda geçilecekse önce dGPU açılır; böylece
/// makine, ekranı bağlı olduğu GPU kapalıyken yeniden başlamaz.
pub fn write_mux_for(
    fw: &Firmware,
    target: GpuMode,
    progress: &mut dyn FnMut(DgpuStep),
) -> Result<()> {
    if !PowerCtlCapability::from_raw(fw.get("getAiPowerCtlCapability")?).can_gate_dgpu() {
        return Err(Error::Refused(
            "firmware GPU modu değişimini desteklemiyor".into(),
        ));
    }
    let raw = fw.get("GetPEG2orSG2")?;
    if raw > MUX_RAW_MAX {
        return Err(Error::Refused(format!(
            "MUX durumu bilinmiyor (ham değer {raw})"
        )));
    }
    if target == GpuMode::DgpuOnly && MuxMode::from_raw(raw) != MuxMode::Discrete {
        dgpu_power_on(fw, progress)?;
    }
    fw.set("SetPEG2orSG2", target.mux().to_raw())?;
    sleep(Duration::from_millis(MUX_WRITE_SETTLE_MS));
    Ok(())
}
