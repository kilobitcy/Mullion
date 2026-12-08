# F402-C1 脚本与纯函数层 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 备齐「一键开启」里所有**能在 Linux 无头验证**的零件:Windows 侧脚本改造、节点侧 `win` 改造、节点装配 sh 生成器、提权命令行构造、端口顺延/冲突/自检/CLAUDE.md 文案等纯函数。不含任何事件循环接线与 UI(C2、C3)。

**Architecture:** 脚本放 `scripts/win-exec/`,由 `mullion-app` 用 `include_str!` 内嵌(C2 使用)。所有判据与字符串构造放 `crates/mullion-app/src/win_link.rs` 的纯函数;节点装配 sh 由生成器产出,并用集成测试对**临时 HOME 真跑两遍**。Windows 侧 PowerShell 无法在本机解析/运行(无 pwsh),只能静态守护 + 留待人工验收。

**Tech Stack:** Rust(mullion-app)、bash、PowerShell 5.1。

**前置事实**
- 已有 `win_link::{node_key,node_tag,validate_pubkey,classify_selfcheck,WinLinks}`;`win_link` 零 IO。
- 提权进程的 stdout 不回传给 Mullion(`ShellExecuteExW runas` 无法重定向)。所以**主机公钥由 Mullion 自己读** `%ProgramData%\ssh\ssh_host_ed25519_key.pub`(普通用户可读),不靠脚本输出。
- Windows 用户名取 Mullion 进程的 `%USERNAME%`;可含空格,所以 ssh config 里 `User` 写成带引号。
- `scripts/win-exec/win-setup.ps1` 实机跑通过一次(旧参数形态);改造后**必须**列入 Release 人工验收,不得声称已验证。

---

### Task 1: 纯函数补全(win_link.rs)

**Files:** Modify `crates/mullion-app/src/win_link.rs`(函数与测试都在此文件)

- [ ] **Step 1: 先写测试**(都是纯函数,红→绿)

```rust
#[test] fn ports_start_at_2222_and_stop_after_20() {
    let v: Vec<u16> = port_candidates().collect();
    assert_eq!(v.first(), Some(&2222));
    assert_eq!(v.len(), 20);
    assert_eq!(v.last(), Some(&2241));
}
#[test] fn sid_and_username_validators_reject_injection() {
    assert!(validate_sid("S-1-5-21-1004336348-1177238915-682003330-1001").is_ok());
    for bad in ["", "S-1-5", "S-1-5-21-1 -Foo", "S-1-5-21-1;calc", "x S-1-5-21-1", "S-1-5-21-1\n"] {
        assert!(validate_sid(bad).is_err(), "{bad:?}");
    }
    assert!(validate_win_user("chenyu").is_ok());
    assert!(validate_win_user("John Doe").is_ok());
    for bad in ["", "a\"b", "a'b", "a$b", "a\nb", "a`b", &"x".repeat(65)] {
        assert!(validate_win_user(bad).is_err(), "{bad:?}");
    }
}
#[test] fn host_pub_line_is_parsed_and_normalized() {
    let k = "AAAAC3NzaC1lZDI1NTE5AAAAINwl3vTwwSXKnMYfTFdoP9rOWW/Xer9L0mbu51wKnu4D";
    assert_eq!(parse_host_pub(&format!("ssh-ed25519 {k} root@HOST\r\n")).unwrap(), format!("ssh-ed25519 {k}"));
    assert!(parse_host_pub("ssh-rsa AAAA").is_err());
    assert!(parse_host_pub("").is_err());
}
#[test] fn encoded_command_is_utf16le_base64_and_fits_the_command_line() {
    let enc = encoded_command("Write-Output 'é'").unwrap();
    // 解回去必须逐字相等
    let raw = base64_decode(&enc);
    let u16s: Vec<u16> = raw.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    assert_eq!(String::from_utf16(&u16s).unwrap(), "Write-Output 'é'");
    // 超过 CreateProcess 命令行上限(32767 字符,留余量)必须拒绝,而不是让 Windows 静默截断
    assert!(encoded_command(&"x".repeat(20_000)).is_err());
}
#[test] fn elevated_args_carry_only_validated_values() {
    let a = elevated_script(&SetupParams {
        pubkey: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINwl3vTwwSXKnMYfTFdoP9rOWW/Xer9L0mbu51wKnu4D".into(),
        node_tag: "0123abcd".into(),
        grant_sid: "S-1-5-21-1-2-3-1001".into(),
        authorize_only: true,
    }, "param(...)\n# body").unwrap();
    assert!(a.contains("-AuthorizeOnly"));
    assert!(a.contains("0123abcd") && a.contains("S-1-5-21-1-2-3-1001"));
    // 非法 tag 直接拒
    assert!(elevated_script(&SetupParams { node_tag: "x';calc".into(), ..sample() }, "").is_err());
}
```
`base64_decode` 用测试里手写的小解码器或 dev-dependency(先 `grep -n base64 crates/mullion-app/Cargo.toml`,已有就复用,不新增依赖;新增依赖须先问用户)。

- [ ] **Step 2: 实现**

```rust
pub fn port_candidates() -> impl Iterator<Item = u16> { 2222..2242 }

