# Заміна вбудованих хостів / служб аналогами LiteShell (spike)

**Контекст:** sole-shell (`Injekt_to_win32`, 2026-10). Питання: чи можна **буквально** підмінити системні процеси й служби своїми аналогами. Це **дослідження + матриця**, не реалізація stop/inject у цьому кроці.

Режими дій (колонка «Режим»):

| Режим | Зміст |
|-------|--------|
| **заміна UI** | LiteShell малює ту саму роль; системний HWND/процес не потрібен |
| **обгортка API** | системний COM/SCM/бінарник лишається; наш UI викликає його |
| **гасіння host** | HKCU policy / soft-hide / DEMAND_START — без delete бінарника |
| **не чіпати** | потрібен для композиції, вводу, UWP glue, оновлень ОС |

## Матриця

| Площина | Приклади | LiteShell аналог / шлях | Режим | Робити зараз? |
|---------|----------|-------------------------|-------|---------------|
| Shell UI (Winlogon) | `explorer.exe` як shell | `shell_swap` + host.vbs → `liteshell.exe` | **заміна UI** | **вже** (B1) |
| Пуск | `StartMenuExperienceHost` | власний Start + `start_dismiss` | заміна UI + гасіння | **вже** (B1/B5.2) |
| Пошук UI | `SearchHost` / SearchUI | ярлики / Files; не клон Win+S | гасіння UI | **вже** (B5.3); повний search UI — ні |
| Tray XAML | `ShellHost` | власний `Shell_TrayWnd` + NIM (B2) | гасіння (soft-hide) | **вже** (B5.4); kill — ні |
| Системні flyouts | `ShellExperienceHost` | status popouts (Wi‑Fi/BT/Vol) | менше залежності | не гасити сліпо |
| Widgets / Copilot pin | Widgets, Copilot | declutter HKCU + soft-hide | гасіння | **вже** (B5.1/B5.6) |
| Desktop | Progman / WorkerW | `desktop.rs` + `SetShellWindow` | заміна UI | **вже** (B3) |
| Файли | shell Explorer namespace | Files popout + thin `explorer` on-demand | заміна UI (thin) | **вже** (B4) |
| Settings host | `SystemSettings`, `ms-settings:*` | власні popouts / thin cards | заміна UI + **обгортка API** | поступово; **WU = thin page** (підтверджено) |
| Personalize / Display | Settings UWP | вже є Personalization / Display шляхи в desktop/settings | заміна UI / wrap | polish у C; не SystemSettings clone |
| Print Screen | Explorer (PrtSc / Win+PrtSc / Win+Shift+S) | `src/screenshot.rs` через `WH_KEYBOARD_LL` | заміна UI / wrap | **у коді**: PrtSc → **власний оверлей: прямокутник / вікно / екран / усі екрани** (`src/snip_overlay.rs`; лише якщо оверлей не створився — `ms-screenclip:` → alias `SnippingTool.exe` → повний екран, лог); Win+Shift+S → увесь virtual screen у буфер (класичний PrtSc); Alt+PrtSc → вікно на передньому плані; Win+PrtSc → увесь екран у буфер + PNG у `FOLDERID_Screenshots` |
| Windows Update UI | Settings Update page | thin «Оновлення» → UsoClient / wuapi | **обгортка API** + thin UI | **у коді** (`src/windows_update.rs`) — [windows-update-access.md](./windows-update-access.md) |
| Update engine | `wuauserv`, `UsoSvc`, `UsoClient.exe` | не замінювати службу; wrap | **обгортка API** | служби **не чіпати** |
| Search indexer | `WSearch` | opt-in DEMAND_START (`slim_search_indexer`) | гасіння (опційно) | уже код; default off |
| Print / Audio / … | Spooler, AudioSrv | системні | **не чіпати** / wrap через існуючі API | ні |
| Композиція | `dwm.exe` | — | **не чіпати** | never |
| Session glue | `sihost`, `taskhostw` | — | **не чіпати** | never |
| Ввід | `ctfmon`, `TextInputHost` | — | **не чіпати** | never |
| UWP glue | `RuntimeBroker`, `ApplicationFrameHost` | RAM через не-запуск зайвих UWP | **не чіпати** (масовий kill) | never |
| Immersive apps | Calculator тощо через AFH | без immersive shell — часткові блокери | document; не fake shell | не зараз |
| Store / SystemApps бінарники | rename/delete hosts | оновлення Windows відновлюють | **не чіпати** | never (рішення B) |

## Висновок (робимо / не робимо зараз)

**Так — модель «аналог замість host» уже працює** для shell UI: Winlogon Shell, desktop, tray, Start, Files, declutter важких хостів. Це заміна **ролі процесу користувача**, не SCM-служб ядра.

