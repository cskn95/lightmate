# LiGHTMATE

An unofficial, lightweight replacement for GIGABYTE's GiMATE on the Gaming A16 Pro, written in Rust.

![Main window](kesif/ekran/ana.png)

> [!WARNING]
> This program writes to the laptop's firmware (ACPI-WMI), to CPU model-specific registers and to
> the discrete GPU's power control. A wrong write can leave the machine without a display or set
> a firmware flag that survives a reboot. It has been tested on **one** machine. Use it at your
> own risk.

This project is not affiliated with or endorsed by GIGABYTE. GiMATE is GIGABYTE's product; the
name is used here only to say what this program replaces. This is an independent
reimplementation.

## Tested hardware

GIGABYTE GAMING A16 PRO DYH (SKU GA6DYH), BIOS FB03, EC 3.2, Windows 11. Other models share parts
of the firmware interface, but nothing else has been tried.

## What it does

- Performance profiles (Sessiz / Dengeli / Performans), including the CPU power limits
  (PL1 / PL2) that go with each profile
- A switch that pins the fans at full speed without changing the profile
- Battery charge limit: 60 %, 80 % or 100 %
- GPU mode: iGPU only, Optimus, or dGPU only (the last one needs a reboot)
- Shows which programs hold dGPU memory and can close them
- Keyboard backlight: colour, effect, brightness, speed
- A background engine that handles the laptop's performance key and app key, with an on-screen
  indicator and a tray icon
- `a16ctl`, a command-line tool that exposes each hardware call on its own

The window and all documentation are in Turkish.

## Why

On the test machine the vendor stack ran 9 processes and took 18.7 GB on disk (measurements in
[kesif/BULGULAR.md](kesif/BULGULAR.md), section 7). This program is two executables of about
9 MB and 0.4 MB, and the engine sleeps until a key is pressed, apart from one GPU-load check
every 5 seconds.

## Status

- **Windows:** working on the test machine.
- **Linux:** not supported yet. The port is planned in stages; see
  [LINUX-PORT-GOREV.md](LINUX-PORT-GOREV.md).

## Build and install (Windows)

Requires a stable Rust toolchain. Everything that touches hardware needs administrator rights.

```powershell
cargo build --workspace --release
```

If the linker fails with `LNK1104`, the project path is too long: point `CARGO_TARGET_DIR` at a
short path.

Install from an elevated PowerShell, giving the folder that holds the two built executables:

```powershell
.\kur.ps1 -Kaynak <target-folder>\release
```

This copies the program to `C:\Program Files\A16Kontrol`, registers a scheduled task that starts
the engine at logon, and creates a desktop shortcut. `.\kur.ps1 -Kaldir` removes all three.

Setting CPU power limits relies on GIGABYTE's signed `gdrv3.sys` driver, which the vendor
software installs. If the driver is missing, that step is skipped and everything else still
works.

GiMATE rewrites its own settings on resume and on power-source changes, so the two should not run
together. `gimate-kapat.ps1` disables GiMATE's services and startup entries without uninstalling
it; `-GeriAl` reverts that.

## Layout

| Path | Contents |
|---|---|
| `crates/core` | Platform-independent types and firmware value tables |
| `crates/hw` | Hardware access: firmware, CPU limits, keyboard, desktop integration |
| `crates/cli` | `a16ctl` |
| `crates/ui` | The window and the background engine (Slint) |
| `kesif/` | Findings from studying the firmware interface, with what was and was not verified |

## License

[MIT](LICENSE)
