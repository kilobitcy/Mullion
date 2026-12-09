# mullion-adb fixture

录制日期 2026-12-09;adb 37.0.1-15733141(内部协议 1.0.41),对象是本机 Android 模拟器。
每个 `.up` 文件 = 一条连接上「节点 → 本机 adb server」方向的原始字节。

## 录制方法

用 `ADB_SERVER_SOCKET=tcp:127.0.0.1:<端口>` 让 adb 客户端连到我们的录制端:

- 透明代理:转发到真 adb server,真执行,只用于无害命令。
- 假 server:只记录请求、回 `FAIL`,**危险命令(reboot / root / backup / sideload 等)一律走这种**。

`connect.up` 里的地址是录后替换成同长度的占位串(不含任何真实主机信息)。

## 协议事实

- 选设备:`host:tport:any`(或 `host:tport:serial:S`、`host-serial:S:…`),server 回 `OKAY` + 8 字节传输 id。
- 节点等到回包才发下一帧,所以过滤器不需要解析 server 方向。
- `adb shell` 默认走 `shell,v2,TERM=…,raw:` / `pty:`;`-x` 退回 v1 `shell:`。
- `uninstall` 是 `shell,v2,…:cmd package 'uninstall' 'P'`(带引号);`install` 走 `abb_exec:package\0install\0…`(NUL 分隔)。
- `remount` 实际是 `shell,v2,…,raw:remount`,不是 `remount:` 服务。
- `forward` / `killforward` 是选设备之后的 host 请求;`reverse:` 同理。
- 请求帧 = 4 位十六进制长度 + 请求体。

## 文件 → 命令

| 文件 | 命令 |
|---|---|
| version.up | `adb devices -l` 的前置连接(`host:version`) |
| devices_l.up | `adb devices -l` |
| features.up | `host:features` |
| get_state.up | `adb get-state` |
| serial_features.up | `adb -s S shell true` 的 `host-serial:S:features` |
| serial_shell_true.up | `adb -s S shell true` 的服务连接 |
| shell_true.up | `adb shell true` |
| shell_v1_true.up | `adb shell -x true` |
| shell_pty_true.up | `adb shell`(有 tty)带命令 `true` |
| exec_echo.up | `adb exec-out echo hi` |
| exec_screencap.up | `adb exec-out screencap -p` |
| push.up | `adb push`(截前 512 字节,后面是随机文件内容) |
| pull.up | `adb pull` |
| logcat.up | `adb logcat -d -t …` |
| install_abb.up | `adb install x.apk`(abb_exec) |
| forward_remove.up | `adb forward --remove A` |
| reverse_remove.up | `adb reverse --remove A` |
| connect.up | `adb connect H` |
| disconnect.up | `adb disconnect` |
| wait_for_device.up | `adb wait-for-device` |
| shell_rm.up | `adb shell "touch … && rm …"` |
| kill_server.up | `adb kill-server` |
| shell_interactive_pty.up | `adb shell`(无命令,pty) |
| shell_interactive_stdin.up | `echo exit \| adb shell` |
| shell_v1_interactive.up | `adb shell -x`(无命令) |
| uninstall.up | `adb uninstall P` |
| pm_uninstall.up | `adb shell pm uninstall P` |
| pm_clear.up | `adb shell pm clear P` |
| reboot.up | `adb reboot` |
| reboot_recovery.up | `adb reboot recovery` |
| tcpip.up | `adb tcpip 5555` |
| usb.up | `adb usb` |
| root.up | `adb root` |
| unroot.up | `adb unroot` |
| remount.up | `adb remount` |
| forward.up | `adb forward A B` |
| reverse.up | `adb reverse A B` |
| backup.up | `adb backup -all` |
| restore.up | `adb restore` |
| sideload_host.up | `adb sideload f`(`sideload-host:`) |
| sideload.up | `adb sideload f`(退回 `sideload:`) |