pub fn validate_sid(s: &str) -> Result<&str, ()>   // ^S-1-\d+(-\d+)+$,整串匹配,不含空白
pub fn validate_win_user(s: &str) -> Result<&str, ()> // 1..=64 个 [A-Za-z0-9._ -],首尾非空格
pub fn parse_host_pub(text: &str) -> Result<String, PubKeyError> // 取首行,走 validate_pubkey,返回规整串

pub struct SetupParams { pub pubkey: String, pub node_tag: String, pub grant_sid: String, pub authorize_only: bool }
/// 把参数以 `$PubKey='..'; $NodeTag='..'; ...` 的形式**前置**到脚本正文,得到要编码的完整脚本。
/// 所有值先过对应校验(pubkey: validate_pubkey;tag: ^[0-9a-f]{8}$;sid: validate_sid),
/// 校验后的值不含单引号,所以单引号字面量里不需要转义。脚本正文里的 `param(...)` 块在 C1 Task 2 里
/// 改成「已有同名变量就不要求参数」的形态,见下。
pub fn elevated_script(p: &SetupParams, body: &str) -> Result<String, SetupParamError>
/// UTF-16LE → base64。结果长度 > 30_000 → Err(命令行上限 32767,留余量)。
pub fn encoded_command(script: &str) -> Result<String, SetupParamError>
```
  为什么不是 `-EncodedCommand` 之外再拼 `-PubKey ..` 参数:`-EncodedCommand` 与 `-File` 不同,脚本不能带命令行参数;把值前置成变量赋值是等价且更不易被注入的做法(值已校验为无引号字符集)。

- [ ] **Step 3:** 其余纯函数同文件:

```rust
/// 节点上 `Host win` 配置记录的是哪一台 Windows(主机公钥指纹)与端口,对照本次要连的这台。
pub enum Conflict { None, OtherWindowsLive, OtherInstanceOpen, Stale }
pub fn conflict_verdict(existing: Option<&ExistingCfg>, our_host_pub: &str,
                        port_listening_on_node: bool, other_instance_open: bool) -> Conflict
```
  规则(spec §3 冲突):other_instance_open → `OtherInstanceOpen`;无 existing 或指纹相同 → `None`;指纹不同且端口有人听 → `OtherWindowsLive`;指纹不同且无人听 → `Stale`(调用方覆盖)。`ExistingCfg{port:u16,host_pub_fp:String}` 由 `parse_existing_cfg(text)->Option<ExistingCfg>` 从 `~/.ssh/mullion-win.config` 里的 `# mullion-win host-pub-fp: <fp>` 与 `Port` 行解析(格式与 Task 3 生成器严格一致,两边共用常量)。四个分支各一条测试 + 解析往返测试。

```rust
/// 开启成功后给用户复制的 CLAUDE.md 文字(不自动写)。
pub fn claude_md_snippet() -> &'static str
```
  内容固定、含 `win run/shot/windows/launch/close/get/put` 一行用法与「断线后连接会关闭,需用户重新开启」。测试:含 `~/.local/bin/win`、含「不会自动恢复」,不含任何端口号/用户名(通用文案)。

