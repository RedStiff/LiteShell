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
| 7 | Pin з Start / з ПКМ на іконці | ПКМ Pin/Unpin (сітка + теки Start + стіл I3) | done |
| 8 | Unpin | те саме | done |
| 9 | Drag reorder pinned | `pin_tile_action` + persist drag | done |
| 10 | Drop `.lnk`/`.exe` з desktop | OS `DroppedFile` **і** drag іконки LiteShell-столу над баром (I3) | done |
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
| 34 | **Власний NotifyIcon host + нативні меню ПКМ** | Inject `liteshell_tray_hook.dll` → `LiteShellTraySink`; wire NID = 32-bit HWND/HICON; кліки `NOTIFYICON_VERSION_4`. Redirect GetRect/SendInput **не робимо**. | **done → verify ПКМ** ([liteshell-plan.md](./liteshell-plan.md) B2) |

Не в scope: Widgets, per-app volume, WPA UI, повний write `ICustomDestinationList`. Winlogon Shell — **B1 done** (sole-shell); backlog → [liteshell-plan.md](./liteshell-plan.md) черга **C**.

## Далі (лише відкрите)

Матриця вище: майже все **done**. Відкрите / прийняте:

- [x] **C1.3** Tray sole-shell `owned=true` / `with_callback>0` (spot-check ПКМ у UI)
- [x] **C3.1** Hover thumbnail: DWM live path (host-first, GA_ROOT, uncloaked)
- [x] **C3.2** Wave hover + ширший Chrome OS dash для FG
- [x] Tray overflow 5 cols + footer pad; bar icons 28 DIP
- [x] Sole-shell Run/Startup без flash (`SW_HIDE` + suppress)
- [~] #18 overlay icons — **blocked** (немає публічного read чужих overlays)
- [~] Jump list write ICDL — **out of scope** (RemoveDestination уже є)

Черга **D** (daily-use): [liteshell-plan.md](./liteshell-plan.md) § D.

Закрите (історія, не чіпати): недавні/ПКМ задачі, popout UX, drag tray, #24 calendar, Win+A, attention flash, Esc, tooltips, B2 sink+hook, Cairo hide tray.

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
- [x] Chrome OS: drag іконки → `launcher_folders::merge_into_folder` (папка + popout); клік launch
- [x] Running: FG → клік → minimize (`taskbar::activate` was_fg)
- [x] Overflow лише LiteShell (sole-shell tray)
- [x] Hover scale; Chrome OS dash (FG dash wider) → **C3.2**
- [x] Sole-shell Run/Startup (`startup_run`) без flash головних вікон → tray icons
