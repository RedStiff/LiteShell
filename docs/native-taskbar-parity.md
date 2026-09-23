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
| 4 | Search box / icon / hide | Немає кнопки; пошук у Start flyout | later (Win+S) |
| 5 | Task View кнопка | Немає; Win+Tab лишається системі | later |
| 6 | Widgets / Copilot | Не робимо | skip |
| 7 | Pin з Start / з ПКМ на іконці | ПКМ Pin/Unpin | done |
| 8 | Unpin | те саме | done |
| 9 | Drag reorder pinned | `pin_tile_action` + persist drag | done |
| 10 | Drop `.lnk`/`.exe` з desktop | `DroppedFile` + `pin_candidate_from_path` | done |
| 11 | Running: риска під іконкою | Chrome OS: accent dash; Studio: точка | done |
| 12 | Активне вікно підсвічене акцентом | Chrome OS dash = `accent`; Studio selected fill | done |
| 13 | Клік по FG вікну → minimize | `last_app_hwnd` до кліку по бару | done |
| 14 | Клік по iconic → restore | `IsIconic` → `SW_RESTORE` | done |
| 15 | Combine always (одна плитка на exe) | `merge_bar_slots` dedupe exe | done |
| 16 | Combine never / when full | Немає режиму «never» | later |
| 17 | Jump lists (recent) | Вікна тієї ж програми, Pin/Unpin, Close, Close all. Недавні файли — `ICustomDestinationList` | partial |
| 18 | Badge notifications | Немає | later |
| 19 | Hidden icon overflow | LiteShell popout (не XAML island) | done |
| 20 | Drag tray ↔ overflow | Немає | later |
| 21 | Quick Settings Win+A | Окремі Wi-Fi / Volume / BT HWND | native-ish |
| 22 | Volume: mute + slider | mute + slider + gear | done |
| 23 | Network list | WLAN scan + saved profiles | done |
| 24 | Calendar / Notification Center | Дата `dd.MM.yyyy`; flyout later | partial |
| 25 | Language cycle + мітка | HKL(0) + `WM_INPUTLANGCHANGEREQUEST` | done |
| 26 | Show seconds / 24h / date | settings checkboxes | done |
| 27 | Alignment left/center | Chrome OS hotseat центр; Studio капсула | theme |
| 28 | Taskbar location top/bottom/left/right | `edge` + work area | done |
| 29 | Auto-hide | Немає | later |
| 30 | Show on all displays | Один бар, курсорний монітор | later |
| 31 | Chrome OS: drag icon on icon → folder | `launcher_icon_action` MergeInto | done |
| 32 | Folder tile 2×2 preview | `folder_preview_cell` | done |
| 33 | Hover scale на іконках | `hover_scale` з попереднього кадру | done |

Не в scope: Search/Task View кнопки, Widgets, per-app volume, WPA UI, auto-hide.

## Далі

- [ ] Недавні файли в меню задачі: `ICustomDestinationList` (вікна тієї ж програми вже є)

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
- [ ] Hover scale; Chrome OS dash; Studio dot
