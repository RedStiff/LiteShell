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
  chrome.rs         # Chrome OS Flex tokens, TILE_SIZE_DIP 36, MDL2 glyphs
```

```mermaid
flowchart LR
  A[A_control_surface] --> Cairo[Cairo_overlay_hide_tray]
  Cairo --> B0[B0_inventory_rollback]
  B0 --> B1[B1_winlogon_shell_test]
  B1 --> B2[B2_tray_NIM]
  B2 --> B3[B3_desktop]
  B3 --> B4[B4_files_min]
  B4 --> B5[B5_slim_hosts]
```

Щоденний шлях до вимкнення видимого Explorer: **Cairo overlay** ([deploy-modes.md](./deploy-modes.md)). Повний Winlogon swap — тест після B2.

Запуск: `cargo run --release` з MSVC. Якщо mutex зайнятий — завершити старий `liteshell.exe`. Лог: `%LOCALAPPDATA%\LiteShell\liteshell.log`. Кеш іконок: `%LOCALAPPDATA%\LiteShell\icon_cache\`. Mutex: `Local\LiteShell.StartMenu.MVP`. `HANDLE` mutex тримається в `OnceLock<isize>` до кінця процесу.

## Acer Predator Tool (fallback-профіль)

Шлях: `d:\Projects\Acer_Predator_Tool-PHN18-71`. У csproj: **`net10.0-windows`**, **UseWindowsForms**, `WinExe`. Якщо Rust блокує COM/hook/DPI — копіювати **цей** профіль, див. [fallback-net10-winforms.md](./fallback-net10-winforms.md). Не .NET 8/WPF і не змішаний CLR+Rust.

## Поведінка MVP (як у коді)

1. Один процес, named mutex, лог під `%LOCALAPPDATA%\LiteShell`.
2. Ярлики: `%APPDATA%\Microsoft\Windows\Start Menu\Programs` і `%ProgramData%\Microsoft\Windows\Start Menu\Programs` (через env, не `SHGetKnownFolderPath`). Групи = **перший рівень папок** під `Programs`; кореневі `.lnk` у групі `Programs`. API: `StartGroup { name, items }`. Flyout: `CollapsingHeader` + A–Z jump.
3. Фільтр substring у пам’яті; Enter/клік = `ShellExecuteW` абсолютного `.lnk`.
4. Іконки: `SHGetFileInfoW` + `DrawIconEx` у DIB + PNG на диск.
5. Ліва Win **ковтається** і тоглить наше меню **лише на keyup** (`win_key_state`); Win+E → Files (B4); акорди Win+R/D/L/Tab відтворюються. Права Win не перехоплюється. Після solo-toggle UI **одноразово** закриває рідний Пуск (`start_dismiss.rs`; 1× retry лише якщо `IAppVisibility` без HWND). Dummy `vkE8` лишається як маска хука.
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

### A. Добити панель керування (поточний інкремент)

1. [x] CPL hub: canonical `control.exe /name` (+ NotificationAreaIcons / Taskbar); власні Taskbar/мережа/звук у Settings / popouts.
2. [~] Дрібні polish таскбару: #34 NIM sole-shell OK; live DWM thumbs / overlay icons — later; FG minimize-toggle уже в `taskbar::activate`.
3. Недавні: read + RemoveDestination є; повний write `ICustomDestinationList` — out of scope.
4. Fallback WinForms лише після зафіксованого блокера Rust.
5. **Наступне:** Chrome OS folder-on-bar (drag іконки → папка 2×2) — test plan у native-taskbar-parity.

### B. Заміна Explorer — фази B0–B5

Мета: LiteShell як єдиний shell-процес користувача; поступово зняти залежність від `explorer.exe` і важких shell-хостів Win11 (RSS). Реалізація **після** стабільного шару A (control surface + щоденні жести таскбару без Explorer panel).

**Зафіксовані рішення**

- Shell = `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon\Shell` → повний шлях до `liteshell.exe` (не Shell Launcher, не HKLM).
- `explorer.exe` лишається **on-demand** для Common Dialogs / `explorer /select` (не як Winlogon shell).
- Важкі хости **не видаляємо** з `SystemApps` (оновлення відновлюють) — блокуємо запуск / політиками / не-залежністю після swap.
- Кожна фаза: замір RSS + перевірений rollback на `Shell=explorer.exe`.

#### Інвентар хостів

| Процес / поверхня | Роль | Дія LiteShell |
|---|---|---|
| `explorer.exe` (shell) | desktop, `Shell_TrayWnd`, work area | **Замінити** LiteShell (B1+) |
| `explorer.exe` (файл/діалоги) | `/select`, CID, namespace | **On-demand** thin launch (не shell) |
| `StartMenuExperienceHost` | Пуск Win11 | **Замінено** нашим Start; після B1 — не запускати / dismiss зайвий |
| `SearchHost` / SearchUI | Win+S UI | **Не клонувати**; LiteShell → `ms-search:` або пошук ярликів; UI-хост гасити після B1 |
| `ShellHost` | XAML islands (tray v2) | **Не потрібен** після власного tray (B2) |
| `ShellExperienceHost` | системні flyouts | **Менше залежності**; не гасити сліпо |
| Widgets / WebView2 shell | Widgets, Copilot pin | **Skip** (вже); вимкнути taskbar widgets після B1 |
| `dwm.exe` | композиція | **Keep forever** |
| `sihost`, `taskhostw`, `RuntimeBroker`, `ApplicationFrameHost` | toast / UWP / Settings glue | **Keep**; RAM — через не-запуск зайвих UWP-поверхонь |
| `ctfmon` / `TextInputHost` | IME / ввід | **Keep** |
| `SystemSettings` | Параметри | **Keep** (`ms-settings:` / CPL) |
| Служба Windows Search (індексатор) | індекс файлів | **Окреме рішення пізніше**; не плутати з SearchHost UI |

Блокери до swap: [#34 NIM](./native-taskbar-parity.md) і власний desktop **потребують** LiteShell як Winlogon shell.

#### B0 — Інвентар, baseline RAM, panic rollback

Мета: безпечна рампа перед будь-яким Winlogon. Деталі + виміри: [shell-replace-b0.md](./shell-replace-b0.md).

- [x] Baseline RSS (`scripts/measure-shell-rss.ps1`) — таблиця в shell-replace-b0.
- [x] Panic path: Settings «Повернути Explorer як Shell» (`src/shell_swap.rs`) + `scripts/restore-explorer-shell.ps1` (Task Manager).
- [x] Чеклист gaps Explorer → B3–B4 / B2 / B5 (у shell-replace-b0).

**Exit:** rollback перевірено на тестовому профілі **перед** першим B1; baseline зафіксовано. Без цього **не** вмикати B1.

#### B1 — LiteShell = Winlogon Shell (без столу ще)

Мета: сесія без shell-`explorer.exe`; бар + popouts покривають щодень. Деталі: [shell-replace-b1.md](./shell-replace-b1.md).

- [x] Opt-in: Settings / `scripts/set-liteshell-shell.ps1` → host.cmd у `%LOCALAPPDATA%\LiteShell` + `HKCU\...\Winlogon\Shell` (`src/shell_swap.rs`).
- [x] Host relaunch на crash; exit **42** → restore Explorer (кнопка Settings).
- [x] Work area: coexistence без dual AppBar (поки Explorer taskbar живий); sole shell — наш AppBar; SPI throttled.
- [x] RSS без shell-explorer зафіксовано (~354 MB shell-ish, 2026-10-10) — див. shell-replace-b0.
- [x] Panic restore handoff: destroy desktop/`SetShellWindow` **перед** start Explorer (шпалери + Settings без logoff). Ручна перевірка кнопки.
- `start_dismiss` спрощено в B5.2 (single-shot; StartHost рідко з’являється при swallow LWin).

**Після B1 зроблено:** B2 `Shell_TrayWnd` + NIM, B3 desktop, B4 Files, B5 slim hosts.

**Exit:** логін → лише LiteShell як shell UI; Task Manager + panic працюють; RSS без shell-explorer зафіксовано.

#### B2 — Власний tray host (#34)

Мета: нативні меню NotifyIcon. У Cairo-режимі Explorer HWND ще існує (схований) — proxy/NIM + `TaskbarCreated` уже підключені (`tray::on_cairo_overlay`). Повний sole host — після B1 або коли CreateWindow `Shell_TrayWnd` реально ловить ADD.

- [x] Cairo: hide native + ABS_AUTOHIDE + TaskbarCreated broadcast
- [x] `LiteShellTraySink` + inject `liteshell_tray_hook.dll` → forward Explorer `WM_COPYDATA`
- [x] Лог `with_callback>0` / `hook=true` (Cairo, Explorer лишається shell)
- [x] Wire-парс 32-bit HWND/HICON (не x64 `NOTIFYICONDATAW`) + `NOTIFYICON_VERSION_4` кліки
- Overflow LiteShell лишається UI; джерело — живий host, не лише реєстр

**Exit:** типова tray-апка (Discord/Steam/etc.) показує меню ПКМ; corner pin працює.
- [x] Sole-shell: власний `Shell_TrayWnd` + NIM_ADD `with_callback>0` / `owned=true` (лог 2026-10-10).
- [ ] Ручна перевірка ПКМ Discord/Steam на цій сесії.

#### B3 — Власний desktop

Мета: стіл без `Progman` / `WorkerW` Explorer.

- [x] `src/desktop.rs`: dormant поки є `Progman` (Cairo); surface коли Progman відсутній (B1+)
- [x] Шпалери `SPI_GETDESKWALLPAPER` + JPEG/PNG blit; іконки Desktop KF; ПКМ Refresh / New Folder / Display
- [x] Win+D → `desktop::show_desktop` (minimize-all + focus) або Explorer `ToggleDesktop`
- [x] Paste з clipboard; повніші New (shortcut); multi-monitor polish (`WM_DISPLAYCHANGE`)
- [x] Кліки / drag іконок; layout у work area (не під баром); кеш іконок + throttle SETTINGCHANGE

**Exit:** логін без Explorer desktop window → шпалери + іконки LiteShell.

#### B4 — Мінімальний файловий шар

Мета: відкривати папки без shell-Explorer UI; діалоги ОС — делегація.

1. [x] Win+E → thin `explorer.exe` (`shell:MyComputerFolder`); «Відкрити розташування» вже `/select`.
2. [x] LiteShell Files popout (`src/files.rs`): Known Folders → list_dir; «У Explorer» / open file; Win+E відкриває його.

Не реалізовувати повний namespace/CID; Common Item Dialog лишається системним.

**Exit:** щоденне відкриття папок без shell-explorer; `/select` не ламає сесію.

#### B5 — Slim: гасіння важких хостів (з замірами)

Мета: RAM-виграш після того, як LiteShell покриває їхні ролі. Кожен крок — окремий інкремент + RSS до/після.

1. [x] Widgets / taskbar feeds / Copilot pin — HKCU (`src/slim_hosts.rs`, Setting `declutter_shell_hosts`).
2. [x] `StartMenuExperienceHost`: single-shot dismiss + optional 1×200 ms retry only if `IAppVisibility` без HWND; без 10× EnumWindows (`start_dismiss.rs`).
3. [x] `SearchHost` UI: HKCU `SearchboxTaskbarMode=0` + cache + `DisableSearchBoxSuggestions` / Bing off (`slim_hosts.rs`); бінарник не чіпаємо; WSearch indexer — окремо (B5.5).
4. [x] `ShellHost` XAML tray: незалежність після B2 NIM — marker HKCU + одноразовий `SW_HIDE` видимих вікон `shellhost.exe` (**без** TerminateProcess / rename; `ShellExperienceHost` не чіпаємо).
5. [x] Опційно звузити індексатор WSearch — Setting `slim_search_indexer` (default off): stop + `DEMAND_START` якщо є права; інакше лише HKCU Windows Search policies (`slim_hosts.rs`). Не плутати з SearchHost UI (B5.3).

**Ніколи в B5:** `dwm`, `sihost` (без тестів), `ctfmon` / `TextInputHost`, масове вбивство `RuntimeBroker`.

**Exit:** стабільна сесія; RSS shell-стеку нижчий за baseline B0; panic rollback досі працює.
- [x] Post-B1 shell-ish **~354 MB** vs B0 **~973 MB** (shell-replace-b0).
- [x] Періодичний soft-hide `ShellHost` на reconcile (`rehide_shellhost_surfaces`); процес ~70 MB лишається (no kill).

#### Зв’язок A → B

| A (зараз) | Відкриває |
|---|---|
| Control surface / CPL hub стабільні | B1 |
| Таскбар жести без Explorer panel | B1 |
| Tray UI overflow | B2 (після B1 swap) |
| Desktop / file UI | B3–B4 |
