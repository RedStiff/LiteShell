# Windows Update access from LiteShell (spike)

**Контекст:** sole-shell без Explorer Settings host. Системна сторінка (`ms-settings:windowsupdate`) у sole-shell часто не відкривається. Це **дослідження** шляхів власного доступу; обраний шлях (thin page) — у коді.

## Матриця

| Шлях | У sole-shell | Примітка |
|------|--------------|----------|
| `ms-settings:windowsupdate` / `…/windowsupdate` | часто порожньо / не відкривається | залежить від Settings / SystemSettings |
| Класичний Update CPL / `control update` | обмежено / редірект | Win10/11 прибирають класику |
| `UsoClient.exe StartScan` / `StartInteractiveScan` | процес стартує | права; UX системного UI може з’явитись або ні |
| `UsoClient.exe RestartDevice` тощо | так | небезпечно без підтвердження |
| COM `Microsoft.Update.Session` (wuapi) | так з коду | Search / Download / Install; історія через `IUpdateHistory` |
| PowerShell `Get-WindowsUpdate` (PSWindowsUpdate) | опційно | залежить від модуля; не вбудовувати як hard dep |
| Тонка сторінка LiteShell («Оновлення») | **рекомендовано** | статус + «Перевірити оновлення» → UsoClient/wuapi; без клону повного UI |

## Висновок (робимо / не робимо зараз)

**Підтверджено (продукт):** thin page — обраний шлях; повний клон Windows Update UI не плануємо. Служби `wuauserv` / `UsoSvc` **не** замінюємо — лише обгортка API (див. [host-service-replace.md](./host-service-replace.md)).

**Не зараз:** повна сторінка з історією патчів, драйверами, політиками WSUS (AU-політики автооновлень — уже є, v1.2).

**Thin page — у коді** ([`windows_update.rs`](../src/windows_update.rs), вікно «Оновлення Windows» у `ui.rs`). Плаваюче вікно в chrome Display/Personalize (`PopoutId::Update`). Відкривається з рядка «Оновлення Windows» Панелі керування (категорія «Оновлення», `CplAction::OpenWindowsUpdate` → `CplUiRequest::OpenWindowsUpdate`; без `control.exe /name`) і з `ms-settings:windowsupdate*` (`shell_ops::open_special_uri`). Стан — `IAutomaticUpdates2.Results` (остання перевірка / встановлення); «Системні оновлення» → `shell_ops::try_open_system_windows_update` (ланцюг Settings без MessageBox), у sole-shell — підказка в картці. Restart / install немає; контроль автооновлень — v1.2 нижче.

**v1.1 — результат «Перевірити»** (`windows_update::start_scan` → `ScanResult`):

1. `UsoClient StartScan`, далі коротке очікування `SCAN_SETTLE` = 10 с (опитування дати кожні 5 с; виходить раніше, якщо `LastSearchSuccessDate` змінилась → `landed`). **Зміна дати не обов’язкова:** на частині машин вона після StartScan не рухається взагалі (раніше через це «Перевірка…» завжди висіла повні 3 хв).
2. Підрахунок `Microsoft.Update.Session` → `CreateUpdateSearcher().Search("IsInstalled=0 and IsHidden=0")` в окремому потоці: спершу **offline** (локальний кеш, тайм-аут `OFFLINE_TIMEOUT` = 15 с). Результат остаточний, якщо N > 0 або 0 при `landed`. Інакше (0 при незмінній даті, помилка, тайм-аут) — **online** (сам сервіс) з тайм-аутом «що лишилось від `SCAN_BUDGET` = 90 с»; якщо online не встиг, а offline дав N — показується N.
3. Повідомлення під карткою: «Оновлень немає.» / «Знайдено N оновлень. Windows Update встановить їх за своїм розкладом.» / «Перевірку завершено; кількість оновлень не надійшла вчасно.» / «Перевірку запущено; Windows Update завершить її у фоні.»; у картці — рядок «Очікують встановлення: N». Найгірший випадок — ~90 с (+ час самого StartScan); пошук, що не встиг, допрацьовує відʼєднаним потоком і лише пише в лог. Перевірка наживо: `cargo test --release windows_update::tests::live_scan -- --ignored --nocapture`.

