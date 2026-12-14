# 手机通道(adb)排障手册

> 手机通道(F389~F391)= 节点 `127.0.0.1:15037` → 隧道 → `mullion_adb::Gate` → 本机 `127.0.0.1:5037` adb server → 手机。
> 本文记录实机踩过的环境问题,按「症状 → 定位 → 根因 → 修法 → 验收」写。

## 提示语对照(先看提示出现在哪)

| 提示 | 出处 | 含义 |
|---|---|---|
| 右下角报错「本机 adb 启动失败:<原因>」(v0.1.161 起) / 「本机 adb 未运行」(≤ v0.1.160) | `adb_host::ensure_server` | 点图标时连不上 5037,跑了 `adb start-server` 仍连不上。原因取自 `%TEMP%\adb.log` 最后一次启动段的 `F` 行(F405) |
| 图标黄色,悬停「<错误>,点击断开」 | `phone_link::menu_state` | 隧道已起,但设备轮询失败;v0.1.161 起悬停显示真实错误(超时 / 回包无法识别 / 未运行) |
| 图标黄色,悬停「未检测到设备」/「设备未授权」 | 同上 | 本机 adb 正常,手机没插或没点「允许 USB 调试」 |
| 带括号「本机 adb 未运行(<os 错误>)」 | `adb_bridge::bridge` | 节点上有 adb 请求进来时本机 server 连不上 |
| 图标紫色实心(主题 accent) | — | 已连接 |

## 案例:start-server 报 10013(2026-12-10,v0.1.160 实机)

**症状**:点安卓机器人,右下角「本机 adb 未运行」。PowerShell 里 `adb devices -l`:

```
* daemon not running; starting now at tcp:5037
could not read ok from ADB Server
* failed to start daemon
```

**定位**(控制台信息不够,真正原因只在 adb server 日志里):

```powershell
adb kill-server; adb start-server
Get-Content "$env:TEMP\adb.log" -Tail 30
```

日志里每次启动失败都是:

```
F adb : main.cpp:168 could not install *smartsocket* listener: cannot bind to 127.0.0.1:5037: 以一种访问权限不允许的方式做了一个访问套接字的尝试。 (10013)
```

**排除过的假设**:
- 端口保留:`netsh interface ipv4 show excludedportrange protocol=tcp` 里没有 5037。
- 协议假设错:本机真 adb server 对 `host:devices-l` 回 `OKAY`+长度+正文后立刻关连接,与 `query` 实现一致。
- 进程监听占用:`netstat -ano | findstr 5037` 只有一条**出站**连接(本地源端口恰为 5037),属主是以 SYSTEM 服务运行的代理进程,没有进程在监听 5037。

**关键现象**:普通权限失败(10013),**管理员** PowerShell 里 `adb start-server` 成功。

**根因**:`netsh int ipv4 show dynamicport tcp` 显示动态端口范围被改成 **起始 1024、共 13977 个**(即 1024~15000;Windows 默认 49152 起)。5037 落在动态范围内,系统会把它随机分给出站连接作源端口;当它被**别的账户**(此例为 SYSTEM 服务)的 socket 占着时,Windows 拒绝普通进程绑定同一端口号(即使 IP 不同),报 WSAEACCES 10013;管理员不受此限。所以症状**时有时无**,取决于那一刻 5037 有没有被分出去。

**修法**(管理员 PowerShell,改系统设置,由用户决定):

方案 A(采用,治本)—— 动态端口范围改回默认:
```powershell
netsh int ipv4 set dynamicport tcp start=49152 num=16384
netsh int ipv6 set dynamicport tcp start=49152 num=16384
```
之后重启(或至少重启占端口的服务),改动前已建立的连接仍占旧端口。

方案 B(未实测)—— 只把 5037 排除出动态分配:
```powershell
net stop winnat
netsh int ipv4 add excludedportrange protocol=tcp startport=5037 numberofports=1
net start winnat
```

**验收**:**普通权限**窗口(`net session` 报拒绝访问即为非管理员)里 `adb kill-server; adb start-server` 显示 `daemon started successfully`;Mullion 点图标 → 手机插上并允许调试后图标转紫色。2026-12-10 实机按方案 A 验收通过。

**Mullion 侧的改进(F405,v0.1.161)**:`ensure_server` 失败时读 `%TEMP%\adb.log` 最后一个 `--- adb starting` 段的 `F` 行显示在报错里(只看最后一段,旧失败不冒充本次原因),遇 `(10013)` 附管理员处理办法;黄色图标悬停透传查询的真实错误。守护:`adb_host::tests::the_start_failure_reason_comes_from_the_last_start_only`、`a_failed_start_names_the_reason_and_hints_at_10013`。
