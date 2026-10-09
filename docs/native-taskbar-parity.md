# Паритет нативного таскбару Win11 → LiteShell

Дослідження (2026-09-19). Джерела:

- [Customize the Taskbar](https://support.microsoft.com/en-us/windows/customize-the-taskbar-in-windows-0657a50f-0cc7-dbfd-ae6b-05020b195b07)
- [Microsoft Learn: Taskbar](https://learn.microsoft.com/en-us/windows/configuration/taskbar/)
- [SetForegroundWindow](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setforegroundwindow)
- Probe HWND + `%LOCALAPPDATA%\LiteShell\liteshell.log`

## Структура стокової панелі Win11

| Зона | Компоненти |
|---|---|
| Ліво / центр | Widgets, Start, Search, Task View, pinned + running |
| Право (tray) | NotifyIcon, overflow chevron, Quick Settings (мережа / звук / батарея), мова, годинник, Notification Center |

## Повна матриця опцій

| # | Native Win11 | LiteShell | Status |
|---|---|---|---|
| 1 | Start button → Start menu | Launcher mark → власний flyout | done |
| 2 | Win відкриває Start | `WH_KEYBOARD_LL` solo Win | done |
| 3 | ПКМ Start → Win+X | ПКМ launcher → WinX popout | done |
| 4 | Search box / icon / hide | Кнопка Search + Win+S | done |
| 5 | Task View кнопка | Кнопка + Win+Tab inject | done |
| 6 | Widgets / Copilot | Не робимо | skip |
| 7 | Pin з Start / з ПКМ на іконці | ПКМ Pin/Unpin | done |
| 8 | Unpin | те саме | done |
| 9 | Drag reorder pinned | `pin_tile_action` + persist drag | done |
| 10 | Drop `.lnk`/`.exe` з desktop | `DroppedFile` + `pin_candidate_from_path` | done |
| 11 | Running: риска під іконкою | Chrome OS accent dash | done |
| 12 | Активне вікно підсвічене акцентом | Chrome OS dash = `accent` | done |
| 13 | Клік по FG вікну → minimize | `last_app_hwnd` до кліку по бару | done |
| 14 | Клік по iconic → restore | `IsIconic` → `SW_RESTORE` | done |
| 15 | Combine always (одна плитка на exe) | `merge_bar_slots` dedupe exe | done |
| 16 | Combine never / when full | `CombineButtons` Always/WhenFull/Never | done |
| 17 | Jump lists (recent) | Дії зверху (Pin/Unpin/Open new/Location/Run as admin/Close); вікна+недавні знизу. Write ICDL — out of scope | partial |
| 18 | Badge notifications | Attention flash + window-count; overlay icons **blocked** (немає read API чужих SetOverlayIcon) | partial |
| 19 | Hidden icon overflow | LiteShell popout (реєстр + host, коли є) | done |
| 20 | Drag tray ↔ overflow | СКМ або drag (≥10 DIP) pin/unpin corner ↔ overflow | done |
| 21 | Quick Settings Win+A | Win+A → volume/radios/brightness flyout; окремі Wi-Fi / Vol / BT HWND | done |
| 22 | Volume: mute + slider | mute + slider + gear | done |
| 23 | Network list | WLAN scan + saved profiles | done |
| 24 | Calendar / Notification Center | Календар (день→ms-calendar), ПКМ годинника / кнопка → Win+N, Focus assist | done |
| 25 | Language cycle + мітка | HKL(0) + `WM_INPUTLANGCHANGEREQUEST` | done |
| 26 | Show seconds / 24h / date | settings checkboxes | done |
| 27 | Alignment left/center | Chrome OS hotseat центр | done |
| 28 | Taskbar location top/bottom/left/right | `edge` + work area | done |
| 29 | Auto-hide | settings + hover | done |
| 30 | Show on all displays | multi-monitor + TaskbarAppsOn | done |
| 31 | Chrome OS: drag icon on icon → folder | `launcher_icon_action` MergeInto | done |
| 32 | Folder tile 2×2 preview | `folder_preview_cell` | done |
| 33 | Hover scale на іконках | `hover_scale` з попереднього кадру | done |
| 33b | Hover thumbnail | Host+hide OK; live content later (зараз часто лише іконка / Explorer DWM) | partial |
| 34 | **Власний NotifyIcon host + нативні меню ПКМ** | Cross-process subclass блокований. B2 Cairo-шлях: inject `liteshell_tray_hook.dll` у explorer → forward `WM_COPYDATA` на `LiteShellTraySink`. Redirect GetRect/SendInput **не робимо**. | **in progress → B2** ([liteshell-plan.md](./liteshell-plan.md)) |

Не в scope зараз: Widgets, per-app volume, WPA UI, повний write `ICustomDestinationList`, Winlogon Shell.

## Далі

- [x] Недавні файли в меню задачі: `ADLT_RECENT`+`ADLT_FREQUENT`, більше AppID-кандидатів, fallback `FOLDERID_Recent`
- [x] ПКМ меню задачі: «Відкрити розташування файлу» (`explorer /select`)
- [x] Popout UX: кліп контенту, вертикальні дії меню задачі, нове вікно ховає старе; **ЛКМ** на бар / зовні закриває контекст (ПКМ не закриває)
- [x] ПКМ меню панелі (Settings): повторний ПКМ **перевідкриває** на новому місці (не toggle-close)
- [x] Drag tray ↔ overflow (#20): drag або СКМ pin/unpin
- [x] #24 Calendar / Notification Center: заголовок дати, клік по дню, Focus assist, ПКМ годинника → Win+N
- [x] Known Folders (`FOLDERID_LocalAppData` для app dir) + `ShellExecuteEx` hInst reasons
- [x] ПКМ меню задачі: «Запуск від імені адміністратора»
- [x] #21 Win+A Quick Settings (уже в хуку; статус у матриці → done)
- [x] Меню задачі: дії зверху, вікна/недавні знизу
- [x] #18 partial: attention flash badge via `RegisterShellHookWindow` (overlay icons later)
- [x] ПКМ меню задачі: «Відкрити нове вікно»
- [x] Hover thumbnail: hide на leave/click/popout (temp take); live content — later
- [x] Esc на барі закриває dismissible popouts + прев’ю
- [x] Недавні: СКМ прибрати (`IApplicationDestinations::RemoveDestination`); ПКМ → розташування
- [x] Меню задачі: прибрано зайвий «Скасувати» (закриття ЛКМ зовні)
- [x] Alt+ЛКМ на плитці → меню задачі; Shift/Ctrl+Shift на «Недавніх»
- [x] Tooltips з шорткатами (Start/Search/Task View/Desktop) + жести на плитках
- [x] `show_search=false` → Win+S відкриває `ms-search:` (не LiteShell Start)
- [ ] Hover thumbnail: справжній live content (не збільшена іконка)
- [ ] **B2:** sink + `tray_hook` inject → `NIM_ADD` callback → PostMessage меню (див. #34). Cairo overlay уже ховає native bar + `TaskbarCreated`; verify `with_callback>0`
- [x] Cairo overlay: hide `Shell_TrayWnd` + ABS_AUTOHIDE nudge ([deploy-modes.md](./deploy-modes.md))

- [ ] #18 overlay icons — blocked (немає публічного read чужих overlays)
- [ ] Jump list write `ICustomDestinationList` (full BeginList/Commit — out of scope; RemoveDestination уже є)

## Жести (контракт, покритий unit-тестами)

Drop на **іншу** іконку завжди **merge**, навіть якщо egui шле `clicked()` по цілі. Стан drag — `insert_persisted` (temp очищається на початку кадру і ламав merge).

| Ситуація | Дія |
|---|---|
| Короткий клік, немає drag | Launch |
| Drag ≥ 10 DIP | BeginDrag + ghost |
| Release на іншій іконці | MergeInto, не Launch |
| Release на собі | Нічого |
| Release на папці | ReceiveDrop, не Open |
| Pin drop на інший індекс | DropReorder, не Launch |

## Test plan

- [x] `cargo test --offline` (61)
- [x] `cargo build --release`
- [ ] Chrome OS: клік запускає; drag на іконку створює папку з 2×2; відкрита папка показує іконки
- [ ] Running: FG → клік → minimize → restore
- [ ] Overflow лише LiteShell
- [ ] Hover scale; Chrome OS dash
