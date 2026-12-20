//! Windows: `root\WMI` altındaki `GB_WMIACPI_Get` / `GB_WMIACPI_Set`.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use windows::core::{w, BSTR, HRESULT, HSTRING, PCWSTR, PWSTR, VARIANT};
use windows::Win32::Foundation::HWND;
use windows::Win32::Foundation::{CloseHandle, RPC_E_CHANGED_MODE};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW, PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W,
    PDH_FMT_DOUBLE, PDH_MORE_DATA,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};
use windows::Win32::System::Wmi::{
    IMofCompiler, IWbemClassObject, IWbemLocator, IWbemServices, MofCompiler, WbemLocator,
    CIM_UINT8, WBEM_COMPILE_STATUS_INFO, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
    WBEM_FLAG_RETURN_WBEM_COMPLETE, WBEM_GENERIC_FLAG_TYPE, WBEM_INFINITE,
};
use windows::Win32::UI::Shell::{IsUserAnAdmin, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, LoadImageW, SetClassLongPtrW, GCLP_HICON, GCLP_HICONSM, IMAGE_ICON,
    LR_SHARED, SM_CXICON, SM_CXSMICON, SW_SHOWNORMAL,
};

use crate::{Error, Result};

const WBEM_E_ACCESS_DENIED: HRESULT = HRESULT(0x8004_1003_u32 as i32);

const WBEM_E_NOT_FOUND: HRESULT = HRESULT(0x8004_1002_u32 as i32);
const WBEM_E_INVALID_CLASS: HRESULT = HRESULT(0x8004_1010_u32 as i32);

const CLASS_GET: &str = "GB_WMIACPI_Get";
const CLASS_SET: &str = "GB_WMIACPI_Set";
const CLASS_EVENT: &str = "GB_WMIACPI_Event";

/// Firmware arayüzünün WMI şeması. Aygıt (`ACPI\PNP0C14\DCK`) yalnızca veri bloklarını sunar;
/// sınıf tanımları Windows'ta yoktur, onları GiMATE kendi `acpimof.dll` dosyasıyla kaydeder ve
/// kaldırılırken geri siler. Bu yüzden tanımı kendimiz taşırız: eksikse `ensure_schema` kaydeder.
const FIRMWARE_MOF: &str = include_str!("firmware.mof");

fn os_err(e: windows::core::Error) -> Error {
    if e.code() == WBEM_E_ACCESS_DENIED {
        Error::AccessDenied
    } else {
        Error::Os(e.to_string())
    }
}

/// Çağıran iş parçacığında COM'u başlatır ve bir WMI ad alanına bağlanır.
fn connect(namespace: &str) -> Result<IWbemServices> {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        // İş parçacığı başka modda zaten başlatılmışsa COM yine kullanılabilir.
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            return Err(Error::Os(hr.message()));
        }
        let locator: IWbemLocator =
            CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).map_err(os_err)?;
        let svc = locator
            .ConnectServer(
                &BSTR::from(namespace),
                &BSTR::new(),
                &BSTR::new(),
                &BSTR::new(),
                0,
                &BSTR::new(),
                None,
            )
            .map_err(os_err)?;
        CoSetProxyBlanket(
            &svc,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            None,
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )
        .map_err(os_err)?;
        Ok(svc)
    }
}

fn class_exists(svc: &IWbemServices, class: &str) -> Result<bool> {
    let mut found = None;
    let looked_up = unsafe {
        svc.GetObject(
            &BSTR::from(class),
            WBEM_FLAG_RETURN_WBEM_COMPLETE,
            None,
            Some(&mut found),
            None,
        )
    };
    match looked_up {
        Ok(()) => Ok(found.is_some()),
        Err(e) if e.code() == WBEM_E_NOT_FOUND || e.code() == WBEM_E_INVALID_CLASS => Ok(false),
        Err(e) => Err(os_err(e)),
    }
}

/// Firmware sınıflarından biri eksikse şemayı `root\WMI` deposuna kaydeder (kalıcıdır, yönetici
/// yetkisi ister). Sınıfların hepsi varsa hiçbir şeye dokunmaz: GiMATE kuruluysa onunkiler kalır.
fn ensure_schema(svc: &IWbemServices) -> Result<()> {
    for class in [CLASS_GET, CLASS_SET, CLASS_EVENT] {
        if !class_exists(svc, class)? {
            return register_schema();
        }
    }
    Ok(())
}

