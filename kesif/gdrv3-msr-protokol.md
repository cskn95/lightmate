# gdrv3.sys MSR protokolü (gdrv3.sys 1.2.0.1, GIOV3, 2026-12-15'te çıkarıldı)

GiMATE CPU güç sınırını `YccDrvv3.dll` → `gdrv3.sys` üzerinden MSR yazarak koyuyordu. YccDrvv3.dll
kaldırmayla gitti; gdrv3.sys (GIGABYTE imzalı, `C:\Windows\System32\drivers`) kaldı. Protokol
doğrudan .sys'ten söküldü (iced-x86). Sürücü bir KMDF sürücüsü; komutlar WDF kuyruğunun
`EvtIoDeviceControl` geri çağrısında (PAGE bölümü, RVA 0xB470) işleniyor.

- **Aygıt:** `\Device\GIOV3`, bağ `\DosDevices\GIOV3` → kullanıcı modunda `\\.\GIOV3`.
- **Servis:** `gdrv3` (Stopped/Manual). Açmadan önce SCM ile başlatılmalı (yönetici).
- **İşlemci üreticisi denetleniyor** (CPUID): yazma izni Intel ("GenuineIntel") ve AMD için ayrı.

## Birleşik MSR komutu — IOCTL `0xC3502584`
METHOD_BUFFERED (giriş ve çıkış aynı 32 baytlık sistem arabelleği), giriş ve çıkış uzunluğu 0x20.
32 baytlık yapı:

| Ofset | Giriş | Çıkış |
|---|---|---|
| 0x00 | işlem: 1 = oku, 0 = yaz | — |
| 0x08 | MSR indeksi (ECX) | — |
| 0x10 | (yazıda) değer düşük 32 | okunan düşük 32 |
| 0x18 | (yazıda) değer yüksek 32 | okunan yüksek 32 |

- **Oku (işlem=1):** satır içi `rdmsr`; `değer = düşük32 | (yüksek32 << 32)`. İzin denetimi **yok**.
- **Yaz (işlem=0):** satır içi `wrmsr`; önce izin kapısı (0x2DC0) çağrılır, geçmezse
  `STATUS_ACCESS_DENIED` (0xC0000022) döner, yazma olmaz.

## Yazma izin listesi (Intel), gate 0x2DC0'den
İzin verilen MSR'ler: `0x150, 0x199, 0x1A0, 0x1AA, 0x1AD, 0x1AE, 0x1AF, 0x606, 0x607, 0x608,
0x610, 0x620, 0x650, 0x651, 0x770, 0x773, 0x774`.
**Bize gereken `0x606` (RAPL birim) ve `0x610` (paket güç limiti) listede** → yazılabilir.

## RAPL (GiMATE'in CPUOC.dll::Write'ından)
- `0x606` MSR_RAPL_POWER_UNIT: bit[3:0] güç birimi → watt/birim = `0.5^bit[3:0]`; bit[19:16] zaman
  birimi → sn/birim = `0.5^bit[19:16]`.
- `0x610` MSR_PKG_POWER_LIMIT (oku-değiştir-yaz): PL1 ham = `PL1_watt / güç_birimi` (15 bit, [14:0]),
  bit15 PL1 etkin, bit16 PL1 clamp, [23:17] PL1 zaman penceresi; PL2 [46:32], bit47 etkin,
  bit48 clamp, [55:49] PL2 zaman penceresi; bit63 kilit. Zaman penceresi log2 kodlu (GetTau).
- Yalnızca MSR okuma/yazma kullanılacak; sürücünün keyfi bellek eşleme komutlarına dokunulmayacak.

## Donanımda doğrulama (2026-12-15, okuma)
`a16ctl cpu` → `PL1 80 W, PL2 82 W, pencere 56.000 s`. gdrv3 Stopped→Running otomatik başladı.
PL2 82 W ve pencere 56.0 s, GiMATE'in Turbo tablosundaki değerlerle **birebir** → protokol ve RAPL
çözümlemesi doğru. (Perfmon `RAPL_Package0_PKG\Power` sayacı mW birimli, ~52 W yük; yalnızca yan kontrol.)
Yazma yolu (0x610 oku-değiştir-yaz) henüz donanımda denenmedi.
