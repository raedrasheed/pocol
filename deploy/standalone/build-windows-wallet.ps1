$ErrorActionPreference='Stop'
$root=Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$fx=Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319'
$wpf=Join-Path $fx 'WPF'
$out=Join-Path $root 'prototypes\pocold\target\release\PoCol-Wallet.exe'
New-Item -ItemType Directory -Path (Split-Path $out -Parent) -Force | Out-Null
$References=@('/nologo','/platform:x64','/codepage:65001','/reference:System.dll','/reference:System.Core.dll','/reference:System.Web.Extensions.dll','/reference:System.Xaml.dll',"/reference:$wpf\WindowsBase.dll","/reference:$wpf\PresentationCore.dll","/reference:$wpf\PresentationFramework.dll","/resource:$root\prototypes\pocol-windows\Wallet.xaml,Wallet.xaml")
$References+=@("/resource:$root\prototypes\pocol-windows\Assets\pocol-logo.png,pocol-logo.png","/resource:$root\prototypes\pocol-windows\Assets\pocol-icon.png,pocol-icon.png")
$source=Join-Path $root 'prototypes\pocol-windows\Wallet.cs'
# Stage 4 PR C1: location sharing (EN/AR texts, the Settings card and consent, the HTTPS downloader).
$presence=@('PresenceText.cs','PresenceUi.cs','PresenceDownloader.cs')|ForEach-Object{Join-Path $root "prototypes\pocol-windows\$_"}
$References+=@("/win32icon:$root\prototypes\pocol-windows\Assets\pocol-icon.ico")
$tests=Join-Path $root 'prototypes\pocol-windows\WalletUiTests.cs'
& "$fx\csc.exe" @References /target:winexe "/out:$out" $source @presence
if($LASTEXITCODE -ne 0){throw 'Wallet compilation failed'}
$testDir=Join-Path $root 'wallet-ui-tests'
New-Item -ItemType Directory -Path $testDir -Force | Out-Null
$testExe=Join-Path $testDir 'WalletUiTests.exe'
& "$fx\csc.exe" @References /target:exe /main:WalletUiTests "/out:$testExe" $source @presence $tests (Join-Path $root 'prototypes\pocol-windows\PresenceUiTests.cs') (Join-Path $root 'prototypes\pocol-windows\WalletUxTests.cs')
if($LASTEXITCODE -ne 0){throw 'UI test compilation failed'}
& $testExe (Join-Path $testDir 'activity-fixture.png') | Tee-Object -FilePath (Join-Path $testDir 'after.log')
if($LASTEXITCODE -ne 0){throw 'Windows wallet UI regression test failed'}
# The downloader on Windows itself: the private incoming/ (ACL, junction, rename race) and HTTPS through SChannel
# against a local TLS server. Its success cases need a test root, trusted only for this run and removed after.
$dlExe=Join-Path $testDir 'PresenceDownloaderTests.exe'
& "$fx\csc.exe" @References /target:exe /main:PresenceDownloaderTests "/out:$dlExe" (Join-Path $root 'prototypes\pocol-windows\PresenceDownloader.cs') (Join-Path $root 'prototypes\pocol-windows\PresenceDownloaderTests.cs')
if($LASTEXITCODE -ne 0){throw 'Presence downloader test compilation failed'}
# Only on a CI runner (GitHub sets CI=true): never on a developer's machine.
if($env:CI -eq 'true'){$env:POCOL_TEST_TRUST_ROOT='1'}else{Remove-Item Env:POCOL_TEST_TRUST_ROOT -ErrorAction SilentlyContinue}
& $dlExe | Tee-Object -FilePath (Join-Path $testDir 'presence-downloader.log')
$code=$LASTEXITCODE
Remove-Item Env:POCOL_TEST_TRUST_ROOT -ErrorAction SilentlyContinue
if($code -ne 0){throw 'Presence downloader test failed'}
$preview=Join-Path $root 'wallet-preview.png'
$process=Start-Process -FilePath $out -ArgumentList @('--preview',('"'+$preview+'"')) -Wait -PassThru
if($process.ExitCode -ne 0 -or !(Test-Path $preview)){throw 'Wallet preview rendering failed'}
