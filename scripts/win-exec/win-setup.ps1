# 节点经 Mullion 隧道在本机执行 —— Windows 侧装配(管理员 PowerShell 运行)
# 用法一(手工): powershell -ExecutionPolicy Bypass -File .\win-setup.ps1 -PubKey "ssh-ed25519 AAAA..." [-NodeTag 0123abcd] [-GrantSid S-1-5-21-...] [-AuthorizeOnly]
# 用法二(Mullion 一键开启,F402):win_link::elevated_script 把本文件正文包成 `& { <本文件> } -PubKey $PubKey -NodeTag ...`,
#   参数由前置变量赋值给出,经 powershell -EncodedCommand 提权运行(脚本不落盘)。所以 param 块之前只许有注释、参数不能 Mandatory
# 做的事:装 OpenSSH Server → 只听 127.0.0.1、禁口令 → 登记节点公钥 → 服务设为手动 → 授权当前用户启停 sshd(SDDL)并停掉,由 Mullion 联动隧道(F401)启停
# -NodeTag:公钥标记为 mullion-win:<NodeTag>,同标记替换、不动其他节点的行;缺省(手工旧用法)用旧标记 mullion-win
# -GrantSid:SDDL 授给这个 SID(Mullion 进程的用户),当前提权身份必须就是它;缺省走「交互登录用户」启发式
# -AuthorizeOnly:只登记公钥并给当前用户加主机公钥文件的只读(要求 sshd 服务已装),不碰服务、配置、防火墙、SDDL
# 失败时显示原因、等回车后以退出码 1 结束;成功以退出码 0 结束
# 撤销:同目录 win-teardown.ps1。运行手册:docs/windows-exec-via-tunnel.md
param([string]$PubKey, [string]$NodeTag = '', [string]$GrantSid = '', [switch]$AuthorizeOnly)
$ErrorActionPreference = 'Stop'

# 登记公钥:管理员组用户 sshd 只认 administrators_authorized_keys,普通用户认 ~\.ssh\authorized_keys,两处都写。
# 先删结尾为同一标记的旧行(同节点重装)再追加;其他标记的行原样保留。读调用方的 $Marker、$line
function Register-NodeKey {
    $adminKeys = Join-Path $env:ProgramData 'ssh\administrators_authorized_keys'
    $userSsh = Join-Path $env:USERPROFILE '.ssh'
    New-Item -ItemType Directory -Force $userSsh | Out-Null
    foreach ($f in @($adminKeys, (Join-Path $userSsh 'authorized_keys'))) {
        $keep = @()
        if (Test-Path $f) { $keep = @(Get-Content $f | Where-Object { $_ -notlike "* $Marker" }) }
        Set-Content -Path $f -Value ($keep + $line) -Encoding ascii
    }
    icacls $adminKeys /inheritance:r /grant 'Administrators:F' /grant 'SYSTEM:F' | Out-Null
}

# 主机公钥文件由 sshd(SYSTEM)生成,ACL 只有 SYSTEM/Administrators;普通权限的 Mullion 要读它钉进节点 known_hosts,
# 给当前用户加只读(公钥本就发给每个连得上的人)。读调用方的 $meSid
function Grant-HostPubRead {
    $hostPub = Join-Path $env:ProgramData 'ssh\ssh_host_ed25519_key.pub'
    if (Test-Path $hostPub) {
        icacls $hostPub /grant "*${meSid}:R" | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "给主机公钥加读权限失败: $LASTEXITCODE" }
    }
}

