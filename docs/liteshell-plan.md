# Власна оболонка: поточний Rust MVP

Джерело правди для агента: цей файл + `src/`. Код **вже є** в `d:\Projects\LiteShell`. Не трактувати старі чернетки плану («код ще не пишемо») як актуальний стан.

## Що зібрано

Бінарник `liteshell` (edition **2024**, `windows_subsystem = "windows"`). UI: **winit 0.30 EventLoop + egui 0.32 (`egui_glow`)**, без eframe і без WebView. Win32: crate **`windows` 0.61** (хук, COM, `.lnk`, TOPMOST).

```text
src/
  main.rs           # mutex, DPI, COM STA, catalog.load, ui.run
  catalog.rs        # .lnk walk, StartGroup (first-level folders), PNG cache
  ui.rs             # bar + окремі popout HWND (Start / Wi-Fi / Vol / BT / overflow / task)
  hotkey.rs         # WH_KEYBOARD_LL, host HWND_MESSAGE, dummy vk, toggle
  win_key_state.rs  # solo vs chord machine (unit tests)
  start_dismiss.rs  # UI-thread close native Start (CoreWindow / IAppVisibility)
  logutil.rs        # %LOCALAPPDATA%\LiteShell\liteshell.log
  taskbar.rs        # EnumWindows tasks, overflow windows, clock
  icons.rs          # WM_GETICON / GCLP / SHGetFileInfo (без LINKOVERLAY)
  pins.rs           # pinned.json + Quick Launch / User Pinned\TaskBar
  tray.rs           # NotifyIcon list (registry + own host when possible); native ПКМ menus blocked while Explorer owns Shell_TrayWnd — see docs/native-taskbar-parity.md #34
  status.rs         # wlanapi SSID list, radio on/off, BT
  audio.rs          # IAudioEndpointVolume slider 0–100 + mute
  chrome.rs         # Studio tokens, TILE_SIZE_DIP 36, MDL2 glyphs
```

```mermaid
flowchart TB
  subgraph shell [LiteShell]
    Host[liteshell.exe]
    Catalog[catalog.rs]
    Ui[ui.rs]
    Hotkey[hotkey.rs]
    Dismiss[start_dismiss.rs]
    Bar[taskbar.rs]
    Host --> Catalog
    Host --> Ui
    Ui --> Hotkey
    Ui --> Dismiss
    Ui --> Bar
  end
  subgraph later [Ще не робити]
    SPI[SPI_SETWORKAREA]
    Winlogon[HKCU Shell]
  end
  shell --> later
```

