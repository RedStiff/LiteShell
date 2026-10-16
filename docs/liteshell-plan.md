# Власна оболонка: поточний Rust MVP

Джерело правди для агента: цей файл + `src/`. Код **вже є** в `d:\Projects\LiteShell`. Не трактувати старі чернетки плану («код ще не пишемо») як актуальний стан.

## Що зібрано

Бінарник `liteshell` (edition **2024**, `windows_subsystem = "windows"`). UI: **winit 0.30 EventLoop + egui 0.32 (`egui_glow`)**, без eframe і без WebView. Win32: crate **`windows` 0.61** (хук, COM, `.lnk`, TOPMOST).

```text
src/
  main.rs           # mutex, DPI, COM STA, catalog.load, ui.run
  catalog.rs        # .lnk walk, StartGroup (first-level folders), PNG cache
  ui.rs             # bar + popout HWND (Start / QS / Files / Settings / CPL / task…)
  hotkey.rs         # WH_KEYBOARD_LL, host HWND_MESSAGE, dummy vk, toggle
  win_key_state.rs  # solo vs chord machine (unit tests)
  start_dismiss.rs  # UI-thread close native Start (CoreWindow / IAppVisibility)
  logutil.rs        # %LOCALAPPDATA%\LiteShell\liteshell.log
  taskbar.rs        # EnumWindows tasks, Win+D, thin explorer, clock helpers
  icons.rs          # WM_GETICON / GCLP / SHGetFileInfo (без LINKOVERLAY)
  pins.rs           # pinned.json + Quick Launch / User Pinned\TaskBar
  launcher_folders.rs  # Chrome OS folder-on-bar 2×2
  tray.rs / tray_hook.rs  # Shell_TrayWnd host + inject NIM forward (#34)
  desktop.rs        # B3 wallpaper + icons; SetShellWindow; show_desktop
  files.rs          # B4 Known Folders browser popout
  popout_geom.rs    # M: Free-window title-bar / resize hit test + popouts.json sizes
  shell_swap.rs     # B0/B1 Winlogon Shell + host.vbs (silent) + exit 42; activate: docs/dev-shell-activate.md
  explorer_bar.rs   # Cairo hide native taskbar
  work_area.rs /   slim_hosts.rs / cpl.rs / jumplist.rs / thumb_preview.rs
  startup_run.rs    # sole-shell: HK* Run + Startup folder (Explorer would do this)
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
  B5 --> C[C_backlog_polish_verify]
```

**Статус 2026-10-10:** фази **B0–B5 у коді закриті** на sole-shell сесії (`Shell` = host.cmd, Progman відсутній, власний desktop + `Shell_TrayWnd`). Cairo overlay лишається режимом співіснування ([deploy-modes.md](./deploy-modes.md)). Далі — **черга C** (верифікація + polish), не нові літери B.

