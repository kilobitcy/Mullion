# F402-C2 开启流程编排 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把 C1 的纯函数与脚本串成「开启 Windows 连接」的完整后台流程(节点公钥 → Windows 探测 → 提权装配 → 现编辅助件 → 起隐藏隧道(端口顺延)→ 节点装配 → 自检),让 `App::start_win_open(..)` 一调用就跑完并给出结论。**C2 不含任何 UI 入口**(确认框、右键菜单、标题条标记属 C3),入口函数暂带 `#[allow(dead_code)] // C3 接入`。

**Architecture:** 三层。① `win_open.rs`:**纯状态机**(`Flow::on(Ev) -> Act`,零 IO/async),全部判据在这里,Linux 无头可测。② `win_host.rs`(本机 Windows IO:SCM 探测、读主机公钥、`ShellExecuteExW runas`、写辅助件并现编 DLL;非 Windows 一律返回 Err)与 `win_run.rs`(节点侧 exec:生成密钥、读配置、探端口、装配、自检)——**薄壳,只做一次 IO 并把结果装进 `Ev`**。③ `app.rs`:`UserEvent::WinOpen { node, ev }` 回流;`drive_win_open` 执行 `Act`(在 `_runtime` 上 spawn,结果经 proxy 回 App),事件循环全程不阻塞(T3/T7)。

**Tech Stack:** Rust、tokio、`mullion_ssh::exec::exec_with_timeout`、`windows-sys 0.59`(`ShellExecuteExW`/`WaitForSingleObject`/`GetExitCodeProcess`)。

**设计依据:** `docs/superpowers/specs/2026-12-08-f402-one-click-windows-link-design.md` §2/§3。C1 产物(`win_link.rs`/`win_node.rs`/`win_assets.rs`)直接复用,不重写。

---

## 范围与已知限制(先读)

- **无头可验证**(本机 Linux):`win_open` 状态机全部分支、`win_host` 里的纯函数(规划/参数/路径/哈希判定)、`win_run` 里的命令串与解析、事件接线的源码守护、`cargo build --target x86_64-pc-windows-gnu` 编过、`clippy -D warnings`。
- **必须 Windows 实机**(本计划只能写代码 + 脚手架,**一律标「未验证,需人工确认」**):UAC 弹窗与 `-EncodedCommand` 实跑、SCM 探测真值、现编 `MullionWin.dll`、`ShellExecuteExW` 取消/退出码语义、端到端 `win run`。最短验收清单见末尾。
- **无会话记录的连接不支持**:隐藏隧道要按 `session_id` 拨号;`HostConn.session_id == None`(CLI 直连/快速连接)时,`start_win_open` 直接 `Err("请先把这个连接保存为会话")`。这是 C2 的显式限制,须在最终汇报里披露。
- **依赖 feature 改动**:`windows-sys` 新增 `Win32_UI_Shell`、`Win32_System_Registry`(`SHELLEXECUTEINFOW` 的 cfg 门)两个 feature——不是新 crate,但属依赖清单改动,**最终汇报要点名**。`windows` crate 不动。
- 不自动写节点 `CLAUDE.md`;不做断线恢复;删会话**不**收链接(pane 不随会话关,链路保持到 pane 关闭,无泄漏)——此决定在 Task 5 写入 spec。

## 文件结构

| 文件 | 动作 | 职责 |
|---|---|---|
| `crates/mullion-app/src/win_open.rs` | 新建 | 纯状态机 `Flow`/`Ev`/`Act` + `plan_windows` + `port_denied` |
| `crates/mullion-app/src/win_host.rs` | 新建 | 本机 Windows IO + 其纯函数(`#[cfg(windows)]` 分平台实现) |
| `crates/mullion-app/src/win_run.rs` | 新建 | 节点侧 exec 薄壳 + 命令构造/解析纯函数 |
| `crates/mullion-app/src/lib.rs` | 改 | 注册三个模块 |
| `crates/mullion-app/Cargo.toml` | 改 | windows-sys 加两个 feature |
| `crates/mullion-app/src/host_sshd.rs` | 改 | scm 模块加 `exists()`(服务是否存在) |
| `crates/mullion-app/src/app.rs` | 改 | `UserEvent::WinOpen`、`win_open` 表、`start_win_open`/`drive_win_open`、`accept_tunnel_state` 的 Opening 分流、移除 dead_code 标注 |
| `crates/mullion-app/src/win_link.rs` | 改 | 移除 C1 纯函数上的 `cfg_attr(allow(dead_code))` |

提交约定:中文、带 `(F402)`,尾行 `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`。每个 Task 结束 `cargo test -p mullion-app` + `cargo clippy -p mullion-app --all-targets -- -D warnings` 绿再提交。

---

### Task 1: `win_open.rs` 纯状态机

**Files:**
- Create: `crates/mullion-app/src/win_open.rs`
- Modify: `crates/mullion-app/src/lib.rs`(加 `pub mod win_open;`,与 `win_link` 并列)

**设计要点**(实现者必读):
- `Flow::on(&mut self, ev: Ev) -> Act`:每个事件**恰好**产出一个动作;终态(`Done`/`Aborted`)后再来的事件一律 `Act::Idle`(迟到的旧回调不得复活流程)。
- `Act::Abort{reason}` 的执行方(App)**一律**走 `win_link_stop(node)`(幂等漏斗),所以状态机里不记「撤回哪些」。
- 端口顺延:`Ev::TunnelFailed(msg)` 里 `port_denied(msg)` 为真 → 换下一个候选;候选用尽 → Abort。其它失败 → 直接 Abort。`port_denied` 靠文案匹配,**必须**配一条与 `mullion_ssh::error::ConnectError::RemoteForwardDenied` 的 Display 对账的测试(措辞被改就红)。
- 冲突判据复用 `win_link::conflict_verdict`。主机公钥可能还不存在(全新 Windows,装配前没有 `ssh_host_ed25519_key.pub`):探测拿到公钥就**提权前**判冲突(省得用户点完 UAC 才被拒);拿不到就装配后再判。
- T11:`SelfCheck` 的 1s 间隔与 15 次上限是**从隧道 Running + 节点装配完成之后**起算,不是从调用点起算——状态机只在收到 `Ev::NodeInstalled(Ok)` 后才发第一个 `Act::SelfCheck`。

