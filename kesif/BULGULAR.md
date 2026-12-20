# GiMATE yeniden yazımı — keşif bulguları

Makine: GIGABYTE GAMING A16 PRO DYH (SKU GA6DYH), BIOS FB03 (2025-09-05), EC 3.2, Core 7 240H,
NVIDIA `PCI\VEN_10DE&DEV_2C19`, ODM Compal. Keşif tarihi: 2026-12-13.

Kaynak: Gigabyte'ın kurulu .NET ikililerinin IL dökümü (salt okunur), kayıt defteri, günlükler, ACPI tabloları.
Hiçbir firmware yazma çağrısı yapılmadı. "DOĞRULANMADI" işaretli satırlar canlı denenmedi.

## 1. Firmware arayüzü (WMI)

- Ad alanı `root\WMI`, sınıflar `GB_WMIACPI_Get`, `GB_WMIACPI_Set`, `GB_WMIACPI_Event`; örnek `ACPI\PNP0C14\DCK_0`.
- ACPI: Get = `WMBC` (GUID `ABBC0F6F-8EA1-11D1-00A0-C90629100000`), Set = `WMBD` (`ABBC0F75-…`), olay = bildirim `0xD2` (`ABBC0F72-…`).
- Çağrılar yönetici yetkisi ister (yetkisiz denemede `0x80041003`).
- Girdi parametresi `Data`, çıktı `Data` / `DataOut`. Metot kimliği = WMI `WmiMethodId` (Linux sürücüsündeki kimliklerle aynı).
- **Sınıf tanımları Windows'ta ya da firmware'de yok.** Aygıt (`ACPI\PNP0C14\DCK`) yalnızca veri bloklarını sunar; şemayı GiMATE getirir (`C:\Windows\SysWOW64\acpimof.dll` + `HKLM\SYSTEM\CurrentControlSet\Services\WmiAcpi\MofImagePath`) ve kaldırılırken ikisini de siler. Kaldırma sonrası ilk açılışta sınıflar yok olur, her çağrı `0x80041010` verir (2026-12-14'te yaşandı). Bu yüzden program şemayı kendi taşır: [firmware.mof](../crates/hw/src/firmware.mof) ikiliye gömülüdür ve sınıflardan biri eksikse ilk bağlantıda `root\WMI` deposuna kaydedilir (kalıcı, yönetici ister). Tam döküm: [wmi-sinif-dokumu.txt](wmi-sinif-dokumu.txt).

## 2. GPU modu

| Kullanıcı modu | MUX (`SetPEG2orSG2`, id 230) | dGPU gücü (`SetNvPowerConfig`, id 81) | Uygulama |
|---|---|---|---|
| Yalnızca dGPU | 1 (ayrık) | dokunulmaz | yeniden başlatma |
| Optimus | 0 (dinamik) | 4 (açık) | canlı |
| Yalnızca iGPU | 0 (dinamik) | 3 (kapalı) | canlı |
| Auto (GiMATE'te var) | 0 | prizde 4, pilde 3 | canlı |

- MUX okuma: `GetPEG2orSG2` → 1 ayrık, 2 MSHybrid, diğer = dinamik. Bu modelde GiMATE yalnızca 0 ve 1 yazıyor.
- `SetNvPowerConfig` 0/1 ayrı bir anlam taşır (performans profilinde GPU boost); 3/4 güç kesme/açma.
- Yetenek: `getAiPowerCtlCapability` (id 235) → 0 yok, 1 var, 2 açılış ayarıyla var.
- dGPU varlığı firmware'den okunmuyor; `Win32_VideoController` içinde "NVIDIA" aranıyor.

Açma sırası: 4 yaz → 7 sn bekle → `pnputil /scan-devices` → NVIDIA servislerini başlat.
Kapama sırası: GPU'yu kullanan süreçleri listele (`nvidia-smi --query-compute-apps`), onayla sonlandır → 1 sn bekle → 3 yaz → 1 sn → aygıt taraması → NVIDIA hâlâ görünüyorsa 3'ü bir kez daha yaz.
Açma ile kapama arasında en az 12 sn.

**Kendi penceremiz dGPU'da çizilmemeli** (2026-12-14'te yaşandı): OpenGL ile çizen pencere Optimus'ta NVIDIA'ya düştü; dGPU kapatılınca sürücü "The GPU has been disconnected" kaydını düştü, pencere boş çerçeve olarak kaldı ve yeni açılışlar o ölü pencereye yönlendi. Pencere artık yazılım çizicisiyle çiziliyor.

Kilitler: MUX ayrıkken güce dokunma; HDMI takılıyken kapatma (`getSecondDisplay` == 1); NVIDIA DDS etkinken kapatma;
MUX değeri okunamıyorsa hiçbir şey yazma; USB-PD ile şarj "pil" sayılır (`getPdChargeInStatus` == 1).

Uyarı (dış kaynak, DOĞRULANMADI): `gigabyte-laptop-wmi` hata kaydı #52'ye göre A16 firmware'inde (FB06) id 0x51'e 2/3 yazmak
kalıcı bir CMOS bayrağı bırakabiliyor. Bu makinede GiMATE 3/4'ü günlük olarak kullanıyor (servis günlüğünde görülüyor).

## 3. Performans modu

Modlar: 0 Sessiz, 1 Dengeli, 2 Turbo. Pilde yalnızca 0 ve 1. Durum firmware'den okunmuyor, uygulama saklıyor.

| Mod | `SetFanModeNotify` (237) | `SetFixedFanStatus` (106) | `SetStepFanStatus` (103) | `SetAutoFanStatus` (113) | `SetNvThermalTarget` (87) | `SetNvPowerConfig` prizde |
|---|---|---|---|---|---|---|
| Sessiz | 0 | 0 | 0 | 0 | 1 | 0 |
| Dengeli | 1 | 0 | 0 | 0 | 0 | 0 |
| Turbo | 2 | 0 | 0 | 1 | 0 | 1 |

Pilde `SetNvPowerConfig` her zaman 0. dGPU yoksa bu çağrı atlanıyor.

CPU güç sınırları firmware çağrısı değil: `CPUOC.dll`, `YccDrvv3.dll` çekirdek sürücüsüyle MSR/MMIO'ya PL1/PL2/Tau yazıyor.
Tablo [cpu-guc-tablosu-GA6DVH.xml](cpu-guc-tablosu-GA6DVH.xml) içinde (bu modelin GA6DVH tablosunu kullandığı DOĞRULANMADI).
`single` = dGPU boşta, `double` = dGPU yük altında; son ek 0 priz, 1 pil, 2 USB-PD.

**Artık biz de yazıyoruz** (2026-12-16): firmware profil değişince CPU PL'yi değiştirmiyor (üç profilde de
80/82 ölçüldü), bu yüzden GiMATE gibi her profille PL yazıyoruz. Yol: GIGABYTE'ın imzalı `gdrv3.sys`
sürücüsü (`\\.\GIOV3`), IOCTL `0xC3502584` ile MSR oku/yaz — tam protokol [gdrv3-msr-protokol.md](gdrv3-msr-protokol.md).
Rust: `crates/hw/src/cpu.rs` + `PerfMode::cpu_limits` (crates/core/src/perf.rs); `set_perf_mode` artık PL de yazar
(sürücü yoksa atlar). Kullanılan değerler GA6DVH "dGPU boşta" sütunu: Sessiz 45/65 (pil 45/45), Dengeli 65/82
(pil 65/65), Performans 70/82. Donanımda doğrulandı: profil geçişinde PL bu değerlere oturuyor.

