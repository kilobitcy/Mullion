# 桌面会话内的操作。由 `win` 经一次性交互式计划任务拉起 —— ssh 会话在 Session 0,
# 起不了用户看得见的 GUI、也截不了屏(2026-12-07 实测:notepad 起来即退,CopyFromScreen 报句柄无效)。
# 请求从 <Req>.json 读,结果写 <Req>.out,出错写 <Req>.err,最后一定落 <Req>.done。
param([Parameter(Mandatory)][string]$Req)
$ErrorActionPreference = 'Stop'
try {
    $r = Get-Content "$Req.json" -Raw -Encoding UTF8 | ConvertFrom-Json
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    Add-Type -Path (Join-Path $PSScriptRoot 'MullionWin.dll')
    [MullionWin]::DpiAware()
    switch ($r.op) {
        'shot' {
            if ($r.pid) {
                $p = Get-Process -Id $r.pid
                if ($p.MainWindowHandle -eq 0) { throw "进程 $($r.pid) 没有主窗口(商店版应用的 PID 常是启动壳,用 win windows 找真窗口)" }
                $bmp = [MullionWin]::CaptureWindow($p.MainWindowHandle)
            } else {
                $b = [Windows.Forms.SystemInformation]::VirtualScreen
                $bmp = New-Object Drawing.Bitmap $b.Width, $b.Height
                [Drawing.Graphics]::FromImage($bmp).CopyFromScreen($b.Left, $b.Top, 0, 0, $bmp.Size)
            }
            $bmp.Save("$Req.out", [Drawing.Imaging.ImageFormat]::Png)
        }
        'windows' {
            Get-Process | Where-Object MainWindowHandle -ne 0 | ForEach-Object {
                $w = [MullionWin]::WindowRect($_.MainWindowHandle)
                "$($_.Id)`t$($_.ProcessName)`t$($w.Left),$($w.Top),$($w.Right - $w.Left)x$($w.Bottom - $w.Top)`t$($_.MainWindowTitle)"
            } | Set-Content "$Req.out" -Encoding UTF8
        }
        'launch' {
            $a = @{ FilePath = $r.exe; PassThru = $true }
            if ($r.args) { $a.ArgumentList = $r.args }
            if ($r.cwd) { $a.WorkingDirectory = $r.cwd }
            (Start-Process @a).Id | Set-Content "$Req.out"
        }
        'close' {
            # WM_CLOSE,不强杀:有未保存内容的程序会自己弹确认
            [string](Get-Process -Id $r.pid).CloseMainWindow() | Set-Content "$Req.out"
        }
        default { throw "未知操作 $($r.op)" }
    }
} catch {
    "$_" | Set-Content "$Req.err" -Encoding UTF8
} finally {
    New-Item "$Req.done" -ItemType File -Force | Out-Null
}
