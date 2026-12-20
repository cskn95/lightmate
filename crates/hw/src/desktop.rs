//! Windows masaüstü tümleşmesi: süreçler arası işaretler, tek kopya kilidi, tuş dinleme,
//! ekran bildirimi (OSD) ve tepsi simgesi. Hepsi düz Win32; arayüz kitaplığına bağlı değil,
//! böylece arka plan motoru bunları pencere kitaplığını yüklemeden kullanır.

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, LocalFree, COLORREF, ERROR_ALREADY_EXISTS, HANDLE, HLOCAL, HWND, LPARAM, LRESULT,
    POINT, RECT, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateRoundRectRgn, CreateSolidBrush, DeleteObject, DrawTextW,
    EndPaint, FillRect, InvalidateRect, SelectObject, SetBkMode, SetTextColor, SetWindowRgn,
    DT_CENTER, DT_SINGLELINE, DT_VCENTER, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, GetCurrentThread, OpenEventW, OpenMutexW,
    SetEvent, SetProcessWorkingSetSize, SetThreadPriority, WaitForSingleObject, EVENT_MODIFY_STATE,
    INFINITE, SYNCHRONIZATION_SYNCHRONIZE, THREAD_PRIORITY_HIGHEST, THREAD_PRIORITY_NORMAL,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_MOUSE, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN,
    VK_SHIFT,
};
use windows::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, RegisterRawInputDevices, HRAWINPUT, RAWINPUT,
    RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_INPUTSINK, RIDEV_REMOVE, RIDI_DEVICEINFO,
    RID_DEVICE_INFO, RID_INPUT, RIM_TYPEHID,
};
use windows::Win32::UI::Shell::{
    DefSubclassProc, SetWindowSubclass, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD,
    NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallNextHookEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics, IsIconic, KillTimer, LoadImageW,
    PostMessageW, RegisterClassW, SetForegroundWindow, SetLayeredWindowAttributes, SetTimer,
    SetWindowPos, SetWindowsHookExW, ShowWindow, SystemParametersInfoW, TrackPopupMenu,
    TranslateMessage, UnhookWindowsHookEx, HC_ACTION, HHOOK, HMENU, HWND_TOPMOST, IMAGE_ICON,
    KBDLLHOOKSTRUCT, LR_SHARED, LWA_ALPHA, MF_STRING, MSG, SC_MINIMIZE, SIZE_MINIMIZED,
    SM_CXSMICON, SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, SW_RESTORE, SW_SHOW,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    WH_KEYBOARD_LL, WM_APP, WM_INPUT, WM_KEYDOWN, WM_LBUTTONUP, WM_PAINT, WM_RBUTTONUP, WM_SIZE,
    WM_SYSCOMMAND, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_OVERLAPPED, WS_POPUP,
};

use crate::{Error, Result};

fn os_err(e: windows::core::Error) -> Error {
    Error::Os(e.to_string())
}

// --- Süreçler arası işaretler ---

/// Adlandırılmış, kendiliğinden sıfırlanan bir olay: bir süreç bekler, başka biri uyandırır.
pub struct Signal(HANDLE);

// Olay tutamaçları iş parçacıkları arasında güvenle paylaşılır.
unsafe impl Send for Signal {}
unsafe impl Sync for Signal {}