Запуск: `cargo run --release` з MSVC. Якщо mutex зайнятий — завершити старий `liteshell.exe`. Лог: `%LOCALAPPDATA%\LiteShell\liteshell.log`. Кеш іконок: `%LOCALAPPDATA%\LiteShell\icon_cache\`. Mutex: `Local\LiteShell.StartMenu.MVP`. `HANDLE` mutex тримається в `OnceLock<isize>` до кінця процесу.

## Acer Predator Tool (fallback-профіль)

Шлях: `d:\Projects\Acer_Predator_Tool-PHN18-71`. У csproj: **`net10.0-windows`**, **UseWindowsForms**, `WinExe`. Якщо Rust блокує COM/hook/DPI — копіювати **цей** профіль, див. [fallback-net10-winforms.md](./fallback-net10-winforms.md). Не .NET 8/WPF і не змішаний CLR+Rust.

## Поведінка MVP (як у коді)

1. Один процес, named mutex, лог під `%LOCALAPPDATA%\LiteShell`.
2. Ярлики: `%APPDATA%\Microsoft\Windows\Start Menu\Programs` і `%ProgramData%\Microsoft\Windows\Start Menu\Programs` (через env, не `SHGetKnownFolderPath`). Групи = **перший рівень папок** під `Programs`; кореневі `.lnk` у групі `Programs`. API: `StartGroup { name, items }`. Flyout: `CollapsingHeader` + A–Z jump.
3. Фільтр substring у пам’яті; Enter/клік = `ShellExecuteW` абсолютного `.lnk`.
4. Іконки: `SHGetFileInfoW` + `DrawIconEx` у DIB + PNG на диск.
5. Ліва Win **ковтається** і тоглить наше меню **лише на keyup** (`win_key_state`); Win+E → Files (B4); акорди Win+R/D/L/Tab відтворюються. Права Win не перехоплюється. Після solo-toggle UI **одноразово** закриває рідний Пуск (`start_dismiss.rs`; 1× retry лише якщо `IAppVisibility` без HWND). Dummy `vkE8` лишається як маска хука.
6. **Бар + окремі popout-вікна** (один EventLoop, **не** спільний Start-flyout): Start 480×640 зліва; Wi-Fi / Volume / BT / overflow / Files / Settings / CPL справа над баром; ПКМ-меню задачі — окреме вікно. Бар **завжди 48 DIP**, `min=max`. Кнопки pinned/running — **лише іконки** (`TILE_SIZE_DIP` 36), tooltip = назва, без SHGFI_LINKOVERLAY. Wi-Fi чіп — гліф Segoe MDL2, не SSID; точка = connected. Wi-Fi панель: список SSID, refresh ~3 с + кнопка, `WlanSetInterface` radio, connect з профілем, settings як secondary. Volume: `IAudioEndpointVolume` слайдер 0–100 + mute (не ms-settings як primary). BT: paired/available + settings. Hide popout лише після `saw_focus` + grace ~400 мс і якщо FG не наш HWND.
7. **Sole shell (B1+):** `HKCU\...\Winlogon\Shell` → host.cmd → `liteshell.exe`; `SPI_SETWORKAREA` під наш бар; `desktop.rs` + `SetShellWindow` коли немає Progman; залишковий `explorer.exe`/Progman гаситься якщо Shell уже LiteShell. **Cairo overlay:** Explorer лишається shell, Progman живий, desktop dormant.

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

### C. Залишок після B0–B5 (поточний фокус)

Код фаз A + B0–B5 **є**. Нижче — що ще треба **зробити / перевірити**, у пріоритеті для sole-shell сесії.

#### C1 — Верифікація sole-shell (блокує «готово до щодня»)

| # | Що | Навіщо | Статус |
|---|---|---|---|
| C1.1 | Panic: Settings / `panic.flag` → Progman **без logoff** (+ watchdog якщо не host.cmd) | rollback | [x] 2026-10-10 |
| C1.2 | Panic: `scripts/restore-explorer-shell.ps1` (host exit 42 / Task Manager) | offline path | [x] той самий handoff |
| C1.3 | Tray sole-shell: `owned=true` + `with_callback>0` (ПКМ Discord/Steam — spot-check) | B2 exit; sole-shell Run/Startup via `startup_run` | [x] 2026-10-10; re-check після reboot |
| C1.4 | Логін після reboot: лише LiteShell, стіл + бар, без другого taskbar | B1 exit | [x] 2026-10-10 (user re-check OK) |
| C1.5 | Win+D / «Показати стіл»: hide popouts, FORCEMINIMIZE, лише бар | B3 | [x] код + prior fix |
| C1.6 | Повторний `measure-shell-rss.ps1` на sole-shell після desktop+handoff | liteshell ~281; sum ~670 (hosts після panic) | [x] записано в b0 |

#### C2 — Desktop B3 gaps (реалізація)

| # | Що | Нотатки | Статус |
|---|---|---|---|
| C2.1 | ПКМ на іконці: Delete / Rename / Properties | Open + Delete (Recycle) + Rename (InputBox) + Properties | [x] 2026-10-10 |
| C2.2 | Multi-select іконок + rubber-band | Ctrl+click; rubber-band; multi-drag/delete | [x] 2026-10-10 |
| C2.3 | Auto-arrange / align to grid (опції-чекбокси) | ПКМ: MF_CHECKED для обох; snap після drag | [x] 2026-10-10 |
| C2.4 | Drop файлів **на** стіл (із Explorer / інших HWND) | `WM_DROPFILES` + copy на Desktop KF | [x] 2026-10-10 |
| C2.5 | Per-monitor wallpaper / правильний blit на >1 дисплеї | stretch wallpaper на кожен `rcMonitor` | [x] 2026-10-10 |

#### C3 — Таскбар polish (шар A, не блокує shell)

| # | Що | Нотатки | Статус |
|---|---|---|---|
| C3.1 | Hover thumbnail: **live** DWM content (не лише іконка) | show host first; GA_ROOT; skip cloaked; full-window thumb | [x] 2026-10-10; QA hover |
| C3.2 | Візуальний polish hover-scale + Chrome OS dash | wave scale + ширший dash для FG вікна | [x] 2026-10-10 |
| C3.3 | Folder-on-bar 2×2 | `launcher_folders` + unit tests; daily visual OK | [x] 2026-10-10 |
| C3.4 | Overlay icons на плитках (#18) | **blocked** — немає read API чужих SetOverlayIcon | skip / later |
| C3.5 | Повний write `ICustomDestinationList` | out of scope; RemoveDestination є | skip |

#### C4 — Files / hosts (тонкі gaps)

| # | Що | Нотатки | Статус |
|---|---|---|---|
| C4.1 | Files: breadcrumbs / Up / адресний рядок | ↑ + TextEdit + Go + crumbs | [x] 2026-10-10 |
| C4.2 | Thin `explorer.exe` після «У Explorer» не піднімає Progman | `/n` + `after_thin_explorer_launch` reclaim ticks | [x] 2026-10-10 |
| C4.3 | `ShellHost` ~70 MB лишається | soft-hide only; kill/rename — never | accept |
| C4.4 | `slim_hosts` RegSetValueEx failures у логу | `KEY_WRITE` + status у логу | [x] 2026-10-10 |
| C4.5 | Store / UWP каталог у Start | superseded by **D10** AppsFolder | [x] via D10 |

#### C5 — Інфра / якість

| # | Що | Статус |
|---|---|---|
| C5.1 | `SHGetFileInfoW` / іконки на фоні (не блокувати UI start) | desktop prefetch thread; catalog PNG cache уже є | [x] 2026-10-10 |
| C5.2 | Оновити `src/` дерево в шапці плану | [x] 2026-10-10 |
| C5.3 | Fallback WinForms лише після зафіксованого блокера Rust | idle |

**Зроблено 2026-10-10:** черга **C закрита**. Sole-shell: `startup_run` (SW_HIDE + 12s suppress main windows), tray overflow 5×cols + footer, `BAR_ICON_SIZE=28`.

### D — Daily-use gaps (після C)

| # | Що | Пріоритет | Статус |
|---|---|---|---|
| D1 | Автозапуск: не ховати UI (Docker/LM Studio) | high | [x] 2026-10-10 — лише `SW_HIDE` start, без EnumWindows suppress |
| D2 | Tray overflow 5 cols / footer | high | [x] код; spot-check після reboot |
| D3 | Pin/running icons 28 DIP / DPI | med | [x] код; spot-check DPI |
| D7 | Win+N → системний Notification Center | high | [x] ReplayChord; календар — ЛКМ годинника |
| D8 | Files: ПКМ Open / Rename / Delete / Properties | high | [x] `shell_ops` + Files context menu |
| D9 | Wi‑Fi: пароль WPA2 для нових SSID | high | [x] InputBox → `WlanSetProfile` → connect |
| D10 | Start: AppsFolder / UWP у пошуку | med | [x] `FOLDERID_AppsFolder` → група Apps |
| D11 | Toast history popout (не лише Win+N) | med | [x] `UserNotificationListener` + fallback Win+N |
| D12 | BT connect / pair / disconnect | med | [x] `BluetoothSetServiceState` / AuthenticateEx |
| D4 | #18 overlay icons | blocked | немає read API |
| D5 | Jump list write ICDL | skip | RemoveDestination достатньо |
| D6 | C5.3 WinForms fallback | idle | лише якщо Rust blocker |

**Зараз:** D / E / F закриті; G1 частково; **G2 відкладено**. Фокус — **H** (персоналізація столу).

### E — Desktop / Explorer replacements (поточний фокус)

| # | Що | Пріоритет | Статус |
|---|---|---|---|
| E1 | AlphaBlend іконки (без чорної рамки) | high | [x] код 2026-10-10 |
| E2 | Display / Personalize / System fallbacks (не лише ms-settings) | high | [x] `shell_ops` + desktop RMB |
| E3 | Namespace: Цей ПК + Кошик на столі + Properties | high | [x] код; spot-check Properties |
| E4 | Desktop `IContextMenu` | high | [x] код; spot-check ПКМ |
| E5 | Files `IContextMenu` + This PC у корені | high | [x] код 2026-10-11; spot-check ПКМ у Files |
| E6 | Дрібні View/Sort gaps | med | [x] код 2026-10-11: Refresh + Sort by name (LiteShell-only); View/розмір іконок пропущено; spot-check ПКМ |
| E7 | Spot-check reboot/tray + settings/This PC + F1–F4 daily | med | [x] 2026-10-11 (user OK після F4) |

**E закрита** (код + user smoke). Поза E лишалось: інсталер, write ICDL, overlay icons (#18), WinForms → частково в **G**.

### F — fixes

| # | Що | Пріоритет | Статус |
|---|---|---|---|
| F1.1 | Settings launchers: реальна перевірка успіху, поза UI-потоком | high | [~] код 2026-10-11. Проби: у sole-shell packaged-активація мертва (`0x80040900` / 45 с), тож Personalize → класична сторінка, System → `msinfo32`, **Display — немає лаунчера** (MessageBox → закрито F2: власне вікно). Деталі: [desktop-shell-verbs.md](./desktop-shell-verbs.md#settings-launchers) |
| F1.2 | Desktop flicker: double-buffer `paint()` + кеш шару шпалер | high | [x] 2026-10-11 user OK |
| F1.3 | Start search: Enter/стрілки лише по видимих результатах, підсвітка, пошук у теках | med | [x] 2026-10-11 user OK |
| F2.1–F2.2 | Власне вікно Display + wire-up | high | [x] 2026-10-11 user OK |
| F2.3 | Масштаб / DPI (зміна) | low | skip / later — лише read-only рядок |
| F3.1–F3.3 | ARW_HIDE + меню фон/іконка + IContextMenu2/3 New | high | [x] 2026-10-11 (New OK; minimize → F4.1) |
| F4.1–F4.5 | Park iconic / New у клітинці / no stack / Win32 rename / dedupe меню | high | [x] 2026-10-11 user OK («Так, все є») |

### G — Sole-shell apps + ship

| # | Що | Пріоритет | Статус |
|---|---|---|---|
| G1 | Start Apps / UWP: запуск у sole-shell (не «Class not registered») | high | [~] full-trust OK; чисті UWP — MessageBox (немає immersive shell) |
| G2 | Інсталер / portable layout | med | **відкладено** (зарано) — скрипти є в `scripts/`, не фокус |
| G3 | Display scale change (розширення F2.3) | low | idle |
| — | write ICDL / overlay #18 / WinForms | — | skip / blocked |

### J — Optimization + desktop Sort/View gaps (поточний фокус)

| # | Що | Пріоритет | Статус |
|---|---|---|---|
| J1 | Icon-cache: miss → info once + no retry spam; Free popout center log | high | [x] 2026-10-11 — `catalog` negative cache; `ui show Free … centered` |
| J2 | Sort by Size/Type/Date + Show desktop icons | high | [x] 2026-10-11 — ПКМ Sort by / View toggle; `show_desktop_icons` у layout |
| J3 | Live smoke J + Flex VM (коли підніме користувач) | med | [ ] smoke ПКМ Sort/View; Flex — deferred |

### N — Chrome UX + slim (2026-10-11)

| # | Що | Пріоритет | Статус |
|---|---|---|---|
| N1 | Rename без синьої Win32-шапки: frameless chrome prompt (`shell_ops::prompt_text_owned`) | high | [~] код |
| N2 | Тема Dark/Light + прозорість бару (60–100%) і Free-вікон (70–100%) у Personalize → «Вигляд оболонки»; `settings.json`; HWND `WS_EX_LAYERED` | high | [~] код |
| N3 | Іконки hotseat: оптичний nudge + Max/Min wave (не Center) | high | [x] |
| N4 | Фільтр junk-verbів ПКМ (+ Copilot / Cast to Device) | high | [x] `is_junk_shell_verb` |
| N5 | Slim Copilot/Edge + restore на Explorer (`slim_hosts` B5.6); додаткові Blocked CLSID | high | [x] |
| N2b | Start: без мерехтіння; Win debounce; dismiss flyouts по ЛКМ на столі | high | [~] Claude |
| N2c | Wave: 0.30s quintic ease | med | [~] |
| N6 | Вигляд: свій колір панелі (`panel_rgb`) + підсвітка внутрішнього краю (`edge_accent_*`); прозорість лише тла бару 0–100% (значки 100%, per-pixel alpha замість HWND LWA); hotseat inset — центр значків на всіх краях | high | [~] код |
| N7 | ПКМ тла стола: завжди робочий «Вставити» + Ctrl+V; flyouts закриваються при активації чужого вікна (shell hook); акцент як рамка вікон (`DWMWA_BORDER_COLOR`, `window_accent.rs`): LiteShell / Провідник / усі | high | [~] код |

N smoke: (1) F2 — chrome rename; (2) Personalize → тема/прозорість, рестарт тримає; (3) ПКМ `.lnk` без Notepad/Copilot junk; (4) Win 10× open/close без спалаху; (5) ПКМ pin → клік по столу закриває меню.

### M — Free-вікна: заголовок, розмір, picker шпалер; rename = діалог (2026-10-11)

| # | Що | Пріоритет | Статус |
|---|---|---|---|
| M1 | Справжній заголовок Free-вікон (Files, Personalize, Display): `WM_NCHITTEST` у `frameless_wnd_proc` → `HTCAPTION` на всій верхній смузі 48 dip, крім зони «✕» (48 dip праворуч, `HTCLIENT`); у Files і Personalize краї 6 dip / кути 16 dip → `HTLEFT`…`HTBOTTOMRIGHT`. Free-HWND реєструються в `make_popout_sized` (`FREE_POPOUT_HWNDS`) — бар і flyout-и лишаються `HTCLIENT`. Смуга зафарбована на всю ширину вікна (`chrome::caption()`), без верхнього поля. Подвійний клік / ПКМ по заголовку нічого не роблять (без maximize і системного меню); egui-grip лишився запасним шляхом | high | [~] код + unit (`popout_geom::frame_hit`); live smoke за користувачем |
| M2 | Files і Personalize змінюють розмір за краї; розмір (DIP) зберігається в `%LOCALAPPDATA%\LiteShell\popouts.json` (`files_size`, `personalize_size`) після завершення перетягування (`WM_EXITSIZEMOVE` → `UserEvent::FloatingSettled`), а також при закритті вікна й виході. Межі: Files 420×320…1600×1600, Personalize 440×360…1400×1600, не більше work area. Вміст заповнює вікно, а не навпаки (`fit_popout_to_content` для них вимкнено). Display лишається фіксованим за вмістом | high | [~] код + unit; live smoke за користувачем |
| M3 | «Огляд…» шпалер — picker у самому вікні Personalize замість `GetOpenFileNameW`: pills місць (Зображення / Робочий стіл / Завантаження / Шпалери Windows / фіксовані диски), «↑» + breadcrumbs, теки рядками, картки JPG / PNG / BMP з мініатюрами (декодуються у 3 фонових потоках, до 240 на теку). Клік — позначити, подвійний клік / «Вибрати» / Enter — застосувати, «Скасувати» / Esc — назад до сторінок. `pick_color` лишився Win32 | high | [~] код + unit; live smoke за користувачем |
| M4 | Перейменування на столі — знову діалог: F2 / ПКМ «Перейменувати» → `desktop::rename_item` → `shell_ops::rename_path` (вікно LiteShell, імʼя без розширення виділене). In-place EDIT із L1 видалено разом із сабкласом і `WM_APP_RENAME_END` (вибір користувача). Заодно: зміна лише регістру імені більше не відхиляється як «вже існує» | high | [~] код; live smoke за користувачем |
| M5 | Доки | low | [x] |

Код M: `popout_geom.rs` (hit-test + `popouts.json`), `ui.rs` (`free_popout_hit`, `adopt_user_resize`, `save_popout_sizes`, `floating_header`, `paint_wallpaper_picker`, `spawn_wallpaper_thumbs`), `personalization.rs` (`wallpaper_places`, `list_wallpaper_dir`, `wallpaper_thumb`, `cover_uv`). Розмір під час перетягування належить користувачу: `enforce_locked_geom` не повертає його, поки триває системний цикл (`FREE_SIZEMOVE`).

M smoke: (1) Personalize тягнеться за будь-яке місце верхньої смуги — текст, порожнє місце, край біля «✕»; «✕» закриває з першого кліку; те саме у Files і Display; подвійний клік по смузі не розгортає вікно; (2) потягнути край / кут Personalize → вміст перебудовується; закрити й відкрити — той самий розмір; рестарт LiteShell і перезавантаження — той самий (`popouts.json`, лог `ui popout sizes saved`); Files — так само; Display краями не тягнеться; (3) «Огляд…» → у тому ж вікні «Вибір шпалер» із мініатюрами, без класичного діалогу Windows; pills і breadcrumbs переходять між теками; подвійний клік по картці — стіл змінюється, вікно повертається до сторінок; Esc — назад без змін; (4) F2 на іконці столу → вікно «Перейменувати» (не поле на іконці), Enter зберігає, іконка лишається у своїй клітинці; ПКМ → «Перейменувати» — те саме вікно.

### L — In-place rename + Files Free (2026-10-11)

| # | Що | Пріоритет | Статус |
|---|---|---|---|
| L1 | Перейменування на клітинці іконки столу: F2 / «Перейменувати» ставить EDIT на місці підпису (`desktop::begin_inplace_rename`). Enter — зберегти, Esc — скасувати, клік деінде / втрата фокуса — зберегти, якщо імʼя непорожнє й коректне, інакше скасувати. Файли редагуються без розширення (воно повертається), теки — повним імʼям. Namespace-іконки не перейменовуються; у мультивиділенні — лише іконка, клікнута останньою. Позиція лишається (`positions` переходить на новий шлях). Win32-діалог — тільки якщо редактор не створився (разовий лог) | high | замінено M4 — знову діалог (вибір користувача); in-place EDIT видалено |
| L2 | Files — Free-вікно, як Personalize / Display: `PopoutAnchor::Free`, `floating_header` «Файли» («✕» + drag), 560×640 dip (було 420×520 біля Start), список сталої висоти. Win+E, breadcrumbs, адресний рядок, Esc (вгору / закрити в корені) — без змін; закривається лише явно, клік по бару його не ховає | high | [~] код; live smoke за користувачем |
| L3 | Settings HWND: один шлях — `paint_bar_tools_panel` (меню інструментів) + `paint_bar_settings_cards` (Personalize → «Панель»). `paint_settings_panel` у дереві вже немає — прибирати нічого | low | [x] перевірено (0 warnings) |
| L4 | `research/chromeos-flex/run-flex-vm.ps1` — перевіряє теку VM і викликає `D:\Projects\chromeos-vm\run-vm.ps1`; без VM — зрозуміле повідомлення, exit 1 | low | [x] `-Check` / `-TryOrder` / відсутня тека перевірено; сама VM не запускалась |
| L5 | Доки | low | [x] |

Код L1 (історія): in-place редактор (`begin_inplace_rename`, `rename_edit_proc`, `WM_APP_RENAME_END`, `renamed_file_name`, `rename_edit_rect`) видалено в M4. Лишились `rename_candidate` (хто перейменовується з F2) і `rekey_renamed` (іконка тримає клітинку під новим шляхом).

L smoke: (1) перейменування — див. M smoke (4); (2) Win+E → «Файли» по центру (`ui show Free Files centered`), тягнеться за заголовок, «✕» закриває, клік по бару чи відкриття Start його не ховає; Esc у теці — вгору, в корені — закрити; (3) ПКМ бару — меню інструментів, «Параметри панелі…» → Personalize «Панель»; (4) `research\chromeos-flex\run-flex-vm.ps1 -VmRoot D:\nope` → «VM folder not found», exit 1.

### K — Personalize UX (2026-10-11)

| # | Що | Пріоритет | Статус |
|---|---|---|---|
| K1 | Заголовок Free-вікон (`floating_header`, спільний для Personalize і Display): смуга 40 dip, «✕» праворуч із хіт-зоною 32×32 + hover + підказка; drag — лише заголовок і порожнє місце ліворуч, прямокутники не перетинаються | high | [~] код; live smoke за користувачем |
| K2 | Personalize 540×820 dip (було 440×720); висота тіла однакова на обох сторінках — вікно не стрибає | high | [~] код |
| K3 | Параметри панелі → Personalize, сторінка «Панель» (pills «Персоналізація» / «Панель»): положення, автоприховування, дисплеї, об'єднання кнопок, елементи, годинник, система. ПКМ бару — лише інструменти: Диспетчер завдань, Панель керування, Папка LiteShell, «Параметри панелі…» (відкриває сторінку «Панель»), Shell B1 / Повернути Explorer | high | [~] код |
| K4 | Доки | low | [x] |

Код K3: `paint_bar_tools_panel` (`PopoutId::Settings`, 320 dip, висота за вмістом), `paint_bar_settings_cards` → `BarCmd::SetEdge` / `ReplaceSettings` через `apply_bar_cmd`; `BarCmd::OpenBarSettings` → `open_personalize(PersonalizeTab::Taskbar)`. Окремого пункту «Вийти» в меню бару немає — у sole-shell це лишило б сесію без оболонки; вихід = «Повернути Explorer як Shell».

K smoke: (1) ПКМ столу → Персоналізація: «✕» закриває з першого кліку; тягнути за заголовок (не за «✕») — вікно рухається; (2) вікно ширше / вище, картки читаються без тісноти; (3) pill «Панель» → положення / автоприховування / об'єднання кнопок змінюються одразу; ПКМ порожнього місця бару — коротке меню інструментів без прапорців, «Параметри панелі…» відкриває Personalize на «Панель»; (4) ПКМ столу → Display: «✕» і drag заголовка працюють так само.

J smoke: (1) ПКМ → Sort by → Size/Type/Date — сітка зліва зверху, namespace перші, лог `desktop J2: sort by …`; Auto arrange → Sort сірий; (2) View → Show desktop icons off — іконки зникають, wallpaper лишається, після рестарту так само; on — назад; (3) Start Apps без ERROR-спаму `icon cache` (лише разовий `icon cache miss`); (4) Personalize/Display — `ui show Free … centered`.

### I — Gaps + floating chrome + pin/drag

Інвентар Explorer / Chrome OS Flex: [explorer-chromeos-gap.md](./explorer-chromeos-gap.md).

| # | Що | Пріоритет | Статус |
|---|---|---|---|
| I0 | Gap-doc + Docker Flex compose | high | [x] 2026-10-11 — [explorer-chromeos-gap.md](./explorer-chromeos-gap.md), `research/chromeos-flex/` |
| I1 | Personalize — floating chrome (не StatusRight біля бару) | high | [x] 2026-10-11 — `PopoutAnchor::Free`, drag title; live: Free centered |
| I2 | Display — floating chrome + orientation | high | [x] 2026-10-11 — egui Free window; Win32 UI removed from path |
| I3 | Desktop drag→bar pin + Pin у ПКМ столу / тек Start | high | [x] 2026-10-11 — live: `desktop I3: pin from desktop drag` |

### H — Desktop personalization

Детальна матриця Windows↔LiteShell: [desktop-personalization.md](./desktop-personalization.md).

| # | Що | Пріоритет | Статус |
|---|---|---|---|
| H0 | Gap-doc + план (ICONMETRICS, View sizes, wallpaper fit, Personalize UI) | high | [x] 2026-10-11 |
| H1 | View: Small/Medium/Large + Ctrl+wheel; підписи з `ICONMETRICS` (шрифт/wrap/тінь); `CELL` від spacing | high | [~] код 2026-10-11 (`cargo check` + юніт-тести; наживо в sole-shell ще не перевірено). ПКМ → «Вигляд», `icon_size` у `desktop-layout.json`. Деталі: [desktop-personalization.md](./desktop-personalization.md#h1--зроблено) |
| H2 | Власне вікно «Персоналізація»: шпалери + Fill/Fit/Stretch/Tile/Center (+ solid); замість бідного classic-only | high | [~] код 2026-10-11 (`cargo check` + юніт-тести `placement`; наживо в sole-shell ще не перевірено). `src/personalization.rs`; стіл малює за позицією + `COLOR_BACKGROUND`. Деталі: [desktop-personalization.md](./desktop-personalization.md#h2--зроблено) |
| H3 | Desktop icon settings (які namespace-іконки) + accent selection | med | → folded into **H4** |
| H4 | Chrome-style Personalize popout + гнучка кастомізація; Ctrl+wheel ±4 px (16…256) | high | [~] код 2026-10-11 (`cargo check` + юніт-тести; наживо в sole-shell ще не перевірено). `PopoutId::Personalize` замість Win32-вікна H2; розмір іконок 16…256 (колесо ±4 px, повзунок, 60 мс coalesce), проміжок, namespace-іконки, колір виділення — усе в `desktop-layout.json`. Display лишився Win32 — наступний на chrome. Деталі: [desktop-personalization.md](./desktop-personalization.md#h4--зроблено) |

G1: проби наживо — `ShellExecute shell:AppsFolder\…!App` → `0x80040154`, `ActivateApplication` → 45 с / `0x80040900` (процес UWP стартує без вікна), thin `explorer.exe` → діалог помилки, `IContextMenu` з `IShellItem` → `E_NOINTERFACE`. Працює лише прямий запуск `Executable` з `AppxManifest.xml` для full-trust застосунків — `shell_ops::open_packaged_app`, усі `shell:AppsFolder\Family!App` ідуть через `open_special_uri`. UWP без immersive shell не відкрити; таблиця проб і ланцюг: [desktop-shell-verbs.md](./desktop-shell-verbs.md#packaged-apps-зі-start-g1).

G1 smoke (після перезбирання й рестарту LiteShell): (1) Start → Apps → Блокнот / Paint / Фотографії / Термінал — вікно відкривається, Progman не зʼявляється, лог `shell_ops: app … via package exe …`; (2) той самий застосунок із пошуку — так само; (3) Калькулятор — через ~6 с повідомлення «застосунок UWP…», удруге — одразу; бар не зависає; (4) значки групи Apps на місці (шлях у каталозі тепер `shell:AppsFolder\<AUMID>`).

H4 smoke (після перезбирання й рестарту LiteShell): (1) Ctrl+колесо над столом — іконки ростуть / меншають по 4 px плавно, без стрибків 32→48→96, зупиняються на 16 і 256; швидке прокручування не гальмує (лог `desktop H1: icon size N` не частіше ніж раз на ~60 мс); після рестарту розмір той самий; (2) ПКМ → «Вигляд»: на проміжному розмірі — неактивний позначений «Власний (N px)», пресети Дрібні / Звичайні / Великі працюють і позначаються; (3) ПКМ → «Персоналізація» — popout LiteShell у стилі «Налаштувань» (темна панель, заокруглені картки, сині пігулки), не Win32-вікно; лог `ui personalize popout`; повторний виклик піднімає той самий; Esc / «✕» закривають, клік по столу — ні; (4) «Огляд…» → JPG / PNG / BMP — стіл змінюється одразу, бар під час діалогу живий; пігулки розташування змінюють шпалери одразу (лог `personalization: apply … fit=…`); (5) «Суцільний колір» + зразок / «Інший колір…» — стіл одного кольору; назад на «Зображення» повертає останню картинку; (6) повзунок розміру тягнеться плавно, іконки встигають, число px збігається з «Вигляд»; «Як у системі» вимкнути → повзунок проміжку розсуває / стискає сітку; (7) чекбокси Цей ПК / Кошик / Файли користувача / Мережа додають і прибирають іконки одразу, після рестарту так само; «Файли користувача» відкриває профіль; (8) виділення іконок і гумка — синя рамка з напівпрозорою заливкою; «Акцент Windows» перемикає на системний колір; (9) файл, який не читається (WebP) — повідомлення внизу панелі, стіл не змінюється.

H2 smoke (Win32-вікно замінено popout-ом H4 — пункти про «Застосувати» / OK неактуальні; після перезбирання й рестарту LiteShell): (1) ПКМ на порожньому місці столу → «Персоналізація» — одразу вікно LiteShell (не класична сторінка), лог `shell_ops: personalization via LiteShell window`; шлях, розташування й колір відповідають поточним; повторний виклик піднімає те саме вікно; (2) «Огляд…» → JPG / PNG / BMP → «Застосувати» — стіл змінюється одразу, лог `personalization: apply wallpaper=… fit=… ok=true`; після рестарту LiteShell те саме; (3) по черзі Заповнення / За розміром / Розтягнути / Плитка / По центру / Розширення з картинкою іншої пропорції, ніж монітор — обрізання по центру, смуги кольору фону, спотворення, повтор, 1:1, одна картинка на всі дисплеї; на двох моніторах кожен рахується окремо (крім Розширення); (4) «Вибрати колір…» → інший колір → «Застосувати» — смуги навколо «За розміром» / «По центру» того кольору; (5) «Суцільний колір» → «Застосувати» — стіл одного кольору, іконки й підписи на місці; назад на «Зображення» з тим самим шляхом працює, доки вікно відкрите; (6) файл, який не читається (наприклад WebP) — повідомлення у вікні, стіл не змінюється; (7) після panic-restore Explorer показує ті самі шпалери / позицію / колір.

H1 smoke (після перезбирання й рестарту LiteShell): (1) ПКМ на порожньому місці → «Вигляд» → Великі / Звичайні / Дрібні значки — позначка на поточному, іконки й сітка змінюються одразу, не накладаються; лог `desktop H1: icon size 96 cell WxH`; після рестарту розмір той самий; (2) Ctrl+колесо над столом — вгору більші, вниз менші, зупиняється на Дрібних / Великих; колесо без Ctrl нічого не робить; (3) довга назва — два рядки по центру з «…», шрифт як у Explorer; тека «v1.2 release» показує повну назву; (4) світлі шпалери — білий підпис читається (темний контур); (5) «Автоупорядкування» / «Вирівнювати за сіткою» / створення в клітинці кліку працюють на кожному розмірі.

F4 smoke: (1) згорнути вікно кнопкою бару, кнопкою заголовка і Win+↓ — внизу ліворуч нічого не лишається, клік по кнопці бару відновлює вікно на тому ж місці; лог `desktop F4: parked iconic hwnd=…`, на старті `desktop F4: minimized sweep (startup) parked=N`; вікно, запущене від адміністратора, може не переміститися (`ok=false`); (2) ПКМ посеред столу → Створити → Папку / Текстовий документ — іконка в клітинці кліку; Вставити кількох файлів — перший у клітинці, решта поруч, без накладання; після рестарту на місці; (3) «Вирівнювати за сіткою» увімкнено → перетягнути іконку на іншу — стає в сусідню вільну клітинку; (4) ПКМ на файлі → рівно один «Перейменувати» (не лише PowerRename) → вікно LiteShell без консолі, імʼя без розширення виділене, Enter / Esc працюють, іконка лишається на місці; F2 на виділеній іконці — те саме; Rename у Files і пароль Wi‑Fi — те саме вікно; (5) ПКМ на порожньому місці — немає двох «Параметри екрана» / «Персоналізація» / «Оновити»; пункти, що лишилися, відкривають вікно дисплея LiteShell / класичну персоналізацію.

F3/F4 regression smoke (2026-10-14, обовʼязковий після будь-яких змін у `desktop.rs` / `ui.rs` tick / `taskbar::activate`): (1) після старту в лозі є всі три: `desktop F3: ARW_HIDE=true …` (або `already true`), `desktop F4: minimize hook installed=true`, `desktop F4: minimized sweep (startup) parked=N`; (2) згорнути вікно кнопкою заголовка, Win+↓, кнопкою бару і Win+D — внизу ліворуч жодного заголовка ні одразу, ні через 2–3 с; (3) змінити тему / масштаб (метрики перечитуються) → за ≤2 с `desktop F3: ARW_HIDE was cleared … — reasserting` або нічого (біт вцілів), заголовки не повертаються; (4) у стабільному стані (бар не рухається) `panic.flag` від tray-agent відпрацьовує за ≤2 с (`desktop: panic.flag — restore_explorer_shell`). Детально — [desktop-shell-verbs.md](./desktop-shell-verbs.md) § F4 «Ланцюг F3/F4». Не прибирати park / хук / `desktop::tick` без заміни.

F3 smoke: (1) sole-shell: згорнути 2–3 вікна — внизу ліворуч немає заголовків-«пеньків», вікна відновлюються з бару; лог `desktop F3: ARW_HIDE=true iArrange 0x.. -> 0x..`; після panic-restore — `ARW_HIDE=false`, Explorer працює як звично; (2) ПКМ на іконці столу — тільки shell-пункти, без Refresh / Sort / Display…; ПКМ на порожньому місці знімає виділення й показує shell-пункти + блок LiteShell; ПКМ на невиділеній іконці при мультивиділенні — меню лише для неї; (3) ПКМ на порожньому місці столу та cwd у Files → «Створити» розгортається: Папку / Ярлик / зареєстровані ShellNew-типи, створення працює; «Надіслати» / «Відкрити за допомогою» на файлі теж заповнені; (4) лівий клік по рядку Files просто відкриває, без egui-меню.

F2 smoke: (1) ПКМ столу → Display — вікно одразу, поточний режим виділено; повторний виклик піднімає те саме вікно; (2) інший режим → «Застосувати» → режим змінюється, відлік 15 с; «Зберегти» лишає (і після рестарту), «Повернути» / Esc / закриття / таймаут повертають попередній; (3) OK на поточному режимі просто закриває; (4) два монітори — список перемикається разом із комбо «Дисплей».

F1.3 smoke: (1) Win+S → `кальк` / `КАЛЬК` → перша клітинка підсвічена, ↓/↑ рухають підсвітку, Enter запускає саме її; (2) порожній запит + Enter — нічого не запускається, а Enter у полі перейменування теки зберігає назву; (3) застосунок, перенесений у теку, знаходиться пошуком; прихований — ні (доки не «Показати приховані значки»).

G2 smoke (після `cargo build --release`; перевірено лише в пісочниці з `-Root` у TEMP і підставним exe — на живому профілі ще ні): (1) `install-liteshell.ps1` → `bin\liteshell.exe` + `liteshell_tray_hook.dll`, ярлик LiteShell у Start Menu, HKCU Shell не змінився; повторний запуск — без помилок; (2) LiteShell запущений із `bin` → інсталер відмовляє з підказкою, з `-Force` зупиняє, оновлює й запускає знову (під host.cmd перезапуск робить сам host); (3) `-RegisterShell` → host.cmd вказує на `bin\liteshell.exe`, після sign-out/in стартує встановлена копія, panic restore (exit 42) працює як раніше; (4) `uninstall-liteshell.ps1 -WhatIf` показує план; без `-WhatIf` у sole-shell — Explorer/Progman повертається, Shell = `explorer.exe`, `bin`, host.cmd і ярлик зникли, `settings.json` / `desktop-layout.json` на місці; (5) `-PurgeData` прибирає всю теку.

Відкрите → **H1 / H2 / H4 smoke наживо**, Display у chrome popout; G1 UWP без immersive shell; **G2 інсталер відкладено**.

### A. Панель керування (закрито як інкремент)

1. [x] CPL hub: canonical `control.exe /name` (+ NotificationAreaIcons / Taskbar); власні Taskbar/мережа/звук у Settings / popouts.
2. [x] Chrome OS folder-on-bar (drag → папка 2×2) — код + unit tests; візуальний QA → C3.2/C3.3.
3. [x] Дрібні polish таскбару → **C3** закрито.
4. Недавні: read + RemoveDestination є; повний write ICDL — out of scope (C3.5).
5. Fallback WinForms — C5.3.

### B. Заміна Explorer — фази B0–B5 (**код done**, лишилась ручна верифікація в C1)

Мета: LiteShell як єдиний shell-процес користувача; поступово зняти залежність від `explorer.exe` і зменшити RSS shell-хостів Win11 (policy + soft-hide, без kill служб — див. інвентар у B5).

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
- [x] Panic restore handoff: clear `SetShellWindow` + destroy desktop → `Shell=explorer` → **exit 42** → host/`restore-explorer-shell.ps1` стартує Explorer **після** смерті LiteShell; скрипт також гасить залишковий explorer перед Progman.
- [x] Sole-shell: якщо Progman лишився при `Shell=LiteShell` — `dismiss_explorer_shell_if_needed` (taskkill) щоб B3 підняв стіл.
- `start_dismiss` спрощено в B5.2 (single-shot; StartHost рідко з’являється при swallow LWin).

**Після B1 зроблено:** B2 `Shell_TrayWnd` + NIM, B3 desktop, B4 Files, B5 slim hosts.

**Exit:** логін → лише LiteShell як shell UI; Task Manager + panic працюють; RSS без shell-explorer зафіксовано. Ручна перевірка panic → **C1.1–C1.2**.

#### B2 — Власний tray host (#34)

Мета: нативні меню NotifyIcon. У Cairo-режимі Explorer HWND ще існує (схований) — proxy/NIM + `TaskbarCreated` уже підключені (`tray::on_cairo_overlay`). Повний sole host — після B1 або коли CreateWindow `Shell_TrayWnd` реально ловить ADD.

- [x] Cairo: hide native + ABS_AUTOHIDE + TaskbarCreated broadcast
- [x] `LiteShellTraySink` + inject `liteshell_tray_hook.dll` → forward Explorer `WM_COPYDATA`
- [x] Лог `with_callback>0` / `hook=true` (Cairo, Explorer лишається shell)
- [x] Wire-парс 32-bit HWND/HICON (не x64 `NOTIFYICONDATAW`) + `NOTIFYICON_VERSION_4` кліки
- Overflow LiteShell лишається UI; джерело — живий host, не лише реєстр

**Exit:** типова tray-апка (Discord/Steam/etc.) показує меню ПКМ; corner pin працює.
- [x] Sole-shell: власний `Shell_TrayWnd` + NIM_ADD `with_callback>0` / `owned=true` (лог 2026-10-10).
- [x] Ручна перевірка ПКМ Discord/Steam/Tailscale → **C1.3** (2026-10-10).

#### B3 — Власний desktop

Мета: стіл без `Progman` / `WorkerW` Explorer.

- [x] `src/desktop.rs`: dormant поки є `Progman` (Cairo); surface коли Progman відсутній (B1+)
- [x] `SetShellWindow` на власний HWND (sole-shell); handoff знімає слот **до** старту Explorer
- [x] Шпалери `SPI_GETDESKWALLPAPER` + JPEG/PNG blit; іконки Desktop KF; ПКМ Refresh / New Folder / Display / Paste / Shortcut
- [x] Win+D → `desktop::show_desktop`: FORCEMINIMIZE чужих; hide LiteShell popouts; restore лише `LiteShellBar`
- [x] Кліки / drag іконок; layout у work area (не під баром); кеш іконок + throttle SETTINGCHANGE; `WM_DISPLAYCHANGE`
- Gaps (Delete/Rename/multi-select/…) → **C2**

**Exit:** логін без Explorer desktop window → шпалери + іконки LiteShell.

#### B4 — Мінімальний файловий шар

Мета: відкривати папки без shell-Explorer UI; діалоги ОС — делегація.

1. [x] Win+E → thin `explorer.exe` (`shell:MyComputerFolder`); «Відкрити розташування» вже `/select`.
2. [x] LiteShell Files popout (`src/files.rs`): Known Folders → list_dir; «У Explorer» / open file; Win+E відкриває його.

Не реалізовувати повний namespace/CID; Common Item Dialog лишається системним.

**Exit:** щоденне відкриття папок без shell-explorer; `/select` не ламає сесію.

#### B5 — Slim: тихі shell-хости (policy + soft-hide, з замірами)

Мета: RAM-виграш після того, як LiteShell покриває їхні ролі. Кожен крок — окремий інкремент + RSS до/після.

**Фактичний інвентар (аудит 2026-10-14) — що sole-shell робить і чого НЕ робить:**

| Шар | Механізм | Код |
|---|---|---|
| Shell | HKCU `Winlogon\Shell` → LiteShell (host.vbs); Explorer не стартує → Start/Search/Widgets/SEH хости здебільшого **просто не запускаються** (їх піднімає Explorer), а не вбиваються | `shell_swap.rs` |
| B5 declutter (`declutter_shell_hosts`, default on) | лише HKCU значення (Widgets/Feeds/Copilot policy, Blocked CLSID «Ask Copilot», SearchBox mode, Edge `StartupBoost`/`BackgroundMode`) + `SW_HIDE` видимих вікон `shellhost.exe`/`copilot.exe` + taskkill msedge **лише** без видимого вікна | `slim_hosts.rs` |
| Коли застосовується | старт UI (`resumed`, після створення вікон), toggle в Settings (on → apply / off → `restore_declutter`); re-hide ShellHost кожні 15 с (`SHELLHOST_REHIDE` у `tick_foreground`, незалежно від геометрії бару) | `ui.rs` |
| Restore | `restore_all_for_explorer()` з `restore_explorer_shell()` і з tray-agent шляху без shell; видаляє всі B5 значення | `shell_swap.rs` |
| Сервіси | **жодних** SCM змін, крім opt-in `slim_search_indexer` (WSearch → DEMAND_START, потрібні права) | `slim_hosts.rs` |
| Start / Search UI | dismiss (Esc / `IAppVisibility`), не kill SystemApps | `start_dismiss.rs` |
| Ніколи не чіпаємо | `RuntimeBroker`, `ShellExperienceHost`, `sihost`, `dwm`, `ctfmon`/`TextInputHost`, бінарники SystemApps | — |

Масове відключення служб Windows / TerminateProcess SystemApps **не є** частиною LiteShell і не додається без окремого рішення.

1. [x] Widgets / taskbar feeds / Copilot pin — HKCU (`src/slim_hosts.rs`, Setting `declutter_shell_hosts`). **B5.6 (2026-10-11):** посилено — `TurnOffWindowsCopilot` (user policy, no admin) + `Shell\Copilot\AppBkgnd=0`; видимі вікна `copilot.exe` soft-hide.
2. [x] `StartMenuExperienceHost`: single-shot dismiss + optional 1×200 ms retry only if `IAppVisibility` без HWND; без 10× EnumWindows (`start_dismiss.rs`).
3. [x] `SearchHost` UI: HKCU `SearchboxTaskbarMode=0` + cache + `DisableSearchBoxSuggestions` / Bing off (`slim_hosts.rs`); бінарник не чіпаємо; WSearch indexer — окремо (B5.5).
4. [x] `ShellHost` XAML tray: незалежність після B2 NIM — marker HKCU + `SW_HIDE` видимих вікон `shellhost.exe` на apply і повторно кожні 15 с, поки увімкнено declutter (**без** TerminateProcess / rename; `ShellExperienceHost` не чіпаємо). Раніше re-hide був лише в 120 с reconcile при стабільній геометрії — процес, що повернувся, міг висіти видимим.
5. [x] Опційно звузити індексатор WSearch — Setting `slim_search_indexer` (default off): stop + `DEMAND_START` якщо є права; інакше лише HKCU Windows Search policies (`slim_hosts.rs`). Не плутати з SearchHost UI (B5.3). Restore тепер відкочує і HKCU policies B5.5.
6. [x] **B5.6 Edge quiet (2026-10-11):** HKCU user policies `Policies\Microsoft\Edge`: `StartupBoostEnabled=0` (no prelaunch), `BackgroundModeEnabled=0` (no background mode) — документовані Edge policy, no admin. Після цього `taskkill /IM msedge.exe /T /F` **лише якщо немає жодного видимого вікна msedge** (не вбиває активний браузер; без вікна graceful WM_CLOSE не працює). Повторний запуск Edge користувачем не блокується.

**B5 restore (2026-10-11):** `slim_hosts::restore_all_for_explorer()` викликається з `shell_swap::restore_explorer_shell()` — видаляє всі HKCU значення, які B5 створив (prev values не track-имо: видалення = OS default / policy not configured). Fallback для kill-path — `restore-explorer-shell.ps1` теж revert-ить той самий список. Toggle `declutter_shell_hosts` off в UI → `restore_declutter()`. OneDrive/UI-шний OneDrive — **не робимо** (нет патерну, низька цінність). HKLM policies / сервіси (Edge Update, Copilot machine policy) — admin-only, поза B5.

**Ніколи в B5:** `dwm`, `sihost` (без тестів), `ctfmon` / `TextInputHost`, масове вбивство `RuntimeBroker`, видалення/перейменування SystemApps бінарників, kill `msedge.exe` коли є видиме вікно.

**Exit:** стабільна сесія; RSS shell-стеку нижчий за baseline B0; panic rollback досі працює.
- [x] Post-B1 shell-ish **~354 MB** vs B0 **~973 MB** (shell-replace-b0).
- [x] Періодичний soft-hide `ShellHost` на reconcile (`rehide_shellhost_surfaces`); процес ~70 MB лишається (no kill).
- [ ] Далі по RAM: R1/R2/R3/R6/R9 + opt-in R13 «Без Microsoft-акаунта» приземлились (2026-10-15); далі R4, self-RSS, Lean/MaxLean — [ram-for-user-plan.md](./ram-for-user-plan.md).

#### Зв’язок A → B → C

| Було | Відкрило | Далі |
|---|---|---|
| Control surface / CPL | B1 | C1 verify |
| Таскбар жести | B1 | C3 polish |
| Tray overflow + NIM | B2 | C1.3 ПКМ |
| Desktop / Files | B3–B4 | C2 / C4 |
| Slim hosts + RSS | B5 | C1.6 re-measure |
