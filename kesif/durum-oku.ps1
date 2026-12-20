# Salt okunur: yalnizca parametresiz Get metotlarini cagirir, hicbir sey yazmaz.
# Yonetici PowerShell'de calistirin.
$ErrorActionPreference = 'Continue'
$inst = Get-CimInstance -Namespace root\WMI -ClassName GB_WMIACPI_Get | Select-Object -First 1
if (-not $inst) { 'GB_WMIACPI_Get ornegi bulunamadi (yonetici misiniz?)'; exit 1 }
"Ornek: $($inst.InstanceName)"
$methods = 'GetPEG2orSG2','getAiPowerCtlCapability','getSecondDisplay','getPdChargeInStatus',
           'GetChargePolicy','GetChargeStop','GetBatteryHealth','GetBatteryNCM',
           'GetAutoFanStatus','GetStepFanStatus','GetFixedFanStatus','GetFixedFanSpeed',
           'GetCPUFanDuty','GetGPUFanDuty','getCpuTemp','getRpm1','getRpm2'
foreach ($m in $methods) {
  try { $r = Invoke-CimMethod -InputObject $inst -MethodName $m -ErrorAction Stop; '{0,-26} = {1}' -f $m, $r.Data }
  catch { '{0,-26} HATA: {1}' -f $m, $_.Exception.Message }
}
