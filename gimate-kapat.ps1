# GiMATE'i tamamen kapatır ve hiçbir parçası kendiliğinden başlamayacak biçimde devre dışı
# bırakır. Hiçbir şeyi silmez ya da kaldırmaz; GiMATE kurulu kalır. Yönetici olarak çalıştırılır.
#
#   - Servisler: başlangıç türü "Devre dışı"
#   - Zamanlanmış görevler: devre dışı
#   - Oturum açılışında çalışan iki program (Run kaydı): Görev Yöneticisi'nin "Başlangıç
#     uygulamaları" sekmesindeki gibi kapalı işaretlenir
#   - GiMATE uygulamasının kendi başlangıç görevi: açıksa kapatılır
#
# Geri almak için: .\gimate-kapat.ps1 -GeriAl
param([switch]$GeriAl)

$ErrorActionPreference = 'Continue'
$cikti = Join-Path $PSScriptRoot 'kesif\gimate-kapat-cikti.txt'
$servisler = 'Gbt.GpuPowerGear.Service', 'GprocSrvc'
$gorevler = 'AI', 'aivisual', 'GimateServiceHelper'
$baslangic = 'GCCOSD', 'GbtPgOSD'
$klasorler = 'C:\Program Files\GIGABYTE\', 'C:\Program Files\WindowsApps\GiMATE_'

$HKLM = [uint32]2147483650
$HKCU = [uint32]2147483649
$onayAnahtari = 'SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run32'
$uygulamaGorevi = 'Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\SystemAppData\GiMATE_1mmjbktjj1mkp\GPilotAppId'

function Yaz([string]$satir) {
    $satir
    Add-Content -Path $cikti -Value $satir -Encoding utf8
}

# Kayıt defterine WMI üzerinden yazılır: değişiklik, betiği hangi program başlatmış olursa
# olsun gerçek kayıt defterine gider.
function Kayit([string]$yontem, [hashtable]$degerler) {
    Invoke-CimMethod -Namespace root\default -ClassName StdRegProv -MethodName $yontem -Arguments $degerler
}

New-Item -ItemType Directory -Force -Path (Split-Path $cikti) | Out-Null
Set-Content -Path $cikti -Value "gimate-kapat $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss') geri al: $GeriAl" -Encoding utf8

$kimlik = [System.Security.Principal.WindowsPrincipal][System.Security.Principal.WindowsIdentity]::GetCurrent()
if (-not $kimlik.IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Yaz 'HATA: Bu betik yönetici olarak çalıştırılmalı.'
    exit 1
}

if ($GeriAl) {
    foreach ($ad in $servisler) { Set-Service -Name $ad -StartupType Automatic }
    foreach ($ad in $gorevler) { Enable-ScheduledTask -TaskName $ad | Out-Null }
    # Kapatılmadan önceki değer: ilk bayt 06 = açık.
    [byte[]]$acik = @(6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
    foreach ($ad in $baslangic) {
        [void](Kayit 'SetBinaryValue' @{ hDefKey = $HKLM; sSubKeyName = $onayAnahtari; sValueName = $ad; uValue = $acik })
    }
    Yaz 'geri alındı: servisler otomatik, görevler ve başlangıç kayıtları açık. Yeniden başlatınca GiMATE döner.'
}
else {
    # 1. Çalışan her şeyi durdur.
    foreach ($ad in $gorevler) { Stop-ScheduledTask -TaskName $ad -ErrorAction SilentlyContinue }
    foreach ($ad in $servisler) { Stop-Service -Name $ad -Force -ErrorAction SilentlyContinue }
    foreach ($tur in 1..4) {
        $surecler = Get-CimInstance Win32_Process | Where-Object {
            $yol = $_.ExecutablePath
            $yol -and ($klasorler | Where-Object { $yol.StartsWith($_, [StringComparison]::OrdinalIgnoreCase) })
        }
        if (-not $surecler) { break }
        foreach ($s in $surecler) {
            Yaz "durduruluyor: $($s.ProcessId) $($s.Name)"
            Stop-Process -Id $s.ProcessId -Force -ErrorAction SilentlyContinue
        }
        Start-Sleep -Milliseconds 700
    }

    # 2. Kendiliğinden başlamayı kapat.
    foreach ($ad in $servisler) { Set-Service -Name $ad -StartupType Disabled }
    foreach ($ad in $gorevler) { Disable-ScheduledTask -TaskName $ad | Out-Null }

    # Başlangıç onayı: ilk bayt 03 = kapalı, ardından kapatılma zamanı.
    [byte[]]$kapali = @(3, 0, 0, 0) + [BitConverter]::GetBytes((Get-Date).ToFileTimeUtc())
    [void](Kayit 'CreateKey' @{ hDefKey = $HKLM; sSubKeyName = $onayAnahtari })
    foreach ($ad in $baslangic) {
        $sonuc = Kayit 'SetBinaryValue' @{ hDefKey = $HKLM; sSubKeyName = $onayAnahtari; sValueName = $ad; uValue = $kapali }
        if ($sonuc.ReturnValue -ne 0) { Yaz "HATA: başlangıç kaydı $ad kapatılamadı (kod $($sonuc.ReturnValue))" }
    }

    # GiMATE uygulamasının başlangıç görevi: 2 = açık, 1 = kullanıcı kapattı. Kayıt yoksa zaten kapalı.
    $durum = Kayit 'GetDWORDValue' @{ hDefKey = $HKCU; sSubKeyName = $uygulamaGorevi; sValueName = 'State' }
    if ($durum.ReturnValue -eq 0 -and $durum.uValue -eq 2) {
        [void](Kayit 'SetDWORDValue' @{ hDefKey = $HKCU; sSubKeyName = $uygulamaGorevi; sValueName = 'State'; uValue = [uint32]1 })
    }
}

# Son durum, geri okunarak yazılır.
foreach ($ad in $servisler) {
    $s = Get-CimInstance Win32_Service -Filter "Name = '$ad'"
    Yaz "servis $ad : $($s.State) / $($s.StartMode)"
}
foreach ($ad in $gorevler) { Yaz "görev $ad : $((Get-ScheduledTask -TaskName $ad).State)" }
foreach ($ad in $baslangic) {
    $v = Kayit 'GetBinaryValue' @{ hDefKey = $HKLM; sSubKeyName = $onayAnahtari; sValueName = $ad }
    $ilk = if ($v.ReturnValue -eq 0 -and $v.uValue) { '{0:X2}' -f $v.uValue[0] } else { 'yok' }
    Yaz "başlangıç kaydı $ad : onay baytı $ilk (03 = kapalı, 02/06 = açık)"
}
$durum = Kayit 'GetDWORDValue' @{ hDefKey = $HKCU; sSubKeyName = $uygulamaGorevi; sValueName = 'State' }
$metin = if ($durum.ReturnValue -eq 0) { "$($durum.uValue) (2 = açık)" } else { 'kayıt yok (kapalı)' }
Yaz "uygulama başlangıç görevi : $metin"
$kalan = Get-CimInstance Win32_Process | Where-Object {
    $yol = $_.ExecutablePath
    $yol -and ($klasorler | Where-Object { $yol.StartsWith($_, [StringComparison]::OrdinalIgnoreCase) })
}
Yaz ("çalışan GiMATE süreci : " + $(if ($kalan) { ($kalan | ForEach-Object { $_.Name }) -join ', ' } else { 'yok' }))
Yaz 'tamam'
