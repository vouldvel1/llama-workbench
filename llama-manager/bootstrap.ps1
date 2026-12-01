param([Parameter(ValueFromRemainingArguments=$true)][string[]]$ManagerArgs)
$ErrorActionPreference='Stop'
try { [Console]::OutputEncoding=[Text.Encoding]::UTF8 } catch {}
$env:NODE_NO_WARNINGS='1'
$node=Get-Command node.exe -ErrorAction SilentlyContinue
if(-not $node -or [int]((& $node.Source --version).TrimStart('v').Split('.')[0]) -lt 22) {
  Write-Host 'Node.js 22+ is required for the manager and monitor.'
  $answer=Read-Host 'Install Node.js LTS with winget? [y/N]'
  if($answer -ne 'y') { exit 1 }
  & winget.exe install --id OpenJS.NodeJS.LTS --exact --accept-package-agreements --accept-source-agreements
  if($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  $candidate=Join-Path $env:ProgramFiles 'nodejs\node.exe'
  if(-not (Test-Path -LiteralPath $candidate)) { throw 'Reopen this launcher after Node.js installation.' }
  $node=Get-Item -LiteralPath $candidate
  $env:Path=(Split-Path $candidate)+';'+$env:Path
  $nodePath=$candidate
} else { $nodePath=$node.Source }
& $nodePath (Join-Path $PSScriptRoot 'manager.mjs') @ManagerArgs
exit $LASTEXITCODE