**v1.2 — контроль автооновлень** (без автозавантаження / автовстановлення):

- Секція «Автооновлення» під кнопками. Показує **політику** (`HKLM\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU`, читається без admin) і **фактичний рівень** wuapi `IAutomaticUpdates.Settings.NotificationLevel` (1 вимкнено / 2 сповіщати перед завантаженням / 3 завантажує сама / 4 за розкладом).
- Пілюлі `windows_update::AutoMode` (вибір зберігається в `settings.json` → `windows_update_mode`, за замовчуванням `notify_download`):
  | Режим | Значення AU |
  |---|---|
  | «Лише сповіщати» (`notify_download`) | `NoAutoUpdate=0`, `AUOptions=2`, `NoAutoRebootWithLoggedOnUsers=1` |
  | «Вимкнути» (`disabled`) | `NoAutoUpdate=1`, `AUOptions=2`, `NoAutoRebootWithLoggedOnUsers=1` |
  | «Як у Windows» (`windows`) | три значення видаляються (лише явним вибором) |
- Пишуться лише відмінні значення. HKLM без підвищення → `ApplyOutcome::NeedsAdmin`; сторінка пише «потребує прав адміністратора» і показує «Застосувати як адміністратор» → UAC-запуск `liteshell.exe --wu-policy notify|disabled|windows` (хелпер у `main.rs` до single-instance mutex, exit 0 = діє, 1 = помилка, 2 = поганий аргумент). Скасований UAC — окреме повідомлення; тихих невдач немає.
- Старт оболонки: `enforce_on_start` у фоновому потоці. Якщо політика вже така — `AlreadySet`; якщо Windows/хтось її змінив і LiteShell запущено з admin — повертає; без admin — рядок у лозі `start enforce notify not in force — HKLM policy needs administrator`. UAC при старті **не** показується. Режим `windows` при старті нічого не чіпає.
- `wuauserv` / `UsoSvc` не чіпаємо; RestartDevice з цієї сторінки не викликається. Після «Перевірити» сторінка показує **список** pending-оновлень (назва, KB, розмір) з чекбоксами; «Встановити вибрані» → wuapi Download+Install лише позначених (без автоперезавантаження). При `notify`/`disabled` автозавантаження лишається вимкненим політикою.
- Перевірка без admin: `cargo test windows_update::tests::live_hklm -- --ignored --nocapture` (очікувано `NeedsAdmin`, доки політику не застосовано через UAC). Логіку запису покриває `policy_round_trip_in_hkcu` (той самий writer на тимчасовому ключі HKCU).

**Початковий план thin card:**

1. Показати останній відомий стан (з логу / wuapi search result count).
2. Кнопка «Перевірити» → `UsoClient StartScan` **або** фоновий wuapi `CreateUpdateSearcher().Search("IsInstalled=0")`.
3. Опційно «Відкрити системні оновлення» — спроба `ms-settings:windowsupdate`, при невдачі MessageBox з підказкою UsoClient.
4. Ніколи не `RestartDevice` без явного діалогу.

## Ризики

- Admin / elev: install оновлень часто потребує підвищення.
- Corporate WSUS: wuapi все одно працює, але політики обмежують.
- Sole-shell: відсутність Explorer не блокує wuapi/UsoClient (окремі бінарники).

## Пов’язане

- [`cpl.rs`](../src/cpl.rs) — рядок `Microsoft.WindowsUpdate` → `CplAction::OpenWindowsUpdate`.
- [`shell_ops.rs`](../src/shell_ops.rs) — `open_windows_update_page`, маршрут `ms-settings:windowsupdate*`, `try_open_system_windows_update`.
- [`docs/control-surface.md`](./control-surface.md) — модель Unavailable vs classic.
