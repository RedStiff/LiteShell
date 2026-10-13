# Активація sole-shell після змін коду

**Урок 2026-10-12:** код і коміти в дереві ≠ те, що крутиться як Winlogon Shell. Симптоми «нічого не змінилось» після reboot майже завжди означають: **старий `target\release\liteshell.exe`** і/або **HKCU Shell → `host.cmd`** (консоль), а не новий білд.

## Обов’язковий чеклист (після будь-якого фіксу shell/UI/desktop)

1. **Зупинити host + process** (інакше `cargo build --release` → Access denied):
   ```powershell
   Get-CimInstance Win32_Process | Where-Object {
     $_.Name -eq 'liteshell.exe' -or $_.CommandLine -match 'liteshell-shell-host'
   } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }
   ```
   Якщо Winlogon (`AutoRestartShell`) за ~1 с піднімає host знову і білд падає з
   `failed to remove file ...liteshell.exe (os error 5)` — не вбивати по колу, а звільнити
   шлях: запущений exe можна перейменувати, копія лишається для host-а на час білду:
   ```powershell
   $rel = "$PWD\target\release"
   Rename-Item "$rel\liteshell.exe" 'liteshell.running-old.exe'
   Copy-Item "$rel\liteshell.running-old.exe" "$rel\liteshell.exe"
   cargo build --release
   # далі п.1 (stop) → п.3–5; Winlogon сам стартує host через wscript — другий раз не запускати
   Remove-Item "$rel\liteshell.running-old.exe" -Force
   ```
2. **`cargo build --release`** у корені репо (exe + `liteshell_tray_hook.dll`). Перевірити mtime exe:
   ```powershell
   (Get-Item target\release\liteshell.exe).LastWriteTime
   ```
   Має бути **після** компіляції, не «ранок / вчора».
3. **Перереєструвати silent host** (не лишати старий `.cmd`):
   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\set-liteshell-shell.ps1 `
     -Exe "$PWD\target\release\liteshell.exe"
   ```
4. **Перевірити реєстр** — має бути `wscript`, не `cmd` / `host.cmd`:
   ```powershell
   (Get-ItemProperty 'HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Winlogon').Shell
   # очікувано: wscript.exe //B //nologo "...\liteshell-shell-host.vbs"
   Test-Path "$env:LOCALAPPDATA\LiteShell\liteshell-shell-host.vbs"   # True
   Test-Path "$env:LOCALAPPDATA\LiteShell\liteshell-shell-host.cmd"   # False (або видалити)
   ```
5. **Старт без консолі** — лише wscript (ніколи `cmd /c` для перевірки):
   ```powershell
   Start-Process wscript.exe -ArgumentList @(
     '//B','//nologo',"$env:LOCALAPPDATA\LiteShell\liteshell-shell-host.vbs"
   ) -WindowStyle Hidden
   ```
6. **Sign-out / reboot** — Winlogon підхопить той самий `Shell`. Після логіну знову перевірити п.4 і відсутність чорного cmd-вікна.

Альтернатива: Settings → «Зробити LiteShell Shell (B1)» з **уже запущеного нового** `target\release` (або `%LOCALAPPDATA%\LiteShell\bin` після `install-liteshell.ps1 -RegisterShell`), потім sign-out.

## Антипатерни

| Помилка | Наслідок |
|---|---|
| Змінив код, не зробив `cargo build --release` | Старий бінар у host |
| Build OK, не викликав `set-liteshell-shell.ps1` / Settings B1 | HKCU лишається на старому host.cmd / старому шляху exe |
| `Start-Process cmd /c host…` «для тесту» | Порожня консоль (саме те, що ми прибрали) |
| Лишив `host.cmd` поруч із `.vbs`, Shell ще на `.cmd` | Після reboot знову консоль |
| Дивишся `cargo check` / debug exe, а Shell → release | «Виправив, а поведінка стара» |
| Чекаєш, що Cursor/Claude «самі» активують Shell | Winlogon не оновлюється без п.3–5 |
| Два `wscript` host-и одночасно (Winlogon підняв свій + ручний п.5) | Старий host-скрипт щодві секунди перезапускав `liteshell.exe` («another instance is already running») — кружечок біля курсора. Тепер дублікат виходить з кодом 43 і host завершується; перед п.5 все одно перевір, що host-а ще немає |

## Швидка діагностика «нічого не змінилось»

```powershell
$shell = (Get-ItemProperty 'HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Winlogon').Shell
$exe   = Get-Item D:\Projects\LiteShell\target\release\liteshell.exe
Get-CimInstance Win32_Process -Filter "Name='liteshell.exe'" |
  Select-Object ProcessId, CommandLine
"Shell=$shell"
"ExeWrite=$($exe.LastWriteTime) size=$($exe.Length)"
```

- `Shell` містить `host.cmd` → перереєструвати VBS.
- `liteshell.exe` CommandLine не той шлях / mtime старіший за коміт з фіксом → rebuild + restart host.
- Підсвітка вікон: окремий чекбокс **«Кольорова рамка вікон»** (+ Провідник / Усі вікна); смужка бару її не вмикає.
- Шапки класичних CPL: **«Шапки класичних панелей»** (`classic_frame_chrome`) — лише `DWMWA_CAPTION_COLOR` під колір панелі.

## Пов’язане

- B1 деталі: [shell-replace-b1.md](./shell-replace-b1.md)
- Режими Cairo vs swap: [deploy-modes.md](./deploy-modes.md)
- Claude Desktop ↔ CLI сесії: [claude-desktop-sessions.md](./claude-desktop-sessions.md)