fn register_schema() -> Result<()> {
    let mut info = WBEM_COMPILE_STATUS_INFO::default();
    unsafe {
        let compiler: IMofCompiler =
            CoCreateInstance(&MofCompiler, None, CLSCTX_INPROC_SERVER).map_err(os_err)?;
        // Derleyici hatayı çoğu zaman dönüş koduyla değil `info` ile bildirir.
        let compiled = compiler.CompileBuffer(
            FIRMWARE_MOF.as_bytes(),
            w!("root\\WMI"),
            None,
            None,
            None,
            0,
            0,
            0,
            &mut info,
        );
        if info.hRes == WBEM_E_ACCESS_DENIED {
            return Err(Error::AccessDenied);
        }
        compiled.map_err(os_err)?;
    }
    if info.lPhaseError != 0 {
        return Err(Error::Os(format!(
            "firmware şeması kaydedilemedi (aşama {}, kod {:#010X}, satır {})",
            info.lPhaseError, info.hRes.0, info.FirstLine
        )));
    }
    Ok(())
}

fn enum_flags() -> WBEM_GENERIC_FLAG_TYPE {
    WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0)
}

fn get_prop(obj: &IWbemClassObject, name: &str) -> Result<VARIANT> {
    let mut v = VARIANT::default();
    unsafe {
        obj.Get(&HSTRING::from(name), 0, &mut v, None, None)
            .map_err(os_err)?
    };
    Ok(v)
}

pub struct Firmware {
    svc: IWbemServices,
    get_path: BSTR,
    set_path: BSTR,
}

impl Firmware {
    pub fn connect() -> Result<Self> {
        let svc = connect("ROOT\\WMI")?;
        ensure_schema(&svc)?;
        let get_path = Self::instance_path(&svc, CLASS_GET)?;
        let set_path = Self::instance_path(&svc, CLASS_SET)?;
        Ok(Firmware {
            svc,
            get_path,
            set_path,
        })
    }

    /// Sınıfın ilk örneğinin göreli yolu (örn. `GB_WMIACPI_Get.InstanceName="ACPI\\PNP0C14\\DCK_0"`).
    fn instance_path(svc: &IWbemServices, class: &'static str) -> Result<BSTR> {
        unsafe {
            let en = svc
                .CreateInstanceEnum(&BSTR::from(class), enum_flags(), None)
                .map_err(os_err)?;
            let mut objs = [None];
            let mut returned = 0u32;
            en.Next(WBEM_INFINITE, &mut objs, &mut returned)
                .ok()
                .map_err(os_err)?;
            let obj = objs[0].take().ok_or(Error::NotFound(class))?;
            BSTR::try_from(&get_prop(&obj, "__RELPATH")?).map_err(os_err)
        }
    }

    /// Parametresiz okuma metodu; `Data` çıktısını döndürür.
    pub fn get(&self, method: &str) -> Result<u32> {
        self.call(CLASS_GET, &self.get_path, method, None)?
            .ok_or_else(|| Error::Firmware {
                method: method.into(),
                detail: "çıktı yok".into(),
            })
    }

    /// Tek `Data` girdili yazma metodu; varsa `DataOut` çıktısını döndürür.
    pub fn set(&self, method: &str, data: u32) -> Result<Option<u32>> {
        self.call(CLASS_SET, &self.set_path, method, Some(data))
    }

