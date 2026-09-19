# LiteShell RAG corpus

Навігаційний індекс для агента в `d:\Projects\LiteShell`. Джерело правди **поточного** коду й архітектури — [liteshell-plan.md](./liteshell-plan.md) плюс `src/`. Цей корпус фіксує практичні контракти Win32/Rust після MVP і саги з Win-клавішею; перед зміною сигнатур перевіряти `Cargo.lock` і Microsoft Learn.

## Документи

| Потрібний контекст | Документ |
|---|---|
| Поточна архітектура, модулі, відомі баги Win-key і межі MVP | [liteshell-plan.md](./liteshell-plan.md) |
| `IShellLinkW`, іконки, `ShellExecuteW`, mutex, COM STA, DPI, `WH_KEYBOARD_LL`, steal Win, HWND 32/64 | [win32-start-menu.md](./win32-start-menu.md) |
| Edition 2024, crate `windows` 0.61, `unsafe` межі, `HWND` як pointer | [rust-windows-rs.md](./rust-windows-rs.md) |
| Канонічний UI: winit EventLoop + egui_glow, UserEvent, hide без #5229 | [egui-winit-menu.md](./egui-winit-menu.md) |
| Відкат на `net10.0-windows` + WinForms (Acer Predator Tool) | [fallback-net10-winforms.md](./fallback-net10-winforms.md) |

## Коли читати який файл

1. Будь-яка зміна поведінки меню / Win / lifecycle — спочатку план, потім відповідний контракт.
2. Хук, `SendInput`, Пуск Explorer, deadlock — `win32-start-menu` (розділ Win-key) + план (сага).
3. COM `.lnk`, іконки, `ShellExecuteW`, mutex, DPI — `win32-start-menu` + `rust-windows-rs`.
4. Flyout, TOPMOST, hide/show, focus, EventLoopProxy — `egui-winit-menu`.
5. `fallback-net10-winforms` — лише якщо Rust об’єктивно блокує COM/hook/DPI; не як паралельний стек.

Win32 `LISTBOX`/`EDIT` попап — **невдалий обхід**, не канон. Не повертати його як product UI.

## Ключові слова → документ

| Ключові слова | Файл |
|---|---|
| `WH_KEYBOARD_LL`, `KBDLLHOOKSTRUCT`, `LLKHF_INJECTED`, `VK_LWIN`, dummy `0xE8`, `SendInput`, Open-Shell, `LowLevelHooksTimeout`, `vkE8`, PowerToys | win32-start-menu, liteshell-plan |
| `HWND_MESSAGE`, `PostMessageW`, `LiteShellHookHost`, `EventLoopProxy`, `UserEvent::ToggleMenu` | win32-start-menu, egui-winit-menu |
| `IShellLinkW`, `IPersistFile`, `SHGetFileInfoW`, `DestroyIcon`, `ShellExecuteW` | win32-start-menu, rust-windows-rs |
| `CreateMutexW`, `ERROR_ALREADY_EXISTS`, `COINIT_APARTMENTTHREADED` | win32-start-menu, rust-windows-rs |
| `HWND_TOPMOST`, `rcWork`, `GetDpiForMonitor`, `set_visible`, `ControlFlow::Wait`, egui `#5229` | egui-winit-menu |
| `win_key_state`, solo vs chord, `cargo test` | liteshell-plan, rust-windows-rs |
| WOW64, `HWND` isize, `raw-window-handle`, `x86_64-pc-windows-msvc` | rust-windows-rs |
| `net10.0-windows`, WinForms, Predator Tool | fallback-net10-winforms |

## Незмінні обмеження

- Корінь: `d:\Projects\LiteShell`. Один нативний процес; без WebView/Edge, `wry`, Tauri, CEF.
- Callback `LowLevelKeyboardProc`: без `SendInput`, без `SetForegroundWindow`, без файлового I/O, без mutex.
- Одиночна ліва Win ніколи не інжектить `VK_LWIN` (це відкриває рідний Пуск на наступних натисканнях).
- UI stack на весь DE: winit + egui (не eframe hide, не LISTBOX). Таскбар пізніше на тому ж стеку.
- MVP не ставить `HKCU\...\Winlogon\Shell` і не реалізує таскбар (`src/taskbar.rs` — заглушка).
- Target: `x86_64-pc-windows-msvc`. Не збирати як 32-bit WOW64 без окремого рішення про `HWND`.
- Fallback — окремий `net10.0-windows` WinForms, не CLR усередині Rust.

## Якість джерел

Win32 імена — як у Microsoft Learn (`SetWindowsHookExW`, `KBDLLHOOKSTRUCT`, …). Поведінка LiteShell — як у `src/hotkey.rs`, `src/ui.rs`, `src/main.rs`, `src/catalog.rs`. Розбіжність плану й коду (наприклад, каталог через `%APPDATA%` замість `SHGetKnownFolderPath`) фіксується явно.
