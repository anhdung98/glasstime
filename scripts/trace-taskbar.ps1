# Films the strip around the taskbar while the app starts, looking for black flashes.
param([string[]]$Exe)
$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force trace | Out-Null
$Out = (Resolve-Path trace).Path
Add-Type -AssemblyName System.Drawing
Add-Type -ReferencedAssemblies System.Drawing, System.Drawing.Common, System.Drawing.Primitives, System.Collections, System.Runtime, System.Diagnostics.Process, System.Console, System.Linq, System.Threading.Thread, System.Runtime.InteropServices @"
using System; using System.Collections.Generic; using System.Diagnostics; using System.Drawing; using System.Drawing.Imaging; using System.Runtime.InteropServices; using System.Text; using System.Threading;
public class Strip {
  [StructLayout(LayoutKind.Sequential)] public struct R { public int l, t, r, b; }
  delegate bool Each(IntPtr w, IntPtr p);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern bool SystemParametersInfo(int a, int b, string c, int d);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr FindWindow(string c, string t);
  [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr w, Each f, IntPtr p);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr w, StringBuilder s, int n);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr w, StringBuilder s, int n);
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr w, out R r);
  [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr w, out R r);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr w);
  static string Line(IntPtr w) {
    var c = new StringBuilder(99); var t = new StringBuilder(99); R a, b;
    GetClassName(w, c, 99); GetWindowText(w, t, 99); GetWindowRect(w, out a); GetClientRect(w, out b);
    return "  " + c + " '" + t + "' window " + a.l + "," + a.t + " - " + a.r + "," + a.b + " client " + b.r + "x" + b.b + " visible " + IsWindowVisible(w);
  }
  public static void Windows() {
    var p = FindWindow("Progman", null); Console.WriteLine(Line(p));
    EnumChildWindows(p, (w, x) => { Console.WriteLine("  " + Line(w)); return true; }, IntPtr.Zero);
    Console.WriteLine(Line(FindWindow("Shell_TrayWnd", null)));
  }
  // Share of nearly black pixels above and on the taskbar, for every captured frame.
  public static void Film(double seconds, string name) {
    int W = GetSystemMetrics(0), H = GetSystemMetrics(1), h = 168, n = 0; var t = Stopwatch.StartNew();
    double worstA = 0, worstB = 0, first = -1; int flashes = 0; var log = new List<string>();
    using (var bmp = new Bitmap(W, h, PixelFormat.Format32bppRgb)) using (var g = Graphics.FromImage(bmp)) {
      var px = new int[W * h];
      while (t.Elapsed.TotalSeconds < seconds) {
        double at = t.Elapsed.TotalSeconds;
        g.CopyFromScreen(0, H - h, 0, 0, new Size(W, h));
        var d = bmp.LockBits(new Rectangle(0, 0, W, h), ImageLockMode.ReadOnly, PixelFormat.Format32bppRgb);
        Marshal.Copy(d.Scan0, px, 0, px.Length); bmp.UnlockBits(d);
        int a = 0, b = 0;
        for (int i = 0; i < px.Length; i++) { int p = px[i];
          if (((p >> 16) & 255) < 24 && ((p >> 8) & 255) < 24 && (p & 255) < 24) { if (i < W * 120) a++; else b++; } }
        double fa = a / (double)(W * 120), fb = b / (double)(W * (h - 120));
        if (n == 0) first = fa; n++;
        worstA = Math.Max(worstA, fa); worstB = Math.Max(worstB, fb);
        if (fa > first + 0.02 || fb > 0.2) { flashes++; if (flashes <= 5) { log.Add("  black at " + at.ToString("F2") + " s: above " + fa.ToString("P1") + ", taskbar " + fb.ToString("P1")); bmp.Save(name + "-" + flashes + ".png"); } }
        Thread.Sleep(3);
      }
      bmp.Save(name + "-last.png");
    }
    Console.WriteLine(name.Substring(name.LastIndexOf('\\') + 1) + ": " + n + " captures, " + flashes + " with black; worst above " + worstA.ToString("P1") + ", taskbar " + worstB.ToString("P1"));
    log.ForEach(Console.WriteLine);
  }
}
"@
[Strip]::SetProcessDPIAware() | Out-Null
Set-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize EnableTransparency 1
# A bright picture, so that anything black stands out.
$paper = Join-Path $Out "paper.png"
$b = New-Object System.Drawing.Bitmap 1920, 1080
$g = [System.Drawing.Graphics]::FromImage($b); $g.Clear([System.Drawing.Color]::FromArgb(120, 190, 240)); $g.Dispose(); $b.Save($paper)
[Strip]::SystemParametersInfo(20, 0, $paper, 3) | Out-Null
(New-Object -ComObject Shell.Application).MinimizeAll()
Start-Sleep 5
[Strip]::Film(5, "$Out\baseline")
$env:RUST_LOG = "glasstime=debug,wgpu_hal=warn"
foreach ($path in $Exe) { foreach ($style in "liquid-glass", "minimal") {
    $name = "$(Split-Path (Split-Path (Split-Path $path)) -Leaf)-$style"
    Set-Content "$Out\$name.toml" "[background]`nsource = `"system`"`n[clock]`nstyle = `"$style`""
    $app = Start-Process (Resolve-Path $path) -ArgumentList "--config", "`"$Out\$name.toml`"", "--exit-after", "35" -PassThru -RedirectStandardError "$Out\$name.log"
    [Strip]::Film(30, "$Out\$name")
    [Strip]::Windows()
    $app.WaitForExit(60000) | Out-Null
    Get-Content "$Out\$name.log" | Select-String "attached|rebuilding|ERROR|WARN|frames in" | ForEach-Object { "  $_" }
    Start-Sleep 3
} }
