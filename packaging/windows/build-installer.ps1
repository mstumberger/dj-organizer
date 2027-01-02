# Makes dj-organizer_<version>_x64-setup.exe out of the three built programs.
#   build-installer.ps1 <folder with the programs> <output folder>
# Needs Node (npx) and cargo; Tauri's bundler fetches NSIS and the WebView2 bootstrapper itself.
# The installer is per user, needs no administrator, and its uninstaller removes only what it installed.
param(
    [Parameter(Mandatory)][string]$Programs,
    [Parameter(Mandatory)][string]$Out
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$TauriCli = '@tauri-apps/cli@2.13.1'
$Triple = 'x86_64-pc-windows-msvc'

$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$from = (Resolve-Path $Programs).Path
New-Item -ItemType Directory -Force $Out | Out-Null
$to = (Resolve-Path $Out).Path
$stage = Join-Path ([IO.Path]::GetTempPath()) "dj-organizer-$([guid]::NewGuid())"
$target = Join-Path $stage 'target'
$release = Join-Path $target "$Triple/release"
$oldTarget = $env:CARGO_TARGET_DIR

try {
    # The bundler marks the main program, so it gets a copy. The others need the target in their name.
    New-Item -ItemType Directory -Force $release | Out-Null
    Copy-Item (Join-Path $from 'dj-organizer-desktop.exe') $release
    foreach ($name in 'dj-organizer', 'dj-organizer-cdj') {
        Copy-Item (Join-Path $from "$name.exe") (Join-Path $stage "$name-$Triple.exe")
    }

    $place = $stage.Replace('\', '/')
    $tree = $root.Replace('\', '/')
    $config = @{
        bundle = @{
            active      = $true
            targets     = @('nsis')
            icon        = @("$tree/apps/desktop/icons/icon.ico")
            externalBin = @("$place/dj-organizer", "$place/dj-organizer-cdj")
            resources   = @{ "$tree/bridge/LICENSE" = 'dj-organizer-cdj-LICENSE.txt' }
            windows     = @{
                webviewInstallMode = @{ type = 'embedBootstrapper'; silent = $true }
                nsis               = @{
                    installMode    = 'currentUser'
                    installerIcon  = "$tree/apps/desktop/icons/icon.ico"
                    installerHooks = "$tree/packaging/windows/hooks.nsh"
                }
            }
        }
    }
    $file = Join-Path $stage 'bundle.json'
    # Without a byte order mark in every PowerShell.
    [IO.File]::WriteAllText($file, ($config | ConvertTo-Json -Depth 8))

    $env:CARGO_TARGET_DIR = $target
    Push-Location (Join-Path $root 'apps/desktop')
    try {
        npx --yes $TauriCli bundle --ci --no-sign --bundles nsis --target $Triple --config $file
        if ($LASTEXITCODE -ne 0) { throw "the bundler failed with code $LASTEXITCODE" }
    }
    finally { Pop-Location }

    $made = @(Get-ChildItem (Join-Path $release 'bundle/nsis') -Filter 'dj-organizer_*_x64-setup.exe')
    if ($made.Count -ne 1) { throw "expected one installer, found $($made.Count)" }
    Copy-Item $made[0].FullName $to -Force
    Join-Path $to $made[0].Name
}
finally {
    $env:CARGO_TARGET_DIR = $oldTarget
    Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
}
