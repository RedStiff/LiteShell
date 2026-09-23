# Rust і windows-rs для LiteShell

Scope: [liteshell-plan.md](./liteshell-plan.md). Один нативний Windows-процес без CLR і без браузерного runtime. Фактичні версії: `windows` **0.61**, `winit` **0.30**, `egui`/`egui_glow` **0.32**, edition **2024**, target **`x86_64-pc-windows-msvc`**. UI — winit+egui, не eframe і не LISTBOX.

## Базовий crate

```toml
[package]
name = "liteshell"
edition = "2024"

[dependencies]
windows = { version = "0.61", features = [
    "Win32_Foundation",
    "Win32_Graphics_Gdi",
    "Win32_Security",
    "Win32_Storage_FileSystem",
    "Win32_System_Com",
    "Win32_System_LibraryLoader",
    "Win32_System_Threading",
    "Win32_UI_HiDpi",
    "Win32_UI_Input_KeyboardAndMouse",
    "Win32_UI_Shell",
    "Win32_UI_WindowsAndMessaging",
] }
```

Бінарник: `[[bin]] name = "liteshell"`. У `main.rs`: `#![windows_subsystem = "windows"]` (без консолі). Release: `lto = true`, `codegen-units = 1`.

Нові Win32 API — спочатку feature gate, потім `cargo build`. Не оголошувати ручний `extern "system"` поруч із windows-rs.

| Завдання | Модуль / тип |
|---|---|
| COM | `Win32::System::Com::{CoInitializeEx, CoCreateInstance, IPersistFile}` |
| `.lnk` | `Win32::UI::Shell::{IShellLinkW, ShellLink}` |
| іконки / запуск | `SHGetFileInfoW`, `ShellExecuteW` |
| mutex | `CreateMutexW` |
| хук / вікна | `SetWindowsHookExW`, `CreateWindowExW`, `PostMessageW` |
| ввід | `SendInput`, `KEYBDINPUT`, `VK_LWIN` (лише поза callback) |
| DPI | `SetProcessDpiAwarenessContext`, `GetDpiForMonitor` |
| GDI для HICON | `CreateDIBSection`, `DrawIconEx` |

## HWND і ширина вказівника

`windows::Win32::Foundation::HWND` — `*mut c_void` (64-bit на цьому target). Зберігати в атоміках як `isize` (`HOST_HWND`, mutex handle), відновлювати `HWND(raw as *mut c_void)`. `raw-window-handle` 0.6: `Win32WindowHandle.hwnd` це `NonZeroIsize`. Обрізання до 32 біт на Win64 дає невалідний handle.

`WPARAM`/`LPARAM` теж pointer-sized. У `KBDLLHOOKSTRUCT` `vkCode` є `u32`; `lParam` хука — вказівник на структуру, перевіряти `!= 0`.

WOW64: 32-bit `liteshell.exe` на 64-bit Windows **не** підтримується цим crate. Не вмикати `i686-pc-windows-msvc` без окремого проходу по всіх handle.

## COM у Rust

`CoInitializeEx(None, COINIT_APARTMENTTHREADED)` на головному потоці до `catalog::load()`. Каталог і UI ділять цей STA. Потік хука COM **не** використовує.

`windows::core::Result` / `Error::from_win32` у вузьких `unsafe` блоках. `IShellLinkW::cast::<IPersistFile>()`.

UTF-16: `OsStrExt::encode_wide` + NUL. Не конвертувати `Path` через lossy UTF-8 для FFI.

`PCWSTR` з `w!("...")` для літералів (`mutex` name, class names). Для шляхів — живий `Vec<u16>`.

`CoUninitialize` у поточному `main` немає; не додавати на хук-поток «для порядку», якщо COM там не ініціалізовано.

## Плоска структура

Не робити workspace для MVP:

```text
src/main.rs
src/catalog.rs
src/ui.rs
src/hotkey.rs
src/logutil.rs
src/taskbar.rs
src/tray.rs      # Explorer ToolbarWindow32, 64-bit TBBUTTON
src/pins.rs
src/status.rs
src/icons.rs
```

- `hotkey`: callback wait-free; I/O і `SendInput` тільки в `host_wndproc`.
- `win_key_state`: чиста машина solo/chord; `cargo test` без HWND.
- `ui`: winit `EventLoop<UserEvent>` + `egui_glow`; hide `set_visible(false)`, не eframe `Visible(false)`.
- `catalog` повертає owned `StartItem`; `name_matches_query` покритий тестами.

## `unsafe` межі

Допустимий `unsafe`: FFI windows-rs, `WNDPROC`, `LowLevelKeyboardProc`, читання `KBDLLHOOKSTRUCT`, GDI bits, glutin/glow loader. Не розмазувати `unsafe` на фільтр пошуку чи egui layout.

`RegisterClassW` + `WNDCLASSW { ..zeroed(), lpfnWndProc: Some(...) }` — клас хука має жити (`w!("LiteShellHookHost")` статичний).

## Заборонені напрями

- `wry`, Tauri, CEF, WebView2, HTML UI;
- WinForms/WPF host у цьому процесі;
- CLR hosting, C++/CLI, IPC до .NET UI;
- `SendInput` / лог / `SetForegroundWindow` у `LowLevelKeyboardProc`.

Fallback: окремий проєкт, [fallback-net10-winforms.md](./fallback-net10-winforms.md).

## Перевірка

1. `cargo build --release` з vcvars64 / Build Tools.
2. Другий екземпляр одразу виходить (mutex).
3. Лог `%LOCALAPPDATA%\LiteShell\liteshell.log`: swallow LWin down → dummy vkE8 → solo up toggle; **немає** `inject chord LWin` на голій Win.
4. Кілька циклів open/hide; Win+E відкриває Explorer.
5. RSS дивитись на **release**, не debug.

## Джерела

- Rust: [Edition Guide](https://doc.rust-lang.org/stable/edition-guide/)
- [windows-rs](https://github.com/microsoft/windows-rs), [crate features](https://docs.rs/crate/windows/0.61/features)
- [`IShellLinkW`](https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/UI/Shell/struct.IShellLinkW.html), [`SetWindowsHookExW`](https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/UI/WindowsAndMessaging/fn.SetWindowsHookExW.html)
