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

**Не зараз:** повна сторінка з історією патчів, драйверами, політиками WSUS.

**Thin page — у коді** ([`windows_update.rs`](../src/windows_update.rs), вікно «Оновлення Windows» у `ui.rs`). Плаваюче вікно в chrome Display/Personalize (`PopoutId::Update`). Відкривається з рядка «Оновлення Windows» Панелі керування (категорія «Оновлення», `CplAction::OpenWindowsUpdate` → `CplUiRequest::OpenWindowsUpdate`; без `control.exe /name`) і з `ms-settings:windowsupdate*` (`shell_ops::open_special_uri`). Стан — `IAutomaticUpdates2.Results` (остання перевірка / встановлення); «Перевірити оновлення» → `UsoClient StartScan` + опитування дати пошуку до 3 хв; «Системні оновлення» → `shell_ops::try_open_system_windows_update` (ланцюг Settings без MessageBox), у sole-shell — підказка в картці. Restart / install у v1 немає.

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
