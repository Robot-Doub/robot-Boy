# robot-Boy's own settings: the title played with its own keyboard and mouse on a
# 16 GB, 12 GB-card, six-core PC (docs/robot-boy.md has the machine and what it measured).
#   scripts\robot-boy.ps1 -Exe <path of your own copy's executable> [options]
# Builds first (target\diag), unless -NoBuild.
# -Log <file>     where the log goes (default: %LOCALAPPDATA%\victory\robot-boy.log; never inside
#                 this repository, see docs/asset-policy.md)
# -NoBuild        do not build first
# -NoPort         without the renderer patches VICTORY_PORT_* (when the title crashes or the picture is wrong)
# -Native1080     render 1080p natively (VICTORY_RENDER_SCALE=1.0) instead of the title's 2/3
# -NoCardBuffers  compare the shaders' writes on the CPU (no VICTORY_CARD_BUFFERS_MIN_MB=1)
# -NoPanel        without the small frame-rate panel (F3 shows and hides it)
# -PadKeys        keys drive a stand-in pad too (VICTORY_KEYBOARD_PAD=1), as before the native keys
# -FreeCursor     the cursor stays free and shown in play (no VICTORY_MOUSE_CAPTURE)
# -ImportedSave   accept a save imported from another console (the byte patch below)
# -Probe          input probe in the log (F12: the title's commands; F9: the ones in service)
# Run it from a normal window, not as administrator.
param(
    [Parameter(Mandatory)][string]$Exe,
    [string]$Log = '',
    [switch]$NoBuild, [switch]$NoPort, [switch]$Native1080, [switch]$NoCardBuffers, [switch]$NoPanel,
    [switch]$PadKeys, [switch]$FreeCursor, [switch]$ImportedSave, [switch]$Probe
)
$root = Split-Path $PSScriptRoot -Parent
if (-not $Log) {
    $dir = Join-Path $env:LOCALAPPDATA 'victory'
    New-Item -ItemType Directory -Force $dir | Out-Null
    $Log = Join-Path $dir 'robot-boy.log'
}
Get-Process victory -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep 2
Push-Location $root
try {
    if (-not $NoBuild) {
        cargo build --locked --profile diag -p victory --features diagnostics
        if ($LASTEXITCODE -ne 0) { Write-Host '=== build failed ==='; exit 1 }
    }
} finally { Pop-Location }
# Memory: what runs beside the title takes RAM from it (it asks for about 21 GB on a 16 GB PC).
$big = Get-Process | Where-Object { $_.WorkingSet64 -gt 300MB -and $_.ProcessName -ne 'victory' } |
    Sort-Object WorkingSet64 -Descending | Select-Object -First 6
if ($big) {
    'Programs using the most RAM (close them if you can):'
    $big | ForEach-Object { '  {0,-24} {1,6:N0} MB' -f $_.ProcessName, ($_.WorkingSet64 / 1MB) }
}
$cfg = @{
    VICTORY_FRAME_INTERVAL_MS = '0'; VICTORY_OUTPUT = '1920x1080'; VICTORY_DISPLAY_MODE = '1920x1080'
    VICTORY_WINDOWS_BAR_MB = '4096'
    VICTORY_PANEL = $(if ($NoPanel) { '0' } else { '1' })
    VICTORY_KBM_LISTEN = '1'
    VICTORY_KBM_TAB = '1'
    VICTORY_KEYBOARD_PAD = $(if ($PadKeys) { '1' } else { '0' })
    VICTORY_MOUSE_CAPTURE = $(if ($FreeCursor) { '0' } else { '1' })
    VICTORY_INPUT_PROBE = $(if ($Probe) { '1' } else { '0' })
}
if ($NoPort) {
    $cfg.VICTORY_PORT_CONSTANTS = '0'; $cfg.VICTORY_PORT_DESCRIPTORS = '0'; $cfg.VICTORY_PORT_CBV = '0'; $cfg.VICTORY_PORT_GUARD = '0'
}
if ($Native1080) { $cfg.VICTORY_RENDER_SCALE = '1.0' }
if (-not $NoCardBuffers) { $cfg.VICTORY_CARD_BUFFERS_MIN_MB = '1' }
# Retail 1.0.2.1: the save check's function answers "fine" (xor eax, eax; ret), only where its first bytes are the expected ones.
if ($ImportedSave) { $cfg.VICTORY_PATCH = '0x28d0d60=31c0c3:ffc9f7c1f7ffffff0f94c0c3' }
'Settings: ' + (($cfg.GetEnumerator() | Sort-Object Name | ForEach-Object { "$($_.Name)=$($_.Value)" }) -join ' ')
& (Join-Path $PSScriptRoot 'play-modest.ps1') -Exe $Exe -Lean -More $cfg *> $Log
"=== exit $LASTEXITCODE (0 = normal, -1073741819 = crash, -1 = killed); log: $Log ==="
