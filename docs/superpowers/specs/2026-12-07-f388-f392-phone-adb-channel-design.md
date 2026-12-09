# F388~F392 设计:手机通道(把 Windows 上的 adb 借给节点)

2026-12-07 grill 定案(17 问),链路假设已零代码实测通过。架构决策见 ADR-014。

---

## 场景与目标

Claude Code 跑在远端 ubuntu 节点上;用户在 Windows 11 上用 Mullion 连着节点,手机(实测机
华为 P50,HarmonyOS 3 / Android 12)用 USB 插在 **Windows** 上。目标:节点上的 Claude Code
能用 adb 命令操作这台手机,**就像手机插在节点上**。

做法:Windows 上的 adb server(`127.0.0.1:5037`)经 SSH 远程转发借给节点,中间过一道
Mullion 进程内的**过滤器**。

```
节点                               Windows(Mullion 进程)                 手机
padb ──► 127.0.0.1:15037 ══SSH -R══► 过滤器 ──► 127.0.0.1:5037 (adb.exe) ──USB──► P50
                                      │
                                      └─ 拒绝 / 弹窗询问 / 放行
```

**不做**(grill 明确否掉):scrcpy 与视频流;手机当网络出口;Wi-Fi 配对界面;规则编辑器;
自动改节点上的文件;自研 adb server(USB 协议);随包分发 `adb.exe`。手机端 App 不涉及
(ADR-013:手机端永不做隧道)。

## 已实测的事实(2026-12-07)

用**现有**远程转发隧道(远端 `127.0.0.1:15037` → 本地 `127.0.0.1:5037`,无过滤)验证:

| 操作 | 经隧道(节点上执行) |
|---|---|
| `adb devices -l` | 33 ms,列出 P50,状态 `device` |
| `adb shell true` | 52~66 ms |
| `exec-out screencap -p` | 738 ms,396 KB,有效 PNG 1224×2700 |
| `shell input keyevent 0` | 134 ms |
| `exec-out uiautomator dump /dev/tty` | 2.8 s,有效 XML |
| push / pull 20 MB | 0.52 s / 0.73 s,sha256 一致 |

- Windows 侧:winget 装的 platform-tools 37.0.1,P50 的「ADB Interface」驱动状态 OK,无需
  华为驱动(「HDB Interface」报 Error 不影响)。
- P50 的 adb shell 用户有 `curl`,无 `nc`/`busybox`(与本功能无关,仅记录)。

**未测到**:① 高延迟代理链路下的耗时(本次链路很快);② 两端 adb 内部版本号不一致时的
表现(两端都是 1.0.41);③ `adb install`(用 push/pull 代替,同一传输路径)。

**实测中发现的现有缺陷**(本设计要避开):远程转发的本地目标连不上时,Mullion 直接关掉
入站 channel,隧道行仍显示「运行中」,节点侧只看到 `protocol fault`。手机通道必须把
「连不上本机 adb server」显示在隧道行上。

## 定位:护栏,不是安全边界

过滤器防的是**善意的 Claude Code 手滑**,不防恶意绕过。`shell:` 的命令是自由字符串,
文本判定挡不住 `sh -c`、变量拼接、先 push 脚本再执行。被攻破的节点等于拿到手机的完整
adb 权限。这句话要原样写进隧道表单的规则说明里。

手机上的「允许 USB 调试」授权给的是 Windows 的 RSA 密钥,节点借用这份授权,**手机不会
再弹窗**。

---

## F388 `mullion-adb`:协议解析与规则判定(纯逻辑)

新 crate,零 UI、零 IO、零 async(ADR-014)。输入是节点 → adb server 方向的字节,输出是
动作序列。

### 协议形状(实现前必须录字节流核实,别凭记忆)

adb 客户端与 server 之间是「4 位十六进制长度 + 请求体」的请求,server 回 `OKAY`/`FAIL`。
一条连接的典型序列是:先选设备(`host:transport…` / `host:tport…`),再发**一条**服务
请求(`shell:…`、`exec:…`、`sync:`、`reboot:` 等),之后是不透明字节流。`host:` 开头且
不是选设备的请求(`host:devices`、`host:version`、`host:kill`…)由 server 自己回答。

所以过滤器只需要解析**节点方向、连接开头的若干条定长前缀请求**,判定完最后一条就切到
透传,不解析 server 方向,也不解析 `sync:` 的二进制子协议。

