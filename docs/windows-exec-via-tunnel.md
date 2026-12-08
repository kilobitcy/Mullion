# 运行手册:节点上的 Claude Code 经 Mullion 隧道在 Windows 上执行

> 2026-12-07。曾考虑做成 Mullion 一级功能,实测后否掉,理由与数据见 ADR-015。
> 本手册 + `scripts/win-exec/` 是定案的交付物,Mullion 侧只有 F401:远程转发隧道可勾选「联动本机 OpenSSH 服务」(设计见 `docs/superpowers/specs/2026-12-08-f401-tunnel-linked-sshd-design.md`)。

## 这是什么

Claude Code 跑在远端节点,用户在 Windows 11 上用 Mullion 连着它。按本手册装配后,节点上可以:

```bash
win run 'cargo build --release'          # 在 Windows 上执行 PowerShell,输出/退出码原样回来
scp win:C:/work/target/a.exe .           # 文件走 scp/sftp
win launch C:\work\target\a.exe          # 在用户桌面上起 GUI,返回 PID
win shot 12345 > a.png                   # 截那个窗口(或不带 PID 截全部显示器),Claude 可直接读图
win windows / win close 12345            # 看窗口 / 关窗口
```

```
节点                                     Windows
win/ssh ─► 127.0.0.1:2222 ══Mullion -R══► 127.0.0.1:22 sshd(Session 0)─► PowerShell
                                                       └─ 一次性交互式计划任务 ─► 用户桌面(截屏/GUI)
```

## ⚠ 先读:这等于把 Windows 账户交给节点

- 隧道开着时,节点能以你的身份执行任意程序,**能读出 Mullion 保存的全部密码和私钥**
  (DPAPI 同用户可解;主密码方案下运行中的 Mullion 内存里也有明文密钥)。
- **关掉隧道不能撤销已经发生的事**:持久化(计划任务、Run 键)、已读走的凭据都还在。
- 节点被攻破、或节点上的 Claude Code 被 prompt injection 劫持,都等于这台 Windows 被攻破。
- 收回执行权 = 在 Mullion 隧道列表里**停掉这条隧道**:先断隧道(本机侧 socket 一起断),再停 sshd(sshd 只听 127.0.0.1,外面够不着)。
  联动 sshd 的隧道不能勾自动启动(两者互斥)。
- 节点拿到的是**管理员令牌**(实测 High Mandatory Level),不是受限令牌。隧道断线自动重连时,sshd 权限会自动恢复。

## 一键开启(F402,首选路径;待实机验收)

**怎么开(仅 Windows 版 Mullion)**:在已连上且已保存为会话的 pane 的**标题条**上点右键(终端区右键仍是粘贴)→「开启 Windows 连接」→ 首次对该节点弹确认框(回车 = 取消,只能鼠标点「我了解风险,开启」;确认按节点记在本机,不进迁移包/云备份)→ 首次再过一次 UAC → 成功后标题条出现图标、状态栏显示计数,底部卡片可「复制文字」(加进节点的 CLAUDE.md)。关闭/取消同在该右键菜单。窗格断线或 Mullion 退出即断开,不自动恢复。

在 Mullion 里对 pane 右键「开启 Windows 连接」即可,下面「装配」一节的手工步骤降为备选。涉及脚本的变化(C1 已落地、C2/C3 接线后生效):

- `win-setup.ps1` 新增 `-NodeTag`(公钥标记 `mullion-win:<NodeTag>`,每节点一行互不覆盖)、`-GrantSid`(SDDL 授给 Mullion 运行账户,提权身份不符则拒绝)、`-AuthorizeOnly`(只登记公钥,要求 sshd 已装)。两条路径都会用 `icacls` 给当前用户加 `ssh_host_ed25519_key.pub` 的只读:这个文件由 sshd(SYSTEM)生成,ACL 只有 SYSTEM/Administrators,普通权限的 Mullion 读它会得「拒绝访问 (os error 5)」(0.1.153 实报);Mullion 探测到读不了就先提权一次。一键路径由 Mullion 经 `-EncodedCommand` 提权运行,脚本不落盘;手工 `-File -PubKey ...` 旧用法仍可用。
- `win-teardown.ps1` 删除所有 `mullion-win` / `mullion-win:<tag>` 标记的公钥。
- 节点侧 `win` 默认读 `~/.ssh/mullion-win.config`(`WIN_SSH_CONFIG` 可覆盖),新增 `win get <远端> [本地]` / `win put <本地> [远端]`,取代裸 `scp win:`。
- C2(开启流程编排)已落地:`win_open` 状态机 + `win_host`(提权 `ShellExecuteExW runas`、现编辅助件)+ `win_run`(节点 exec)+ App 接线;UI 入口见上(C3)。无会话记录的连接(CLI 直连/快速连接)暂不支持;Windows 用户名限 ASCII;提权已发出后取消只是停止等待,装配可能仍在后台完成。
- 以上 PowerShell 与 Windows 侧 Rust 改动未经解析器/实机验证,见 Release 人工验收清单。