**Так — наступні кандидати (UI/API, не kill служб):**

1. **Thin Windows Update** — власна картка; engine лишається UsoClient/wuapi.
2. **Інші Settings-дірки sole-shell** (`ms-settings:` порожні) — thin pages / classic CPL, той самий патерн що WU.
3. **DWM caption/border** з процесу LiteShell — колір чужих вікон без DLL-inject ([win32-chrome-themability.md](./win32-chrome-themability.md)).

**Ні зараз:**

- Підміна `wuauserv` / `UsoSvc` / Spooler / Audio власними сервісами.
- Масовий DLL-inject / WH_* у всі процеси «під стиль».
- Delete/rename `SystemApps` хостів.
- Kill `dwm` / `sihost` / IME / масовий `RuntimeBroker`.

## Як «буквально замінити»

| Рівень | Механізм | Приклад у LiteShell |
|--------|----------|---------------------|
| Winlogon Shell | `HKCU\...\Winlogon\Shell` → host → наш exe | B1 |
| Роль HWND | створити той самий клас / `SetShellWindow` / NIM host | B2–B3 |
| Не запускати host | HKCU policies + soft-hide | B5 |
| Служба SCM | stop + `DEMAND_START` (рідко, opt-in) | лише WSearch |
| API без UI ОС | COM / CLI системного engine | WU thin (у коді) |

**Правило:** спочатку **заміна UI або обгортка API**; **гасіння host** лише коли роль покрита; **служби** — майже завжди wrap, не replace.

## Наступні Settings-дірки

Інвентар 2026-10-15 (sole-shell, 26200). Маршрут: `shell_ops::open_special_uri` → свої сторінки
(`display`, `personalization*`, `windowsupdate*`) → інакше `try_open_settings_uri` → `classic_fallback`
→ інфо-діалог «не вдалося відкрити». У sole-shell пакетна активація не відповідає, тож сторінка
без LiteShell-сторінки і без `classic_fallback` = **мертва** (діалог).

Уже покрито: Display / Personalize / Update (свої вікна), `about` → msinfo32, `sound` → mmsys,
`bluetooth` → «Пристрої Bluetooth» (thin explorer) + «Додати пристрій» → `DevicePairingWizard.exe`,
`network-wifi` → ncpa, `regionlanguage` → intl, `powersleep` → powercfg, `appsfeatures` → appwiz,
Settings home → класична Панель керування (thin explorer), CPL-хаб — лише робочі рядки.

Мертві `ms-settings:`, на які веде **сам LiteShell** (за ранжиром):

| # | Сторінка | Звідки | Режим | Чому |
|---|----------|--------|-------|------|
| 1 | `bluetooth` | BT popout «Пристрої Bluetooth» (`BarCmd::OpenBtSettings`) | **thin — закрито** | Live 2026-10-15 (sole-shell, 26200): `rundll32 …Control_RunDLL bthprops.cpl` і `control /name Microsoft.DevicesAndPrinters` → `SystemSettings` (мертво). Працюють: thin `explorer.exe shell:::{28803F59-3A75-4058-995F-4EE5503B023C}` («Пристрої Bluetooth»), «Пристрої та принтери» `{A8A91A66-…}`, `DevicePairingWizard.exe`, `fsquirt.exe`. `classic_fallback`: `bluetooth` / `connecteddevices` / `devices` → «Пристрої Bluetooth»; у popout кнопка «Додати пристрій» (`BarCmd::OpenBtPairing` → `DevicePairingWizard.exe`) |
| 2 | `notifications` | календар/центр сповіщень (колишній `BarCmd::OpenNotificationSettings`) | **skip** — кнопку прибрано, у popout рядок-підказка | Класичного відповідника немає; per-app тумблери — HKCU `Notifications\Settings`, але без toast-хоста sole-shell сенс малий. Краще не показувати мертве посилання |
| 3 | `quiethours` | «Зосередження» (колишній `BarCmd::OpenFocusAssist`) | **skip** — кнопку прибрано, у popout рядок-підказка | Focus/DND — WNF-стан без публічного API; fake UI не робимо |

