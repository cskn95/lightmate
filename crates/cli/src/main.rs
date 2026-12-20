//! Her donanım çağrısını tek tek denemek için komut satırı aracı.

use std::process::ExitCode;

use a16_core::charge::ChargeLimit;
use a16_core::gpu::{GpuMode, MuxMode, PowerCtlCapability};
use a16_core::keyboard::{Effect, Lighting, Rgb, CMD_GET_FIRMWARE, CMD_GET_POWER_SAVING};
use a16_core::perf::PerfMode;
use a16_core::PowerSource;
use a16_hw::keyboard::Keyboard;
use a16_hw::laptop::{DgpuOutcome, DgpuStep};
use a16_hw::{laptop, Firmware};

const USAGE: &str = "\
Kullanım:
  a16ctl status                       Firmware durumunu oku (yönetici gerekir)
  a16ctl charge <60|80|100>           Şarj limitini yaz (yönetici gerekir)
  a16ctl perf <silent|balanced|performance> Performans profilini yaz (yönetici gerekir)
  a16ctl fan <max|auto>               Fanları en yüksek hıza sabitle / profile geri ver (yönetici gerekir)
  a16ctl gpu <on|off>                 dGPU gücünü aç / kapat (yönetici gerekir)
  a16ctl gpu load                     dGPU kullanımını 5 sn izle (motorun baktığı sayaç)
  a16ctl kb info                      Klavye denetleyicisini sorgula
  a16ctl kb set <RRGGBB> [efekt] [parlaklık 0-10] [hız 0-10]
                                      efekt: static, pulse, cycle, rgb-pulse, cycle-pulse
  a16ctl kb off                       Klavye ışığını kapat
  a16ctl kb always-on <on|off>        Boşta sönmeyi kapat / aç\n  a16ctl cpu                CPU güç sınırını göster\n  a16ctl cpu set PL1 PL2 TAU  CPU güç sınırını yaz (watt, saniye)\n";

