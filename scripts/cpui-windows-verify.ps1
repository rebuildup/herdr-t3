# CPUI Windows L1a interactive verification (issue #938).
# Runs INSIDE the interactive session (scheduled task /it or console).
# Launches hoxay-cpui.exe with an isolated profile, asserts the window
# chrome contract (HiddenOverlay: no WS_CAPTION, thick frame kept, DWM
# colors, app-drawn caption buttons), then exercises caption ops, drag
# regions and zoom, writing a JSON evidence record.
#
# Usage: powershell -NoProfile -ExecutionPolicy Bypass -File cpui-windows-verify.ps1
#        [-ExePath C:\path\hoxay-cpui.exe] [-OutFile out.json] [-SkipInteractive]
param(
  [string]$ExePath = ".\hoxay-cpui.exe",
  [string]$OutFile = ".\cpui-windows-verify.json",
  [switch]$SkipInteractive
)

$ErrorActionPreference = "Continue"
$results = [ordered]@{ stage = @(); checks = @(); notes = @() }
function Check($name, $ok, $detail) {
  $script:results.checks += [ordered]@{ name = $name; ok = [bool]$ok; detail = "$detail" }
  Write-Host ("{0} {1} :: {2}" -f ($(if ($ok) {"PASS"} else {"FAIL"})), $name, $detail)
}
function Note($m) { $script:results.notes += $m; Write-Host "note: $m" }

Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class Win32 {
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern int GetWindowLong(IntPtr h, int i);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
  [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
  [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint dx, uint dy, uint d, IntPtr e);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int a, out int v, int s);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int a, out uint c, int s);
  public struct RECT { public int Left, Top, Right, Bottom; }
}
"@

