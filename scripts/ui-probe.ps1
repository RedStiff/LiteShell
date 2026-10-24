<#
.SYNOPSIS
  Drive and look at the live LiteShell desktop for smoke tests: screenshots, mouse drags,
  clicks and keys through SendInput (physical pixels, per-monitor DPI aware).

.EXAMPLE
  scripts\ui-probe.ps1 shot -Out $env:TEMP\s.png                 # whole virtual screen
  scripts\ui-probe.ps1 shot -Region 0,0,800,600 -Out s.png       # x,y,w,h
  scripts\ui-probe.ps1 drag -From 300,150 -To 900,500            # left-button drag
  scripts\ui-probe.ps1 drag -From 300,150 -To 900,500 -Keys shift
  scripts\ui-probe.ps1 path -Points 300,150,1900,1200,900,500   # drag via points
  scripts\ui-probe.ps1 down -At 300,150; ... move -At 900,500; ... up   # held drag (shots between)
  scripts\ui-probe.ps1 click -At 300,150 [-Double] [-Right]
  scripts\ui-probe.ps1 keys -Send '^c'                           # SendKeys syntax
  scripts\ui-probe.ps1 icon -Name 'notes.txt'                    # centre of a desktop icon
  scripts\ui-probe.ps1 chord -Codes 0x5B,0x44                       # Win+D (SendInput, not SendKeys)
  scripts\ui-probe.ps1 wheel -At 900,500 -Notches 2 -Keys ctrl      # wheel (+ up / - down), a key held

  Moves the real mouse — do not touch it while a probe runs.
#>
param(
    [Parameter(Mandatory, Position = 0)]
    [ValidateSet('shot', 'drag', 'click', 'keys', 'move', 'icon', 'chord', 'clear', 'restore', 'path', 'down', 'up', 'wheel')]
    [string]$Action,
    [int[]]$Region,
    [string]$Out = (Join-Path $env:TEMP 'liteshell-probe.png'),
    [int[]]$From,
    [int[]]$To,
    [int[]]$At,
    [int]$Steps = 24,
    [int]$Notches = 1,
    [int]$StepMs = 15,
    [ValidateSet('none', 'shift', 'ctrl', 'alt')]
    [string]$Keys = 'none',
    [switch]$Double,
    [switch]$Right,
    [string]$Send,
    [string]$Name,
    [int[]]$Codes,
    [int[]]$Points
)

$ErrorActionPreference = 'Stop'

$refs = if ($PSVersionTable.PSEdition -eq 'Core') { @('System.Drawing.Common', 'System.Drawing.Primitives', 'System.Runtime.InteropServices', 'System.Private.Windows.GdiPlus', 'System.Private.Windows.Core', 'System.Collections') } else { @('System.Drawing') }
Add-Type -ReferencedAssemblies $refs -TypeDefinition @'
using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;