Не мертві для користувача LiteShell (у UI немає входу): Accounts (`netplwiz` / `control userpasswords2` —
можна додати рядком CPL-хабу, якщо попросять), Privacy, Apps → default apps. Порядок наступного кроку:
(1) live-перевірка BT-класики — зроблено (#1), (2) посилання 2–3 прибрано, у popout рядки-підказки.

**Print Screen тепер належить LiteShell, не Explorer** (заміна UI / wrap): без Explorer-оболонки PrtSc
нічого не робив. Хук ковтає PrtSc (і Win+Shift+S), захоплення — на окремому потоці після закриття
flyout-ів (бар лишається). Ключ `PrintScreenKeyForSnippingEnabled` не враховується. Розкладка
(побажання користувача, 2026-10-15): **PrtSc = фрагмент**, **Win+Shift+S = увесь екран у буфер**
(як класичний PrtSc; Ctrl+PrtSc — те саме), Alt+PrtSc = вікно, Win+PrtSc = екран + PNG. Лог: `screenshot:`.

**PrtSc — знімок малює LiteShell (заміна), не Snipping Tool** (переписано 2026-10-22). Екран
«заморожується» (знімок віртуального екрана до показу оверлею) і затемнюється; угорі монітора з курсором —
панель режимів (як у Snipping Tool), режим запам'ятовується до наступного PrtSc:
- **Прямокутник** — лінії-орієнтири за курсором, тягнеш рамку, біля неї живий розмір `W × H`;
- **Довільна форма** — обводиш фрагмент (контур білим, усередині світліше); знімок — його рамка, зовні
  контуру прозоро в PNG і білим у буфері (`snip_image::mask_outline`, рядок за рядком);
- **Вікно** — вікно під курсором світлішає з рамкою кольору акценту та розміром (видимі, не згорнуті,
  не cloaked, не click-through вікна; DWM-межі; стіл → монітор), клік знімає;
- **Екран** — монітор під курсором; **Усі екрани** — увесь virtual screen (клік або Enter).

Tab / Shift+Tab або 1–5 — режим, Enter — зняти підсвічене, Esc / права кнопка / ✕ — скасувати. Фокус
оверлей бере через `hotkey::unlock_foreground`; якщо Windows відмовила — Esc, Tab, 1–4, Enter
опитуються таймером. Малювання — GDI у back-буфер з кліпом за регіоном оновлення (рух курсора не
перемальовує весь екран). Результат → `CF_BITMAP` у буфер; з `screenshot_save` (типово так) — ще PNG у
`FOLDERID_Screenshots`, як робить Snipping Tool; з `screenshot_notify` — банер LiteShell «Знімок екрана»
(розмір, ім'я файлу; «Не турбувати» глушить). **Клік по банеру — редактор знімка**
(`liteshell.exe --snip-edit <png>`, `snip_editor.rs`, окремий процес, як Files: 4K-знімок і його текстура
не живуть у шелі): перо, маркер (напівпрозорий, утричі ширший), стрілка; 6 кольорів, 3 товщини;
Ctrl+Z / Ctrl+Y, «Очистити», Ctrl+C — у буфер, Ctrl+S — зберегти (поверх PNG у «Знімках екрана»; знімок,
який не зберігався, — туди ж під новим іменем); закриття з незбереженим питає. Штрихи зберігаються в
пікселях знімка, egui малює їх на екрані, при збереженні вони розтеризуються (покриття від відстані до
сегмента — гладкі краї). Знімок без `screenshot_save` для редактора лежить у `%TEMP%\LiteShell\snips`
(старші за добу стираються). Обидва прапорці — Personalize →
«Панель» → «Знімки екрана». Alt+PrtSc, Win+Shift+S / Ctrl+PrtSc теж зберігають PNG за `screenshot_save`;
Win+PrtSc — завжди. `ms-screenclip:` / SnippingTool — лише якщо оверлей не вдалося створити. Лог:
`screenshot: region WxH at (x,y) → clipboard` / `snip saved …` / `region snip cancelled`.

**Список тостів у календарі залежить від доступу `UserNotificationListener`.** Розпакований exe
часто отримує `Denied` — тоді замість списку рядок-підказка (Win+N). Якщо доступ є, «Очистити все»
спершу пробує `ClearNotifications`, при помилці — `RemoveNotification` по кожному id; після
× / Clear список перечитується одразу. Якщо Windows відмовляє у видаленні (`RemoveOutcome::Denied`),
× і «Очистити все» неактивні з поясненням до наступного відкриття popout. Лог: `notifications:`
(`cleared`, `clear fallback removed N/M`, `clear denied`, `after … list=N`).

## Пов’язане

- Інвентар B + never-kill: [liteshell-plan.md](./liteshell-plan.md) (секція B / B5)
- Baseline / panic: [shell-replace-b0.md](./shell-replace-b0.md), [shell-replace-b1.md](./shell-replace-b1.md)
- Код: `src/slim_hosts.rs`, `src/shell_swap.rs`
- WU thin: [windows-update-access.md](./windows-update-access.md)
- Chrome theming: [win32-chrome-themability.md](./win32-chrome-themability.md)
