//! A16 Pro kontrol: tek pencere. Aynı program `--engine` ile arka plan motoru olarak çalışır
//! (bkz. `engine`); pencere kapatılınca yalnızca o motor kalır.
//! Donanım çağrıları ayrı bir iş parçacığında yapılır; arayüz hiçbir zaman beklemez.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backend;
mod engine;
mod settings;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use a16_core::charge::ChargeLimit;
use a16_core::gpu::{GpuMode, GpuSwitchPlan};
use a16_core::keyboard::{Effect, Lighting, Rgb};
use a16_core::perf::PerfMode;
use a16_core::PowerSource;
use a16_hw::desktop::{self, InstanceLock, Signal, WindowEvent};
use a16_hw::laptop::{DgpuOutcome, DgpuStep};
use a16_hw::{Error, GpuProcess};
use slint::{ComponentHandle, Model, ModelRc, VecModel, Weak};

use backend::{Backend, Demo, Real, Snapshot};
use settings::Settings;

slint::include_modules!();

// Hibrit grafik sürücüleri bu dışa aktarımlara bakar: 0 = tümleşik GPU'yu kullan.
// Pencere dGPU'da açılırsa onu uyanık tutar ve kapatılmasını engellerdi.
#[no_mangle]
#[used]
#[allow(non_upper_case_globals)]
pub static NvOptimusEnablement: u32 = 0;
#[no_mangle]
#[used]
#[allow(non_upper_case_globals)]
pub static AmdPowerXpressRequestHighPerformance: u32 = 0;

/// Sıcaklık, fan ve bellek okumalarının yenilenme aralığı.
const POLL: Duration = Duration::from_secs(3);

const GPU_MODES: [GpuMode; 3] = [GpuMode::IgpuOnly, GpuMode::Optimus, GpuMode::DgpuOnly];
const CHARGE_LIMITS: [ChargeLimit; 3] = [ChargeLimit::Pct60, ChargeLimit::Pct80, ChargeLimit::Full];
const KB_PRESETS: [u32; 8] = [
    0x34FFBE, 0xFFFFFF, 0xFF2A2A, 0xFF8A00, 0xFFD400, 0x2A6BFF, 0xCE00FF, 0xFF3D9A,
];

const DIALOG_REBOOT: i32 = 1;
const DIALOG_GPU_OFF: i32 = 2;
const DIALOG_FREE_VRAM: i32 = 3;

fn index_of<T: PartialEq>(all: &[T], value: T) -> i32 {
    all.iter()
        .position(|v| *v == value)
        .map_or(-1, |i| i as i32)
}

fn pick<T: Copy>(all: &[T], index: i32) -> Option<T> {
    usize::try_from(index)
        .ok()
        .and_then(|i| all.get(i).copied())
}

// --- İş parçacığına giden komutlar, arayüze dönen olaylar ---

enum Cmd {
    /// Açılış denetimi takıldı; kullanıcı yeniden denemek istiyor.
    Retry,
    /// Pencere tepsiye indi ya da geri geldi; gizliyken düzenli okuma yapılmaz.
    Visible(bool),
    /// Durumu şimdi yeniden oku (motor bir şeyi değiştirdi).
    Refresh,
    Perf(PerfMode),
    Charge(ChargeLimit),
    /// Fanları sabitle ya da verilen profilin eğrisine geri ver.
    FanMax {
        on: bool,
        release_to: PerfMode,
    },
    Gpu(GpuMode),
    GpuOffAfterClosing(Vec<GpuProcess>),
    GpuReboot(GpuMode),
    ListVram,
    FreeVram(Vec<GpuProcess>),
    Keyboard(Lighting),
    KbAlwaysOn(bool),
}

enum Event {
    /// Açılış denetiminin bir satırı değişti.
    Check {
        index: usize,
        state: CheckState,
        detail: String,
    },
    /// Açılış denetimi takıldı; pencere denetim ekranında kalır.
    Fatal {
        message: String,
        needs_admin: bool,
    },
    /// Denetim yeniden başlıyor: satırlar sıfırlanır.
    Restarting,
    /// Denetim bitti; pencere açılır.
    Started,
    Snapshot(Result<Snapshot, String>),
    Perf(Result<PerfMode, String>),
    Charge(Result<ChargeLimit, String>),
    FanMax(Result<(), String>),
    GpuProgress(DgpuStep),
    GpuBusy(Vec<GpuProcess>),
    GpuDone(Result<(), String>),
    VramList(Result<Vec<GpuProcess>, String>),
    VramFreed {
        closed: usize,
        failed: Vec<GpuProcess>,
        freed_mib: Option<u32>,
    },
    /// Klavyenin "hep açık" durumu; hata, denetleyiciye ulaşılamadığını gösterir.
    Keyboard(Result<bool, String>),
    KeyboardError(String),
}

fn post(weak: &Weak<App>, event: Event) {
    // Pencere kapandıysa olay sessizce düşer.
    let _ = weak.upgrade_in_event_loop(move |app| on_event(&app, event));
}

fn text(e: Error) -> String {
    e.to_string()
}

fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

fn names(procs: &[GpuProcess]) -> String {
    procs
        .iter()
        .map(|p| file_name(&p.name))
        .collect::<Vec<_>>()
        .join(", ")
}

// --- İş parçacığı ---