public static class LiteShellProbe {
    [DllImport("user32.dll")] static extern bool SetProcessDpiAwarenessContext(IntPtr v);
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] static extern uint SendInput(uint n, INPUT[] inputs, int size);
    [DllImport("user32.dll")] static extern int GetSystemMetrics(int i);
    [DllImport("kernel32.dll")] static extern void Sleep(int ms);

    [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT {
        public int dx, dy; public uint mouseData, dwFlags, time; public IntPtr extra; }
    [StructLayout(LayoutKind.Sequential)] struct KEYBDINPUT {
        public ushort wVk, wScan; public uint dwFlags, time; public IntPtr extra; }
    [StructLayout(LayoutKind.Explicit)] struct INPUTUNION {
        [FieldOffset(0)] public MOUSEINPUT mi; [FieldOffset(0)] public KEYBDINPUT ki; }
    [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public INPUTUNION u; }

    const uint LDOWN = 0x02, LUP = 0x04, RDOWN = 0x08, RUP = 0x10;

    public static void Init() {
        // PER_MONITOR_AWARE_V2: coordinates and captures in physical pixels.
        SetProcessDpiAwarenessContext(new IntPtr(-4));
    }

    static void Mouse(uint flags) {
        var input = new INPUT { type = 0 };
        input.u.mi.dwFlags = flags;
        SendInput(1, new[] { input }, Marshal.SizeOf(typeof(INPUT)));
    }

    [DllImport("user32.dll")] static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);

    [DllImport("user32.dll")] static extern uint MapVirtualKeyW(uint code, uint mapType);

    static void Key(ushort vk, bool up) {
        // A real scan code (and the extended flag for the navigation keys): winit reads the
        // modifiers and some named keys from it, a 0 scan code left Ctrl unseen.
        byte scan = (byte)MapVirtualKeyW(vk, 0);
        bool extended = (vk >= 0x21 && vk <= 0x2E) || vk == 0x5B || vk == 0x5C || vk == 0xA3 || vk == 0xA5;
        uint flags = (up ? 2u : 0u) | (extended ? 1u : 0u);
        // LiteShell's hook handles keys with this mark as physical (hotkey.rs PROBE_MAGIC).
        keybd_event((byte)vk, scan, flags, new UIntPtr(0x4C535052u));
    }

    public delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f, IntPtr l);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern bool IsIconic(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr GetWindow(IntPtr h, uint cmd);
    [DllImport("user32.dll")] static extern int GetWindowLong(IntPtr h, int i);
    [DllImport("user32.dll")] static extern int GetWindowTextLength(IntPtr h);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);

    /// Minimize the visible app windows of every process but `keepPids` (LiteShell); returns
    /// their handles so `ShowWindow(h, 9)` can bring them back.
    public static long[] MinimizeOthers(uint[] keepPids) {
        var list = new System.Collections.Generic.List<long>();
        EnumWindows((h, l) => {
            uint pid; GetWindowThreadProcessId(h, out pid);
            bool tool = (GetWindowLong(h, -20) & 0x80) != 0;
            if (Array.IndexOf(keepPids, pid) < 0 && IsWindowVisible(h) && !IsIconic(h) && !tool
                && GetWindow(h, 4) == IntPtr.Zero && GetWindowTextLength(h) > 0) {
                ShowWindow(h, 6); list.Add(h.ToInt64());
            }
            return true;
        }, IntPtr.Zero);
        return list.ToArray();
    }

    public static void Restore(long[] handles) {
        foreach (var h in handles) ShowWindow(new IntPtr(h), 9);
    }
    public static void Move(int x, int y) { SetCursorPos(x, y); }

    /// The wheel at (x, y): `notches` x 120, up when positive; `vk` (0 = none) held around it.
    public static void Wheel(int x, int y, int notches, ushort vk) {
        SetCursorPos(x, y); Sleep(40);
        if (vk != 0) { Key(vk, false); Sleep(30); }
        var input = new INPUT { type = 0 };
        input.u.mi.dwFlags = 0x0800; // MOUSEEVENTF_WHEEL
        input.u.mi.mouseData = unchecked((uint)(notches * 120));
        SendInput(1, new[] { input }, Marshal.SizeOf(typeof(INPUT)));
        Sleep(60);
        if (vk != 0) { Key(vk, true); }
    }
    public static void Down() { Mouse(LDOWN); }
    public static void Up() { Mouse(LUP); }

    /// Press the virtual keys in order, release them in reverse (Win+D = 0x5B, 0x44).
    public static void Chord(ushort[] vks) {
        foreach (var vk in vks) { Key(vk, false); Sleep(30); }
        for (int i = vks.Length - 1; i >= 0; i--) { Key(vks[i], true); Sleep(30); }
    }

    public static void Click(int x, int y, bool right, bool dbl) {
        SetCursorPos(x, y); Sleep(60);
        int n = dbl ? 2 : 1;
        for (int i = 0; i < n; i++) {
            Mouse(right ? RDOWN : LDOWN); Sleep(30); Mouse(right ? RUP : LUP); Sleep(60);
        }
    }

    /// Press at (x1,y1), glide to (x2,y2) in `steps`, release; `vk` (0 = none) held throughout.
    public static void Drag(int x1, int y1, int x2, int y2, int steps, int stepMs, ushort vk, bool right) {
        SetCursorPos(x1, y1); Sleep(80);
        if (vk != 0) Key(vk, false);
        Mouse(right ? RDOWN : LDOWN); Sleep(120);
        for (int i = 1; i <= steps; i++) {
            SetCursorPos(x1 + (x2 - x1) * i / steps, y1 + (y2 - y1) * i / steps);
            Sleep(stepMs);
        }
        Sleep(250);
        Mouse(right ? RUP : LUP);
        if (vk != 0) Key(vk, true);
        Sleep(150);
    }

    /// Drag through the points `pts` = x1,y1,x2,y2,… (button down at the first, up at the last).
    public static void DragPath(int[] pts, int steps, int stepMs, ushort vk, bool right) {
        SetCursorPos(pts[0], pts[1]); Sleep(80);
        if (vk != 0) Key(vk, false);
        Mouse(right ? RDOWN : LDOWN); Sleep(120);
        for (int p = 2; p + 1 < pts.Length; p += 2) {
            int x1 = pts[p - 2], y1 = pts[p - 1], x2 = pts[p], y2 = pts[p + 1];
            for (int i = 1; i <= steps; i++) {
                SetCursorPos(x1 + (x2 - x1) * i / steps, y1 + (y2 - y1) * i / steps);
                Sleep(stepMs);
            }
            Sleep(250);
        }
        Mouse(right ? RUP : LUP);
        if (vk != 0) Key(vk, true);
        Sleep(150);
    }
    public static void Shot(int x, int y, int w, int h, string path) {
        if (w <= 0 || h <= 0) {
            x = GetSystemMetrics(76); y = GetSystemMetrics(77);
            w = GetSystemMetrics(78); h = GetSystemMetrics(79);
        }
        using (var bmp = new Bitmap(w, h))
        using (var g = Graphics.FromImage(bmp)) {
            g.CopyFromScreen(x, y, 0, 0, new Size(w, h));
            bmp.Save(path, ImageFormat.Png);
        }
    }
}
'@

