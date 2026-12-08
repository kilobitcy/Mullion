# F402-A 地基(纯逻辑 + ssh 断即终止) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 落下 F402「一键开启 Windows 连接」所依赖的、**不碰 UI、不碰 Windows API、可无头单测**的全部地基:`-R` 隧道「断即终止」选项、隐藏隧道 id 空间、节点键/公钥校验/自检分类/`win_link` 状态机。

**Architecture:** 设计见 `docs/superpowers/specs/2026-12-08-f402-one-click-windows-link-design.md`(下称「设计」)。本计划只做设计 §1 的 id 空间与终态、§2 第 0/2/8 步的纯判据、§3 的集合口径。依赖方向不变:ssh 只加一个选项;store 只加 id 函数;app 新增一个零 IO 的纯模块 `win_link.rs`。

**Tech Stack:** Rust workspace;tokio;russh 0.54.5 假 sshd 集成测试(沿用 `crates/mullion-ssh/tests/tunnel_forward.rs` 脚手架)。

**本计划不做(留给 F402-B/C,待 A 落地后按真实签名另写):**
- B:`start_tunnel` 拆出 `start_tunnel_with(record)` 核心并把 F401 的源码守护改钉核心;`win_link` 接进 App(事件、漏斗 `win_link_stop`、周期对账、退出收口);按端口顺延逐个请求;导入包/云备份**拒收保留区 id** 的守护(需先查导入入口,本计划未覆盖);状态栏计数改统计运行表。
- C:`win-setup.ps1` 的 `-AuthorizeOnly`/`-GrantSid`/每节点标记、`win-teardown.ps1` 放宽匹配;`ShellExecuteExW runas` + `-EncodedCommand`;内嵌资源与本机现编 DLL;节点 sh 装配脚本与 `win` 的 `get/put`/默认配置文件;F402 确认框;右键菜单/标题条/状态栏 UI。

**与设计的一处有意偏差:** 设计 §1 写「首次 Running 之后任何断开 → Failed」。本计划实现为「**任何**失败(含首次拨号失败、`RemoteForwardDenied`)都直接 Failed、不退避」。理由:开启流程在等 Running,首拨失败时让用户看到 `Reconnecting` 毫无意义,且端口顺延(B)靠「被拒立即返回」驱动。Task 1 末尾同步改设计文档。

---

### Task 1: ssh — `TunnelOpts { end_on_disconnect }`

**Files:**
- Modify: `crates/mullion-ssh/src/tunnel.rs`(`handle_failure`、`spawn_tunnel`,约 :425-:575)
- Test: `crates/mullion-ssh/tests/tunnel_forward.rs`

- [ ] **Step 1: 写失败测试** — 在 `tunnel_forward.rs` 的 `use` 区把
  `use mullion_ssh::tunnel::{spawn_tunnel, Forward, TunnelDial, TunnelState};` 改为
  `use mullion_ssh::tunnel::{spawn_tunnel, spawn_tunnel_with, Forward, TunnelDial, TunnelOpts, TunnelState};`,
  在 `spawn_freezable_proxy` 之后加辅助:

```rust
/// 夹在客户端和假 sshd 之间的 TCP 代理。`kill` 置位后两个方向都立刻关 socket —— 模拟链路被掐断
/// (与 `spawn_freezable_proxy` 的「半死」相对:这里 TCP 真的断了)。置位后新进来的连接也立刻被关。
async fn spawn_killable_proxy(
    upstream: std::net::SocketAddr,
    kill: Arc<std::sync::atomic::AtomicBool>,
) -> std::net::SocketAddr {
    use std::sync::atomic::Ordering;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let Ok(server) = TcpStream::connect(upstream).await else {
                return;
            };
            let (mut cr, mut cw) = client.into_split();
            let (mut sr, mut sw) = server.into_split();
            let kill = kill.clone();
            tokio::spawn(async move {
                let (mut a, mut b) = ([0u8; 4096], [0u8; 4096]);
                loop {
                    if kill.load(Ordering::SeqCst) {
                        return; // 丢掉两半 → 两端 socket 都关
                    }
                    tokio::select! {
                        r = cr.read(&mut a) => match r {
                            Ok(0) | Err(_) => return,
                            Ok(n) => if sw.write_all(&a[..n]).await.is_err() { return },
                        },
                        r = sr.read(&mut b) => match r {
                            Ok(0) | Err(_) => return,
                            Ok(n) => if cw.write_all(&b[..n]).await.is_err() { return },
                        },
                        _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                    }
                }
            });
        }
    });
    addr
}
```

  文件末尾加三条测试:

