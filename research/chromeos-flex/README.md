# Chrome OS Flex research VM

## Host QEMU (primary, 2026-10-11)

User VM: `D:\Projects\chromeos-vm\` — see [explorer-chromeos-gap.md §3b](../../docs/explorer-chromeos-gap.md).

```powershell
cd D:\Projects\chromeos-vm
.\run-vm.ps1                 # SDL + virtio-vga 1280x800
.\run-vm.ps1 -Res 1920x1080
.\run-vm.ps1 -Headless       # QMP :4444
```

Known issue: virtio-vga scanout artifacts on shelf / OOBE widgets under WHPX. Try order and notes in the gap doc.

### Mirror helper (L4)

`run-flex-vm.ps1` in this folder checks the VM folder and forwards to `run-vm.ps1` — same `-Res` / `-Mem` / `-Smp` / `-Headless`. The VM does not have to exist: a missing or incomplete folder prints what is absent and exits 1, starting nothing.

```powershell
.\research\chromeos-flex\run-flex-vm.ps1 -Check      # verify only
.\research\chromeos-flex\run-flex-vm.ps1 -TryOrder   # artifact try order (gap doc §3b)
.\research\chromeos-flex\run-flex-vm.ps1 -Res 1920x1080
.\research\chromeos-flex\run-flex-vm.ps1 -VmRoot E:\vm -Check
```

Exit codes: 0 ok, 1 VM folder missing / incomplete, 2 bad `-Res`. Try-order steps 2–3 (gtk display, virtio-gpu gl) need the QEMU arguments in `run-vm.ps1` itself changed. `run-vm.ps1` has its folder hard-coded, so `-VmRoot` elsewhere only works for launching once that script is edited too.

## Docker (optional / deferred)

```powershell
cd research/chromeos-flex
docker compose up -d
# Browser → http://localhost:8006  (installer → OOBE → shelf/launcher)
```

If `/dev/kvm` / nested virt is missing, Docker logs will show the failure — record it in `docs/explorer-chromeos-gap.md` §3a.