## 装配(一次性)

**1. 节点:生成专用密钥**(不要复用节点上已有的密钥)
```bash
ssh-keygen -t ed25519 -N '' -C mullion-win -f ~/.ssh/mullion-win_ed25519
cat ~/.ssh/mullion-win_ed25519.pub
```

**2. Windows:管理员 PowerShell 跑装配脚本**(经 Mullion 文件侧栏把 `scripts/win-exec/` 拿下来)
```powershell
powershell -ExecutionPolicy Bypass -File .\win-setup.ps1 -PubKey "<上一步的公钥>"
```
它装 OpenSSH Server、只听 `127.0.0.1`、禁口令、服务设**手动**启动、授权当前用户启停它(SDDL),装配结束时停掉,最后打印 `User` 与一行
`mullion-win ssh-ed25519 AAAA…` 主机公钥。sshd 平时是停着的,由第 3 步那条隧道启停。

**3. Mullion:建隧道**。会话管理器 → 隧道 → 新建:远程转发(-R),经由连到该节点的会话,
远端侦听 `2222`,目标 `127.0.0.1:22`,勾选**联动本机 OpenSSH 服务**(首次启动会弹一次危险确认),**不勾**侦听所有网卡(联动与自动启动互斥)。隧道行只在名称后标注「(联动 sshd)」,不显示 sshd 状态;sshd 的启停结果(已启动 / 原本就在运行、不归 Mullion 管 / 已停掉)用 toast 报出。

**4. 节点:ssh 配置 + 钉死主机公钥**
```bash
echo 'mullion-win ssh-ed25519 AAAA…(第 2 步打印的那行)' > ~/.ssh/known_hosts_mullion_win
cat >> ~/.ssh/config <<'EOF'
Host win
  HostName 127.0.0.1
  Port 2222
  User <第 2 步打印的 User>
  IdentityFile ~/.ssh/mullion-win_ed25519
  IdentitiesOnly yes
  HostKeyAlias mullion-win
  UserKnownHostsFile ~/.ssh/known_hosts_mullion_win
  StrictHostKeyChecking yes
  BatchMode yes
EOF
```
- `HostKeyAlias` + 独立 known_hosts + `StrictHostKeyChecking yes`:隧道断开的间隙,节点上任何
  本地进程都能抢先占住 2222 冒充 Windows;钉死主机公钥后冒充者会被拒。不碰你原有的 known_hosts。
- 写 `127.0.0.1` 不写 `localhost`:`-R` 只绑了 IPv4,`localhost` 可能先解析到 `::1`。

**5. 节点:装辅助件并放上 PATH**
```bash
ln -s <仓库>/scripts/win-exec/win ~/.local/bin/win
win install          # 把 MullionWin.dll / desktop.ps1 装到 Windows 的 %LOCALAPPDATA%\mullion-win
win run 'Write-Output ok'
```

**6. 告诉 Claude Code**(节点上项目的 `CLAUDE.md`)
```markdown
## Windows
需要在 Windows 上构建/运行/看界面时用 `win`(`win` 不带参数看用法)。命令是 PowerShell。
- 起 GUI 用 `win launch`,看效果用 `win shot <PID> > /tmp/x.png` 再读图。
- 文件用 `scp win:C:/path/file .`。
- 每次 `win` 调用都要重新握手:多条独立命令写成一段脚本,一次 `win run` 执行;输出可能很长的命令自己过滤(如用 `Select-Object -Last` 只取末尾若干行)。
- 隧道没开时 `win` 会连不上,这时直接告诉我,不要尝试别的途径。
```

## 实测事实(2026-12-07,手工操作所得,不含 F401 新装配脚本的 SDDL 授权与 Mullion 联动启停;局域网节点 → Win11 build 26300 / OpenSSH 9.5p2 / PowerShell 5.1,PowerShell 7 也装着但默认 shell 是 5.1)

