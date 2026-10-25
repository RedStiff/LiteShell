# LiteShell RAG corpus

Навігаційний індекс для агента в `d:\Projects\LiteShell`. Джерело правди **поточного** коду й архітектури — [liteshell-plan.md](./liteshell-plan.md) плюс `src/`. Цей корпус фіксує практичні контракти Win32/Rust після MVP і саги з Win-клавішею; перед зміною сигнатур перевіряти `Cargo.lock` і Microsoft Learn.

## Документи

| Потрібний контекст | Документ |
|---|---|
| Поточна архітектура, модулі, відомі баги Win-key і межі MVP | [liteshell-plan.md](./liteshell-plan.md) |
| `IShellLinkW`, іконки, `ShellExecuteW`, mutex, COM STA, DPI, `WH_KEYBOARD_LL`, steal Win, HWND 32/64 | [win32-start-menu.md](./win32-start-menu.md) |
| DWM caption/border theming чужих HWND, DLL inject vs безпечний шлях | [win32-chrome-themability.md](./win32-chrome-themability.md) |
| Windows Update у sole-shell (wuapi / UsoClient / thin UI) | [windows-update-access.md](./windows-update-access.md) |
| Заміна хостів/служб аналогами LiteShell (матриця UI/API/гасіння) | [host-service-replace.md](./host-service-replace.md) |
| Edition 2024, crate `windows` 0.61, `unsafe` межі, `HWND` як pointer | [rust-windows-rs.md](./rust-windows-rs.md) |
| Канонічний UI: бар + окремі popout HWND (Start / Wi-Fi / Vol / BT / overflow), UserEvent, hide без #5229 | [egui-winit-menu.md](./egui-winit-menu.md) |
| Win32 non-client paint, white caption/frame flash, `WM_NCACTIVATE`, `WM_NCPAINT`, frameless WndProc subclass | [egui-winit-menu.md](./egui-winit-menu.md) |
| Chrome OS Flex chrome tokens | [shell-chrome.md](./shell-chrome.md) |
| Макет тем, launcher, overflow-сітка, годинник+дата | [ui-appearance.md](./ui-appearance.md) |
| Паритет нативного таскбару Win11 (матриця gap) | [native-taskbar-parity.md](./native-taskbar-parity.md) |
| Заміна Explorer: фази B0–B5, інвентар хостів, #34 → B2 | [liteshell-plan.md](./liteshell-plan.md) (секція B) |
| B0 baseline RSS + panic rollback | [shell-replace-b0.md](./shell-replace-b0.md) |
| B1 Winlogon Shell = LiteShell (host.vbs) | [shell-replace-b1.md](./shell-replace-b1.md) |
| **Обов’язкова активація** після змін (build + VBS host, антипатерни) | [dev-shell-activate.md](./dev-shell-activate.md) |
| Claude Desktop ↔ VS Code/CLI session bridge | [claude-desktop-sessions.md](./claude-desktop-sessions.md) |
| Cairo overlay vs повний swap | [deploy-modes.md](./deploy-modes.md) |
| Бар, положення, Wi-Fi/BT, хаб Control Panel | [control-surface.md](./control-surface.md) |
| Smoke-тест живого столу: знімки екрана, drag / click / клавіші через `SendInput`, згорнути й повернути чужі вікна (`clear` / `restore`) | `scripts/ui-probe.ps1` (довідка в шапці; хук LiteShell **ігнорує** інжектовані Win-чорди) |
| Що бракує для повної заміни Explorer (буфер / клавіатура столу, OLE drag-drop, ролі, кліп попапів) | [explorer-replacement-gap.md](./explorer-replacement-gap.md) |
| Власний кошик: заміри RAM / часу, `$I`-формат, порядок робіт | [recycle-bin-own-estimate.md](./recycle-bin-own-estimate.md) |
| Files проти Провідника: матриця можливостей, пріоритети P0–P2, порядок робіт | [files-vs-explorer.md](./files-vs-explorer.md) |
| Files проти Провідника: заміри пам'яті, потоків, часу відкриття, виграш | [files-vs-explorer-cost.md](./files-vs-explorer-cost.md) |
| Files окремим процесом (`--files`): устрій, кроки, заміри | [files-process.md](./files-process.md) |
| Ідеї з Seelen UI (медіа, тайлінг, лаунчер, віджети) — нативно, без WebView | [seelen-ideas.md](./seelen-ideas.md) |
| Відкат на `net10.0-windows` + WinForms (Acer Predator Tool) | [fallback-net10-winforms.md](./fallback-net10-winforms.md) |

