# Shell chrome (Mac Studio test look)

Канонічні токени UI LiteShell. Модуль 1 (Start flyout) і наступний таскбар мають брати кольори/радіуси **звідси та з `src/chrome.rs`**, не вигадувати новий палітровий шар.

Тестовий вигляд: **macOS Dock + menu bar** (`theme: studio`) або **Chrome OS Flex shelf** (`theme: chromeos`, темна полиця, hotseat по центру екрана). Макет — [ui-appearance.md](./ui-appearance.md).

## Кольори

| Токен | HEX | Призначення |
|---|---|---|
| `COLOR_PANEL` | `#1d1d1f` | Корпус панелі (space gray) |
| `COLOR_ELEVATED` | `#2c2c2e` | Пігулка пошуку, підняті поверхні |
| `COLOR_HOVER` | `#3a3a3c` | Hover рядка |
| `COLOR_SELECTED` | `#48484a` | Вибраний рядок (без Windows-синього) |
| `COLOR_TEXT` | `#f5f5f7` | Основний срібно-білий текст |
| `COLOR_MUTED` | `#86868b` | Підписи, порожній стан |
| `COLOR_SEPARATOR` | `#424245` | Тонкі розділювачі |
| `COLOR_SHADOW` | black @ 100 | М’яка тінь flyout |

## Форма

| Токен | Значення |
|---|---|
| `RADIUS_PANEL` | 20 |
| `RADIUS_PILL` | 18 (пошук) |
| `RADIUS_ROW` | 10 |
| `PAD_PANEL` | 20 |
| Тінь | offset `(0, 10)`, blur 28 |
| Розмір flyout | 480×640 DIP, низ-ліво **над баром**, `HWND_TOPMOST` |
| Висота бару | `BAR_HEIGHT_DIP` 48, повна ширина `rcMonitor` |
| Іконки на барі | `BAR_ICON_SIZE` 22 DIP у плитці `TILE_SIZE_DIP` 36 (лише іконка, tooltip = назва) |
| Overflow / Wi-Fi scroll | `OVERFLOW_HEIGHT_DIP` 280 — **всередині окремого popout**, бар лишається 48 DIP |
| Гліфи чіпів | Segoe Fluent Icons / MDL2: `GLYPH_WIFI` E701, `GLYPH_VOLUME` E767, `GLYPH_BLUETOOTH` E702 |

Кнопки задач на **барі** — `Button::image` у плитці 36 DIP, **без заголовка** і без overlay стрілки ярлика (`SHGFI_LINKOVERLAY` / GIL_FORSHORTCUT заборонені; `.lnk` резолвиться в target). Tooltip = назва. Рядки Start flyout лишаються `image_and_text`. Не `Label` + `Sense::click` і не `TextEdit`.

## Таскбар v1+

Токени ті самі. Піни на барі = Windows Quick Launch + `User Pinned\TaskBar` плюс `pinned.json`. Порядок: Windows-піни, user extras, sticky HWND unpinned. Running = `COLOR_SELECTED` заливка плитки. ПКМ відкриває **окреме** вікно Pin/Unpin/Close, не Start flyout.

Статус-кластер справа: гліфи Wi-Fi / BT / Volume / overflow + годинник. Кожен чіп тоглить **своє** winit-вікно (низ-право над баром). Вони не підміняють Start. Wi-Fi: `WlanScan` + список SSID, radio `wlan_intf_opcode_radio_state`, connect з профілем; `ms-settings:network-wifi` secondary. Volume: Core Audio `IAudioEndpointVolume` (scalar 0–100, mute). BT: `BluetoothEnableIncomingConnections` + settings. Помилки wlan/audio — у лог і в панелі.

Зовнішній розмір усіх вікон **заблокований**. Бар = ширина монітора × 48 DIP.

Overflow (▲): `src/tray.rs` — `ToolbarWindow32` під `NotifyIconOverflowWindow` / `Shell_TrayWnd`/`TrayNotifyWnd`/`SysPager`. 64-bit `TBBUTTON` (`bReserved[6]`) + `VirtualAllocEx`/`ReadProcessMemory` у Explorer. Клік: `TB_GETITEMRECT` + `WM_LBUTTONDOWN`/`UP`. Win11 XAML tray часто **порожній**; тоді titled tool/owned/hidden вікна + Task Manager / Settings / LiteShell folder. Не підробляти порожнє меню.

Вікно: `decorations(false)`, `skip_taskbar`, `CornerPreference::Round`, `undecorated_shadow(true)` (DWM) плюс egui `Shadow`.

## Типографіка

Порядок: **Inter** (`C:\Windows\Fonts\Inter*.ttf`), інакше **Segoe UI** (`segoeui.ttf`), інакше дефолт egui. Гліфи чіпів: **Segoe Fluent Icons** (`SegoeIcons.ttf`) або **Segoe MDL2** (`segmdl2.ttf`) як окрема family `shell-glyphs`.

## Наступні модулі

Таскбар v1 уже на тих самих токенах: `COLOR_PANEL` / `COLOR_TEXT` / `COLOR_SEPARATOR`, висота `BAR_HEIGHT_DIP` (48), іконки `BAR_ICON_SIZE`. Overlay, не `SPI_SETWORKAREA`. Без Windows-синього акценту.