```rust
fn remote_forward(port: u16, target_port: u16) -> Forward {
    Forward::Remote {
        bind: "127.0.0.1",
        port,
        target: ("127.0.0.1".into(), target_port),
        on_target: Arc::new(|_| {}),
    }
}

fn count(seen: &Arc<Mutex<Vec<TunnelState>>>, f: impl Fn(&TunnelState) -> bool) -> usize {
    seen.lock().unwrap().iter().filter(|s| f(s)).count()
}

/// 对照组:默认选项下链路被掐断会进退避重连。没有这条,下面两条「不重连」可能只是代理没真断而假绿。
#[tokio::test]
async fn by_default_a_dropped_link_goes_into_backoff_and_redials() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let echo = spawn_tcp_echo().await;
    let echoed: Echoed = Arc::new(Mutex::new(Vec::new()));
    let sshd = spawn_fwd_server(true, echoed).await;
    let kill = Arc::new(AtomicBool::new(false));
    let proxy = spawn_killable_proxy(sshd, kill.clone()).await;
    let (seen, on_state) = sink();
    let _h = spawn_tunnel(remote_forward(18091, echo.port()), dial_to(proxy), on_state);
    assert!(wait_for(|| count(&seen, |s| matches!(s, TunnelState::Running)) == 1).await);
    kill.store(true, Ordering::SeqCst);
    assert!(
        wait_for(|| count(&seen, |s| matches!(s, TunnelState::Reconnecting { .. })) >= 1).await,
        "对照组:默认选项掐断链路后应进 Reconnecting,实际 {:?}",
        seen.lock().unwrap()
    );
}

/// F402:`end_on_disconnect` 下,Running 之后链路断开 → 终态 Failed,且**不再拨号**。
/// 「执行权不能自己回来」(ADR-015 复核)靠这条守住。
#[tokio::test]
async fn end_on_disconnect_fails_and_never_redials_after_the_link_drops() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let echo = spawn_tcp_echo().await;
    let echoed: Echoed = Arc::new(Mutex::new(Vec::new()));
    let sshd = spawn_fwd_server(true, echoed).await;
    let kill = Arc::new(AtomicBool::new(false));
    let proxy = spawn_killable_proxy(sshd, kill.clone()).await;
    let (seen, on_state) = sink();
    let _h = spawn_tunnel_with(
        remote_forward(18092, echo.port()),
        dial_to(proxy),
        on_state,
        TunnelOpts {
            end_on_disconnect: true,
        },
    );
    assert!(wait_for(|| count(&seen, |s| matches!(s, TunnelState::Running)) == 1).await);
    kill.store(true, Ordering::SeqCst);
    assert!(
        wait_for(|| count(&seen, |s| matches!(s, TunnelState::Failed(_))) == 1).await,
        "掐断后必须落到 Failed,实际 {:?}",
        seen.lock().unwrap()
    );
    // 退避的第一档延迟远小于 2 秒;给足时间让「错误地重拨」有机会发生
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let st = seen.lock().unwrap().clone();
    assert_eq!(
        st.iter().filter(|s| matches!(s, TunnelState::Connecting)).count(),
        1,
        "不得再次拨号,实际轨迹 {st:?}"
    );
    assert!(
        !st.iter().any(|s| matches!(s, TunnelState::Reconnecting { .. })),
        "不得进退避,实际轨迹 {st:?}"
    );
}

/// F402:首次拨号就失败(这里用被拒绝的远端侦听代表)同样直接 Failed。
/// 端口顺延(F402-B)靠「被拒立即返回」驱动。
#[tokio::test]
async fn end_on_disconnect_also_fails_immediately_when_the_server_denies_the_listen() {
    let echoed: Echoed = Arc::new(Mutex::new(Vec::new()));
    let sshd = spawn_fwd_server(false, echoed).await;
    let (seen, on_state) = sink();
    let _h = spawn_tunnel_with(
        remote_forward(18093, 1),
        dial_to(sshd),
        on_state,
        TunnelOpts {
            end_on_disconnect: true,
        },
    );
    assert!(wait_for(|| count(&seen, |s| matches!(s, TunnelState::Failed(_))) == 1).await);
    assert_eq!(count(&seen, |s| matches!(s, TunnelState::Reconnecting { .. })), 0);
}
```

- [ ] **Step 2: 跑测试确认失败**

  Run: `cargo test -p mullion-ssh --test tunnel_forward end_on_disconnect 2>&1 | tail -15`
  Expected: 编译失败,`unresolved import ... spawn_tunnel_with / TunnelOpts`。

- [ ] **Step 3: 实现** — `crates/mullion-ssh/src/tunnel.rs`:

  (a) 在 `TunnelHandle` 定义之前加:

