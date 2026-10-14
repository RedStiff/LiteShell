# Explorer + Chrome OS Flex — gaps vs LiteShell

Інвентар для черги **I** ([liteshell-plan.md](./liteshell-plan.md)). Статуси: **done** / **partial** / **missing** / **skip** / **blocked**.

Джерела: Microsoft Support/Learn (Taskbar, Start, Desktop icons, Personalization), [`native-taskbar-parity.md`](./native-taskbar-parity.md), [`desktop-personalization.md`](./desktop-personalization.md), Google Chromebook Help (shelf, desks, wallpaper).

## 1. Windows Explorer / shell UI

### Desktop

| Фіча | Win11 | LiteShell | Статус |
|---|---|---|---|
| Wallpaper path + paint | SPI / IDesktopWallpaper | SPI + per-monitor blit | done |
| Wallpaper fit Fill/Fit/Stretch/Tile/Center/Span | Settings | H2/H4 personalize | done |
| Solid background color | Settings | H4 | done |
| Slideshow / themes / .theme | Settings | — | missing |
| View Small/Medium/Large | DefView | H1 presets | done |
| Continuous Ctrl+wheel size | DefView | H4 ±4 px 16…256 | done |
| Icon title font / wrap / shadow | ICONMETRICS | H1 | done |
| Auto arrange / align to grid | DefView | ПКМ | done |
| Sort by name / size / type / date | DefView | J2: ПКМ → Sort by (name/size/type/date), разово | done |
| Show desktop icons toggle | DefView | J2: View → Show desktop icons; `show_desktop_icons` у layout | done |
| Namespace icons (This PC, Recycle, User, Network) | Desktop icon settings | H4 checkboxes | done |
| New / Paste / IContextMenu | DefView | E4/F3 | done |
| Rename іконки | DefView edit на іконці | M4: діалог LiteShell (F2 / ПКМ) — вибір користувача; in-place EDIT з L1 прибрано | done (діалог) |
| Drag icon → taskbar pin | Explorer OLE | I3: drop над LiteShellBar → `pins::request(Pin)` | done |
| ПКМ Pin to taskbar на іконці столу | shell verb | I3: LiteShell «Закріпити на панелі» | done |
| Public Desktop merge | shell | — | missing |
| Hidden / System файли (`desktop.ini`) | DefView ховає за замовчуванням | `desktop_entry_hidden`: `.`-імена, `desktop.ini`, Hidden/System — не показуються | done |
| «Показувати приховані файли» | Folder Options | — (видно лише у Files / Explorer) | missing |
| Rubber-band / multi-select | DefView | C2 | done |

### Start / launcher

| Фіча | Win11 | LiteShell | Статус |
|---|---|---|---|
| Start flyout + search | Start | власний | done |
| Pin to taskbar з сітки Apps | ПКМ | TogglePin | done |
| Pin to taskbar з All apps / folders | ПКМ More | I3: TogglePin у відкритій теці Start | done |
| Pin to Start | ПКМ | N/A (власний launcher) | skip |
| Recommended / recent files | Start | — | skip / later |
| UWP launch | ActivateApplication | G1 full-trust only | partial |

### Taskbar

| Фіча | Win11 | LiteShell | Статус |
|---|---|---|---|
| Pin / unpin / reorder | native | pins.json | done |
| Drop .lnk/.exe from Explorer | OLE | DroppedFile | done |
| Drop from LiteShell desktop | — | I3 drag→bar | done |
| Jump lists read/actions | ICustomDestinationList | partial (no write ICDL) | partial |
| Overlay icons | SetOverlayIcon | blocked (no read API) | blocked |
| Live thumbnails | DWM | C3.1 partial | partial |
| Tray / overflow / Quick Settings | Shell_TrayWnd | B2 + Win+A | done |
| Edge / autohide / multi-monitor | Settings | settings | done |

### Files / display / personalize UI chrome