impl Signal {
    /// Olayı oluşturur. `open_to_user` verilirse, yükseltilmemiş süreçler de (aynı oturumdaki
    /// kullanıcı) yalnızca uyandırma hakkıyla açabilir; başka hiçbir hak verilmez.
    pub fn create(name: &str, open_to_user: bool) -> Result<Self> {
        unsafe {
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            let attributes = if open_to_user {
                // Yöneticiler ve sistem: tam; etkileşimli kullanıcı: uyandır + bekle;
                // bütünlük etiketi orta, böylece yükseltilmemiş süreç yazabilir.
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    w!("D:(A;;GA;;;BA)(A;;GA;;;SY)(A;;0x100002;;;IU)S:(ML;;NW;;;ME)"),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    None,
                )
                .map_err(os_err)?;
                Some(SECURITY_ATTRIBUTES {
                    nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: descriptor.0,
                    bInheritHandle: false.into(),
                })
            } else {
                None
            };
            let handle = CreateEventW(
                attributes.as_ref().map(std::ptr::from_ref),
                false,
                false,
                &HSTRING::from(name),
            );
            if !descriptor.0.is_null() {
                let _ = LocalFree(HLOCAL(descriptor.0));
            }
            handle.map(Signal).map_err(os_err)
        }
    }

    /// Var olan olayı uyandırır; olay yoksa (karşı taraf çalışmıyorsa) `false`.
    pub fn raise(name: &str) -> bool {
        unsafe {
            let Ok(handle) = OpenEventW(EVENT_MODIFY_STATE, false, &HSTRING::from(name)) else {
                return false;
            };
            let raised = SetEvent(handle).is_ok();
            let _ = CloseHandle(handle);
            raised
        }
    }

    /// Uyandırılana kadar bekler.
    pub fn wait(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, INFINITE) == WAIT_OBJECT_0 }
    }
}

/// Aynı adla ikinci bir kopyanın çalışmasını engelleyen kilit. Değer yaşadıkça kilit tutulur.
pub struct InstanceLock(HANDLE);

impl InstanceLock {
    /// Kilidi alır; başka bir kopya zaten tutuyorsa `None`.
    pub fn acquire(name: &str) -> Option<Self> {
        unsafe {
            let handle = CreateMutexW(None, false, &HSTRING::from(name)).ok()?;
            if windows::core::Error::from_win32().code() == ERROR_ALREADY_EXISTS.to_hresult() {
                let _ = CloseHandle(handle);
                return None;
            }
            Some(InstanceLock(handle))
        }
    }