    fn call(
        &self,
        class: &str,
        path: &BSTR,
        method: &str,
        input: Option<u32>,
    ) -> Result<Option<u32>> {
        let fail = |e: windows::core::Error| match os_err(e) {
            Error::Os(detail) => Error::Firmware {
                method: method.into(),
                detail,
            },
            other => other,
        };
        unsafe {
            let mut class_obj = None;
            self.svc
                .GetObject(
                    &BSTR::from(class),
                    WBEM_FLAG_RETURN_WBEM_COMPLETE,
                    None,
                    Some(&mut class_obj),
                    None,
                )
                .map_err(fail)?;
            let class_obj = class_obj.ok_or(Error::NotFound("WMI sınıfı"))?;

            let mut in_sig = None;
            let mut out_sig = None;
            class_obj
                .GetMethod(&HSTRING::from(method), 0, &mut in_sig, &mut out_sig)
                .map_err(fail)?;

            let in_params = match (in_sig, input) {
                (Some(sig), Some(value)) => {
                    let inst = sig.SpawnInstance(0).map_err(fail)?;
                    let mut cim_type = 0i32;
                    let mut current = VARIANT::default();
                    inst.Get(w!("Data"), 0, &mut current, Some(&mut cim_type), None)
                        .map_err(fail)?;
                    // WMI, uint8 için VT_UI1, uint16/uint32 için VT_I4 bekler.
                    let var = if cim_type == CIM_UINT8.0 {
                        let byte = u8::try_from(value).map_err(|_| Error::Firmware {
                            method: method.into(),
                            detail: format!("{value} bir bayta sığmıyor"),
                        })?;
                        VARIANT::from(byte)
                    } else {
                        VARIANT::from(value as i32)
                    };
                    inst.Put(w!("Data"), 0, &var, 0).map_err(fail)?;
                    Some(inst)
                }
                _ => None,
            };

            let mut out = None;
            self.svc
                .ExecMethod(
                    path,
                    &BSTR::from(method),
                    WBEM_FLAG_RETURN_WBEM_COMPLETE,
                    None,
                    in_params.as_ref(),
                    Some(&mut out),
                    None,
                )
                .map_err(fail)?;

            let Some(out) = out else { return Ok(None) };
            for name in ["Data", "DataOut"] {
                if let Ok(v) = get_prop(&out, name) {
                    if let Ok(n) = u32::try_from(&v) {
                        return Ok(Some(n));
                    }
                }
            }
            Ok(None)
        }
    }
}

/// Firmware olaylarını (`GB_WMIACPI_Event`) dinler ve her olayın `Data` baytlarını `on_event`'e
/// verir: bayt 0 olay kodu, bayt 1 değeri. Baytlar okunamazsa dilim boş gelir; ikinci değer
/// her durumda olayın ham metnidir (günlük için). Bağlantı kopana kadar geri dönmez.
pub fn watch_firmware_events(mut on_event: impl FnMut(&[u8], &str)) -> Result<()> {
    let svc = connect("ROOT\\WMI")?;
    ensure_schema(&svc)?;
    unsafe {
        let events = svc
            .ExecNotificationQuery(
                &BSTR::from("WQL"),
                &BSTR::from("SELECT * FROM GB_WMIACPI_Event"),
                enum_flags(),
                None,
            )
            .map_err(os_err)?;
        loop {
            let mut objs = [None];
            let mut returned = 0u32;
            events
                .Next(WBEM_INFINITE, &mut objs, &mut returned)
                .ok()
                .map_err(os_err)?;
            let Some(obj) = objs[0].take() else { continue };
            // Bayt dizisi, nesnenin MOF metninden okunur: `Data = {204, 0, …};`
            if let Ok(text) = obj.GetObjectText(0) {
                let text = text.to_string();
                on_event(&parse_event_data(&text).unwrap_or_default(), &text);
            }
        }
    }
}

fn parse_event_data(mof: &str) -> Option<Vec<u8>> {
    // "Data" başka bir özellik adının parçası olmasın: satırın ilk sözcüğü olmalı.
    let line = mof.lines().map(str::trim_start).position(|l| {
        l.strip_prefix("Data")
            .is_some_and(|rest| rest.trim_start().starts_with('='))
    })?;
    let after: String = mof.lines().skip(line).collect::<Vec<_>>().join(" ");
    let list = after.split_once('{')?.1.split_once('}')?.0;
    let bytes: Vec<u8> = list
        .split(',')
        .filter_map(|n| n.trim().parse().ok())
        .collect();
    (!bytes.is_empty()).then_some(bytes)
}

/// Prize takılı mı (USB-PD dahil; ayrımı `laptop::power_source` yapar).
pub fn ac_line_online() -> bool {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s).is_ok() && s.ACLineStatus == 1 }
}