| 项目 | 结果 |
|---|---|
| 每条 `win run` 耗时 | ≈0.75 s(局域网;大头是 PowerShell 启动)。高延迟链路再加约 3 个 RTT 的握手 |
| scp 20 MB | 上 1.6 s / 下 2.1 s,sha256 一致 |
| 中文 | 默认 GBK → 节点乱码;`win` 已强制 UTF-8,PowerShell 报错与 `cmd /c echo 中文` 均正确 |
| 退出码 | 裸 ssh 下原生程序退出码被默认 shell 压成 1;`win run` 原样回传(实测 3/5/0/1) |
| 直接在 ssh 里起 GUI / 截屏 | 不行:进程在 Session 0,Win11 notepad 起来即退;`CopyFromScreen` 报句柄无效 |
| 交互式计划任务 | **无需密码**即可注册,任务跑在用户桌面会话;`win launch`/`win shot` 单次约 3~4 s |
| 中断后进程树 | 裸 ssh:sshd **不结束** shell 与子孙,留孤儿。`win run`:看门狗在断连后 3 s 内清掉整棵树(轮询间隔 0.3 s)。看门狗只管 `win run`,裸 ssh/scp/sftp 和 `win launch` 不在范围内 |
| 连接复用 | 开 ControlMaster 时看门狗**失效**(会话进程随连接存活,查 stdout 管道状态也探不到),所以 `win` 强制不复用 |
| 命令正常结束后的常驻进程 | **活不下来**,裸 ssh 也一样(Windows sshd 自己清)。adb server / gradle daemon 之类要常驻就用 `win launch` |
| 窗口截图 | `PrintWindow`,被别的窗口挡住也能截到自身内容;最小化是黑图 |
| 受限令牌启停 sshd | 手工 `sc.exe sdset` 授权后,普通权限(受限令牌)的进程可启动/停止/查询 sshd(**新 `win-setup.ps1` 自动授权这一步尚未实机跑过**) |
| 停 sshd 不断已有会话 | 停服务后已建立的会话仍在 |
| 停隧道 | 会话立即断开,`win run` 起的进程树被看门狗清掉 |
| 商店版应用 | `win launch notepad.exe` 返回的 PID 是启动壳,没有主窗口;用 `win windows` 找真窗口 |

## 未验证 / 已知限制

- **高延迟代理链路**(本项目主场景)下的手感与吞吐:未测,只测了局域网。
- 锁屏或未登录桌面时,`win shot`/`win launch` 会 30 s 超时(退出码 2)。截到的是不是锁屏画面未测。
- 计划任务拉起 `desktop.ps1` 用的是 `conhost --headless`,是否在所有 Win11 版本上都不闪窗未逐一验证。
- 看门狗把 shell 自身放进 Job;若 shell 已在一个不允许嵌套的 Job 里,`win` 会在 stderr 告警
  `watchdog off`,此时中断不清树。
- **`win-setup.ps1` / `win-teardown.ps1` 的 SDDL 授权与还原、Mullion 联动启停 sshd 均未经解析器与实机验证,首次运行需人工确认。**
- **日常登录账户须在本机管理员组,且以该账户「以管理员身份运行」脚本。** 脚本授权的是提权进程的身份;若日常账户是标准用户、经 UAC 输入另一管理员账户凭据提权,授权会给错人,Mullion 恒报错误 5(脚本检测到身份不一致会直接中止;RDP 下取不到登录用户则只警告)。
- Mullion 崩溃后由其他实例补停 sshd,最长约 60 秒(心跳宽限 45s + 轮询 15s)。
- 系统更新重置服务权限后,启动隧道会报「无权启停 sshd」,重跑 `win-setup.ps1` 即可。
- PowerShell 命令行有约 32K 字符上限,脚本经 base64 后膨胀约 1/3;超长脚本请先 scp 过去再执行。

## 撤销

Windows 管理员 PowerShell:`.\win-teardown.ps1`(加 `-Uninstall` 连 OpenSSH Server 一起卸)。
它先还原 sshd 服务权限(SDDL),再停掉并禁用 sshd、还原 `sshd_config`、删掉带 `mullion-win` 标记的公钥、收回主机公钥文件的只读授权、删辅助件与残留计划任务。
节点侧删 `~/.ssh/config` 的 `Host win` 段、`~/.ssh/known_hosts_mullion_win`、`~/.ssh/mullion-win_ed25519*`。
Mullion 里删掉那条隧道。
