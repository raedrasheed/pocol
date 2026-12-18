param(
  [Parameter(Mandatory=$true)][string]$Source,
  [Parameter(Mandatory=$true)][string]$Prefix,
  [Parameter(Mandatory=$true)][string]$Out
)
# Wallet UX before/after evidence (screenshots only): this commit's WalletUxShots.cs compiled with the Windows wallet
# sources under $Source (this commit, or the pull request's base checked out beside it) and run, writing
# $Out\$Prefix-*.png. Nothing is launched but the WPF window: no engine, key or network.
$ErrorActionPreference='Stop'
$root=Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$fx=Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319'
$wpf=Join-Path $fx 'WPF'
$win=Join-Path (Resolve-Path $Source) 'prototypes\pocol-windows'
$refs=@('/nologo','/platform:x64','/codepage:65001','/reference:System.dll','/reference:System.Core.dll','/reference:System.Web.Extensions.dll','/reference:System.Xaml.dll',"/reference:$wpf\WindowsBase.dll","/reference:$wpf\PresentationCore.dll","/reference:$wpf\PresentationFramework.dll","/resource:$win\Wallet.xaml,Wallet.xaml","/resource:$win\Assets\pocol-logo.png,pocol-logo.png","/resource:$win\Assets\pocol-icon.png,pocol-icon.png")
$sources=@('Wallet.cs','PresenceText.cs','PresenceUi.cs','PresenceDownloader.cs')|ForEach-Object{Join-Path $win $_}
New-Item -ItemType Directory -Path $Out -Force | Out-Null
$outDir=(Resolve-Path $Out).Path
$exe=Join-Path $outDir "WalletUxShots-$Prefix.exe"
& "$fx\csc.exe" @refs /target:exe /main:WalletUxShots "/out:$exe" @sources (Join-Path $root 'prototypes\pocol-windows\WalletUxShots.cs')
if($LASTEXITCODE -ne 0){throw "Screenshot program compilation failed ($Prefix)"}
& $exe $outDir $Prefix | Tee-Object -FilePath (Join-Path $outDir "shots-$Prefix.log")
if($LASTEXITCODE -ne 0){throw "Screenshots failed ($Prefix)"}
