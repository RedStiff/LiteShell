# Вигляд інтерфейсу LiteShell

Канон тем **macOS (Studio Display / Sequoia Dock + menu bar)** і **Chrome OS / Chrome OS Flex (ash shelf)**. Кольори — [`src/chrome.rs`](../src/chrome.rs). Мова рядків — [`src/loc.rs`](../src/loc.rs).

Джерела: знімки Chrome OS Flex (полиця + launcher), Chromium `ash/shelf` (hotseat центрується на **дисплеї**), Apple Human Interface — [Dock](https://support.apple.com/guide/mac-help/change-dock-settings-mchlp1119/mac) і [menu bar](https://support.apple.com/guide/mac-help/whats-in-the-menu-bar-mchlp1446/mac).

## Робочий стіл Chrome OS Flex (знімки)

Полиця — **темна** тонка смуга на всю ширину низу екрана (не світлий Material «paper»). Три незалежні зони:

1. **Launcher** — білий скруглений квадрат зліва. Flyout — велика темна картка з пошуком зверху і **сіткою** іконок 5×N з підписами; drag іконки на іконку → папка (`launcher_folders.json`).
2. **Hotseat** — піни й відкриті програми **по центру всього екрана**, однією групою. Не ліворуч після launcher. Іконки без підписів на полиці. Якщо група не вміщається між launcher і status — тоді центрувати в проміжку, що лишився. Reorder пінів — ghost під курсором; drop `.lnk`/`.exe` з desktop закріплює.
3. **Status** — справа впритул до краю (`STATUS_EDGE_PAD_DIP` 0–2): мережа / звук / мова / годинник / шеврон overflow (власний popout LiteShell).

Акцент Google Blue лише на індикаторі активного вікна, не на всій полиці.

## Робочий стіл macOS

Дві смуги, не Windows-таскбар:

| Поверхня | Де | Вміст |
|---|---|---|
| **Menu bar** | верх екрана, на всю ширину, ~24 pt | зліва меню програми; **справа** статус (Control Center, Wi-Fi, звук) і годинник |
| **Dock** | низ (або бік), **не** на всю ширину | плаваюча напівпрозора капсула **по центру**; Finder зліва в капсулі, далі програми; running = маленька крапка **під** іконкою |

LiteShell має один бар **на всю ширину**: launcher зліва, програми по центру смуги, статус справа. Launcher — білий скруглений квадрат. Закріплення: `pinned.json` (додати/зняти з ПКМ, порядок — перетягування).

## Заборони

- Усі іконки в один бік (лівий ряд Windows).
- Текст «Пуск» / «Start» на launcher.
- Підписи pinned на барі.
- Світла «паперова» полиця для Chrome OS.
- Windows-синій акцент у Studio.
- Stretch Dock на всю ширину як таскбар.

## Матриця LiteShell

| | `chromeos` | `studio` |
|---|---|---|
| Фон бару | темна полиця `#202124`, full-bleed | підкладка graphite; **капсула Dock** лише під launcher+іконки, по центру |
| Launcher | коло + 9 крапок, **лівий край екрана** | квадрат, **лівий край капсули Dock** |
| Програми | центр **монітора** | всередині капсули, одразу після launcher |
| Статус | права капсула на полиці | **правий край екрана** (як menu bar), не всередині Dock |
| Running | легке виділення / акцент | крапка під іконкою |
| Годинник | у status; дата `dd.MM.yyyy` | те саме справа |

Вертикальний бар: launcher на старті смуги, status на кінці, іконки по центру довгої осі.

## Overflow і годинник

Шеврон `E712`. Завжди **LiteShell** overflow popout (сітка NotifyIcon / fallback running). Нативний XAML island Win11 часто порожній і краде фокус.
