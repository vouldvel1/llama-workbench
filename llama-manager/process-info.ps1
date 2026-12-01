param([int]$ProcessId,[switch]$Stop,[string]$ExpectedToken)
$ErrorActionPreference='Stop'
try { $p=Get-Process -Id $ProcessId -ErrorAction Stop } catch { exit 1 }
$token=[string]$p.StartTime.ToUniversalTime().Ticks
if($Stop) {
  if($token -ne $ExpectedToken) { throw 'Process identity changed; stop cancelled.' }
  Stop-Process -Id $p.Id
  $p.WaitForExit(10000) | Out-Null
} else {
  @{token=$token;executable=$p.Path;started_utc=$p.StartTime.ToUniversalTime().ToString('o')} | ConvertTo-Json -Compress
}
