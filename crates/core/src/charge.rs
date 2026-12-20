//! Pil şarj limiti: `SetChargePolicy` + `SetChargeStop`.

pub const POLICY_FULL: u32 = 0;
pub const POLICY_CUSTOM_STOP: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChargeLimit {
    Pct60,
    Pct80,
    Full,
}

impl ChargeLimit {
    pub const ALL: [ChargeLimit; 3] = [ChargeLimit::Pct60, ChargeLimit::Pct80, ChargeLimit::Full];

    pub fn percent(self) -> u32 {
        match self {
            ChargeLimit::Pct60 => 60,
            ChargeLimit::Pct80 => 80,
            ChargeLimit::Full => 100,
        }
    }

    pub fn from_percent(pct: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.percent() == pct)
    }

    /// Firmware'e yazılacak (politika, durdurma yüzdesi) çifti.
    pub fn to_raw(self) -> (u32, u32) {
        match self {
            ChargeLimit::Full => (POLICY_FULL, 100),
            other => (POLICY_CUSTOM_STOP, other.percent()),
        }
    }

    /// `GetChargePolicy` / `GetChargeStop` çıktısından. Tanınmayan birleşim `None`.
    pub fn from_raw(policy: u32, stop: u32) -> Option<Self> {
        match (policy, stop) {
            (POLICY_FULL, _) => Some(ChargeLimit::Full),
            (POLICY_CUSTOM_STOP, pct) => Self::from_percent(pct),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_round_trip() {
        for l in ChargeLimit::ALL {
            let (p, s) = l.to_raw();
            assert_eq!(ChargeLimit::from_raw(p, s), Some(l));
        }
    }

    #[test]
    fn observed_readback() {
        // 2026-12-13 canlı okuma: politika 4, durdurma 80.
        assert_eq!(ChargeLimit::from_raw(4, 80), Some(ChargeLimit::Pct80));
        assert_eq!(ChargeLimit::from_raw(4, 73), None);
    }
}
