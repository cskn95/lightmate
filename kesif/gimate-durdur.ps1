# GiMATE / GIGABYTE Control Center'a ait çalışan her şeyi durdurur.
# Hiçbir şeyi devre dışı bırakmaz ya da silmez: yeniden başlatınca hepsi geri gelir.
# Yönetici olarak çalıştırılmalıdır.
param(
    [string]$Log = "$PSScriptRoot\gimate-durdur-cikti.txt",
    [string]$StartApp = ''
)

$ErrorActionPreference = 'Continue'
$out = New-Object System.Collections.Generic.List[string]
function Note([string]$line) { $out.Add($line) }

$tasks    = 'AI', 'aivisual', 'GimateServiceHelper'
$services = 'Gbt.GpuPowerGear.Service', 'GprocSrvc'
# Yalnızca bu klasörlerden çalışan süreçler sonlandırılır.
$roots    = 'C:\Program Files\GIGABYTE\', 'C:\Program Files\WindowsApps\GiMATE_'

function Get-VendorProcess {
    Get-CimInstance Win32_Process | Where-Object {
        $path = $_.ExecutablePath
        $path -and ($roots | Where-Object { $path.StartsWith($_, [StringComparison]::OrdinalIgnoreCase) })
    }
}

foreach ($t in $tasks) {
    try { Stop-ScheduledTask -TaskName $t -ErrorAction Stop; Note "gorev durduruldu: $t" }
    catch { Note "gorev durdurulamadi: $t ($($_.Exception.Message))" }
}

foreach ($s in $services) {
    try { Stop-Service -Name $s -Force -ErrorAction Stop; Note "servis durduruldu: $s" }
    catch { Note "servis durdurulamadi: $s ($($_.Exception.Message))" }
}

# Biri diğerini yeniden başlatırsa diye birkaç tur.
foreach ($round in 1..4) {
    $procs = @(Get-VendorProcess)
    if ($procs.Count -eq 0) { break }
    foreach ($p in $procs) {
        try { Stop-Process -Id $p.ProcessId -Force -ErrorAction Stop; Note "surec sonlandirildi: $($p.Name) ($($p.ProcessId))" }
        catch { Note "surec sonlandirilamadi: $($p.Name) ($($p.ProcessId)): $($_.Exception.Message)" }
    }
    Start-Sleep -Milliseconds 1500
}

Note '--- kalanlar'
$left = @(Get-VendorProcess)
if ($left.Count -eq 0) { Note 'surec: yok' } else { $left | ForEach-Object { Note "surec: $($_.Name) ($($_.ProcessId)) $($_.ExecutablePath)" } }
foreach ($s in $services) { Note "servis: $s = $((Get-Service -Name $s).Status), baslangic = $((Get-Service -Name $s).StartType)" }
foreach ($t in $tasks) { Note "gorev: $t = $((Get-ScheduledTask -TaskName $t).State)" }

if ($StartApp) {
    try { $p = Start-Process -FilePath $StartApp -PassThru -ErrorAction Stop; Note "uygulama acildi: pid $($p.Id)" }
    catch { Note "uygulama acilamadi: $($_.Exception.Message)" }
}

$out | Set-Content -Path $Log -Encoding utf8
