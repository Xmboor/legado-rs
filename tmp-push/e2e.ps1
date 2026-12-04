Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type @"
using System; using System.Runtime.InteropServices;
public class E2E {
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, int e);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int n);
  public struct RECT { public int L, T, R, B; }
}
"@
$exe = "C:\Users\xmboo\.qwenworkcn\workspace\b9b2fd2e-30db-4dbb-a757-cecdc9c2af7d\src\legado-rs\target\release\legado-rs.exe"
$p = Start-Process -FilePath $exe -PassThru
Start-Sleep -Seconds 7
$h = $p.MainWindowHandle
[E2E]::ShowWindow($h, 9) | Out-Null
[E2E]::SetForegroundWindow($h) | Out-Null
Start-Sleep -Milliseconds 500
$wr = New-Object E2E+RECT
[E2E]::GetWindowRect($h, [ref]$wr) | Out-Null
function Click($x, $y) {
  [E2E]::SetCursorPos($wr.L + $x, $wr.T + $y) | Out-Null
  Start-Sleep -Milliseconds 150
  [E2E]::mouse_event(2,0,0,0,0); [E2E]::mouse_event(4,0,0,0,0)
  Start-Sleep -Milliseconds 400
}
# 1) 侧栏「书源」（第5项，约 y=380）
Click 100 380
Start-Sleep -Milliseconds 600
# 2) 点输入框（顶部行，约 x=380 y=115）
Click 380 115
# 3) 键入 URL
[System.Windows.Forms.SendKeys]::SendWait("https://shuyuan-api.yiove.com/import/book-source/528a6422-7215-4b6b-8c38-6ecaf6512e44")
Start-Sleep -Milliseconds 400
# 4) 点「导入」按钮（输入框右侧，约 x=660 y=115）
Click 660 115
# 5) 等网络拉取 + 入库
Start-Sleep -Seconds 4
$rc = New-Object E2E+RECT
[E2E]::GetClientRect($h, [ref]$rc) | Out-Null
$bmp = New-Object System.Drawing.Bitmap($rc.R, $rc.B)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$hdc = $g.GetHdc()
[E2E]::PrintWindow($h, $hdc, 2) | Out-Null
$g.ReleaseHdc($hdc)
$bmp.Save("C:\Users\xmboo\.qwenworkcn\workspace\b9b2fd2e-30db-4dbb-a757-cecdc9c2af7d\outputs\e2e_webimport.png")
$g.Dispose(); $bmp.Dispose()
Stop-Process -Id $p.Id -Force
Write-Output "E2E_DONE"
