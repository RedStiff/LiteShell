# Shell replace — B0 (baseline + panic)

Передумова фази **B1** (`HKCU Winlogon Shell` = LiteShell). Без перевіреного rollback **не** міняти Shell.

Детальний план фаз: [liteshell-plan.md](./liteshell-plan.md) (секція B0–B5).

## Panic rollback

| Шлях | Як |
|---|---|
| Settings LiteShell | «Повернути Explorer як Shell» → `shell_swap::restore_explorer_shell` |
| Task Manager | File → Run new task → `powershell -NoProfile -ExecutionPolicy Bypass -File D:\Projects\LiteShell\scripts\restore-explorer-shell.ps1` |
| Regedit | `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon` → `Shell` = `explorer.exe`, потім запустити `explorer.exe` |

Код: [`src/shell_swap.rs`](../src/shell_swap.rs). Скрипт: [`scripts/restore-explorer-shell.ps1`](../scripts/restore-explorer-shell.ps1).

**Порядок handoff:** `SetShellWindow(NULL)` + destroy LiteShell desktop → `work_area::restore` → `Shell=explorer.exe` → **exit 42** → host.cmd/`restore-explorer-shell.ps1` стартує Explorer **після** смерті LiteShell (інакше Progman не з’являється / потрібен logoff). Під час сесії B1 LiteShell **тримає** `SetShellWindow` на своєму HWND і гасить залишковий `explorer.exe`/Progman.

## Baseline RSS (тестовий профіль)

Знято `scripts/measure-shell-rss.ps1` (2026-10-09), сесія з **Explorer як shell** + overlay LiteShell.

| Name | Count | WS_MB | Private_MB |
|---|---:|---:|---:|
| explorer | 2 | 449.7 | 634.6 |
| liteshell | 1 | 146.2 | 309.5 |
| StartMenuExperienceHost | 1 | 113.6 | 163.8 |
| SearchHost | 1 | 74.5 | 97.9 |
| ShellExperienceHost | 1 | 98.4 | 88.3 |
| ShellHost | 1 | 45.0 | 49.7 |
| Widgets | 1 | 45.7 | 15.5 |
| msedgewebview2 | 12 | 214.8 | 777.0 |
| sihost | 1 | 32.5 | 9.2 |
| RuntimeBroker | 6 | 120.4 | 57.7 |
| dwm | 2 | 231.4 | 311.0 |
| TextInputHost | 1 | 70.3 | 74.8 |

**Shell-ish WS sum** (explorer + StartMenuExperienceHost + SearchHost + ShellExperienceHost + ShellHost + Widgets + liteshell): **~973 MB**.

### Post-B5 (Cairo overlay, 2026-10-09)

Той самий скрипт після B5.1–B5.5 (HKCU declutter / SearchHost UI / ShellHost hide / optional WSearch). Explorer досі shell — hosts ще живі; **очікувано без зниження** до B1 swap.

| Name | Count | WS_MB | Private_MB |
|---|---:|---:|---:|
| explorer | 1 | 324.2 | 169.2 |
| liteshell | 1 | 250.8 | 158.7 |
| StartMenuExperienceHost | 1 | 184.8 | 96.8 |
| SearchHost | 1 | 158.2 | 69.7 |
| ShellExperienceHost | 1 | 115.4 | 48.2 |
| ShellHost | 1 | 45.3 | 49.7 |
| Widgets | 1 | 50.4 | 16.1 |

**Shell-ish WS sum:** **~1129 MB** (вище baseline через ріст liteshell + hosts у цій сесії; не регресія B5 до swap).

### Post-B1 sole shell (2026-10-10)

`HKCU Winlogon Shell` = LiteShell host.cmd; **explorer.exe = 0**. Той самий `measure-shell-rss.ps1`.

| Name | Count | WS_MB | Private_MB |
|---|---:|---:|---:|
| explorer | 0 | 0 | 0 |
| liteshell | 1 | 283 | 190.3 |
| StartMenuExperienceHost | 0 | 0 | 0 |
| SearchHost | 0 | 0 | 0 |
| ShellExperienceHost | 0 | 0 | 0 |
| ShellHost | 1 | 70.8 | 33.9 |
| Widgets | 0 | 0 | 0 |

**Shell-ish WS sum:** **~354 MB** (−~619 MB vs B0 baseline ~973). Hosts Start/Search/Widgets/SEH відсутні; лишається `ShellHost` (~71 MB, B5.4 soft-hide only).

### Post-handoff re-measure (2026-10-10, після C1.1)

Sole-shell знову: `explorer=0`, `liteshell` WS **~281 MB**, `owned=true`. Shell-ish sum **~670 MB** у цьому зрізі через пробудження SearchHost/SEH/Widgets після panic-циклу (не shell-explorer). Повторний declutter/логін має повернути ближче до ~354.

## Gaps Explorer у сесії

| Gap | Фаза / черга |
|---|---|
| Desktop icons / wallpaper / Progman | B3 **done** → polish **C2** у [liteshell-plan.md](./liteshell-plan.md) |
| Autoplay UI | out of scope thin |
| Shell restart після crash | B1 host relaunch **done** |
| Власний `Shell_TrayWnd` + NIM ПКМ | B2 **done** → verify **C1.3** |
| Folder windows без shell-explorer | B4 Files + thin explorer **done** |
| StartMenuExperienceHost / SearchHost / Widgets не працюють у sole-shell (не стартує Explorer) + B5 HKCU policy / soft-hide; не kill | B5 **done** |

## Exit B0

- [x] Panic скрипт + кнопка Settings
- [x] Baseline таблиця в цьому файлі
- [x] Ручна перевірка panic на sole-shell → **C1.1–C1.2** (план; 2026-10-10)

Далі: [shell-replace-b1.md](./shell-replace-b1.md). Черга після B5: **C** у [liteshell-plan.md](./liteshell-plan.md).