    /// Kilidi şu an bir süreç tutuyor mu? Kilidi almaz, yalnızca bakar.
    pub fn is_held(name: &str) -> bool {
        unsafe {
            match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &HSTRING::from(name)) {
                Ok(handle) => {
                    let _ = CloseHandle(handle);
                    true
                }
                Err(_) => false,
            }
        }
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Süreç, pencere ölçülerini gerçek piksel olarak görsün (bulanık ölçekleme olmasın).
pub fn enable_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// Günlük satırları için yerel saat: `2026-12-13 21:04:07`.
pub fn local_timestamp() -> String {
    let t = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

fn module() -> windows::Win32::Foundation::HINSTANCE {
    unsafe { GetModuleHandleW(None).map(Into::into).unwrap_or_default() }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn pump_messages() {
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

// --- Tuş dinleme ---

/// Düşük düzeyli klavye kancasından gelen bir tuş basışı.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyPress {
    pub vk: u32,
    pub scan: u32,
    pub win: bool,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

impl KeyPress {
    /// İşleyiciye gidecek basışlar: özel tuşlar ve en az üç değiştiriciyle basılan tuşlar
    /// (üreticiye özel tuşlar çoğu kez böyle bir bileşim gönderir). Olağan yazı buraya girmez.
    pub fn is_candidate(self) -> bool {
        let modifiers = [self.win, self.shift, self.ctrl, self.alt];
        let is_modifier = matches!(self.vk, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5);
        is_special_key(self.vk)
            || (!is_modifier && modifiers.iter().filter(|held| **held).count() >= 3)
    }
}

type KeyHandler = Box<dyn Fn(KeyPress) -> bool + Send + Sync>;
static KEY_HOOK: AtomicIsize = AtomicIsize::new(0);
const WM_KEY_LISTEN: u32 = WM_APP + 4;

/// Klavyenin üreticiye özel HID arayüzünden gelen ham rapor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HidReport {
    pub usage_page: u16,
    pub usage: u16,
    pub data: Vec<u8>,
}

type HidHandler = Box<dyn Fn(HidReport) + Send + Sync>;
static HID_HANDLER: OnceLock<HidHandler> = OnceLock::new();

/// Dinlenen HID koleksiyonları (kullanım sayfası, kullanım): dizüstü klavyesinin üreticiye
/// özel üç arayüzü ve tüketici denetimleri. Yazı tuşları bu koleksiyonlardan gelmez.
const HID_COLLECTIONS: [(u16, u16); 4] = [
    (0xFF00, 0x01),
    (0xFF02, 0x01),
    (0xFF89, 0x10),
    (0x000C, 0x01),
];
/// Yalnızca dizüstünün kendi klavyesi (GIGABYTE satıcı kimlikleri); takılı başka aygıtlar atlanır.
const HID_VENDORS: [u32; 2] = [0x0414, 0x1044];
const HID_REPORT_LIMIT: u32 = 4096;

unsafe fn register_hid(hwnd: HWND, on: bool) {
    let devices = HID_COLLECTIONS.map(|(page, usage)| RAWINPUTDEVICE {
        usUsagePage: page,
        usUsage: usage,
        // INPUTSINK: pencere odakta olmasa da raporlar gelir.
        dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE },
        hwndTarget: if on { hwnd } else { HWND::default() },
    });
    let _ = RegisterRawInputDevices(&devices, std::mem::size_of::<RAWINPUTDEVICE>() as u32);
}

unsafe fn read_hid(lparam: LPARAM) -> Option<HidReport> {
    let handle = HRAWINPUT(lparam.0 as *mut _);
    let header = std::mem::size_of::<RAWINPUTHEADER>() as u32;
    let mut size = 0u32;
    GetRawInputData(handle, RID_INPUT, None, &mut size, header);
    if size == 0 || size > HID_REPORT_LIMIT {
        return None;
    }
    // RAWINPUT 8 bayta hizalı bir arabellek ister.
    let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
    let read = GetRawInputData(
        handle,
        RID_INPUT,
        Some(buffer.as_mut_ptr().cast()),
        &mut size,
        header,
    );
    if read == u32::MAX || (read as usize) < std::mem::size_of::<RAWINPUTHEADER>() {
        return None;
    }
    let input = &*(buffer.as_ptr() as *const RAWINPUT);
    if input.header.dwType != RIM_TYPEHID.0 {
        return None;
    }
    let hid = &input.data.hid;
    let len = hid.dwSizeHid as usize * hid.dwCount as usize;
    let start = std::ptr::addr_of!(hid.bRawData) as *const u8;
    let offset = start as usize - buffer.as_ptr() as usize;
    if offset + len > read as usize {
        return None;
    }
    let data = std::slice::from_raw_parts(start, len).to_vec();

    let mut info = RID_DEVICE_INFO {
        cbSize: std::mem::size_of::<RID_DEVICE_INFO>() as u32,
        ..Default::default()
    };
    let mut info_size = info.cbSize;
    let got = GetRawInputDeviceInfoW(
        input.header.hDevice,
        RIDI_DEVICEINFO,
        Some(std::ptr::from_mut(&mut info).cast()),
        &mut info_size,
    );
    if got == u32::MAX || got == 0 || info.dwType != RIM_TYPEHID {
        return None;
    }
    let device = info.Anonymous.hid;
    HID_VENDORS
        .contains(&device.dwVendorId)
        .then_some(HidReport {
            usage_page: device.usUsagePage,
            usage: device.usUsage,
            data,
        })
}

/// Klavyeden hangi girdinin dinleneceğini seçer. Herhangi bir iş parçacığından çağrılabilir;
/// `run_engine_desktop` çalışmıyorsa hiçbir şey yapmaz.
pub fn set_input_listening(input: Listen) {
    let hwnd = OSD_HWND.load(Ordering::Relaxed);
    if hwnd != 0 {
        unsafe {
            let message = WPARAM(usize::from(input.keys) | usize::from(input.hid) << 1);
            let _ = PostMessageW(HWND(hwnd as *mut _), WM_KEY_LISTEN, message, LPARAM(0));
        }
    }
}

/// Motorun klavyeden dinlediği girdi türleri. İkisi de kapalıyken motor klavyeye hiç dokunmaz.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Listen {
    /// Sıradan tuş basışları (düşük düzeyli kanca: her tuş vuruşu bu süreçten geçer).
    pub keys: bool,
    /// Klavyenin üreticiye özel HID raporları (yazı tuşları bu yoldan gelmez).
    pub hid: bool,
}

/// Kancayı kurar ya da kaldırır. Yalnızca masaüstü iş parçacığından çağrılır: kanca, kuran iş
/// parçacığının ileti döngüsünde çalışır.
unsafe fn apply_input_listening(hwnd: HWND, input: Listen) {
    register_hid(hwnd, input.hid);
    let on = input.keys;
    let current = KEY_HOOK.load(Ordering::Relaxed);
    if on && current == 0 {
        // Kanca her tuş vuruşunda bu iş parçacığını bekler; işlemci doluyken de gecikme
        // yaratmasın diye öncelik yükseltilir.
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        if let Ok(hook) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), module(), 0) {
            KEY_HOOK.store(hook.0 as isize, Ordering::Relaxed);
        }
    } else if !on && current != 0 {
        let _ = UnhookWindowsHookEx(HHOOK(current as *mut _));
        KEY_HOOK.store(0, Ordering::Relaxed);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_NORMAL);
    }
}
static KEY_HANDLER: OnceLock<KeyHandler> = OnceLock::new();