type CliResult = Result<(), Box<dyn std::error::Error>>;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("hata: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[&str]) -> CliResult {
    match args {
        ["status"] => status(),
        ["charge", pct] => {
            let limit = pct
                .parse()
                .ok()
                .and_then(ChargeLimit::from_percent)
                .ok_or("şarj limiti 60, 80 ya da 100 olmalı")?;
            laptop::set_charge_limit(&Firmware::connect()?, limit)?;
            println!("şarj limiti %{} yazıldı", limit.percent());
            Ok(())
        }
        ["perf", name] => {
            let requested = match *name {
                "silent" => PerfMode::Silent,
                "balanced" => PerfMode::Balanced,
                "performance" => PerfMode::Performance,
                _ => return Err("profil silent, balanced ya da performance olmalı".into()),
            };
            let applied = laptop::set_perf_mode(&Firmware::connect()?, requested)?;
            println!("performans modu yazıldı: {}", perf_name(applied));
            if applied != requested {
                println!("not: pilde Performans yok, Dengeli uygulandı");
            }
            Ok(())
        }
        ["fan", state @ ("max" | "auto")] => {
            let fw = Firmware::connect()?;
            let on = *state == "max";
            // Profil firmware'den tam okunamaz; bırakırken fan durumundan anlaşılan ya da Dengeli.
            let s = laptop::status(&fw)?;
            let (auto, step, fixed) = s.fan_status_raw;
            let release_to =
                PerfMode::guess_from_fan_status(auto, step, fixed).unwrap_or(PerfMode::Balanced);
            laptop::set_fan_max(&fw, on, release_to)?;
            println!(
                "{}",
                if on {
                    "fanlar en yüksek hıza sabitlendi"
                } else {
                    "fan denetimi profile geri verildi"
                }
            );
            Ok(())
        }
        ["gpu", state @ ("on" | "off")] => gpu_power(*state == "on"),
        ["gpu", "load"] => {
            let mut meter = a16_hw::DgpuLoadMeter::open()?;
            for _ in 0..5 {
                std::thread::sleep(std::time::Duration::from_secs(1));
                let started = std::time::Instant::now();
                match meter.sample() {
                    Some(pct) => println!("dGPU kullanımı %{pct} (okuma {:?})", started.elapsed()),
                    None => println!("okunamadı (okuma {:?})", started.elapsed()),
                }
            }
            Ok(())
        }
        ["cpu"] => {
            let cpu = a16_hw::cpu::Cpu::open()?;
            let l = cpu.read_limits()?;
            println!(
                "PL1 {} W, PL2 {} W, pencere {:.3} s{}",
                l.pl1_w,
                l.pl2_w,
                l.tau_s,
                if l.locked { " (KİLİTLİ)" } else { "" }
            );
            // Motor yalnızca profil tablosundaki değerleri dGPU yüküne göre değiştirir.
            let source = laptop::power_source(&Firmware::connect()?)?;
            match PerfMode::from_cpu_limits(l.pl1_w, l.pl2_w, source) {
                Some((mode, loaded)) => println!(
                    "profil değeri: {}, dGPU {}",
                    perf_name(mode),
                    if loaded { "yükte" } else { "boşta" }
                ),
                None => println!("profil tablosunda yok (elle yazılmış ya da firmware öntanımı)"),
            }
            Ok(())
        }
        ["cpu", "set", pl1, pl2, tau] => {
            let pl1: u32 = pl1.parse().map_err(|_| "PL1 bir sayı olmalı")?;
            let pl2: u32 = pl2.parse().map_err(|_| "PL2 bir sayı olmalı")?;
            let tau: f64 = tau.parse().map_err(|_| "pencere bir sayı olmalı")?;
            let cpu = a16_hw::cpu::Cpu::open()?;
            cpu.set_limits(pl1, pl2, tau)?;
            let l = cpu.read_limits()?;
            println!("yazıldı; geri okuma: PL1 {} W, PL2 {} W, pencere {:.3} s", l.pl1_w, l.pl2_w, l.tau_s);
            Ok(())
        }
        ["kb", "info"] => kb_info(),
        ["kb", "off"] => {
            Keyboard::open()?.apply(Lighting::off())?;
            println!("klavye ışığı kapatıldı");
            Ok(())
        }
        ["kb", "always-on", state] => {
            let on = match *state {
                "on" => true,
                "off" => false,
                _ => return Err("on ya da off olmalı".into()),
            };
            Keyboard::open()?.set_always_on(on)?;
            println!("boşta sönme {}", if on { "kapatıldı" } else { "açıldı" });
            Ok(())
        }
        ["kb", "set", color, rest @ ..] if rest.len() <= 3 => {
            let color = Rgb::from_hex(color).ok_or("renk RRGGBB biçiminde olmalı")?;
            let effect = match rest.first() {
                Some(name) => Effect::from_name(name).ok_or("bilinmeyen efekt")?,
                None => Effect::Static,
            };
            let lighting = Lighting {
                effect,
                color,
                brightness: level(rest.get(1), "parlaklık")?,
                speed: level(rest.get(2), "hız")?,
            };
            Keyboard::open()?.apply(lighting)?;
            println!("klavye ayarı gönderildi: {lighting:?}");
            Ok(())
        }
        _ => {
            println!("{USAGE}");
            Ok(())
        }
    }
}

/// Verilmemişse orta seviye (5).
fn level(arg: Option<&&str>, what: &str) -> Result<u8, String> {
    match arg {
        None => Ok(5),
        Some(s) => match s.parse::<u8>() {
            Ok(n) if n <= 10 => Ok(n),
            _ => Err(format!("{what} 0-10 arasında olmalı")),
        },
    }
}

fn perf_name(mode: PerfMode) -> &'static str {
    match mode {
        PerfMode::Silent => "Sessiz",
        PerfMode::Balanced => "Dengeli",
        PerfMode::Performance => "Performans",
    }
}

