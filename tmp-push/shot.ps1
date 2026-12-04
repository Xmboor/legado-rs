param([string]$Out = "preview.png")
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System; using System.Runtime.InteropServices;
public class W {
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
  public struct RECT { public int L, T, R, B; }
}
"@
$p = Get-Process -Name legado-rs -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne [IntPtr]::Zero } | Select-Object -First 1
if ($null -eq $p) { Write-Output "NO_WINDOW"; exit 1 }
# 置顶（HWND_TOPMOST=-1; SWP_NOMOVE|NOSIZE|SHOWWINDOW=0x43）
[W]::SetWindowPos($p.MainWindowHandle, [IntPtr](-1), 0, 0, 0, 0, 0x43) | Out-Null
Start-Sleep -Milliseconds 900
$rc = New-Object W+RECT
[W]::GetWindowRect($p.MainWindowHandle, [ref]$rc) | Out-Null
$w = $rc.R - $rc.L; $ht = $rc.B - $rc.T
if ($w -lt 100 -or $ht -lt 100) { Write-Output "BAD_RECT"; exit 1 }
$bmp = New-Object System.Drawing.Bitmap($w, $ht)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($rc.L, $rc.T, 0, 0, (New-Object System.Drawing.Size($w, $ht)))
$full = "C:\Users\xmboo\.qwenworkcn\workspace\b9b2fd2e-30db-4dbb-a757-cecdc9c2af7d\outputs\" + $Out
$bmp.Save($full)
$g.Dispose(); $bmp.Dispose()
# 取消置顶
[W]::SetWindowPos($p.MainWindowHandle, [IntPtr](-2), 0, 0, 0, 0, 0x43) | Out-Null
Write-Output "SAVED $full ${w}x${ht}"