**第一个实现任务是录 fixture**:在节点上起一个只记录不改写的透明代理,用 adb 37.0.1 把
下文规则表的每一行各跑一遍,把节点方向的原始字节存成 `crates/mullion-adb/tests/fixtures/`。
`adb install`、`adb uninstall`、`adb reboot`、交互式 `adb shell`、`shell,v2` 的确切请求体
以录到的为准(记忆里是 `exec:cmd package …` / `abb_exec:` / `shell,v2,TERM=…,pty:`,
未核实)。

### 接口

```
Gate::new() -> Gate
Gate::feed(&mut self, from_node: &[u8]) -> Vec<Action>
Gate::resolve(&mut self, verdict: Allow | Deny) -> Vec<Action>   // 回答一次 Ask

Action = ToServer(bytes)        // 转给本机 adb server
       | ToNode(bytes)          // 直接回给节点(拒绝时的 FAIL 帧)
       | Ask { rule, summary }  // 挂起,等组装端问用户
       | Close
```

判定完成后 `feed` 的输出恒为 `ToServer(原样)`。挂起期间到达的字节由 Gate 缓存。

### 规则表(写死,常量表,每行一个 fixture)

| 档位 | 规则 id | 命中条件 |
|---|---|---|
| 拒绝 | `rm` | shell/exec 命令里任一词的 basename 是 `rm`(按空白与 `; & \| ( ) $( \`` 换行切词,去引号;含 `toybox rm`、`busybox rm`) |
| 拒绝 | `kill-server` | `host:kill` |
| 询问 | `interactive-shell` | 不带命令的 shell 请求,或命令本身是 shell 解释器(`sh`/`su`/`bash`/`mksh`… 可经 toybox/busybox)且无 `-c`(stdin 喂命令同险);放行后该连接不再过滤 |
| 询问 | `uninstall` | 卸载 App(`adb uninstall`、`pm uninstall`、`cmd package uninstall`、`abb_exec:package …uninstall`) |
| 询问 | `clear-data` | `pm clear`(含 `abb_exec:package …` 形式) |
| 询问 | `power` | `reboot:` 服务、命令 `reboot`、`svc power shutdown` |
| 询问 | `wipe` | `wipe`、`recovery`、`MASTER_CLEAR`、`dd`、`mkfs*`、`find … -delete`、`sideload:`/`sideload-host:`(用户已确认归此档,2026-12-09) |
| 询问 | `transport-mode` | `tcpip:`、`usb:`、`root:`、`unroot:`、shell 命令 `remount` |
| 询问 | `port-forward` | 建立转发:`forward:`(含 `host-serial:…:forward`)、`reverse:forward:`;删除转发(`killforward`)放行 |
| 询问 | `backup` | `backup:`、`restore:` |
| 放行 | — | 其余全部,含带命令的 shell/exec、`sync:`(push/pull)、install、logcat、`host:devices`、`host:version`、`host:features`、选设备 |

设备不限定:选设备请求一律放行。

拒绝的回包是 `FAIL` + 长度 + 文本,文本以 `denied by Mullion: ` 开头并带规则 id
(超时为 `denied by Mullion: timed out waiting for approval`)。节点上 `adb` 实际打印成
什么样,以 fixture 回放 + 真机一次核对为准。

**版本不一致**(更正 grill 时的说法):grill 中我说「由过滤器自己回答版本查询即可消掉
版本坑」,不成立——过滤器不知道节点上客户端期望的版本号。定案:`host:version` **透传**;
`host:kill` 拒绝。两端内部版本号不同时,节点上的 `adb` 会报错不可用,但 Windows 的
adb server 不会被杀。内部版本号 1.0.41 多年未变,实际很少遇到;遇到时让节点装同版本
platform-tools,写进 F392 的说明。

#### 2026-12-09 录制核实

用 adb 37.0.1 录得真实字节后,与上文规则表的偏差(实现以此为准):

