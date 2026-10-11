# Mirror helper for the Chrome OS Flex research VM (queue L4).
# The VM itself lives outside this repo; this script only checks it is there and forwards
# to its own launcher (run-vm.ps1). Notes: docs/explorer-chromeos-gap.md section3b.
#
#   .\run-flex-vm.ps1                   -> SDL window, virtio-vga 1280x800 (= BEST_FLAGS, verified)
#   .\run-flex-vm.ps1 -Res 1920x1080    -> FAIL: guest breaks the pin, UI artifacts (see -TryOrder)
#   .\run-flex-vm.ps1 -Headless         -> no window (QMP on 127.0.0.1:4444)
#   .\run-flex-vm.ps1 -Mem 4096 -Smp 2  -> lag tuning only (does not affect scanout artifacts)
#   .\run-flex-vm.ps1 -Check            -> only verify the VM folder, start nothing
#   .\run-flex-vm.ps1 -TryOrder         -> print the artifact try order
#   .\run-flex-vm.ps1 -VmRoot E:\vm     -> VM folder elsewhere
param(
  [switch]$Headless,
  [int]$Mem = 8192,
  [int]$Smp = 4,
  [string]$Res = '1280x800',
  [string]$VmRoot = 'D:\Projects\chromeos-vm',
  [switch]$Check,
  [switch]$TryOrder
)

# Verdicts (2026-10-11, boot-tested; dumps in D:\Projects\chromeos-vm\flex-try\):
# docs/explorer-chromeos-gap.md section3b has the full table.
$steps = @(
  'BEST (verified): -Res 1280x800 + sdl (these defaults) - pin holds, Sign-in/shelf/launcher clean.',
  'DONE/FAIL: -Res 1920x1080 - guest overrides pin (1707x996...) -> unstable UI.',
  'DONE/FALLBACK: -display gtk - boots, but pin may break (1642x825 shear) - edit run-vm.ps1.',
  'DONE/FAIL: virtio-gpu-pci / qxl-vga / -vga std - guest never initializes the display.',
  'DONE/FAIL: virtio-vga-gl + -display sdl,gl=on - "Display output is not active" under WHPX.',
  'Rule: artifacts == guest broke the pinned scanout. QMP screendump size != 1280x800 -> restart VM.'
)

if ($TryOrder) {
  'Chrome OS Flex VM - what to try against virtio-vga scanout artifacts:'
  $steps
  exit 0
}

if ($Res -notmatch '^\d+x\d+$') {
  Write-Host "run-flex-vm: -Res must look like 1280x800 (got '$Res')."
  exit 2
}

if (-not (Test-Path -LiteralPath $VmRoot -PathType Container)) {
  Write-Host "run-flex-vm: VM folder not found: $VmRoot"
  Write-Host '  The Chrome OS Flex VM is not part of this repo (QEMU + cros.raw + flex.vdi, ~20 GB).'
  Write-Host '  Nothing was started. Put the VM there or pass -VmRoot <folder>.'
  Write-Host '  Setup notes: docs/explorer-chromeos-gap.md section3b; Docker alternative: docker-compose.yml here (section3a).'
  exit 1
}

$missing = @('run-vm.ps1', 'qemu\qemu-system-x86_64.exe', 'cros.raw', 'flex.vdi') |
  Where-Object { -not (Test-Path -LiteralPath (Join-Path $VmRoot $_)) }
if ($missing) {
  Write-Host "run-flex-vm: VM folder is incomplete: $VmRoot"
  $missing | ForEach-Object { Write-Host "  missing: $_" }
  Write-Host '  Nothing was started. See docs/explorer-chromeos-gap.md section3b.'
  exit 1
}

if ($Check) {
  "run-flex-vm: OK - $VmRoot (run-vm.ps1, QEMU, cros.raw, flex.vdi present)."
  exit 0
}

# run-vm.ps1 has its folder hard-coded: a VM elsewhere needs that script edited too.
$launcher = Join-Path $VmRoot 'run-vm.ps1'
"run-flex-vm: $launcher -Res $Res -Mem $Mem -Smp $Smp$(if ($Headless) { ' -Headless' })"
& $launcher -Headless:$Headless -Mem $Mem -Smp $Smp -Res $Res
'run-flex-vm: QEMU log - vm.err / vm.out in the VM folder; artifacts -> .\run-flex-vm.ps1 -TryOrder'