/// Üretici yazılımı gibi: `Win32_VideoController` içinde adı "NVIDIA" geçen aygıt var mı.
pub fn dgpu_present() -> Result<bool> {
    let svc = connect("ROOT\\CIMV2")?;
    unsafe {
        let en = svc
            .ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from("SELECT Name FROM Win32_VideoController"),
                enum_flags(),
                None,
            )
            .map_err(os_err)?;
        loop {
            let mut objs = [None];
            let mut returned = 0u32;
            let hr = en.Next(WBEM_INFINITE, &mut objs, &mut returned);
            hr.ok().map_err(os_err)?;
            let Some(obj) = objs[0].take() else {
                return Ok(false);
            };
            if let Ok(name) = BSTR::try_from(&get_prop(&obj, "Name")?) {
                if name.to_string().contains("NVIDIA") {
                    return Ok(true);
                }
            }
        }
    }
}

// --- dGPU güç geçişinin çevresindeki işletim sistemi adımları ---

/// Alt süreçler konsol penceresi açmasın.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const NVIDIA_SERVICES: [&str; 2] = ["NVContainerLocalSystem", "NVDisplay.ContainerLocalSystem"];

fn system32(exe: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    PathBuf::from(root).join("System32").join(exe)
}

fn run(exe: &str, args: &[&str]) -> Result<std::process::Output> {
    Command::new(system32(exe))
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| Error::Os(format!("{exe}: {e}")))
}

/// `pnputil /scan-devices`: dGPU'nun aygıt ağacına girmesini ya da çıkmasını sağlar.
pub fn rescan_devices() -> Result<()> {
    let out = run("pnputil.exe", &["/scan-devices"])?;
    if out.status.success() {
        Ok(())
    } else {
        Err(Error::Os(format!(
            "pnputil /scan-devices çıkış kodu {:?}",
            out.status.code()
        )))
    }
}

/// Durmuş NVIDIA servislerini başlatır; başlattıklarının adını döndürür.
/// Zaten çalışan ya da kurulu olmayan servis hata sayılmaz.
pub fn start_nvidia_services() -> Vec<&'static str> {
    NVIDIA_SERVICES
        .into_iter()
        .filter(|name| run("sc.exe", &["start", name]).is_ok_and(|o| o.status.success()))
        .collect()
}

fn hklm_dword(subkey: &str, value: &str) -> Option<u32> {
    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            &HSTRING::from(subkey),
            &HSTRING::from(value),
            RRF_RT_REG_DWORD,
            None,
            Some(std::ptr::from_mut(&mut data).cast()),
            Some(&mut size),
        )
    };
    rc.is_ok().then_some(data)
}

/// NVIDIA DDS (sürücünün kendi MUX'u) iç ekranı dGPU'ya bağlamış mı.
/// Bu durumda dGPU kapatılırsa ekran gider.
pub fn nvidia_dds_enabled() -> bool {
    const KEY: &str =
        "SYSTEM\\CurrentControlSet\\Services\\nvlddmkm\\Global\\NvHybrid\\Persistence\\ACE";
    hklm_dword(KEY, "InternalMuxState") == Some(2)
        && hklm_dword(KEY, "InternalMuxIsAutomaticMode") == Some(0)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuProcess {
    pub pid: u32,
    pub name: String,
    /// Kullandığı GPU belleği (MiB); sürücü bildirmiyorsa `None`.
    pub memory_mib: Option<u32>,
}

/// dGPU'yu kullanan süreçler (`nvidia-smi --query-compute-apps`).
/// Üretici yazılımı gibi masaüstü kabuğu ve adı `[` içeren girdiler atlanır.
pub fn gpu_compute_processes() -> Result<Vec<GpuProcess>> {
    let out = run(
        "nvidia-smi.exe",
        &[
            "--query-compute-apps=pid,process_name,used_memory",
            "--format=csv,noheader,nounits",
        ],
    )?;
    if !out.status.success() {
        return Err(Error::Os(format!(
            "nvidia-smi çıkış kodu {:?}",
            out.status.code()
        )));
    }
    Ok(parse_compute_apps(&String::from_utf8_lossy(&out.stdout)))
}

/// Satır biçimi: `pid, süreç adı, bellek`. Ad virgül içerebildiği için uçlardan ayrılır.
fn parse_compute_apps(csv: &str) -> Vec<GpuProcess> {
    const SHELL: [&str; 2] = ["dwm.exe", "explorer.exe"];
    csv.lines()
        .filter_map(|line| {
            let (pid, rest) = line.split_once(',')?;
            let (name, memory) = rest.rsplit_once(',')?;
            let name = name.trim();
            let base = name
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or(name)
                .to_ascii_lowercase();
            if name.contains('[') || SHELL.contains(&base.as_str()) {
                return None;
            }
            Some(GpuProcess {
                pid: pid.trim().parse().ok()?,
                name: name.to_string(),
                memory_mib: memory.trim().parse().ok(),
            })
        })
        .collect()
}

// --- dGPU belleği: Windows'un GPU sayaçları (Görev Yöneticisi'nin kaynağı) ---

const NVIDIA_VENDOR_ID: u32 = 0x10DE;
const MIB: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DgpuMemory {
    pub used_mib: u32,
    pub total_mib: u32,
}

/// NVIDIA bağdaştırıcısının sayaç adlarındaki etiketi (`luid_0x…_0x…`) ve toplam belleği (MiB).
fn nvidia_adapter() -> Option<(String, u32)> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut index = 0;
        while let Ok(adapter) = factory.EnumAdapters1(index) {
            let desc = adapter.GetDesc1().ok()?;
            if desc.VendorId == NVIDIA_VENDOR_ID {
                let luid = desc.AdapterLuid;
                return Some((
                    luid_tag(luid.HighPart as u32, luid.LowPart),
                    (desc.DedicatedVideoMemory as u64 / MIB) as u32,
                ));
            }
            index += 1;
        }
        None
    }
}

