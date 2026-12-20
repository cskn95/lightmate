//! Arka plan motoru: pencere kapalıyken de klavyedeki özel tuşları dinler.
//!
//! Oturum açılışında yönetici olarak başlar (`--engine`). Tuşlar için bir olay gelene kadar
//! hiçbir şey yapmadan bekler. Performans tuşu profili sıradakine alır, uygulama tuşu pencereyi
//! açar. Pencere kısayoldan yükseltilmeden açıldığında da pencereyi bu motor başlatır; böylece
//! her açılışta yönetici onayı sorulmaz.
//!
//! Tek yoklama dGPU yüküdür (`watch_dgpu_load`): birkaç saniyede bir kullanım sayacına bakılır
//! ve CPU güç sınırı, üretici yazılımının yaptığı gibi dGPU yükteyken düşürülür.
//!
//! Bir tuş üç yoldan gelebilir: firmware olayı, sıradan tuş basışı ya da klavyenin üreticiye
//! özel HID raporu. Firmware olayları hep dinlenir; diğer ikisi tuş dosyasına göre (`Keys`).

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use a16_core::perf::{DgpuLoad, PerfMode};
use a16_hw::cpu::Cpu;
use a16_hw::desktop::{self, HidReport, InstanceLock, KeyPress, Signal};
use a16_hw::{laptop, DgpuLoadMeter, Firmware};

use crate::settings::{machine_dir, Keys, Settings};

/// Pencerenin tek kopya kilidi ve "öne gel" / "durumu yeniden oku" işaretleri.
pub const UI_LOCK: &str = "Local\\A16Kontrol.Pencere";
pub const UI_SHOW: &str = "Local\\A16Kontrol.Pencere.Goster";
pub const UI_REFRESH: &str = "Local\\A16Kontrol.Pencere.Yenile";
/// Motorun tek kopya kilidi ve dışarıdan verilebilen iki komutu.
const ENGINE_LOCK: &str = "Local\\A16Kontrol.Motor";
pub const ENGINE_OPEN_UI: &str = "Local\\A16Kontrol.Motor.PencereAc";
pub const ENGINE_RELOAD: &str = "Local\\A16Kontrol.Motor.AyarOku";

/// `GB_WMIACPI_Event` kodları (bayt 0). Performans tuşu üretici kodunda doğrulandı;
/// uygulama tuşunun kodu dış kaynaktan, bu yüzden her olay günlüğe de yazılır.
const EVENT_PERF_KEY: u8 = 0xCC;
const EVENT_APP_KEY: u8 = 0xCE;

/// Tuş basılı tutulduğunda ya da aynı basış iki yoldan geldiğinde yinelenen olaylar atlanır.
const KEY_DEBOUNCE: Duration = Duration::from_millis(300);
const EVENT_RETRY: Duration = Duration::from_secs(15);
const LOG_LIMIT_BYTES: u64 = 256 * 1024;

/// Tuş dosyasındaki sıradan tuşlar; kanca bunlara dosya okumadan bakar. 0 = boş yer.
static BOUND_KEYS: [AtomicU32; 8] = [const { AtomicU32::new(0) }; 8];

enum Action {
    FirmwareEvent(Vec<u8>),
    Key(KeyPress),
    Hid(HidReport),
    OpenUi,
    ReloadKeys,
    Note(String),
}

fn log_path() -> PathBuf {
    machine_dir().join("motor-gunluk.txt")
}

/// Günlük yazılamazsa motor çalışmaya devam eder; yalnızca iz kalmaz.
fn log(line: &str) {
    let path = log_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > LOG_LIMIT_BYTES) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{} {line}", desktop::local_timestamp());
    }
}

fn load_keys() -> Keys {
    let keys = Keys::load();
    let mut bound = keys.open.keys().chain(keys.perf.keys());
    for slot in &BOUND_KEYS {
        slot.store(bound.next().unwrap_or(0), Ordering::Relaxed);
    }
    keys
}

fn is_bound(vk: u32) -> bool {
    vk != 0
        && BOUND_KEYS
            .iter()
            .any(|slot| slot.load(Ordering::Relaxed) == vk)
}

fn perf_label(mode: PerfMode) -> &'static str {
    match mode {
        PerfMode::Silent => "Sessiz",
        PerfMode::Balanced => "Dengeli",
        PerfMode::Performance => "Performans",
    }
}

/// Profili sıradakine alır, seçimi kaydeder ve açık pencereye haber verir.
fn cycle_perf(fw: &Firmware) -> a16_hw::Result<PerfMode> {
    let source = laptop::power_source(fw)?;
    let current = Settings::load().perf.unwrap_or(PerfMode::Balanced);
    let applied = laptop::set_perf_mode(fw, current.next_in_cycle(source))?;
    // Pencere bu arada başka bir ayarı kaydetmiş olabilir; dosya yeniden okunur.
    let mut settings = Settings::load();
    settings.perf = Some(applied);
    settings.save();
    Signal::raise(UI_REFRESH);
    Ok(applied)
}