```rust
/// 监管循环的可选行为。默认值 = 既有行为(退避重连)。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TunnelOpts {
    /// F402:`true` = **任何**失败(首拨失败、被拒、Running 之后断开)都直接 `Failed`,
    /// 不退避、不重拨。用于「执行权隧道」:断了就是断了,不能自己回来(ADR-015 复核)。
    pub end_on_disconnect: bool,
}
```

  (b) `handle_failure` 加参数并在开头短路:

```rust
async fn handle_failure(
    err: ConnectError,
    attempt: &mut u32,
    stop: &mut tokio::sync::watch::Receiver<bool>,
    on_state: &StateSink,
    end_now: bool,
) -> bool {
    if end_now {
        on_state(TunnelState::Failed(err.to_string()));
        return false;
    }
    *attempt += 1;
    // ……其余原样不动
```

  (c) 把 `pub fn spawn_tunnel(...) -> TunnelHandle {` 整体改名为 `spawn_tunnel_with`,签名加 `opts: TunnelOpts`,并在其上方新增委托:

```rust
pub fn spawn_tunnel(forward: Forward, dial: TunnelDial, on_state: StateSink) -> TunnelHandle {
    spawn_tunnel_with(forward, dial, on_state, TunnelOpts::default())
}

/// 同 [`spawn_tunnel`],可带 [`TunnelOpts`]。
pub fn spawn_tunnel_with(
    forward: Forward,
    dial: TunnelDial,
    on_state: StateSink,
    opts: TunnelOpts,
) -> TunnelHandle {
```
  (原 `spawn_tunnel` 上方那段文档注释移到 `spawn_tunnel_with` 上方保留。)

  (d) 函数体内**三处** `handle_failure(e, &mut attempt, &mut stop_rx, &on_state)` 都在末尾追加 `, opts.end_on_disconnect`(拨号失败、`request_remote_forward` 失败、`death` 之后)。`opts` 是 `Copy`,`async move` 直接捕获。

  (e) 若 `tunnel.rs` 的 `mod tests` 里有直接调用 `handle_failure` 的用例,同样补 `, false`。

- [ ] **Step 4: 跑测试**

  Run: `cargo test -p mullion-ssh --test tunnel_forward 2>&1 | grep -E "test result|FAILED|panicked|end_on_disconnect|by_default"`
  Expected: 全部 PASS(含既有 `remote_forward_denied_by_the_server_gives_up_without_retrying` 与两条 F401 冻结测试)。

  Run: `cargo test -p mullion-ssh 2>&1 | grep -E "test result|FAILED"`
  Expected: 全部 ok。

- [ ] **Step 5: 同步设计文档** — 把设计 §1「终态」一条里「首次 Running 之后任何断开 → 发 `Failed` 并退出」改为「**任何**失败(含首拨失败、远端拒绝)→ 发 `Failed` 并退出」。

- [ ] **Step 6: Commit**

```bash
git add crates/mullion-ssh docs/superpowers/specs/2026-12-08-f402-one-click-windows-link-design.md
git commit -m "feat(ssh): -R 隧道可选「断即终止」,任何失败直接 Failed 不退避 (F402)

跑了 tunnel_forward 全部用例(含对照组 by_default_a_dropped_link_goes_into_backoff_and_redials)。

Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 2: store — 隐藏隧道 id 空间

**Files:**
- Modify: `crates/mullion-store/src/tunnel.rs`(`TunnelId` 之后;测试在文件已有 `mod tests` 里)

保留区 = 最高位为 1。隐藏隧道**永不落盘**(TOML 整数是 i64,装不下),所以与库内 `max+1` 分配互不相干;id 由节点键确定性导出,使同机另一实例读 F338 状态文件时能认出是同一节点。

- [ ] **Step 1: 写失败测试** — 在 `tunnel.rs` 的 `mod tests` 里加:

```rust
    #[test]
    fn a_hidden_id_is_stable_across_runs_and_lives_in_the_reserved_half() {
        // 钉死数值:换哈希实现会让「同机另一实例认同一节点」静默失效,这条要当场红
        assert_eq!(fnv1a64("ubuntu@192.168.1.77:22"), 0xa882_4973_f977_5c86);
        let id = TunnelId::hidden_for("chenyu@example.com:2222");
        assert_eq!(id.0, 0xf9f6_f801_3e61_5820);
        assert!(id.is_hidden());
        assert_eq!(id, TunnelId::hidden_for("chenyu@example.com:2222"));
    }

    #[test]
    fn different_nodes_get_different_hidden_ids_and_normal_ids_are_never_hidden() {
        assert_ne!(
            TunnelId::hidden_for("a@h:22"),
            TunnelId::hidden_for("b@h:22")
        );
        for n in [1u64, 2, 999, u32::MAX as u64, (1 << 63) - 1] {
            assert!(!TunnelId(n).is_hidden(), "{n}");
        }
    }
