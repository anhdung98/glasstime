# Runs the real app on a Windows desktop and photographs the result.
# Fails if it does not attach, does not draw, or leaves the desktop unchanged.
param([string]$Exe = "target\release\glasstime.exe", [string]$Out = "smoke")
$ErrorActionPreference = "Stop"
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$Exe = (Resolve-Path $Exe).Path

Add-Type -AssemblyName System.Drawing, System.Windows.Forms
Add-Type @"
using System; using System.Runtime.InteropServices;
public class Desk {
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern bool SystemParametersInfo(int a, int b, string c, int d);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
"@
[Desk]::SetProcessDPIAware() | Out-Null
if (-not (Get-Process explorer -ErrorAction SilentlyContinue)) { Start-Process explorer; Start-Sleep 8 }

function Shot([string]$name) {
    $b = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $image = New-Object System.Drawing.Bitmap $b.Width, $b.Height
    $g = [System.Drawing.Graphics]::FromImage($image)
    $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
    $g.Dispose()
    $image.Save((Join-Path $Out "$name.png"))
    return $image
}
function Difference($a, $b) {
    $n = 0; $total = 0
    for ($y = 5; $y -lt $a.Height; $y += 16) { for ($x = 5; $x -lt $a.Width; $x += 16) {
        $p = $a.GetPixel($x, $y); $q = $b.GetPixel($x, $y); $total++
        if ([Math]::Abs($p.R - $q.R) + [Math]::Abs($p.G - $q.G) + [Math]::Abs($p.B - $q.B) -gt 24) { $n++ }
    } }
    return $n / $total
}

# A picture we know, set as the real system wallpaper.
$paper = Join-Path $Out "wallpaper.png"
$p = Start-Process $Exe -ArgumentList "render", "`"$paper`"", "--effect", "silk", "--palette", "candy", "--size", "1920x1080", "--set", "look.opacity=0.05", "--set", "clock.size=0.02" -PassThru -Wait -RedirectStandardError "$Out\render.log"
if ($p.ExitCode -ne 0) { Get-Content "$Out\render.log"; throw "render failed" }
[Desk]::SystemParametersInfo(20, 0, $paper, 3) | Out-Null
(New-Object -ComObject Shell.Application).MinimizeAll()
Start-Sleep 4
$before = Shot "desktop-before"

foreach ($case in @(
    @{ name = "system"; toml = "[background]`nsource = `"system`"`n[clock]`nstyle = `"liquid-glass`"" },
    @{ name = "animated"; toml = "[background]`nsource = `"animated`"`neffect = `"aurora`"`n[clock]`nstyle = `"flip`"`nprecision = `"millis`"" }
)) {
    $config = Join-Path $Out "$($case.name).toml"
    Set-Content $config $case.toml
    $log = Join-Path $Out "$($case.name).log"
    $env:RUST_LOG = "glasstime=debug,wgpu_hal=warn,wgpu_core=warn"
    $app = Start-Process $Exe -ArgumentList "--config", "`"$config`"", "--exit-after", "45" -PassThru -RedirectStandardError $log
    Start-Sleep 25
    $shot = Shot "desktop-$($case.name)"
    $app.WaitForExit(60000) | Out-Null
    Write-Host "---- $($case.name)"; Get-Content $log
    if (-not $app.HasExited) { $app.Kill(); throw "did not quit" }
    $text = Get-Content $log -Raw
    if ($text -notmatch "attached to") { throw "did not attach" }
    if ($text -match "ERROR") { throw "errors in the log" }
    if ($text -notmatch "display 0: (\d+) frames" -or [int]$Matches[1] -lt 10) { throw "did not draw" }
    $changed = Difference $before $shot
    Write-Host ("{0:P1} of the desktop changed" -f $changed)
    if ($changed -lt 0.02) { throw "the clock is not visible on the desktop" }
    Start-Sleep 3
}
$after = Shot "desktop-after"
Write-Host ("{0:P1} differs after quitting" -f (Difference $before $after))