## Коли читати який файл

1. Будь-яка зміна поведінки меню / Win / lifecycle — спочатку план, потім відповідний контракт.
2. Хук, `SendInput`, Пуск Explorer, deadlock — `win32-start-menu` (розділ Win-key) + план (сага).
3. COM `.lnk`, іконки, `ShellExecuteW`, mutex, DPI — `win32-start-menu` + `rust-windows-rs`.
4. Flyout, TOPMOST, hide/show, focus, EventLoopProxy — `egui-winit-menu`.
5. Кольори/радіуси/шрифт панелі — `shell-chrome` + `src/chrome.rs`. Макет Chrome OS Flex, позначка Пуск, дата — [ui-appearance.md](./ui-appearance.md).
6. Піни / tray / Wi-Fi / BT / volume — `shell-chrome` + `src/pins.rs`, `src/tray.rs`, `src/status.rs`, `src/audio.rs`.
7. Edge бару, SPI_SETWORKAREA, хаб CPL (Free-вікно `LiteShellControlPanel`, `cpl_size` у `popouts.json`, `CplAction` → `run_cpl_action`) — [control-surface.md](./control-surface.md) + `src/settings.rs`, `src/work_area.rs`, `src/cpl.rs`, `src/ui.rs` (`open_control_panel`, `paint_cpl_panel`).
8. Заміна `explorer.exe` / Winlogon Shell / slim-хости — [liteshell-plan.md](./liteshell-plan.md) фази B0–B5; B0 baseline/panic — [shell-replace-b0.md](./shell-replace-b0.md); #34 NIM — B2 після B1.
9. `fallback-net10-winforms` — лише якщо Rust об’єктивно блокує COM/hook/DPI; не як паралельний стек.

Win32 `LISTBOX`/`EDIT` попап — **невдалий обхід**, не канон. Не повертати його як product UI.

## Ключові слова → документ

| Ключові слова | Файл |
|---|---|
| `WH_KEYBOARD_LL`, `KBDLLHOOKSTRUCT`, `LLKHF_INJECTED`, `VK_LWIN`, dummy `0xE8`, `SendInput`, Open-Shell, `LowLevelHooksTimeout`, `vkE8`, PowerToys | win32-start-menu, liteshell-plan |
| `HWND_MESSAGE`, `PostMessageW`, `LiteShellHookHost`, `EventLoopProxy`, `UserEvent::ToggleMenu` | win32-start-menu, egui-winit-menu |
| `IShellLinkW`, `IPersistFile`, `SHGetFileInfoW`, `DestroyIcon`, `ShellExecuteW` | win32-start-menu, rust-windows-rs |
| DWM caption/border theming чужих HWND, DLL inject vs безпечний шлях | [win32-chrome-themability.md](./win32-chrome-themability.md) |
| Windows Update у sole-shell (wuapi / UsoClient / thin UI) | [windows-update-access.md](./windows-update-access.md) |
| Заміна хостів/служб аналогами LiteShell (матриця UI/API/гасіння) | [host-service-replace.md](./host-service-replace.md) |
| `CreateMutexW`, `ERROR_ALREADY_EXISTS`, `COINIT_APARTMENTTHREADED` | win32-start-menu, rust-windows-rs |
| `HWND_TOPMOST`, `rcMonitor` overlay, `SPI_SETWORKAREA` (наступний крок), `GetDpiForMonitor`, `set_visible`, `ControlFlow::WaitUntil`, egui `#5229` | egui-winit-menu |
| `WM_NCACTIVATE`, `WM_NCPAINT`, caption flash, non-client frame, `install_frameless_wnd_proc`, `CallWindowProcW` | egui-winit-menu |
| `win_key_state`, solo vs chord, `cargo test` | liteshell-plan, rust-windows-rs |
| `IAppVisibility`, `StartMenuExperienceHost`, `Windows.UI.Core.CoreWindow` (лише start hosts), `SC_CLOSE` (не `SC_TASKLIST`, не Esc, skip LiteShell HWND) | liteshell-plan, win32-start-menu |
| `StartGroup`, first-level Start Menu folders, A–Z jump | liteshell-plan |
| WOW64, `HWND` isize, `raw-window-handle`, `x86_64-pc-windows-msvc` | rust-windows-rs |
| `SPI_SETWORKAREA`, `BarEdge`, `settings.json`, Control Panel canonical | control-surface, liteshell-plan |

