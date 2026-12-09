# F402 一键开启 Windows 连接 —— 设计

> 2026-12-08 brainstorm 定案;同日经独立复核后修订(复核挖出的 F-1~F-4 与边界情况已逐条落进下文,见末节「复核对照」)。
> 前置:F401(隧道联动 sshd)、ADR-015(不自研服务端,执行端是 Windows 自带 sshd)。
> **开工前置**:先实机验收 v0.1.152(F401 联动启停 + `win-setup.ps1` SDDL 授权),F402 全部建在这两样上。
> 本功能把运行手册 `docs/windows-exec-via-tunnel.md` 第 1~5 步自动化,不改变 ADR-015 的决策。

## 目标

在 Mullion(Windows 版)里对任意 pane 右键「开启 Windows 连接」:让**该 pane 所在节点**上的 Claude Code
能用 `win run/launch/shot/get/put …` 在**运行这个 Mullion 的 Windows** 上执行程序;关闭即收回执行权。
用户不在节点或 Windows 上手敲任何命令(首次装配 / 接入新节点各点一次 UAC「是」)。

## 已定的取舍

| 问题 | 定案 |
|---|---|
| Windows 首次装配 | Mullion 内嵌 `win-setup.ps1`,经 UAC 提权跑;之后启停 sshd 不再提权(SDDL) |
| 生命周期 | 跟随节点:该节点还有已连接的 pane 就保持;集合空了即关。重开 Mullion 默认关闭 |
| 断线 | 隧道自身断开即关,**不自动重拨、重连后不自动恢复**(ADR-015 复核结论) |
| 告知 Claude Code | 不自动写 CLAUDE.md;开启成功的提示里附可复制文字 |
| 节点密钥 | 每节点一把,节点上生成、私钥不离开节点;新节点首次开启再弹一次 UAC 登记公钥 |
| 隧道形态 | **隐藏隧道**:不进隧道库/隧道列表/迁移包/云备份;但进运行表,与库里隧道共用 F401 全部机制(下节) |
| 节点侧 ssh 配置 | **独立文件** `~/.ssh/mullion-win.config`,不碰 `~/.ssh/config`;`win` 默认用它,裸 `scp win:` 不再可用,改用新增的 `win get/put` |

否掉的方案:`-R` 挂在 pane 自己的连接上(多 pane 时关掉发起 pane 即断,且违反 ADR-010)。
「库里普通隧道 + 右键编排」复核推荐过,用户选择保留隐藏隧道(不污染隧道列表),代价是下一节的接入工作。

## 1. 隐藏隧道如何接入 F401 机制(复核 F-1)

**原则:隐藏隧道与库里隧道走同一条启动核心、同一张运行表、同一个停止漏斗;区别只在「记录从哪来」和「对账豁免」。**

- **id 空间**:`TunnelId` 最高位为 1 的区间保留给隐藏隧道:`id = 1<<63 | (hash(节点键) & (1<<63 - 1))`。
  - 由节点键**确定性**导出:本机另一实例读 F338 状态文件看到同一 id,就知道是同一节点(跨实例发现,无需改状态文件格式)。
  - 库侧守护:`mullion-store` 新建/导入隧道时 id 永不落进保留区(max+1 分配之外,导入包里带保留区 id 的记录拒收)。纯单测。
- **启动核心**:把现有 `start_tunnel(id)` 拆成「从库取记录」+ `start_tunnel_with(record)` 核心;隐藏隧道在内存里构造
  `TunnelRecord`(Remote、`link_host_sshd = true`、新增的 `end_on_disconnect = true`)直接调核心。
  F401 的源码守护(闸在可失败步骤之后、认领失败即停、sink 捕获本轮凭据)改钉在核心函数上,两条入口都被覆盖。
- **运行表与对账**:隐藏隧道 `insert` 进 `self.tunnels`;`running_but_gone_from_store` 豁免保留区 id(纯函数改判据 + 单测)。
  另由 `win_link` 自己的周期对账兜底:保留区 id 在运行表里、但 `win_link` 不认识 → 停掉。
- **发布**:`publish_tunnel_state` 本来就发布运行表,隐藏隧道带 sshd 位自然发出,别的实例 `others_live` 计入,不会误停 sshd。
- **退出收口**:`wrap_up_before_exit` 遍历运行表快照,自然包含。
- **终态**:「断即终止」的隧道断开后终态**写死为 `Failed`**(只有 `Failed` 经 sink 交回凭据;否则账本恒 >0、sshd 永不停)。
  在 `mullion-ssh` 的 `spawn_tunnel` 监管循环加 `end_on_disconnect` 选项:**任何**失败(含首拨失败、远端拒绝、Running 之后断开)→ 发 `Failed` 并退出,不退避重拨。
