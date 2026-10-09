# Режими розгортання LiteShell

Два шляхи до «Explorer не заважає». Повний swap (B1+) — лише тест / після B2–B3. Щоденна робота зараз — **Cairo overlay**.

```mermaid
flowchart TB
  subgraph cairo [Режим Cairo overlay]
    Exp[explorer.exe лишається shell]
    Hide[Ховаємо Shell_TrayWnd]
    Bar[LiteShell бар + AppBar/SPI]
    Tray[Tray pump лишається в Explorer]
    Exp --> Hide --> Bar
    Exp --> Tray
  end
  subgraph full [Повний swap B1+]
    Host[host.cmd = Winlogon Shell]
    NoExp[Немає shell-explorer]
    B2[B2 власний NIM host]
    Host --> NoExp --> B2
  end
```

## Режим A — Cairo overlay (рекомендовано зараз)

| | |
|---|---|
| Winlogon `Shell` | `explorer.exe` (не чіпати) |
| Desktop / tray HWND | Explorer |
| Видимий таскбар | лише LiteShell (`hide_native_taskbar`, default **on**) |
| Код | [`src/explorer_bar.rs`](../src/explorer_bar.rs), Settings checkbox |
| Вихід LiteShell | Explorer taskbar показується знову |

Увімкнення: Settings → **Приховати панель Explorer (режим Cairo)**. Повторне ховання ~2 с (Explorer інколи повертає бар).

На Win11, якщо HWND знову з’являється: додатково Windows Settings → Taskbar behaviors → **Automatically hide the taskbar** (як радить Cairo).

## Режим B — повний swap (тест, після B0 panic)

| | |
|---|---|
| Документація | [shell-replace-b0.md](./shell-replace-b0.md), [shell-replace-b1.md](./shell-replace-b1.md) |
| Коли | тестовий профіль; B2 (NIM) бажаний до щоденного використання |
| Статус B1 | експеримент; dual-shell без sign-out = лаги |

Критерій «можна вимикати Explorer для тесту»: B0 panic OK + Cairo overlay стабільний як fallback + B2 tray host (інакше NotifyIcon ПКМ мертві).

## Порядок роботи

1. ~~Стабілізувати coexistence / SPI thrash~~
2. ~~Cairo hide native taskbar (`explorer_bar`, Setting)~~
3. ~~Auto-hide nudge (`ABM_SETSTATE ABS_AUTOHIDE`) + TaskbarCreated після hide~~
4. ~~B2 NIM host (tray_hook + 32-bit wire parse)~~
5. **Далі:** B3 desktop surface активується без `Progman` (після B1 swap на тестовому профілі)
6. Стрибки бару / dual-shell — правити в ході B1 тесту
