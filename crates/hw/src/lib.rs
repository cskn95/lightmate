//! Donanım erişimi: firmware (Windows'ta ACPI-WMI) ve klavye (USB HID).

#[cfg(windows)]
pub mod cpu;
#[cfg(windows)]
pub mod desktop;
mod error;
pub mod keyboard;
pub mod laptop;

#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

pub use error::{Error, Result};
#[cfg(windows)]
pub use platform::{
    ac_line_online, apply_exe_icon, dgpu_memory, dgpu_memory_processes, dgpu_present,
    gpu_compute_processes, is_elevated, nvidia_dds_enabled, reboot, relaunch_elevated,
    rescan_devices, start_nvidia_services, terminate_process, watch_firmware_events,
    DgpuLoadMeter, DgpuMemory, Firmware, GpuProcess,
};
