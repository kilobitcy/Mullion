# ADR-014: adb 过滤器独立成 crate,远程转发增加「交给调用方」的交付方式

- 状态: 已接受(2026-12-09 用户确认)
- 日期: 2026-12-07
- 关联: spec F388~F392、设计文档
  `docs/superpowers/specs/2026-12-07-f388-f392-phone-adb-channel-design.md`、
  ADR-009(一条连接多 channel)、ADR-010(隧道是一等对象)、ADR-013(Android 客户端)

## 背景

F388~F392 要把 Windows 上的 adb server 经 SSH 远程转发借给节点,并在 Mullion 进程内
对节点发来的 adb 请求做「拒绝 / 询问 / 放行」的判定。这带来两个要定的事:

1. 协议解析与规则判定的代码放在哪。
2. 判定要插在「SSH 入站 channel」与「本机 adb server」之间,而现有远程转发
   (`mullion-ssh` 的 `serve_remote`)是 channel 直连 TCP 目标,中间没有插入点。

## 决策

**一、新建 `mullion-adb`,只放纯逻辑。**

```
mullion-adb   adb 客户端↔server 请求的解析 + 规则判定。零 UI、零 IO、零 async。可纯单测。
```

- 不依赖 workspace 内任何 crate,不依赖 tokio。
- 只有桌面组装端 `mullion-app` 依赖它;`mullion-ffi` 不依赖(手机端永不做隧道)。
- 收发字节、连本机 5037、启动 `adb.exe`、弹窗,全在 `mullion-app`。

**二、`mullion-ssh` 的远程转发增加一种通用交付方式:入站字节流交给调用方。**

ssh 层新增的概念是「这条远程转发的入站连接不连 TCP 目标,而是逐条交给调用方」,
与 adb 无关。`mullion-ssh` 仍然只认字节流,不出现 adb、规则、弹窗等任何概念。

**三、隧道类型在 `mullion-store` 里加 `TunnelKind::Adb`,schema 升到 v15。**

## 备选与否决理由

### 备选 A:规则判定写在 `mullion-app` 的一个模块里

否掉。规则判错是这个功能最可能出的 bug(切词、请求分片、`shell,v2` 变体),它必须能在
没有窗口、没有手机的情况下拿录下来的字节流复现——与 `mullion-core` 管布局、
`mullion-term` 管键码是同一个理由。放在 app 里没有机械手段阻止它慢慢掺进 UI 类型。

### 备选 B:放进 `mullion-ssh`

否掉。直接违反「ssh 不认识上层概念,只认字节流」。

### 备选 C:过滤器做成本机侦听的独立代理,隧道仍是普通 `-R`(目标填代理端口)

否掉,三条:
1. 代理分不清连接来自哪条隧道,弹窗写不出节点名,「本次连接内记住」只能全局生效。
2. 本机多开一个侦听端口,任何本机程序都能借道。
3. 代理没开时隧道照样显示「运行中」。这个排查困难在 2026-12-07 的零代码验证里
   实际踩到了(本地目标填错,节点侧只看到 `protocol fault`,Mullion 零提示)。

优点是 schema 不变、ssh 层不动,不足以抵消以上三条。

### 备选 D:不做过滤,只提供隧道模板,护栏交给节点侧 Claude Code 的 permissions

grill 中是我的首推,用户否掉:要求护栏在 Windows 侧、由持有手机的一方执行,且危险操作
要能当场询问。记录在此,因为它仍是最省事的回退方案——若 F388 的规则判定被证明不可维护,
退回这一条不需要拆任何已发版的数据(`TunnelKind::Adb` 可降级为无过滤透传)。

### 备选 E:自研 adb server(纯 Rust 直连 USB)或随包分发 `adb.exe`

否掉。前者要处理 Windows 的 USB 驱动并与用户机器上已有的 adb server 抢设备,且无头环境
几乎全不可测;后者是再分发第三方二进制的新依赖。定案是使用用户机器上的 platform-tools,
缺失时经用户同意走 winget 安装。

## 后果

1. workspace 多一个 crate;`CLAUDE.md` 的架构清单与依赖方向说明要加上 `mullion-adb`,
   `mullion-ffi/tests/dependency_direction.rs` 要加「adb 不依赖任何 workspace crate、
   ffi 不依赖 adb」的守护。
2. `mullion-ssh` 的入站 channel 多了一条出口路径,每条提前返回都要显式 `close()`
   (ADR-009 不变量 3)。
3. schema v15:旧版 Mullion 读新文件整份拒读,与历次升版一致。
4. **这是护栏,不是安全边界。** 文本判定挡不住故意绕过;这句话必须出现在用户可见的
   规则说明里,不许在后续迭代中被措辞软化成「安全过滤」。
5. 规则写死在常量表里,改规则 = 改代码 + 改 fixture + 发版。这是有意的:用户自定义的
   模式没有测试守护,写错是静默放行。
