param([ValidateSet('directory','llama','opencode')][string]$Kind='directory')
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Windows.Forms
[System.Windows.Forms.Application]::EnableVisualStyles()
$owner=New-Object System.Windows.Forms.Form
$owner.TopMost=$true
try {
 if($Kind -eq 'directory'){
  $dialog=New-Object System.Windows.Forms.FolderBrowserDialog
  $dialog.Description='Выберите папку на компьютере с llama Workbench'
  $dialog.ShowNewFolderButton=$true
  if($dialog.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK){[Console]::Write($dialog.SelectedPath)}
 }else{
  $dialog=New-Object System.Windows.Forms.OpenFileDialog
  $dialog.Title='Выберите файл программы'
  $dialog.Filter='Исполняемые файлы (*.exe)|*.exe|Все файлы (*.*)|*.*'
  if($dialog.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK){[Console]::Write($dialog.FileName)}
 }
}finally{$dialog.Dispose();$owner.Dispose()}
