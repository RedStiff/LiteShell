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

Повторний замір після B1 / B5 — тим самим скриптом; порівнювати з цією таблицею.

## Gaps Explorer у сесії (покриття пізніше)

| Gap | Фаза |
|---|---|
| Desktop icons / wallpaper / Progman | B3 |
| Autoplay UI | B4+ / out of scope thin |
| Shell restart після crash | B1 (relaunch / logoff) |
| Власний `Shell_TrayWnd` + NIM ПКМ | B2 (#34) |
| Folder windows без shell-explorer | B4 |
| Гасіння StartMenuExperienceHost / SearchHost / Widgets | B5 |

## Exit B0

- [x] Panic скрипт + кнопка Settings
- [x] Baseline таблиця в цьому файлі
- [ ] Ручна перевірка panic на тестовому профілі (обов’язково **перед** щоденним B1)

Далі: [shell-replace-b1.md](./shell-replace-b1.md).
