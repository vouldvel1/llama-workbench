param([Parameter(Mandatory=$true)][string]$Root,[Parameter(Mandatory=$true)][string]$Output,[Parameter(Mandatory=$true)][string]$FileList)
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$files=Get-Content -LiteralPath $FileList -Raw | ConvertFrom-Json
$zip=[IO.Compression.ZipFile]::Open($Output,[IO.Compression.ZipArchiveMode]::Create)
try{foreach($relative in $files){
 $entry=[IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip,(Join-Path $Root $relative),$relative,[IO.Compression.CompressionLevel]::Optimal)
 if($relative.EndsWith('.sh') -or $relative -eq 'bin/llama-workbench'){$entry.ExternalAttributes=-2115174400}
}}finally{$zip.Dispose()}