- [ ] **Step 4:** `cargo test -p mullion-app win_link` 全过;clippy、fmt。**这些函数此时都无调用方 → 模块级加一处 `#![allow(dead_code)]` 过宽;改为逐函数 `#[cfg_attr(not(test), allow(dead_code))] // C2 接入`**。
- [ ] **Step 5:** 提交 `feat(app): win_link 补装配纯函数(端口顺延/校验/提权脚本编码/冲突判据) (F402)`。

### Task 2: win-setup.ps1 / win-teardown.ps1 改造

**Files:** Modify `scripts/win-exec/win-setup.ps1`、`scripts/win-exec/win-teardown.ps1`;Test `crates/mullion-app/tests/win_scripts_static.rs`(新)

- [ ] **Step 1: 先写静态守护测试**(读文件文本,`include_str!`):
  - setup 含 `$AuthorizeOnly`、`$GrantSid`、`$NodeTag`;标记构造为 `mullion-win:$NodeTag`;
  - **不再**含 `Get-CimInstance Win32_ComputerSystem`(控制台用户启发式仅在无 `$GrantSid` 的手工路径保留,故断言是「该启发式在 `if (-not $GrantSid)` 分支内」:对文本做括号配对切片,不要简单 `contains`;参考记忆「源码切片守护」陷阱:注释剥离、锚点唯一);
  - teardown 的匹配正则含 `mullion-win(:\S+)?$`,且**不再**含旧的 ` $Marker$` 单一形态;
  - setup 里 `-AuthorizeOnly` 分支**不含** `Add-WindowsCapability`、`sc.exe sdset`、`Set-Content -Path $cfg`(用切片断言:这三条只出现在非 AuthorizeOnly 路径);
  - 两个脚本文件**以 UTF-8 BOM 开头**(现状如此,Windows PowerShell 5.1 读中文靠它),改动后不得丢。
  每条断言先对改动前的文件跑,确认**红**(旧文件缺这些),再改。
- [ ] **Step 2: 改 win-setup.ps1:**
  - 参数块:`[string]$PubKey, [string]$NodeTag, [string]$GrantSid, [switch]$AuthorizeOnly`,且**在 `-EncodedCommand` 路径下这些变量由前置赋值给出**——所以不能用 `[Parameter(Mandatory)]`;改为脚本开头 `if (-not $PubKey) { throw 'PubKey 必填' }`,并对 `$NodeTag`(`^[0-9a-f]{8}$`)、`$GrantSid`(`^S-1-\d+(-\d+)+$`)再做一次与 Rust 同口径的校验(防御纵深)。手工路径(旧用法 `-PubKey` 单参)保持可用:`$NodeTag` 缺省为空 → `$Marker='mullion-win'` 旧形态。
  - 有 `$GrantSid`:跳过控制台用户检查;若当前身份 SID ≠ `$GrantSid` → `throw`「提权账户与 Mullion 运行账户不是同一个人」(因为后面写的 `$env:USERPROFILE\.ssh` 是提权账户的,会写错地方),ACE 用 `$GrantSid`。无 `$GrantSid`:保持原启发式。
  - 登记公钥按标记替换:先删除两个授权文件里结尾为 ` $Marker` 的旧行(同节点重装)再追加;不动其他标记的行。
  - `$AuthorizeOnly`:检查 sshd 服务存在(否则 throw),只做第 3 步(公钥登记 + `icacls`),然后 `Write-Host` 一行结果并退出;不碰服务、配置、防火墙、SDDL。
  - 末尾「节点侧要用的三样」输出保留(手工路径用),一键路径由 Rust 读文件,不依赖它。
  - **失败时停住**:整段包进 `try { ... } catch { Write-Host $_; Read-Host '按回车关闭'; exit 1 }`;成功路径末尾 `exit 0`(不停住,窗口自行关闭;提权窗口是一次性的)。