- **可见性**:pane 标题条标记(自绘图标,T9;F403 起改为三按钮组左侧的可点击连接图标,按节点显示)+ **状态栏**常显「Windows 连接 N」(复核:不能只靠 pane,切走标签就看不见)。
  状态栏隧道计数改为统计运行表,而非只数库里的记录。

## 2. 开启流程(复核 F-2/F-3 后重排)

**入口**:pane 右键「开启 Windows 连接 / 取消开启 / 关闭 Windows 连接」,仅 `cfg(windows)`。F403 起另有标题条连接图标(点击开启/取消/关闭),两个入口同一条动作。
**全程不阻塞事件循环**(T3/T7):各步在 `_runtime` 上跑,结果经 `UserEvent` 回到 App;状态机在 `win_link` 里,纯函数可单测。
任一步失败:撤回已做部分(已起的隧道走停止漏斗,sshd 由 F401 回收),提示条写明失败在哪一步、原因原文。

0. **节点键**:取 pane 当前连接的**最终一跳** `(host, port, user)` 规范化后的串(复核:session id 对 CLI 直连为 None,且直连/代理两条会话指同一节点)。
   换节点(`rehost_pane`)= 从旧键集合移出、不自动加入新键。
1. **危险确认**:F402 专用文案(明确写「断线后不会自动恢复」;复核:F401 文案与此相反),主语是节点名 + 节点键。
   **按节点记**(本机文件,不进迁移包/云备份):对新节点必问;回车 = 取消、确认钮只能鼠标点(沿用 F401 确认框的键盘隔离实现)。
2. **节点公钥**(exec 经该 pane 现有连接):无 `~/.ssh/mullion-win_ed25519` 则生成,输出公钥。
   **Rust 侧严格校验**:`^ssh-ed25519 [A-Za-z0-9+/]+={0,2}( .*)?$` 且只取前两段——它要进提权命令行。
3. **Windows 装配检查**(无需提权,SCM):sshd 服务存在、当前用户能以 START|STOP 打开。
   - 服务不存在 → 第 4 步全量装配。
   - 服务存在、但 sshd **正在运行且不是 Mullion 认领的**、且 `sshd_config` 无 Mullion 标记 → **拒绝**,提示「本机已有在用的 OpenSSH 服务,
     一键装配会改它的配置;请按运行手册手动处理」(复核:全量脚本会改监听/禁口令/关防火墙规则,一次 UAC 不足以告知)。
   - 无启停权(错误 5)或配置无标记 → 第 4 步全量装配。
   - 主机公钥文件在但读不了(Win32-OpenSSH 生成时 ACL 只有 SYSTEM/Administrators,0.1.153 实报错误 5)→ 不算失败:
     本可免提权的也走第 4 步 `-AuthorizeOnly`,脚本两条路径都给当前用户加该文件的只读;冲突检查顺延到装配之后。
4. **提权(按需)**:`ShellExecuteExW("runas")` 拉起 `powershell -EncodedCommand <base64>`——**脚本不落盘**
   (复核:临时目录落盘到点「是」之间可被同用户进程替换;脚本 5.8 KB,UTF-16 + base64 约 16 KB,低于 32K 命令行上限)。
   参数随编码脚本一起传:`-PubKey`(已校验)、`-NodeTag`(节点键的短哈希)、`-GrantSid`(**Mullion 进程的用户 SID**,
   取代脚本里「控制台用户」启发式,复核:RDP 下只警告不可靠)。
   - 模式:全量(第 3 步判定)或 `-AuthorizeOnly`(只登记公钥,不碰服务与配置;第 7 步触发)。
   - 提权窗口:失败时 `Read-Host '按回车关闭'` 停住,用户看得见原因;Mullion 读退出码。UAC 点「否」→ 报「已取消」。
   - 首次装 OpenSSH Server 可能数分钟,标题条转圈 + 提示条「正在装配(可能要几分钟)」。此阶段「取消开启」只停止等待,
     **已提权的进程不会被终止**(文案写明)。
   - 公钥标记改为每节点:`mullion-win:<NodeTag>`,按**同标记**替换,不踢其他节点;`win-teardown.ps1` 的匹配同步放宽为
     `mullion-win(:\S+)?$`(复核:原统一标记会互相覆盖)。
5. **Windows 本机辅助件**(无需提权):`desktop.ps1` 与 `MullionWin.cs` 内嵌在 exe;写到 `%LOCALAPPDATA%\mullion-win`,
   在本机起一次普通 PowerShell `Add-Type … -OutputAssembly MullionWin.dll` 现编(复核 F-4:DLL 不是现成产物,Linux 编不出;
   这与原 `win install` 在 Windows 上现编同法,不引入新依赖)。按内嵌内容哈希判断是否需要重写/重编。