```

- [ ] **Step 2: 确认失败**

  Run: `cargo test -p mullion-store tunnel::tests::a_hidden 2>&1 | tail -8`
  Expected: 编译失败,`fnv1a64`/`hidden_for` 未定义。

- [ ] **Step 3: 实现** — `TunnelId` 定义之后加:

```rust
/// FNV-1a 64。**不得换实现**:隐藏隧道 id 要在不同进程、不同版本间一致(跨实例发现靠它)。
pub fn fnv1a64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

impl TunnelId {
    /// F402:最高位为 1 的 id 区间保留给「隐藏隧道」(不进库、不进列表、不进迁移包)。
    pub const HIDDEN_BIT: u64 = 1 << 63;

    pub fn is_hidden(self) -> bool {
        self.0 & Self::HIDDEN_BIT != 0
    }

    /// 由节点键确定性导出。同一节点键永远得到同一个 id。
    pub fn hidden_for(node_key: &str) -> Self {
        TunnelId(fnv1a64(node_key) | Self::HIDDEN_BIT)
    }
}
```

- [ ] **Step 4: 跑测试**

  Run: `cargo test -p mullion-store 2>&1 | grep -E "test result|FAILED"`
  Expected: ok。

- [ ] **Step 5: Commit**

```bash
git add crates/mullion-store/src/tunnel.rs
git commit -m "feat(store): 隐藏隧道 id 空间(最高位保留,节点键确定性导出) (F402)

Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 3: app — 对账豁免保留区 id

**Files:**
- Modify: `crates/mullion-app/src/tunnels.rs`(`running_but_gone_from_store`,约 :188-:197)

`stop_tunnels_gone_from_store` 每个周期会停掉「运行表里有、库里没有」的隧道。隐藏隧道天生不在库里,不豁免会在一个周期内被自己人停掉(复核 F-1)。

- [ ] **Step 1: 写失败测试** — 在 `tunnels.rs` 的 `mod tests` 里加(`auto_rec` 已存在,记录构造沿用它):

```rust
    #[test]
    fn a_hidden_tunnel_is_never_reported_as_gone_from_the_store() {
        let hidden = TunnelId::hidden_for("u@h:22");
        let running = vec![
            (TunnelId(1), TunnelState::Running),
            (TunnelId(2), TunnelState::Running),
            (hidden, TunnelState::Running),
        ];
        let records = vec![auto_rec(1, false)];
        assert_eq!(
            running_but_gone_from_store(&running, &records),
            vec![TunnelId(2)],
            "库里没有的普通隧道要报,隐藏隧道不能报"
        );
    }
```

- [ ] **Step 2: 确认失败**

  Run: `cargo test -p mullion-app --lib tunnels::tests::a_hidden_tunnel 2>&1 | tail -8`
  Expected: FAIL,返回里多出 hidden。

- [ ] **Step 3: 实现** — `.filter(|id| !records.iter().any(|r| r.id == *id))` 之前加一行:

```rust
        .filter(|id| !id.is_hidden())
```
  并在函数文档注释末尾补一句:`F402:保留区 id(隐藏隧道)不在库里是常态,由 win_link 自己对账。`

- [ ] **Step 4: 跑测试**

  Run: `cargo test -p mullion-app --lib tunnels:: 2>&1 | grep -E "test result|FAILED"`
  Expected: ok。

- [ ] **Step 5: Commit**

```bash
git add crates/mullion-app/src/tunnels.rs
git commit -m "fix(app): 库对账豁免隐藏隧道 id,免得开启后一个周期内被自己停掉 (F402)

Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 4: app — `win_link` 纯判据(节点键 / 公钥校验 / 自检分类)

**Files:**
- Create: `crates/mullion-app/src/win_link.rs`
- Modify: `crates/mullion-app/src/lib.rs`(`pub mod win_link;`,按字母序放在 `tunnels` 之后合适位置)

零 IO、零 async、不依赖 UI 类型。

- [ ] **Step 1: 写文件(含测试,先让它因函数缺失而失败不现实,故测试与实现同文件一次落下;Step 3 验证全绿,Step 4 故意破坏一处确认测试有检测力)**

```rust
//! F402:一键开启 Windows 连接的纯判据与状态机。零 IO、零 async、零 UI 类型,可无头单测。
//! 设计:`docs/superpowers/specs/2026-12-08-f402-one-click-windows-link-design.md`。

use std::collections::{BTreeMap, BTreeSet};

use mullion_store::tunnel::{fnv1a64, TunnelId};

/// 节点键:`user@host:port`,host 小写。取 pane 连接的**最终一跳**(跳板链不参与:
/// 直连与经代理到达同一台机器必须是同一个键)。
pub fn node_key(user: &str, host: &str, port: u16) -> String {
    format!("{}@{}:{}", user.trim(), host.trim().to_ascii_lowercase(), port)
}

