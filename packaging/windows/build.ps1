# The installer and the zip, tried on this machine:
#   packaging\windows\build.ps1 -Bin target\release\consilium.exe -Out dist
param([string]$Bin, [string]$Out)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location (Join-Path $PSScriptRoot '..\..')
$bin = (Resolve-Path $Bin).Path
$out = (New-Item -ItemType Directory -Force $Out).FullName
$version = (Select-String -Path desktop/app/Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value

$info = (Get-Item $bin).VersionInfo
if ($info.ProductVersion -ne $version -or $info.FileDescription -ne 'Consilium') {
  throw "version details are missing: $info"
}
Add-Type -AssemblyName System.Drawing
$icon = [System.Drawing.Icon]::ExtractAssociatedIcon($bin).ToBitmap()
if ($icon.GetPixel(16, 16).R -le $icon.GetPixel(16, 16).B) { throw 'the icon is not Consilium''s' }

$makensis = (Get-Command makensis -ErrorAction SilentlyContinue).Source
if (-not $makensis) { $makensis = "${env:ProgramFiles(x86)}\NSIS\makensis.exe" }
if (-not (Test-Path $makensis)) { choco install nsis -y --no-progress | Out-Null }
& $makensis /V2 "/DVERSION=$version" "/DBIN=$bin" "/DOUT=$out" packaging\windows\consilium.nsi

$folder = Join-Path ([IO.Path]::GetTempPath()) "Consilium-$version"
New-Item -ItemType Directory -Force $folder | Out-Null
Copy-Item $bin (Join-Path $folder 'Consilium.exe')
Copy-Item LICENSE (Join-Path $folder 'LICENSE.txt')
Copy-Item THIRD_PARTY_NOTICES.txt $folder
Compress-Archive -Path "$folder\*" -DestinationPath "$out\Consilium_${version}_windows_x86_64_portable.zip" -Force

function Test-Opens($exe) {
  $app = Start-Process $exe -PassThru
  Start-Sleep 6
  $app.Refresh()
  if ($app.HasExited) { throw "$exe closed by itself with code $($app.ExitCode)" }
  if ($app.MainWindowTitle -ne 'Consilium') { throw "$exe shows no window: '$($app.MainWindowTitle)'" }
  Stop-Process -Id $app.Id -Force
  Write-Host "opens: $exe"
}
Test-Opens (Join-Path $folder 'Consilium.exe')

$setup = "$out\Consilium_${version}_x64-setup.exe"
Start-Process $setup '/S' -Wait
$installed = "$env:LOCALAPPDATA\Consilium"
$entry = Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Consilium'
if ($entry.DisplayVersion -ne $version) { throw 'the installer left no entry in the list of apps' }
Test-Opens "$installed\Consilium.exe"
Start-Process "$installed\uninstall.exe" "/S _?=$installed" -Wait
if (Test-Path "$installed\Consilium.exe") { throw 'the uninstaller left the program' }