/// Açılış denetiminin satırları, ekrandaki sırayla.
const CHECKS: [&str; 4] = [
    "Firmware bağlantısı",
    "Donanım durumu",
    "Klavye ışığı",
    "Arka plan motoru",
];
const CHECK_FIRMWARE: usize = 0;
const CHECK_STATUS: usize = 1;
const CHECK_KEYBOARD: usize = 2;
const CHECK_ENGINE: usize = 3;

/// Bir denetim satırının durumu; sayı değerleri `app.slint` içindeki `Check.state` ile aynıdır.
#[derive(Clone, Copy, PartialEq)]
enum CheckState {
    Waiting = 0,
    Running = 1,
    Passed = 2,
    Warning = 3,
    Failed = 4,
}

fn check(weak: &Weak<App>, index: usize, state: CheckState, detail: impl Into<String>) {
    post(
        weak,
        Event::Check {
            index,
            state,
            detail: detail.into(),
        },
    );
}

/// Açılış denetimi: donanıma bağlanır, ilk durumu okur, klavyeyi ve motoru yoklar. Firmware'e
/// ulaşılamazsa ya da durum okunamazsa hangi satırda takıldığını döndürür; klavye ve motor
/// eksikse pencere yine açılır, satır uyarı olarak kalır.
fn start_up(weak: &Weak<App>, demo: bool) -> Result<Box<dyn Backend>, (usize, Error)> {
    check(weak, CHECK_FIRMWARE, CheckState::Running, "");
    let mut backend: Box<dyn Backend> = if demo {
        Box::new(Demo::new())
    } else {
        Box::new(Real::connect().map_err(|e| (CHECK_FIRMWARE, e))?)
    };
    check(weak, CHECK_FIRMWARE, CheckState::Passed, "bağlandı");

    check(weak, CHECK_STATUS, CheckState::Running, "");
    let snapshot = backend.snapshot().map_err(|e| (CHECK_STATUS, e))?;
    let reading = format!("işlemci {} °C", snapshot.cpu_temp_c);
    check(weak, CHECK_STATUS, CheckState::Passed, reading);

    check(weak, CHECK_KEYBOARD, CheckState::Running, "");
    let keyboard = backend.kb_always_on().map_err(text);
    match &keyboard {
        Ok(_) => check(weak, CHECK_KEYBOARD, CheckState::Passed, "hazır"),
        Err(_) => check(weak, CHECK_KEYBOARD, CheckState::Warning, "bulunamadı"),
    }

    if demo {
        check(weak, CHECK_ENGINE, CheckState::Passed, "deneme modu");
    } else if engine::is_running() {
        check(weak, CHECK_ENGINE, CheckState::Passed, "çalışıyor");
    } else {
        check(weak, CHECK_ENGINE, CheckState::Warning, "çalışmıyor");
    }

    // Pencere açılmadan önce bütün değerler yerinde olsun.
    post(weak, Event::Snapshot(Ok(snapshot)));
    post(weak, Event::Keyboard(keyboard));
    post(weak, Event::Started);
    Ok(backend)
}