| Фіча | Win11 | LiteShell | Статус |
|---|---|---|---|
| Files browser | Explorer | L2 + M: floating `PopoutAnchor::Free`, заголовок-смуга тягне вікно, краї змінюють розмір (зберігається); без вкладок / preview / drag-drop | partial |
| Display Settings (resolution, Hz, orient.) | ms-settings | I2 floating chrome + orientation; scale info | done |
| Personalize chrome floating (not bar-docked) | Settings window | I1 `PopoutAnchor::Free`; M1 заголовок = `HTCAPTION`, M2 resize + `popouts.json`, M3 picker шпалер у вікні | done |
| Per-monitor DPI change | Settings | info only | blocked / later |

## 2. Chrome OS Flex (docs)

| Фіча Flex | Аналог LiteShell | Статус / нотатка |
|---|---|---|
| Shelf pin apps / web shortcuts | pinned.json + Start Pin | done (web shortcuts later) |
| Shelf position L/B/R | edge | done ( також top) |
| Autohide shelf | auto-hide | done |
| Launcher (full app grid) | Start flyout | partial (не fullscreen launcher) |
| Drag app on app → folder | launcher_folders | done |
| Desks (virtual desktops) | Win+Tab / Task View inject | partial (не власні desks UI) |
| Wallpaper & style picker | Personalize H4 | partial (немає curated gallery / daily) |
| Quick Settings tray | Win+A + chips | done |
| Tote (recent files on shelf) | — | missing / skip |
| No desktop icons (Flex) | LiteShell **має** desktop icons (Win model) | by design (Win sole-shell) |
| Overview / window switcher | Task View | inject only |

## 3. Chrome OS Flex research notes

### 3a. Docker (відкладено)

- Compose: [`research/chromeos-flex/docker-compose.yml`](../research/chromeos-flex/docker-compose.yml) (`dockurr/chromeos`, noVNC `:8006`).
- 2026-10-11: pull не довели до OOBE — перейшли на host QEMU (§3b).

### 3b. Host QEMU + WHPX (`D:\Projects\chromeos-vm`)

Робоча VM користувача (не Docker):

| | |
|---|---|
| QEMU | `D:\Projects\chromeos-vm\qemu\qemu-system-x86_64.exe` (11.x) |
| Boot | `cros.raw` (recovery) + `flex.vdi` (встановлена система); прямий boot VDI → «not a bootable disk» (depthcharge) |
| Accel | `-accel whpx,kernel-irqchip=on` (без `kernel-irqchip=on` — VP exit / зависання) |
| Display | `-display sdl`, `-device virtio-vga,xres=…,yres=…` |
| Input | `usb-kbd` + `usb-tablet` (абсолютний вказівник) |
| Script | `D:\Projects\chromeos-vm\run-vm.ps1` (`-Headless`, `-Mem`, `-Smp`, `-Res`) |

**Артефакти відмалювання (підтверджено скріншотами `shot*.png` / `cur.png`; причина уточнена 2026-10-11):**