- [ ] **Step 3: 改 win-teardown.ps1:** 授权文件过滤改为 `Where-Object { $_ -notmatch ' mullion-win(:\S+)?$' }`;同步更新文件头注释与结尾提示。
- [ ] **Step 4:** 跑 `cargo test -p mullion-app --test win_scripts_static` 全绿;逐条临时还原对应改动确认测试会红(写进汇报)。
- [ ] **Step 5:** 提交 `feat(scripts): win-setup 支持节点标记/AuthorizeOnly/GrantSid,teardown 放宽匹配 (F402)`,**正文写明:PowerShell 无法在本机解析,未经实机验证,列入 Release 人工验收**。

### Task 3: 节点侧 `win` 脚本改造

**Files:** Modify `scripts/win-exec/win`;Test `crates/mullion-app/tests/win_node_script.rs`(新)

- [ ] **Step 1: 测试(用假 ssh/scp 记录参数,Linux 本机真跑 bash)**:在测试里造临时目录,放可执行的假 `ssh`/`scp`(把 argv 逐行写进日志文件后 `exit 0`),`PATH=假目录:$PATH`,`HOME=临时`,真跑 `scripts/win-exec/win`:
  - `~/.ssh/mullion-win.config` 存在、未设 `WIN_SSH_CONFIG` → ssh argv 含 `-F <HOME>/.ssh/mullion-win.config`;
  - 设了 `WIN_SSH_CONFIG` → 以它为准;
  - 两者都没有 → 不带 `-F`;
  - `win get /c/x.txt ./y` → scp argv 含 `-F …`、源 `win:/c/x.txt`、目标 `./y`;`win put ./a /c/b` → 源 `./a`、目标 `win:/c/b`;缺参数 → 退出码 2 且 stderr 含用法;
  - `get`/`put` 的路径参数以 `-` 开头 → 拒绝(防被当成 scp 选项);
  - 全部 `ControlPath=none` 仍在。
- [ ] **Step 2: 实现:** 配置文件解析顺序 `WIN_SSH_CONFIG` > `~/.ssh/mullion-win.config` > 无;新增 `get`/`put` 子命令(`scp -F … -q -- "$src" "$dst"`);`usage` 头部注释更新(sed 范围随之调整并测试之);`install` 子命令保持不变。
- [ ] **Step 3:** `shellcheck` 不可用就跳过并在汇报里写明;`bash -n scripts/win-exec/win` 必过。
- [ ] **Step 4:** 提交 `feat(scripts): win 默认读独立配置,新增 get/put (F402)`。

### Task 4: 节点装配 sh 生成器 + 真跑测试

**Files:** Create `crates/mullion-app/src/win_node.rs`(纯函数,`lib.rs` 注册);Test `crates/mullion-app/tests/win_node_install.rs`

- [ ] **Step 1: 写生成器签名与测试**

```rust
pub struct NodeInstall<'a> { pub port: u16, pub win_user: &'a str, pub host_pub: &'a str /* 已校验 */, pub win_tool: &'a str /* include_str!("../../../scripts/win-exec/win") */ }
pub fn install_script(n: &NodeInstall) -> Result<String, InstallError>
pub const CFG_REL: &str = ".ssh/mullion-win.config";
pub const KNOWN_REL: &str = ".ssh/known_hosts_mullion_win";
pub const WIN_REL: &str = ".local/bin/win";
```
  生成的 sh 要点(`set -eu`,`umask 077`):
  1. `mkdir -p ~/.ssh ~/.local/bin`,`chmod 700 ~/.ssh`;
  2. 经 heredoc(`<<'MULLION_WIN_EOF'`,**生成时断言 `win_tool` 不含该分隔符**)写 `win` 到同目录临时文件 → `chmod 755` → `mv -f`。目标是符号链接时先 `readlink -f` 取真实路径再写;
  3. 写 `~/.ssh/mullion-win.config`(内容见下)与 `~/.ssh/known_hosts_mullion_win`(一行 `mullion-win <host_pub>`),均 tmp+rename、`chmod 600`;
  4. 确保 `~/.local/bin/win` 存在后,若 `~/.local/bin` 不在 `$PATH` 里 → 最后输出一行 `NOTE:path` 供 Rust 判断是否提示「需重开 shell」。
  配置文件内容(与 Task 1 `parse_existing_cfg` 严格同格式,**两边引用同一组常量/格式串**):