6. **起隧道并等 Running**:远端侦听端口从 2222 起**逐个请求**,收到 `RemoteForwardDenied` 顺延(上限 20 个);不做 exec 预探测(复核:有竞态)。
   以隧道 `Running` 事件 + 实际端口为准进入下一步(复核 F-3 / T11:不从调用点起算)。
7. **节点侧装配**(exec,幂等 sh):`mkdir -p ~/.local/bin`,安装 `~/.local/bin/win`(内容内嵌在 exe,随版本更新);
   写 `~/.ssh/mullion-win.config`(`Host win`,端口 = 第 6 步实际端口,带本机 Windows 主机公钥指纹注释)与
   `~/.ssh/known_hosts_mullion_win`。**写文件先写临时文件再 rename**;目标是符号链接时写到链接指向处。
8. **自检**:exec `~/.local/bin/win run 'Write-Output ok'`(**绝对路径**,复核:exec 非登录 shell,PATH 未必含 `~/.local/bin`)。分类处理:
   - `ok` → 「已开启」,提示里附可复制的 CLAUDE.md 文字;若 `~/.local/bin` 是本次新建,追加一句「已在跑的 shell 需重开才能直接用 `win`」。
   - 连接被拒 → sshd 尚未监听,每 1 s 重试,上限 15 s。
   - `Permission denied (publickey)` → 本节点公钥未登记(复核 F-2:未提权读不了 `administrators_authorized_keys`,所以「先试再分类」)
     → 第 4 步 `-AuthorizeOnly` → 重试自检一次。
   - 主机公钥不符 / 其他 → 失败,原文报出。

## 3. 生命周期与关闭

**状态**:新模块 `win_link`,键 = 节点键;每键记:状态(开启中[步骤]/已开启)、隐藏隧道 id、端口、已连接 pane 集合。纯函数可单测。

**集合口径**(复核:原 spec「pane 连着就保持」与「会话断开即关」矛盾):pane 处于已连接 → 在集合;
pane 关闭 / 进入断线重连 / 换节点 / 所在标签关闭 → 移出。**集合空 → 关**。重连成功的 pane 不自动回到集合、也不自动开启。

**关闭入口**全部走漏斗 `win_link_stop(node)`,内部调现有 `stop_tunnel`(→ F401 `retire`:先断隧道,再按跨实例判据停 sshd):
1. 右键「关闭 Windows 连接」/「取消开启」;
2. 集合变空(上面任一移出事件);
3. 隐藏隧道 `Failed`(断即终止)→ 提示「Windows 连接已断开」;
4. Mullion 退出(`wrap_up_before_exit` 已覆盖运行表)。

**周期对账**(F401 教训:漏斗守护拦不住「该停的入口没调」):节点键集合为空而链接仍在 → 停;运行表里有 `win_link` 不认识的保留区 id → 停。

**节点侧不清理**:配置文件、`win`、密钥保留,下次复用。执行权开关只看隧道 + sshd。

**冲突**:
- `~/.ssh/mullion-win.config` 记录的是另一台 Windows 的指纹,且其端口在节点上有人在听 → 拒绝「该节点已连着另一台 Windows」;端口无人听 → 视为残留,覆盖。
- 本机另一实例已对同一节点开着(状态文件里看到同一保留区 id 且非 Failed)→ 拒绝「已由另一窗口开启」。
- 节点 `~/.ssh/config` 里手工写过的 `Host win`:因为改用独立配置文件,不冲突(`win` 默认 `-F ~/.ssh/mullion-win.config`;
  `WIN_SSH_CONFIG` 仍可覆盖)。

**会话无法独立拨号**:隐藏隧道独占新连接(ADR-010),会话没存口令或需要交互认证时拨不出去 → 第 6 步失败,原文报出(不做特殊处理)。

### C2 落地补记

- 删会话**不**收链接:pane 不随会话关,链路保持到 pane 关闭,无泄漏。
- 无会话记录(`HostConn.session_id == None`)的连接不支持开启(隐藏隧道按 session_id 拨号)。
- 提权装配/现编辅助件进程内互斥;全量/仅授权拿到锁后重探再定模式。
- 后续事项:节点键与隧道拨号口径对账、端口顺延代价(`AllowTcpForwarding no` 会连拨 20 次)、`Stage::Tunnel` 无自身期限、辅助件 DLL 校验、非 ASCII Windows 用户名。

## 4. `win` 脚本改动

- 默认配置文件:`~/.ssh/mullion-win.config` 存在则 `-F` 它。
- 新增 `win get <远端路径> [本地]`、`win put <本地> [远端路径]`(内部 `scp -F …`),取代裸 `scp win:`。
- `win install` 保留(手工装配路径仍可用),一键路径不再调用它。
- 文档:运行手册新增「一键开启」一节为首选路径,手工步骤降为备选。