fn luid_tag(high: u32, low: u32) -> String {
    format!("luid_0x{high:08X}_0x{low:08X}")
}

/// Bir GPU bellek sayacı sınıfının satırları: (ad, ayrılmış bayt, paylaşılan bayt).
fn gpu_memory_rows(class: &str) -> Result<Vec<(String, u64, u64)>> {
    let svc = connect("ROOT\\CIMV2")?;
    let query = format!("SELECT Name, DedicatedUsage, SharedUsage FROM {class}");
    let mut rows = Vec::new();
    unsafe {
        let en = svc
            .ExecQuery(&BSTR::from("WQL"), &BSTR::from(query), enum_flags(), None)
            .map_err(os_err)?;
        loop {
            let mut objs = [None];
            let mut returned = 0u32;
            en.Next(WBEM_INFINITE, &mut objs, &mut returned)
                .ok()
                .map_err(os_err)?;
            let Some(obj) = objs[0].take() else { break };
            // WMI 64 bit sayıları metin olarak verir.
            let text = |name: &str| {
                get_prop(&obj, name)
                    .ok()
                    .and_then(|v| BSTR::try_from(&v).ok())
                    .map(|b| b.to_string())
            };
            let bytes = |name: &str| text(name).and_then(|t| t.parse::<u64>().ok()).unwrap_or(0);
            if let Some(name) = text("Name") {
                rows.push((name, bytes("DedicatedUsage"), bytes("SharedUsage")));
            }
        }
    }
    Ok(rows)
}

/// dGPU'nun kullanılan ve toplam belleği; dGPU yoksa `None`.
pub fn dgpu_memory() -> Result<Option<DgpuMemory>> {
    let Some((tag, total_mib)) = nvidia_adapter() else {
        return Ok(None);
    };
    let rows = gpu_memory_rows("Win32_PerfFormattedData_GPUPerformanceCounters_GPUAdapterMemory")?;
    let used: u64 = rows
        .iter()
        .filter(|(name, ..)| on_adapter(name, &tag))
        .map(|r| r.1)
        .sum();
    Ok(Some(DgpuMemory {
        used_mib: (used / MIB) as u32,
        total_mib,
    }))
}

fn on_adapter(counter_name: &str, tag: &str) -> bool {
    counter_name
        .to_ascii_uppercase()
        .contains(&tag.to_ascii_uppercase())
}

/// `pid_1234_luid_…` biçimindeki sayaç adından süreç kimliği.
fn counter_pid(counter_name: &str) -> Option<u32> {
    counter_name
        .strip_prefix("pid_")?
        .split('_')
        .next()?
        .parse()
        .ok()
}