/// Sıradan yazı, ses ve ortam tuşları kancadan hiç geçirilmez: yalnızca F13–F24, uygulama
/// başlatma tuşları ve üreticiye ayrılmış kodlar işleyiciye gider.
pub fn is_special_key(vk: u32) -> bool {
    matches!(vk, 0x7C..=0x87 | 0xB4..=0xB7 | 0xC1..=0xDA | 0xE0..=0xFF)
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
        let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let held = |vk: u16| GetAsyncKeyState(i32::from(vk)) < 0;
        let press = KeyPress {
            vk: info.vkCode,
            scan: info.scanCode,
            win: held(VK_LWIN.0) || held(VK_RWIN.0),
            shift: held(VK_SHIFT.0),
            ctrl: held(VK_CONTROL.0),
            alt: held(VK_MENU.0),
        };
        if press.is_candidate() && KEY_HANDLER.get().is_some_and(|handler| handler(press)) {
            // Tuş yutulur: başka hiçbir program görmez.
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

// --- Ekran bildirimi (OSD) ---

const WM_OSD_SHOW: u32 = WM_APP + 1;
const OSD_TIMER: usize = 1;
const OSD_VISIBLE_MS: u32 = 1_600;
/// 96 DPI'daki ölçüler; ekran ölçeğiyle çarpılır.
const OSD_WIDTH: i32 = 300;
const OSD_HEIGHT: i32 = 84;
const OSD_BOTTOM_MARGIN: i32 = 96;

/// Bildirimin renkleri ve yazı tipi: arayüz temasıyla (`ui/theme.slint`) aynı tutulmalı.
const OSD_SURFACE: u32 = 0x181d1b;
const OSD_ACCENT: u32 = 0x34ffbe;
const OSD_MUTED: u32 = 0x8b9893;
const OSD_FONT: PCWSTR = w!("Bahnschrift");

static OSD_HWND: AtomicIsize = AtomicIsize::new(0);
/// (küçük üst satır, büyük alt satır)
static OSD_TEXT: Mutex<(String, String)> = Mutex::new((String::new(), String::new()));

/// `0xRRGGBB` değerini GDI'nin `0x00BBGGRR` biçimine çevirir.
fn colorref(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | (rgb >> 16))
}

/// Ekranın altında, odağı çalmadan kısa süre görünen iki satırlık bildirim.
/// `run_engine_desktop` çalışmıyorsa hiçbir şey yapmaz.
pub fn osd_show(label: &str, value: &str) {
    let hwnd = OSD_HWND.load(Ordering::Relaxed);
    if hwnd == 0 {
        return;
    }
    if let Ok(mut text) = OSD_TEXT.lock() {
        *text = (label.to_string(), value.to_string());
    }
    unsafe {
        let _ = PostMessageW(HWND(hwnd as *mut _), WM_OSD_SHOW, WPARAM(0), LPARAM(0));
    }
}

fn scale(px: i32) -> i32 {
    px * unsafe { GetDpiForSystem() } as i32 / 96
}

unsafe fn osd_paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let (width, height) = (scale(OSD_WIDTH), scale(OSD_HEIGHT));
    let background = CreateSolidBrush(colorref(OSD_SURFACE));
    FillRect(
        hdc,
        &RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        },
        background,
    );
    let _ = DeleteObject(background);
    SetBkMode(hdc, TRANSPARENT);

    let (label, value) = OSD_TEXT.lock().map(|t| t.clone()).unwrap_or_default();
    let draw = |text: &str, size: i32, weight: i32, color: u32, top: i32, bottom: i32| {
        // Boş metin çizilmez: DrawText, uzunluk sıfır olsa da gösterilen adresi okur.
        if text.is_empty() {
            return;
        }
        let font = CreateFontW(
            -scale(size),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1, // DEFAULT_CHARSET
            0,
            0,
            5, // CLEARTYPE_QUALITY
            0,
            OSD_FONT,
        );
        let previous = SelectObject(hdc, font);
        SetTextColor(hdc, colorref(color));
        let mut rect = RECT {
            left: 0,
            top: scale(top),
            right: width,
            bottom: scale(bottom),
        };
        let mut text: Vec<u16> = text.encode_utf16().collect();
        DrawTextW(
            hdc,
            &mut text,
            &mut rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        SelectObject(hdc, previous);
        let _ = DeleteObject(font);
    };
    draw(&label, 13, 400, OSD_MUTED, 12, 32);
    draw(&value, 26, 600, OSD_ACCENT, 32, OSD_HEIGHT - 12);
    let _ = EndPaint(hwnd, &ps);
}

