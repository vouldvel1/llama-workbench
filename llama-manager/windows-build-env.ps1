$ErrorActionPreference='Stop'
[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false)
foreach($scope in @('Machine','User')) {
 foreach($entry in [Environment]::GetEnvironmentVariables($scope).GetEnumerator()) {
  if($entry.Key -eq 'Path') {$env:Path+=';'+[Environment]::ExpandEnvironmentVariables($entry.Value)}
  else {[Environment]::SetEnvironmentVariable($entry.Key,[Environment]::ExpandEnvironmentVariables($entry.Value),'Process')}
 }
}
$finder=Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$installation=$null
if(Test-Path -LiteralPath $finder){$installation=& $finder -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath}
if($installation){
 $batch=Join-Path $installation 'Common7\Tools\VsDevCmd.bat'
 $commandLine='call "'+$batch+'" -no_logo -arch=x64 -host_arch=x64 >nul && set'
 $lines=& $env:ComSpec /d /c $commandLine
 if($LASTEXITCODE -eq 0){foreach($line in $lines){$i=$line.IndexOf('=');if($i -gt 0){[Environment]::SetEnvironmentVariable($line.Substring(0,$i),$line.Substring($i+1),'Process')}}}
 $env:Path+=';'+(Join-Path $installation 'Common7\IDE\CommonExtensions\Microsoft\CMake\Ninja')
}
$env:Path+=';'+(Join-Path $env:ProgramFiles 'Git\cmd')+';'+(Join-Path $env:ProgramFiles 'CMake\bin')
if(-not $env:VULKAN_SDK){$sdk=Get-ChildItem 'C:\VulkanSDK' -Directory -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 1;if($sdk){$env:VULKAN_SDK=$sdk.FullName}}
if(-not $env:CUDA_PATH){$sdk=Get-ChildItem (Join-Path $env:ProgramFiles 'NVIDIA GPU Computing Toolkit\CUDA') -Directory -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 1;if($sdk){$env:CUDA_PATH=$sdk.FullName}}
foreach($sdk in @($env:VULKAN_SDK,$env:CUDA_PATH,$env:HIP_PATH)){if($sdk){$env:Path+=';'+(Join-Path $sdk 'bin')+';'+(Join-Path $sdk 'bin\x64')}}
$result=@{};foreach($entry in [Environment]::GetEnvironmentVariables('Process').GetEnumerator()){$result[$entry.Key]=$entry.Value}
$result | ConvertTo-Json -Compress