fn process_image(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(handle);
        ok.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// Sonlandırılması sistemi bozacak süreç mi: Windows klasöründen çalışanlar
/// (dwm, explorer, csrss, kabuk bileşenleri) listeye hiç alınmaz.
fn is_system_image(path: &str) -> bool {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let mut root = root.to_ascii_lowercase();
    if !root.ends_with('\\') {
        root.push('\\');
    }
    path.to_ascii_lowercase().starts_with(&root)
}

/// dGPU'da bellek tutan süreçler, en çok tutandan aza doğru.
/// Sistem süreçleri, yolu okunamayan (korumalı) süreçler ve bu program atlanır.
pub fn dgpu_memory_processes() -> Result<Vec<GpuProcess>> {
    let Some((tag, _)) = nvidia_adapter() else {
        return Ok(Vec::new());
    };
    let rows = gpu_memory_rows("Win32_PerfFormattedData_GPUPerformanceCounters_GPUProcessMemory")?;
    let own = std::process::id();
    let mut procs: Vec<GpuProcess> = rows
        .into_iter()
        .filter(|(name, dedicated, shared)| on_adapter(name, &tag) && dedicated + shared > 0)
        .filter_map(|(name, dedicated, _)| {
            let pid = counter_pid(&name).filter(|&pid| pid > 4 && pid != own)?;
            let image = process_image(pid).filter(|path| !is_system_image(path))?;
            Some(GpuProcess {
                pid,
                name: image,
                memory_mib: Some((dedicated / MIB) as u32),
            })
        })
        .collect();
    procs.sort_by_key(|p| std::cmp::Reverse(p.memory_mib));
    procs.dedup_by_key(|p| p.pid);
    Ok(procs)
}

// --- dGPU kullanımı: Windows'un GPU motoru sayaçları ---

/// Etiket bulunamadığında ya da sayaçlarda karşılığı kalmadığında (dGPU kapatılıp açılınca
/// etiketi değişir) kaç örnekte bir yeniden aranacağı.
const ADAPTER_LOOKUP_EVERY: u32 = 12;

/// dGPU'nun kullanım yüzdesini ölçer; Görev Yöneticisi gibi en yoğun motorun değerini verir.
///
/// Sayaçlar çekirdeğin GPU zamanlayıcısından gelir: sürücüye soru gitmez, uyuyan dGPU
/// uyanmaz. Aynı veriyi WMI de sunar ama orada tek sorgu ~0,4 sn sürüyor; burada sayaç
/// kitaplığı (PDH) doğrudan kullanılır.
pub struct DgpuLoadMeter {
    query: isize,
    counter: isize,
    /// NVIDIA bağdaştırıcısının sayaç adlarındaki etiketi.
    tag: Option<String>,
    /// Etiketin sayaçlarda karşılığı olmadan geçen örnek sayısı.
    unmatched: u32,
}

impl DgpuLoadMeter {
    pub fn open() -> Result<Self> {
        let fail = |step: &str, code: u32| Error::Os(format!("GPU sayaçları ({step}): {code:#010X}"));
        let (mut query, mut counter) = (0isize, 0isize);
        unsafe {
            let rc = PdhOpenQueryW(PCWSTR::null(), 0, &mut query);
            if rc != 0 {
                return Err(fail("sorgu", rc));
            }
            // İngilizce ad: sayaç adları Windows'un diline göre çevrilir, bu çağrı çevrilmemiş adı alır.
            let rc = PdhAddEnglishCounterW(
                query,
                w!("\\GPU Engine(*)\\Utilization Percentage"),
                0,
                &mut counter,
            );
            if rc != 0 {
                PdhCloseQuery(query);
                return Err(fail("sayaç", rc));
            }
            // Oran sayacı iki toplama arasındaki farktan hesaplanır; ilki yalnızca başlangıçtır.
            PdhCollectQueryData(query);
        }
        Ok(DgpuLoadMeter {
            query,
            counter,
            tag: nvidia_adapter().map(|(tag, _)| tag),
            unmatched: 0,
        })
    }

    /// Önceki çağrıdan bu yana dGPU kullanımı (yüzde). dGPU yoksa 0; sayaçlar bu kez
    /// okunamadıysa `None`.
    pub fn sample(&mut self) -> Option<u32> {
        let rows = self.read()?;
        let on_dgpu: Vec<(&str, f64)> = match &self.tag {
            Some(tag) => rows
                .iter()
                .filter(|(name, _)| on_adapter(name, tag))
                .map(|(name, pct)| (name.as_str(), *pct))
                .collect(),
            None => Vec::new(),
        };
        if on_dgpu.is_empty() {
            if self.unmatched % ADAPTER_LOOKUP_EVERY == 0 {
                self.tag = nvidia_adapter().map(|(tag, _)| tag);
            }
            self.unmatched += 1;
            return Some(0);
        }
        self.unmatched = 0;
        Some(busiest_engine_pct(&on_dgpu))
    }

    /// Bütün GPU motoru sayaçları: (ad, yüzde). Henüz iki örneği olmayan satırlar atlanır.
    fn read(&mut self) -> Option<Vec<(String, f64)>> {
        unsafe {
            if PdhCollectQueryData(self.query) != 0 {
                return None;
            }
            let (mut size, mut count) = (0u32, 0u32);
            let rc = PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                None,
            );
            if rc != PDH_MORE_DATA {
                return None;
            }
            // Öğeler işaretçi ve double taşır; arabellek 8 bayta hizalı olmalı.
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            let items = buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let rc = PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                Some(items),
            );
            if rc != 0 {
                return None;
            }
            let rows = std::slice::from_raw_parts(items, count as usize)
                .iter()
                .filter(|item| {
                    matches!(
                        item.FmtValue.CStatus,
                        PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA
                    )
                })
                .filter_map(|item| {
                    Some((item.szName.to_string().ok()?, item.FmtValue.Anonymous.doubleValue))
                })
                .collect();
            Some(rows)
        }
    }
}