try {
    $isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    if (-not $isAdmin) { throw '请用「以管理员身份运行」的 PowerShell 执行' }
    if (-not $PubKey) { throw 'PubKey 必填' }
    # 防御纵深:与 Rust 侧 win_link 同口径再校验一次(区分大小写、整串;.NET 的 $ 会放过结尾换行,故用 \z)
    if ($NodeTag -and $NodeTag -cnotmatch '^[0-9a-f]{8}\z') { throw "NodeTag 不合法: $NodeTag" }
    if ($GrantSid -and $GrantSid -cnotmatch '^S-1-[0-9]+(-[0-9]+)+\z') { throw "GrantSid 不合法: $GrantSid" }
    if ($NodeTag) { $Marker = "mullion-win:$NodeTag" } else { $Marker = 'mullion-win' }

    # SID 前提:授权的是本提权进程的身份。若日常账户是标准用户、经 UAC 输入另一管理员凭据提权,会授权给错人
    $meSid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    if (-not $GrantSid) {
        $me = [Security.Principal.WindowsIdentity]::GetCurrent().Name
        $console = (Get-CimInstance Win32_ComputerSystem).UserName   # RDP 会话下可能为空
        if ($console) {
            if ($console -ne $me) { throw "提权进程身份($me)不是交互登录用户($console):授权会给错人,Mullion 将恒报错误 5。请用日常登录账户(须在本机管理员组)『以管理员身份运行』本脚本" }
        } else { Write-Warning '取不到交互登录用户(可能是 RDP 会话),跳过身份一致性检查;请确认当前就是日常登录账户' }
    } elseif ($meSid -ne $GrantSid) {
        # 后面写的 $env:USERPROFILE\.ssh 是提权账户的,会写错地方
        throw "提权账户($meSid)与 Mullion 运行账户($GrantSid)不是同一个人:公钥会登记到别人的用户目录、启停权会授给错人。请在 UAC 里用运行 Mullion 的账户(须在本机管理员组)确认"
    }
    $parts = $PubKey.Trim() -split '\s+'
    if ($parts.Count -lt 2 -or $parts[0] -notmatch '^(ssh-|ecdsa-)') { throw "不像一把 OpenSSH 公钥: $PubKey" }
    # 注释字段统一换成标记,撤销时按它删
    $line = "$($parts[0]) $($parts[1]) $Marker"

    if ($AuthorizeOnly) {
        if (-not (Get-Service sshd -ErrorAction SilentlyContinue)) { throw '本机没有 sshd 服务:-AuthorizeOnly 只登记公钥,请先全量装配' }
        Register-NodeKey
        Grant-HostPubRead
        Write-Host "公钥已登记(标记 $Marker);服务、配置、防火墙、SDDL 均未改动"
    } else {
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
        # 放在文件最前面:sshd 多数选项先到先得,且必须在任何 Match 块之前。
        # 配置标记是整机一份,固定用 mullion-win(不随 NodeTag 变),Mullion 据它判断配置是否由自己装配
        $head = "# mullion-win BEGIN`r`nListenAddress 127.0.0.1`r`nPasswordAuthentication no`r`n# mullion-win END`r`n"
        Set-Content -Path $cfg -Value ($head + (Get-Content $bak -Raw)) -Encoding ascii -NoNewline
        Write-Host '[2] sshd_config: 只听 127.0.0.1、禁口令(原文件备份为 sshd_config.mullion-bak)'

        # 3. 登记公钥
        Register-NodeKey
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
        # 有 GrantSid 时上面已确认它就是当前身份
        if ($GrantSid) { $sid = $GrantSid } else { $sid = $meSid }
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
        Grant-HostPubRead
        Write-Host '[4] sshd 已授权给当前用户启停,当前已停止;由 Mullion 的联动隧道启停'

        # 手工路径用;一键路径由 Mullion 自己读主机公钥文件,不依赖这段输出
        Write-Host ''
        Write-Host '==== 节点侧要用的三样 ===='
        Write-Host "User: $env:USERNAME"
        Write-Host ("监听(停服务前的配置,应只有 127.0.0.1): " + $listen)
        Write-Host "主机公钥(写进节点 known_hosts,前缀 mullion-win):"
        $hk = ((Get-Content (Join-Path $env:ProgramData 'ssh\ssh_host_ed25519_key.pub') -Raw).Trim() -split '\s+')[0..1] -join ' '
        Write-Host "mullion-win $hk"
    }
} catch {
    Write-Host "装配失败: $_" -ForegroundColor Red
    $null = Read-Host '按回车关闭'
    exit 1
}
exit 0