fn worker(rx: Receiver<Cmd>, weak: Weak<App>, demo: bool) {
    let mut visible = true;
    let mut backend = loop {
        match start_up(&weak, demo) {
            Ok(backend) => break backend,
            Err((index, e)) => {
                check(&weak, index, CheckState::Failed, "");
                let needs_admin = matches!(e, Error::AccessDenied);
                let message = if needs_admin {
                    "Donanım ayarlarına erişmek için yönetici izni gerekir.".to_string()
                } else if index == CHECK_FIRMWARE {
                    format!("Donanıma bağlanılamadı: {}", text(e))
                } else {
                    format!("Durum okunamadı: {}", text(e))
                };
                post(
                    &weak,
                    Event::Fatal {
                        message,
                        needs_admin,
                    },
                );
            }
        }
        // Kullanıcı "Yeniden dene" diyene kadar beklenir; arada gelen başka komut anlamsızdır.
        loop {
            match rx.recv() {
                Ok(Cmd::Retry) => break,
                Ok(Cmd::Visible(now)) => visible = now,
                Ok(_) => {}
                Err(_) => return,
            }
        }
        post(&weak, Event::Restarting);
    };
    let backend = backend.as_mut();

    let mut queue = VecDeque::new();
    loop {
        if queue.is_empty() {
            // Pencere tepsideyken iş parçacığı komut gelene kadar uyur.
            let next = if visible {
                rx.recv_timeout(POLL)
            } else {
                rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            match next {
                Ok(cmd) => queue.push_back(cmd),
                Err(RecvTimeoutError::Timeout) => {
                    refresh(backend, &weak);
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        queue.extend(rx.try_iter());
        let Some(cmd) = queue.pop_front() else {
            continue;
        };
        // Kaydırıcı sürüklenirken biriken klavye komutlarından yalnızca sonuncusu gönderilir.
        if matches!(cmd, Cmd::Keyboard(_)) && queue.iter().any(|c| matches!(c, Cmd::Keyboard(_))) {
            continue;
        }
        if let Cmd::Visible(now) = cmd {
            if now && !visible {
                refresh(backend, &weak);
            }
            visible = now;
            continue;
        }
        run(backend, &weak, cmd);
    }
}

fn refresh(backend: &mut dyn Backend, weak: &Weak<App>) {
    post(weak, Event::Snapshot(backend.snapshot().map_err(text)));
}

fn run(backend: &mut dyn Backend, weak: &Weak<App>, cmd: Cmd) {
    match cmd {
        Cmd::Perf(mode) => post(weak, Event::Perf(backend.set_perf(mode).map_err(text))),
        // Görünürlük iş parçacığı döngüsünde işlenir.
        Cmd::Visible(_) | Cmd::Retry => {}
        Cmd::Refresh => refresh(backend, weak),
        // Sonuç okumadan önce gönderilir: okuma geldiğinde bekleme bitmiş olur ve
        // firmware'in bildirdiği değer ekrana yansır.
        Cmd::Charge(limit) => {
            let result = backend.set_charge(limit).map(|()| limit).map_err(text);
            post(weak, Event::Charge(result));
            refresh(backend, weak);
        }
        Cmd::FanMax { on, release_to } => {
            let result = backend.set_fan_max(on, release_to).map_err(text);
            post(weak, Event::FanMax(result));
            refresh(backend, weak);
        }
        Cmd::Gpu(target) => gpu_live(backend, weak, target, false),
        Cmd::GpuOffAfterClosing(procs) => {
            let failed = backend.terminate(&procs);
            if failed.is_empty() {
                gpu_live(backend, weak, GpuMode::IgpuOnly, true);
            } else {
                let message = format!("Kapatılamayan uygulama var: {}", names(&failed));
                refresh(backend, weak);
                post(weak, Event::GpuDone(Err(message)));
            }
        }
        Cmd::GpuReboot(target) => {
            let mut progress = |step| post(weak, Event::GpuProgress(step));
            let result = backend.gpu_reboot(target, &mut progress).map_err(text);
            refresh(backend, weak);
            post(weak, Event::GpuDone(result));
        }
        Cmd::ListVram => post(weak, Event::VramList(backend.dgpu_users().map_err(text))),
        Cmd::FreeVram(procs) => {
            let before = backend.dgpu_memory();
            let failed = backend.terminate(&procs);
            let after = backend.dgpu_memory();
            let freed_mib = before
                .zip(after)
                .map(|(b, a)| b.used_mib.saturating_sub(a.used_mib));
            refresh(backend, weak);
            post(
                weak,
                Event::VramFreed {
                    closed: procs.len() - failed.len(),
                    failed,
                    freed_mib,
                },
            );
        }
        Cmd::Keyboard(lighting) => {
            if let Err(e) = backend.kb_apply(lighting) {
                post(weak, Event::KeyboardError(text(e)));
            }
        }
        Cmd::KbAlwaysOn(on) => {
            let result = backend
                .kb_set_always_on(on)
                .and_then(|()| backend.kb_always_on());
            post(weak, Event::Keyboard(result.map_err(text)));
        }
    }
}

/// `after_closing`: kullanıcı uygulamaların kapatılmasını zaten onayladı;
/// hâlâ dGPU'yu kullanan varsa yeniden sormak yerine hata bildirilir.
fn gpu_live(backend: &mut dyn Backend, weak: &Weak<App>, target: GpuMode, after_closing: bool) {
    let mut progress = |step| post(weak, Event::GpuProgress(step));
    let outcome = backend.gpu_live(target, &mut progress);
    refresh(backend, weak);
    post(
        weak,
        match outcome {
            Ok(DgpuOutcome::Busy(procs)) if !after_closing => Event::GpuBusy(procs),
            Ok(DgpuOutcome::Busy(procs)) => Event::GpuDone(Err(format!(
                "dGPU kapatılmadı; hâlâ kullanan uygulama var: {}",
                names(&procs)
            ))),
            Ok(_) => Event::GpuDone(Ok(())),
            Err(e) => Event::GpuDone(Err(text(e))),
        },
    );
}

// --- Arayüz iş parçacığının durumu ---

struct UiState {
    tx: Sender<Cmd>,
    settings: Settings,
    gpu_mode: Option<GpuMode>,
    /// Onay penceresinde listelenen süreçler ve (yeniden başlatma için) hedef mod.
    dialog_procs: Vec<GpuProcess>,
    dialog_target: Option<GpuMode>,
    proc_rows: Rc<VecModel<ProcRow>>,
    check_rows: Rc<VecModel<Check>>,
}

thread_local! {
    static STATE: RefCell<Option<UiState>> = const { RefCell::new(None) };
}

fn state<T>(f: impl FnOnce(&mut UiState) -> T) -> T {
    STATE.with(|s| {
        f(s.borrow_mut()
            .as_mut()
            .expect("durum pencereden önce kurulur"))
    })
}

fn send(cmd: Cmd) {
    // İş parçacığı donanıma bağlanamadıysa pencere zaten kilitlidir.
    let _ = state(|s| s.tx.send(cmd));
}

fn say(app: &App, message: impl Into<slint::SharedString>) {
    app.set_message(message.into());
    app.set_message_is_error(false);
}

fn fail(app: &App, message: impl Into<slint::SharedString>) {
    app.set_message(message.into());
    app.set_message_is_error(true);
}

fn gb(mib: u32) -> String {
    format!("{:.1}", f64::from(mib) / 1024.0).replace('.', ",")
}

fn memory_text(mib: Option<u32>) -> String {
    match mib {
        Some(m) if m >= 1024 => format!("{} GB", gb(m)),
        Some(m) => format!("{m} MB"),
        None => String::new(),
    }
}

fn gpu_note(mode: GpuMode) -> &'static str {
    match mode {
        GpuMode::IgpuOnly => "dGPU kapalı, güç çekmiyor. Yalnızca dGPU'ya geçiş yeniden başlatma ister.",
        GpuMode::Optimus => {
            "dGPU yalnızca onu isteyen uygulamalarda çalışır. Yalnızca dGPU'ya geçiş yeniden başlatma ister."
        }
        GpuMode::DgpuOnly => "Ekran doğrudan dGPU'ya bağlı. Başka bir moda geçiş yeniden başlatma ister.",
    }
}

fn step_note(step: DgpuStep) -> &'static str {
    match step {
        DgpuStep::WaitingTolerance(_) => "Önceki geçişin bitmesi bekleniyor…",
        DgpuStep::PowerCommandSent => "Güç komutu gönderildi…",
        DgpuStep::WaitingForDriver => "Sürücünün yüklenmesi bekleniyor…",
        DgpuStep::ScanningDevices => "Aygıtlar taranıyor…",
        DgpuStep::Verifying => "Doğrulanıyor…",
    }
}

fn show_procs(app: &App, procs: Vec<GpuProcess>) {
    let rows: Vec<ProcRow> = procs
        .iter()
        .map(|p| ProcRow {
            pid: p.pid as i32,
            name: file_name(&p.name).into(),
            memory: memory_text(p.memory_mib).into(),
            checked: true,
        })
        .collect();
    state(|s| {
        s.proc_rows.set_vec(rows);
        s.dialog_procs = procs;
    });
    let _ = app;
}

fn open_dialog(app: &App, kind: i32, title: &str, body: &str, confirm: &str) {
    app.set_dialog_title(title.into());
    app.set_dialog_body(body.into());
    app.set_dialog_confirm(confirm.into());
    app.set_dialog(kind);
}

fn on_event(app: &App, event: Event) {
    match event {
        Event::Check {
            index,
            state: now,
            detail,
        } => set_check(app, index, now, &detail),
        Event::Fatal {
            message,
            needs_admin,
        } => {
            app.set_ready(false);
            app.set_gpu_enabled(false);
            app.set_needs_admin(needs_admin);
            app.set_startup_error(message.into());
            app.set_startup(2);
        }
        Event::Restarting => reset_checks(app),
        Event::Started => app.set_startup(1),
        Event::Snapshot(Err(message)) => fail(app, format!("Durum okunamadı: {message}")),
        Event::Snapshot(Ok(snap)) => apply_snapshot(app, &snap),
        Event::Perf(result) => {
            app.set_perf_pending(-1);
            match result {
                Ok(applied) => {
                    app.set_perf(index_of(&PerfMode::ALL, applied));
                    state(|s| {
                        s.settings.perf = Some(applied);
                        s.settings.save();
                    });
                }
                Err(message) => fail(app, format!("Performans modu değiştirilemedi: {message}")),
            }
        }
        Event::Charge(result) => {
            app.set_charge_pending(-1);
            match result {
                Ok(applied) => app.set_charge(index_of(&CHARGE_LIMITS, applied)),
                Err(message) => fail(app, format!("Şarj sınırı değiştirilemedi: {message}")),
            }
        }
        Event::FanMax(result) => {
            // Anahtarın gerçek konumu bu olayın hemen ardından gelen okumayla yerine oturur.
            app.set_fan_max_pending(false);
            if let Err(message) = result {
                fail(app, format!("Fanlar ayarlanamadı: {message}"));
            }
        }
        Event::GpuProgress(step) => app.set_gpu_note(step_note(step).into()),
        Event::GpuBusy(procs) => {
            app.set_gpu_pending(-1);
            show_procs(app, procs);
            open_dialog(
                app,
                DIALOG_GPU_OFF,
                "dGPU'yu kullanan uygulamalar kapatılsın mı?",
                "dGPU kapanmadan önce bu uygulamalar sonlandırılır. Kaydedilmemiş işler kaybolur.",
                "Kapat ve dGPU'yu kapat",
            );
        }
        Event::GpuDone(result) => {
            app.set_gpu_pending(-1);
            if let Some(mode) = state(|s| s.gpu_mode) {
                app.set_gpu_note(gpu_note(mode).into());
            }
            match result {
                Ok(()) => say(app, ""),
                Err(message) => fail(app, format!("Grafik modu değiştirilemedi: {message}")),
            }
        }
        Event::VramList(result) => {
            app.set_vram_busy(false);
            match result {
                Err(message) => fail(
                    app,
                    format!("dGPU'yu kullanan uygulamalar okunamadı: {message}"),
                ),
                Ok(procs) if procs.is_empty() => say(app, "dGPU'da bellek tutan uygulama yok."),
                Ok(procs) => {
                    show_procs(app, procs);
                    open_dialog(
                        app,
                        DIALOG_FREE_VRAM,
                        "Bu uygulamalar kapatılsın mı?",
                        "Seçili uygulamalar sonlandırılır ve tuttukları dGPU belleği boşalır. Kaydedilmemiş işler kaybolur.",
                        "Seçilenleri kapat",
                    );
                }
            }
        }
        Event::VramFreed {
            closed,
            failed,
            freed_mib,
        } => {
            app.set_vram_busy(false);
            let freed = match freed_mib {
                Some(mib) if mib > 0 => format!(", {} boşaldı", memory_text(Some(mib))),
                _ => String::new(),
            };
            if failed.is_empty() {
                say(app, format!("{closed} uygulama kapatıldı{freed}."));
            } else {
                fail(
                    app,
                    format!(
                        "{closed} uygulama kapatıldı{freed}. Kapatılamayan: {}",
                        names(&failed)
                    ),
                );
            }
        }
        Event::Keyboard(Ok(always_on)) => {
            app.set_kb_available(true);
            app.set_kb_always_on(always_on);
        }
        Event::Keyboard(Err(message)) => {
            app.set_kb_available(false);
            fail(app, format!("Klavye ışığına ulaşılamadı: {message}"));
        }
        Event::KeyboardError(message) => fail(app, format!("Klavye ışığı ayarlanamadı: {message}")),
    }
}

fn set_check(app: &App, index: usize, now: CheckState, detail: &str) {
    let rows = state(|s| s.check_rows.clone());
    let Some(mut row) = rows.row_data(index) else {
        return;
    };
    row.state = now as i32;
    row.detail = detail.into();
    rows.set_row_data(index, row);
    let settled = rows
        .iter()
        .filter(|r| r.state >= CheckState::Passed as i32)
        .count();
    app.set_startup_progress(settled as f32 / rows.row_count().max(1) as f32);
}

fn reset_checks(app: &App) {
    let rows = CHECKS.map(|label| Check {
        label: label.into(),
        detail: "".into(),
        state: CheckState::Waiting as i32,
    });
    state(|s| s.check_rows.set_vec(rows.to_vec()));
    app.set_startup_progress(0.0);
    app.set_startup_error("".into());
    app.set_startup(0);
}

fn apply_snapshot(app: &App, snap: &Snapshot) {
    app.set_ready(true);
    app.set_needs_admin(false);
    app.set_power_text(
        match snap.power {
            PowerSource::Ac => "Prizde",
            PowerSource::Battery => "Pilde",
            PowerSource::UsbPd => "USB-C ile şarjda",
        }
        .into(),
    );
    app.set_on_battery(!snap.power.is_ac());
    app.set_temp_text(format!("{} °C", snap.cpu_temp_c).into());
    app.set_fan_text(
        match snap.fan_rpm {
            (0, 0) => "duruyor".to_string(),
            (a, b) => format!("{a} / {b} dev/dk"),
        }
        .into(),
    );

    state(|s| s.gpu_mode = Some(snap.gpu_mode));
    app.set_gpu_mode(index_of(&GPU_MODES, snap.gpu_mode));
    app.set_gpu_enabled(snap.gpu_switchable);
    if app.get_gpu_pending() < 0 {
        app.set_gpu_note(
            if snap.gpu_switchable {
                gpu_note(snap.gpu_mode)
            } else {
                "Bu firmware grafik modunu değiştirmeyi desteklemiyor."
            }
            .into(),
        );
    }
    app.set_dgpu_on(snap.vram.is_some());
    match snap.vram {
        Some(v) => {
            app.set_vram_text(format!("{} / {} GB", gb(v.used_mib), gb(v.total_mib)).into());
            app.set_vram_ratio(v.used_mib as f32 / v.total_mib.max(1) as f32);
        }
        None => {
            app.set_vram_text("".into());
            app.set_vram_ratio(0.0);
        }
    }

    if !app.get_fan_max_pending() {
        app.set_fan_max(snap.fan_max);
    }
    if app.get_charge_pending() < 0 {
        app.set_charge(snap.charge.map_or(-1, |c| index_of(&CHARGE_LIMITS, c)));
    }
    if app.get_perf_pending() < 0 {
        // Firmware'den yalnızca Performans anlaşılır; Sessiz ile Dengeli için son seçim esas
        // alınır. Fanlar sabitken profil hiç okunamaz, o zaman da son seçime güvenilir.
        let saved = state(|s| s.settings.perf);
        let perf = match (snap.fan_max, snap.performance_fans, saved) {
            (true, _, saved) => saved,
            (false, true, _) => Some(PerfMode::Performance),
            (false, false, Some(PerfMode::Performance)) => None,
            (false, false, saved) => saved,
        };
        app.set_perf(perf.map_or(-1, |p| index_of(&PerfMode::ALL, p)));
    }
}

// --- Kullanıcı eylemleri ---

fn color(rgb: Rgb) -> slint::Color {
    slint::Color::from_rgb_u8(rgb.r, rgb.g, rgb.b)
}

fn hex(rgb: Rgb) -> String {
    format!("{:02X}{:02X}{:02X}", rgb.r, rgb.g, rgb.b)
}

/// Penceredeki klavye denetimlerinden görünümü okur, saklar ve klavyeye gönderir.
fn keyboard_changed(app: &App) {
    let c = app.get_kb_color();
    let rgb = Rgb {
        r: c.red(),
        g: c.green(),
        b: c.blue(),
    };
    app.set_kb_hex(hex(rgb).into());
    let lighting = Lighting {
        effect: pick(&Effect::ALL, app.get_kb_effect()).unwrap_or(Effect::Static),
        color: rgb,
        brightness: app.get_kb_brightness().clamp(0, 10) as u8,
        speed: app.get_kb_speed().clamp(0, 10) as u8,
    };
    let lit = app.get_kb_lit();
    state(|s| {
        s.settings.kb = lighting;
        s.settings.kb_lit = lit;
        s.settings.save();
    });
    send(Cmd::Keyboard(if lit { lighting } else { Lighting::off() }));
}

fn pick_gpu(app: &App, index: i32) {
    let (Some(target), Some(current)) = (pick(&GPU_MODES, index), state(|s| s.gpu_mode)) else {
        return;
    };
    match GpuSwitchPlan::between(current, target) {
        GpuSwitchPlan::NoChange => {}
        GpuSwitchPlan::Live => {
            app.set_gpu_pending(index);
            say(app, "");
            send(Cmd::Gpu(target));
        }
        GpuSwitchPlan::Reboot => {
            state(|s| {
                s.dialog_target = Some(target);
                s.dialog_procs.clear();
                s.proc_rows.set_vec(Vec::new());
            });
            let (title, body) = match target {
                GpuMode::DgpuOnly => (
                    "Yalnızca dGPU moduna geçilsin mi?",
                    "Ekran doğrudan dGPU'ya bağlanır. Değişiklik bilgisayar yeniden başlayınca geçerli olur; açık işlerinizi kaydedin.",
                ),
                GpuMode::Optimus => (
                    "Optimus moduna geçilsin mi?",
                    "Ekran yeniden iGPU'ya bağlanır. Değişiklik bilgisayar yeniden başlayınca geçerli olur; açık işlerinizi kaydedin.",
                ),
                GpuMode::IgpuOnly => (
                    "Yalnızca iGPU moduna geçilsin mi?",
                    "Ekran yeniden iGPU'ya bağlanır. Değişiklik bilgisayar yeniden başlayınca geçerli olur; açık işlerinizi kaydedin. Açılışta dGPU hâlâ açıksa bu modu bir kez daha seçin.",
                ),
            };
            open_dialog(app, DIALOG_REBOOT, title, body, "Yeniden başlat");
        }
    }
}

fn dialog_confirmed(app: &App) {
    let kind = app.get_dialog();
    app.set_dialog(0);
    match kind {
        DIALOG_REBOOT => {
            let Some(target) = state(|s| s.dialog_target.take()) else {
                return;
            };
            app.set_gpu_pending(index_of(&GPU_MODES, target));
            app.set_gpu_note("Ayar yazılıyor; bilgisayar yeniden başlayacak…".into());
            send(Cmd::GpuReboot(target));
        }
        DIALOG_GPU_OFF => {
            app.set_gpu_pending(index_of(&GPU_MODES, GpuMode::IgpuOnly));
            app.set_gpu_note("Uygulamalar kapatılıyor…".into());
            send(Cmd::GpuOffAfterClosing(state(|s| {
                std::mem::take(&mut s.dialog_procs)
            })));
        }
        DIALOG_FREE_VRAM => {
            let chosen: Vec<GpuProcess> = state(|s| {
                let procs = std::mem::take(&mut s.dialog_procs);
                let rows = &s.proc_rows;
                procs
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| rows.row_data(*i).is_some_and(|r| r.checked))
                    .map(|(_, p)| p)
                    .collect()
            });
            if !chosen.is_empty() {
                app.set_vram_busy(true);
                say(app, "Uygulamalar kapatılıyor…");
                send(Cmd::FreeVram(chosen));
            }
        }
        _ => {}
    }
}

fn wire(app: &App) {
    let weak = app.as_weak();
    let with_app = move |f: fn(&App)| {
        let weak = weak.clone();
        move || {
            if let Some(app) = weak.upgrade() {
                f(&app);
            }
        }
    };

    app.on_pick_gpu({
        let weak = app.as_weak();
        move |i| {
            if let Some(app) = weak.upgrade() {
                pick_gpu(&app, i);
            }
        }
    });
    app.on_pick_perf({
        let weak = app.as_weak();
        move |i| {
            if let (Some(app), Some(mode)) = (weak.upgrade(), pick(&PerfMode::ALL, i)) {
                app.set_perf_pending(i);
                say(&app, "");
                send(Cmd::Perf(mode));
            }
        }
    });
    app.on_pick_charge({
        let weak = app.as_weak();
        move |i| {
            if let (Some(app), Some(limit)) = (weak.upgrade(), pick(&CHARGE_LIMITS, i)) {
                app.set_charge_pending(i);
                say(&app, "");
                send(Cmd::Charge(limit));
            }
        }
    });
    app.on_fan_max_toggled({
        let weak = app.as_weak();
        move |on| {
            let Some(app) = weak.upgrade() else { return };
            app.set_fan_max_pending(true);
            say(&app, "");
            // Bırakırken denetim, pencerede seçili profile döner; profil bilinmiyorsa Dengeli'ye.
            let release_to = pick(&PerfMode::ALL, app.get_perf()).unwrap_or(PerfMode::Balanced);
            send(Cmd::FanMax { on, release_to });
        }
    });
    app.on_kb_changed(with_app(keyboard_changed));
    app.on_kb_hex_entered({
        let weak = app.as_weak();
        move |entered| {
            let Some(app) = weak.upgrade() else { return };
            match Rgb::from_hex(entered.trim()) {
                Some(rgb) => {
                    app.set_kb_color(color(rgb));
                    keyboard_changed(&app);
                }
                None => {
                    fail(
                        &app,
                        "Renk altı haneli onaltılık bir değer olmalı, örneğin 34FFBE.",
                    );
                    let c = app.get_kb_color();
                    app.set_kb_hex(
                        hex(Rgb {
                            r: c.red(),
                            g: c.green(),
                            b: c.blue(),
                        })
                        .into(),
                    );
                }
            }
        }
    });
    app.on_kb_always_on_toggled(|on| send(Cmd::KbAlwaysOn(on)));
    app.on_free_vram(with_app(|app| {
        app.set_vram_busy(true);
        say(app, "");
        send(Cmd::ListVram);
    }));
    app.on_dialog_confirmed(with_app(dialog_confirmed));
    app.on_dialog_cancelled(with_app(|app| app.set_dialog(0)));
    app.on_toggle_proc({
        let weak = app.as_weak();
        move |i| {
            // dGPU kapatılırken listedekilerin hepsi kapanmak zorundadır; seçim yalnızca
            // bellek boşaltmada yapılır.
            if weak
                .upgrade()
                .is_some_and(|app| app.get_dialog() == DIALOG_FREE_VRAM)
            {
                state(|s| {
                    if let Some(mut row) = s.proc_rows.row_data(i as usize) {
                        row.checked = !row.checked;
                        s.proc_rows.set_row_data(i as usize, row);
                    }
                });
            }
        }
    });
    app.on_retry(|| send(Cmd::Retry));
    app.on_elevate(|| {
        if a16_hw::relaunch_elevated("") {
            let _ = slint::quit_event_loop();
        }
    });
}

/// Pencere olay döngüsü içinde oluşur ve tutamacı hemen hazır olmaz; tutamaç alınana kadar
/// kısa aralıklarla denenir (en fazla ~2 sn). Alınınca simge atanır, pencere tepsiye bağlanır
/// ve öne getirilir (motorun açtığı pencere kendiliğinden öne gelmez).
fn attach_window(app: &App) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let weak = app.as_weak();
    let timer = Rc::new(slint::Timer::default());
    let mut tries_left = 40;
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(50), {
        let timer = timer.clone();
        move || {
            tries_left -= 1;
            let Some(app) = weak.upgrade() else {
                return timer.stop();
            };
            let handle = app.window().window_handle();
            if let Ok(RawWindowHandle::Win32(win)) = handle.window_handle().map(|h| h.as_raw()) {
                let hwnd = win.hwnd.get();
                a16_hw::apply_exe_icon(hwnd);
                let tx = state(|s| s.tx.clone());
                // Tepsi kurulamazsa pencere olağan biçimde görev çubuğuna küçülür.
                let _ = desktop::tray_on_minimize(hwnd, "A16 Pro Kontrol", move |event| {
                    let _ = match event {
                        WindowEvent::Hidden => tx.send(Cmd::Visible(false)).is_ok(),
                        WindowEvent::Shown => tx.send(Cmd::Visible(true)).is_ok(),
                        WindowEvent::QuitRequested => slint::quit_event_loop().is_ok(),
                    };
                });
                desktop::show_main_window();
                timer.stop();
            } else if tries_left == 0 {
                timer.stop();
            }
        }
    });
}

