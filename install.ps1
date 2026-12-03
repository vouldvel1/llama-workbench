param(
 [string]$Repository='vouldvel1/llama-workbench',
 [string]$InstallDir=(Join-Path $env:LOCALAPPDATA 'Programs\llama-workbench'),
 [string]$Version='latest',
 [string]$ArchivePath,
 [string]$ChecksumPath,
 [switch]$NoLaunch,
 [switch]$NoPath
)
$ErrorActionPreference='Stop'
[Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12
$destination=[IO.Path]::GetFullPath([Environment]::ExpandEnvironmentVariables($InstallDir))
$tempBase=[IO.Path]::GetFullPath([IO.Path]::GetTempPath())
$scratch=Join-Path $tempBase ('llama-workbench-'+[guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $scratch | Out-Null
try {
 $assetName='llama-workbench-windows-x86_64.zip'
 $archive=Join-Path $scratch $assetName
 $sums=Join-Path $scratch 'SHA256SUMS'
 if($ArchivePath){
  if(-not $ChecksumPath){throw 'A checksum file is required for a local archive.'}
  Copy-Item -LiteralPath $ArchivePath -Destination $archive
  Copy-Item -LiteralPath $ChecksumPath -Destination $sums
 }else{
  if($Repository -notmatch '^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$'){throw 'The GitHub repository has not been configured.'}
  if($Version -ne 'latest' -and $Version -notmatch '^v[0-9]+\.[0-9]+\.[0-9]+(?:[-.][A-Za-z0-9.-]+)?$'){throw 'Use latest or a version such as v2.4.1.'}
  $releaseBase=if($Version -eq 'latest'){"https://github.com/$Repository/releases/latest/download"}else{"https://github.com/$Repository/releases/download/$Version"}
  Write-Host 'Downloading Llama Workbench...'
  Invoke-WebRequest -UseBasicParsing -Uri "$releaseBase/$assetName" -OutFile $archive
  Invoke-WebRequest -UseBasicParsing -Uri "$releaseBase/SHA256SUMS" -OutFile $sums
 }
 $match=[regex]::Match([IO.File]::ReadAllText($sums),'(?im)^([a-f0-9]{64})[ \t]+\*?'+[regex]::Escape($assetName)+'[ \t]*\r?$')
 if(-not $match.Success){throw 'The release has no valid ZIP checksum.'}
 $hasher=[Security.Cryptography.SHA256]::Create();$stream=[IO.File]::OpenRead($archive)
 try{$actualHash=[BitConverter]::ToString($hasher.ComputeHash($stream)).Replace('-','')}finally{$stream.Dispose();$hasher.Dispose()}
 if($actualHash -ine $match.Groups[1].Value){throw 'Checksum mismatch. Nothing was installed.'}
 Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
 $zip=[IO.Compression.ZipFile]::OpenRead($archive)
 try {foreach($entry in $zip.Entries){
  $relative=$entry.FullName.Replace('\','/')
  if($relative -match '(^/|^[A-Za-z]:|(^|/)\.\.(/|$)|(^|/)\.git(/|$)|(^|/)data(/|$))' -or $relative -match '^(models|installed|\.backups)/'){throw "Unexpected archive entry: $relative"}
 }}finally{$zip.Dispose()}
 $stage=Join-Path $scratch 'program'
 [IO.Compression.ZipFile]::ExtractToDirectory($archive,$stage)
 $packageFile=Join-Path $stage 'package.json'
 if(-not (Test-Path -LiteralPath $packageFile)){throw 'The archive is not a Workbench release.'}
 $package=Get-Content -LiteralPath $packageFile -Raw | ConvertFrom-Json
 if($package.name -ne 'llama-workbench' -or -not (Test-Path -LiteralPath (Join-Path $stage 'llama-workbench.exe'))){throw 'The archive is not a Workbench release.'}
 if(Test-Path -LiteralPath $destination){
  if(@(Get-ChildItem -LiteralPath $destination -Force).Count -gt 0){
   $oldPackage=Join-Path $destination 'package.json'
   if(-not (Test-Path -LiteralPath $oldPackage) -or (Get-Content -LiteralPath $oldPackage -Raw | ConvertFrom-Json).name -ne 'llama-workbench'){throw 'The destination contains a different project. Choose another folder.'}
   $panelData=if($env:LLAMA_MANAGER_DATA){$env:LLAMA_MANAGER_DATA}else{Join-Path $destination 'llama-manager\data'}
   if(Test-Path -LiteralPath (Join-Path $panelData 'site-state.json')){
    if(Test-Path -LiteralPath (Join-Path $destination 'llama-workbench.exe')){& (Join-Path $destination 'llama-workbench.exe') --home $destination stop-site}else{& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $destination 'llama-manager\bootstrap.ps1') --stop-site}
    if($LASTEXITCODE -ne 0){throw 'Finish the current operation before updating the website.'}
   }
  }
 }
 New-Item -ItemType Directory -Path $destination -Force | Out-Null
 $backup=Join-Path $destination ('.backups\update-'+[DateTime]::UtcNow.ToString('yyyyMMdd-HHmmss-ffff'))
 $written=New-Object 'System.Collections.Generic.List[object]'
 try {foreach($file in Get-ChildItem -LiteralPath $stage -Recurse -File){
  $relative=$file.FullName.Substring($stage.Length).TrimStart('\','/')
  $target=Join-Path $destination $relative
  $previous=Join-Path $backup $relative
  $existed=Test-Path -LiteralPath $target
  if($existed){New-Item -ItemType Directory -Path (Split-Path $previous) -Force | Out-Null;Copy-Item -LiteralPath $target -Destination $previous}
  $written.Add(@{target=$target;previous=$previous;existed=$existed})
  New-Item -ItemType Directory -Path (Split-Path $target) -Force | Out-Null
  Copy-Item -LiteralPath $file.FullName -Destination $target -Force
 }}catch{
  for($i=$written.Count-1;$i -ge 0;$i--){$item=$written[$i];if($item.existed){Copy-Item -LiteralPath $item.previous -Destination $item.target -Force}else{Remove-Item -LiteralPath $item.target -Force -ErrorAction SilentlyContinue}}
  throw
 }
 & (Join-Path $destination 'Register-Command.ps1') -NoPath:$NoPath
 Write-Host ("Installed Llama Workbench "+$package.version+" in "+$destination)
 if(-not $NoLaunch){& (Join-Path $destination 'llama-workbench.exe') --home $destination}
}finally{
 $resolvedScratch=[IO.Path]::GetFullPath($scratch)
 if($resolvedScratch.StartsWith($tempBase.TrimEnd('\')+'\',[StringComparison]::OrdinalIgnoreCase) -and (Split-Path $resolvedScratch -Leaf) -like 'llama-workbench-*'){
  Remove-Item -LiteralPath $resolvedScratch -Recurse -Force -ErrorAction SilentlyContinue
 }
}