impl Drop for DgpuLoadMeter {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

/// Sayaç adları `pid_…_luid_…_phys_0_eng_3_engtype_3D` biçimindedir: her süreç, her motor için
/// ayrı satır. Bir motorun kullanımı süreçlerinin toplamıdır; sonuç en yoğun motorunkidir.
fn busiest_engine_pct(rows: &[(&str, f64)]) -> u32 {
    let mut engines: Vec<(&str, f64)> = Vec::new();
    for &(name, pct) in rows {
        let Some((_, engine)) = name.rsplit_once("_eng_") else {
            continue;
        };
        match engines.iter_mut().find(|(known, _)| *known == engine) {
            Some((_, total)) => *total += pct,
            None => engines.push((engine, pct)),
        }
    }
    let busiest = engines.iter().map(|&(_, total)| total).fold(0.0, f64::max);
    busiest.round().clamp(0.0, 100.0) as u32
}

/// Süreci sonlandırır ve çıkması için en fazla 2 sn bekler.
pub fn terminate_process(pid: u32) -> Result<()> {
    unsafe {
        let handle =
            OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid).map_err(os_err)?;
        let result = TerminateProcess(handle, 1);
        if result.is_ok() {
            WaitForSingleObject(handle, 2_000);
        }
        let _ = CloseHandle(handle);
        result.map_err(os_err)
    }
}

/// Sistemi hemen yeniden başlatır.
pub fn reboot() -> Result<()> {
    let out = run("shutdown.exe", &["/r", "/t", "0"])?;
    if out.status.success() {
        Ok(())
    } else {
        Err(Error::Os(format!(
            "shutdown çıkış kodu {:?}",
            out.status.code()
        )))
    }
}

pub fn is_elevated() -> bool {
    unsafe { IsUserAnAdmin().as_bool() }
}

/// Aynı programı yönetici olarak yeniden başlatır (UAC onayı ister).
/// Kullanıcı reddederse `false`.
pub fn relaunch_elevated(args: &str) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let instance = unsafe {
        ShellExecuteW(
            None,
            w!("runas"),
            &HSTRING::from(exe.as_os_str()),
            &HSTRING::from(args),
            None,
            SW_SHOWNORMAL,
        )
    };
    // ShellExecute başarıyı 32'den büyük bir değerle bildirir.
    instance.0 as usize > 32
}