/// Pencere işlemciyle (yazılım çizicisi) çizilir, hiçbir ekran kartına bağlanmaz. GPU'lu çizici
/// Optimus'ta dGPU'ya düşebiliyordu: bu program dGPU'yu kapattığında kendi çizim bağlamı ölüyor,
/// pencere ekranda boş bir çerçeve olarak kalıyordu; ayrıca dGPU'yu boş yere uyanık tutuyordu.
/// Ölçüm (1440×930): tam kare ~10 ms, GPU'lu çiziciyle aynı düzeyde; bellek 129 MB yerine 25 MB.
fn select_renderer() {
    if std::env::var_os("SLINT_BACKEND").is_some() {
        return;
    }
    let _ = slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select();
}

fn main() -> Result<(), slint::PlatformError> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--engine") {
        engine::run();
        return Ok(());
    }
    let demo = args.iter().any(|a| a == "--demo");
    let elevated = a16_hw::is_elevated();

    if !demo {
        // Pencere zaten açıksa (tepside de olsa) o öne gelir.
        if Signal::raise(engine::UI_SHOW) {
            return Ok(());
        }
        // Firmware arayüzü yönetici ister. Motor çalışıyorsa pencereyi o açar ve onay
        // sorulmaz; çalışmıyorsa yükseltilmiş kopya onayla açılır. İkisinde de bu kopya kapanır.
        if !elevated && (Signal::raise(engine::ENGINE_OPEN_UI) || a16_hw::relaunch_elevated("")) {
            return Ok(());
        }
    }
    // Tek kopya: yalnızca gerçek (yükseltilmiş) pencere kilidi tutar ve "öne gel" işaretini dinler.
    let _lock = if !demo && elevated {
        let Some(lock) = InstanceLock::acquire(engine::UI_LOCK) else {
            Signal::raise(engine::UI_SHOW);
            return Ok(());
        };
        if let Ok(show) = Signal::create(engine::UI_SHOW, true) {
            std::thread::spawn(move || {
                while show.wait() {
                    desktop::show_main_window();
                }
            });
        }
        engine::ensure_running();
        Some(lock)
    } else {
        None
    };

    select_renderer();
    let app = App::new()?;

    let settings = Settings::load();
    let proc_rows = Rc::new(VecModel::<ProcRow>::default());
    app.set_procs(ModelRc::from(proc_rows.clone()));
    let check_rows = Rc::new(VecModel::<Check>::default());
    app.set_checks(ModelRc::from(check_rows.clone()));
    app.set_kb_presets(ModelRc::new(VecModel::from(
        KB_PRESETS
            .map(|v| slint::Color::from_argb_encoded(0xFF00_0000 | v))
            .to_vec(),
    )));
    app.set_kb_lit(settings.kb_lit);
    app.set_kb_effect(index_of(&Effect::ALL, settings.kb.effect));
    app.set_kb_color(color(settings.kb.color));
    app.set_kb_hex(hex(settings.kb.color).into());
    app.set_kb_brightness(i32::from(settings.kb.brightness));
    app.set_kb_speed(i32::from(settings.kb.speed));
    app.set_demo(demo);

    let (tx, rx) = mpsc::channel();
    STATE.with(|s| {
        *s.borrow_mut() = Some(UiState {
            tx,
            settings,
            gpu_mode: None,
            dialog_procs: Vec::new(),
            dialog_target: None,
            proc_rows,
            check_rows,
        });
    });
    reset_checks(&app);
    wire(&app);

    let weak = app.as_weak();
    std::thread::spawn(move || worker(rx, weak, demo));

    if !demo && elevated {
        // Motor profili değiştirdiğinde kayıtlı seçim ve ekran hemen güncellenir.
        if let Ok(changed) = Signal::create(engine::UI_REFRESH, false) {
            let weak = app.as_weak();
            std::thread::spawn(move || {
                while changed.wait() {
                    let _ = weak.upgrade_in_event_loop(|_| {
                        state(|s| s.settings.perf = Settings::load().perf);
                        send(Cmd::Refresh);
                    });
                }
            });
        }
    }

    attach_window(&app);

    #[cfg(feature = "devtools")]
    devtools::schedule(&app, &args);

    // Kapatma düğmesi programı bitirir; küçültme pencereyi tepsiye indirir (bkz. `attach_window`).
    app.window().on_close_requested(|| {
        let _ = slint::quit_event_loop();
        slint::CloseRequestResponse::HideWindow
    });
    app.show()?;
    slint::run_event_loop_until_quit()?;
    desktop::remove_tray_icon();
    Ok(())
}

