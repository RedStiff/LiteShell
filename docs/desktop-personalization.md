# Desktop personalization — Windows vs LiteShell

Контракт sole-shell столу без Settings/`ms-settings:` (у sole-shell immersive Personalization мертвий — див. [desktop-shell-verbs.md](./desktop-shell-verbs.md#settings-launchers)). Мета черги **H**: власне вікно/меню ближче до Win11 Personalization + DefView View.

Джерела (Microsoft Learn / Support):

- [`SystemParametersInfoW`](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-systemparametersinfow) — `SPI_GET/SETDESKWALLPAPER`, `SPI_GET/SETICONMETRICS`
- [`ICONMETRICSW`](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-iconmetricsw) — spacing + `LOGFONT` підписів
- [`DESKTOP_WALLPAPER_POSITION`](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/ne-shobjidl_core-desktop_wallpaper_position) / `IDesktopWallpaper` — Fill / Fit / Stretch / Tile / Center / Span
- [Customize the Desktop Icons](https://support.microsoft.com/windows/experience/personalization/customize-the-desktop-icons-in-windows) — View Large/Medium/Small, Ctrl+wheel, Themes → Desktop icon settings
- Shell Bags: `HKCU\Software\Microsoft\Windows\Shell\Bags\1\Desktop\IconSize` (типово 32 / 48 / 96)
- `HKCU\Control Panel\Desktop` — `Wallpaper`, `WallpaperStyle`, `TileWallpaper`; `WindowMetrics` — `IconSpacing` / `IconVerticalSpacing` / `IconFont`

## Матриця: є / немає

| Фіча Windows | API / UI | LiteShell зараз | Черга |
|---|---|---|---|
| Шпалери — шлях | `SPI_GETDESKWALLPAPER` | Читає + blit | є |
| Шпалери — позиція | `WallpaperStyle` / `TileWallpaper` | Fill / Fit / Stretch / Tile / Center на кожен монітор, Span на весь віртуальний екран | є (H2) |
| Шпалери — вибір файлу | Settings / `SPI_SETDESKWALLPAPER` | Popout «Персоналізація» → «Огляд…» → picker у вікні (JPG / PNG / BMP, мініатюри) | є (H2, H4, M3) |
| Solid color | Settings / `COLOR_BACKGROUND` | «Суцільний колір»: 12 зразків + «Інший колір…» (`ChooseColor`); той самий колір — смуги навколо Fit / Center | є (H2, H4) |
| Slideshow / recent / WebP | Settings | Немає | later |
| Per-monitor різні шпалери | `IDesktopWallpaper` | Одна картинка на всі | later |
| Розмір іконок Small/Medium/Large | View меню; Bags `IconSize` 32/48/96 | ПКМ → «Вигляд» 32/48/96 (пресети) + будь-який розмір 16…256 px, `icon_size` у `desktop-layout.json` | є (H1, H4) |
| Ctrl+wheel resize | DefView | ±4 px на поділку колеса, 16…256 px | є (H4) |
| Відстань між іконками | `ICONMETRICS` / WindowMetrics | Клітинка = іконка + системний проміжок, не менше ніж треба підпису; свій проміжок 28…120 px у popout | є (H1, H4) |
| Шрифт / розмір підпису | `ICONMETRICS.lfFont` | `lfFont` + `DrawTextW` по ширині клітинки, «…» | є (H1) |
| Wrap підпису в 2 рядки | `iTitleWrap` | 2 рядки, якщо `iTitleWrap` ≠ 0, інакше 1 | є (H1) |
| Тінь / контраст підпису | DrawThemeTextEx / shadow | Білий текст із темним контуром + тінню (GDI, без теми) | є (H1) |
| View → Show desktop icons | DefView | View → Show desktop icons; layout JSON | є (J2) |
| Sort by size / type / date | DefView | Sort by Name/Size/Type/Date (разово) | є (J2) |
| Auto arrange / Align to grid | DefView | Є (ПКМ) | є |
| Desktop icon settings (які namespace-іконки) | Themes CPL | Чекбокси Цей ПК / Кошик / Файли користувача / Мережа в popout | є (H4) |
| Themes (.theme) | Themes | Немає | later / skip |
| Accent color для виділення іконок | DWM / Settings Colors | Chrome-синій `#8ab4f8` або акцент Windows (`DwmGetColorizationColor`) | є (H4) |
| Personalize entry | `ms-settings:personalization` | ПКМ столу / `ms-settings:personalization*` → popout LiteShell | є (H4) |
| Власне вікно «Персоналізація» | — | egui popout у стилі chrome (`ui.rs`, `PopoutId::Personalize`); `src/personalization.rs` — лише зберігання й системні діалоги | є (H4) |
| Rename іконки | DefView edit на іконці | Діалог LiteShell (F2 / ПКМ) — вибір користувача; in-place поле з L1 прибрано | є (M4, діалог) |
| Overlay стрілки ярлика | shell | Залежить від `SHGetFileInfo` | check |
| Public Desktop merge | shell | Немає | later |

## Рекомендована черга H

1. **H1 — View / metrics** — Small/Medium/Large (+ Ctrl+wheel), `CELL` від spacing, підписи з `ICONMETRICS.lfFont` + wrap + тінь; зберегти в `desktop-layout.json` / Bags-сумісний `IconSize`.
2. **H2 — LiteShell Personalization window** — як F2 Display: шпалери (browse + recent), режим позиції (`DESKTOP_WALLPAPER_POSITION` / reg + `SPI_SETDESKWALLPAPER`), solid color; ПКМ «Персоналізація» і `open_personalization_settings` → це вікно (classic CLSID лишити fallback).
3. **H3 — Icons & color** — чекбокси namespace-іконок (This PC / Recycle / UserFiles / Network), accent для selection з системи якщо доступний. → увійшло в **H4**.
4. **H4 — Chrome popout + гнучка кастомізація** — «Персоналізація» як egui popout у токенах `chrome.rs` замість Win32-вікна; довільний розмір іконок (Ctrl+колесо ±4 px, повзунок 16…256), проміжок, namespace-іконки, колір виділення.

## H1 — зроблено

Код 2026-10-11 (`src/desktop.rs`), наживо в sole-shell ще не перевірено — smoke у [liteshell-plan.md](./liteshell-plan.md).

- **Розміри**: 32 / 48 / 96 px. ПКМ на порожньому місці → «Вигляд» (radio на поточному) або Ctrl+колесо. Зберігається як `icon_size` у `desktop-layout.json` — ті самі числа, що Bags `IconSize`, але реєстр Bags **не** читається й не пишеться. Розміри в сирих пікселях, без масштабу DPI (як і раніше `ICON_PX`).
- **Клітинка**: `іконка + (iHorzSpacing − SM_CXICON)` × `іконка + (iVertSpacing − SM_CYICON)`; проміжок обмежено 28…120 px, висота не менша, ніж треба рядкам підпису. Типово (75 px spacing): 75 / 91 / 139 px завширшки.
- **Зміна розміру**: кеш іконок скидається, кожна іконка лишається у своїй `(col, row)`; клітинки, яких у новій сітці вже немає, зсуваються на найближчу вільну. Вільно розставлені іконки при цьому стають на сітку. З «Автоупорядкуванням» — просто перепаковка.
- **Підпис**: шрифт `ICONMETRICS.lfFont`, по центру, `DT_WORDBREAK | DT_EDITCONTROL | DT_END_ELLIPSIS`; шрифт і spacing перечитуються на `WM_SETTINGCHANGE`. Файли без розширення, теки — з повною назвою.
- **Не зроблено**: «Show desktop icons», прибирання shell-пункту «Вигляд», якщо shell-меню колись його принесе. Довільні розміри й 256 px — див. [H4](#h4--зроблено).
- **Змінено в H4**: розмір більше не округлюється до 32 / 48 / 96, Ctrl+колесо йде по 4 px.

## H2 — зроблено

> Win32-вікно з цього розділу в H4 замінено на chrome popout (без OK / Скасувати / Застосувати). Зберігання, малювання й оновлення нижче чинні без змін.

Код 2026-10-11 (`src/personalization.rs`, `src/desktop.rs`), наживо в sole-shell ще не перевірено — smoke у [liteshell-plan.md](./liteshell-plan.md).

- **Вікно**: власний потік і цикл повідомлень, один екземпляр (повторний виклик піднімає наявне). «Фон» (Зображення / Суцільний колір), шлях + «Огляд…» (`GetOpenFileNameW`), «Розташування», «Колір фону» (зразок + `ChooseColorW`), OK / Скасувати / Застосувати. «Скасувати» не відкочує вже застосоване.
- **Де зберігається**: лише системні місця, власного файлу немає — `SPI_SETDESKWALLPAPER` (порожній шлях = суцільний колір), `HKCU\Control Panel\Desktop` `WallpaperStyle` / `TileWallpaper` (10 / 6 / 2 / 0+Tile / 0 / 22), `SetSysColors(COLOR_BACKGROUND)` + `HKCU\Control Panel\Colors\Background`. Після повернення Explorer бачить те саме. `IDesktopWallpaper` не використовується.
- **Малювання**: `personalization::placement` рахує джерело / призначення для кожного монітора; Fill обрізає по центру, Fit і Center лишають смуги кольору фону, Tile повторює від лівого верхнього кута монітора, Span — Fill на весь віртуальний екран. Масштабування `HALFTONE`. Без шпалер увесь стіл — `COLOR_BACKGROUND` (раніше фіксований `#182020`).
- **Оновлення**: «Застосувати» кличе `desktop::wallpaper_changed()` (перечитує картинку навіть із тим самим шляхом, піднімає `WALLPAPER_GEN`); зміни ззовні (реєстр, інша програма) підхоплює звичайний sync.
- **Запуск**: `shell_ops::open_personalization_settings` і `ms-settings:personalization` / `personalization-background` → це вікно; класична сторінка більше не відкривається (інші `ms-settings:` сторінки — старим ланцюгом).
- **Не зроблено**: WebP (потрібна ще одна залежність `image`), slideshow, список недавніх, окремі шпалери на монітор, памʼять останньої картинки після «Суцільного кольору» між відкриттями вікна, попередній перегляд.

## H4 — зроблено

Код 2026-10-11 (`src/desktop.rs`, `src/ui.rs`, `src/personalization.rs`), `cargo check` + юніт-тести; наживо в sole-shell ще не перевірено — smoke у [liteshell-plan.md](./liteshell-plan.md).

### Довільний розмір іконок

- **Діапазон**: `icon_size` 16…256 px, будь-яке ціле; у `desktop-layout.json` зберігається як є (старі 32 / 48 / 96 читаються без змін, 0 / відсутнє = 48).
- **Ctrl+колесо**: ±4 px на поділку, залишок дельти накопичується (тачпад). Зупиняється на 16 і 256.
- **«Вигляд»**: Дрібні / Звичайні / Великі лишились як швидкі пресети; коли розмір не збігається з жодним, знизу зʼявляється неактивний позначений рядок «Власний (N px)».
- **Згладжування**: запити розміру (`desktop::request_icon_size`) збираються на потоці столу — перший застосовується одразу, наступні не частіше ніж раз на 60 мс, з останнім значенням. Кеш іконок, сітка й `desktop-layout.json` перебудовуються раз на такий крок, а не на кожну поділку.

### Popout «Персоналізація»

- **Вигляд**: chrome-панель (`PopoutId::Personalize`): `#202124` / `#3c4043`, акцент `#8ab4f8`. **I1:** `PopoutAnchor::Free` — окреме вікно по центру work area, **не** прилипає до бару; заголовок можна тягнути. **M1 / M2:** верхня смуга 48 DIP на всю ширину вікна — справжній заголовок (`WM_NCHITTEST` → `HTCAPTION`), тягне вікно будь-де, крім зони «✕» праворуч; краї й кути змінюють розмір (440×360…1400×1600 DIP, типово 540×820), він зберігається в `%LOCALAPPDATA%\LiteShell\popouts.json` (`personalize_size`) і переживає рестарт і перезавантаження.
- **Сторінки (K3)**: pills «Персоналізація» (розділи нижче) / «Панель» — параметри бару, що раніше були в меню ПКМ бару: положення, автоприховування, дисплеї, об'єднання кнопок, елементи панелі, годинник, системні прапорці. Пишуться в налаштування LiteShell через `BarCmd::SetEdge` / `ReplaceSettings`. ПКМ бару → «Параметри панелі…» відкриває вікно одразу на «Панель»; ПКМ столу — на «Персоналізація».
- **Закриття**: «✕» або Esc (у picker-і шпалер Esc повертає до сторінок). Втрата фокусу **не** закриває (діалог кольору).
- **Запуск**: ПКМ столу → «Персоналізація», `shell_ops::open_personalization_settings`, будь-який `ms-settings:personalization*`. `personalization::open()` шле `UserEvent::OpenPersonalize` в egui-цикл через `EventLoopProxy`; окремого Win32-вікна й потоку більше немає. Лог: `shell_ops: personalization via LiteShell popout`, `ui personalize popout`.
- **Усе застосовується одразу** — кнопок OK / Застосувати немає, відкату теж.

| Розділ | Що | Куди пишеться |
|---|---|---|
| Фон | Зображення / Суцільний колір; «Огляд…» (picker у вікні, M3); розташування Заповнення / За розміром / Розтягнути / Плитка / По центру / Розширення | `SPI_SETDESKWALLPAPER`, `WallpaperStyle` / `TileWallpaper` |
| Колір фону | 12 зразків + «Інший колір…» (`ChooseColorW`) | `SetSysColors(COLOR_BACKGROUND)` + `Control Panel\Colors\Background` |
| Значки робочого столу | повзунок розміру 16…256 + пресети; проміжок «Як у системі» або 28…120 px; Цей ПК / Кошик / Файли користувача / Мережа | `desktop-layout.json`: `icon_size`, `icon_gap` (0 = системний), `show_this_pc`, `show_recycle_bin`, `show_user_files`, `show_network` |
| Колір виділення | Chrome (`#8ab4f8`) / Акцент Windows | `desktop-layout.json`: `system_accent` |

- **Потоки**: застосування фону (`personalization::apply_settings`) і системний діалог кольору йдуть у робочих потоках — `SPI_SETDESKWALLPAPER` / `SetSysColors` розсилають broadcast, а модальний діалог зупинив би бар. Результат повертається як `UserEvent` (`BackgroundColorPicked`, `PersonalizeApplied`). Мініатюри picker-а шпалер декодуються у фонових потоках і приходять як `WallpaperThumb`.
- **Остання картинка** памʼятається, доки працює LiteShell: «Суцільний колір» → «Зображення» повертає її без «Огляд…». Після рестарту в режимі суцільного кольору шлях треба вибрати знову.
- **Namespace-іконки**: типово Цей ПК + Кошик (як раніше). «Файли користувача» (`shell:UsersFilesFolder`, підпис — імʼя користувача) відкриває `%USERPROFILE%`; «Мережа» — `shell:NetworkPlacesFolder`. Вимкнена іконка зникає разом зі збереженою позицією; увімкнена стає в першу вільну клітинку.
- **Виділення**: рамка 1 px + напівпрозора заливка кольором акценту — для вибраних клітинок і для гумки. Акцент Windows читається під час малювання; якщо DWM його не дає — chrome-синій.
- **Проміжок**: свій проміжок замінює і горизонтальний, і вертикальний системний; висота клітинки однаково не менша, ніж треба підпису.
- **Не зроблено**: попередній перегляд шпалер у панелі, WebP, slideshow, окремі шпалери на монітор, «Show desktop icons», власний колір виділення (лише два варіанти), перевірка наживо, чи `shell:NetworkPlacesFolder` відкривається в sole-shell.
- **Display (I2):** floating chrome `PopoutId::Display` (`PopoutAnchor::Free`); логіка режимів / 15 с confirm у `display_settings.rs` без Win32 UI. Орієнтація + info масштабу.

### Picker шпалер (M3)

«Огляд…» відкриває вибір у самому вікні Personalize (заголовок «Вибір шпалер») — класичного `GetOpenFileNameW` більше немає.

- **Місця** (pills): Зображення / Робочий стіл / Завантаження (Known Folders), «Шпалери Windows» (`%SystemRoot%\Web`), фіксовані диски. Старт — тека поточної картинки, інакше «Зображення».
- **Навігація**: «↑», breadcrumbs, теки рядками; у списку лише теки та JPG / JPEG / PNG / BMP.
- **Картки**: мініатюра (обрізана під рамку) + імʼя файлу; до 240 мініатюр на теку, 3 фонові потоки, перехід в іншу теку зупиняє попередні. Файл, який не декодується, лишається карткою без мініатюри.
- **Вибір**: клік — позначити (імʼя внизу), подвійний клік / «Вибрати» / Enter — застосувати й повернутись до сторінок; «Скасувати» / Esc — назад без змін.
- **Не зроблено**: рядок шляху, мережеві й знімні диски в місцях, WebP, вибір кольору в chrome (лишився `ChooseColorW`).

## X1 — відеошпалери (2026-11-26)

Код: `src/video_wallpaper.rs`, гілки в `src/desktop.rs` (`paint_video_overlay`) і `src/ui.rs` (Personalize → «Фон» → «Відео»). Перевірено наживо на основному ПК (Arc B580 + iGPU, сеанс RDP).

- **Вибір**: третя кнопка «Відео» поруч із «Зображення» / «Суцільний колір»; «Огляд…» відкриває той самий picker у режимі відео (MP4 / M4V / MOV / WMV / AVI / MKV, мініатюра — перший кадр через Media Foundation). Зберігається в `%LOCALAPPDATA%\LiteShell\video-wallpaper.json` (`path`, `pause_on_battery` = true, `pause_in_remote` = false). Картинка / колір у Windows не змінюються: це запасний фон (до першого кадру, коли відео не грає, після повернення Explorer).
- **Відтворення — тільки GPU**: Media Foundation декодує апаратно (DXVA) у NV12-текстури → D3D11 video processor масштабує в composition swap chain (Fill на кожен монітор, окремий stream на монітор) → DirectComposition показує його поверх GDI-вмісту вікна столу. Кадри на CPU не копіюються. Без звуку, по колу (seek на 0, годинник іде далі без стрибка).
- **Іконки над відео**: поки відео показане, `paint` малює змінену частину шару іконок двічі — на чорному (`back`) і на білому (`wall`, обидва тепер DIB-секції); з пари виходить premultiplied alpha, і цей шматок вантажиться в DComp-поверхню над відео. Тільки при змінах (hover, перетягування, віджет щосекунди), не на кожен кадр.
- **Пауза**: кожні 0,5 с — якщо всі монітори закриті розгорнутими / повноекранними вікнами, сеанс заблоковано, (опційно) живлення від батареї / енергозбереження або RDP — тримається останній кадр, декодування й Present немає. Пауза довша за 15 с — декодер (його пул кадрів) звільняється; при поверненні відкривається знову, seek до наступного кадру й декодування без показу до нього — рух продовжується без стрибка.
- **Ціна (1920×1200 H.264 24 fps на 2560×1440, iGPU)**: CPU під час відтворення ≈ 2–4 % одного ядра (GDI-варіант з копіюванням кадрів був ≈ 55 %); на паузі 0. Пам'ять понад «без відео»: ≈ +200 МБ private під час відтворення (майже все — пул апаратного декодера Intel), ≈ +80 МБ на довгій паузі (D3D-пристрій, swap chain, поверхня іконок). Програмний декодер MF гірший: ≈ +200 МБ і ≈ 55 % ядра.
- **Файли для шпалер**: краще кодувати з `ref=1:bframes=0` і тегами BT.709 (менший пул декодера, ≈ −24 МБ; правильні кольори). Без тегів HD вважається BT.709.
- **Збої GPU**: помилка декодера / Present (TDR, оновлення драйвера) — до 3 перезапусків через 3 с, далі лишається картинка.
- **Не зроблено**: Fit / Center / Tile для відео (завжди Fill; Span — коли моніторів більше, ніж stream-ів процесора), звук, плейлист, вибір GPU (береться адаптер за замовчуванням), повне звільнення пристрою на довгій паузі.

## I — floating + pin (2026-10-11)

Див. [explorer-chromeos-gap.md](./explorer-chromeos-gap.md) і чергу I у плані: Free Personalize/Display; drag іконки столу → pin на барі; «Закріпити» у ПКМ столу та в теках Start.

Інсталер (**G2**) — **відкладено**.