unsafe extern "system" fn osd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_OSD_SHOW => {
            let (width, height) = (scale(OSD_WIDTH), scale(OSD_HEIGHT));
            let mut area = RECT::default();
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(std::ptr::from_mut(&mut area).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
            let x = area.left + (area.right - area.left - width) / 2;
            let y = area.bottom - height - scale(OSD_BOTTOM_MARGIN);
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let _ = InvalidateRect(hwnd, None, true);
            SetTimer(hwnd, OSD_TIMER, OSD_VISIBLE_MS, None);
            LRESULT(0)
        }
        WM_KEY_LISTEN => {
            let input = Listen {
                keys: wparam.0 & 1 != 0,
                hid: wparam.0 & 2 != 0,
            };
            apply_input_listening(hwnd, input);
            LRESULT(0)
        }
        WM_INPUT => {
            if let (Some(report), Some(handler)) = (read_hid(lparam), HID_HANDLER.get()) {
                handler(report);
            }
            // Ham girdi iletisinin temizliği varsayılan işleyicide yapılır.
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_TIMER if wparam.0 == OSD_TIMER => {
            let _ = KillTimer(hwnd, OSD_TIMER);
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_PAINT => {
            osd_paint(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Motorun masaüstü iş parçacığı: bildirim penceresini oluşturur, `listen` ile istenen klavye
/// girdisini dinlemeye başlar ve ileti döngüsünü çalıştırır. Geri dönmez. `on_key` `true` dönerse tuş
/// yutulur; `on_hid` klavyenin üreticiye özel raporlarını alır.
pub fn run_engine_desktop(
    listen: Listen,
    on_key: impl Fn(KeyPress) -> bool + Send + Sync + 'static,
    on_hid: impl Fn(HidReport) + Send + Sync + 'static,
) -> Result<()> {
    let _ = KEY_HANDLER.set(Box::new(on_key));
    let _ = HID_HANDLER.set(Box::new(on_hid));
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(osd_proc),
            hInstance: module(),
            lpszClassName: w!("A16KontrolOsd"),
            ..Default::default()
        };
        RegisterClassW(&class);
        // Odağı almayan, tıklamaları alttaki pencereye geçiren, hep üstte bir açılır pencere.
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            class.lpszClassName,
            w!(""),
            WS_POPUP,
            0,
            0,
            scale(OSD_WIDTH),
            scale(OSD_HEIGHT),
            None,
            None,
            module(),
            None,
        )
        .map_err(os_err)?;
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        let radius = scale(18);
        let region = CreateRoundRectRgn(
            0,
            0,
            scale(OSD_WIDTH) + 1,
            scale(OSD_HEIGHT) + 1,
            radius,
            radius,
        );
        SetWindowRgn(hwnd, region, false);
        OSD_HWND.store(hwnd.0 as isize, Ordering::Relaxed);

        apply_input_listening(hwnd, listen);
    }
    pump_messages();
    Ok(())
}

// --- Tepsi simgesi ---

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    Open,
    Quit,
}

const WM_TRAY_CALLBACK: u32 = WM_APP + 2;
const WM_TRAY_VISIBLE: u32 = WM_APP + 3;
const TRAY_ID: u32 = 1;
const MENU_OPEN: usize = 1;
const MENU_QUIT: usize = 2;

type TrayHandler = Box<dyn Fn(TrayEvent) + Send + Sync>;
static TRAY_HANDLER: OnceLock<TrayHandler> = OnceLock::new();
static TRAY_TIP: OnceLock<Vec<u16>> = OnceLock::new();

fn tray_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY_CALLBACK,
        ..Default::default()
    };
    unsafe {
        let size = GetSystemMetrics(SM_CXSMICON);
        // Programa gömülü simge (1 numaralı kaynak).
        let resource = PCWSTR(std::ptr::without_provenance::<u16>(1));
        if let Ok(icon) = LoadImageW(module(), resource, IMAGE_ICON, size, size, LR_SHARED) {
            data.hIcon = windows::Win32::UI::WindowsAndMessaging::HICON(icon.0);
        }
    }
    if let Some(tip) = TRAY_TIP.get() {
        let len = tip.len().min(data.szTip.len() - 1);
        data.szTip[..len].copy_from_slice(&tip[..len]);
    }
    data
}