/// Programa gömülü simgeyi (1 numaralı kaynak) pencerenin sınıfına atar: başlık çubuğu ve
/// görev çubuğu bunu gösterir. Pencerenin kendi simgesi yerine sınıf simgesi kullanılır, çünkü
/// arayüz kitaplığı pencere simgesini her özellik güncellemesinde sıfırlar ve Windows o zaman
/// sınıf simgesine düşer. Kaynak yoksa pencere Windows'un genel simgesiyle kalır.
pub fn apply_exe_icon(hwnd: isize) {
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        // Tamsayı kaynak kimliği, adın yerine işaretçi değeri olarak verilir (MAKEINTRESOURCE).
        let resource = windows::core::PCWSTR(std::ptr::without_provenance::<u16>(1));
        for (slot, metric) in [(GCLP_HICON, SM_CXICON), (GCLP_HICONSM, SM_CXSMICON)] {
            let size = GetSystemMetrics(metric);
            if let Ok(icon) = LoadImageW(module, resource, IMAGE_ICON, size, size, LR_SHARED) {
                SetClassLongPtrW(HWND(hwnd as *mut _), slot, icon.0 as isize);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_data_from_mof() {
        let mof = "\ninstance of GB_WMIACPI_Event\n{\n\tActive = TRUE;\n\tData = {204, 1, 0,\n 0};\n\tInstanceName = \"ACPI\\\\PNP0C14\\\\DCK_0\";\n\tSECURITY_DESCRIPTOR = {1, 2};\n};\n";
        assert_eq!(parse_event_data(mof), Some(vec![204, 1, 0, 0]));
        assert_eq!(
            parse_event_data("instance of X {\n\tActive = TRUE;\n\tMetaData = {9};\n};"),
            None
        );
    }

    #[test]
    fn counter_names() {
        let name = "pid_15392_luid_0x00000000_0x0000FD40_phys_0";
        assert_eq!(counter_pid(name), Some(15392));
        assert!(on_adapter(name, &luid_tag(0, 0xFD40)));
        assert!(!on_adapter(name, &luid_tag(0, 0x1013E)));
        assert_eq!(counter_pid("luid_0x00000000_0x0000FD40_phys_0"), None);
    }

    #[test]
    fn busiest_engine_sums_processes() {
        let rows = [
            ("pid_10_luid_0x00000000_0x0000FFBD_phys_0_eng_0_engtype_3D", 61.4),
            ("pid_22_luid_0x00000000_0x0000FFBD_phys_0_eng_0_engtype_3D", 30.2),
            ("pid_10_luid_0x00000000_0x0000FFBD_phys_0_eng_1_engtype_VideoDecode", 12.0),
            ("pid_22_luid_0x00000000_0x0000FFBD_phys_0_eng_11_engtype_Copy", 3.0),
            ("adsiz", 99.0),
        ];
        assert_eq!(busiest_engine_pct(&rows), 92);
        // Yuvarlama payıyla 100'ü aşan toplam kırpılır; boş liste 0'dır.
        assert_eq!(busiest_engine_pct(&[rows[0], rows[0]]), 100);
        assert_eq!(busiest_engine_pct(&[]), 0);
    }

    #[test]
    fn system_images() {
        std::env::set_var("SystemRoot", "C:\\Windows");
        assert!(is_system_image("C:\\WINDOWS\\System32\\dwm.exe"));
        assert!(is_system_image("c:\\windows\\explorer.exe"));
        assert!(!is_system_image("C:\\WindowsApps\\x.exe"));
        assert!(!is_system_image("C:\\llm\\server.exe"));
    }

    #[test]
    fn compute_apps_filter() {
        let csv = "1234, C:\\Games\\game.exe, 5120\n88, C:\\Windows\\System32\\dwm.exe, 300\n\
                   90, [Insufficient Permissions], [N/A]\n77, C:\\Windows\\explorer.exe, 12\n\
                   555, C:\\llm\\server.exe, [N/A]\n";
        let got = parse_compute_apps(csv);
        assert_eq!(
            got,
            vec![
                GpuProcess {
                    pid: 1234,
                    name: "C:\\Games\\game.exe".into(),
                    memory_mib: Some(5120)
                },
                GpuProcess {
                    pid: 555,
                    name: "C:\\llm\\server.exe".into(),
                    memory_mib: None
                },
            ]
        );
        assert!(parse_compute_apps("").is_empty());
    }
}