/// 写进 Windows 授权文件的每节点标记后缀:`mullion-win:<8 位十六进制>`。
pub fn node_tag(node_key: &str) -> String {
    format!("{:08x}", fnv1a64(node_key) & 0xffff_ffff)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PubKeyError {
    Empty,
    /// 含控制字符/引号/`$`/反引号 —— 这些会让它在提权命令行里变成注入。
    ForbiddenChar(char),
    NotEd25519,
}

/// 校验节点公钥并规整成 `ssh-ed25519 <base64>`(丢掉注释字段)。
/// 它要进**提权**命令行,所以只收 ed25519、只收 base64 字符集,宁可误拒。
pub fn validate_pubkey(line: &str) -> Result<String, PubKeyError> {
    let line = line.trim();
    if line.is_empty() {
        return Err(PubKeyError::Empty);
    }
    if let Some(c) = line
        .chars()
        .find(|c| c.is_control() || matches!(c, '\'' | '"' | '`' | '$' | ';' | '&' | '|'))
    {
        return Err(PubKeyError::ForbiddenChar(c));
    }
    let mut it = line.split_whitespace();
    let (Some(kind), Some(body)) = (it.next(), it.next()) else {
        return Err(PubKeyError::NotEd25519);
    };
    // ed25519 公钥的 blob 固定 51 字节 → base64 68 字符,且恒以此前缀开头
    let ok = kind == "ssh-ed25519"
        && body.len() == 68
        && body.starts_with("AAAAC3NzaC1lZDI1NTE5AAAA")
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
    if !ok {
        return Err(PubKeyError::NotEd25519);
    }
    Ok(format!("{kind} {body}"))
}

/// 开启流程最后一步(节点上跑 `win run 'Write-Output ok'`)的结果分类。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelfCheck {
    Ok,
    /// sshd 还没开始监听:稍后重试。
    NotListening,
    /// 本节点公钥没登记到 Windows:走 `-AuthorizeOnly` 再试一次。
    KeyNotAuthorized,
    HostKeyMismatch,
    Other(String),
}

