# F402 一键开启 Windows 连接 —— 设计

> 2026-12-08。brainstorm 定案。前置:F401(隧道联动 sshd)、ADR-015(不自研服务端,执行端是 Windows 自带 sshd)。
> 本功能只是把运行手册 `docs/windows-exec-via-tunnel.md` 第 1~5 步自动化,不改变 ADR-015 的决策。

## 目标

在 Mullion(Windows 版)里对任意 pane 右键「开启 Windows 连接」:让**该 pane 所在节点**上的 Claude Code
能用 `win run/launch/shot …` 在**运行这个 Mullion 的 Windows** 上执行程序;关闭即收回执行权。
用户不需要在节点或 Windows 上手敲任何命令(首次装配只需点一次 UAC「是」)。

## 已定的取舍

| 问题 | 定案 |
|---|---|
| Windows 首次装配 | Mullion 内嵌 `win-setup.ps1`,首次开启时经 UAC 提权跑完;之后启停 sshd 不再提权(SDDL 授权) |
| 生命周期 | 跟随节点会话:该节点还有 pane 连着就保持;最后一个 pane 关闭/断开、关标签页、Mullion 退出即关。重开 Mullion 默认关闭 |
| 断线 | 会话或隧道一断就判定关闭,**重连后不自动恢复**,需再点一次(执行权不能「自己回来」,ADR-015 复核结论) |
| 告知 Claude Code | **不自动写** CLAUDE.md;开启成功的提示里附一段可复制文字 |
| 节点密钥 | 每个节点一把(节点上生成,私钥不离开节点);新节点首次开启需再弹一次 UAC 写 `administrators_authorized_keys` |
| 实现方案 | 每节点一条**隐藏的**联动隧道(不进隧道库、不进隧道列表、不进迁移包/云备份),按 pane 引用计数 |

否掉的方案:往隧道库写一条普通联动隧道(独立生命周期与「跟随节点」冲突;进迁移包可绕过危险确认);
`-R` 挂在 pane 自己的连接上(多 pane 时关掉发起 pane 即断,且违反 ADR-010 隧道独占连接)。

## 1. 开启流程

**入口**:pane 右键菜单「开启 Windows 连接 / 关闭 Windows 连接」,仅 `cfg(windows)` 出现。
开启后该节点所有 pane 的标题条显示一个标记(自绘图标,不用非 GBK 字形,T9)。

点「开启」后依次执行;任一步失败则撤回已做的部分(已起的隧道/sshd 走 F401 回收),提示条报具体哪步失败:

1. **危险确认**:复用 F401 确认框(`ui::host_sshd_consent`),按机器只问一次;回车 = 取消。
2. **Windows 装配检查**(无需提权):sshd 服务存在、当前用户有启停权(SCM 打开带 START|STOP 不报错误 5)、
   `sshd_config` 含 Mullion 标记。缺任一项 → 进入第 3 步的提权分支。
3. **提权一次(按需)**:把内嵌的 `win-setup.ps1` 写到临时目录,`ShellExecuteExW("runas")` 拉起并等其退出。
   本次需要授权的节点公钥经参数传入(脚本按标记追加/替换 `administrators_authorized_keys` 中该行,不碰其他行)。
   - 装配已完成、仅缺本节点公钥时也走这一步(脚本新增 `-AuthorizeOnly` 开关:只写公钥,不碰服务与配置)。
   - 用户在 UAC 点「否」→ 报「已取消」,不算错误。
   - 主机公钥直接读本机 `%ProgramData%\ssh\ssh_host_ed25519_key.pub`,User 取当前进程用户;不解析脚本输出。
   - 先后顺序:节点公钥要先拿到(第 4 步的取公钥部分先跑),再提权。
4. **节点侧**(经该 pane 现有连接 `mullion_ssh::exec`,一段幂等 sh 脚本,分两次调用):
   - a. 取公钥:无 `~/.ssh/mullion-win_ed25519` 则 `ssh-keygen` 生成,输出公钥。
   - b. 装配:安装 `~/.local/bin/win`(内容内嵌在 exe 里,随版本更新)、写 `~/.ssh/known_hosts_mullion_win`、
     在 `~/.ssh/config` 维护一段**带开始/结束标记**的 `Host win`(只替换标记之间,段外字节不变;
     标记段内记录发起方 Windows 主机公钥指纹,供冲突检测)。端口用第 6 步拿到的实际端口。