## Незмінні обмеження

- Корінь: `d:\Projects\LiteShell`. Один нативний процес; без WebView/Edge, `wry`, Tauri, CEF.
- Callback `LowLevelKeyboardProc`: без `SendInput`, без `SetForegroundWindow`, без файлового I/O, без mutex. **Увесь потік хука** теж: `SendInput` — через потік-інжектор (`hotkey::send_inputs`), логи — `logutil::info_async`. `AllowSetForegroundWindow` — синхронно в колбеку (`grant_foreground`), не постом.
- Ніякого `AttachThreadInput` з потоком чужого активного вікна для фокусу flyout-а: посеред Win-чорда це тримало key-up-и секундами (стокові Quick Settings, «залипла» клавіатура) — див. [explorer-replacement-gap.md](./explorer-replacement-gap.md) §4a.
- winit — лише з `listen_device_events(DeviceEvents::Never)`: raw input клавіатури (дефолт `WhenFocused`) вимикає власний `WH_KEYBOARD_LL` процесу, поки вікно LiteShell на передньому плані.
- Одиночна ліва Win ніколи не інжектить `VK_LWIN` (це відкриває рідний Пуск на наступних натисканнях).
- UI stack на весь DE: winit + egui (не eframe hide, не LISTBOX). Бар завжди видимий; Start / Wi-Fi / Volume / BT / overflow — **окремі** HWND, не підміняють одне одного.
- Зараз (шар A): таскбар — overlay `HWND_TOPMOST`; `SPI_SETWORKAREA` під бар з restore. `HKCU\...\Winlogon\Shell` = LiteShell — лише з фази **B1** (після B0 panic rollback); див. план B0–B5.
- Overflow біля годинника читає Explorer `ToolbarWindow32` (`NotifyIconOverflowWindow` / `TrayNotifyWnd`, 64-bit `TBBUTTON` + `ReadProcessMemory`). Win11 XAML tray часто дає **0 кнопок** — тоді список = titled background windows. Немає публічного API чужих `NOTIFYICONDATA`; `Shell_NotifyIcon` лише для **своїх** майбутніх іконок. Клік чужої іконки = `WM_LBUTTONUP` по rect кнопки, якщо `OpenProcess(Explorer)` вдався; інакше лише список без кліку.
- Target: `x86_64-pc-windows-msvc`. Не збирати як 32-bit WOW64 без окремого рішення про `HWND`.
- Fallback — окремий `net10.0-windows` WinForms, не CLR усередині Rust.

## Якість джерел

Win32 імена — як у Microsoft Learn (`SetWindowsHookExW`, `KBDLLHOOKSTRUCT`, …). Поведінка LiteShell — як у `src/hotkey.rs`, `src/ui.rs`, `src/main.rs`, `src/catalog.rs`. Розбіжність плану й коду (наприклад, каталог через `%APPDATA%` замість `SHGetKnownFolderPath`) фіксується явно.
