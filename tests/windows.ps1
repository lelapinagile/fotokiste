# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Uses the real program: copies a photo, then drags one into another window.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
New-Item -ItemType Directory -Force shots | Out-Null
$exe = (Resolve-Path target/release/fotokiste.exe).Path
$photo = (Get-ChildItem tests/photos | Select-Object -First 1).FullName

Start-Process $exe -ArgumentList '--copy', "`"$photo`"" -Wait
$files = [Windows.Forms.Clipboard]::GetFileDropList()
$img = [Windows.Forms.Clipboard]::GetImage()
"clipboard: file=$($files -join ',') picture=$($img.Width)x$($img.Height)"
if ($files.Count -ne 1 -or $files[0] -ne $photo) { throw 'no file on the clipboard' }
if (-not $img -or $img.Width -lt 500) { throw 'no picture on the clipboard' }

$env:FOTOKISTE_HOME = Join-Path $env:TEMP 'fotokiste-test'
New-Item -ItemType Directory -Force $env:FOTOKISTE_HOME | Out-Null
$folder = (Resolve-Path tests/photos).Path
$json = @{ folders = @($folder); theme = 'light' } | ConvertTo-Json
[IO.File]::WriteAllText("$env:FOTOKISTE_HOME/settings.json", $json)

Add-Type @'
using System; using System.Runtime.InteropServices;
public static class U {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, int x, int y, uint d, UIntPtr e);
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int t, bool r);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
}
'@
function Shot($name) {
  $b = [Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object Drawing.Bitmap $b.Width, $b.Height
  [Drawing.Graphics]::FromImage($bmp).CopyFromScreen(0, 0, 0, 0, $bmp.Size)
  $bmp.Save("$PWD/shots/$name.png")
}
$script:got = $null
$form = New-Object Windows.Forms.Form
$form.Text = 'Target'; $form.StartPosition = 'Manual'; $form.AllowDrop = $true; $form.TopMost = $true
$form.SetBounds(700, 0, 300, 500)
$form.Add_DragEnter({ $_.Effect = 'Copy' })
$form.Add_DragDrop({ $script:got = $_.Data.GetData('FileDrop') })
$form.Show()

$p = Start-Process $exe -PassThru
$until = (Get-Date).AddSeconds(25)
while ((Get-Date) -lt $until -and -not $p.MainWindowHandle) { Start-Sleep -Milliseconds 300; $p.Refresh() }
if ($p.HasExited) { throw "the program ended early, code $($p.ExitCode)" }
[U]::MoveWindow($p.MainWindowHandle, 0, 0, 700, 600, $true) | Out-Null
[U]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
Start-Sleep 6
Shot 'grid'

# The mouse moves from a second runspace, this thread serves the target window.
$mouse = [PowerShell]::Create().AddScript({
  [U]::SetCursorPos(360, 220); Start-Sleep -Milliseconds 500
  [U]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 200
  for ($x = 360; $x -le 850; $x += 10) { [U]::SetCursorPos($x, 250); Start-Sleep -Milliseconds 30 }
  Start-Sleep -Milliseconds 700
  [U]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
})
$run = $mouse.BeginInvoke()
$until = (Get-Date).AddSeconds(10); $n = 0
while ((Get-Date) -lt $until -and -not $script:got) {
  [Windows.Forms.Application]::DoEvents(); Start-Sleep -Milliseconds 15
  if (++$n -eq 110) { Shot 'dragging' }
}
Start-Sleep 1; Shot 'after'
$alive = -not $p.HasExited
if ($alive) { $p.Kill() }
"dropped: $($script:got -join ',')"
if (-not $script:got) { throw 'the target window received nothing' }
if ("$($script:got[0])" -notlike "$folder*") { throw 'wrong file' }
if (-not $alive) { throw 'the program crashed after dragging' }