1. **Корінна причина — гість зриває pinned-режим.** virtio-vga малює чисто, поки scanout лишається рівно `xres×yres`; щойно ChromeOS сам обирає нестандартний режим (бачено 923×517, 1543×980, 1642×825, 1707×996) — QEMU 2D-рендер дає shear (косі рамки), розрізаний shelf, суцільні кольорові блоки (зсув stride). Артефакт = ознака того, що гість змінив режим, не «баг SDL».
2. Без pinned `xres/yres` ChromeOS регулярно обирає дивний режим (~923×517, `cur.png`) → артефакти. `run-vm.ps1` за замовчуванням `1280x800`.
3. **`1920x1080` НЕ працює** — гість ігнорує пін і сам змінює scanout (дumps 1707×996 / 1005×489, shelf зникає між кадрами). Тримати `1280x800` (тут пін тримався 2/2 завантажень з sdl).
4. Мертві шляхи (перевірено 2026-10-11, `flex-try\`): `-vga std` і `qxl-vga` — SeaBIOS «Booting from Hard Disk», гість не ініціалізує дисплей (немає драйвера/VGA-fallback); `virtio-gpu-pci,xres=,yres=` — те саме (без VGA-legacy depthcharge/бут не піднімає display); `virtio-vga-gl` + `-display sdl,gl=on` — «Display output is not active», далі «no surface» (virgl-гілка не запускається під WHPX).
5. `-display gtk` відкривається і бутить, але в одному прогоні гість усе одно зірвав пін на 1642×825 → shear; sdl тримав пін у всіх чистих прогонах. Пріоритет — `sdl`.
6. **Діагностика за 5 сек:** `qmp.ps1 '{"execute":"screendump","arguments":{"filename":"D:/Projects/chromeos-vm/t.ppm"}}'` → PNG має бути рівно пін-розміру; інший розмір = гість зірвав режим → перезапусти VM.

**Результати спроб (2026-10-11, VM піднято з `flex-try\*.png`):**

| # | Конфіг | Вердикт |
|---|---|---|
| 1 | `virtio-vga,xres=1280,yres=800` + `-display sdl` | **BEST** — пін тримається, Sign-in чистий, Guest-сесія: shelf (launcher / піни / дата-час) і launcher-грид читабельні, без shear (G_guest_sdl_*.png) |
| 2 | те саме, `-Res 1920x1080` | ні — гість зриває пін (1707×996…), UI нестабільний |
| 3 | `-display gtk` (те саме GPU) | запасний — бутить, але пін може зірватися (1642×825 → shear) |
| 4 | `virtio-gpu-pci,xres=,yres=` | ні — дисплей не ініціалізується |
| 5 | `virtio-vga-gl` + `sdl,gl=on` | ні — «Display output is not active» (WHPX+virgl) |
| 6 | `qxl-vga` | ні — дисплей не інціалізується (немає драйвера) |

Отже: **BEST_FLAGS = `-device virtio-vga,xres=1280,yres=800 -display sdl -accel whpx,kernel-irqchip=on`** (inputs/мережа — як у `run-vm.ps1`). Якщо після буту screendump ≠ 1280×800 — просто перезапусти. `-Smp`/`-Mem` — на лаги, не на артефакти. Вичерпано: подальший фікс VM-стеку не потрібен — research shelf/launcher ведемо на конфігі #1 (не блокує Personalize/K).

**Helper у репо (L4):** [`research/chromeos-flex/run-flex-vm.ps1`](../research/chromeos-flex/run-flex-vm.ps1) — перевіряє теку VM (`run-vm.ps1`, QEMU, `cros.raw`, `flex.vdi`) і передає `-Res` / `-Mem` / `-Smp` / `-Headless` у `run-vm.ps1`. `-Check` — лише перевірка, `-TryOrder` — друкує вердикти вище. Без теки VM нічого не стартує: повідомлення + exit 1. Defaults (1280x800 + sdl) = BEST_FLAGS; інші GPU/display-комбо не додаються свідомо (усі мертві, див. таблицю).

**Спостереження UI (коли читабельно):** Sign-in OOBE, shelf снизу з launcher / Files / browser, status pill дата+час+мережа — узгоджується з матрицею §2. 2026-10-11 на піні 1280×800 додатково перевірено Guest-сесію: launcher-грид (Settings/Explore/Camera/Chrome/Files/Gallery/Print jobs/Scan/Key Shortcuts/Terminal), shelf bottom з пінами й дата-час — читабельно, без shear (`D:\Projects\chromeos-vm\flex-try\G_guest_sdl_*.png`). Wallpaper picker / Desks потребують signed-in сесії — лише рекомендації з Google Help.

## 4. Черга I (реалізація)

| # | Що |
|---|---|
| I0 | Цей документ + compose | done |
| I1 | Personalize — floating chrome, не StatusRight | done |
| I2 | Display — floating chrome + orientation | done |
| I3 | Desktop→bar pin drag + Pin у ПКМ столу / тек Start | done |

Далі — черги **L** і **M** у плані: Files Free (L2), helper VM (L4); заголовок / resize Free-вікон, picker шпалер, rename-діалог (M).
