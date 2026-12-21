# F412 设备多线路 R3:重连重新选路 + 同机校验

> 上位设计:`docs/superpowers/specs/2026-12-17-device-routes-design.md`(§5 选线路、§7 R3)。
> 本文只记 R3 的落地决定;与上位设计冲突处以本文为准,并已回写上位设计。
> 修订(2026-12-21,复核后):原稿含「固定线路 + 错误卡片『改走下一条』」,经复核按钮一半会出静默错误,
> 用户拍板整体移到 R4(F413),R3 收窄为纯行为层。被否方案与理由见 §1 E4/E5。

## 0. 现状(v0.1.166)

- 隧道:监管循环每次退避重连都调 `connect_via`,**已按线路重选**,本片不动。
- `HostConn` 两个生产点:首次连接 `accept_connect_ok`;换节点 / F162 跨机恢复非主叶子 `on_pane_rehosted`(经 `spawn_rehost_on`,同样走 `connect_via`)。两者都只把**选中那一条**的 cfg 存进 `HostConn.cfg`。
- pane 重连(F128):`spawn_reconnect` 只拿 `HostConn.cfg` 直拨,不选路;任何错误一律按退避表重试(1s→…→30s 封顶,8 次),到顶落 `Disconnected` 并 `set_error`。
- 纪律:重连**绝不回头查库**(断线期间会话可能被改或删,见 `spawn_reconnect` 文档)。

## 1. 决定

| # | 决定 | 被否的备选 |
|---|---|---|
| E1 | 连上那一刻把整份候选线路冻结进 `HostConn`(两个生产点都要),重连在冻结列表上重选 | 重连时查库:违反「不回头查库」 |
| E2 | 重连改走**另一条**线路时,主机指纹必须与本连接首次连上时一致,否则停下 | 只靠各线路自己的 known_hosts:known_hosts 按 `host:port` 记,手改 TOML / R4 表单加的线路没有合并准入的同机保证,断线正是中间人最好下手的时机 |
| E3 | 重连中某线路 `connect` 失败时作废它的探测备忘,下一轮重探 | 依赖 30 秒备忘自然过期:换网络后会对着死掉的直连连续失败约 30 秒 |
| E4 | 手动指定(固定线路)、错误卡片「改走〈下一条〉」**整体移到 R4**,与标题条线路菜单、pane 级展示、「恢复自动」一起做 | R3 先做按钮:报错条是全局单槽(被别的报错冲掉、到顶后点击无效、成功后旧按钮挂在健康连接上);abort 收不回已入队事件致两条重连并行;`reconnect_tasks` 按标签存,abort 误杀同标签另一台机器的重连;占位标签点按钮丢分屏现场;无「恢复自动」时固定到死线路只能关标签 |
| E5 | R3 不引入 `pinned` 字段 | 先做机制不给入口:YAGNI,R4 连同入口一起设计 |

## 2. 数据

- `HostConn.cfg: Option<SshConfig>` 改为:
  - `routes: Vec<RouteCand<SshConfig>>`(冻结的整份候选;CLI 直连 / 快速连接用 `route_pick::single(cfg)`);
  - `current: usize`(这次实际连上的是冻结列表第几条;重连成功后更新);
  - `host_fp: Option<String>`(首次连上时的主机指纹,E2 判据;取不到时为 `None`,见 §3)。
- `route_pick::Picked` 增 `index: usize`(选中的是**原列表**第几条),供写 `current`。`pick` 的排序、探测、记账不变,`order_at` 需带回原下标。
- 首次连接:`spawn_connect` 的 `routes` 随 `ConnectOk` 带回并冻结;换节点:`spawn_rehost_on` 同样带回其 `routes` 并冻结。
- **读点**一律改读 `routes[current]`,不得读 `routes[0]` 冒充当前线路。设计层点名的读点(实现计划须全数覆盖并逐个列出):
  - `host_fingerprint_for`(F230:决定远端 `copy_tree` 是否同机;读错 = 文件操作打到另一台机器);
  - `spawn_reconnect`;
  - 标题副标题 `addr`、F402 `node_anchor`;
  - `TerminalTab::last_cfg` 与分屏开 channel 的取用处;
  - 其余 `.cfg` 读点(实现时 grep 全量)。
- 既有守护随之同步:钉 `via.cfg` 的调用点守护、按 `pub struct HostConn` 切片的守护、直接构造 `RouteError::Connect` / `Picked` 字面量的测试。

