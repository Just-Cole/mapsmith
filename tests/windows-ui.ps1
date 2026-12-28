# Drive the real app on Windows and take pictures of what it does.
param($Exe, $City, $Out)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices;
public class U {
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, int x, int y, int d, IntPtr e);
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int t, bool r);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
}
'@
[U]::SetProcessDPIAware() | Out-Null
New-Item -ItemType Directory -Force $Out | Out-Null
$n = 0
function Shot($name) {
  $b = [Windows.Forms.Screen]::PrimaryScreen.Bounds
  $i = New-Object Drawing.Bitmap $b.Width, $b.Height
  $g = [Drawing.Graphics]::FromImage($i); $g.CopyFromScreen(0, 0, 0, 0, $i.Size)
  $script:n++; $i.Save("$Out/$($script:n)-$name.png"); $g.Dispose(); $i.Dispose()
  if ($p.HasExited) { throw "the app closed by itself with code $($p.ExitCode) before $name" }
}
function At($x, $y) { [U]::SetCursorPos($x, $y) | Out-Null; Start-Sleep -Milliseconds 150 }
function Click($x, $y) { At $x $y; [U]::mouse_event(2, 0, 0, 0, 0); Start-Sleep -Milliseconds 80; [U]::mouse_event(4, 0, 0, 0, 0); Start-Sleep -Milliseconds 900 }
function Drag($x, $y, $a, $b, $down = 2, $up = 4) {
  At $x $y; [U]::mouse_event($down, 0, 0, 0, 0); Start-Sleep -Milliseconds 300
  1..8 | ForEach-Object { At ([int]($x + ($a - $x) * $_ / 8)) ([int]($y + ($b - $y) * $_ / 8)) }
  [U]::mouse_event($up, 0, 0, 0, 0); Start-Sleep -Milliseconds 900
}
# Say where saves go beforehand, because the folder window can't be driven from here.
$made = (New-Item -ItemType Directory -Force 'saved').FullName
New-Item -ItemType Directory -Force "$env:LOCALAPPDATA/Mapsmith" | Out-Null
@{ save_to = $made } | ConvertTo-Json | Set-Content "$env:LOCALAPPDATA/Mapsmith/settings.json" -Encoding ascii
$p = Start-Process $Exe -ArgumentList $City, '--at', '-45,-78,22', '--look', '0,-32', '--on-top', 'mine', '--no-update' -PassThru -RedirectStandardError "$Out/stderr.txt"
Start-Sleep 6; Shot 'opening'
$p.Refresh(); "main window: $($p.MainWindowHandle) '$($p.MainWindowTitle)'"
[U]::MoveWindow($p.MainWindowHandle, 0, 0, 1024, 720, $true) | Out-Null
[U]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
Start-Sleep 25; Shot 'loaded'
Click 510 420; Shot 'clicked'
Drag 590 382 660 382; Shot 'dragged-arrow'
[Windows.Forms.SendKeys]::SendWait('^z'); Start-Sleep 1; Shot 'undone'
[Windows.Forms.SendKeys]::SendWait('f'); Start-Sleep 3; Shot 'focus-key'
Drag 510 300 640 300 8 16; Shot 'looked'
[Windows.Forms.SendKeys]::SendWait('^d'); Start-Sleep 2; Shot 'duplicated'
Click 855 147; [Windows.Forms.SendKeys]::SendWait('^a-20{ENTER}'); Start-Sleep 2; Shot 'typed-x'
Click 175 54; Shot 'report'
Click 123 54; Shot 'on-top'
Click 34 273; Start-Sleep 3; Shot 'went-to-it'
# Build a small interior: name it, put a model in, make it solid, save.
Click 73 54; Click 100 94; [Windows.Forms.SendKeys]::SendWait('ty_garage'); Click 146 126; Start-Sleep 2; Shot 'new-mlo'
Click 72 54; Click 100 128; [Windows.Forms.SendKeys]::SendWait('office1'); Start-Sleep 1; Shot 'searched'; Click 60 206; Shot 'model-picked'
Click 510 420; Start-Sleep 3; Shot 'placed-inside'
Click 24 54; Click 136 338; Start-Sleep 4; Shot 'made-solid'
[Windows.Forms.SendKeys]::SendWait('^s'); Start-Sleep 2; Shot 'saved'
[Windows.Forms.SendKeys]::SendWait('c'); Start-Sleep 1
Click 24 54; Shot 'last'
Get-ChildItem -Recurse -File $made | ForEach-Object { "$($_.Name) $($_.Length)" }
[Windows.Forms.SendKeys]::SendWait('^d'); Start-Sleep 1
Click 1000 18; Start-Sleep 1; Shot 'close-asks'
Stop-Process $p -ErrorAction SilentlyContinue
Get-Content "$Out/stderr.txt"
