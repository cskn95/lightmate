//! GPU modu: MUX (`SetPEG2orSG2`) ve dGPU gücü (`SetNvPowerConfig`).

/// `GetPEG2orSG2` değeri.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MuxMode {
    Dynamic,
    Discrete,
    MsHybrid,
}

impl MuxMode {
    /// Üretici yazılımı 1 ve 2 dışındaki her değeri dinamik sayar.
    pub fn from_raw(v: u32) -> Self {
        match v {
            1 => MuxMode::Discrete,
            2 => MuxMode::MsHybrid,
            _ => MuxMode::Dynamic,
        }
    }

    pub fn to_raw(self) -> u32 {
        match self {
            MuxMode::Dynamic => 0,
            MuxMode::Discrete => 1,
            MuxMode::MsHybrid => 2,
        }
    }
}

/// `SetNvPowerConfig` güç kesme/açma değerleri. 0 ve 1 başka anlam taşır (GPU boost).
pub const NV_POWER_OFF: u32 = 3;
pub const NV_POWER_ON: u32 = 4;

/// Açma ile kapama arasında bırakılması gereken en kısa süre (ms).
pub const NV_POWER_TOLERANCE_MS: u64 = 12_000;
/// dGPU açıldıktan sonra sürücünün hazır olması için beklenen süre (ms).
pub const NV_DRIVER_READY_MS: u64 = 7_000;
/// Her `SetNvPowerConfig` çağrısından sonra beklenen süre (ms).
pub const NV_POWER_SETTLE_MS: u64 = 100;
/// Kapatma komutundan sonra aygıt taramasından önce beklenen süre (ms).
pub const NV_OFF_SCAN_DELAY_MS: u64 = 1_000;
/// GPU süreçleri sonlandırıldıktan sonra beklenen süre (ms).
pub const GPU_POST_KILL_DELAY_MS: u64 = 1_000;
/// `SetPEG2orSG2` çağrısından sonra beklenen süre (ms).
pub const MUX_WRITE_SETTLE_MS: u64 = 100;
/// Kapatma komutu yinelendikten sonra beklenen süre (ms).
pub const NV_OFF_RETRY_DELAY_MS: u64 = 500;
/// `GetPEG2orSG2` bu değerin üstündeyse MUX durumu bilinmiyor sayılır.
pub const MUX_RAW_MAX: u32 = 2;

/// `getAiPowerCtlCapability` değeri.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerCtlCapability {
    NotSupported,
    Supported,
    SupportedWithBootSettings,
}

impl PowerCtlCapability {
    pub fn from_raw(v: u32) -> Self {
        match v {
            1 => PowerCtlCapability::Supported,
            2 => PowerCtlCapability::SupportedWithBootSettings,
            _ => PowerCtlCapability::NotSupported,
        }
    }

    pub fn can_gate_dgpu(self) -> bool {
        !matches!(self, PowerCtlCapability::NotSupported)
    }
}

/// Kullanıcıya sunulan üç mod.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuMode {
    DgpuOnly,
    Optimus,
    IgpuOnly,
}

impl GpuMode {
    /// Okunan MUX değeri ve dGPU'nun görünürlüğünden geçerli mod.
    pub fn from_state(mux: MuxMode, dgpu_present: bool) -> Self {
        match (mux, dgpu_present) {
            (MuxMode::Discrete, _) => GpuMode::DgpuOnly,
            (_, true) => GpuMode::Optimus,
            (_, false) => GpuMode::IgpuOnly,
        }
    }

    pub fn mux(self) -> MuxMode {
        match self {
            GpuMode::DgpuOnly => MuxMode::Discrete,
            GpuMode::Optimus | GpuMode::IgpuOnly => MuxMode::Dynamic,
        }
    }

    /// `from` modundan bu moda geçiş yeniden başlatma ister mi?
    pub fn needs_reboot_from(self, from: GpuMode) -> bool {
        self.mux() != from.mux()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observed_state_is_igpu_only() {
        // 2026-12-13 canlı okuma: GetPEG2orSG2 = 0, NVIDIA aygıtı görünmüyor.
        assert_eq!(
            GpuMode::from_state(MuxMode::from_raw(0), false),
            GpuMode::IgpuOnly
        );
    }

    #[test]
    fn reboot_only_across_mux() {
        assert!(!GpuMode::Optimus.needs_reboot_from(GpuMode::IgpuOnly));
        assert!(GpuMode::DgpuOnly.needs_reboot_from(GpuMode::Optimus));
        assert!(GpuMode::IgpuOnly.needs_reboot_from(GpuMode::DgpuOnly));
    }
}

/// Bir moddan diğerine geçişin nasıl uygulanacağı.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuSwitchPlan {
    NoChange,
    /// Yalnızca dGPU gücü değişir; hemen uygulanır.
    Live,
    /// MUX yazılır; yeniden başlatınca geçerli olur.
    Reboot,
}

impl GpuSwitchPlan {
    pub fn between(from: GpuMode, to: GpuMode) -> Self {
        if from == to {
            GpuSwitchPlan::NoChange
        } else if to.needs_reboot_from(from) {
            GpuSwitchPlan::Reboot
        } else {
            GpuSwitchPlan::Live
        }
    }
}

#[cfg(test)]
mod plan_tests {
    use super::*;

    #[test]
    fn plans() {
        use GpuMode::*;
        assert_eq!(
            GpuSwitchPlan::between(Optimus, Optimus),
            GpuSwitchPlan::NoChange
        );
        assert_eq!(
            GpuSwitchPlan::between(IgpuOnly, Optimus),
            GpuSwitchPlan::Live
        );
        assert_eq!(
            GpuSwitchPlan::between(IgpuOnly, DgpuOnly),
            GpuSwitchPlan::Reboot
        );
        assert_eq!(
            GpuSwitchPlan::between(DgpuOnly, IgpuOnly),
            GpuSwitchPlan::Reboot
        );
    }
}