## 5. 测试与验收

**自动化**:
- `win_link` 状态机:pane 加入/离开、断线、重连、换节点、关标签、退出下的退役判定;守住「重连不自动恢复」「集合空即关」。
- 节点键规范化:直连与经代理同一最终一跳 → 同键;不同 user/port → 不同键。
- 保留区 id:确定性导出;`running_but_gone_from_store` 豁免;store 分配/导入不落保留区。
- 启动核心守护:F401 那组源码守护改钉 `start_tunnel_with`,并新增「`start_tunnel` 与隐藏入口都只经核心」守护。
- `mullion-ssh`:`end_on_disconnect` 的隧道断开后终态 `Failed`、不重发 `tcpip_forward`(假 sshd)。
- 端口顺延:`RemoteForwardDenied` → 下一个端口(假 sshd 拒前 N 个)。
- 节点 sh 脚本幂等:本机 Linux 对临时 HOME 真跑两遍——配置文件内容确定、known_hosts 一行、符号链接目标被写而链接保留。
- 公钥格式校验纯函数(含引号/换行/多段注入用例)。
- 自检输出分类纯函数(ok / 连接被拒 / publickey / host key / 其他)。
- 冲突判据纯函数。
- 漏斗守护 + 周期对账测试。

**仅人工(Release 验收清单)**:UAC + `-EncodedCommand` 全量装配实跑(含首次安装 OpenSSH 的耗时);`-AuthorizeOnly` 接入第二节点;
已有在用 sshd 时被拒;开启后 `win run/shot/launch/get/put`;最后一个 pane 关闭后 sshd 停;断线后不恢复;
另一实例不误停;冲突提示;高延迟链路开启总耗时;`win-teardown.ps1` 删掉所有节点标记的公钥。

## 范围外(YAGNI)

节点侧清理入口;多台 Windows 同时连同一节点;Android;自动写 CLAUDE.md;开启状态跨重启记忆。

## 风险(原样告知用户)

开启期间节点能以用户的**管理员令牌**在这台 Windows 上做任何事,包括读出 Mullion 保存的全部凭据;关闭不能撤销已发生的持久化与已读走的凭据。

## 复核对照(2026-12-08)

| 复核项 | 落点 |
|---|---|
| F-1 隐藏隧道与对账/发布/退出/id 空间冲突 | §1 |
| F-2 未提权判不出缺公钥 | §2 第 8 步「先试再分类」 |
| F-3 端口次序、自检起算点 | §2 第 6→7→8 重排,以 Running 为起点 + 重试 |
| F-4 DLL 非现成产物 | §2 第 5 步本机现编 |
| 确认框文案/主语/按机器只问一次 | §2 第 1 步 F402 专用、按节点记 |
| 启动守护只钉 `start_tunnel` | §1 启动核心 |
| 可见性只在 pane | §1 状态栏 |
| 终态须为 Failed | §1 终态 |
| 节点键口径、换节点、集合口径矛盾 | §2 第 0 步、§3 集合口径 |
| 临时脚本可被替换 | §2 第 4 步 `-EncodedCommand` |
| 公钥进提权命令行 | §2 第 2 步严格校验 |
| 统一标记互相覆盖、teardown 正则 | §2 第 4 步每节点标记 |
| 重配用户原有 sshd | §2 第 3 步拒绝 |
| 耗时、阻塞、取消、失败可见 | §2 第 4 步 |
| 授权对象靠控制台用户 | §2 第 4 步 `-GrantSid` |
| 旧手工 `Host win` / `Host *` / 符号链接 | 独立配置文件 + §2 第 7 步 |
| PATH | §2 第 8 步绝对路径 |
| 端口探测竞态 | §2 第 6 步逐个请求 |
| 被否设计曾不改 `~/.ssh/config` | 改用独立文件,不改 |

## C3 落地补记

- **右键落在 pane 标题条,不在终端区**:终端区右键 = 粘贴(`a_right_click_takes_focus_before_it_pastes_so_the_text_lands_where_you_clicked` 钉着)。抽屉 pane 没有标题条拖动感知,不提供入口。
- **确认漏斗**:隐藏隧道无条件绕过 F401 同意闸,故 `begin_win_open` 是 `start_win_open` 的唯一调用点,先查本机按节点的确认记录(`win-link-consent`,只存 node_tag);确认框回来后先 give 再回漏斗。源码守护逐条变异验证过。
- **成功卡片非模态**:开启要几十秒到几分钟,用户在终端打字,模态会吞键(T8)。
- **已知限制**:阶段提示走 Busy toast,TTL 仅 3 秒,首次 UAC 等待期间提示会先消失;取消与 UAC 点「否」无法区分,统一提示「装配可能仍在后台完成」。