- [ ] **Step 1: 写测试骨架与类型(先红)**

`win_open.rs` 末尾 `#[cfg(test)] mod tests` 至少含下列测试(名字即规格,逐条写出完整断言):
  1. `happy_path_full_install_reaches_succeed`:`start` → GenNodeKey → NodeKey(Ok) → ProbeWindows → Probed(mode=Full, host_pub=None) → EnsureWindows{Full} → WindowsReady(Ok(host_pub)) → CheckNode → NodeCfg(无现有配置) → PrepareHelpers → HelpersReady(Ok) → OpenTunnel{2222} → TunnelRunning → InstallNode{2222} → NodeInstalled(Ok) → SelfCheck{delay_ms:0} → SelfChecked(Ok) → `Succeed{port:2222}`。
  2. `skip_elevation_when_windows_is_already_set_up`:Probed(mode=Skip, host_pub=Some) 后先 CheckNode,通过后 EnsureWindows{Skip}(Skip 仍要读公钥/用户名,由 IO 层处理),**不再**在装配后二次 CheckNode。
  3. `foreign_live_windows_is_refused_before_uac`:Probed(host_pub=Some)、NodeCfg(existing=另一指纹, listening=true) → `Abort`,且此前从未发过 `EnsureWindows`。
  4. `stale_foreign_config_is_overwritten`:同上但 listening=false → 继续。
  5. `fresh_install_checks_conflict_after_setup`:host_pub 起初 None,WindowsReady 后才出 `CheckNode`。
  6. `other_instance_open_refuses_at_start`:`Flow::start(ctx{other_instance_open:true})` 返回 `Abort`,之后任何事件 → `Idle`。
  7. `refuse_plan_aborts_with_its_message`:Probed(mode=Err(msg)) → `Abort{reason==msg}`。
  8. `port_denied_advances_then_exhausts`:连续 20 次 `TunnelFailed(被拒文案)` 依次给出 2222..=2241,第 21 次 `Abort`;非被拒文案(如「认证失败」)立刻 `Abort`。
  9. `port_denied_text_matches_the_real_error`:`port_denied(&ConnectError::RemoteForwardDenied{port:2222}.to_string())` 为真;`ListenFailed` 文案为假。
  10. `selfcheck_retries_until_cap_then_aborts`:`NotListening` 重试 `delay_ms:1000`,第 15 次后 Abort。
  11. `key_not_authorized_reauthorizes_exactly_once`:第一次 → `EnsureWindows{AuthorizeOnly}`,其 `WindowsReady(Ok)` 后回到 `SelfCheck{delay_ms:0}`;第二次再 `KeyNotAuthorized` → Abort。
  12. `host_key_mismatch_and_other_abort`:各自 Abort,reason 含原因文字。
  13. `cancel_aborts_from_any_stage_and_late_events_are_idle`:任一阶段 `Ev::Cancel` → Abort("已取消");之后 `TunnelRunning` → `Idle`。
  14. `plan_windows_table`:`plan_windows(WinFacts{..})` 全部组合:不存在→Full;存在+有标记+有本机授权标记→Skip;存在+有标记+无授权标记→AuthorizeOnly;存在+无标记+运行中→Err(含「不是 Mullion」);存在+无标记+未运行→Full。

- [ ] **Step 2: 跑一遍确认红**

Run: `cargo test -p mullion-app win_open 2>&1 | tail -20`
Expected: 编译失败(类型不存在)或全红。

- [ ] **Step 3: 写实现**

```rust
//! F402-C2:开启流程的**纯状态机**。零 IO、零 async、零 UI 类型。
//! 每一步的 IO 由 App 按 `Act` 去做(`win_host`/`win_run`),结果装成 `Ev` 喂回来。

use crate::win_link::{self, Conflict, ExistingCfg, SelfCheck};

/// 自检重试:`NotListening` 每隔 1s 重试,至多 15 次(≈15s)。
pub const SELFCHECK_ATTEMPTS: u32 = 15;
pub const SELFCHECK_INTERVAL_MS: u64 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnsureMode {
    /// 本机已装配且本节点已登记:不提权。
    Skip,
    /// sshd 已由 Mullion 装配,只给本节点公钥登记(仍需提权)。
    AuthorizeOnly,
    /// 全量装配(装 OpenSSH / 写配置 / 起服务 / 登记公钥)。
    Full,
}

/// `win_host::probe` 读到的本机事实(纯数据,便于单测规划)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WinFacts {
    pub sshd_exists: bool,
    pub sshd_running: bool,
    /// `sshd_config` 里有 `# mullion-win BEGIN` 标记(说明配置由 Mullion 装配)。
    pub cfg_marker: bool,
    /// 本机 `%LOCALAPPDATA%\mullion-win\authorized-<tag>` 存在(上次提权登记成功时写下)。
    pub authorized_marker: bool,
}