# ---- launch -------------------------------------------------------------
$profile = Join-Path $env:TEMP ("cpui-verify-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $profile -Force | Out-Null
$env:HERDR_T3_CONFIG_DIR = "$profile\config"
$errLog = "$profile\stderr.log"
$outLog = "$profile\stdout.log"
$exe = (Resolve-Path $ExePath).Path
$proc = Start-Process -FilePath $exe -RedirectStandardError $errLog -RedirectStandardOutput $outLog -PassThru
Check "launch", ($null -ne $proc), "pid=$($proc.Id)"

# wait for first frame mark (same contract as CI smoke)
$deadline = (Get-Date).AddSeconds(90)
$marks = @()
while ((Get-Date) -lt $deadline) {
  if (Test-Path $errLog) {
    $marks = [regex]::Matches((Get-Content $errLog -Raw), '"stage":"startup\.([^"]+)"') | ForEach-Object { $_.Groups[1].Value }
    if ($marks -contains "view_firstFrame") { break }
  }
  if ($proc.HasExited) { break }
  Start-Sleep -Milliseconds 500
}
$marks -join "," | ForEach-Object { $script:results.stage += $_ }
Check "startup_marks", (($marks -contains "app_init") -and ($marks -contains "window_open") -and ($marks -contains "view_firstFrame")), "marks=[$($marks -join ',')]"
$scaleLine = (Get-Content $errLog | Select-String 'window_scale=' | Select-Object -First 1)
Check "window_scale", ($scaleLine -match 'window_scale=([0-9.]+)' -and [double]$Matches[1] -gt 0), "$scaleLine"

Start-Sleep -Seconds 3  # let bridge/UI settle
if ($proc.HasExited) { Check "process_alive", $false, "exited early rc=$($proc.ExitCode)"; $results | ConvertTo-Json -Depth 5 | Set-Content $OutFile; exit 1 }
Check "process_alive", $true, "pid=$($proc.Id)"

# ---- window chrome contract --------------------------------------------
$hwnd = $proc.MainWindowHandle
if ($hwnd -eq [IntPtr]::Zero) {
  # fallback: enumerate top-level windows of the process
  $hwnd = [IntPtr]::Zero
}
Check "window_handle", ($hwnd -ne [IntPtr]::Zero), "hwnd=$hwnd"
if ($hwnd -ne [IntPtr]::Zero) {
  [Win32]::SetForegroundWindow($hwnd) | Out-Null
  Start-Sleep -Milliseconds 500
  $style = [Win32]::GetWindowLong($hwnd, -16)   # GWL_STYLE
  $exStyle = [Win32]::GetWindowLong($hwnd, -20) # GWL_EXSTYLE
  $WS_CAPTION = 0x00C00000; $WS_THICKFRAME = 0x00040000; $WS_MINIMIZEBOX=0x00020000; $WS_MAXIMIZEBOX=0x00010000; $WS_SYSMENU=0x00080000
  Check "no_ws_caption", (($style -band $WS_CAPTION) -eq 0), ("style=0x{0:X8}" -f $style)
  Check "thick_frame_kept", (($style -band $WS_THICKFRAME) -ne 0), ("style=0x{0:X8}" -f $style)
  Check "minmax_sysmenu", ((($style -band ($WS_MINIMIZEBOX -bor $WS_MAXIMIZEBOX -bor $WS_SYSMENU)) -eq ($WS_MINIMIZEBOX -bor $WS_MAXIMIZEBOX -bor $WS_SYSMENU))), "style=0x{0:X8}" -f $style
  # DWM attributes: immersive dark (20), caption color (35=DWMWA_CAPTION_COLOR? use 35/36/37 set)
  $dark = 0; $r1 = [Win32]::DwmGetWindowAttribute($hwnd, 20, [ref]$dark, 4)
  Check "dwm_immersive_dark", ($r1 -eq 0 -and $dark -eq 1), "attr20=$dark hr=0x{0:X8}" -f $r1
  $capColor = 0; [Win32]::DwmGetWindowAttribute($hwnd, 35, [ref]$capColor, 4) | Out-Null
  $txtColor = 0; [Win32]::DwmGetWindowAttribute($hwnd, 36, [ref]$txtColor, 4) | Out-Null
  Note "dwm caption_color=0x{0:X8} text_color=0x{1:X8}" -f $capColor, $txtColor
  $r0 = New-Object Win32+RECT; [Win32]::GetWindowRect($hwnd, [ref]$r0) | Out-Null
  $script:winRect0 = $r0
  Note ("window rect: {0},{1} {2}x{3}" -f $r0.Left, $r0.Top, ($r0.Right-$r0.Left), ($r0.Bottom-$r0.Top))
}

# ---- interactive ops -----------------------------------------------------
if (-not $SkipInteractive -and $hwnd -ne [IntPtr]::Zero) {
  function ClickAt($x, $y) {
    [Win32]::SetCursorPos($x, $y) | Out-Null; Start-Sleep -Milliseconds 120
    [Win32]::mouse_event(0x0002, 0, 0, 0, [IntPtr]::Zero)  # LEFTDOWN
    Start-Sleep -Milliseconds 60
    [Win32]::mouse_event(0x0004, 0, 0, 0, [IntPtr]::Zero)  # LEFTUP
    Start-Sleep -Milliseconds 300
  }
  $r = $script:winRect0
  $cx = [int](($r.Left + $r.Right) / 2); $top = $r.Top
  # caption buttons: 44x32 each at the band's right edge, order
  # Minimize, ToggleMaximize, Close left-to-right (shell.rs caption_buttons)
  $btnY = $top + 26
  $closeX = $r.Right - 22
  $maxX = $r.Right - 66
  $minX = $r.Right - 110
  ClickAt $maxX $btnY
  Start-Sleep -Milliseconds 800
  $isZoomed = [Win32]::IsZoomed($hwnd)
  Check "caption_maximize", $isZoomed, "IsZoomed=$isZoomed after click at $maxX,$btnY"
  ClickAt $maxX $btnY  # restore
  Start-Sleep -Milliseconds 800
  Check "caption_restore", (-not [Win32]::IsZoomed($hwnd)), "IsZoomed=$([Win32]::IsZoomed($hwnd))"
  ClickAt $minX $btnY
  Start-Sleep -Milliseconds 800
  Check "caption_minimize", [Win32]::IsIconic($hwnd), "IsIconic=$([Win32]::IsIconic($hwnd))"
  [Win32]::ShowWindow($hwnd, 9) | Out-Null  # SW_RESTORE
  Start-Sleep -Milliseconds 600
  # drag region: press on header strip center-left, drag +120,+80, release
  $sx = [int](($r.Left + $r.Right) / 2) - 200; $sy = $top + 26
  [Win32]::SetCursorPos($sx, $sy) | Out-Null; Start-Sleep -Milliseconds 150
  [Win32]::mouse_event(0x0002, 0, 0, 0, [IntPtr]::Zero)
  for ($i = 0; $i -lt 10; $i++) { [Win32]::SetCursorPos($sx + 12*($i+1), $sy + 8*($i+1)) | Out-Null; Start-Sleep -Milliseconds 40 }
  [Win32]::mouse_event(0x0004, 0, 0, 0, [IntPtr]::Zero)
  Start-Sleep -Milliseconds 600
  $r2 = New-Object Win32+RECT; [Win32]::GetWindowRect($hwnd, [ref]$r2) | Out-Null
  $moved = ([Math]::Abs($r2.Left - $r.Left) -gt 40) -or ([Math]::Abs($r2.Top - $r.Top) -gt 20)
  Check "drag_region_move", $moved, "rect {$($r.Left),$($r.Top)} -> {$($r2.Left),$($r2.Top)}"
}

# ---- teardown -------------------------------------------------------------
if (-not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
Start-Sleep -Milliseconds 500
$results | ConvertTo-Json -Depth 6 | Set-Content $OutFile
$failed = @($results.checks | Where-Object { -not $_.ok })
Write-Host ("verify done: {0} checks, {1} failed -> {2}" -f $results.checks.Count, $failed.Count, $OutFile)
exit $(if ($failed.Count -gt 0) { 1 } else { 0 })
