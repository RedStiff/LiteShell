param([string]$Mode, [string]$Target, [string]$Iid = '72e3a5b0-8fea-485c-9f8b-822b16dba17f')
Add-Type @'
using System; using System.Runtime.InteropServices; using System.Text; using System.Collections.Generic;
public static class P {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc p, IntPtr l);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern IntPtr GetShellWindow();
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string c, string t);
  [DllImport("kernel32.dll")] public static extern uint GetProcessId(IntPtr h);
  [DllImport("ole32.dll")] public static extern int CoCreateInstance(ref Guid clsid, IntPtr outer, uint ctx, ref Guid iid, out IntPtr ppv);
  public static List<string> Windows() {
    var list = new List<string>();
    EnumWindows((h, l) => { if (IsWindowVisible(h)) { uint pid; GetWindowThreadProcessId(h, out pid); var c = new StringBuilder(128); GetClassName(h, c, 128); var t = new StringBuilder(128); GetWindowText(h, t, 128); if (t.Length > 0) list.Add(h + "|" + pid + "|" + c + "|" + t); } return true; }, IntPtr.Zero);
    return list;
  }
  [UnmanagedFunctionPointer(CallingConvention.StdCall)] delegate int ActivateFn(IntPtr self, [MarshalAs(UnmanagedType.LPWStr)] string aumid, [MarshalAs(UnmanagedType.LPWStr)] string args, out IntPtr process);
  [UnmanagedFunctionPointer(CallingConvention.StdCall)] delegate int ActivateOptFn(IntPtr self, [MarshalAs(UnmanagedType.LPWStr)] string aumid, [MarshalAs(UnmanagedType.LPWStr)] string args, uint options, uint parentPid, out IntPtr process);
  // IDesktopAppXActivator: slot 3 = Activate, slot 4 = ActivateWithOptions.
  public static string Daxa(string aumid, string iidText, bool withOptions) {
    Guid clsid = new Guid("168EB462-775F-42AE-9111-D714B2306C2E"); Guid iid = new Guid(iidText); IntPtr p;
    int hr = CoCreateInstance(ref clsid, IntPtr.Zero, 1, ref iid, out p);
    if (hr != 0) return String.Format("CoCreateInstance hr=0x{0:X8}", hr);
    IntPtr vtbl = Marshal.ReadIntPtr(p); IntPtr proc = IntPtr.Zero;
    if (withOptions) {
      var fn = (ActivateOptFn)Marshal.GetDelegateForFunctionPointer(Marshal.ReadIntPtr(vtbl, 4 * IntPtr.Size), typeof(ActivateOptFn));
      hr = fn(p, aumid, "", 1 /* DAXAO_NONPACKAGED_EXE off; 1 = ELEVATE? see probe */ * 0, 0, out proc);
    } else {
      var fn = (ActivateFn)Marshal.GetDelegateForFunctionPointer(Marshal.ReadIntPtr(vtbl, 3 * IntPtr.Size), typeof(ActivateFn));
      hr = fn(p, aumid, "", out proc);
    }
    return String.Format("hr=0x{0:X8} process=0x{1:X} pid={2}", hr, proc.ToInt64(), proc == IntPtr.Zero ? 0 : GetProcessId(proc));
  }
}
'@
$before = [P]::Windows()
$sw = [Diagnostics.Stopwatch]::StartNew()
switch ($Mode) {
  'exe'   { try { $p = Start-Process -FilePath $Target -PassThru; $r = "CreateProcess ok pid=$($p.Id)" } catch { $r = "failed: $($_.Exception.Message)" } }
  'daxa'  { $r = [P]::Daxa($Target, $Iid, $false) }
  'daxao' { $r = [P]::Daxa($Target, $Iid, $true) }
}
"RESULT $Mode $Target : $r"
"elapsed_ms=$($sw.ElapsedMilliseconds)"
Start-Sleep -Seconds 6
$after = [P]::Windows()
"NEW WINDOWS:"; $after | Where-Object { $before -notcontains $_ }
"ShellWindow=$([P]::GetShellWindow()) Progman=$([P]::FindWindow('Progman',$null)) Tray=$([P]::FindWindow('Shell_TrayWnd',$null))"