pub fn plan_windows(f: WinFacts) -> Result<EnsureMode, String> {
    if !f.sshd_exists {
        return Ok(EnsureMode::Full);
    }
    if f.cfg_marker {
        return Ok(if f.authorized_marker {
            EnsureMode::Skip
        } else {
            EnsureMode::AuthorizeOnly
        });
    }
    if f.sshd_running {
        return Err(
            "本机已有在用的 OpenSSH 服务,且它不是 Mullion 配置的;为免打断你的使用,不去改它。\
             请先停掉它,或手工按 docs/windows-exec-via-tunnel.md 装配。"
                .into(),
        );
    }
    Ok(EnsureMode::Full)
}

/// 隧道 `Failed` 文案是否「远端拒绝在该端口侦听」。文案来自
/// `mullion_ssh::error::ConnectError::RemoteForwardDenied` 的 Display,有对账测试钉着。
pub fn port_denied(msg: &str) -> bool {
    msg.contains("远端拒绝在端口")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub mode: Result<EnsureMode, String>,
    /// 主机公钥文件已存在时的规整串(`ssh-ed25519 <base64>`)。
    pub host_pub: Option<String>,
    /// Mullion 进程的 Windows 用户名(已过 `validate_win_user`)。
    pub win_user: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeCfg {
    pub existing: Option<ExistingCfg>,
    pub listening: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ev {
    NodeKey(Result<String, String>),
    Probed(Result<Probe, String>),
    /// 提权装配(或 Skip)完成,附本机主机公钥。
    WindowsReady(Result<String, String>),
    NodeCfg(Result<NodeCfg, String>),
    HelpersReady(Result<(), String>),
    TunnelRunning,
    /// 隐藏隧道在 Opening 阶段进了 `Failed(文案)`。
    TunnelFailed(String),
    NodeInstalled(Result<(), String>),
    SelfChecked(SelfCheck),
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    Idle,
    GenNodeKey,
    ProbeWindows,
    EnsureWindows { mode: EnsureMode },
    CheckNode,
    PrepareHelpers,
    OpenTunnel { port: u16 },
    /// 带上已定的端口、Windows 用户名、主机公钥,App 交给 `win_run::install`。
    InstallNode { port: u16, win_user: String, host_pub: String },
    SelfCheck { port: u16, delay_ms: u64 },
    Succeed { port: u16 },
    Abort { reason: String },
}

#[derive(Debug, Clone, Copy)]
pub struct Ctx {
    pub other_instance_open: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Stage {
    NodeKey,
    Probe,
    /// `after_setup`:冲突检查是装配之后才做的(此前没有主机公钥)。
    Conflict { after_setup: bool },
    Ensure { reauth: bool },
    Helpers,
    Tunnel { idx: usize },
    NodeInstall,
    SelfCheck { attempt: u32, reauthorized: bool },
    Finished,
}

pub struct Flow {
    stage: Stage,
    mode: EnsureMode,
    win_user: String,
    host_pub: Option<String>,
    ports: Vec<u16>,
    port: u16,
}

impl Flow {
    /// 开始。`other_instance_open` 为真 → 立即 Abort(流程进终态)。
    pub fn start(ctx: Ctx) -> (Flow, Act) {
        let mut f = Flow {
            stage: Stage::NodeKey,
            mode: EnsureMode::Full,
            win_user: String::new(),
            host_pub: None,
            ports: win_link::port_candidates().collect(),
            port: 0,
        };
        if ctx.other_instance_open {
            let a = f.abort("另一个 Mullion 窗口已经开着这个节点的 Windows 连接".into());
            return (f, a);
        }
        (f, Act::GenNodeKey)
    }

    fn abort(&mut self, reason: String) -> Act {
        self.stage = Stage::Finished;
        Act::Abort { reason }
    }

    pub fn is_finished(&self) -> bool {
        self.stage == Stage::Finished
    }

    pub fn on(&mut self, ev: Ev) -> Act {
        if self.stage == Stage::Finished {
            return Act::Idle;
        }
        if ev == Ev::Cancel {
            return self.abort("已取消".into());
        }
        match (self.stage.clone(), ev) {
            (Stage::NodeKey, Ev::NodeKey(r)) => match r {
                // 节点公钥本身只在装配时由 App 带去,状态机只确认它合法
                Ok(k) => match win_link::validate_pubkey(&k) {
                    Ok(_) => {
                        self.stage = Stage::Probe;
                        Act::ProbeWindows
                    }
                    Err(e) => self.abort(format!("节点公钥无效:{e:?}")),
                },
                Err(e) => self.abort(format!("生成节点密钥失败:{e}")),
            },
            (Stage::Probe, Ev::Probed(r)) => match r {
                Err(e) => self.abort(e),
                Ok(p) => match p.mode {
                    Err(msg) => self.abort(msg),
                    Ok(mode) => {
                        self.mode = mode;
                        self.win_user = p.win_user;
                        self.host_pub = p.host_pub;
                        if self.host_pub.is_some() {
                            self.stage = Stage::Conflict { after_setup: false };
                            Act::CheckNode
                        } else {
                            self.stage = Stage::Ensure { reauth: false };
                            Act::EnsureWindows { mode }
                        }
                    }
                },
            },
            (Stage::Conflict { after_setup }, Ev::NodeCfg(r)) => match r {
                Err(e) => self.abort(format!("读取节点现有配置失败:{e}")),
                Ok(n) => {
                    let hp = self.host_pub.clone().unwrap_or_default();
                    // other_instance_open 已在 start 处理,这里恒 false
                    match win_link::conflict_verdict(n.existing.as_ref(), &hp, n.listening, false)
                    {
                        Conflict::None | Conflict::Stale => {
                            if after_setup {
                                self.stage = Stage::Helpers;
                                Act::PrepareHelpers
                            } else {
                                self.stage = Stage::Ensure { reauth: false };
                                Act::EnsureWindows { mode: self.mode }
                            }
                        }
                        Conflict::OtherWindowsLive => self.abort(
                            "这个节点已经连着另一台 Windows,不去覆盖它;请先在那台上关闭连接".into(),
                        ),
                        Conflict::OtherInstanceOpen => {
                            self.abort("另一个 Mullion 窗口已经开着这个节点的 Windows 连接".into())
                        }
                    }
                }
            },
            (Stage::Ensure { reauth }, Ev::WindowsReady(r)) => match r {
                Err(e) => self.abort(e),
                Ok(hp) => {
                    let first = self.host_pub.is_none();
                    self.host_pub = Some(hp);
                    if reauth {
                        self.stage = Stage::SelfCheck {
                            attempt: 0,
                            reauthorized: true,
                        };
                        Act::SelfCheck {
                            port: self.port,
                            delay_ms: 0,
                        }
                    } else if first {
                        self.stage = Stage::Conflict { after_setup: true };
                        Act::CheckNode
                    } else {
                        self.stage = Stage::Helpers;
                        Act::PrepareHelpers
                    }
                }
            },
            (Stage::Helpers, Ev::HelpersReady(r)) => match r {
                Err(e) => self.abort(format!("准备 Windows 辅助件失败:{e}")),
                Ok(()) => {
                    self.stage = Stage::Tunnel { idx: 0 };
                    self.port = self.ports[0];
                    Act::OpenTunnel { port: self.port }
                }
            },
            (Stage::Tunnel { .. }, Ev::TunnelRunning) => {
                self.stage = Stage::NodeInstall;
                Act::InstallNode {
                    port: self.port,
                    win_user: self.win_user.clone(),
                    host_pub: self.host_pub.clone().unwrap_or_default(),
                }
            }
            (Stage::Tunnel { idx }, Ev::TunnelFailed(msg)) => {
                if port_denied(&msg) && idx + 1 < self.ports.len() {
                    self.stage = Stage::Tunnel { idx: idx + 1 };
                    self.port = self.ports[idx + 1];
                    Act::OpenTunnel { port: self.port }
                } else if port_denied(&msg) {
                    self.abort(format!(
                        "端口 {}–{} 都被占用,没有可用的",
                        self.ports[0],
                        self.ports[self.ports.len() - 1]
                    ))
                } else {
                    self.abort(msg)
                }
            }
            (Stage::NodeInstall, Ev::NodeInstalled(r)) => match r {
                Err(e) => self.abort(format!("节点装配失败:{e}")),
                Ok(()) => {
                    self.stage = Stage::SelfCheck {
                        attempt: 0,
                        reauthorized: false,
                    };
                    Act::SelfCheck {
                        port: self.port,
                        delay_ms: 0,
                    }
                }
            },
            (
                Stage::SelfCheck {
                    attempt,
                    reauthorized,
                },
                Ev::SelfChecked(c),
            ) => match c {
                SelfCheck::Ok => {
                    self.stage = Stage::Finished;
                    Act::Succeed { port: self.port }
                }
                SelfCheck::NotListening => {
                    if attempt + 1 < SELFCHECK_ATTEMPTS {
                        self.stage = Stage::SelfCheck {
                            attempt: attempt + 1,
                            reauthorized,
                        };
                        Act::SelfCheck {
                            port: self.port,
                            delay_ms: SELFCHECK_INTERVAL_MS,
                        }
                    } else {
                        self.abort("Windows 的 sshd 一直没有开始监听".into())
                    }
                }
                SelfCheck::KeyNotAuthorized if !reauthorized => {
                    self.stage = Stage::Ensure { reauth: true };
                    Act::EnsureWindows {
                        mode: EnsureMode::AuthorizeOnly,
                    }
                }
                SelfCheck::KeyNotAuthorized => {
                    self.abort("登记本节点公钥后仍被 Windows 拒绝".into())
                }
                SelfCheck::HostKeyMismatch => self.abort(
                    "节点记录的 Windows 主机指纹与当前不符;请先关闭连接再重新开启".into(),
                ),
                SelfCheck::Other(s) => self.abort(format!("自检失败:{s}")),
            },
            // 阶段对不上的事件 = 过期回调
            _ => Act::Idle,
        }
    }
}
```

> 实现者注意:`on` 里 `ev == Ev::Cancel` 需要 `Ev: PartialEq`(已 derive)。`HelpersReady` 之后 `ports[0]` 恒存在(`port_candidates` 非空,测试 8 钉着)。

- [ ] **Step 4: 跑测试至绿 + 逐条变异自证**

Run: `cargo test -p mullion-app win_open 2>&1 | tail -30` → 全绿。
变异自证(每条改完应有对应测试变红,再还原):(a) `port_denied` 改成永远 false;(b) `SELFCHECK_ATTEMPTS` 改 16;(c) `KeyNotAuthorized if !reauthorized` 去掉守卫;(d) `Stage::Finished` 早退删除;(e) `after_setup` 分支互换。把每条结果写进提交正文。

- [ ] **Step 5: 提交**

```bash
git add crates/mullion-app/src/win_open.rs crates/mullion-app/src/lib.rs
git commit -m "feat(app): 开启 Windows 连接的纯状态机(规划/冲突/端口顺延/自检重试) (F402)

跑了 win_open 14 条测试,并对 5 处判据做了变异自证。

Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 2: `win_host.rs` 本机 Windows IO

**Files:**
- Create: `crates/mullion-app/src/win_host.rs`
- Modify: `crates/mullion-app/src/lib.rs`、`crates/mullion-app/Cargo.toml`、`crates/mullion-app/src/host_sshd.rs`(scm 里加 `exists`)

**原则:** 非 Windows 平台所有 IO 函数 `Err("仅 Windows 支持".into())`,纯函数两平台都编、都测。Windows 代码本机不编译,**验证只能靠交叉编译**(Step 6)。

- [ ] **Step 1: 写纯函数的测试(先红)**

纯函数(两平台可测):
  - `helper_dir(local_app_data: &Path) -> PathBuf` = `<LOCALAPPDATA>/mullion-win`。
  - `authorized_marker(tag: &str) -> String` = `authorized-<tag>`。
  - `helpers_up_to_date(stored: Option<&str>, current: &str, dll_exists: bool) -> bool`:三者都满足才 true。
  - `compile_ps_args(cs_path: &Path, dll_path: &Path) -> Vec<String>`:`["-NoProfile","-ExecutionPolicy","Bypass","-Command", <cmd>]`,`<cmd>` 与 `scripts/win-exec/win` 的 `install` 子命令口径一致:`Add-Type -TypeDefinition (Get-Content '<cs>' -Raw -Encoding UTF8) -ReferencedAssemblies System.Drawing -OutputAssembly '<dll>' -OutputType Library`(路径里的 `'` 须加倍转义;测试含带单引号的路径)。
  - `elevate_args(encoded: &str) -> String` = `-NoProfile -ExecutionPolicy Bypass -EncodedCommand <encoded>`(`encoded` 只允许 base64 字符,否则 Err)。
  - `parse_whoami_sid(csv: &str) -> Result<String,String>`:`whoami /user /fo csv /nh` 输出形如 `"DESKTOP\me","S-1-5-21-..."`,取第二列、去引号,过 `win_link::validate_sid`。
  - `sshd_config_has_marker(text) -> bool` = 含 `# mullion-win BEGIN`。

- [ ] **Step 2: 红 → Step 3: 实现纯函数 → 绿**

Run: `cargo test -p mullion-app win_host 2>&1 | tail -20`

- [ ] **Step 4: 实现 IO 函数**

对外接口(签名固定,`win_run`/`app.rs` 依赖它):

```rust
/// 本机事实 + 主机公钥(若文件已存在)+ 当前用户名。
pub fn probe(tag: &str) -> Result<crate::win_open::Probe, String>;
/// 按 mode 提权装配(Skip 不提权),成功返回规整的主机公钥。
/// 阻塞(等 UAC 与脚本跑完,最长 10 分钟)——**只能在 spawn_blocking 里调**。
pub fn ensure(mode: EnsureMode, node_pubkey: &str, tag: &str) -> Result<String, String>;
/// 写 desktop.ps1 / MullionWin.cs,按 `helpers_up_to_date` 决定是否现编 DLL(60s 超时)。阻塞。
pub fn prepare_helpers() -> Result<(), String>;
```

Windows 实现要点(逐条,实现者照做):
1. `probe`:SCM 经 `host_sshd` 的 `scm` 模块——新增 `pub fn exists() -> Result<bool, u32>`(`OpenServiceW` 返回 `ERROR_SERVICE_DOES_NOT_EXIST` → `Ok(false)`),运行态沿用 `scm::state()`;`sshd_config` 在 `%ProgramData%\ssh\sshd_config`(用 `std::env::var_os("ProgramData")`),读不到按「无标记」;授权标记看 `helper_dir/authorized-<tag>`;主机公钥读 `%ProgramData%\ssh\ssh_host_ed25519_key.pub` → `win_link::parse_host_pub`,**文件不存在 → `host_pub: None`,存在但内容坏 → Err**;用户名取 `USERNAME` 环境变量过 `validate_win_user`。
2. `ensure`:`Skip` → 只读公钥(读不到 → Err)。否则:`grant_sid = parse_whoami_sid(whoami /user /fo csv /nh 输出)`(用 `std::process::Command`,`creation_flags(0x0800_0000)` 隐藏窗口);`SetupParams{pubkey,node_tag,grant_sid,authorize_only: mode==AuthorizeOnly}` → `elevated_script(&p, win_assets::SETUP_PS1)` → `encoded_command` → `ShellExecuteExW`:
   - `SHELLEXECUTEINFOW{ cbSize, fMask: SEE_MASK_NOCLOSEPROCESS, lpVerb: "runas", lpFile: "powershell.exe", lpParameters: elevate_args(..), nShow: 1 /*SW_SHOWNORMAL*/ , ..zeroed }`;调用失败时 `GetLastError()==1223 (ERROR_CANCELLED)` → `Err("你取消了管理员授权")`,其它 → `Err(format!("无法请求管理员权限(错误 {code})"))`。
   - `WaitForSingleObject(hProcess, 600_000)`;超时 → `CloseHandle` 后 Err("等待提权脚本超时");`GetExitCodeProcess` 取退出码;**句柄所有路径都要 `CloseHandle`**(用一个 Drop 守卫结构体,别手写多处)。
   - 退出码 0 → `std::fs::write(helper_dir/authorized-<tag>, "")`(先 `create_dir_all`),再读公钥(最多 5 次、间隔 500ms,服务刚起可能还没生成);非 0 → `Err(format!("装配脚本失败(退出码 {n}),详见刚才弹出的窗口"))`。
3. `prepare_helpers`:`helper_dir` 下写 `desktop.ps1`、`MullionWin.cs`(UTF-8 带 BOM 保持与 `win install` 一致即可,直接写 `win_assets` 的原字符串);`helper.hash` 存 `win_assets::helper_hash()`;`helpers_up_to_date` 为 true 则跳过编译;否则起 `powershell.exe` + `compile_ps_args`,隐藏窗口、60s 超时(`wait_timeout` 没有就轮询 `try_wait`,超时 `kill`),非 0 退出 → `Err(stderr 末 300 字)`;成功后写 `helper.hash`。
4. 非 Windows:三个函数全部 `Err("仅 Windows 支持".into())`。

- [ ] **Step 5: Cargo feature**

`crates/mullion-app/Cargo.toml` 的 `windows-sys` features 末尾加:
```toml
    # F402:提权装配 —— ShellExecuteExW("runas")。SHELLEXECUTEINFOW 的 cfg 门挂在 Registry 上。
    "Win32_UI_Shell",
    "Win32_System_Registry",
```
(`WaitForSingleObject`/`GetExitCodeProcess` 在已开的 `Win32_System_Threading`;`CloseHandle` 在 `Win32_Foundation`。)

- [ ] **Step 6: 交叉编译 + 全量测试**

Run:
```bash
cargo build --release --target x86_64-pc-windows-gnu -p mullion-app 2>&1 | tail -15
cargo test -p mullion-app win_host 2>&1 | tail -10
cargo clippy -p mullion-app --all-targets -- -D warnings
cargo clippy -p mullion-app --target x86_64-pc-windows-gnu --all-targets -- -D warnings 2>&1 | tail -15
```
Expected: 都通过。Windows 目标 clippy 若本机装不全工具链导致无法跑,**如实记录**而不是跳过不说。

- [ ] **Step 7: 提交**(正文写明:Windows 代码仅过交叉编译,**未实机**)

---

### Task 3: `win_run.rs` 节点侧 exec

**Files:**
- Create: `crates/mullion-app/src/win_run.rs`
- Modify: `crates/mullion-app/src/lib.rs`

**原则:** 命令串与输出解析是纯函数(可测);`async fn` 只做「取连接 → `exec_with_timeout` → 套解析」。**禁止**在 `exec_with_timeout` 外再套 `tokio::time::timeout`(会泄漏 channel);`exit_status == None` 一律算失败。

- [ ] **Step 1: 纯函数测试(先红)**

  - `node_key_command() -> Vec<u8>`:`umask 077; mkdir -p "$HOME/.ssh"; [ -f "$HOME/.ssh/mullion-win_ed25519" ] || ssh-keygen -q -t ed25519 -N '' -C mullion-win -f "$HOME/.ssh/mullion-win_ed25519" </dev/null; cat "$HOME/.ssh/mullion-win_ed25519.pub"`。测试:含 `ed25519.pub`、含 `-N ''`、**不含**任何用户可控字符串(无参数)。路径常量与 `win_node::KEY_REL` 对齐——把 `KEY_REL` 改成 `pub(crate)` 并在测试里断言命令里出现它(防两处口径漂移)。
  - `read_cfg_command() -> Vec<u8>`:`cat "$HOME/<CFG_REL>" 2>/dev/null; true`(文件不存在也算成功,输出空)。
  - `parse_cfg(text: &str) -> Option<ExistingCfg>` = 直接转调 `win_link::parse_existing_cfg`(空/缺项 → `None`);测试含「空串」「缺指纹」「完整」三种。
  - `listen_command(port: u16) -> Vec<u8>`:`timeout 2 bash -c 'exec 3<>/dev/tcp/127.0.0.1/<port>' >/dev/null 2>&1 && echo yes || echo no`(`port` 是 `u16`,只会是数字);`parse_listen(stdout) -> bool`(trim 后 `== "yes"`)。
  - `read_node_cfg` 的两步:先 `read_cfg_command` 得到现有配置;有现有配置才对**它记录的端口**跑 `listen_command`(无配置 → `listening:false`,不发第二条)。
  - `selfcheck_command() -> Vec<u8>`:`"$HOME/.local/bin/win" run 'Write-Output ok'`(绝对路径,不依赖 PATH——`~/.local/bin` 未必在非交互 PATH 里;路径常量用 `win_node::WIN_REL`)。
  - `classify_exec(out: &ExecOutcome) -> SelfCheck`:`exit_status==None` → `Other("远端没有返回退出码")`,否则 `win_link::classify_selfcheck(code as i32, stdout, stderr)`(lossy UTF-8)。

- [ ] **Step 2: 红 → 实现 → 绿**

- [ ] **Step 3: 写 4 个 async 薄壳**(无单测,靠 Task 4 的接线守护 + 实机)

```rust
pub async fn gen_node_key(conn: &Arc<SshConnection>) -> Result<String, String>;     // 退出码≠0 → Err(stderr 末 300 字);成功 → validate_pubkey 规整串
pub async fn read_node_cfg(conn: &Arc<SshConnection>, port: u16) -> Result<NodeCfg, String>;
pub async fn install(conn: &Arc<SshConnection>, n: &win_node::NodeInstall<'_>) -> Result<(), String>; // install_script → exec;生成失败(InstallError)→ Err(格式化)
pub async fn selfcheck(conn: &Arc<SshConnection>) -> SelfCheck;
```
超时:`gen_node_key` 20s、`read_node_cfg` 10s、`install` 30s、`selfcheck` 20s(高延迟链路上 `win run` 要过隧道回到 Windows 再启 PowerShell,放宽)。`exec` 出错(`ExecError`)→ 各自 Err/`SelfCheck::Other(格式化)`。

- [ ] **Step 4: clippy + 提交**

---

### Task 4: App 接线(事件、驱动、Opening 分流)

**Files:**
- Modify: `crates/mullion-app/src/app.rs`、`crates/mullion-app/src/win_link.rs`

**设计:**
- `UserEvent::WinOpen { node: String, run: u64, ev: crate::win_open::Ev }`。`run` = 本次开启的流水号(App 内单调自增),**过期判据**:`self.win_open` 表里该节点的 `run` 不等 → 丢(取消后重开,旧回调不得喂新流程)。
- `App.win_open: BTreeMap<String, OpenRun>`,`OpenRun{ run: u64, flow: Flow, session_id: SessionId, conn: Arc<SshConnection>, node_pubkey: Option<String>, tag: String }`。
- 入口 `start_win_open(&mut self, generation: u64, pane: PaneId) -> Result<(), String>`(`#[allow(dead_code)] // C3 接入`):
  1. 从 tab 里找该 pane 的 `HostConn`:`session_id` 为 `None` → `Err("请先把这个连接保存为会话")`;节点键 = `win_link::node_key(最终一跳 user, host, port)`——取 `HostConn.cfg`(`Some(SshConfig)` 的 `user/host/port`,即最终一跳;`hops` 是跳板不参与);`cfg == None` → `Err("这个连接缺少拨号参数,无法确定节点")`。
  2. `self.win_links.begin(node, connected_panes_of_node)`——「该节点已连接的 pane 集合」按 `connected_win_panes` 同口径、再按节点键过滤(新增 `connected_win_panes_of(&tabs, &node)`,与 `connected_win_panes` 共用同一个 `is_connected(p)` 判据函数,**不要**复制第二份条件)。`AlreadyThere`→`Err("这个节点已经开着(或正在开启)")`,`NoPane`→`Err("没有已连接的窗格")`。
  3. `other_instance_open`:读 `mullion_store::read_other_tunnels(..)`,有任一条 `tunnel == TunnelId::hidden_for(&node)` 且 state ≠ Failed 即为真。
  4. `Flow::start(ctx)` → 执行首个 `Act`;**状态栏/提示**:`set_toast(Busy, "正在开启 Windows 连接…")`(C3 再换成专用提示条)。
- `drive_win_open(&mut self, node: &str, act: Act)`:按 `Act` 分发,**每个都 spawn 在 `_runtime` 上**,完成后 `proxy.send_event(UserEvent::WinOpen{..})`:
  - `GenNodeKey` → `win_run::gen_node_key(&conn)` → `Ev::NodeKey`(成功时把公钥存进 `OpenRun.node_pubkey`,在事件回流处理里存)。
  - `ProbeWindows` → `spawn_blocking(win_host::probe(tag))` → `Ev::Probed`。
  - `EnsureWindows{mode}` → `spawn_blocking(win_host::ensure(mode, pubkey, tag))` → `Ev::WindowsReady`。
  - `CheckNode` → `win_run::read_node_cfg(&conn, 端口)`:端口取**候选首个**(2222)——节点上现有配置里的 `Port` 才是它在用的端口,所以 `read_node_cfg` 应先读配置得到现有端口再探测该端口;实现时把 `read_cfg_command` 拆成两步:先 `cat` 配置,解析出 `ExistingCfg.port` 后再探听(无现有配置则 `listening=false`);拆分与测试已在 Task 3。
  - `PrepareHelpers` → `spawn_blocking(win_host::prepare_helpers)` → `Ev::HelpersReady`。
  - `OpenTunnel{port}` → 先 `self.stop_tunnel(hidden_id)`(清掉上一个被拒的运行表行,幂等),再 `win_link_open_tunnel(node, session_id, port)`;`Err(e)`(同步失败,如闸拒绝)→ 直接把 `Ev::TunnelFailed(e)` 喂回(`drive` 内递归一层即可,用循环避免深栈)。**Running/Failed 由 `accept_tunnel_state` 分流**(下一条)。
  - `InstallNode{..}` → `win_run::install(&conn, &NodeInstall{ port, win_user, host_pub, win_tool: win_assets::WIN_TOOL })` → `Ev::NodeInstalled`。
  - `SelfCheck{port:_, delay_ms}` → `sleep(delay)` 后 `win_run::selfcheck` → `Ev::SelfChecked`。sleep 在 spawn 的任务里(**不**阻塞事件循环,T3/T7)。
  - `Succeed{port}` → `win_links.set_open(node, port)`;移除 `win_open` 表项;`set_toast(Ok, "Windows 连接已开启")`;`publish_tunnel_state(false)`。
  - `Abort{reason}` → `win_link_stop(node)`;移除表项;`set_toast(Err, format!("开启 Windows 连接失败:{reason}"))`。
  - `Idle` → 无。
- `accept_tunnel_state` 的隐藏分支**前面**加分流:`id.is_hidden()` 且 `win_links.phase(node)==Some(Phase::Opening)`:`Running` → `Ev::TunnelRunning`;`Failed(msg)` → `Ev::TunnelFailed(msg)`;其余状态(Connecting/Reconnecting/Stopped)忽略;**return**(不走「已断开」toast 与 `tunnel_failed` 移除链接——此时链接归开启流程管,Abort 时统一收)。`Open` 阶段的行为保持不变。
- 取消:`cancel_win_open(&mut self, node)`(`#[allow(dead_code)] // C3`):喂 `Ev::Cancel`。提权已发出时只能「停止等待」——`win_host::ensure` 阻塞在线程里,无法中断;取消后该线程跑完,结果回来时 `run` 已失配被丢(**如实写进 C3 的提示文案:装配可能仍在后台完成**)。

- [ ] **Step 1: 接线守护测试(先红)**——全部为源码切片守护,沿用文件内的 `prod_src()/strip_comments/body_of` 工具(注意 `source-slice-guards-do-not-strip-comments` 教训:先 `strip_comments` 再切):
  1. `win_open_events_are_dropped_unless_their_run_is_current`:`UserEvent::WinOpen` 的处理臂里比对 `run`。
  2. `opening_tunnel_states_are_routed_to_the_flow_not_the_disconnect_path`:`accept_tunnel_state` 中 `Phase::Opening` 判断出现在 `tunnel_failed(` 之前,且该分支含 `return`。
  3. `no_win_open_io_runs_on_the_event_loop`:`drive_win_open` 体内出现 `win_host::`/`win_run::` 的每处前面最近的 `spawn`/`spawn_blocking` 都存在(切片:体内不得出现不在 spawn 闭包里的 `win_host::`——用「出现次数 ≤ `spawn_blocking(` 次数」的粗判 + 人工复核)。
  4. `open_tunnel_clears_the_previous_runtime_row_first`:`Act::OpenTunnel` 臂里 `stop_tunnel(` 在 `win_link_open_tunnel(` 之前。
  5. `abort_always_goes_through_the_single_stop_funnel`:`Act::Abort` 臂里有 `win_link_stop(`,且 `win_open` 的任何地方都不直接调用 `win_links.stopped(`。
  6. `connected_panes_of_node_shares_the_connected_predicate`:`connected_win_panes` 与 `connected_win_panes_of` 都调用同一个 `pane_is_connected(`。
  变异自证:每条各举一个会变红的改动并实测(与 B 阶段一致)。

- [ ] **Step 2: 红 → 实现 → 绿**,并**移除** `win_link_open_tunnel` 的 `#[allow(dead_code)]`(此时它有了调用方)和 `win_link.rs` 里 C1 纯函数上的 `#[cfg_attr(not(test), allow(dead_code))] // C2 接入`(逐个确认有调用方;`claude_md_snippet` 属 C3,保留标注并把注释改成 `// C3 接入`)。`start_win_open`/`cancel_win_open` 加 `#[allow(dead_code)] // C3 接入`。

- [ ] **Step 3: 全量**

Run:
```bash
cargo test --workspace > /tmp/test.log 2>&1; grep -nE "test result|FAILED|panicked" /tmp/test.log
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
cargo build --release --target x86_64-pc-windows-gnu -p mullion-app 2>&1 | tail -5
```
Expected: 全 ok、0 FAILED、clippy/fmt 无输出、交叉编译通过。

- [ ] **Step 4: 提交**(正文列出跑过的守护:`win_open` 14 条、`win_host`、`win_run`、6 条接线守护;T3/T7/T11 说明)

---

### Task 5: 收尾文档与记忆

**Files:**
- Modify: `docs/superpowers/specs/2026-12-08-f402-one-click-windows-link-design.md`(§3 补「删会话不收链接」决定与「无会话记录的连接不支持」)、`docs/windows-exec-via-tunnel.md`(「一键开启」节补 C2 状态)、`spec.md`(F402 行)
- 记忆:更新 `/home/ubuntu/.claude/projects/-data-Mullion/memory/slice-f402-a-b-progress.md`(C2 完成、教训、C3 待办)

- [ ] **Step 1:** 文档补丁(只写事实:C2 完成、无 UI 入口、Windows 部分未实机)。
- [ ] **Step 2:** 终审:派 `reviewer` 型子代理只读复核 Task 1 状态机与 Task 4 接线(给代码不给结论);涉及提权/权限,按全局规则起 review subagent。
- [ ] **Step 3:** 提交文档;更新记忆。

---

## C2 人工验收最短清单(Windows 实机,C3 有入口后一并做)

> 以下**全部未验证**,Release notes 必须原样列出。
1. 全新装配:UAC 弹出 → 脚本窗口跑完关闭 → 节点 `~/.local/bin/win run 'Write-Output ok'` 回 `ok`(含首次装 OpenSSH 的耗时)。
2. 取消 UAC:Mullion 提示「你取消了管理员授权」,**节点与本机均无残留**(节点 `~/.ssh/mullion-win.config` 不存在、无隐藏隧道)。
3. 第二个节点:只弹一次 UAC(`-AuthorizeOnly`),不重装 sshd。
4. 本机已有在用的非 Mullion sshd:被拒且不改它的配置。
5. 端口 2222 被占:自动顺延到 2223,`win run` 仍通。
6. 现编 DLL:首次出现 `%LOCALAPPDATA%\mullion-win\MullionWin.dll`;不改辅助件再开不重编(看 `helper.hash`)。
7. 失败窗口停住、退出码 1 时 Mullion 的提示含退出码。
8. 自检阶段高延迟链路(代理)下 15s 内通过,不误报失败(T11)。

## Self-Review

- **Spec 覆盖**:§2 第 0–8 步 → Task 1 状态机 + Task 2/3 IO + Task 4 驱动;冲突三态 → Task 1 测试 3/4/5/6;取消语义 → Task 4;节点键取最终一跳 → Task 4 入口 1;删会话/无会话限制 → 范围节 + Task 5。确认框(第 1 步)属 C3,入口函数前置条件写明「调用方已确认」。
- **占位扫描**:Task 2/3 的 Windows API 与 async 薄壳给的是逐条要点而非整段代码——因为那部分无法在本机验证,整段贴出只会制造「看起来验证过」的错觉;实现者须以交叉编译与上方人工清单为准。
- **类型一致**:`EnsureMode`/`Probe`/`NodeCfg`/`Ev`/`Act` 在 Task 1 定义,Task 2(`probe`/`ensure` 签名)、Task 3(`NodeCfg`)、Task 4(驱动)按同名使用。Task 4 对 `read_node_cfg` 的拆分要求(`parse_cfg` + `listen_command`)已回写到 Task 3 的测试要求里,实现者以 Task 3 最终签名为准并同步 Task 4。