fn open_ui() {
    if Signal::raise(UI_SHOW) {
        return;
    }
    // Motor yükseltilmiş çalıştığı için pencere de onay sorulmadan yükseltilmiş açılır.
    let started = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).spawn());
    if let Err(e) = started {
        log(&format!("pencere başlatılamadı: {e}"));
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .take(16)
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Bütün işler tek iş parçacığında sırayla yapılır: firmware bağlantısı ve günlük burada durur.
fn actions(rx: Receiver<Action>, mut keys: Keys) {
    let mut firmware: Option<Firmware> = None;
    let long_ago = Instant::now()
        .checked_sub(KEY_DEBOUNCE)
        .unwrap_or_else(Instant::now);
    let (mut last_perf, mut last_open) = (long_ago, long_ago);
    // Basılı tutulan tuş günlüğü doldurmasın: art arda gelen aynı satır bir kez yazılır.
    let mut last_line = (String::new(), long_ago);
    let mut log_input = |line: String| {
        if last_line.0 != line || last_line.1.elapsed() > KEY_DEBOUNCE {
            log(&line);
        }
        last_line = (line, Instant::now());
    };

    for action in rx {
        let (perf_key, open_key) = match action {
            Action::Note(note) => {
                log(&note);
                continue;
            }
            Action::ReloadKeys => {
                keys = load_keys();
                desktop::set_input_listening(keys.input());
                log(&format!("tuş ayarları yeniden okundu: {keys:?}"));
                continue;
            }
            Action::OpenUi => (false, true),
            Action::FirmwareEvent(bytes) => {
                log(&format!("firmware olayı: {}", hex(&bytes)));
                (
                    bytes.first() == Some(&EVENT_PERF_KEY),
                    bytes.first() == Some(&EVENT_APP_KEY),
                )
            }
            Action::Key(press) => {
                if keys.listen {
                    log_input(format!(
                        "tuş: vk {:02X} tarama {:02X} win={} shift={} ctrl={} alt={}",
                        press.vk, press.scan, press.win, press.shift, press.ctrl, press.alt
                    ));
                }
                (keys.perf.has_key(press.vk), keys.open.has_key(press.vk))
            }
            Action::Hid(report) => {
                if keys.listen {
                    log_input(format!(
                        "hid: sayfa {:04X} kullanım {:04X} veri {}",
                        report.usage_page,
                        report.usage,
                        hex(&report.data)
                    ));
                }
                (
                    keys.perf.has_hid(report.usage_page, &report.data),
                    keys.open.has_hid(report.usage_page, &report.data),
                )
            }
        };

        if perf_key && last_perf.elapsed() >= KEY_DEBOUNCE {
            last_perf = Instant::now();
            if firmware.is_none() {
                firmware = Firmware::connect()
                    .map_err(|e| log(&format!("firmware: {e:?}")))
                    .ok();
            }
            let result = firmware.as_ref().map(cycle_perf);
            match result {
                Some(Ok(mode)) => {
                    desktop::osd_show("Performans modu", perf_label(mode));
                    log(&format!("performans modu: {}", perf_label(mode)));
                }
                Some(Err(e)) => {
                    // Bağlantı bozulmuş olabilir; bir sonraki basışta yeniden kurulur.
                    firmware = None;
                    desktop::osd_show("Performans modu", "Değiştirilemedi");
                    log(&format!("performans modu değiştirilemedi: {e:?}"));
                }
                None => desktop::osd_show("Performans modu", "Değiştirilemedi"),
            }
        }
        if open_key && last_open.elapsed() >= KEY_DEBOUNCE {
            last_open = Instant::now();
            open_ui();
        }
    }
}

/// dGPU yük altına girince CPU güç sınırını profilin "dGPU yükte" değerine indirir, yük
/// bitince geri alır (değerler ve gerekçe: `PerfMode::cpu_limits`). GiMATE bunu kendi
/// servisiyle yapıyordu; firmware yapmıyor.
///
/// Her örnekte yalnızca kullanım sayacı ve CPU sınırı okunur. Firmware'e (güç kaynağı için)
/// ancak yük durumu, priz durumu ya da sınır değiştiğinde sorulur: profil değişince pencere
/// "boşta" değerini yazar, burada görülür ve dGPU hâlâ yükteyse yeniden indirilir.
fn watch_dgpu_load(tx: Sender<Action>) {
    let note = |text: String| {
        let _ = tx.send(Action::Note(text));
    };
    let mut meter = match DgpuLoadMeter::open() {
        Ok(meter) => meter,
        Err(e) => return note(format!("dGPU yükü izlenemiyor: {e:?}")),
    };
    let mut load = DgpuLoad::default();
    let mut cpu: Option<Cpu> = None;
    let mut firmware: Option<Firmware> = None;
    // Son değerlendirmede görülen (yük, priz, PL1/PL2); aynı kaldıkça yapılacak iş yoktur.
    let mut settled = None;
    // Süren bir hata her örnekte yeniden yazılmasın.
    let mut last_error = String::new();
    let mut report = |text: String| {
        if last_error != text {
            note(text.clone());
            last_error = text;
        }
    };

    loop {
        std::thread::sleep(Duration::from_secs(DgpuLoad::SAMPLE_SECS));
        let loaded = load.observe(meter.sample());

        if cpu.is_none() {
            match Cpu::open() {
                Ok(opened) => cpu = Some(opened),
                // GIGABYTE sürücüsü kurulu değil: CPU sınırı hiç yazılamaz, izlemenin anlamı yok.
                Err(a16_hw::Error::NotFound(what)) => {
                    return note(format!("dGPU yükü izlenmiyor: {what} yok"));
                }
                Err(e) => {
                    report(format!("CPU sınırı açılamadı: {e:?}"));
                    continue;
                }
            }
        }
        let Some(limits) = cpu.as_ref().map(Cpu::read_limits) else {
            continue;
        };
        let limits = match limits {
            Ok(limits) => limits,
            Err(e) => {
                cpu = None;
                report(format!("CPU sınırı okunamadı: {e:?}"));
                continue;
            }
        };
        let state = (loaded, a16_hw::ac_line_online(), (limits.pl1_w, limits.pl2_w));
        if settled == Some(state) {
            continue;
        }

        if firmware.is_none() {
            firmware = Firmware::connect()
                .map_err(|e| report(format!("firmware: {e:?}")))
                .ok();
        }
        let synced = firmware
            .as_ref()
            .zip(cpu.as_ref())
            .map(|(fw, cpu)| laptop::sync_cpu_limits(cpu, laptop::power_source(fw)?, loaded));
        match synced {
            Some(Ok(Some((mode, new)))) => {
                note(format!(
                    "dGPU {}: CPU sınırı {}/{} W ({})",
                    if loaded { "yükte" } else { "boşta" },
                    new.pl1_w,
                    new.pl2_w,
                    perf_label(mode)
                ));
                settled = Some((state.0, state.1, (new.pl1_w, new.pl2_w)));
            }
            Some(Ok(None)) => settled = Some(state),
            Some(Err(e)) => {
                // Bağlantılar bozulmuş olabilir; bir sonraki örnekte yeniden kurulur.
                firmware = None;
                cpu = None;
                report(format!("CPU sınırı dGPU yüküne uydurulamadı: {e:?}"));
            }
            None => {}
        }
    }
}

/// Adlandırılmış bir işareti bekleyip her uyandırılışta bir komut gönderen iş parçacığı.
fn forward_signal(name: &'static str, tx: Sender<Action>, make: fn() -> Action) {
    match Signal::create(name, true) {
        Ok(signal) => {
            std::thread::spawn(move || {
                while signal.wait() {
                    if tx.send(make()).is_err() {
                        return;
                    }
                }
            });
        }
        Err(e) => log(&format!("{name} işareti kurulamadı: {e:?}")),
    }
}

/// Motor şu an çalışıyor mu?
pub fn is_running() -> bool {
    InstanceLock::is_held(ENGINE_LOCK)
}

/// Motor çalışmıyorsa başlatır. Yalnızca yükseltilmiş bir süreçten çağrılır.
pub fn ensure_running() {
    if InstanceLock::acquire(ENGINE_LOCK).is_none() {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).arg("--engine").spawn();
    }
}