Запуск: `cargo run --release` з MSVC. Якщо mutex зайнятий — завершити старий `liteshell.exe`. Лог: `%LOCALAPPDATA%\LiteShell\liteshell.log`. Кеш іконок: `%LOCALAPPDATA%\LiteShell\icon_cache\`. Mutex: `Local\LiteShell.StartMenu.MVP`. `HANDLE` mutex тримається в `OnceLock<isize>` до кінця процесу.

## Acer Predator Tool (fallback-профіль)

Шлях: `d:\Projects\Acer_Predator_Tool-PHN18-71`. У csproj: **`net10.0-windows`**, **UseWindowsForms**, `WinExe`. Якщо Rust блокує COM/hook/DPI — копіювати **цей** профіль, див. [fallback-net10-winforms.md](./fallback-net10-winforms.md). Не .NET 8/WPF і не змішаний CLR+Rust.

## Поведінка MVP (як у коді)

1. Один процес, named mutex, лог під `%LOCALAPPDATA%\LiteShell`.
2. Ярлики: `%APPDATA%\Microsoft\Windows\Start Menu\Programs` і `%ProgramData%\Microsoft\Windows\Start Menu\Programs` (через env, не `SHGetKnownFolderPath`). Групи = **перший рівень папок** під `Programs`; кореневі `.lnk` у групі `Programs`. API: `StartGroup { name, items }`. Flyout: `CollapsingHeader` + A–Z jump.
3. Фільтр substring у пам’яті; Enter/клік = `ShellExecuteW` абсолютного `.lnk`.
4. Іконки: `SHGetFileInfoW` + `DrawIconEx` у DIB + PNG на диск.
5. Ліва Win **ковтається** і тоглить наше меню **лише на keyup** (`win_key_state`); акорди Win+E/R/D/L/Tab відтворюються. Права Win не перехоплюється. Після кожного solo-toggle UI-потік **закриває рідний Пуск** (`start_dismiss.rs`, skip наших HWND, без глобального Esc), з кількома повторами, бо Start з’являється асинхронно. Dummy `vkE8` лишається як маска хука, але сам по собі Win11 Start не глушить.
6. **Бар + окремі popout-вікна** (один EventLoop, **не** спільний Start-flyout): Start 480×640 зліва; Wi-Fi / Volume / BT / overflow справа над баром; ПКМ-меню задачі — окреме вікно. Бар **завжди 48 DIP**, `min=max`. Кнопки pinned/running — **лише іконки** (`TILE_SIZE_DIP` 36), tooltip = назва, без SHGFI_LINKOVERLAY. Wi-Fi чіп — гліф Segoe MDL2, не SSID; точка = connected. Wi-Fi панель: список SSID, refresh ~3 с + кнопка, `WlanSetInterface` radio, connect з профілем, settings як secondary. Volume: `IAudioEndpointVolume` слайдер 0–100 + mute (не ms-settings як primary). BT: маленька панель on/off + settings. Hide popout лише після `saw_focus` + grace ~400 мс і якщо FG не наш HWND (усі popout HWND у skip dismiss).
7. **Не ставити** Winlogon `Shell`. **Не викликати** `SPI_SETWORKAREA` у цьому інкременті (Explorer лишається власником work area). Немає столу / Store-каталогу.

## Сага Win-клавіші (відомі баги → фікси)

Не повторювати ці помилки.

| Симптом | Причина | Фікс у коді |
|---|---|---|
| Наше меню під системним Пуском | Хук не ковтав `VK_LWIN` | `LowLevelKeyboardProc` повертає `LRESULT(1)` для фізичної лівої Win |
| Меню посередині екрана | Позиція біля курсора + `persist_window: true` eframe (історично) | Overlay: бар на `rcMonitor.bottom`; flyout над баром через `SetWindowPos` |
| Після hide Win ковтається, меню не відкривається | eframe #5229: після hide немає `RedrawRequested` | **Не eframe.** winit `set_visible(false)` + `EventLoopProxy` UserEvent при `ControlFlow::Wait` |
| Win32 LISTBOX ніколи не з’явився | HWND був; `ui toggle take -> show` без `ui show menu`: deadlock `Mutex` + `SendMessage(LB_*)` re-enter `WM_COMMAND` | LISTBOX **не канон**. Flyout на winit+egui |
| Кожна друга Win відкриває рідний Пуск | Dummy `vkE8` зі scan=0 не рахується win32k як акорд; на hide Start встигає з’явитись | Пакетний dummy лишається (хук). **Реальний фікс:** після toggle UI-потік знаходить `Windows.UI.Core.CoreWindow` процесу `StartMenuExperienceHost` / SearchHost і шле `SC_CLOSE` / `WM_CLOSE` / `SW_HIDE`. **Без Esc.** Skip LiteShell HWND. Не `SendInput(VK_LWIN)`. Не `SC_TASKLIST`. |
| Hang / `AttachThreadInput` | UI чекає хук, хук чекає UI | Немає `AttachThreadInput`; `SetForegroundWindow` лише з UI-потоку після return хука |
| Меню відкривається і одразу закривається | `Focused(false)` після `saw_focus`; `place_bar` з `SWP_SHOWWINDOW` на барі краде фокус; click-outside / IAppVisibility у той самий кадр | Grace ~400 мс; hide лише якщо FG не наш HWND; бар `SWP_NOACTIVATE`; IAppVisibility не ховає наш flyout; Wi-Fi-чіп не викликає hide |
| Клік по апці «їде вліво» | `list_tasks` = Z-order `EnumWindows`; активація піднімає вікно | Sticky map first-seen HWND; піни в JSON/Quick Launch порядку |
| Немає quick access | Лише порожній `pinned.json` | Читати Quick Launch + `User Pinned\TaskBar` |
| Бар падає / росте безкінечно | `OVERFLOW_HEIGHT_DIP` додавався до HWND бару; egui `ViewportCommand::InnerSize` щокадру | Бар locked monitor×48 DIP; flyout 480×640; snap після `egui_glow.run` |

Деталі хука: [win32-start-menu.md](./win32-start-menu.md). UI compositor: [egui-winit-menu.md](./egui-winit-menu.md).

## Ризики, що лишаються

- Win11 Start інколи все одно з’являється (інший listener / Raw Input); dismiss залежить від того, чи EnumWindows бачить CoreWindow вчасно.
- Дуже швидкий Win+E може обігнати відкладений inject акорду.
- `SHGetFileInfoW` зараз на UI/startup-потоці (може блокувати старт); план рекомендував фон.
- Немає `CoUninitialize`; `SHGetKnownFolderPath` не використано.
- Overlay-бар накриває Explorer taskbar; `SPI_SETWORKAREA` змінює робочу область і відновлює її на виході.

## Наступна черга

1. Known Folders замість env; іконки поза UI-потоком; `ShellExecuteExW` для кодів помилок.
2. Недавні файли в меню задачі: `ICustomDestinationList`.
3. Fallback WinForms лише після зафіксованого блокера Rust.