fn status() -> CliResult {
    let s = laptop::status(&Firmware::connect()?)?;
    let source = match s.power_source {
        PowerSource::Ac => "priz",
        PowerSource::Battery => "pil",
        PowerSource::UsbPd => "USB-PD",
    };
    let mux = match s.mux {
        MuxMode::Dynamic => "dinamik",
        MuxMode::Discrete => "ayrık",
        MuxMode::MsHybrid => "MSHybrid",
    };
    let gpu = match s.gpu_mode {
        GpuMode::DgpuOnly => "yalnızca dGPU",
        GpuMode::Optimus => "Optimus",
        GpuMode::IgpuOnly => "yalnızca iGPU",
    };
    let power_ctl = match s.power_ctl {
        PowerCtlCapability::NotSupported => "yok",
        PowerCtlCapability::Supported => "var",
        PowerCtlCapability::SupportedWithBootSettings => "var (açılış ayarıyla)",
    };
    let charge = match s.charge_limit {
        Some(l) => format!("%{}", l.percent()),
        None => "tanınmayan birleşim".to_string(),
    };
    let (auto, step, fixed) = s.fan_status_raw;
    let perf = match PerfMode::guess_from_fan_status(auto, step, fixed) {
        Some(m) => perf_name(m),
        None => "Sessiz ya da Dengeli (firmware'den ayırt edilemiyor)",
    };
    println!("Güç kaynağı      : {source}");
    println!("GPU modu         : {gpu}");
    println!("  MUX            : {mux}");
    println!("  dGPU görünüyor : {}", yes_no(s.dgpu_present));
    println!("  dGPU güç kont. : {power_ctl}");
    println!("  Harici ekran   : {}", yes_no(s.external_display));
    println!(
        "Şarj limiti      : {charge} (politika {}, durdurma {})",
        s.charge_raw.0, s.charge_raw.1
    );
    println!("Performans modu  : {perf}");
    println!("  Fan durumları  : auto {auto}, step {step}, fixed {fixed}");
    println!("CPU sıcaklığı    : {} °C", s.cpu_temp_c);
    println!("Fan devirleri    : {} / {} RPM", s.fan_rpm.0, s.fan_rpm.1);
    Ok(())
}

fn kb_info() -> CliResult {
    let kb = Keyboard::open()?;
    let fw = kb.query(CMD_GET_FIRMWARE)?;
    let ps = kb.query(CMD_GET_POWER_SAVING)?;
    println!("Firmware sürümü  : {:04X}", kb.firmware_version()?);
    println!(
        "Boşta sönme      : {}",
        if kb.always_on()? {
            "kapalı (hep açık)"
        } else {
            "açık"
        }
    );
    println!("Ham yanıt (80)   : {fw:02X?}");
    println!("Ham yanıt (8A)   : {ps:02X?}");
    Ok(())
}

fn yes_no(b: bool) -> &'static str {
    if b {
        "evet"
    } else {
        "hayır"
    }
}

fn gpu_power(on: bool) -> CliResult {
    let fw = Firmware::connect()?;
    let mut progress = |step: DgpuStep| match step {
        DgpuStep::WaitingTolerance(ms) => {
            println!("önceki güç komutundan sonra {ms} ms bekleniyor")
        }
        DgpuStep::PowerCommandSent => println!("güç komutu gönderildi"),
        DgpuStep::WaitingForDriver => println!("sürücünün hazır olması bekleniyor"),
        DgpuStep::ScanningDevices => println!("aygıtlar taranıyor"),
        DgpuStep::Verifying => println!("doğrulanıyor"),
    };
    let outcome = if on {
        laptop::dgpu_power_on(&fw, &mut progress)?
    } else {
        laptop::dgpu_power_off(&fw, &mut progress)?
    };
    let state = if on { "açık" } else { "kapalı" };
    match outcome {
        DgpuOutcome::Unchanged => println!("dGPU zaten {state}; hiçbir şey yazılmadı"),
        DgpuOutcome::Changed => println!("dGPU şimdi {state}"),
        DgpuOutcome::Busy(procs) => {
            println!("dGPU kapatılmadı; şu süreçler kullanıyor:");
            for p in procs {
                println!("  {} {} ({})", p.pid, p.name, mem(p.memory_mib));
            }
            return Err("önce bu süreçleri kapatın".into());
        }
    }
    Ok(())
}

fn mem(mib: Option<u32>) -> String {
    match mib {
        Some(m) => format!("{m} MiB"),
        None => "bellek bilinmiyor".to_string(),
    }
}
