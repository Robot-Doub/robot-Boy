# The "modest" preset: a 12 GB card and a six-core CPU (docs/modest.md).
#   scripts\play-modest.ps1 -Exe <path of your own copy's executable>
# -Preset       auto (by installed RAM), modest, modest16, modest16-lean or modest32
# -Lean         the tightest preset for a six-core, 16 GB machine (modest16-lean)
# -Safe         the reference settings without the newer, faster ways
# -RayTracing   the title's own ray-traced indirect light: lit interiors, about a third slower
# -Measure      also log per-list and per-command card times, and the memory map
# -More         other settings: -More @{VICTORY_PANEL='1'}
param(
    [Parameter(Mandatory)][string]$Exe,
    [ValidateSet('auto', 'modest', 'modest16', 'modest16-lean', 'modest32')][string]$Preset = 'auto',
    [switch]$Lean,
    [switch]$Safe,
    [switch]$RayTracing,
    [ValidateSet('diag', 'release')][string]$Build = 'diag',
    [switch]$Measure,
    [hashtable]$More = @{}
)
$ram = [math]::Round((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB)
if ($Preset -eq 'auto') {
    $Preset = if ($ram -le 20) { if ($Lean) { 'modest16-lean' } else { 'modest16' } } else { 'modest32' }
}
# The preset fills what is not already set below, so these win over it.
$call = @{
    Exe = $Exe
    Build = $Build
    Console = 'series-s'
    More = @{
        VICTORY_PRESET = $Preset
        VICTORY_OUTPUT = '1920x1080'
    }
}
if ($Measure) {
    $call.More.VICTORY_GPU_TIMING = '1'
    $call.More.VICTORY_MEMORY_MAP = '8'
    $call.More.VICTORY_LOG = 'victory_gpu=info,victory_hle=info'
}
foreach ($k in $More.Keys) { $call.More[$k] = $More[$k] }
if ($Safe) { $call.Safe = $true }
if ($RayTracing) { $call.RayTracing = $true }
Write-Host "RAM: $ram GiB -> preset $Preset (output 1920x1080, the title's own 2/3 render scale)"
if ($Preset -eq 'modest16-lean') { Write-Host "Lean: one physical core kept for the submitting thread, 6 list threads, 64 KiB windows." }
& (Join-Path $PSScriptRoot 'play.ps1') @call
