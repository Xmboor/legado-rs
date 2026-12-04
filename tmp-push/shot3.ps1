param([string]$Out="p.png",[int]$ClickY=-1)
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System; using System.Runtime.InteropServices;
public class W3 {
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, int e);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  public struct RECT { public int L, T, R, B; }
}
"@
$exe = "C:\Users\xmboo\.qwenworkcn\workspace\b9b2fd2e-30db-4dbb-a757-cecdc9c2af7d\src\legado-rs\target\release\legado-rs.exe"
$p = Start-Process -FilePath $exe -PassThru
Start-Sleep -Seconds 7
$h = $p.MainWindowHandle
if ($ClickY -ge 0) {
  $wr = New-Object W3+RECT
  [W3]::GetWindowRect($h, [ref]$wr) | Out-Null
  # 点击侧栏「设置」（第9项）
  [W3]::SetCursorPos($wr.L + 100, $wr.T + $ClickY) | Out-Null
  Start-Sleep -Milliseconds 200
  [W3]::mouse_event(2, 0, 0, 0, 0); [W3]::mouse_event(4, 0, 0, 0, 0)
  Start-Sleep -Milliseconds 900
}
$rc = New-Object W3+RECT
[W3]::GetClientRect($h, [ref]$rc) | Out-Null
$bmp = New-Object System.Drawing.Bitmap($rc.R, $rc.B)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$hdc = $g.GetHdc()
[W3]::PrintWindow($h, $hdc, 2) | Out-Null
$g.ReleaseHdc($hdc)
$bmp.Save("C:\Users\xmboo\.qwenworkcn\workspace\b9b2fd2e-30db-4dbb-a757-cecdc9c2af7d\outputs\" + $Out)
$g.Dispose(); $bmp.Dispose()
Stop-Process -Id $p.Id -Force
Write-Output "SAVED $Out"
