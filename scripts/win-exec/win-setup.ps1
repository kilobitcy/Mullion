# 节点经 Mullion 隧道在本机执行 —— Windows 侧装配(管理员 PowerShell 运行)
# 用法: powershell -ExecutionPolicy Bypass -File .\win-setup.ps1 -PubKey "ssh-ed25519 AAAA..."
# 做的事:装 OpenSSH Server → 只听 127.0.0.1、禁口令 → 登记节点公钥 → 服务设为手动 → 授权当前用户启停 sshd(SDDL)并停掉,由 Mullion 联动隧道(F401)启停
# 撤销:同目录 win-teardown.ps1。运行手册:docs/windows-exec-via-tunnel.md
param([Parameter(Mandatory)][string]$PubKey)
$ErrorActionPreference = 'Stop'
$Marker = 'mullion-win'

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $isAdmin) { throw '请用「以管理员身份运行」的 PowerShell 执行' }
# SID 前提:授权的是本提权进程的身份。若日常账户是标准用户、经 UAC 输入另一管理员凭据提权,会授权给错人
$me = [Security.Principal.WindowsIdentity]::GetCurrent().Name
$console = (Get-CimInstance Win32_ComputerSystem).UserName   # RDP 会话下可能为空
if ($console) {
    if ($console -ne $me) { throw "提权进程身份($me)不是交互登录用户($console):授权会给错人,Mullion 将恒报错误 5。请用日常登录账户(须在本机管理员组)『以管理员身份运行』本脚本" }
} else { Write-Warning '取不到交互登录用户(可能是 RDP 会话),跳过身份一致性检查;请确认当前就是日常登录账户' }
$parts = $PubKey.Trim() -split '\s+'
if ($parts.Count -lt 2 -or $parts[0] -notmatch '^(ssh-|ecdsa-)') { throw "不像一把 OpenSSH 公钥: $PubKey" }
# 注释字段统一换成标记,撤销时按它删
$line = "$($parts[0]) $($parts[1]) $Marker"

# 1. 安装
$cap = Get-WindowsCapability -Online | Where-Object Name -like 'OpenSSH.Server*'
if ($cap.State -ne 'Installed') {
    Write-Host '[1] 安装 OpenSSH Server(可能要几分钟)...'
    Add-WindowsCapability -Online -Name $cap.Name | Out-Null
} else { Write-Host '[1] OpenSSH Server 已安装' }

# 2. 首次启动生成 sshd_config 与主机密钥,再停掉改配置
$cfg = Join-Path $env:ProgramData 'ssh\sshd_config'
if (-not (Test-Path $cfg)) { Start-Service sshd; Stop-Service sshd }
Stop-Service sshd -ErrorAction SilentlyContinue
$bak = "$cfg.mullion-bak"
if (-not (Test-Path $bak)) { Copy-Item $cfg $bak }
# 放在文件最前面:sshd 多数选项先到先得,且必须在任何 Match 块之前
$head = "# $Marker BEGIN`r`nListenAddress 127.0.0.1`r`nPasswordAuthentication no`r`n# $Marker END`r`n"
Set-Content -Path $cfg -Value ($head + (Get-Content $bak -Raw)) -Encoding ascii -NoNewline
Write-Host '[2] sshd_config: 只听 127.0.0.1、禁口令(原文件备份为 sshd_config.mullion-bak)'

# 3. 登记公钥:管理员组用户 sshd 只认 administrators_authorized_keys,普通用户认 ~\.ssh\authorized_keys,两处都写
$adminKeys = Join-Path $env:ProgramData 'ssh\administrators_authorized_keys'
$userSsh = Join-Path $env:USERPROFILE '.ssh'
New-Item -ItemType Directory -Force $userSsh | Out-Null
foreach ($f in @($adminKeys, (Join-Path $userSsh 'authorized_keys'))) {
    $has = (Test-Path $f) -and ((Get-Content $f -Raw) -match [regex]::Escape($parts[1]))
    if (-not $has) { Add-Content -Path $f -Value $line -Encoding ascii }
}
icacls $adminKeys /inheritance:r /grant 'Administrators:F' /grant 'SYSTEM:F' | Out-Null
Write-Host '[3] 公钥已登记'

# 4. 防火墙入站规则关掉(本来就只听回环,双保险);服务设手动,重启后不会自己起来
Get-NetFirewallRule -Name 'OpenSSH-Server-In-TCP' -ErrorAction SilentlyContinue | Disable-NetFirewallRule
Set-Service sshd -StartupType Manual

# 4b. 只给当前用户加 sshd 的启动/停止/查询权限(RP WP LC LO RC),让普通权限的 Mullion 能启停它
# 假设:sc.exe sdshow 输出以 D:(DACL)开头,D: 与第一个 ACE 之间可能带标志(P/AI/AR 等,如 D:P( 、D:AI( ),可能后接 S:(SACL)段;
# ACE 插在「D:标志」之后、第一个 ( 之前即落在 DACL 最前,标志原样保留,不动 S: 段。
$sddlBak = Join-Path $env:ProgramData 'ssh\sshd.sddl.mullion-bak'
$orig = (sc.exe sdshow sshd | Where-Object { $_ }) -join ''
if ($orig -notmatch '^D:') { throw "sc sdshow 输出不以 D: 开头,不敢改: $orig" }
if (-not (Test-Path $sddlBak)) { Set-Content $sddlBak $orig -Encoding ascii }   # 只备份一次,重跑不会把改过的值当成原值
$sid = ([Security.Principal.WindowsIdentity]::GetCurrent()).User.Value
$ace = "(A;;RPWPLCLORC;;;$sid)"
if ($orig -notlike "*$ace*") {
    $new = $orig -replace '^D:([A-Z]*)\(', ('D:${1}' + $ace + '(')
    if ($new -eq $orig) { throw "SDDL 形态不认识(DACL 为空或无 ACE),不敢改: $orig" }
    sc.exe sdset sshd $new | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "sc sdset 失败: $LASTEXITCODE" }
}
# 停之前先短暂启动,确认实际监听配置(只听 127.0.0.1);停掉之后查不到监听
Start-Service sshd -ErrorAction SilentlyContinue
Start-Sleep -Seconds 1
$listen = (Get-NetTCPConnection -State Listen -LocalPort 22 -ErrorAction SilentlyContinue | ForEach-Object LocalAddress) -join ','
# 交给 Mullion 联动隧道启停:装配结束时停掉,第一次联动启动才算 Mullion 启动的
Stop-Service sshd -ErrorAction SilentlyContinue
Write-Host '[4] sshd 已授权给当前用户启停,当前已停止;由 Mullion 的联动隧道启停'

Write-Host ''
Write-Host '==== 节点侧要用的三样 ===='
Write-Host "User: $env:USERNAME"
Write-Host ("监听(停服务前的配置,应只有 127.0.0.1): " + $listen)
Write-Host "主机公钥(写进节点 known_hosts,前缀 mullion-win):"
$hk = ((Get-Content (Join-Path $env:ProgramData 'ssh\ssh_host_ed25519_key.pub') -Raw).Trim() -split '\s+')[0..1] -join ' '
Write-Host "mullion-win $hk"
