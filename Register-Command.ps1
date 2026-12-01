param([switch]$NoPath)
$ErrorActionPreference='Stop'
$appDirectory=$PSScriptRoot
$binDirectory=Join-Path $appDirectory 'bin'
if(-not (Test-Path -LiteralPath (Join-Path $binDirectory 'llama-workbench.cmd'))){throw 'Command launcher is missing.'}
if(-not $NoPath){
 $userPath=[Environment]::GetEnvironmentVariable('Path','User')
 $entries=@($userPath -split ';' | Where-Object {$_})
 $alreadyPresent=@($entries | Where-Object {[Environment]::ExpandEnvironmentVariables($_).TrimEnd('\') -ieq $binDirectory.TrimEnd('\')}).Count -gt 0
 if(-not $alreadyPresent){
  $backupDirectory=Join-Path $appDirectory '.backups'
  New-Item -ItemType Directory -Path $backupDirectory -Force | Out-Null
  [IO.File]::WriteAllText((Join-Path $backupDirectory ('user-path-'+[DateTime]::UtcNow.ToString('yyyyMMdd-HHmmss-ffff')+'.txt')),[string]$userPath)
  [Environment]::SetEnvironmentVariable('Path',(($entries+$binDirectory) -join ';'),'User')
 }
 if(-not (($env:Path -split ';') -contains $binDirectory)){$env:Path=$binDirectory+';'+$env:Path}
}
Write-Host 'Terminal command: llama-workbench'
Write-Host 'Website: llama-workbench web'
Write-Host 'Close and reopen your terminal after first registration.'