1. `remount` 也按 shell 命令词判(录到的就是 `shell,v2,…,raw:remount`,不是 `remount:` 服务),归 `transport-mode`。
2. `uninstall` / `clear-data` 也认 `abb_exec:package\0uninstall…`:`abb`/`abb_exec` 的参数按 `cmd <参数…>` 拼成命令行再走同一套词判定。
3. `host:killforward` / `reverse:killforward`(删除转发)放行,只有建立转发才询问。
4. `sideload:` / `sideload-host:`(在 recovery 下刷包)设计未列,归入 `wipe` 档询问。用户已确认(2026-12-09)。
5. 另加:请求帧格式坏(长度不是 4 位十六进制或超过上限)回 `FAIL denied by Mullion: malformed request` 并关闭(失败即关,不透传)。
6. 安全复核补(2026-12-09):带 `host-serial:`/`host-usb:`/`host-local:`/`host-transport-id:` 前缀的选设备帧同样按选设备处理(原先当普通 host 请求放行后整条透传,失败即开);询问挂起期间缓存超 1 MiB 按拒绝(`too much data while waiting for approval`);`pm`/`svc` 按 basename 认;`interactive-shell` 扩到「命令即解释器」。
7. 已知未覆盖(规则表设计层面,暂不加):`disable-verity`/`enable-verity`、`setprop sys.powerctl`、`FACTORY_RESET` 广播。

### 测试

- 每条规则一个 fixture 回放测试(命中该档),外加「去掉这条规则即红」的反向确认。
- 切词:`a && rm x`、`a;rm x`、`$(rm x)`、`/system/bin/rm x`、`toybox rm x` 命中;
  `rmdir x`、`rmx` **不命中**(词不等于 `rm`)。`echo rm`、`ls /data/rm` 这类「词是 `rm`
  但不是在执行它」的写法**也命中**:护栏宁可多拦,误拦的代价是换个写法,可接受;
  这条取舍写进规则说明。
- 请求被拆成任意分片喂入,结果与整块喂入一致。
- 判定完成后任意字节原样透传。
- 守护:`mullion-adb` 不依赖 workspace 内任何 crate,也无 tokio(加进
  `mullion-ffi/tests/dependency_direction.rs` 同款检查;`mullion-ffi` 不依赖它)。

## F389 隧道类型「手机(adb)」

- `mullion-store`:`TunnelKind` 加 `Adb`(无字段);`listen_port` 即节点侧端口,默认
  `15037`,固定绑节点的 `127.0.0.1`。schema v14 → **v15**。旧版 Mullion 读到 v15 整份
  拒读(`UnsupportedSchema`,与历次升版一致)。
- F370 本地端口查重不涉及(它不在本机侦听)。F338 跨实例状态、F339 标题条端口、F368
  自动启动、F369 状态栏浮层照常适用。
- 云备份 / 迁移包照常带走这条隧道(它只是一条记录);手机端忽略。
- `mullion-ssh`:远程转发增加一种**通用**交付方式——入站连接不去连 TCP 目标,而是把
  字节流交给调用方。ssh 仍不认识 adb(ADR-014)。
- `mullion-app`:每条入站流起一个任务,驱动一个 `Gate`,另一头连本机 `127.0.0.1:5037`。
  **本机不新开任何侦听端口。**
- 状态:本机 adb server 连不上时,隧道行显示「本机 adb 未运行」,入站连接回一条明确的
  `FAIL`,不是静默关闭。
- 入站 channel 的每条出口都要显式关闭(ADR-009 不变量 3,见 `session.rs` 现有注释)。

## F390 询问弹窗

- 内容:节点名(会话名)、规则的人话描述、完整请求文本(超长截断并可展开)。
- 三个按钮:「允许一次」「本次连接内同类都允许」「拒绝」。回车不绑定到任何「允许」
  (避免手滑),Esc = 拒绝。
- **60 秒**无人应答按拒绝,回超时文本。计时从弹窗**入队**起算;多条排队时逐条显示,
  排队中的同样在各自入队 60 秒后超时。
- 「同类都允许」按(隧道, 规则 id)记在内存里,隧道停止 / 重连 / 退出即清,不落盘。
- 窗口失焦时复用 F337 的 `request_user_attention`。
- 弹窗文本走 `ui::glyphs` 白名单(T9);键盘走既有输入分流(T8)。
- 所有拒绝 / 询问 / 超时写日志(经 F155 脱敏器),放行只在 Debug 档记。

## F391 入口与 adb.exe

- **入口改为标题条手机图标**(2026-12-09 定案,见 `2026-12-09-f403-title-bar-link-icons-design.md`),
  不再加「会话」菜单项;下面的行为不变。原文:「会话」菜单加「连接手机到此节点」:找 `adb.exe` → `adb start-server` → 为当前会话建
  一条 `Adb` 隧道(已有则复用)→ 启动。隧道在运行时该项变为「断开手机」。
- 隧道管理器新建隧道时类型可选「手机(adb)」;表单只有节点端口、名称、备注、自动启动,
  外加只读的规则说明(三档各含什么 + 「护栏不是安全边界」)。表单遵循
  `docs/ui-form-guidelines.md`。