[LiteShellProbe]::Init()

function Need([int[]]$Value, [int]$Count, [string]$Label) {
    if (-not $Value -or $Value.Count -ne $Count) { throw "-$Label needs $Count numbers" }
}

$vk = @{ none = 0; shift = 0x10; ctrl = 0x11; alt = 0x12 }[$Keys]

switch ($Action) {
    'shot' {
        if ($Region) { Need $Region 4 'Region'; [LiteShellProbe]::Shot($Region[0], $Region[1], $Region[2], $Region[3], $Out) }
        else { [LiteShellProbe]::Shot(0, 0, 0, 0, $Out) }
        $Out
    }
    'drag' {
        Need $From 2 'From'; Need $To 2 'To'
        [LiteShellProbe]::Drag($From[0], $From[1], $To[0], $To[1], $Steps, $StepMs, [uint16]$vk, $Right.IsPresent)
    }
    'wheel' {
        Need $At 2 'At'
        $vk = switch ($Keys) { 'shift' { 0x10 } 'ctrl' { 0x11 } 'alt' { 0x12 } default { 0 } }
        [LiteShellProbe]::Wheel($At[0], $At[1], $Notches, [uint16]$vk)
    }
    'click' { Need $At 2 'At'; [LiteShellProbe]::Click($At[0], $At[1], $Right.IsPresent, $Double.IsPresent) }
    'chord' { if (-not $Codes) { throw '-Codes needs virtual-key codes' }; [LiteShellProbe]::Chord([uint16[]]$Codes) }
    'clear' {
        # Bare the desktop: minimize other programs' windows (LiteShell's hook ignores an
        # injected Win+D). `restore` brings exactly these back.
        $keep = [uint32[]]@(Get-Process liteshell -ErrorAction SilentlyContinue | ForEach-Object { [uint32]$_.Id })
        $handles = [LiteShellProbe]::MinimizeOthers($keep)
        $handles | Set-Content (Join-Path $env:TEMP 'liteshell-probe-minimized.txt')
        "minimized $($handles.Count) window(s)"
    }
    'restore' {
        $file = Join-Path $env:TEMP 'liteshell-probe-minimized.txt'
        if (Test-Path $file) { [LiteShellProbe]::Restore([int64[]](Get-Content $file)); Remove-Item $file }
    }    'path' {
        if (-not $Points -or $Points.Count -lt 4 -or $Points.Count % 2) { throw '-Points needs x,y pairs (2+)' }
        [LiteShellProbe]::DragPath($Points, $Steps, $StepMs, [uint16]$vk, $Right.IsPresent)
    }
    'down' { if ($At) { [LiteShellProbe]::Move($At[0], $At[1]) }; [LiteShellProbe]::Down() }
    'up' { if ($At) { [LiteShellProbe]::Move($At[0], $At[1]) }; [LiteShellProbe]::Up() }
    'move' { Need $At 2 'At'; [LiteShellProbe]::Move($At[0], $At[1]) }
    'keys' {
        if (-not $Send) { throw '-Send needs SendKeys text' }
        Add-Type -AssemblyName System.Windows.Forms
        [System.Windows.Forms.SendKeys]::SendWait($Send)
    }
    'icon' {
        # Centre of a desktop icon from LiteShell's saved layout (top-left + half a cell).
        if (-not $Name) { throw '-Name needs the icon file name' }
        $layout = Get-Content (Join-Path $env:LOCALAPPDATA 'LiteShell\desktop-layout.json') -Raw | ConvertFrom-Json
        $hit = $layout.positions.PSObject.Properties | Where-Object { (Split-Path $_.Name -Leaf) -eq $Name } | Select-Object -First 1
        if (-not $hit) { throw "no saved position for '$Name' (not placed / layout not saved yet)" }
        '{0},{1}' -f ($hit.Value[0] + 40), ($hit.Value[1] + 40)
    }
}