pub fn run() {
    if !a16_hw::is_elevated() {
        a16_hw::relaunch_elevated("--engine");
        return;
    }
    let Some(_lock) = InstanceLock::acquire(ENGINE_LOCK) else {
        return;
    };
    desktop::enable_dpi_awareness();
    let keys = load_keys();
    log(&format!(
        "motor başladı: pid {}, {keys:?}",
        std::process::id()
    ));

    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || actions(rx, keys));

    std::thread::spawn({
        let tx = tx.clone();
        move || loop {
            let events = tx.clone();
            let result = a16_hw::watch_firmware_events(move |bytes, raw| {
                let _ = events.send(if bytes.is_empty() {
                    Action::Note(format!("okunamayan firmware olayı: {raw}"))
                } else {
                    Action::FirmwareEvent(bytes.to_vec())
                });
            });
            let _ = tx.send(Action::Note(format!(
                "firmware olayları dinlenemiyor: {result:?}"
            )));
            std::thread::sleep(EVENT_RETRY);
        }
    });
    std::thread::spawn({
        let tx = tx.clone();
        move || watch_dgpu_load(tx)
    });
    forward_signal(ENGINE_OPEN_UI, tx.clone(), || Action::OpenUi);
    forward_signal(ENGINE_RELOAD, tx.clone(), || Action::ReloadKeys);

    // Klavyeden yalnızca tuş dosyasının istediği girdi dinlenir; kanca gerekmiyorsa kurulmaz.
    let reports = tx.clone();
    let result = desktop::run_engine_desktop(
        keys.input(),
        move |press| {
            let _ = tx.send(Action::Key(press));
            // Atanmış tuş yutulur; diğerleri sisteme olduğu gibi geçer.
            is_bound(press.vk)
        },
        move |report| {
            let _ = reports.send(Action::Hid(report));
        },
    );
    // Buraya yalnızca masaüstü döngüsü kurulamazsa gelinir; süreç bitmeden doğrudan yazılır.
    log(&format!("motor durdu: {result:?}"));
}