- 隧道行显示手机状态:`已连接 <型号>` / `未检测到设备` / `设备未授权,请在手机上点允许`
  / `本机 adb 未运行`。来源是定时向本机 adb server 查设备列表(隧道页可见时 2 秒,
  平时 15 秒,同 F338 的节奏;**不是每帧**)。
- 找 `adb.exe` 的顺序:设置里填的路径 → `PATH` → `ANDROID_HOME` / `ANDROID_SDK_ROOT` /
  `%LOCALAPPDATA%\Android\Sdk` 下的 `platform-tools`。
- 找不到时弹窗,**征得同意后**执行 `winget install --id Google.PlatformTools -e`。
  这是对 grill 决策 8「从 Google 官方地址下载」的落地方式:winget 清单指向 Google 官方
  地址并校验哈希,Mullion 自己不写下载、解压、验签代码,也不引入新依赖。没有 winget 的
  机器给出官方下载地址和「在设置里填路径」的指引。**用户已同意走 winget(2026-12-09)**。若改为 Mullion 自己
  下载 zip,需要新增解压依赖并自行验签,我不推荐。
- Wi-Fi 设备:只要已在 `adb devices` 里就照常可用,Mullion 不做配对界面。

## F392 节点侧 `padb`

- 手机通道接通后,隧道行提供「复制节点侧安装命令」:在节点上生成 `~/.local/bin/padb`,
  内容为 `ADB_SERVER_SOCKET=tcp:127.0.0.1:<端口> exec adb "$@"`。
- **不设全局环境变量**:节点上本地的 adb server 与模拟器(`android/scripts/emulator.sh`、
  `e2e.sh`)继续由 `adb` 使用,`padb` 专指手机。
- Mullion 不自动改节点上的任何文件;命令由用户或 Claude Code 执行。
- 说明里写明:节点需装与 Windows 同内部版本号的 platform-tools;在节点的 `CLAUDE.md` 里
  加一句「操作真机用 `padb`」。

---

## 切片与发版

1. **F388**:crate + fixture + ADR-014 + 依赖方向守护。不动 `mullion-app`,不发版。
2. **F389 + F390**:隧道类型、桥接、弹窗。发版,实机验收。
3. **F391 + F392**:菜单入口、adb.exe 发现与安装、手机状态、`padb` 命令。发版。

涉及权限与安全,每个切片完成后起 review subagent 复核(全局约定)。

## 未验证,需人工确认(写进各切片的验收清单)

- 弹窗、隧道行状态、菜单项的观感。
- 高延迟代理链路下截图 / 装 APK 的耗时。
- 两端 adb 内部版本号不一致时节点上的实际报错。
- 拒绝 / 超时文本在节点 `adb` 上的实际显示。
- `winget install` 在用户机器上的实际行为(UAC、源不可达)。
- HarmonyOS 下「仅充电」模式是否需要另开「仅充电模式下允许 ADB 调试」。

## 实现偏差(2026-12-09,切片 3 落地时回填)

1. **切片范围调整**:F391 的「找 `adb.exe` + `adb start-server`」与标题条手机图标并入切片 3
   一起发版(不放点了没用的入口)。`winget` 安装、设置里的 adb 路径、隧道行手机状态文字、F392
   `padb` 留给切片 4。
2. **交付形态**:`mullion-ssh` 的远程转发目标改为 `RemoteTarget::{Tcp(host, port), Handoff(Handoff)}`,
   `Handoff = Arc<dyn Fn(Duplex) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>`;
   Handoff 任务跑在该转发自己的 `JoinSet` 里,随隧道停止一并 abort。ssh 仍只认字节流。
3. **超时计时位置**:60 秒在**桥接任务**里计(从它发出询问那一刻起,与入队同刻),到点撤回弹窗
   (`withdraw`)并回超时 `FAIL`;弹窗队列本身不计时。效果与原文一致,但计时不依赖 UI 帧。
4. **「同类都允许」的清除点有两处**:`accept_tunnel_state`(重连 / 失败)与 `stop_tunnel`。
   原计划只挂前者,但用户主动停止的隧道其 `Stopped` 事件按陈旧丢弃,不会走到那里。
5. **节点半关写端**:节点发完即关写端(`exec-in` 之类)时,向 server 也半关,但继续把 server 的
   回包送完再收工;原实现直接收工会截掉回包。
6. **端口格标签**:F339 端口格对 Adb 隧道显示 `adb:15037`(`RemotePort.label`),与普通远程转发区分。
