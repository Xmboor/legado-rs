param([string]$Env1 = "", [string]$Out = "preview.png")
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System; using System.Runtime.InteropServices;
public class W2 {
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdcBlt, uint flags);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
  public struct RECT { public int L, T, R, B; }
}
"@
$exe = "C:\Users\xmboo\.qwenworkcn\workspace\b9b2fd2e-30db-4dbb-a757-cecdc9c2af7d\src\legado-rs\target\release\legado-rs.exe"
if ($Env1 -ne "") { ${env:LEGADO_APPEARANCE} = $Env1 }
$p = Start-Process -FilePath $exe -PassThru
Start-Sleep -Seconds 7
$h = $p.MainWindowHandle
if ($h -eq [IntPtr]::Zero) { Write-Output "NO_WINDOW"; $p.Kill(); exit 1 }
$rc = New-Object W2+RECT
[W2]::GetClientRect($h, [ref]$rc) | Out-Null
$w = $rc.R - $rc.L; $ht = $rc.B - $rc.T
if ($w -lt 100 -or $ht -lt 100) { Write-Output "BAD $w $ht"; $p.Kill(); exit 1 }
$bmp = New-Object System.Drawing.Bitmap($w, $ht)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$hdc = $g.GetHdc()
[W2]::PrintWindow($h, $hdc, 2) | Out-Null
$g.ReleaseHdc($hdc)
$full = "C:\Users\xmboo\.qwenworkcn\workspace\b9b2fd2e-30db-4dbb-a757-cecdc9c2af7d\outputs\" + $Out
$bmp.Save($full)
$g.Dispose(); $bmp.Dispose()
Stop-Process -Id $p.Id -Force
Write-Output "SAVED $full ${w}x${ht}"
