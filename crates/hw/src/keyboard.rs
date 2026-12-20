//! Klavye aydınlatma denetleyicisi (USB HID feature report).

use std::thread::sleep;
use std::time::Duration;

use a16_core::keyboard::{
    self as proto, Lighting, Report, CMD_GET_FIRMWARE, CMD_GET_POWER_SAVING, COLOR_SETTLE_MS,
    PRODUCT_ID, QUERY_SETTLE_MS, REPORT_LEN, USAGE_PAGE, VENDOR_ID,
};
use hidapi::{HidApi, HidDevice};

use crate::{Error, Result};

pub struct Keyboard {
    dev: HidDevice,
}

impl Keyboard {
    pub fn open() -> Result<Self> {
        let api = HidApi::new()?;
        let info = api
            .device_list()
            .find(|d| {
                d.vendor_id() == VENDOR_ID
                    && d.product_id() == PRODUCT_ID
                    && d.usage_page() == USAGE_PAGE
            })
            .ok_or(Error::NotFound(
                "klavye aydınlatma arayüzü (0414:8105, 0xFF01)",
            ))?;
        Ok(Keyboard {
            dev: info.open_device(&api)?,
        })
    }

    /// Sorgu gönderir ve ham yanıtı döndürür.
    pub fn query(&self, cmd: u8) -> Result<Report> {
        self.dev.send_feature_report(&proto::query(cmd))?;
        sleep(Duration::from_millis(QUERY_SETTLE_MS));
        let mut reply = [0u8; REPORT_LEN];
        let n = self.dev.get_feature_report(&mut reply)?;
        if n != REPORT_LEN {
            return Err(Error::Hid(format!("beklenen {REPORT_LEN} bayt, gelen {n}")));
        }
        Ok(reply)
    }

    pub fn firmware_version(&self) -> Result<u16> {
        Ok(proto::parse_firmware(&self.query(CMD_GET_FIRMWARE)?))
    }

    /// `true`: boşta sönme kapalı (hep açık).
    pub fn always_on(&self) -> Result<bool> {
        Ok(proto::parse_power_saving(
            &self.query(CMD_GET_POWER_SAVING)?,
        ))
    }

    pub fn set_always_on(&self, always_on: bool) -> Result<()> {
        self.dev
            .send_feature_report(&proto::set_power_saving(always_on))?;
        Ok(())
    }

    pub fn apply(&self, lighting: Lighting) -> Result<()> {
        let [color, effect] = lighting.reports();
        self.dev.send_feature_report(&color)?;
        sleep(Duration::from_millis(COLOR_SETTLE_MS));
        self.dev.send_feature_report(&effect)?;
        Ok(())
    }
}
