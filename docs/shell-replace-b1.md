# Shell replace — B1 (Winlogon Shell = LiteShell)

**Статус: експеримент.** Повний opt-in лише на тестовому профілі. Поки Explorer ще в сесії (до sign-out або якщо його знову підняли) — **не** вмикати Shell: dual AppBar + SPI давали стрибки робочої області. У коді coexistence тепер без LiteShell AppBar, якщо Explorer taskbar живий.

Передумова: [B0](./shell-replace-b0.md) panic перевірений. Після успішного B1 **немає** shell-`explorer.exe`; tray NIM (#34) ще **немає** — B2.

План: [liteshell-plan.md](./liteshell-plan.md) B1.

## Що зроблено в коді

| Елемент | Де |
|---|---|
| Opt-in реєстрація Shell | Settings → «Зробити LiteShell Shell (B1)» → `shell_swap::set_liteshell_shell` |
| Host relaunch | `%LOCALAPPDATA%\LiteShell\liteshell-shell-host.vbs`, `Shell` = `wscript.exe //B //nologo "…\liteshell-shell-host.vbs"` — без консолі (старий `host.cmd` показував порожнє вікно); exit **42** → restore Explorer |
| Panic / rollback | Settings + `scripts/restore-explorer-shell.ps1` |
| Offline register | `scripts/set-liteshell-shell.ps1` |
| Work area | якщо Explorer taskbar **є** — лише overlay (без dual AppBar), SPI throttled; якщо зник — LiteShell AppBar + SPI |
| Stabilization | `place_bar` не кличе SPI щокадру; reconcile ~2 с |

## Як увімкнути (тестовий профіль)

Повний чеклист (mtime exe, реєстр ≠ `host.cmd`, старт через wscript): **[dev-shell-activate.md](./dev-shell-activate.md)**. Коротко:

1. Зупинити host/`liteshell.exe` → `cargo build --release`.
2. `scripts\set-liteshell-shell.ps1 -Exe <release>` **або** Settings → **Зробити LiteShell Shell (B1)** з нового бінаря.
3. Переконатись: `Shell` = `wscript.exe //B //nologo "…\liteshell-shell-host.vbs"` (не `.cmd`).
4. **Sign out** → sign in (або `Start-Process wscript … host.vbs` для hot-reload без logoff).
5. Tray ПКМ чужих NotifyIcon — sole-shell після B2.

## Rollback

- Settings → **Повернути Explorer як Shell** (вихід 42 зупиняє host), або
- Task Manager → `scripts\restore-explorer-shell.ps1`, потім sign out якщо треба.

## Exit B1

- [x] Логін з Shell = host (тоді `.cmd`, тепер `.vbs`), лише LiteShell як shell UI (сесія 2026-10-10)
- [x] Panic restore повертає Explorer **без logoff** (panic.flag / Settings + watchdog + host exit 42) — **C1.1** 2026-10-10
- [x] RSS без shell-explorer зафіксовано — **~354 MB** shell-ish (таблиця в [shell-replace-b0.md](./shell-replace-b0.md))
- [x] Handoff: exit 42 → host/watchdog стартує Explorer після смерті LiteShell; dismiss залишкового Progman при `Shell=LiteShell`
- [x] Уже на основному профілі — reboot re-check **C1.4** (OK 2026-10-10)

## C1.4 — Reboot checklist (sole-shell)

Після Sign out / reboot з `Shell` = host.vbs перевір (порожньої консолі при логіні бути не повинно):

1. Немає `Progman` / другого Explorer taskbar; є `LiteShellDesktop` + `LiteShellBar`.
2. Іконки столу клікабельні; ПКМ: чекбокси сітки / автоупорядкування українською (якщо UI lang = uk).
3. Tray: ПКМ Discord/Steam/Tailscale; у логу `owned=true` / `with_callback>0`.
   Sole-shell: `startup_run` має підняти Run + Startup (напр. `Tailscale.lnk`) — інакше іконок немає.
4. Win+E → LiteShell Files (не Progman); «У Explorer» → folder window, стіл LiteShell лишається.
5. Settings → «Повернути Explorer» → Progman без logoff (C1.1).