```
# mullion-win host-pub-fp: <sha256 指纹或 host_pub 本体的 base64 末 16 字符,二选一,以 Task1 为准>
Host win
  HostName 127.0.0.1
  Port <port>
  User "<win_user>"
  IdentityFile ~/.ssh/mullion-win_ed25519
  IdentitiesOnly yes
  HostKeyAlias mullion-win
  UserKnownHostsFile ~/.ssh/known_hosts_mullion_win
  StrictHostKeyChecking yes
  BatchMode yes
```
  (`~` 在 ssh_config 里的 `IdentityFile`/`UserKnownHostsFile` 会被 ssh 展开,本机实验的配置用的是绝对路径;ssh 对这两项支持 `~` —— 在测试里用 `ssh -G -F cfg win` 实测展开结果,不凭记忆。)
- [ ] **Step 2: 测试(真跑 bash,临时 HOME)**:
  - 跑两遍,第二遍后:配置文件逐字节与第一遍相同;`known_hosts_mullion_win` 恰一行;`win` 内容等于输入;权限 600/755;
  - 预置 `~/.local/bin/win` 为指向另一文件的符号链接:跑后链接仍在、**目标文件**内容被更新;
  - `win_user` 含空格 → 配置里 `User "John Doe"`,且 `ssh -G -F` 解析出 `user John Doe`(本机有 ssh 才跑;无则测试自行 skip 并打印原因);
  - 注入用例:`win_user="x\"\nProxyCommand evil"`、`host_pub` 含换行 → `install_script` 返回 Err,不产出脚本;
  - 脚本在 `HOME` 里没有 `~/.ssh/mullion-win_ed25519` 时**不**创建它(密钥生成是 C2 单独一步)。
- [ ] **Step 3: 实现并全绿**;clippy/fmt。
- [ ] **Step 4:** 提交 `feat(app): 节点侧装配脚本生成器(幂等、tmp+rename、跟随符号链接) (F402)`。

### Task 5: 内嵌资源与哈希

**Files:** Create `crates/mullion-app/src/win_assets.rs`;Test 同文件

- [ ] 用 `include_str!` 内嵌 `win-setup.ps1`、`win-teardown.ps1`(仅供手册/测试,不下发)、`desktop.ps1`、`MullionWin.cs`、`win`;暴露 `pub fn helper_hash() -> String`(`desktop.ps1`+`MullionWin.cs` 内容的 fnv1a64 十六进制,C2 用它判断本机 `%LOCALAPPDATA%\mullion-win` 是否要重写重编)。
- [ ] 测试:`win-setup.ps1` 的 UTF-16 base64 编码后长度 < 30000(防脚本长大后悄悄超过命令行上限——这是 C2 失败的静默根因);`helper_hash` 对同内容恒定、改一个字节变化;五个资源均非空。
- [ ] 提交 `feat(app): 内嵌 Windows 侧脚本与辅助件并给出内容哈希 (F402)`。

### Task 6: 收口

- [ ] `cargo test --workspace > /tmp/test.log 2>&1; grep -nE "test result|FAILED|panicked" /tmp/test.log`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、`cargo test -p mullion-ffi --test dependency_direction`。
- [ ] 更新 `docs/windows-exec-via-tunnel.md`:新增「一键开启」一节(首选)说明新参数与 `win get/put`,手工步骤降为备选;并在 `spec.md` F402 条目的状态改为「C1 零件已备,C2/C3 待做」。
- [ ] 更新记忆 `slice-f402-a-b-progress.md`。不 bump、不发版。

---

## 自查
- spec §2 第 2/4/5/7/8 步、§3 冲突、§4 全部有对应零件;第 6 步端口顺延的**纯函数**在 T1,与隧道的联动在 C2;确认框/菜单/标题条/状态栏/Toast 在 C3。
- 已知需现场核实、非占位:T1 base64 依赖是否已有;T4 `ssh -G` 对 `~` 的展开;T4 指纹口径(T1/T4 须一致,实现者在 T1 先定、T4 引用同一函数)。
- 风险:PowerShell 改动全程无解析器,T2 只能做静态守护 —— 汇报与提交信息必须如实写「未验证」。