pub fn classify_selfcheck(exit_code: i32, stdout: &str, stderr: &str) -> SelfCheck {
    if exit_code == 0 && stdout.trim() == "ok" {
        return SelfCheck::Ok;
    }
    if stderr.contains("Permission denied") {
        return SelfCheck::KeyNotAuthorized;
    }
    if stderr.contains("Host key verification failed")
        || stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
    {
        return SelfCheck::HostKeyMismatch;
    }
    if stderr.contains("Connection refused")
        || stderr.contains("Connection reset")
        || stderr.contains("closed by remote host")
        || stderr.contains("kex_exchange_identification")
    {
        return SelfCheck::NotListening;
    }
    let tail: String = {
        let s = stderr.trim();
        let skip = s.chars().count().saturating_sub(300);
        s.chars().skip(skip).collect()
    };
    SelfCheck::Other(if tail.is_empty() {
        format!("退出码 {exit_code},无输出")
    } else {
        tail
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINi4txAl0f2kFdzZnSvbedotWCWagfp1ALA4VoE0Uwju";

    #[test]
    fn direct_and_proxied_dials_to_the_same_machine_share_one_key() {
        assert_eq!(node_key("ubuntu", "Host.EXAMPLE.com ", 22), "ubuntu@host.example.com:22");
        assert_ne!(node_key("ubuntu", "h", 22), node_key("root", "h", 22));
        assert_ne!(node_key("ubuntu", "h", 22), node_key("ubuntu", "h", 2222));
    }

    #[test]
    fn the_node_tag_is_8_hex_chars_and_stable() {
        let t = node_tag("ubuntu@192.168.1.77:22");
        assert_eq!(t, "f9775c86"); // = fnv1a64 低 32 位,钉死
        assert_eq!(t.len(), 8);
    }

    #[test]
    fn a_plain_ed25519_key_passes_and_drops_its_comment() {
        assert_eq!(validate_pubkey(&format!("{GOOD} mullion-win\n")).unwrap(), GOOD);
        assert_eq!(validate_pubkey(GOOD).unwrap(), GOOD);
    }

    #[test]
    fn anything_that_could_break_out_of_the_elevated_command_line_is_refused() {
        for bad in [
            format!("{GOOD}' ; calc ; '"),
            format!("{GOOD}\" -Command x"),
            format!("{GOOD} a`b"),
            format!("{GOOD} $(x)"),
            format!("{GOOD}\nssh-ed25519 AAAA"),
            format!("{GOOD} a|b"),
            format!("{GOOD} a&b"),
        ] {
            assert!(
                matches!(validate_pubkey(&bad), Err(PubKeyError::ForbiddenChar(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn only_a_well_formed_ed25519_key_is_accepted() {
        assert_eq!(validate_pubkey("  "), Err(PubKeyError::Empty));
        assert_eq!(
            validate_pubkey("ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQC"),
            Err(PubKeyError::NotEd25519)
        );
        // 长度不对
        assert_eq!(
            validate_pubkey("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIabc"),
            Err(PubKeyError::NotEd25519)
        );
        // 只有一段
        assert_eq!(validate_pubkey("ssh-ed25519"), Err(PubKeyError::NotEd25519));
    }

    #[test]
    fn selfcheck_is_ok_only_with_exit_zero_and_exactly_ok() {
        assert_eq!(classify_selfcheck(0, "ok\r\n", ""), SelfCheck::Ok);
        assert!(matches!(classify_selfcheck(0, "okay", ""), SelfCheck::Other(_)));
        assert!(matches!(classify_selfcheck(1, "ok", ""), SelfCheck::Other(_)));
    }

    #[test]
    fn selfcheck_separates_the_failures_that_need_different_actions() {
        assert_eq!(
            classify_selfcheck(255, "", "ssh: connect to host 127.0.0.1 port 2222: Connection refused"),
            SelfCheck::NotListening
        );
        assert_eq!(
            classify_selfcheck(255, "", "chenyu@127.0.0.1: Permission denied (publickey)."),
            SelfCheck::KeyNotAuthorized
        );
        assert_eq!(
            classify_selfcheck(255, "", "Host key verification failed."),
            SelfCheck::HostKeyMismatch
        );
        // sshd 刚起、监听未就绪时的真实表现之一:应重试而不是报失败
        assert_eq!(
            classify_selfcheck(255, "", "Connection closed by remote host"),
            SelfCheck::NotListening
        );
        assert_eq!(
            classify_selfcheck(255, "", "something unexpected"),
            SelfCheck::Other("something unexpected".into())
        );
    }
}
```

- [ ] **Step 2: 注册模块** — `crates/mullion-app/src/lib.rs` 加 `pub mod win_link;`(与相邻 `pub mod` 保持字母序)。

- [ ] **Step 3: 跑测试**

  Run: `cargo test -p mullion-app --lib win_link:: 2>&1 | grep -E "test result|FAILED|panicked"`
  Expected: 全部 ok。

- [ ] **Step 4: 确认测试有检测力(变异检查)** — 临时把 `validate_pubkey` 里字符黑名单的 `'$'` 删掉,重跑;应有 `anything_that_could_break_out…` 红。确认后**还原**。

- [ ] **Step 5: Commit**

```bash
git add crates/mullion-app/src/win_link.rs crates/mullion-app/src/lib.rs
git commit -m "feat(app): win_link 纯判据——节点键、公钥注入校验、自检分类 (F402)

Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 5: app — `win_link` 状态机(集合口径)

**Files:**
- Modify: `crates/mullion-app/src/win_link.rs`(追加到 `mod tests` 之前)

口径(设计 §3):集合 = 此刻**已连接**且属于该节点的 pane;`begin` 时由调用方传入当时的全集。pane 关闭 / 断线进重连 / 换节点 / 标签关闭 = `pane_left`。**重连成功的 pane 不会自动回到集合**(状态机根本没有「加入」入口,这就是守护)。集合空 → 停。

- [ ] **Step 1: 写失败测试** — 在 `mod tests` 里追加:

```rust
    fn panes(ids: &[u64]) -> Vec<PaneId> {
        ids.to_vec()
    }

    #[test]
    fn begin_registers_the_node_with_the_panes_connected_at_that_moment() {
        let mut l = WinLinks::default();
        let id = l.begin("u@h:22", panes(&[1, 2])).unwrap();
        assert_eq!(id, TunnelId::hidden_for("u@h:22"));
        assert_eq!(l.phase("u@h:22"), Some(Phase::Opening));
        assert_eq!(l.node_of(id).as_deref(), Some("u@h:22"));
    }

    #[test]
    fn a_second_begin_for_the_same_node_is_refused() {
        let mut l = WinLinks::default();
        l.begin("u@h:22", panes(&[1])).unwrap();
        assert_eq!(l.begin("u@h:22", panes(&[2])), Err(BeginError::AlreadyThere));
    }

    #[test]
    fn begin_with_no_connected_pane_is_refused() {
        let mut l = WinLinks::default();
        assert_eq!(l.begin("u@h:22", panes(&[])), Err(BeginError::NoPane));
    }

    #[test]
    fn the_link_is_held_until_the_last_pane_leaves_then_asks_to_stop() {
        let mut l = WinLinks::default();
        let id = l.begin("u@h:22", panes(&[1, 2])).unwrap();
        l.set_open("u@h:22", 2222);
        assert_eq!(l.pane_left("u@h:22", 1), Leave::Held);
        assert_eq!(l.pane_left("u@h:22", 2), Leave::Stop(id));
    }

    #[test]
    fn a_pane_that_reconnects_does_not_come_back_so_the_link_cannot_resurrect() {
        let mut l = WinLinks::default();
        let id = l.begin("u@h:22", panes(&[1])).unwrap();
        l.set_open("u@h:22", 2222);
        assert_eq!(l.pane_left("u@h:22", 1), Leave::Stop(id)); // 断线 → 关
        l.stopped("u@h:22");
        // 重连成功后没有任何入口把 pane 1 加回去;状态里也不再有这个节点
        assert_eq!(l.phase("u@h:22"), None);
        assert_eq!(l.pane_left("u@h:22", 1), Leave::Unknown);
    }

    #[test]
    fn leaving_a_node_that_is_not_open_or_a_pane_that_was_never_in_it_is_a_noop() {
        let mut l = WinLinks::default();
        assert_eq!(l.pane_left("u@h:22", 1), Leave::Unknown);
        l.begin("u@h:22", panes(&[1])).unwrap();
        assert_eq!(l.pane_left("u@h:22", 9), Leave::Held, "不在集合里的 pane 离开不影响");
    }

    #[test]
    fn a_failed_tunnel_removes_the_link_and_reports_the_id_once() {
        let mut l = WinLinks::default();
        let id = l.begin("u@h:22", panes(&[1])).unwrap();
        assert_eq!(l.tunnel_failed(id), Some("u@h:22".to_string()));
        assert_eq!(l.tunnel_failed(id), None);
        assert_eq!(l.phase("u@h:22"), None);
    }

    #[test]
    fn reconcile_finds_empty_links_and_running_hidden_tunnels_nobody_owns() {
        let mut l = WinLinks::default();
        let a = l.begin("a@h:22", panes(&[1])).unwrap();
        // 模拟「pane 集合空了却没人调停止」:直接清空
        l.force_empty_for_test("a@h:22");
        let stray = TunnelId::hidden_for("ghost@h:22");
        let mut r = l.reconcile(&[a, stray, TunnelId(3)]);
        r.sort();
        let mut want = vec![a, stray];
        want.sort();
        assert_eq!(r, want, "空集合的链接与无主的隐藏隧道都要停;普通隧道不归这里管");
    }
```

- [ ] **Step 2: 确认失败**

  Run: `cargo test -p mullion-app --lib win_link:: 2>&1 | tail -8`
  Expected: 编译失败,`WinLinks` 等未定义。

- [ ] **Step 3: 实现** — 在 `mod tests` 之前追加:

```rust
/// pane 的稳定标识。由 F402-B 映射到 App 里真实的 pane 句柄,这里只当不透明数字。
pub type PaneId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Opening,
    Open,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeginError {
    /// 该节点已有链接(开启中或已开启)。
    AlreadyThere,
    /// 调用时刻该节点没有任何已连接的 pane。
    NoPane,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leave {
    /// 还有别的 pane 在,继续保持。
    Held,
    /// 集合空了:调用方必须走停止漏斗停这条隧道。
    Stop(TunnelId),
    /// 没有这个节点的链接。
    Unknown,
}

struct Link {
    phase: Phase,
    port: Option<u16>,
    panes: BTreeSet<PaneId>,
}

/// 所有节点的 Windows 连接状态。**没有「加入 pane」的入口**:集合只在 `begin` 时一次定下,
/// 此后只减不增,所以重连成功的 pane 不可能把执行权带回来。
#[derive(Default)]
pub struct WinLinks {
    links: BTreeMap<String, Link>,
}

impl WinLinks {
    pub fn begin(
        &mut self,
        node: &str,
        connected: impl IntoIterator<Item = PaneId>,
    ) -> Result<TunnelId, BeginError> {
        if self.links.contains_key(node) {
            return Err(BeginError::AlreadyThere);
        }
        let panes: BTreeSet<PaneId> = connected.into_iter().collect();
        if panes.is_empty() {
            return Err(BeginError::NoPane);
        }
        self.links.insert(
            node.to_string(),
            Link {
                phase: Phase::Opening,
                port: None,
                panes,
            },
        );
        Ok(TunnelId::hidden_for(node))
    }

    pub fn set_open(&mut self, node: &str, port: u16) {
        if let Some(l) = self.links.get_mut(node) {
            l.phase = Phase::Open;
            l.port = Some(port);
        }
    }

    pub fn phase(&self, node: &str) -> Option<Phase> {
        self.links.get(node).map(|l| l.phase)
    }

    pub fn port(&self, node: &str) -> Option<u16> {
        self.links.get(node).and_then(|l| l.port)
    }

    pub fn node_of(&self, id: TunnelId) -> Option<String> {
        self.links
            .keys()
            .find(|k| TunnelId::hidden_for(k) == id)
            .cloned()
    }

    /// pane 关闭 / 进入断线重连 / 换节点 / 所在标签关闭。
    pub fn pane_left(&mut self, node: &str, pane: PaneId) -> Leave {
        let Some(l) = self.links.get_mut(node) else {
            return Leave::Unknown;
        };
        l.panes.remove(&pane);
        if l.panes.is_empty() {
            Leave::Stop(TunnelId::hidden_for(node))
        } else {
            Leave::Held
        }
    }

    /// 调用方已经把这条隧道停了(或确认它已终止):移除链接。
    pub fn stopped(&mut self, node: &str) {
        self.links.remove(node);
    }

    /// 隐藏隧道自己进了 `Failed`(断即终止)。返回它属于哪个节点;只报一次。
    pub fn tunnel_failed(&mut self, id: TunnelId) -> Option<String> {
        let node = self.node_of(id)?;
        self.links.remove(&node);
        Some(node)
    }

    /// 周期对账:返回**必须停掉**的隐藏隧道 id ——
    /// ① 集合已空却还在的链接(该停的入口没调,F401 教训);
    /// ② 运行表里有、`WinLinks` 却不认识的保留区 id。
    pub fn reconcile(&self, running: &[TunnelId]) -> Vec<TunnelId> {
        let mut out: Vec<TunnelId> = self
            .links
            .iter()
            .filter(|(_, l)| l.panes.is_empty())
            .map(|(k, _)| TunnelId::hidden_for(k))
            .collect();
        for id in running {
            if id.is_hidden() && self.node_of(*id).is_none() && !out.contains(id) {
                out.push(*id);
            }
        }
        out
    }

    #[cfg(test)]
    fn force_empty_for_test(&mut self, node: &str) {
        if let Some(l) = self.links.get_mut(node) {
            l.panes.clear();
        }
    }
}
```

  注意 `reconcile` 测试里 `a` 是「集合空」那条(`out` 已含),`stray` 是无主的,`TunnelId(3)` 不是隐藏 id,不返回。

- [ ] **Step 4: 跑测试**

  Run: `cargo test -p mullion-app --lib win_link:: 2>&1 | grep -E "test result|FAILED|panicked"`
  Expected: 全部 ok。

- [ ] **Step 5: 变异检查** — 临时把 `pane_left` 里 `if l.panes.is_empty()` 改成 `if false`,应有 `the_link_is_held_until…` 红;还原。

- [ ] **Step 6: Commit**

```bash
git add crates/mullion-app/src/win_link.rs
git commit -m "feat(app): win_link 状态机——集合只减不增,重连不复活,周期对账 (F402)

Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>"
```

---

### Task 6: 全量验证

- [ ] **Step 1: 绿的定义**

```bash
cargo test --workspace > /tmp/test.log 2>&1; grep -nE "test result|FAILED|panicked" /tmp/test.log
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```
  Expected: 全部 `ok`,clippy/fmt 无输出。`cargo fmt --check` 若有 diff,**只对本计划改过的文件**跑 `rustfmt`,不碰别的文件。

- [ ] **Step 2: 依赖方向守护**

  Run: `cargo test -p mullion-ffi --test dependency_direction 2>&1 | grep -E "test result|FAILED"`
  Expected: ok(本计划未增加任何 crate 依赖)。

- [ ] **Step 3: 不发版** — 本计划无用户可见行为(win_link 尚未接线),按交付约定**不 bump、不发 Release**;发版并入 F402-B/C 完成时。

---

## Self-Review(对设计)

- §1 id 空间 → Task 2;对账豁免 → Task 3;终态 Failed + 断即终止 → Task 1(偏差已说明并回写设计)。**§1 其余**(启动核心拆分、`start_tunnel_with`、守护改钉、发布/退出收口验证、状态栏)→ F402-B。
- §2 第 0 步(节点键)→ Task 4;第 2 步公钥校验 → Task 4;第 8 步自检分类 → Task 4。其余步骤 → B/C。
- §3 集合口径、「重连不复活」、周期对账 → Task 5。「冲突判据」纯函数 → **未覆盖**,归 C(依赖节点配置文件格式,届时一并定)。
- 设计 §5「端口顺延」测试 → B(依赖 Task 1 的「被拒立即 Failed」)。
- 占位符扫描:无 TBD。Task 4 内保留了一条给执行者的更正说明(`closed by remote host` 的归类),已写明正确断言。
- 类型一致性:`TunnelId::hidden_for/is_hidden`(Task 2)被 Task 3/4/5 使用;`fnv1a64` 在 store 公开并被 `node_tag` 使用;`PaneId=u64`、`Phase/Leave/BeginError/WinLinks` 方法名在 Task 5 测试与实现一致。