## 3. 重连(F128)

- `spawn_reconnect` 改走 `connect_via(routes, ledger, probe, connect)`,在冻结列表上按账本顺序重选(上位 D3)。
- 退避表、按 host 去重、在途闸全部不动。每次重拨仍先 `sleep(delay_for(attempt))` 再选路 —— 多线路不让重拨更密。
- **E3**:`connect_via` 返回 `RouteError::Connect` 时,把被选中那条的首跳键从账本备忘中作废(`Ledger` 增 `forget(key)`);**不**降队尾(TCP 层之后的失败不代表首跳不通,降队尾的判据仍只认探测失败)。
- **E2 同机校验**:重连用的 `HostKeyPolicy` 在 `PromptingPolicy` 外包一层:
  - 选中线路 == 首次连上的那条(`index == current` 且 `host_fp` 未变)→ 原样走 `PromptingPolicy`(行为与今天一致)。
  - 选中另一条且 `host_fp = Some(fp)`:服务器指纹 == `fp` → 接受;该线路 `host:port` 在 known_hosts 里没有记录时**不弹 TOFU 框**,按同机写入 known_hosts;服务器指纹 ≠ `fp` → 拒绝,报「〈线路〉上的主机与原连接不是同一台机器」,本轮重连停下(落 `Disconnected`,不继续退避 —— 与 `is_fatal` 对 `HostKeyChanged` 的理由相同)。
  - 选中另一条但 `host_fp = None`(取不到原指纹)→ 只允许走 `current` 那条(退化为今天的行为),不换线路。
- 单线路设备:冻结列表只有一条,零探测,行为与今天一字不差。

## 4. 不做

- 手动指定、错误卡片按钮、「恢复自动」、标题条线路标记(全部 R4/F413)。
- 活着的连接主动切回更优线路(只在重连时重选)。
- 隧道(F411 已完成;E2 对隧道的同类问题记入 R4 评估,本片不改)。
- 手机端。

## 5. 测试

- ssh 层:`Picked.index` 是原下标(降队尾后选中的仍报原下标,须有行为变异红);`Ledger::forget` 后 `memo_at` 为 `None` 且不影响降队尾记录。
- app 层(判据抽纯函数):
  - 重连在冻结列表上选路;单线路零探测;
  - 重连节奏不变(每次重拨前仍经 `delay_for`;连同既有 T7 与串行闸守护);
  - `Connect` 失败作废备忘、不降队尾;
  - 同机校验三分支:同线路走原策略;换线路指纹一致接受且不弹框;不一致拒绝并停止退避;`host_fp = None` 时不换线路;
  - `current` 在重连换线路后更新,F230 指纹读点随之改变(行为测试,不只切片);
  - 换节点路径冻结整份列表(非单条)。
- 调用点守护:`spawn_reconnect` 走 `route_pick::connect_via` —— 源码切片须剥注释(该函数文档含 `.cfg` 字样)。
- 改前改后跑 T1/T3/T7 守护测试。

## 6. 无法自动验证(需人工确认)

- 真实换网络时重连换线路;回公司后 5 分钟内重连回到直连。
- 换线路重连时不弹 TOFU 框(同指纹);手改 TOML 把一条线路指到别的机器时重连被拒。

## 7. 实现说明

- `HostConn` 的 `routes/current/host_fp` 收进 `reconnect::FrozenRoutes`(`HostConn` 测试里造不出,收拢后可单测),字段名 `dial`;标题地址经 `FrozenRoutes::current_addr()` 跟随当前线路。
- 同机校验在 `host_key::SameHostPolicy`,只管目标主机,跳板原样委派;首次连接与换节点也包这一层,用于记下原指纹。
- 「另一台机器」的判据:换线路(`expect_for(i).is_some()`)且握手得到 `HostKeyChanged`。本轮立即停、pane 落 `Disconnected`(`hosts_to_redial` 只收 `Reconnecting`,不会再拨)。
- 账本 `forget` 只删探通备忘,不降队尾、不解除已有降级。
- `reconnect::status_after_failure` 因放弃时一律落 `Disconnected` 而失去调用者,已删除;「到顶放弃」由 `next_attempt` 的测试覆盖。
- 安全复核后:「换了机器」只认 `SameHostPolicy` 自身拒绝打的标记(跳板密钥变更照原文案、原退避);查表与同机写表在同一把锁内。换线路落到另一台机器时整轮停止(不改试其它线路),经用户确认维持。