**dGPU yükteyken PL1 düşürme** (2026-12-19): tablonun "dGPU yükte" sütunu da uygulanıyor. Motor 5 sn'de bir
dGPU kullanımına bakar (Windows'un `GPU Engine` sayaçları, PDH ile; sürücüye sorulmaz, okuma ~1,5 ms). Kullanım
art arda 2 örnekte ≥ %40 ise "yükte", art arda 6 örnekte < %15 ise "boşta" sayılır (eşikler bizim seçimimiz;
GiMATE'inki bilinmiyor). Durum değişince CPU sınırı aynı profilin öbür sütununa yazılır ve
`motor-gunluk.txt` dosyasına "dGPU yükte: CPU sınırı 40/82 W (Performans)" gibi bir satır düşer. Profil,
okunan PL1/PL2'den tanınır; tabloda olmayan bir değer (elle `a16ctl cpu set`, firmware öntanımı 80/82)
olduğu gibi bırakılır. Kod: `DgpuLoad` + `PerfMode::from_cpu_limits` (perf.rs), `DgpuLoadMeter` (windows.rs),
`laptop::sync_cpu_limits`, `engine::watch_dgpu_load`. Elle bakmak için: `a16ctl gpu load`, `a16ctl cpu`.

Gerekçe (DOĞRULANMADI, 2026-12-19 itibarıyla sınanıyor): DSDT'de `SetFanModeNotify` (237) NVIDIA Dynamic
Boost'un CPU hedefini (`\_SB.NPCF.ATPP`) profile göre 25 / 30 / 40 W yapıyor; Performans'taki 40 W, tablonun
"dGPU yükte" PL1'iyle aynı. CPU bu hedefin üstünde çekerse Dynamic Boost GPU'dan güç geri alıyor olabilir
(oyunda GPU'nun 125 W'ta kalması bununla açıklanmaya çalışılıyor).

Derleme notu: proje yolu uzun olduğu için `target` klasörü proje içinde kalırsa bağlayıcı LNK1104 verir
(260 karakter sınırı). `CARGO_TARGET_DIR` kısa bir yola ayarlanmalı. Önceki sürümün ikilileri `bin\onceki`
altında; geri dönmek için `kur.ps1 -Kaynak <proje>\bin\onceki`.

| Mod | Priz, dGPU boşta | Priz, dGPU yükte | Pil, dGPU boşta | Pil, dGPU yükte |
|---|---|---|---|---|
| Sessiz | 45 / 65 W | 20 / 65 W | 45 / 45 W | 15 / 30 W |
| Dengeli | 65 / 82 W | 25 / 82 W | 65 / 65 W | 20 / 55 W |
| Turbo | 70 / 82 W | 40 / 82 W | — | — |

(PL1 / PL2, Tau 56 sn.)

Yeniden uygulama: uykudan dönüşte ve priz/pil/PD değişiminde tüm blok yeniden gönderiliyor.
Fan tam ölçek değeri 229. `getRpm1..4` bu modelde bayt takası olmadan RPM, `getCpuTemp` doğrudan °C.

## 4. Şarj limiti

| Hedef | `SetChargePolicy` (100) | `SetChargeStop` (101) |
|---|---|---|
| %100 | 0 | 100 |
| %80 | 4 | 80 |
| %60 | 4 | 60 |

GiMATE geri okumuyor (kayıt defterinde tutuyor). `GetChargePolicy` / `GetChargeStop` mevcut, canlı DOĞRULANMADI.
Açılışta `SetChargeMode(1)` gönderiliyor.

## 5. Klavye aydınlatma (USB HID)

- Aygıt VID `0414` PID `8105`, tek bölge RGB. Arayüz `MI_03`, kullanım sayfası `0xFF01`, 9 baytlık feature report (rapor kimliği 0).
- Düzen: `[0]=00, [1]=komut, [2]=seçenek, [3]=desen, [4]=hız, [5]=parlaklık, [6]=renk dizini, [7]=yön, [8]=sağlama`.
- Sağlama: `0xFF − (bayt 1..7 toplamı & 0xFF)`.

| Amaç | Bayt 1..7 | Not |
|---|---|---|
| Özel renk | `14 00 01 RR GG BB 00` | ardından 25 ms bekle |
| Efekt | `08 00 MOD HIZ PAR 09 00` | renk dizini 9 = özel renk |
| Firmware sürümü | `80 00 00 00 00 00 00` | 10 ms sonra oku; `(b[2]<<8)|b[3]` = `0CDB` |
| Güç tasarrufu oku / yaz | `8A …` / `0A DURUM …` | 1 = hep açık, 0 = boşta sön |
| Efekt oku | `88 …` | bu modelde DOĞRULANMADI |

- MOD: Static 1, Pulse 2, Cycle 3, RGB Pulse 4, Cycle Pulse 5.
- HIZ (seviye 0..10): 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 1.
- PAR (seviye 0..10): 0, 5, 10, 15, 20, 24, 32, 35, 40, 45, 50.
- Kapatma: siyah özel renk + Static. Kaydetme paketi yok.
- Fn+Space parlaklığı firmware kendisi çeviriyor (0 / 24 / 32 / 50).
- `MI_04` standart HID LampArray (kullanım sayfası `0x59`). Windows Dynamic Lighting bu aygıt için kapalı; açılırsa efekti ezer.

Örnek (renk CE00FF, Static, hız 7, parlaklık 5): `00 14 00 01 CE 00 FF 00 1D`, sonra `00 08 00 01 03 18 09 00 D2`.

## 5b. Özel tuşlar (A16 Pro'da ölçüldü, 2026-12-13)

Olay alanı `EventDetail` değil **`Data`** (bayt dizisi). Firmware olayları geliyor (ekran bağlanınca `A1 01` görüldü) ama tuşlar bu yoldan gelmiyor:

| Tuş | Geldiği yol | Değer |
|---|---|---|
| F7'nin performans işlevi (Fn'siz, medya katmanı) | Klavyenin HID raporu, kullanım sayfası `FF02`, kullanım `0001` | `04 00 00 84` |
| Fn tuşunun kendisi (tek başına) | Sıradan tuş basışı | `F20` (sanal tuş `0x83`, tarama kodu `0x6B`) |
| GiMATE tuşu (F12 ile Del arası) | Aynı HID kanalı | `04 00 00 91` |
| Parlaklık azalt / artır | Tüketici denetimi (`000C`) | `03 70 00` / `03 6F 00` |

Üretici kodu aynı kanalda `80` (kilitle), `81` (dokunmatik yüzey), `94` (Win kilidi), `95` (Fn kilidi), `97`–`99` (kilit ışıkları) kodlarını işliyor (`NB_Controler::Message_handler`). Performans tuşunu GiMATE'te yakalayan bileşen çözümlenen .NET dosyalarında değil; `ucNotebook` yalnızca `HOTKEY = PfmModeChange` komutunu alıyor.

Klavyenin HID koleksiyonları (VID 0414, PID 8105): `FF00/01` (MI_01), `FF02/01` ve `FF89/10` (MI_02), `FF01/01` (MI_03, ışık), `0059/01` (MI_04).

Fn+F7 olağan F7 tuşunu gönderir. İlk iki eşleştirme denemesinde Fn ile F7'nin kodları karıştırıldı; yukarıdaki tablo kullanıcının üç ayrı basışla doğruladığı son durumdur. İki bağlama da HID kanalından geldiği için motorun klavye kancasına gereği yoktur.

Motor bu bağlamaları `C:\ProgramData\A16Kontrol\tuslar.txt` dosyasından okur (bir işleve virgülle birden çok tuş yazılabilir); `listen=true` yapılıp motora "ayarı oku" işareti verilince gördüğü özel tuşları ve HID raporlarını `motor-gunluk.txt` dosyasına yazar.

## 6. Olaylar (`GB_WMIACPI_Event`, bayt 0 = kod, bayt 1 = değer)

| Kod | Anlam |
|---|---|
| `0xA1` | HDMI / ikinci ekran (1 = takılı) |
| `0xA2` | USB-PD şarj (0 yok, 2 = 100 W üstü) |
| `0xCC` | Performans modu tuşu, yalnızca klavye tipi 3 olan modellerde (`PfmCtrl::wmiHook_wmiEvent`). **A16 Pro'da gelmiyor.** |
| `0xCE` | GiMATE tuşu (dış kaynak). **A16 Pro'da gelmiyor.** |
| `0xEF` | Kapak (0 kapalı, 1 açık) |
| `0xF6` | Klavye ışığı seviyesi |
| `0xC9` / `0xCA` / `0xCB` / `0xCF` | Fn kilidi / dokunmatik yüzey / Win kilidi / uçak modu |

## 7. Mevcut GiMATE yığını (ölçüm)

9 süreç, 210 MB çalışma belleği, 6,0 GB ayrılmış özel bellek (büyük kısmı yerel LLM), diskte 18,7 GB.
Donanım yazan bileşenler: `GBTService` / `ucNotebook` (performans, şarj), `Gbt.GpuPowerGear.Service` (dGPU), GCC RGB servisi (klavye).
Bunlar çalışırken priz/pil değişiminde ve uykudan dönüşte kendi ayarlarını yeniden yazarlar.

## 8. Linux için hazır olanlar

- `tangalbert919/gigabyte-laptop-wmi` (GPL-2.0+): aynı GUID'ler; şarj limiti, fan modları, sıcaklık/RPM. Gaming A16 (2025+) destekli.
- `JoseLopez36/gigabyte-laptop-wmi-A16`: Intel A16 için performans modu (id 0xED).
- `goodeesh/GigaMate` (Rust, MIT): daemon + CLI + tepsi; mimari olarak en yakın örnek.
- Linux'ta kullanıcı alanından genel WMI çağrısı yok; çekirdek sürücüsü gerekir. Klavye `hidraw` ile aynı paketleri alır.
- Ham ACPI tabloları: [acpi](acpi) klasörü.

## 9. Açık kalanlar

- Bu modelin hangi CPU güç tablosunu seçtiği ve EC'nin, sürücü olmadan CPU sınırlarını ne kadar kendisi yönettiği.
- `GetChargePolicy` / `GetChargeStop` ve HID `88` geri okumalarının canlı davranışı.
- Gigabyte servisleri arası iletişimin tamamı çözümlenmedi; yeni uygulama firmware'e doğrudan gittiği için gerekmiyor.