unsafe fn tray_menu(hwnd: HWND) {
    let Ok(menu) = CreatePopupMenu() else { return };
    let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN, w!("Aç"));
    let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("Kapat"));
    let mut cursor = POINT::default();
    let _ = GetCursorPos(&mut cursor);
    // Menü, başka yere tıklanınca kapanabilsin diye sahibi öne alınır.
    let _ = SetForegroundWindow(hwnd);
    let chosen = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
        cursor.x,
        cursor.y,
        0,
        hwnd,
        None,
    );
    let _ = DestroyMenu(menu);
    let event = match chosen.0 as usize {
        MENU_OPEN => TrayEvent::Open,
        MENU_QUIT => TrayEvent::Quit,
        _ => return,
    };
    if let Some(handler) = TRAY_HANDLER.get() {
        handler(event);
    }
}

unsafe extern "system" fn tray_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAY_VISIBLE => {
            let data = tray_data(hwnd);
            let _ = Shell_NotifyIconW(if wparam.0 != 0 { NIM_ADD } else { NIM_DELETE }, &data);
            LRESULT(0)
        }
        WM_TRAY_CALLBACK => {
            match lparam.0 as u32 {
                WM_LBUTTONUP => {
                    if let Some(handler) = TRAY_HANDLER.get() {
                        handler(TrayEvent::Open);
                    }
                }
                WM_RBUTTONUP => tray_menu(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Tepsi simgesinin sahibi; simgeyi gösterip gizler.
#[derive(Clone, Copy)]
pub struct Tray(isize);

impl Tray {
    /// Kendi iş parçacığında gizli bir pencere ve ileti döngüsü başlatır. Simge,
    /// `set_visible(true)` çağrılana kadar görünmez. Süreç başına bir kez çağrılır.
    pub fn start(tip: &str, on_event: impl Fn(TrayEvent) + Send + Sync + 'static) -> Result<Tray> {
        let _ = TRAY_HANDLER.set(Box::new(on_event));
        let _ = TRAY_TIP.set(wide(tip));
        let (ready, created) = std::sync::mpsc::channel();
        std::thread::spawn(move || unsafe {
            let class = WNDCLASSW {
                lpfnWndProc: Some(tray_proc),
                hInstance: module(),
                lpszClassName: w!("A16KontrolTray"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let hwnd = CreateWindowExW(
                Default::default(),
                class.lpszClassName,
                w!(""),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                HMENU::default(),
                module(),
                None,
            );
            let _ = ready.send(
                hwnd.as_ref()
                    .map(|h| h.0 as isize)
                    .map_err(|e| e.to_string()),
            );
            if hwnd.is_ok() {
                pump_messages();
            }
        });
        match created.recv() {
            Ok(Ok(hwnd)) => Ok(Tray(hwnd)),
            Ok(Err(e)) => Err(Error::Os(e)),
            Err(_) => Err(Error::Os("tepsi iş parçacığı başlamadı".into())),
        }
    }

    pub fn set_visible(&self, visible: bool) {
        unsafe {
            let _ = PostMessageW(
                HWND(self.0 as *mut _),
                WM_TRAY_VISIBLE,
                WPARAM(usize::from(visible)),
                LPARAM(0),
            );
        }
    }
}

// --- Ana pencere: küçültülünce tepsiye iner ---

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowEvent {
    /// Pencere tepsiye indi; artık görünmüyor.
    Hidden,
    /// Pencere yeniden gösterildi.
    Shown,
    /// Tepsi menüsünden "Kapat" seçildi.
    QuitRequested,
}

type WindowHandler = Box<dyn Fn(WindowEvent) + Send + Sync>;
static WINDOW_HANDLER: OnceLock<WindowHandler> = OnceLock::new();
static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static MAIN_TRAY: OnceLock<Tray> = OnceLock::new();

fn emit(event: WindowEvent) {
    if let Some(handler) = WINDOW_HANDLER.get() {
        handler(event);
    }
}

fn hide_to_tray(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
        if let Some(tray) = MAIN_TRAY.get() {
            tray.set_visible(true);
        }
        emit(WindowEvent::Hidden);
        // Pencere görünmezken belleği sisteme geri ver; gösterilince sayfalar geri gelir.
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

unsafe extern "system" fn main_window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    match msg {
        // Küçült düğmesi, görev çubuğu tıklaması, Win+Aşağı: pencere hiç küçülmeden gizlenir.
        WM_SYSCOMMAND if wparam.0 & 0xFFF0 == SC_MINIMIZE as usize => {
            hide_to_tray(hwnd);
            LRESULT(0)
        }
        // Başka yoldan küçültüldüyse (ör. masaüstünü göster) yine tepsiye iner.
        WM_SIZE if wparam.0 == SIZE_MINIMIZED as usize => {
            let result = DefSubclassProc(hwnd, msg, wparam, lparam);
            hide_to_tray(hwnd);
            result
        }
        _ => DefSubclassProc(hwnd, msg, wparam, lparam),
    }
}

/// Ana pencereyi tepsiye bağlar: küçültülünce gizlenir ve tepsi simgesi çıkar; simgeye
/// tıklanınca geri gelir. Pencerenin kendi iş parçacığından, bir kez çağrılır.
pub fn tray_on_minimize(
    hwnd: isize,
    tip: &str,
    on_event: impl Fn(WindowEvent) + Send + Sync + 'static,
) -> Result<()> {
    let _ = WINDOW_HANDLER.set(Box::new(on_event));
    let tray = Tray::start(tip, |event| match event {
        TrayEvent::Open => {
            show_main_window();
        }
        TrayEvent::Quit => emit(WindowEvent::QuitRequested),
    })?;
    let _ = MAIN_TRAY.set(tray);
    MAIN_HWND.store(hwnd, Ordering::Relaxed);
    unsafe {
        SetWindowSubclass(HWND(hwnd as *mut _), Some(main_window_proc), 1, 0)
            .ok()
            .map_err(os_err)
    }
}

/// Ana pencereyi (tepsideyse oradan çıkarıp) öne getirir. Pencere henüz yoksa `false`.
/// Herhangi bir iş parçacığından çağrılabilir.
pub fn show_main_window() -> bool {
    let hwnd = MAIN_HWND.load(Ordering::Relaxed);
    if hwnd == 0 {
        return false;
    }
    unsafe {
        let hwnd = HWND(hwnd as *mut _);
        // Windows, arka plandaki bir programın öne geçmesine yalnızca son girdiyi o aldıysa
        // izin verir; boş bir fare girdisi bu koşulu sağlar.
        let input = INPUT {
            r#type: INPUT_MOUSE,
            ..Default::default()
        };
        SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
        let _ = ShowWindow(
            hwnd,
            if IsIconic(hwnd).as_bool() {
                SW_RESTORE
            } else {
                SW_SHOW
            },
        );
        let _ = SetForegroundWindow(hwnd);
    }
    if let Some(tray) = MAIN_TRAY.get() {
        tray.set_visible(false);
    }
    emit(WindowEvent::Shown);
    true
}

/// Çıkarken tepsi simgesini hemen kaldırır; yoksa fare üzerine gelene kadar asılı kalır.
pub fn remove_tray_icon() {
    if let Some(tray) = MAIN_TRAY.get() {
        let data = tray_data(HWND(tray.0 as *mut _));
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_are_swapped_for_gdi() {
        assert_eq!(colorref(0x34ffbe).0, 0x00beff34);
        assert_eq!(colorref(0x000000).0, 0);
    }

    #[test]
    fn typing_keys_never_reach_the_handler() {
        for vk in (0x08..=0x7B).chain(0x90..=0x91).chain(0xA0..=0xB3) {
            assert!(!is_special_key(vk), "{vk:#x}");
        }
        assert!(is_special_key(0x86)); // F23
        assert!(is_special_key(0xB6)); // uygulama başlat 1
        assert!(is_special_key(0xFF)); // sanal karşılığı olmayan tarama kodu
        let key = |vk, held: usize| KeyPress {
            vk,
            scan: 0,
            win: held > 0,
            shift: held > 1,
            ctrl: held > 2,
            alt: held > 3,
        };
        assert!(!key(0x47, 2).is_candidate()); // Win+Shift+G: olağan kısayol
        assert!(key(0x47, 3).is_candidate());
        assert!(!key(0x5B, 3).is_candidate()); // değiştiricinin kendisi
        assert!(key(0x86, 0).is_candidate());
    }

    /// Elle çalıştırılır (`cargo test -p a16-hw osd_smoke -- --ignored`): bildirim ekranda
    /// görünüp kaybolmalı, süreç çökmemeli.
    #[test]
    #[ignore = "ekranda pencere gösterir"]
    fn osd_smoke() {
        std::thread::spawn(|| {
            run_engine_desktop(
                Listen {
                    keys: true,
                    hid: true,
                },
                |_| false,
                |_| {},
            )
        });
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_ne!(
            OSD_HWND.load(Ordering::Relaxed),
            0,
            "bildirim penceresi oluşmadı"
        );
        osd_show("Performans modu", "Dengeli");
        if let Some(out) = std::env::var_os("OSD_SHOT_DELAY_MS") {
            // Ekran görüntüsü alacak dış betiğe zaman tanır.
            let ms = out.to_string_lossy().parse().unwrap_or(0);
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        std::thread::sleep(std::time::Duration::from_millis(
            u64::from(OSD_VISIBLE_MS) + 700,
        ));
    }

    #[test]
    fn signal_round_trip() {
        let name = format!("Local\\a16-test-{}", std::process::id());
        assert!(!Signal::raise(&name));
        let signal = Signal::create(&name, true).unwrap();
        assert!(Signal::raise(&name));
        assert!(signal.wait());
    }

    #[test]
    fn instance_lock_is_exclusive() {
        let name = format!("Local\\a16-test-lock-{}", std::process::id());
        let first = InstanceLock::acquire(&name);
        assert!(first.is_some());
        assert!(InstanceLock::acquire(&name).is_none());
        drop(first);
    }
}
