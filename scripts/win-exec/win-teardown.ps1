# 撤销 win-setup.ps1 的全部改动(管理员 PowerShell 运行)
# 默认不卸载 OpenSSH Server 本体;要卸载加 -Uninstall
# 授权文件里结尾为 mullion-win 或 mullion-win:<节点标记> 的公钥行全部移除(F402 起每节点一个标记)
param([switch]$Uninstall)
$ErrorActionPreference = 'Continue'
# 先还原服务权限:-Uninstall 删掉服务之后就没有 SDDL 可还原了
$sddlBak = Join-Path $env:ProgramData 'ssh\sshd.sddl.mullion-bak'
if (Test-Path $sddlBak) {
    sc.exe sdset sshd ((Get-Content $sddlBak -Raw).Trim()) | Out-Null
    if ($LASTEXITCODE -eq 0) {
        Remove-Item $sddlBak
        Write-Host '已还原 sshd 服务权限'
        $sddlRestored = $true
    } else {
        # 保留备份,便于手工 sc.exe sdset sshd <备份内容>
        Write-Warning "sc sdset 还原失败(退出码 $LASTEXITCODE),备份保留在 $sddlBak,请手工还原"
    }
} else { $sddlRestored = $true }
Stop-Service sshd -ErrorAction SilentlyContinue
Set-Service sshd -StartupType Disabled -ErrorAction SilentlyContinue
$cfg = Join-Path $env:ProgramData 'ssh\sshd_config'
if (Test-Path "$cfg.mullion-bak") { Move-Item -Force "$cfg.mullion-bak" $cfg }
foreach ($f in @((Join-Path $env:ProgramData 'ssh\administrators_authorized_keys'), (Join-Path $env:USERPROFILE '.ssh\authorized_keys'))) {
    if (Test-Path $f) {
        $keep = Get-Content $f | Where-Object { $_ -notmatch ' mullion-win(:\S+)?$' }
        if ($keep) { Set-Content $f $keep -Encoding ascii } else { Remove-Item $f }
    }
}
# 收回 win-setup 给当前用户加的主机公钥只读
$hostPub = Join-Path $env:ProgramData 'ssh\ssh_host_ed25519_key.pub'
if (Test-Path $hostPub) { icacls $hostPub /remove ('*' + [Security.Principal.WindowsIdentity]::GetCurrent().User.Value) | Out-Null }
Get-ScheduledTask -TaskName 'MullionWin-*' -ErrorAction SilentlyContinue | Unregister-ScheduledTask -Confirm:$false
Remove-Item -Recurse -Force -ErrorAction SilentlyContinue (Join-Path $env:LOCALAPPDATA 'mullion-win')
Remove-Item -Force -ErrorAction SilentlyContinue (Join-Path $env:TEMP 'mullion-win-*')
if ($Uninstall) { Remove-WindowsCapability -Online -Name (Get-WindowsCapability -Online | Where-Object Name -like 'OpenSSH.Server*').Name | Out-Null }
if ($sddlRestored) {
    Write-Host '已撤销:sshd 服务权限还原、sshd 停止并禁用、配置还原、全部节点公钥(mullion-win / mullion-win:<节点>)移除、辅助件与残留计划任务删除'
} else {
    Write-Warning "已撤销其余项,但 sshd 服务权限【未】还原(备份仍在 $sddlBak),请手工处理"
}