5. **Windows 本机辅助件**:Mullion 就在这台 Windows 上,直接把 `desktop.ps1` / 辅助 DLL 写到
   `%LOCALAPPDATA%\mullion-win`(取代原 `win install` 绕节点一圈)。
6. **起隧道**:节点端口从 2222 起找空闲端口(exec 探测),`-R 127.0.0.1:<port> → 127.0.0.1:22`,联动 sshd(F401 机制)。
7. **自检**:节点上 exec `win run 'Write-Output ok'`,输出 `ok` 才报「已开启」;提示里附一段可复制的 CLAUDE.md 文字
   (内容同运行手册第 6 步)。

开启全程可能 10 s 以上(UAC + 多次 exec + 自检,高延迟链路),期间标题条转圈,右键菜单显示「取消开启」。

## 2. 生命周期与关闭

**状态**:新模块 `win_link`,挂在 App 上,键 = 节点身份(与 pane 的会话/拨号票据同一口径,同一节点同一键)。
每键记:状态(开启中/已开启)、隧道 token、节点端口、引用它的 pane 集合。引用计数与「该不该退役」判定为纯函数,可单测。

**关闭入口**全部走一个漏斗 `win_link_stop(node)`,内部复用 F401 `retire`(先断隧道,再按跨实例判据停 sshd):
1. 右键「关闭 Windows 连接」;
2. 该节点最后一个 pane 关闭,或会话断开(进入 F128 重连即关;重连成功不恢复);
3. 关标签页 / 关窗口;
4. Mullion 退出(`wrap_up_before_exit`)。

另加**周期对账**:节点已无 pane 而链接仍在 → 强制退役(F401 教训:漏斗守护拦不住「该停的入口没调」)。

**断线**:WinLink 隧道**不自动重拨**(`spawn_tunnel` 监管循环需要一个「断即终止」选项);隧道断即判关闭,提示「Windows 连接已断开」。

**节点侧不清理**:`Host win` 段、`win`、密钥保留,下次开启复用。执行权开关只看隧道 + sshd。

**冲突**:
- 节点上 `Host win` 段记的是另一台 Windows 的指纹,且其端口有人在听 → 报「该节点已连着另一台 Windows」,不抢。
  对方端口没人听 → 视为残留,覆盖。
- 本机另一个 Mullion 实例已对该节点开着 → 沿用 F338 状态文件发现,报「已由另一窗口开启」。

**可见性**:标题条标记;右键菜单文字随状态切换(开启 / 取消开启 / 关闭)。

## 3. 测试与验收

**自动化**:
- `win_link` 状态机:pane 加入/离开、断线、重连、关标签、退出下的退役判定;守住「重连不自动恢复」。
- 节点 sh 脚本幂等:本机 Linux 对临时 HOME 真跑两遍——标记段只一份、段外字节不变、known_hosts 只一行。
- `administrators_authorized_keys` 合并纯函数:按标记追加/替换、不碰其他行(若放在 ps1 里做,则只能人工验,标注)。
- 冲突检测判据纯函数。
- 漏斗守护(四入口都走 `win_link_stop`)+ 周期对账测试。
- `mullion-ssh`:「断即终止」隧道在断线后不重发 `tcpip_forward`(假 sshd)。
- 端口选择:2222 被占时顺延。

**仅人工(Release 验收清单)**:UAC + 内嵌 `win-setup.ps1` 实跑(脚本从未实机跑过,最大风险);开启后 `win run/shot/launch`;
关最后一个 pane 后 sshd 停;断线后执行权不回来;第二台节点再弹一次 UAC;冲突提示;高延迟链路开启总耗时。

## 范围外(YAGNI)

节点侧清理入口;多台 Windows 同时连同一节点;Android;自动写 CLAUDE.md;开启状态跨重启记忆。

## 风险(原样告知用户)

开启期间节点能以用户的**管理员令牌**在这台 Windows 上做任何事,包括读出 Mullion 保存的全部凭据;关闭不能撤销已发生的持久化与已读走的凭据。
