# Measures what a first start costs: how long the settings window stops responding, processor
# time and memory. Give several executables to compare them.
# Without a GPU, drawing glass keeps the processor busy; the "light" case leaves that out.
param([string[]]$Exe = @("target\release\glasstime.exe"), [int]$Rounds = 2, [string]$Out = "footprint")
$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path
Add-Type @"
using System; using System.Diagnostics; using System.Runtime.InteropServices; using System.Threading;
public class Probe {
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr FindWindow(string cls, string title);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr w);
  [DllImport("user32.dll")] static extern IntPtr SendMessageTimeout(IntPtr w, uint m, IntPtr a, IntPtr b, uint f, uint ms, out IntPtr r);
  [DllImport("user32.dll")] static extern bool PostMessage(IntPtr w, uint m, IntPtr a, IntPtr b);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern bool SystemParametersInfo(int a, int b, string c, int d);
  // Longest wait for an answer, all waits over 50 ms together, and when the window appeared.
  public static double[] Watch(double seconds) {
    var t = Stopwatch.StartNew(); double worst = 0, blocked = 0, shown = -1;
    while (t.Elapsed.TotalSeconds < seconds) {
      var w = FindWindow(null, "Glasstime");
      if (w != IntPtr.Zero) {
        IntPtr r; double from = t.Elapsed.TotalMilliseconds;
        SendMessageTimeout(w, 0, IntPtr.Zero, IntPtr.Zero, 0, 30000, out r);
        double ms = t.Elapsed.TotalMilliseconds - from;
        worst = Math.Max(worst, ms); if (ms > 50) blocked += ms;
        if (shown < 0 && IsWindowVisible(w)) shown = t.Elapsed.TotalMilliseconds;
      }
      Thread.Sleep(10);
    }
    return new double[] { worst, blocked, shown };
  }
  public static void Close() { PostMessage(FindWindow(null, "Glasstime"), 0x10, IntPtr.Zero, IntPtr.Zero); }
}
"@
function Memory($app) {
    $app.Refresh()
    $row = Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter "IDProcess=$($app.Id)"
    return [pscustomobject]@{ shown = $row.WorkingSetPrivate / 1MB; committed = $app.PrivateMemorySize64 / 1MB }
}

$paper = Join-Path $Out "wallpaper.png"
$first = (Resolve-Path $Exe[0]).Path
Start-Process $first -ArgumentList "render", "`"$paper`"", "--effect", "silk", "--size", "3840x2160" -Wait -RedirectStandardError "$Out\render.log"
[Probe]::SystemParametersInfo(20, 0, $paper, 3) | Out-Null
Start-Sleep 5
$env:RUST_LOG = "glasstime=debug"
$light = "[background]`nsource = `"solid`"`n[clock]`nstyle = `"minimal`"`nprecision = `"minutes`""
$results = foreach ($round in 1..$Rounds) { foreach ($case in "first", "light") { foreach ($item in $Exe) {
    $path = (Resolve-Path $item).Path
    $name = "$(Split-Path (Split-Path $path) -Leaf)-$case-$round"
    # No settings file yet, so this is a first start, which opens the settings window.
    $config = Join-Path $Out "$name-$(Get-Random).toml"
    if ($case -eq "light") { Set-Content $config $light }
    $app = Start-Process $path -ArgumentList "--settings", "--config", "`"$config`"", "--exit-after", "75" -PassThru -RedirectStandardError "$Out\$name.log"
    $null = $app.Handle
    $watch = [Probe]::Watch(30)
    $app.Refresh(); $cpu = $app.TotalProcessorTime.TotalSeconds
    $open = Memory $app
    [Probe]::Close()
    Start-Sleep 20
    $closed = Memory $app
    Start-Sleep 10
    $later = Memory $app
    $app.WaitForExit(60000) | Out-Null
    if (-not $app.HasExited) { $app.Kill(); throw "did not quit" }
    if ((Get-Content "$Out\$name.log" -Raw) -match "ERROR|panicked") { Get-Content "$Out\$name.log"; throw "errors in the log" }
    [pscustomobject]@{
        Run = $name
        "Window ms" = [Math]::Round($watch[2]); "Longest freeze ms" = [Math]::Round($watch[0])
        "Frozen ms" = [Math]::Round($watch[1]); "CPU s" = [Math]::Round($cpu, 1)
        "RAM settings" = [Math]::Round($open.shown); "RAM after" = [Math]::Round($closed.shown)
        "RAM +10s" = [Math]::Round($later.shown); "Commit settings" = [Math]::Round($open.committed)
        "Commit +10s" = [Math]::Round($later.committed)
    }
    Start-Sleep 3
} } }
$results | Format-Table -AutoSize | Out-String -Width 250 | Write-Host
$results | Export-Csv "$Out\results.csv"
