# A16 Pro Kontrol kurulumu. Yönetici olarak çalıştırılır.
#
#  - Programı "C:\Program Files\A16Kontrol" altına kopyalar. Motor oturum açılışında yönetici
#    olarak başladığı için dosyası yalnızca yöneticinin yazabildiği bir yerde durmalıdır.
#  - Arka plan motorunu oturum açılışında başlatan zamanlanmış görevi kurar ve motoru başlatır.
#  - Masaüstü kısayolunu yeni konuma çevirir.
#
# Kaldırmak için: .\kur.ps1 -Kaldir
param(
    [string]$Kaynak = (Join-Path $PSScriptRoot 'bin'),
    # Görevin çalışacağı kullanıcı (ALAN\ad). Verilmezse betiği çalıştıran kullanıcı.
    [string]$Kullanici = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name,
    # Yeni tuş dosyası yazılırken: motor, tuş kodlarını öğrenmek için özel tuşları günlüğe de yazsın.
    [switch]$TuslariDinle,
    [switch]$Kaldir
)

$ErrorActionPreference = 'Stop'
$hedef = Join-Path $env:ProgramFiles 'A16Kontrol'
$gorev = 'A16 Kontrol Motoru'
$exe = Join-Path $hedef 'a16-kontrol.exe'
$cikti = Join-Path $PSScriptRoot 'kesif\kur-cikti.txt'

function Yaz([string]$satir) {
    $satir
    Add-Content -Path $cikti -Value $satir -Encoding utf8
}

# Kurulu kopyadan çalışan süreçler (motor ve onun açtığı pencere); başka konumdakilere dokunulmaz.
function Kurulu-Surecler {
    Get-CimInstance Win32_Process -Filter "Name = 'a16-kontrol.exe'" |
        Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($hedef, [StringComparison]::OrdinalIgnoreCase) }
}

try {
    New-Item -ItemType Directory -Force -Path (Split-Path $cikti) | Out-Null
    Set-Content -Path $cikti -Value "kurulum $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')" -Encoding utf8
    $kimlik = [System.Security.Principal.WindowsPrincipal][System.Security.Principal.WindowsIdentity]::GetCurrent()
    if (-not $kimlik.IsInRole([System.Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Bu betik yönetici olarak çalıştırılmalı.'
    }

    # Güncellemede dosyalar kilitli olmasın diye kurulu kopya durdurulur.
    if (Get-ScheduledTask -TaskName $gorev -ErrorAction SilentlyContinue) {
        Stop-ScheduledTask -TaskName $gorev
    }
    Kurulu-Surecler | ForEach-Object {
        Yaz "durduruluyor: pid $($_.ProcessId) $($_.CommandLine)"
        Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue
    }
    Start-Sleep -Milliseconds 500

    $masaustu = Join-Path ([Environment]::GetFolderPath('Desktop')) 'A16 Pro Kontrol.lnk'

    if ($Kaldir) {
        Unregister-ScheduledTask -TaskName $gorev -Confirm:$false -ErrorAction SilentlyContinue
        Remove-Item -Recurse -Force $hedef -ErrorAction SilentlyContinue
        Remove-Item -Force $masaustu -ErrorAction SilentlyContinue
        Yaz 'kaldırıldı: görev, program klasörü, masaüstü kısayolu'
        return
    }

    New-Item -ItemType Directory -Force -Path $hedef | Out-Null
    foreach ($ad in 'a16-kontrol.exe', 'a16ctl.exe') {
        Copy-Item -Force (Join-Path $Kaynak $ad) (Join-Path $hedef $ad)
        $dosya = Get-Item (Join-Path $hedef $ad)
        Yaz "kopyalandı: $($dosya.FullName) ($($dosya.Length) bayt)"
    }

    # Tuş dosyası motorun klasöründe durur ve yönetici olmadan düzenlenebilir (içinde yalnızca
    # tuş kodları var); var olan dosyaya dokunulmaz. Değerler A16 Pro'da ölçüldü: GiMATE tuşu
    # klavyenin FF02 HID kanalından "04 00 00 91" raporu, F7'nin performans işlevi aynı kanaldan
    # "04 00 00 84" raporu (F20 tuşu Fn'nin kendisidir, bağlanmaz).
    $tuslar = Join-Path $env:ProgramData 'A16Kontrol\tuslar.txt'
    if (-not (Test-Path $tuslar)) {
        New-Item -ItemType Directory -Force -Path (Split-Path $tuslar) | Out-Null
        $dinle = if ($TuslariDinle) { 'true' } else { 'false' }
        $satirlar = '# open / perf: vk:83 ya da hid:FF02:04 00 00 91; birden cok tus virgulle ayrilir', 'open=hid:FF02:04 00 00 91', 'perf=hid:FF02:04 00 00 84', "listen=$dinle"
        Set-Content -Path $tuslar -Value $satirlar -Encoding ascii
        & icacls.exe $tuslar /grant '*S-1-5-32-545:(M)' | Out-Null
        Yaz "tuş dosyası yazıldı: $tuslar"
    }

    $eylem = New-ScheduledTaskAction -Execute $exe -Argument '--engine'
    $tetik = New-ScheduledTaskTrigger -AtLogOn -User $Kullanici
    $kim = New-ScheduledTaskPrincipal -UserId $Kullanici -LogonType Interactive -RunLevel Highest
    # Pilde de çalışır, süre sınırı yok, olağan öncelik (zamanlanmış görevlerin varsayılanı düşüktür).
    $ayar = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
        -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew -Priority 4
    Register-ScheduledTask -TaskName $gorev -Action $eylem -Trigger $tetik -Principal $kim -Settings $ayar `
        -Description 'A16 Pro Kontrol: performans tuşu ve uygulama tuşunu dinleyen arka plan motoru.' -Force | Out-Null
    Yaz "görev kuruldu: $gorev (kullanıcı $Kullanici)"

    Start-ScheduledTask -TaskName $gorev
    Start-Sleep -Seconds 2
    $durum = (Get-ScheduledTask -TaskName $gorev).State
    Yaz "görev durumu: $durum"
    Kurulu-Surecler | ForEach-Object { Yaz "çalışıyor: pid $($_.ProcessId) $($_.CommandLine)" }

    $kabuk = New-Object -ComObject WScript.Shell
    $kisayol = $kabuk.CreateShortcut($masaustu)
    $kisayol.TargetPath = $exe
    $kisayol.WorkingDirectory = $hedef
    $kisayol.Description = 'A16 Pro Kontrol'
    $kisayol.Save()
    Yaz "kısayol: $masaustu -> $exe"
    Yaz 'tamam'
}
catch {
    Yaz "HATA: $($_.Exception.Message)"
    exit 1
}
