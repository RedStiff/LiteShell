# Власна оболонка: поточний Rust MVP

Джерело правди для агента: цей файл + `src/`. Код **вже є** в `d:\Projects\LiteShell`. Не трактувати старі чернетки плану («код ще не пишемо») як актуальний стан.

## Що зібрано

Бінарник `liteshell` (edition **2024**, `windows_subsystem = "windows"`). UI: **winit 0.30 EventLoop + egui 0.32 (`egui_glow`)**, без eframe і без WebView. Win32: crate **`windows` 0.61** (хук, COM, `.lnk`, TOPMOST).

```text
src/
  main.rs      # mutex, DPI, COM STA, catalog.load, hotkey.start, ui.run
  catalog.rs   # .lnk walk, IShellLinkW, SHGetFileInfoW, PNG cache
  ui.rs        # winit+egui flyout, UserEvent, rcWork, TOPMOST
  hotkey.rs    # WH_KEYBOARD_LL, host HWND_MESSAGE, dummy vk, toggle
  win_key_state.rs  # solo vs chord machine (unit tests)
  logutil.rs   # %LOCALAPPDATA%\LiteShell\liteshell.log
  taskbar.rs   # заглушка наступної фази
```

```mermaid
flowchart TB
  subgraph mvp [MVP Rust]
    Host[liteshell.exe]
    Catalog[catalog.rs]
    Ui[ui.rs]
    Hotkey[hotkey.rs]
    Host --> Catalog
    Host --> Ui
    Host --> Hotkey
  end
  subgraph later [Не в MVP]
    Taskbar
    Desktop
    Winlogon[HKCU Shell]
  end
  mvp --> later
```

Запуск: `cargo run --release` з MSVC. Лог: `%LOCALAPPDATA%\LiteShell\liteshell.log`. Кеш іконок: `%LOCALAPPDATA%\LiteShell\icon_cache\`. Mutex: `Local\LiteShell.StartMenu.MVP`. `HANDLE` mutex тримається в `OnceLock<isize>` до кінця процесу.

## Acer Predator Tool (fallback-профіль)

Шлях: `d:\Projects\Acer_Predator_Tool-PHN18-71`. У csproj: **`net10.0-windows`**, **UseWindowsForms**, `WinExe`. Якщо Rust блокує COM/hook/DPI — копіювати **цей** профіль, див. [fallback-net10-winforms.md](./fallback-net10-winforms.md). Не .NET 8/WPF і не змішаний CLR+Rust.

## Поведінка MVP (як у коді)

1. Один процес, named mutex, лог під `%LOCALAPPDATA%\LiteShell`.
2. Ярлики: `%APPDATA%\Microsoft\Windows\Start Menu\Programs` і `%ProgramData%\Microsoft\Windows\Start Menu\Programs` (через env, не `SHGetKnownFolderPath`).
3. Фільтр substring у пам’яті; Enter/клік = `ShellExecuteW` абсолютного `.lnk`.
4. Іконки: `SHGetFileInfoW` + `DrawIconEx` у DIB + PNG на диск.
5. Ліва Win **ковтається** і тоглить наше меню; акорди Win+E/R/D/L/Tab відтворюються. Права Win не перехоплюється.
6. Меню: темний flyout низ-ліво `rcWork`, `HWND_TOPMOST`. Hide: Escape, клік зовні (після `saw_focus`), повторна Win. `Window::set_visible(false)` + `ControlFlow::Wait`; цикл **не** зупиняється. Toggle: `EventLoopProxy` `UserEvent::ToggleMenu` з потоку хука.
7. **Не в MVP:** Winlogon `Shell`, таскбар, стіл, трей, Store/AppX.

## Сага Win-клавіші (відомі баги → фікси)

Не повторювати ці помилки.

| Симптом | Причина | Фікс у коді |
|---|---|---|
| Наше меню під системним Пуском | Хук не ковтав `VK_LWIN` | `LowLevelKeyboardProc` повертає `LRESULT(1)` для фізичної лівої Win |
| Меню посередині екрана | Позиція біля курсора + `persist_window: true` eframe (історично) | `rcWork.left` / `rcWork.bottom - height` через `SetWindowPos` |
| Після hide Win ковтається, меню не відкривається | eframe #5229: після hide немає `RedrawRequested` | **Не eframe.** winit `set_visible(false)` + `EventLoopProxy` UserEvent при `ControlFlow::Wait` |
| Win32 LISTBOX ніколи не з’явився | HWND був; `ui toggle take -> show` без `ui show menu`: deadlock `Mutex` + `SendMessage(LB_*)` re-enter `WM_COMMAND` | LISTBOX **не канон**. Flyout на winit+egui |
| 3-тє Win відкриває рідний Пуск | `SendInput(VK_LWIN)` після **solo** press (replay) розсинхронізує Explorer | Solo: dummy `VIRTUAL_KEY(0xE8)` + `VK_LCONTROL` keyup, **без** `VK_LWIN`. `VK_LWIN` лише для акорду |
| Hang / `AttachThreadInput` | UI чекає хук, хук чекає UI | Немає `AttachThreadInput`; `SetForegroundWindow` лише з UI-потоку після return хука |
| Миттєвий hide після show | `focused == false` до отримання фокусу | Hide по втраті фокусу лише після `saw_focus == true` |

Деталі хука: [win32-start-menu.md](./win32-start-menu.md). UI compositor: [egui-winit-menu.md](./egui-winit-menu.md).

## Ризики, що лишаються

- Win11 Start інколи все одно з’являється (інший listener / Raw Input).
- Дуже швидкий Win+E може обігнати відкладений inject акорду.
- `SHGetFileInfoW` зараз на UI/startup-потоці (може блокувати старт); план рекомендував фон.
- Немає `CoUninitialize`; `SHGetKnownFolderPath` не використано.
- Win11 Start інколи все одно з’являється (інший listener / Raw Input).

## Наступна черга (не робити без запиту)

1. Таскбар (`src/taskbar.rs`), потім `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon` `Shell`.
2. Known Folders замість env; іконки поза UI-потоком; `ShellExecuteExW` для кодів помилок.
3. Fallback WinForms лише після зафіксованого блокера Rust.