/// Geliştirme: `--snapshot <dosya.png> [--scene vram|reboot|busy]` pencerenin görüntüsünü kaydedip çıkar.
#[cfg(feature = "devtools")]
mod devtools {
    use super::*;

    pub fn schedule(app: &App, args: &[String]) {
        let value = |flag: &str| {
            args.iter()
                .position(|a| a == flag)
                .and_then(|i| args.get(i + 1))
                .cloned()
        };
        if args.iter().any(|a| a == "--bench") {
            bench(app);
            return;
        }
        let Some(path) = value("--snapshot") else {
            return;
        };
        let scene = value("--scene").unwrap_or_default();

        let weak = app.as_weak();
        slint::Timer::single_shot(Duration::from_millis(700), move || {
            let Some(app) = weak.upgrade() else { return };
            match scene.as_str() {
                "vram" => app.invoke_free_vram(),
                "reboot" => app.invoke_pick_gpu(2),
                "busy" => app.invoke_pick_gpu(0),
                "perf" => app.invoke_pick_perf(2),
                "startup" => {
                    reset_checks(&app);
                    set_check(&app, CHECK_FIRMWARE, CheckState::Passed, "bağlandı");
                    set_check(&app, CHECK_STATUS, CheckState::Passed, "işlemci 48 °C");
                    set_check(&app, CHECK_KEYBOARD, CheckState::Running, "");
                }
                "startup-error" => {
                    reset_checks(&app);
                    set_check(&app, CHECK_FIRMWARE, CheckState::Failed, "");
                    app.set_startup_error(
                        "Donanıma bağlanılamadı: firmware arayüzü yanıt vermiyor (0x80041010)"
                            .into(),
                    );
                    app.set_startup(2);
                }
                "startup-warn" => {
                    reset_checks(&app);
                    set_check(&app, CHECK_FIRMWARE, CheckState::Passed, "bağlandı");
                    set_check(&app, CHECK_STATUS, CheckState::Passed, "işlemci 48 °C");
                    set_check(&app, CHECK_KEYBOARD, CheckState::Warning, "bulunamadı");
                    set_check(&app, CHECK_ENGINE, CheckState::Running, "");
                }
                "turbo" => {
                    app.set_fan_max(true);
                    app.invoke_fan_max_toggled(true);
                }
                _ => {}
            }
            let weak = app.as_weak();
            slint::Timer::single_shot(Duration::from_millis(900), move || {
                let Some(app) = weak.upgrade() else { return };
                match app.window().take_snapshot() {
                    Ok(image) => save(&path, &image),
                    Err(e) => eprintln!("görüntü alınamadı: {e}"),
                }
                let _ = slint::quit_event_loop();
            });
        });
    }

