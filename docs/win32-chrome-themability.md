# Win32 chrome themability (spike)

**Гілка / контекст:** `Injekt_to_win32` (2026-10). Мета — підігнати чужі вікна під стиль/колір LiteShell. Це **дослідження**, не реалізація масового inject.

## Матриця підходів

| Підхід | Що дає | Ризик / sole-shell |
|--------|--------|-------------------|
| `DwmSetWindowAttribute` (`DWMWA_CAPTION_COLOR`, `BORDER_COLOR`, …) з процесу LiteShell | колір шапки/рамки класичних Win32 вікон | UIPI блокує elevated HWND; UWP/WinUI часто ігнорують; у коді як `window_accent` / `classic_chrome` |
| `DWMWA_USE_IMMERSIVE_DARK_MODE` + `SetWindowTheme` | обмежений dark chrome | не ChromeOS-рамка; per-HWND |
| WH_CALLWNDPROC / CBT + DLL у чужі процеси | глибокий контроль NC-paint | AV/EDR, нестабільність, Store apps, admin UIPI, підпис коду |
| Subclass NC у target (після inject) | кастомний non-client | масштабувати на всі exe важко; конфлікт з DWM |
| Overlay / DWM thumbnails поверх чужих вікон | візуальна ілюзія | не справжній hit-test chrome; дорогий CPU/GPU |
| Власний «замінювач» вікон (перехоплення create) | повний контроль | по суті інший продукт; ламає очікування додатків |

## Висновок (робимо / не робимо зараз)

**Вже на цьому tip:** безпечний шлях — `window_accent` / `classic_chrome` (DWM caption/border з UI LiteShell, налаштування «Кольорова рамка вікон» / «Шапки класичних панелей», skip elevated і власних HWND). Повторно з `1` **не** портувати.

**Робити далі:** polish + smoke (re-apply на create/foreground, UIPI-skip, вигляд CPL-шапок у sole-shell).

**Не робити в цьому етапі:** масовий DLL-inject / WH_* у всі процеси. Гілка `Injekt_to_win32` може тримати прототип API, але прод-шел без sandbox і явної згоди автора на inject — ні.

## Точки входу API (на майбутнє)

- `DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &COLORREF, …)`
- Enum top-level + filter `IsWindowVisible` / cloaked / tool window (як `taskbar::classify_window`)
- Re-apply на `EVENT_OBJECT_CREATE` / foreground change (як accent sweep на `1`)

## Пов’язане

- Бар / стіл: заокруглені контури — `chrome::RADIUS_ROW`, desktop `draw_rounded_accent`.
- CPL / Settings: не плутати з theming вікон.
