# Shell chrome (Chrome OS Flex)

Канонічні токени UI LiteShell. Модуль Start flyout і таскбар беруть кольори/радіуси **звідси та з `src/chrome.rs`**, не вигадувати новий палітровий шар.

Вигляд: **Chrome OS Flex shelf** — темна полиця на всю ширину, hotseat по центру екрана. Макет — [ui-appearance.md](./ui-appearance.md). Тема Mac Studio **не підтримується**.

## Кольори

| Токен | HEX | Призначення |
|---|---|---|
| `COLOR_PANEL` | `#202124` | Полиця / корпус панелі |
| `COLOR_ELEVATED` | `#3c4043` | Пігулка пошуку, чіпи, підняті поверхні |
| `COLOR_HOVER` | `#5f6368` | Hover рядка |
| `COLOR_SELECTED` / `COLOR_ACCENT` | `#8ab4f8` | Вибір / Google Blue акцент |
| `COLOR_TEXT` | `#e8eaed` | Основний текст |
| `COLOR_MUTED` | `#9aa0a6` | Підписи, порожній стан |
| `COLOR_SEPARATOR` | `#5f6368` | Тонкі розділювачі |
| `COLOR_SHADOW` | black @ 100 | М’яка тінь flyout |

## Форма

| Токен | Значення |
|---|---|
| `RADIUS_PANEL` | 16 |
| `RADIUS_PILL` | 18 (пошук) |
| `RADIUS_ROW` | 10 |
| `PAD_PANEL` | 20 |
| Тінь | offset `(0, 10)`, blur 28 |
| Розмір flyout | 480×640 DIP, низ-ліво **над баром**, `HWND_TOPMOST` |
| Висота бару | `BAR_HEIGHT_DIP` 48, повна ширина `rcMonitor` |
| Іконки на барі | `BAR_ICON_SIZE` 22 DIP у плитці `TILE_SIZE_DIP` 36 (лише іконка, tooltip = назва) |
| Overflow / Wi-Fi scroll | `OVERFLOW_HEIGHT_DIP` 280 — **всередині окремого popout**, бар лишається 48 DIP |
| Гліфи чіпів | Segoe Fluent Icons / MDL2: `GLYPH_WIFI` E701, `GLYPH_VOLUME` E767, `GLYPH_BLUETOOTH` E702 |

Кнопки задач на **барі** — `Button::image` у плитці 36 DIP, **без заголовка** і без overlay стрілки ярлика. Tooltip = назва + жести. Рядки Start flyout — сітка з підписами.

## Таскбар

Піни = Windows Quick Launch + `User Pinned\TaskBar` плюс `pinned.json`. Running = коротка accent-риска під іконкою. ПКМ відкриває **окреме** вікно дій / вікон / недавніх.

Статус-кластер справа: гліфи Wi-Fi / BT / Volume / overflow + годинник. Кожен чіп тоглить **своє** winit-вікно.

Зовнішній розмір усіх вікон **заблокований**. Бар = ширина монітора × 48 DIP.

## Типографіка

Порядок: **Inter** (`C:\Windows\Fonts\Inter*.ttf`), інакше **Segoe UI** (`segoeui.ttf`), інакше дефолт egui. Гліфи чіпів: **Segoe Fluent Icons** (`SegoeIcons.ttf`) або **Segoe MDL2** (`segmdl2.ttf`) як окрема family `shell-glyphs`.