    /// `--bench`: pencerenin tamamını art arda çizdirip kare süresini yazar (en kötü durum:
    /// gerçekte yalnızca değişen bölge yeniden çizilir).
    fn bench(app: &App) {
        let weak = app.as_weak();
        slint::Timer::single_shot(Duration::from_millis(900), move || {
            let Some(app) = weak.upgrade() else { return };
            let mut times: Vec<f64> = (0..120)
                .filter_map(|_| {
                    let start = std::time::Instant::now();
                    app.window().take_snapshot().ok()?;
                    Some(start.elapsed().as_secs_f64() * 1000.0)
                })
                .collect();
            times.sort_by(|a, b| a.total_cmp(b));
            let size = app.window().size();
            if let (Some(best), Some(worst)) = (times.first(), times.last()) {
                eprintln!(
                    "{}x{} piksel, {} tam kare: en iyi {best:.2} ms, ortanca {:.2} ms, en kötü {worst:.2} ms",
                    size.width,
                    size.height,
                    times.len(),
                    times[times.len() / 2]
                );
            }
            let _ = slint::quit_event_loop();
        });
    }

    fn save(path: &str, image: &slint::SharedPixelBuffer<slint::Rgba8Pixel>) {
        let file = std::fs::File::create(path).expect("görüntü dosyası açılamadı");
        let mut encoder =
            png::Encoder::new(std::io::BufWriter::new(file), image.width(), image.height());
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("PNG başlığı yazılamadı");
        writer
            .write_image_data(image.as_bytes())
            .expect("PNG yazılamadı");
    }
}
