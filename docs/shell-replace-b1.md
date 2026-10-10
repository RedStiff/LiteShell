# Shell replace — B1 (Winlogon Shell = LiteShell)

**Статус: експеримент.** Повний opt-in лише на тестовому профілі. Поки Explorer ще в сесії (до sign-out або якщо його знову підняли) — **не** вмикати Shell: dual AppBar + SPI давали стрибки робочої області. У коді coexistence тепер без LiteShell AppBar, якщо Explorer taskbar живий.

Передумова: [B0](./shell-replace-b0.md) panic перевірений. Після успішного B1 **немає** shell-`explorer.exe`; tray NIM (#34) ще **немає** — B2.

План: [liteshell-plan.md](./liteshell-plan.md) B1.

## Що зроблено в коді

| Елемент | Де |
|---|---|
| Opt-in реєстрація Shell | Settings → «Зробити LiteShell Shell (B1)» → `shell_swap::set_liteshell_shell` |
| Host relaunch | `%LOCALAPPDATA%\LiteShell\liteshell-shell-host.cmd` (exit **42** → restore Explorer) |
| Panic / rollback | Settings + `scripts/restore-explorer-shell.ps1` |
| Offline register | `scripts/set-liteshell-shell.ps1` |
| Work area | якщо Explorer taskbar **є** — лише overlay (без dual AppBar), SPI throttled; якщо зник — LiteShell AppBar + SPI |
| Stabilization | `place_bar` не кличе SPI щокадру; reconcile ~2 с |

## Як увімкнути (тестовий профіль)

1. `cargo build --release`, запустити LiteShell.
2. Settings → **Зробити LiteShell Shell (B1)**.
3. **Sign out** → sign in.
4. Очікувати: бар LiteShell без другого Explorer taskbar; Пуск Win11 може ще з’являтись рідко — `start_dismiss` лишається.
5. Tray ПКМ чужих NotifyIcon — **зламані до B2** (очікувано).

## Rollback

- Settings → **Повернути Explorer як Shell** (вихід 42 зупиняє host), або
- Task Manager → `scripts\restore-explorer-shell.ps1`, потім sign out якщо треба.

## Exit B1

- [x] Логін з Shell = host.cmd, лише LiteShell як shell UI (сесія 2026-10-10)
- [ ] Panic restore повертає Explorer (ручна перевірка кнопки / скрипта)
- [x] RSS без shell-explorer зафіксовано — **~354 MB** shell-ish (таблиця в [shell-replace-b0.md](./shell-replace-b0.md))
- [ ] Не вмикати на основному профілі без перевіреного B0 panic *(вже на основному — rollback знати)*
