# F411 选路器接入拨号(R2)Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让多线路设备(F410 已能存)在首次连接、换节点/恢复、打开项目、隧道四个入口真正按线路选路拨号;F402 节点键对多线路设备改按设备认;手机端读懂多线路并先于桌面发版。

**Architecture:** 选路内核放 `mullion-ssh` 新模块 `route_pick`(app 与 ffi 都依赖 ssh,且探针 `probe_first_hop` 就在那里):用户顺序 + 失败降队尾(D6,5 分钟)+ 30 秒探测结论备忘(两级选路与同设备多条隧道共用)+ 末位不探 + 「连接只调一次」(类型上 `FnOnce`,握手/认证/主机键失败结构上不可能换线路)。`mullion-store` 给出每条线路生效的代理与跳板链(`Vault::route_paths`),app/ffi 各自把它物化成 `Vec<RouteCand<SshConfig>>`,拨号任务在**任务内部**选路,选中的那份 `SshConfig` 随成功事件带回、写进 `HostConn.cfg`。

**Tech Stack:** Rust(tokio、russh 经 mullion-ssh)、egui/winit 桌面壳、uniffi(Android)。

**设计依据:** `docs/superpowers/specs/2026-12-17-device-routes-design.md` §2(D3/D5/D6/D8)、§5、§7 R2 行;ADR-016。

---

## 与设计的偏差(执行前已知,完成时报告用户)

1. **「两级共用探测缓存」用账本备忘实现**:项目层探通/探死的结论记进进程内账本 30 秒,设备层直接复用,不把选中的线路钉死传下去。后果:30 秒内网络恰好变化时可能用旧结论(下一次拨号或重连自然纠正)。
2. **D6 按「首跳地址」记,不按「线路」记**:两条线路共用同一首跳(同一代理/跳板)时一起降级 —— 它们的首跳本来就是同一个 TCP 目标,结论天然相同。
3. **列表/启动页副标题与选路同源推到 R4**:R2 只把排序函数 `Ledger::order` 公开好;多线路设备在 R4 之前只能手改 TOML 产生,副标题此期间仍显示第 1 条线路地址。
4. **断线重连仍用连上时冻结的 cfg**(R3 才改),即「重连走原线路」;本片已把冻结的那份改成**实际选中**的线路。
5. **多线路设备的 F402 授权需重做一次**:节点键从 `user@host:port` 变 `device:<id>`,旧标记不迁移(合并时迁移属 R5)。
6. **「测试连接」(F92 草稿)只测第 1 条线路**:编辑表单在 R4 之前只编第 1 条。

---

## 文件结构

| 文件 | 责任 | 动作 |
|---|---|---|
| `crates/mullion-ssh/src/route_pick.rs` | 选路内核:账本、排序、`pick`/`reach_any`/`connect_via`、首跳键、探针薄壳 | 新建 |
| `crates/mullion-ssh/src/lib.rs` | `pub mod route_pick;` | 改 |
| `crates/mullion-ssh/src/tunnel.rs` | `TunnelDial` 改为多线路 + 账本,每次尝试经 `connect_via` | 改 |
| `crates/mullion-ssh/tests/tunnel_forward.rs` | `TunnelDial` 构造跟改 | 改 |
| `crates/mullion-store/src/jump.rs` | `expand_for_route`(线路级入口,共用 `expand_from` 内核) | 改 |
| `crates/mullion-store/src/route.rs` | `display_label`、`is_routed` | 改 |
| `crates/mullion-store/src/vault.rs` | `RoutePath`、`Vault::route_paths` | 改 |
| `crates/mullion-store/src/lib.rs` | 导出 `RoutePath` | 改 |
| `crates/mullion-app/src/shell/store.rs` | `dial_routes_for`;删 `dial_plan_for`/`ssh_config_for` | 改 |
| `crates/mullion-app/src/app.rs` | 账本字段;`spawn_connect`/`spawn_rehost_on`/项目与恢复探测/隧道启动/F402 节点键/文件标签指纹 | 改 |
| `crates/mullion-app/src/shell/workspace/mod.rs` | `HostConn.multi_route` | 改 |
| `crates/mullion-app/src/win_link.rs` | `node_key_for` | 改 |
| `crates/mullion-app/src/ui/badge.rs` | `is_routed` 走 store 判据 | 改 |
| `crates/mullion-app/src/ui/session_manager/list.rs`、`ui/rehost.rs`、`crates/mullion-store/src/project_view.rs` | 搜索收全部线路地址 | 改 |
| `crates/mullion-app/src/tunnels.rs` | 测试里 `TunnelDial` 构造跟改 | 改 |
| `crates/mullion-ffi/src/dial.rs` | `dial_routes`、`is_routed` 走 store | 改 |
| `crates/mullion-ffi/src/projects.rs` | `open_project` 经 `reach_any`/`connect_via` | 改 |
| `crates/mullion-ffi/src/runtime.rs` | 进程级账本 `ledger()` | 改 |
| `crates/mullion-ffi/tests/common/demo_pack.rs`、`tests/open_project.rs` | 多线路包与端到端 | 改 |
| `android/app/build.gradle.kts` | 版本号 | 改 |

测试命令约定(大输出落盘):
```bash
cargo test -p <crate> <filter> > /tmp/t.log 2>&1; grep -nE "test result|FAILED|panicked|error\[" /tmp/t.log
```

---

### Task 1: `mullion-ssh::route_pick` —— 账本与排序

**Files:**
- Create: `crates/mullion-ssh/src/route_pick.rs`
- Modify: `crates/mullion-ssh/src/lib.rs`(在 `pub mod proxy;` 之后加 `pub mod route_pick;`)

- [ ] **Step 1: 写失败测试**(文件末尾 `#[cfg(test)] mod tests`,先只放账本相关)

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn fail(why: &str) -> Result<(), String> {
        Err(why.to_string())
    }

    #[test]
    fn a_failed_first_hop_is_demoted_for_five_minutes_then_restored() {
        let l = Ledger::default();
        let t0 = Instant::now();
        l.note_at("a:22", &fail("超时"), t0);
        assert!(l.demoted_at("a:22", t0 + Duration::from_secs(299)));
        assert!(!l.demoted_at("a:22", t0 + Duration::from_secs(301)), "D6:5 分钟后回到原位");
    }

    #[test]
    fn success_clears_the_demotion() {
        let l = Ledger::default();
        let t0 = Instant::now();
        l.note_at("a:22", &fail("超时"), t0);
        l.note_at("a:22", &Ok(()), t0 + Duration::from_secs(1));
        assert!(!l.demoted_at("a:22", t0 + Duration::from_secs(2)));
    }

    #[test]
    fn the_memo_lives_thirty_seconds_and_remembers_the_reason() {
        let l = Ledger::default();
        let t0 = Instant::now();
        l.note_at("a:22", &fail("拒绝连接"), t0);
        l.note_at("b:22", &Ok(()), t0);
        assert_eq!(l.memo_at("a:22", t0 + Duration::from_secs(29)), Some(fail("拒绝连接")));
        assert_eq!(l.memo_at("b:22", t0 + Duration::from_secs(29)), Some(Ok(())));
        assert_eq!(l.memo_at("a:22", t0 + Duration::from_secs(31)), None);
        assert_eq!(l.memo_at("b:22", t0 + Duration::from_secs(31)), None);
    }

    #[test]
    fn an_empty_key_is_never_remembered() {
        let l = Ledger::default();
        let t0 = Instant::now();
        l.note_at("", &fail("x"), t0);
        assert!(!l.demoted_at("", t0));
        assert_eq!(l.memo_at("", t0), None);
    }

    #[test]
    fn order_keeps_user_order_and_moves_only_demoted_ones_to_the_tail() {
        let l = Ledger::default();
        let t0 = Instant::now();
        l.note_at("b", &fail("x"), t0);
        let got = l.order_at(vec!["a", "b", "c", "d"], |k| k, t0);
        assert_eq!(got, vec!["a", "c", "d", "b"], "D5:其余保持用户顺序;D6:降级的仍在,只是排后");
    }
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p mullion-ssh route_pick > /tmp/t.log 2>&1; grep -nE "test result|FAILED|error\[" /tmp/t.log`
Expected: 编译失败(`Ledger` 未定义)。

- [ ] **Step 3: 写最小实现**(放在 `route_pick.rs` 顶部,测试模块之前)

```rust
//! F411:多线路设备的选路内核(设计 `docs/superpowers/specs/2026-12-17-device-routes-design.md` §5)。
//!
//! 本模块不认识「会话」「pane」:只认一串按用户顺序排好的候选、每条的首跳键
//! 和一份拨号参数。先后与记账是纯逻辑,探针与连接由调用方注入,能脱离网络单测。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// D6:首跳失败后降到队尾多久。
pub const DEMOTE_FOR: Duration = Duration::from_secs(300);
/// 探测结论的复用窗口:项目层与设备层两级选路、同设备的多条隧道共用一次探测。
pub const MEMO_FOR: Duration = Duration::from_secs(30);
/// 单条首跳探测的预算(与 F304 相同)。
pub const PROBE_BUDGET: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Inner {
    /// 首跳键 → (失败时刻, 原因)。
    fails: HashMap<String, (Instant, String)>,
    /// 首跳键 → 探通时刻。
    oks: HashMap<String, Instant>,
}

/// 进程内的首跳探测账本。**不落盘**:换了网络重启程序必须重探。
///
/// 克隆共享同一份(`Arc`)。锁只在同步小段里持有,**绝不跨 `.await`**。
#[derive(Clone, Default)]
pub struct Ledger(Arc<Mutex<Inner>>);

impl Ledger {
    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        // 中毒只可能来自持锁 panic;账本是优化不是事实,清掉重来即可。
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// 记一次探测结论。空键(拨号参数解析失败的候选)不记。
    pub fn note_at(&self, key: &str, r: &Result<(), String>, now: Instant) {
        if key.is_empty() {
            return;
        }
        let mut g = self.inner();
        match r {
            Ok(()) => {
                g.fails.remove(key);
                g.oks.insert(key.to_string(), now);
            }
            Err(why) => {
                g.oks.remove(key);
                g.fails.insert(key.to_string(), (now, why.clone()));
            }
        }
    }

    /// [`MEMO_FOR`] 之内的探测结论。
    pub fn memo_at(&self, key: &str, now: Instant) -> Option<Result<(), String>> {
        if key.is_empty() {
            return None;
        }
        let g = self.inner();
        if let Some(t) = g.oks.get(key) {
            if now.saturating_duration_since(*t) < MEMO_FOR {
                return Some(Ok(()));
            }
        }
        if let Some((t, why)) = g.fails.get(key) {
            if now.saturating_duration_since(*t) < MEMO_FOR {
                return Some(Err(why.clone()));
            }
        }
        None
    }

    /// D6:这个首跳是否仍在降级期。
    pub fn demoted_at(&self, key: &str, now: Instant) -> bool {
        if key.is_empty() {
            return false;
        }
        self.inner()
            .fails
            .get(key)
            .is_some_and(|(t, _)| now.saturating_duration_since(*t) < DEMOTE_FOR)
    }

    /// 选路顺序:用户顺序(D5)稳定保留,降级期内的挪到队尾(D6)。
    ///
    /// **列表副标题(R4)必须调用这一个函数**,与真实选路同源。
    pub fn order_at<T>(&self, items: Vec<T>, key: impl Fn(&T) -> &str, now: Instant) -> Vec<T> {
        let (mut head, tail): (Vec<T>, Vec<T>) =
            items.into_iter().partition(|t| !self.demoted_at(key(t), now));
        head.extend(tail);
        head
    }
}
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p mullion-ssh route_pick > /tmp/t.log 2>&1; grep -nE "test result|FAILED|error\[" /tmp/t.log`
Expected: 5 passed。

- [ ] **Step 5: 提交**

```bash
git add crates/mullion-ssh/src/route_pick.rs crates/mullion-ssh/src/lib.rs
git commit -m "feat(ssh): 选路账本——首跳失败降队尾 5 分钟、30 秒探测备忘 (F411)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 2: `route_pick` —— `pick` / `reach_any` / `connect_via`

**Files:**
- Modify: `crates/mullion-ssh/src/route_pick.rs`

- [ ] **Step 1: 写失败测试**(追加进 Task 1 的 `mod tests`)

```rust
    use std::cell::RefCell;

    fn cand(label: &str, key: &str) -> RouteCand<String> {
        RouteCand { label: label.into(), key: key.into(), plan: Ok(key.to_string()) }
    }
    fn broken(label: &str, why: &str) -> RouteCand<String> {
        RouteCand { label: label.into(), key: String::new(), plan: Err(why.into()) }
    }

    /// 探针:`dead` 里的键探不通;记下被探过的键。
    fn prober<'a>(
        dead: &'a [&'a str],
        seen: &'a RefCell<Vec<String>>,
    ) -> impl FnMut(String) -> std::future::Ready<Result<(), String>> + 'a {
        move |k: String| {
            seen.borrow_mut().push(k.clone());
            std::future::ready(if dead.contains(&k.as_str()) { Err("超时".into()) } else { Ok(()) })
        }
    }

    fn run<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
    }

    #[test]
    fn a_single_route_is_never_probed() {
        let seen = RefCell::new(vec![]);
        let p = run(pick(vec![cand("直连", "a")], &Ledger::default(), prober(&["a"], &seen))).unwrap();
        assert_eq!(p.plan, "a");
        assert!(seen.borrow().is_empty(), "单线路设备零探测");
        assert!(p.skipped.is_empty());
    }

    #[test]
    fn routes_are_tried_in_user_order_and_the_last_is_not_probed() {
        let seen = RefCell::new(vec![]);
        let l = Ledger::default();
        let p = run(pick(vec![cand("直连", "a"), cand("经「J」", "b")], &l, prober(&["a", "b"], &seen))).unwrap();
        assert_eq!(*seen.borrow(), vec!["a".to_string()], "末位不探");
        assert_eq!(p.plan, "b");
        assert_eq!(p.label, "经「J」");
        assert_eq!(p.skipped, vec!["直连(超时)".to_string()]);
        assert!(l.demoted_at("a", Instant::now()), "探死的记进账本");
    }

    #[test]
    fn the_first_reachable_route_wins() {
        let seen = RefCell::new(vec![]);
        let p = run(pick(vec![cand("直连", "a"), cand("经「J」", "b")], &Ledger::default(), prober(&[], &seen))).unwrap();
        assert_eq!(p.plan, "a");
        assert_eq!(*seen.borrow(), vec!["a".to_string()]);
    }

    #[test]
    fn a_demoted_route_goes_last_and_is_still_tried() {
        let seen = RefCell::new(vec![]);
        let l = Ledger::default();
        l.note_at("a", &Err("超时".into()), Instant::now());
        // 备忘也在,a 排到队尾且是末位 —— 不探,直接用。
        let p = run(pick(vec![cand("直连", "a"), cand("经「J」", "b")], &l, prober(&["b"], &seen))).unwrap();
        assert_eq!(*seen.borrow(), vec!["b".to_string()]);
        assert_eq!(p.plan, "a", "降级的线路仍会被试到");
    }

    #[test]
    fn a_fresh_memo_replaces_the_probe() {
        let seen = RefCell::new(vec![]);
        let l = Ledger::default();
        l.note_at("a", &Ok(()), Instant::now());
        let p = run(pick(vec![cand("直连", "a"), cand("经「J」", "b")], &l, prober(&[], &seen))).unwrap();
        assert_eq!(p.plan, "a");
        assert!(seen.borrow().is_empty(), "两级选路共用一次探测");
    }

    #[test]
    fn a_broken_plan_is_skipped_and_the_last_usable_one_is_not_probed() {
        let seen = RefCell::new(vec![]);
        let p = run(pick(vec![cand("直连", "a"), broken("经「J」", "跳板悬空")], &Ledger::default(), prober(&["a"], &seen))).unwrap();
        assert!(seen.borrow().is_empty(), "a 是最后一条可用的,不探");
        assert_eq!(p.plan, "a");
        assert_eq!(p.skipped, vec!["经「J」(跳板悬空)".to_string()]);
    }

    #[test]
    fn nothing_usable_reports_every_reason() {
        let seen = RefCell::new(vec![]);
        let e = run(pick(vec![broken("直连", "x"), broken("经「J」", "y")], &Ledger::default(), prober(&[], &seen))).unwrap_err();
        assert_eq!(e, vec!["直连(x)".to_string(), "经「J」(y)".to_string()]);
    }

    #[test]
    fn a_single_route_reason_carries_no_route_label() {
        let seen = RefCell::new(vec![]);
        let e = run(pick(vec![broken("直连", "凭据悬空")], &Ledger::default(), prober(&[], &seen))).unwrap_err();
        assert_eq!(e, vec!["凭据悬空".to_string()], "单线路设备的报错与 F411 之前一字不差");
    }

    #[test]
    fn reach_any_probes_every_route_including_the_last() {
        let seen = RefCell::new(vec![]);
        let r = run(reach_any(vec![cand("直连", "a"), cand("经「J」", "b")], &Ledger::default(), prober(&["a", "b"], &seen)));
        assert_eq!(*seen.borrow(), vec!["a".to_string(), "b".to_string()]);
        assert_eq!(r, Err("直连(超时);经「J」(超时)".to_string()));
    }

    /// 设计 §5:TCP 通了之后的失败(握手/认证/主机键)报错停下,**不换线路**。
    ///
    /// 自证会变红:把 `connect_via` 改成连接失败后继续试下一条候选(须把 `connect`
    /// 换成 `FnMut` 并在循环里重调)—— 本测试的 `calls` 变成 2。
    #[test]
    fn a_handshake_failure_does_not_fall_through_to_the_next_route() {
        let seen = RefCell::new(vec![]);
        let calls = RefCell::new(0);
        let r = run(connect_via(
            vec![cand("直连", "a"), cand("经「J」", "b")],
            &Ledger::default(),
            prober(&[], &seen),
            |p: String| {
                *calls.borrow_mut() += 1;
                std::future::ready(Err::<(), String>(format!("{p} 主机密钥不符")))
            },
        ));
        assert_eq!(*calls.borrow(), 1);
        match r {
            Err(RouteError::Connect { label, err, .. }) => {
                assert_eq!(label, "直连");
                assert_eq!(err, "a 主机密钥不符");
            }
            _ => panic!("应当是连接失败"),
        }
    }

    #[test]
    fn route_error_text_for_a_single_route_is_the_bare_error() {
        let e: RouteError<String> = RouteError::Connect { label: "直连".into(), skipped: vec![], err: "认证失败".into() };
        assert_eq!(e.to_string(), "认证失败");
        let e: RouteError<String> = RouteError::Connect { label: "经「J」".into(), skipped: vec!["直连(超时)".into()], err: "认证失败".into() };
        assert_eq!(e.to_string(), "认证失败(经「J」;直连(超时) 连不上已跳过)");
        let e: RouteError<String> = RouteError::NoneUsable(vec!["x".into()]);
        assert_eq!(e.to_string(), "x");
        let e: RouteError<String> = RouteError::NoneUsable(vec!["a(x)".into(), "b(y)".into()]);
        assert_eq!(e.to_string(), "所有线路都连不上:a(x);b(y)");
    }
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p mullion-ssh route_pick > /tmp/t.log 2>&1; grep -nE "test result|FAILED|error\[" /tmp/t.log`
Expected: 编译失败(`RouteCand`/`pick` 未定义)。

- [ ] **Step 3: 实现**(追加在 `impl Ledger` 之后)

```rust
/// 一条候选线路。`key` = 首跳 `host:port`([`first_hop_key`]);`plan` 解析失败的键为空串。
#[derive(Debug, Clone)]
pub struct RouteCand<P> {
    /// 给人看的线路名(用户起的或自动起的「直连」/「经「J」」/「经代理」)。
    pub label: String,
    pub key: String,
    pub plan: Result<P, String>,
}

/// 选中的线路。
#[derive(Debug, Clone)]
pub struct Picked<P> {
    pub plan: P,
    pub label: String,
    /// 被跳过的线路,每条「线路名(原因)」。单线路设备恒空。
    pub skipped: Vec<String>,
}

/// 选路 + 连接的失败。
#[derive(Debug)]
pub enum RouteError<E> {
    /// 没有一条能拿去拨(参数都解析失败,或前面的都探死、末位参数坏)。
    NoneUsable(Vec<String>),
    /// 选中了 `label`,连接本身失败。**不换线路**(设计 §5)。
    Connect { label: String, skipped: Vec<String>, err: E },
}

impl<E: std::fmt::Display> std::fmt::Display for RouteError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RouteError::NoneUsable(v) if v.len() == 1 => write!(f, "{}", v[0]),
            RouteError::NoneUsable(v) => write!(f, "所有线路都连不上:{}", v.join(";")),
            RouteError::Connect { err, skipped, .. } if skipped.is_empty() => write!(f, "{err}"),
            RouteError::Connect { label, skipped, err } => {
                write!(f, "{err}(经{label};{} 连不上已跳过)", skipped.join(";"))
            }
        }
    }
}

/// 原因前缀线路名。**只有一条候选时不加**:单线路设备的报错与 F411 之前一字不差。
fn tag(multi: bool, label: &str, why: &str) -> String {
    if multi && !label.is_empty() {
        format!("{label}({why})")
    } else {
        why.to_string()
    }
}

/// 按 [`Ledger::order_at`] 的顺序选一条:
/// - 参数解析失败的跳过;
/// - **最后一条可用的不探**(没有退路了,探只是白花 3 秒);
/// - 其余先查 [`MEMO_FOR`] 内的备忘,没有才探,结论记账。
pub async fn pick<P: Clone, F, Fut>(
    cands: Vec<RouteCand<P>>,
    ledger: &Ledger,
    mut probe: F,
) -> Result<Picked<P>, Vec<String>>
where
    F: FnMut(P) -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let multi = cands.len() > 1;
    let cands = ledger.order_at(cands, |c| c.key.as_str(), Instant::now());
    let last_ok = cands.iter().rposition(|c| c.plan.is_ok());
    let mut skipped = Vec::new();
    for (i, c) in cands.into_iter().enumerate() {
        let plan = match c.plan {
            Ok(p) => p,
            Err(why) => {
                skipped.push(tag(multi, &c.label, &why));
                continue;
            }
        };
        if Some(i) != last_ok {
            let r = match ledger.memo_at(&c.key, Instant::now()) {
                Some(r) => r,
                None => {
                    let r = probe(plan.clone()).await;
                    ledger.note_at(&c.key, &r, Instant::now());
                    r
                }
            };
            if let Err(why) = r {
                skipped.push(tag(multi, &c.label, &why));
                continue;
            }
        }
        return Ok(Picked { plan, label: c.label, skipped });
    }
    Err(skipped)
}

/// 项目层(F304/F317)用:这台设备此刻**有没有一条线路够得着**。与 [`pick`] 的差别
/// 只有一处 —— 末位**也探**(项目层还有下一个节点可退)。结论同样记账,设备层随后
/// 的 [`pick`] 直接复用。`Err` = 各线路原因拼成一句。
pub async fn reach_any<P: Clone, F, Fut>(
    cands: Vec<RouteCand<P>>,
    ledger: &Ledger,
    mut probe: F,
) -> Result<(), String>
where
    F: FnMut(P) -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let multi = cands.len() > 1;
    let cands = ledger.order_at(cands, |c| c.key.as_str(), Instant::now());
    let mut why_all = Vec::new();
    for c in cands {
        let r = match c.plan {
            Err(why) => Err(why),
            Ok(p) => match ledger.memo_at(&c.key, Instant::now()) {
                Some(r) => r,
                None => {
                    let r = probe(p).await;
                    ledger.note_at(&c.key, &r, Instant::now());
                    r
                }
            },
        };
        match r {
            Ok(()) => return Ok(()),
            Err(why) => why_all.push(tag(multi, &c.label, &why)),
        }
    }
    Err(why_all.join(";"))
}

/// 选路后**只连一次**。`connect` 是 `FnOnce`:握手/认证/主机键失败在类型上就
/// 不可能落到下一条线路(设计 §5「TCP 通了之后的失败报错停下」)。
pub async fn connect_via<P: Clone, F, Fut, C, CFut, T, E>(
    cands: Vec<RouteCand<P>>,
    ledger: &Ledger,
    probe: F,
    connect: C,
) -> Result<(Picked<P>, T), RouteError<E>>
where
    F: FnMut(P) -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
    C: FnOnce(P) -> CFut,
    CFut: std::future::Future<Output = Result<T, E>>,
{
    let picked = pick(cands, ledger, probe).await.map_err(RouteError::NoneUsable)?;
    match connect(picked.plan.clone()).await {
        Ok(t) => Ok((picked, t)),
        Err(err) => Err(RouteError::Connect { label: picked.label, skipped: picked.skipped, err }),
    }
}
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p mullion-ssh route_pick > /tmp/t.log 2>&1; grep -nE "test result|FAILED|error\[" /tmp/t.log`
Expected: 15 passed。

- [ ] **Step 5: 变异自证**(不提交变异)
  1. 把 `pick` 里 `if Some(i) != last_ok` 改成 `if true` → `routes_are_tried_in_user_order_and_the_last_is_not_probed` 与 `a_single_route_is_never_probed` 须红。
  2. 把 `order_at` 的 `head.extend(tail)` 改成 `tail` 在前 → `order_keeps_user_order...` 须红。
  3. 把 `connect_via` 改成在连接失败后对剩余候选再 `pick` 一次(`C: FnMut`)→ `a_handshake_failure_does_not_fall_through_to_the_next_route` 须红。
  逐条改、跑、确认红、`git checkout -- crates/mullion-ssh/src/route_pick.rs` 还原。**在报告里写明每条是否变红。**

- [ ] **Step 6: 提交**

```bash
git add crates/mullion-ssh/src/route_pick.rs
git commit -m "feat(ssh): 选路 pick/reach_any/connect_via,末位不探、连接只调一次 (F411)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 3: `route_pick` —— 首跳键与探针薄壳

**Files:**
- Modify: `crates/mullion-ssh/src/route_pick.rs`

- [ ] **Step 1: 写失败测试**

```rust
    #[test]
    fn the_first_hop_key_is_the_same_target_the_dialer_connects_to_first() {
        use crate::hop::Hop;
        let direct = first_hop_key(&[], "h", 22);
        assert_eq!(direct, "h:22");
        let via = first_hop_key(
            &[Hop::Socks5 { host: "p".into(), port: 1080, auth: None }],
            "h",
            22,
        );
        assert_eq!(via, "p:1080", "有代理时首跳是代理");
        assert_eq!(
            first_hop_key(&[], "H.Example ", 22),
            "h.example:22",
            "大小写/空白不同的同一地址是同一个首跳"
        );
    }
```

(注:`Hop::Socks5` 的字段名以 `crates/mullion-ssh/src/hop.rs` 实际定义为准;`auth` 字段类型若不是 `Option<_>`,按实际构造一个无认证值。)

- [ ] **Step 2: 跑确认失败** — 同上命令,Expected:`first_hop_key` 未定义。

- [ ] **Step 3: 实现**

```rust
/// 首跳键:本机第一条 TCP 的 `host:port`(与 [`crate::dial::dial`] 同一个
/// [`crate::dial::first_tcp_target`]),host 小写去空白。
pub fn first_hop_key(hops: &[crate::hop::Hop], host: &str, port: u16) -> String {
    let (h, p) = crate::dial::first_tcp_target(hops, host, port);
    format!("{}:{p}", h.trim().to_ascii_lowercase())
}

/// 生产用探针:只探首跳 DNS + TCP(F304 同一个 `probe_first_hop`)。
pub async fn probe_cfg(cfg: crate::config::SshConfig, within: Duration) -> Result<(), String> {
    crate::dial::probe_first_hop(&cfg.hops, &cfg.host, cfg.port, within)
        .await
        .map_err(|e| e.to_string())
}

/// 没有会话记录可查的拨号(CLI 直连、草稿)包成单条候选 —— 单条零探测。
pub fn single(cfg: crate::config::SshConfig) -> Vec<RouteCand<crate::config::SshConfig>> {
    let key = first_hop_key(&cfg.hops, &cfg.host, cfg.port);
    vec![RouteCand { label: String::new(), key, plan: Ok(cfg) }]
}

impl RouteError<crate::error::ConnectError> {
    /// 隧道监管循环按 `ConnectError` 判 `is_fatal`。没有可用线路 = 网络层够不着,
    /// 归 `Io`(可退避重试);连接失败原样交回(认证失败仍是致命)。
    pub fn into_connect_error(self) -> crate::error::ConnectError {
        match self {
            RouteError::Connect { err, .. } => err,
            e @ RouteError::NoneUsable(_) => crate::error::ConnectError::Io(e.to_string()),
        }
    }
}
```

- [ ] **Step 4: 跑确认通过**(16 passed),并跑 `cargo clippy -p mullion-ssh --all-targets -- -D warnings`,Expected 无输出。

- [ ] **Step 5: 提交**

```bash
git add crates/mullion-ssh/src/route_pick.rs
git commit -m "feat(ssh): 首跳键与探针薄壳 (F411)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 4: store —— `Vault::route_paths` 与自动线路名

**Files:**
- Modify: `crates/mullion-store/src/jump.rs`(加入口)
- Modify: `crates/mullion-store/src/route.rs`(`display_label`、`is_routed`)
- Modify: `crates/mullion-store/src/vault.rs`(`RoutePath`、`route_paths`)
- Modify: `crates/mullion-store/src/lib.rs`(`pub use vault::RoutePath;`——按 lib.rs 既有导出写法)

- [ ] **Step 1: 写失败测试**(`vault.rs` 现有 `#[cfg(test)] mod tests` 里;构造 vault 的辅助函数沿用该模块已有的,如 `vault_with(...)`/`new_vault()`,以实际名字为准)

```rust
    /// F411:第 1 条线路的解析结果必须与 F411 之前的 `resolve_for` + `expand_jump_chain`
    /// 逐字段相同 —— 单线路设备的拨号不许因本片改变。
    #[test]
    fn the_first_route_path_matches_the_legacy_resolution() {
        // 准备:会话 1 经跳板 2、分组给代理;会话 2 直连。按本模块既有夹具搭。
        let v = /* 本模块已有的「带跳板 + 分组代理」夹具 */;
        let id = SessionId(1);
        let paths = v.route_paths(id).unwrap();
        assert_eq!(paths.len(), 1);
        let legacy = v.resolve_for(id).unwrap();
        assert_eq!(paths[0].proxy, legacy.proxy);
        let jumps: Vec<_> = paths[0].jumps.as_ref().unwrap().iter().map(|r| r.id).collect();
        let legacy_jumps: Vec<_> = v.expand_jump_chain(id).unwrap().iter().map(|r| r.id).collect();
        assert_eq!(jumps, legacy_jumps);
        let rec = v.get(id).unwrap();
        assert_eq!((paths[0].host.as_str(), paths[0].port), (rec.connection.host.as_str(), rec.connection.port));
    }

    #[test]
    fn each_route_resolves_its_own_network_and_a_dangling_jump_fails_only_that_route() {
        let mut v = /* 两条会话:1 直连,2 将作跳板 */;
        let mut rec = v.get(SessionId(1)).unwrap().clone();
        let mut routes = rec.all_routes();
        routes.push(Route {
            label: None,
            host: "10.0.0.9".into(),
            port: 22,
            network: NetworkPrefs { jump: Some(vec![JumpRef(SessionId(2))]), ..Default::default() },
        });
        routes.push(Route {
            label: Some("备用".into()),
            host: "10.0.0.10".into(),
            port: 2222,
            network: NetworkPrefs { jump: Some(vec![JumpRef(SessionId(99))]), ..Default::default() },
        });
        rec.set_routes(routes).unwrap();
        v.upsert(rec).unwrap(); // 以本模块实际的写入接口为准
        let p = v.route_paths(SessionId(1)).unwrap();
        assert_eq!(p.len(), 3);
        assert!(p[0].jumps.as_ref().unwrap().is_empty());
        assert_eq!(p[0].label, "直连");
        assert_eq!(p[1].jumps.as_ref().unwrap().iter().map(|r| r.id).collect::<Vec<_>>(), vec![SessionId(2)]);
        assert_eq!(p[1].label, format!("经「{}」", v.get(SessionId(2)).unwrap().identity.name));
        assert!(p[2].jumps.is_err(), "悬空跳板只坏这一条线路");
        assert_eq!(p[2].label, "备用", "用户起的名字优先");
    }

    #[test]
    fn a_route_that_jumps_through_its_own_device_is_a_cycle() {
        let mut v = /* 会话 1 直连 */;
        let mut rec = v.get(SessionId(1)).unwrap().clone();
        let mut routes = rec.all_routes();
        routes.push(Route {
            label: None,
            host: "x".into(),
            port: 22,
            network: NetworkPrefs { jump: Some(vec![JumpRef(SessionId(1))]), ..Default::default() },
        });
        rec.set_routes(routes).unwrap();
        v.upsert(rec).unwrap();
        let p = v.route_paths(SessionId(1)).unwrap();
        assert!(matches!(p[1].jumps, Err(StoreError::JumpCycle(..))), "{:?}", p[1].jumps);
    }
```

在 `route.rs` 的测试模块加:

```rust
    #[test]
    fn auto_labels() {
        let plain = Route { label: None, host: "h".into(), port: 22, network: NetworkPrefs::default() };
        assert_eq!(display_label(&plain, &[], None, |_| None), "直连");
        let blank = Route { label: Some("  ".into()), ..plain.clone() };
        assert_eq!(display_label(&blank, &[], None, |_| None), "直连", "空白名字等于没起");
        let proxy = Some(ProxyChoice::Socks5(ProxyEndpoint { host: "p".into(), port: 1080, user: None }));
        assert_eq!(display_label(&plain, &[], proxy.as_ref(), |_| None), "经代理");
        let chain = [JumpRef(SessionId(7))];
        assert_eq!(display_label(&plain, &chain, proxy.as_ref(), |_| Some("J".into())), "经「J」", "跳板优先于代理");
        assert_eq!(display_label(&plain, &chain, None, |_| None), "经跳板", "跳板悬空时不编名字");
    }

    #[test]
    fn a_device_is_routed_only_when_no_route_is_plain() {
        let mut rec = /* 本模块已有的最小 SessionRecord 构造 */;
        assert!(!is_routed(&rec, None));
        rec.network.jump = Some(vec![JumpRef(SessionId(2))]);
        assert!(is_routed(&rec, None));
        rec.routes.push(Route { label: None, host: "h2".into(), port: 22, network: NetworkPrefs::default() });
        assert!(!is_routed(&rec, None), "有一条直连线路就不算「经路由」(F304 排序)");
    }
```

(`ProxyEndpoint` 字段以 `network.rs` 实际定义为准。)

- [ ] **Step 2: 跑确认失败**

Run: `cargo test -p mullion-store route > /tmp/t.log 2>&1; grep -nE "test result|FAILED|error\[" /tmp/t.log`
Expected: 编译失败(`route_paths`/`display_label`/`is_routed` 未定义)。

- [ ] **Step 3: 实现**

`jump.rs`(`expand_chain_of` 之后):

```rust
/// F411:一条**线路**的跳板链展开。发起方是已入库的设备 `origin`,参与环检测
/// (线路经过自己 = 环);与 [`expand_chain`] 共用 `expand_from` 内核。
pub(crate) fn expand_for_route(
    origin: SessionId,
    chain: &[crate::network::JumpRef],
    sessions: &BTreeMap<SessionId, SessionRecord>,
    groups: &BTreeMap<crate::model::GroupId, crate::group::GroupRecord>,
) -> Result<Vec<SessionId>, StoreError> {
    expand_from(Some(origin), chain, sessions, groups)
}
```

`route.rs`(`validate_routes` 之后):

```rust
/// 线路的显示名:用户起的优先;留空自动起「经「跳板名」」/「经代理」/「直连」。
/// 跳板看**这条线路自己链上的最后一跳**(离目标最近的那台)。
pub fn display_label(
    route: &Route,
    chain: &[JumpRef],
    proxy: Option<&ProxyChoice>,
    name_of: impl Fn(crate::model::SessionId) -> Option<String>,
) -> String {
    if let Some(l) = route.label.as_deref().map(str::trim).filter(|l| !l.is_empty()) {
        return l.to_string();
    }
    if let Some(last) = chain.last() {
        return match name_of(last.0) {
            Some(n) => format!("经「{n}」"),
            None => "经跳板".to_string(),
        };
    }
    match proxy {
        Some(ProxyChoice::Socks5(_)) | Some(ProxyChoice::HttpConnect(_)) => "经代理".to_string(),
        Some(ProxyChoice::Direct) | None => "直连".to_string(),
    }
}

/// F304 的「经路由」判据,多线路版:**没有任何一条**直连线路才算。
/// 桌面 `AppearanceCache` 与手机 `ffi::dial::is_routed` 共用。
pub fn is_routed(rec: &SessionRecord, group: Option<&GroupRecord>) -> bool {
    !rec.all_routes().iter().any(|r| is_plain(r, group))
}
```

`vault.rs`(`expand_jump_chain_of` 之后,`jump_index` 之前):

```rust
    /// F411:设备每条线路生效的代理与跳板链,按用户顺序。**跳板链逐条线路解析**:
    /// 一条线路的跳板悬空/成环只让那一条 `Err`,其余照常可拨。
    ///
    /// 第 1 条与 [`Self::resolve_for`] + [`Self::expand_jump_chain`] 的结果相同
    /// (守护 `the_first_route_path_matches_the_legacy_resolution`)。
    pub fn route_paths(&self, id: SessionId) -> Result<Vec<RoutePath>, StoreError> {
        let rec = self.get(id).ok_or(StoreError::NotFound(id))?;
        let group = rec
            .identity
            .group_id
            .and_then(|gid| self.groups.iter().find(|g| g.id == gid));
        let (sessions, groups) = self.jump_index();
        Ok(rec
            .all_routes()
            .into_iter()
            .map(|r| {
                let (proxy, chain) = crate::route::effective_network(&r, group);
                let jumps = crate::jump::expand_for_route(id, &chain, &sessions, &groups)
                    .map(|ids| ids.into_iter().map(|i| sessions[&i].clone()).collect());
                let label = crate::route::display_label(&r, &chain, proxy.as_ref(), |s| {
                    sessions.get(&s).map(|x| x.identity.name.clone())
                });
                RoutePath { label, host: r.host, port: r.port, proxy, jumps }
            })
            .collect())
    }
```

`RoutePath` 定义(`vault.rs` 顶层,`Loaded` 之前):

```rust
/// F411:一条线路解析后的样子。app/ffi 拿它物化 `SshConfig`。
#[derive(Debug, Clone)]
pub struct RoutePath {
    pub label: String,
    pub host: String,
    pub port: u16,
    /// 生效的代理(线路自己的,否则分组的)。
    pub proxy: Option<crate::network::ProxyChoice>,
    /// 按拨号顺序的跳板记录。跳板用**它自己的第 1 条线路**(D8)。
    pub jumps: Result<Vec<SessionRecord>, StoreError>,
}
```

(`StoreError` 需 `Clone` 才能让 `RoutePath: Clone`;若它没 derive `Clone`,去掉 `RoutePath` 的 `Clone` derive,不要为此改 `StoreError`。)

- [ ] **Step 4: 跑确认通过**

Run: `cargo test -p mullion-store > /tmp/t.log 2>&1; grep -nE "test result|FAILED|panicked" /tmp/t.log`
Expected: 全过,0 failed。

- [ ] **Step 5: 变异自证**:把 `route_paths` 里 `expand_for_route(id, ..)` 换成 `expand_chain_of(&chain, ..)`(不带 origin)→ `a_route_that_jumps_through_its_own_device_is_a_cycle` 须红。还原。

- [ ] **Step 6: 提交**

```bash
git add crates/mullion-store/src/{jump,route,vault,lib}.rs
git commit -m "feat(store): Vault::route_paths 逐线路解析代理与跳板链、自动线路名 (F411)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 5: app store —— `dial_routes_for`

**Files:**
- Modify: `crates/mullion-app/src/shell/store.rs:440-475`

- [ ] **Step 1: 写失败测试**(`shell/store.rs` 测试模块,沿用该模块既有的 store 夹具与 `bastion` 跳板构造写法,见 `:620-660`)

```rust
    /// F411:多线路设备 → 每条线路一份完整 `SshConfig`(同一身份,各自的 host/port/hops)。
    #[test]
    fn every_route_becomes_its_own_dial_candidate_with_the_same_identity() {
        let (mut store, id, bastion_id) = /* 既有夹具:一条直连会话 + 一个跳板会话 */;
        let mut rec = store.list().iter().find(|r| r.id == id).unwrap().clone();
        let mut routes = rec.all_routes();
        routes.push(mullion_store::Route {
            label: None,
            host: "198.51.100.20".into(),
            port: 2222,
            network: mullion_store::NetworkPrefs {
                jump: Some(vec![mullion_store::JumpRef(bastion_id)]),
                ..Default::default()
            },
        });
        rec.set_routes(routes).unwrap();
        /* 按既有夹具的写入方式保存 rec */;
        let (cands, wants_sftp) = store.dial_routes_for(id).unwrap();
        assert!(!wants_sftp);
        assert_eq!(cands.len(), 2);
        let a = cands[0].plan.as_ref().unwrap();
        let b = cands[1].plan.as_ref().unwrap();
        assert!(a.hops.is_empty());
        assert_eq!((b.host.as_str(), b.port), ("198.51.100.20", 2222));
        assert_eq!(b.hops.len(), 1, "第 2 条经跳板");
        assert_eq!(a.user, b.user, "D2:凭据是设备级的");
        assert_eq!(cands[0].key, format!("{}:{}", a.host.to_ascii_lowercase(), a.port));
        assert_eq!(
            cands[1].key,
            mullion_ssh::route_pick::first_hop_key(&b.hops, &b.host, b.port),
            "键与拨号器首跳同源"
        );
        assert_eq!(cands[0].label, "直连");
    }

    #[test]
    fn a_broken_route_does_not_take_the_device_down() {
        let (mut store, id, _) = /* 同上 */;
        let mut rec = store.list().iter().find(|r| r.id == id).unwrap().clone();
        let mut routes = rec.all_routes();
        routes.push(mullion_store::Route {
            label: None,
            host: "h".into(),
            port: 22,
            network: mullion_store::NetworkPrefs {
                jump: Some(vec![mullion_store::JumpRef(mullion_store::SessionId(999))]),
                ..Default::default()
            },
        });
        rec.set_routes(routes).unwrap();
        /* 保存 */;
        let (cands, _) = store.dial_routes_for(id).unwrap();
        assert!(cands[0].plan.is_ok());
        assert!(cands[1].plan.is_err());
        assert!(cands[1].key.is_empty());
    }
```

- [ ] **Step 2: 跑确认失败** — `cargo test -p mullion-app shell::store > /tmp/t.log 2>&1; grep -nE "test result|FAILED|error\[" /tmp/t.log`;Expected:`dial_routes_for` 未定义。

- [ ] **Step 3: 实现**:在 `dial_plan_for` **之前**加 `dial_routes_for`,并把 `dial_plan_for` 改成它的薄壳(本任务不删旧接口,调用方在 Task 6~9 逐个迁走,Task 9 删除)。

```rust
    /// F411:设备每条线路的拨号候选,按用户顺序(选路在拨号任务里做,见
    /// `mullion_ssh::route_pick`)。身份/认证在设备级解析一次(D2),任何一条线路的
    /// 跳板解析失败只坏那一条。
    ///
    /// 整台设备不可拨(会话不在、凭据悬空、缺密文)才整体 `Err`。
    pub fn dial_routes_for(
        &self,
        id: SessionId,
    ) -> Result<(Vec<mullion_ssh::route_pick::RouteCand<SshConfig>>, bool), StoreOpenError> {
        let rec = self.vault.get(id).ok_or(StoreOpenError::NotFound(id))?;
        let secret = self.vault.secret(id);
        // F74:先解析身份(引用的凭据可能悬空 → 在这里 `?` 出去),再物化。
        let auth = self.vault.resolve_auth(rec)?;
        let DialPlan { cfg: base, wants_sftp } = to_dial_plan(rec, &auth)?;
        let routes = self
            .vault
            .route_paths(id)?
            .into_iter()
            .map(|p| {
                let plan = p
                    .jumps
                    .map_err(StoreOpenError::from)
                    .and_then(|jumps| {
                        let hops = self.resolve_jumps(&jumps)?;
                        let mut cfg = base.clone();
                        cfg.host = p.host.clone();
                        cfg.port = p.port;
                        cfg.hops = super::dial_plan::build_hops_with_proxy_secret(
                            p.proxy.as_ref(),
                            &hops,
                            // 代理口令始终取**目标会话**的侧车,不跟着凭据走(设计 D4/D9)。
                            secret,
                        );
                        Ok(cfg)
                    })
                    .map_err(|e| e.to_string());
                let key = plan.as_ref().map_or_else(
                    |_| String::new(),
                    |c| mullion_ssh::route_pick::first_hop_key(&c.hops, &c.host, c.port),
                );
                mullion_ssh::route_pick::RouteCand { label: p.label, key, plan }
            })
            .collect();
        Ok((routes, wants_sftp))
    }
```

`dial_plan_for` 函数体替换为:

```rust
        let (routes, wants_sftp) = self.dial_routes_for(id)?;
        let first = routes.into_iter().next().ok_or(StoreOpenError::NotFound(id))?;
        let cfg = first.plan.map_err(StoreOpenError::Route)?;
        Ok((cfg, wants_sftp))
```

并在 `StoreOpenError` 上加一个变体 `Route(String)`(`Display` 原样输出字符串)。若 `resolve_jumps` 的借用签名不允许 `&jumps` 跨闭包(`Jump<'a>` 借 `jumps`),把 `build_hops_with_proxy_secret` 调用留在同一个闭包里(如上所写)即可。

- [ ] **Step 4: 跑确认通过**:`cargo test -p mullion-app shell::store` 全过(既有 `ssh_config_for` 的 9 条测试经薄壳仍绿 = 第 1 条线路未变)。

- [ ] **Step 5: 提交**

```bash
git add crates/mullion-app/src/shell/store.rs
git commit -m "feat(app): dial_routes_for 每条线路一份拨号候选 (F411)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 6: 首次连接 —— `spawn_connect` 在任务内选路

**Files:**
- Modify: `crates/mullion-app/src/app.rs`
  - `UserEvent::ConnectOk`(:91)
  - `struct DialTicket`(:2989,删 `cfg` 字段)
  - `App` 结构体(加 `route_ledger`)
  - CLI 直连(:3785)、`reconnect_tab`(:5276-5315)、首连入口(:18815-18835)、`open_project_in_new_tab`(:13053-13075)
  - `spawn_connect`(:11990)、`accept_connect_ok`(:12103,`let cfg = Some(ticket.cfg)` 在 :12150)、事件分派(:15397)
  - 测试 :35288 的 `DialTicket` 构造

- [ ] **Step 1: 写失败测试**(app.rs 测试模块,用现有的 `body_of(prod_src(), ..)`)

```rust
    /// F411:首次连接在**任务内**选路,且只经 `connect_via` 连一次 —— 选中的那份
    /// cfg 随 `ConnectOk` 带回。在 GUI 线程里先挑好一条再交进任务的话,探测会卡住
    /// 事件循环(T3/T7)。
    ///
    /// 自证会变红:把 `connect_via(` 换成直接 `establish(&cfg, ..)`。
    #[test]
    fn first_connect_picks_the_route_inside_the_task_f411() {
        let body = body_of(prod_src(), "fn spawn_connect(");
        assert!(body.contains("route_pick::connect_via("), "{body}");
        assert!(body.contains("self.route_ledger.clone()"), "没共用账本:{body}");
        assert!(!body.contains("probe_first_hop"), "探针要经 route_pick::probe_cfg");
    }

    /// F411:落地用**选中的**那份 cfg,不是票里预设的。用错的现象:经跳板连上的
    /// 标签,标题条/重连/F402 全按直连那条地址算。
    #[test]
    fn connect_ok_lands_with_the_route_that_was_actually_dialed_f411() {
        let body = body_of(prod_src(), "fn accept_connect_ok(");
        assert!(body.contains("via.cfg"), "{body}");
        assert!(!body.contains("ticket.cfg"), "{body}");
    }
```

- [ ] **Step 2: 跑确认失败**:`cargo test -p mullion-app f411 > /tmp/t.log 2>&1; grep -nE "test result|FAILED|panicked" /tmp/t.log` → 2 failed。

- [ ] **Step 3: 实现**

3a. 在 `UserEvent` 定义附近加:

```rust
/// F411:这次连接实际走的线路。装箱:`UserEvent` 是热路径上的枚举,别让一个
/// `SshConfig` 撑大所有变体。
pub(crate) struct Via {
    pub cfg: SshConfig,
    pub label: String,
    /// 被跳过的线路,每条「线路名(原因)」。单线路恒空。
    pub skipped: Vec<String>,
}
```

`ConnectOk` 加字段 `via: Box<Via>`(文档注释:「选中的线路;`HostConn.cfg` 取它」)。

3b. `DialTicket` 删 `cfg` 字段及其文档;:35288 的测试构造同步删 `cfg:`。

3c. `App` 结构体加字段(与 `proxy`/`known_hosts` 等并列),初始化处 `route_ledger: Default::default()`:

```rust
    /// F411:进程内首跳账本(D6 降级 + 两级共用探测)。所有拨号任务共用这一份。
    route_ledger: mullion_ssh::route_pick::Ledger,
```

3d. `spawn_connect` 签名第一参数 `cfg: SshConfig` 改为 `routes: Vec<mullion_ssh::route_pick::RouteCand<SshConfig>>`;`DialTicket { .. }` 去掉 `cfg: cfg.clone(),`;任务体替换为:

```rust
        let ledger = self.route_ledger.clone();
        self._runtime.spawn(async move {
            let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                let _ = wake_proxy.send_event(UserEvent::Wake);
            });
            // F411:选路 + 只连一次(握手/认证/主机键失败不换线路,见 `connect_via`)。
            let r = mullion_ssh::route_pick::connect_via(
                routes,
                &ledger,
                |c| mullion_ssh::route_pick::probe_cfg(c, mullion_ssh::route_pick::PROBE_BUDGET),
                |cfg| async move {
                    let handle = Arc::new(
                        mullion_ssh::session::establish(&cfg, policy)
                            .await
                            .map_err(|e| e.to_string())?,
                    );
                    if wants_sftp {
                        return Ok((handle, None));
                    }
                    let pty = mullion_ssh::session::open_pty(handle.clone(), &cfg, wake)
                        .await
                        .map_err(|e| e.to_string())?;
                    Ok::<_, String>((handle, Some(pty)))
                },
            )
            .await;
            let ev = match r {
                Ok((picked, (handle, pty))) => UserEvent::ConnectOk {
                    dial,
                    handle,
                    wants_sftp,
                    pty,
                    via: Box::new(Via {
                        cfg: picked.plan,
                        label: picked.label,
                        skipped: picked.skipped,
                    }),
                },
                Err(e) => UserEvent::ConnectErr(dial, e.to_string()),
            };
            let _ = proxy.send_event(ev);
        });
```

3e. 事件分派(:15397)解构加 `via`,调用改 `self.accept_connect_ok(dial, handle, wants_sftp, pty, via);`。`accept_connect_ok` 加参数 `via: Box<Via>`;`let cfg = Some(ticket.cfg);` 改为 `let cfg = Some(via.cfg.clone());`(下文仍以 `cfg` 用);在建完标签、算出 `title` 之后、函数返回前(SFTP 早退分支之前也要,放在 `title` 算出后的第一处公共位置)加:

```rust
        // F411:跳过了线路就说一声 —— 「为什么这次慢了 3 秒 / 走的是跳板」。
        if !via.skipped.is_empty() {
            self.ui.set_toast(
                crate::ui::toast::Kind::Warn,
                format!("{title}:{} 连不上,改走{}", via.skipped.join(";"), via.label),
            );
        }
```

(若 `title` 在 SFTP 早退之后才算出,则在两条分支里各放一次,保证 SFTP 节点也提示。)

3f. 四个调用方:
- CLI(:3785):`self.spawn_connect(mullion_ssh::route_pick::single(cfg), false, None, false, None, true);`
- 首连入口(:18818):`s.dial_plan_for(id)` → `s.dial_routes_for(id)`,`Some(Ok((routes, wants_sftp)))`,传 `routes`;同处注释里的 `dial_plan_for` 改 `dial_routes_for`。
- `reconnect_tab`(:5276):同上改 `dial_routes_for`,`let (routes, wants_sftp) = plan;`,传 `routes`。
- `open_project_in_new_tab`(:13058):同上;`self.spawn_connect(routes, false, Some(node), false, Some(p), true);`。

- [ ] **Step 4: 跑**:`cargo test -p mullion-app > /tmp/t.log 2>&1; grep -nE "test result|FAILED|panicked" /tmp/t.log` → 全过;`cargo clippy -p mullion-app --all-targets -- -D warnings` 无输出。若有既有源码守护因 `establish(&cfg` 文本消失而红(例如数 `UserEvent::ConnectOk {` 出现次数的 :32397 那条),**读懂它守的是什么**,按新结构更新锚点并在提交正文说明,不许删断言。

- [ ] **Step 5: T1/T3/T7 回归**:`cargo test -p mullion-app redraw_is_frame_capped reflow_emits_resize frame::tests > /tmp/t.log 2>&1; grep -nE "test result|FAILED" /tmp/t.log`,另跑 `cargo test -p mullion-term pty_write_is_collected`。全过。

- [ ] **Step 6: 提交**

```bash
git add crates/mullion-app/src/app.rs
git commit -m "feat(app): 首次连接在任务内按线路选路,跳过线路时提示 (F411)" -m "守护:first_connect_picks_the_route_inside_the_task_f411、connect_ok_lands_with_the_route_that_was_actually_dialed_f411;回归跑了 T1/T3/T7。" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 7: 换节点 / 恢复叶子 —— `spawn_rehost_on` 选路

**Files:**
- Modify: `crates/mullion-app/src/app.rs`:`UserEvent::PaneRehosted`、`struct PendingRehost`(删 `cfg`、`addr`)、`spawn_rehost_on`(:13078-13188)、`on_pane_rehosted`(:13195-13245)、事件分派处

- [ ] **Step 1: 写失败测试**

```rust
    /// F411:换节点/恢复叶子同样在任务内选路,挂上的 `HostConn` 用选中的线路。
    ///
    /// 自证会变红:把 `spawn_rehost_on` 里的 `connect_via(` 换回 `establish(&cfg`;
    /// 或在 `on_pane_rehosted` 里改回 `pending.cfg`。
    #[test]
    fn rehost_picks_the_route_inside_the_task_and_lands_with_it_f411() {
        let body = body_of(prod_src(), "fn spawn_rehost_on(");
        assert!(body.contains("route_pick::connect_via("), "{body}");
        assert!(body.contains("self.route_ledger.clone()"), "{body}");
        let landed = body_of(prod_src(), "fn on_pane_rehosted(");
        assert!(landed.contains("via.cfg"), "{landed}");
        assert!(!landed.contains("pending.cfg"), "{landed}");
    }
```

- [ ] **Step 2: 跑确认失败。**

- [ ] **Step 3: 实现**
- `PaneRehosted` 加 `via: Box<Via>`。
- `PendingRehost` 删 `cfg`、`addr` 字段(连同文档);`label` 的回退从 `cfg.host.clone()` 改为 `format!("#{}", session.0)`。
- `spawn_rehost_on`:`store.dial_plan_for(session)` → `store.dial_routes_for(session)`,`let (routes, wants_sftp) = ..`;`PendingRehost { .. }` 去掉 `addr`/`cfg`;任务体改为与 Task 6 同构:

```rust
        let ledger = self.route_ledger.clone();
        self._runtime.spawn(async move {
            let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                let _ = wake_proxy.send_event(UserEvent::Wake);
            });
            let r = mullion_ssh::route_pick::connect_via(
                routes,
                &ledger,
                |c| mullion_ssh::route_pick::probe_cfg(c, mullion_ssh::route_pick::PROBE_BUDGET),
                |cfg| async move {
                    let handle = Arc::new(
                        mullion_ssh::session::establish(&cfg, policy)
                            .await
                            .map_err(|e| e.to_string())?,
                    );
                    let (ssh, rx) = mullion_ssh::session::open_pty(handle.clone(), &cfg, wake)
                        .await
                        .map_err(|e| e.to_string())?;
                    Ok::<_, String>((handle, ssh, rx))
                },
            )
            .await;
            let ev = match r {
                Ok((picked, (handle, ssh, rx))) => UserEvent::PaneRehosted {
                    generation,
                    pane,
                    handle,
                    ssh,
                    rx,
                    via: Box::new(Via {
                        cfg: picked.plan,
                        label: picked.label,
                        skipped: picked.skipped,
                    }),
                },
                Err(e) => UserEvent::PaneRehostErr {
                    generation,
                    pane,
                    msg: format!("换节点失败: {e}"),
                },
            };
            let _ = proxy.send_event(ev);
        });
        true
```

- `on_pane_rehosted` 加参数 `via: Box<Via>`;`HostConn { addr: pending.addr, .. cfg: Some(pending.cfg) }` 改为 `addr: format!("{}:{}", via.cfg.host, via.cfg.port)`、`cfg: Some(via.cfg.clone())`(注释保留 F128 那段);函数末尾(成功挂上之后)加与 Task 6 同文案的 Warn 提示,`title` 用 `pending.label`。
- 事件分派处解构/传参加 `via`。

- [ ] **Step 4: 跑全 app 测试 + clippy**(同 Task 6 Step 4),并跑 F162/F317 相关:`cargo test -p mullion-app restore > /tmp/t.log 2>&1; grep -nE "test result|FAILED" /tmp/t.log`。

- [ ] **Step 5: 提交**

```bash
git add crates/mullion-app/src/app.rs
git commit -m "feat(app): 换节点与恢复叶子在任务内按线路选路 (F411)" -m "守护:rehost_picks_the_route_inside_the_task_and_lands_with_it_f411。" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 8: 打开项目 / 恢复现场 —— 项目层探测改问「设备有没有一条线路够得着」

**Files:**
- Modify: `crates/mullion-app/src/app.rs`:`spawn_project_probe`(:12758-12810)、`spawn_restore_probe`(:12818-12878)

`crate::project::pick_node` / `pick_for_restore` 是泛型的,**不改**:探针输入 `P`/`Q` 从「一条 `(hops, host, port)`」换成「这台设备的全部线路候选」,探针本身换成 `reach_any`。结论进账本,随后设备层的 `connect_via` 在 30 秒备忘内直接复用(两级共用一次探测)。

- [ ] **Step 1: 写失败测试**

```rust
    /// F411:项目层(F304/F317)按**设备**探:任一线路够得着就算这台可用,结论进
    /// 共用账本 —— 设备层随后选路时直接复用,同一首跳一次打开/一次恢复只探一次。
    ///
    /// 自证会变红:把 `reach_any(` 换回 `probe_first_hop(`;或不传 `route_ledger`。
    #[test]
    fn project_level_probes_ask_whether_any_route_of_the_device_reaches_f411() {
        for sig in ["fn spawn_project_probe(", "fn spawn_restore_probe("] {
            let body = body_of(prod_src(), sig);
            assert!(body.contains("route_pick::reach_any("), "{sig}:{body}");
            assert!(body.contains("self.route_ledger.clone()"), "{sig}:{body}");
            assert!(body.contains("dial_routes_for("), "{sig}:{body}");
            assert!(!body.contains("probe_first_hop("), "{sig}:{body}");
        }
    }
```

- [ ] **Step 2: 跑确认失败。**

- [ ] **Step 3: 实现**

`spawn_project_probe`:`probes` 改为

```rust
        let probes: Vec<_> = head
            .iter()
            .map(|&id| {
                let plan = store
                    .dial_routes_for(id)
                    .map(|(routes, _)| routes)
                    .map_err(|e| e.to_string());
                (id, label(id), plan)
            })
            .collect();
        self.probing_projects.push(project);
        let proxy = self.proxy.clone();
        let ledger = self.route_ledger.clone();
        self._runtime.spawn(async move {
            let (node, skipped) = crate::project::pick_node(probes, last, |routes| {
                let ledger = ledger.clone();
                async move {
                    mullion_ssh::route_pick::reach_any(routes, &ledger, |c| {
                        mullion_ssh::route_pick::probe_cfg(c, PROJECT_PROBE_BUDGET)
                    })
                    .await
                }
            })
            .await;
            // ...(发 ProjectNodePicked,原样)
```

`spawn_restore_probe`:`plan` 改为

```rust
                        plan: store
                            .dial_routes_for(id)
                            .map(|(routes, _)| {
                                // 缓存键 = 这台设备全部线路的首跳,按序拼起来:两个项目
                                // 共用同一台设备时本次恢复只探一次(F317)。
                                let key = routes
                                    .iter()
                                    .map(|r| r.key.as_str())
                                    .collect::<Vec<_>>()
                                    .join("|");
                                (key, routes)
                            })
                            .map_err(|e| e.to_string()),
```

任务体:

```rust
        let ledger = self.route_ledger.clone();
        self._runtime.spawn(async move {
            let picks = crate::project::pick_for_restore(groups, move |routes| {
                let ledger = ledger.clone();
                async move {
                    mullion_ssh::route_pick::reach_any(routes, &ledger, |c| {
                        mullion_ssh::route_pick::probe_cfg(c, PROJECT_PROBE_BUDGET)
                    })
                    .await
                }
            })
            .await;
            let _ = proxy.send_event(UserEvent::RestoreNodesPicked { tab_id, picks });
        });
```

(`pick_for_restore` 要求 `F: Fn(Q) -> Fut`;上面的闭包只克隆 `ledger`,满足 `Fn`。)

- [ ] **Step 4: 跑**:全 app 测试 + clippy;`cargo test -p mullion-app project > /tmp/t.log 2>&1; grep -nE "test result|FAILED" /tmp/t.log`(F304/F317 既有用例全绿 = 单线路行为不变)。

- [ ] **Step 5: 提交**

```bash
git add crates/mullion-app/src/app.rs
git commit -m "feat(app): 打开项目与恢复现场按设备探测,与设备层共用账本 (F411)" -m "守护:project_level_probes_ask_whether_any_route_of_the_device_reaches_f411;F304/F317 既有用例全绿。" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 9: 隧道 —— 每次尝试经选路器;删旧拨号接口

**Files:**
- Modify: `crates/mullion-ssh/src/tunnel.rs:417-421`(`TunnelDial`)、`:549-575`(循环里的建链)、`:949`(测试构造)
- Modify: `crates/mullion-ssh/tests/tunnel_forward.rs:293`
- Modify: `crates/mullion-app/src/app.rs`:`start_tunnel_with`(:14684-14687、:14895-14899)、守护 :29504-29524、:38162-38172
- Modify: `crates/mullion-app/src/tunnels.rs:1158`
- Modify: `crates/mullion-app/src/shell/store.rs`(删 `dial_plan_for`、`ssh_config_for`,测试改用辅助函数)

- [ ] **Step 1: 写失败测试**(`tunnel.rs` 测试模块;参照 :949 附近既有用例的假 sshd/不可达端口写法)

```rust
    /// F411:隧道每次尝试都经选路器 —— 第 1 条线路首跳不通时走第 2 条。
    #[tokio::test]
    async fn a_tunnel_falls_over_to_the_next_route_when_the_first_hop_is_dead() {
        let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead_addr = dead.local_addr().unwrap();
        drop(dead);
        let live = /* 本模块既有的进程内 sshd 夹具地址 */;
        let mut a = /* 既有夹具的 cfg */;
        a.host = dead_addr.ip().to_string();
        a.port = dead_addr.port();
        let mut b = a.clone();
        b.host = live.ip().to_string();
        b.port = live.port();
        let routes = vec![
            crate::route_pick::RouteCand { label: "直连".into(), key: crate::route_pick::first_hop_key(&[], &a.host, a.port), plan: Ok(a) },
            crate::route_pick::RouteCand { label: "备用".into(), key: crate::route_pick::first_hop_key(&[], &b.host, b.port), plan: Ok(b) },
        ];
        let dial = TunnelDial {
            routes,
            ledger: crate::route_pick::Ledger::default(),
            first_policy: /* 既有夹具的策略 */,
            retry_policy: /* 同上 */,
        };
        // 起一条 -L,断言状态在超时内到 Running(沿用既有用例收集状态的写法)。
    }
```

- [ ] **Step 2: 跑确认失败**:`cargo test -p mullion-ssh tunnel > /tmp/t.log 2>&1; grep -nE "test result|FAILED|error\[" /tmp/t.log` → `routes` 字段不存在。

- [ ] **Step 3: 实现**

`TunnelDial`:

```rust
pub struct TunnelDial {
    /// F411:这台设备的线路候选,按用户顺序。每次尝试(首拨与退避重连)都重新选路。
    pub routes: Vec<crate::route_pick::RouteCand<crate::config::SshConfig>>,
    /// 与 app 共用的首跳账本:F368 串行拉起同设备多条隧道时共用一次探测。
    pub ledger: crate::route_pick::Ledger,
    pub first_policy: Arc<dyn crate::known_hosts::HostKeyPolicy>,
    pub retry_policy: Arc<dyn crate::known_hosts::HostKeyPolicy>,
}
```

循环里 `let dialed = tokio::select! { r = async { .. } => r, .. }` 的 `async` 块替换为:

```rust
                r = async {
                    crate::route_pick::connect_via(
                        dial.routes.clone(),
                        &dial.ledger,
                        |c| crate::route_pick::probe_cfg(c, crate::route_pick::PROBE_BUDGET),
                        |cfg| async move {
                            if want_forwarding {
                                crate::session::establish_forwarding(&cfg, policy)
                                    .await
                                    .map(|(c, rx)| (c, Some(rx)))
                            } else {
                                crate::session::establish(&cfg, policy).await.map(|c| (c, None))
                            }
                        },
                    )
                    .await
                    .map(|(_, x)| x)
                    .map_err(crate::route_pick::RouteError::into_connect_error)
                } => r,
```

`tunnel.rs:949`、`tests/tunnel_forward.rs:293`、`app/src/tunnels.rs:1158` 的构造:`cfg: X,` → `routes: mullion_ssh::route_pick::single(X), ledger: Default::default(),`(crate 内写 `crate::route_pick::single`)。

`app.rs` `start_tunnel_with`:

```rust
        // 隧道**独占**自己的 SSH 连接(ADR-010),所以这里跟点「连接」走的是
        // 同一个 `dial_routes_for` —— 代理、跳板链一并解析;F411 起每次尝试在
        // 监管循环里按线路选路。
        let (routes, _) = store
            .dial_routes_for(rec.session_id)
            .map_err(|e| e.to_string())?;
```

`TunnelDial { cfg, .. }` → `TunnelDial { routes, ledger: self.route_ledger.clone(), first_policy: first, retry_policy: retry }`。

守护更新(**改锚点不改语义**):
- :29504-29524 文档与断言里的 `ssh_config_for` → `dial_routes_for`。
- :38162-38172 `!body.contains("dial_plan_for")` → `!body.contains("dial_routes_for")`,文档里那句同步改(否则删掉旧函数后该断言恒绿)。

`shell/store.rs`:删 `ssh_config_for`、`dial_plan_for` 两个方法与 `StoreOpenError::Route`(若 Task 5 加的变体只剩它们在用);测试模块加辅助函数并把 9 处 `store.ssh_config_for(id)` 改走它:

```rust
    /// 第 1 条线路的 cfg —— F411 之前 `ssh_config_for` 的语义。
    fn first_route_cfg(store: &SessionStore, id: SessionId) -> Result<SshConfig, String> {
        let (routes, _) = store.dial_routes_for(id).map_err(|e| e.to_string())?;
        routes.into_iter().next().ok_or_else(|| "无线路".to_string())?.plan
    }
```

(`.unwrap()` 的用例保持 `.unwrap()`;`.is_err()` 的用例保持 `.is_err()`;断言错误种类的 :822 那条按新返回类型比对字符串,不放松判据——若原断言匹配的是 `StoreOpenError` 变体,改成断言 `dial_routes_for(id)` 整体 `Err` 并匹配同一变体。)

全库 `grep -rn "dial_plan_for\|ssh_config_for" crates/` 应只剩 `ssh_config_for_draft` 及其调用。

- [ ] **Step 4: 跑**:`cargo test --workspace > /tmp/test.log 2>&1; grep -nE "test result|FAILED|panicked" /tmp/test.log` 全过;clippy 无输出。F368/F401/F402 隧道相关守护(app.rs :21615/:21642/:21660/:29462/:29513/:29524)须全绿。

- [ ] **Step 5: 提交**

```bash
git add crates/mullion-ssh crates/mullion-app/src
git commit -m "feat(tunnel): 隧道每次尝试经选路器,删 dial_plan_for/ssh_config_for (F411)" -m "守护锚点同步:spawn_reconnect 不查库那条改认 dial_routes_for(否则恒绿);隧道闸顺序那条改认 dial_routes_for。" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 10: F402 节点键 —— 多线路设备按设备认

**Files:**
- Modify: `crates/mullion-app/src/win_link.rs`(`node_key_for`)
- Modify: `crates/mullion-app/src/shell/workspace/mod.rs:161`(`HostConn.multi_route`;同文件 :1919/:1951 的结构体切片守护若数字段,同步)
- Modify: `crates/mullion-app/src/app.rs`:`host_node_key`(:20180)、两处 `HostConn { .. }` 构造(:12267、:13233)

- [ ] **Step 1: 写失败测试**(`win_link.rs` 测试模块)

```rust
    /// F411:多线路设备经不同线路连上,最终一跳地址不同,但必须是**同一个节点**——
    /// 否则一台机器两个隐藏隧道、两套授权标记(设计 §5)。单线路/快速连接保持旧键,
    /// 已有授权不失效。
    #[test]
    fn a_multi_route_device_is_one_node_whichever_route_it_came_through() {
        use mullion_store::SessionId;
        let a = node_key_for(Some(SessionId(5)), true, "u", "10.0.0.5", 22);
        let b = node_key_for(Some(SessionId(5)), true, "u", "203.0.113.5", 2222);
        assert_eq!(a, b);
        assert_ne!(a, node_key_for(Some(SessionId(6)), true, "u", "10.0.0.5", 22));
        assert_eq!(
            node_key_for(Some(SessionId(5)), false, "u", "h", 22),
            node_key("u", "h", 22),
            "单线路沿用旧键"
        );
        assert_eq!(node_key_for(None, true, "u", "h", 22), node_key("u", "h", 22), "快速连接无会话记录");
    }
```

app.rs 测试模块:

```rust
    /// F411:两处 `HostConn` 构造都按库里的线路数填 `multi_route`。漏一处的现象:
    /// 换节点挂上的那条连接仍按地址认节点,同一台设备分裂成两个 Windows 节点。
    #[test]
    fn every_host_conn_records_whether_its_device_has_several_routes_f411() {
        let src = prod_src();
        let n = src.matches("HostConn {").count();
        let m = src.matches("multi_route: self.is_multi_route(").count();
        assert!(n >= 2);
        assert_eq!(n, m, "HostConn 构造 {n} 处,填 multi_route 的 {m} 处");
    }
```

(若 `prod_src()` 里 `HostConn {` 还出现在注释/文档中,改用 `"crate::shell::workspace::HostConn {"` 作锚点并确认计数与真实构造点一致。)

- [ ] **Step 2: 跑确认失败。**

- [ ] **Step 3: 实现**

`win_link.rs`(`node_key` 之后):

```rust
/// F411:节点键的统一入口。**多线路设备按设备认**(`device:<id>`):同一台机器经
/// 直连或经跳板到达,最终一跳地址不同,却必须是同一个节点。单线路设备与快速连接
/// (无会话记录)沿用 [`node_key`],已有授权与隐藏隧道 id 不变。
pub fn node_key_for(
    session: Option<mullion_store::SessionId>,
    multi_route: bool,
    user: &str,
    host: &str,
    port: u16,
) -> String {
    match session {
        Some(id) if multi_route => format!("device:{}", id.0),
        _ => node_key(user, host, port),
    }
}
```

`HostConn` 加字段:

```rust
    /// F411:这条连接所属设备在**连上那一刻**是否有多条线路。F402 节点键据此
    /// 决定按设备还是按地址认(见 `win_link::node_key_for`)。
    pub multi_route: bool,
```

`App` 加辅助方法:

```rust
    /// F411:这条会话此刻是否有多条线路(F402 节点键用)。
    fn is_multi_route(&self, id: Option<SessionId>) -> bool {
        let Some(id) = id else { return false };
        self.store
            .as_ref()
            .and_then(|s| s.list().iter().find(|r| r.id == id))
            .is_some_and(|r| !r.routes.is_empty())
    }
```

两处构造加 `multi_route: self.is_multi_route(session_id),` / `multi_route: self.is_multi_route(Some(pending.session_id)),`。注意借用:构造发生在 `ws`(从 `self.tabs` 借出)存活期间的,先在借出前 `let multi_route = self.is_multi_route(..);` 再填 `multi_route,` —— 此时守护锚点要随之改成 `let multi_route = self.is_multi_route(` 计数,确保与构造点数相等。

`host_node_key`:

```rust
fn host_node_key(h: &crate::shell::workspace::HostConn) -> Option<String> {
    h.cfg.as_ref().map(|c| {
        crate::win_link::node_key_for(h.session_id, h.multi_route, &c.user, &c.host, c.port)
    })
}
```

既有守护 `the_node_key_is_computed_in_one_place_for_lookup_and_open`(:29751)断言调用方不直接调 `win_link::node_key(`,`host_node_key` 内现在调的是 `node_key_for(`,该守护应仍绿;若它也禁 `node_key_for`,把它加进同一禁止清单(语义不变)。

- [ ] **Step 4: 跑**:全 app 测试 + clippy;`cargo test -p mullion-app win_link > /tmp/t.log 2>&1; grep -nE "test result|FAILED" /tmp/t.log`。

- [ ] **Step 5: 提交**

```bash
git add crates/mullion-app/src/{win_link.rs,app.rs,shell/workspace/mod.rs}
git commit -m "feat(app): F402 节点键对多线路设备改按设备认 (F411)" -m "守护:a_multi_route_device_is_one_node_whichever_route_it_came_through、every_host_conn_records_whether_its_device_has_several_routes_f411;the_node_key_is_computed_in_one_place_for_lookup_and_open 仍绿。" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 11: 调用点三类收尾 —— 本连接目标 / 全部地址 / 代表地址

三类判据:
- **(a) 本连接的目标**:必须是实际拨的那条线路。已由 Task 6/7 覆盖 `HostConn.cfg`;剩 `host_fingerprint_for` 的文件标签分支(:9056 读库里第 1 条)。
- **(b) 设备的全部地址**:搜索。`list.rs:146`、`rehost.rs:79`、`project_view.rs:74` 收全部线路主机。
- **(c) 代表地址**:列表/启动页/隧道编辑器/表单里展示的那一个 —— 本片**不改**(偏差 3,R4 做);`dedupe.rs`(表单只编第 1 条)、`project_manager::host_key_of`(F222 同机判据;D7 保证各线路指纹相同)保持第 1 条,在函数文档里各补一句「F411:多线路设备取第 1 条,理由…」。

**Files:**
- Modify: `crates/mullion-app/src/app.rs`(`struct FilesTab` :1125、构造 :12195、`host_fingerprint_for` :9040-9062)
- Modify: `crates/mullion-app/src/ui/session_manager/list.rs:145-149`
- Modify: `crates/mullion-app/src/ui/rehost.rs:74-80`
- Modify: `crates/mullion-store/src/project_view.rs:66-78`
- Modify: `crates/mullion-app/src/ui/badge.rs:104-107`
- Modify: `crates/mullion-app/src/ui/session_manager/dedupe.rs`、`ui/project_manager.rs:39-43`(仅文档)

- [ ] **Step 1: 写失败测试**

`list.rs` 测试模块:

```rust
    #[test]
    fn search_finds_a_device_by_any_of_its_route_hosts_f411() {
        let mut rec = /* 本模块既有的最小 SessionRecord 构造 */;
        rec.routes.push(mullion_store::Route {
            label: None,
            host: "203.0.113.77".into(),
            port: 22,
            network: Default::default(),
        });
        assert!(matches(&rec, "113.77"));
    }
```

`rehost.rs` 测试模块同构一条(调用其私有 `matches(rec, "113.77")`)。

`project_view.rs` 测试模块:

```rust
    #[test]
    fn a_project_is_found_by_any_route_host_of_its_nodes_f411() {
        let (p, mut sessions) = /* 本模块既有夹具:一个项目 + 它的节点会话 */;
        sessions[0].routes.push(crate::Route {
            label: None,
            host: "203.0.113.77".into(),
            port: 22,
            network: Default::default(),
        });
        assert!(visible_fields(&p, &sessions).contains(&"203.0.113.77"));
    }
```

`badge.rs` 测试模块:

```rust
    #[test]
    fn a_device_with_one_plain_route_is_not_routed_f411() {
        let mut rec = /* 本模块既有构造:自己配了跳板的会话 */;
        rec.routes.push(mullion_store::Route {
            label: None,
            host: "h2".into(),
            port: 22,
            network: Default::default(),
        });
        let mut c = AppearanceCache::default();
        c.rebuild(&[rec.clone()], &[]);
        assert!(!c.is_routed(rec.id));
    }
```

app.rs:

```rust
    /// F411:文件标签的主机指纹按**实际连上的那条线路**查 known_hosts。查库里
    /// 第 1 条的话,经第 2 条线路连上的文件标签显示的是另一条记录的指纹。
    #[test]
    fn files_tab_fingerprint_uses_the_address_it_connected_to_f411() {
        let body = body_of(prod_src(), "fn host_fingerprint_for(");
        assert!(body.contains("f.connected_to"), "{body}");
        assert!(!body.contains("connection.host"), "{body}");
    }
```

- [ ] **Step 2: 跑确认失败**(app 与 store 各跑一次)。

- [ ] **Step 3: 实现**
- `list.rs` `matches`:`fields.extend(rec.routes.iter().map(|r| r.host.as_str()));`(放在 tags 之前或之后均可,高亮按字段逐个算)。
- `rehost.rs` `matches`:末尾 `|| rec.routes.iter().any(|r| r.host.to_lowercase().contains(&n))`。
- `project_view.rs` `visible_fields`:`out.push(s.connection.host.as_str());` 之后加 `out.extend(s.routes.iter().map(|r| r.host.as_str()));`。
- `badge.rs`:`if proxied || !cfg.jump.is_empty() {` 改为 `if mullion_store::route::is_routed(rec, group) {`(`proxied` 变量若因此无用,删掉它;`cfg` 仍用于外观)。既有 `routed_follows_the_resolved_jump_and_proxy_including_group_inheritance` 须仍绿。
- `FilesTab` 加字段 `connected_to: (String, u16),`(文档:「F411:实际连上的 host:port,`host_fingerprint_for` 用」);构造处(:12195)填 `connected_to: cfg.as_ref().map_or_else(|| (String::new(), 0), |c| (c.host.clone(), c.port)),`(`cfg` 即 Task 6 改成取自 `via` 的那份)。
- `host_fingerprint_for` 的 `TabContent::Files(f) => f.connected_to.clone(),`(删掉原来查库那几行与注释里「建它时那条会话记录就是它连的那台」的说法,改为「取连上时记下的地址:多线路设备连的未必是第 1 条」)。
- `dedupe.rs` 的 `looks_same`/重复查找、`project_manager::host_key_of` 只补文档句。

- [ ] **Step 4: 跑**:`cargo test --workspace` 全过 + clippy + `cargo test -p mullion-app --test glyph_whitelist`(新文案「经」「「」」「连不上,改走」均在 GBK 内)。

- [ ] **Step 5: 提交**

```bash
git add crates/mullion-app/src crates/mullion-store/src/project_view.rs
git commit -m "feat(app): 搜索收全部线路地址、文件标签指纹按实连地址、经路由判据看全部线路 (F411)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 12: ffi —— 手机端读懂多线路并按线路选路

**Files:**
- Modify: `crates/mullion-ffi/src/runtime.rs`(进程级账本)
- Modify: `crates/mullion-ffi/src/dial.rs`(`dial_config` → `dial_routes`;`is_routed`)
- Modify: `crates/mullion-ffi/src/projects.rs:100-182`
- Modify: `crates/mullion-ffi/tests/common/demo_pack.rs`、`tests/open_project.rs`

- [ ] **Step 1: 写失败测试**

`demo_pack.rs` 加:

```rust
/// F411:一台设备、多条线路依次指向 `addrs`(其余同 [`open_pack`])。
pub fn open_pack_one_device(addrs: &[(String, u16)]) -> String {
    let mut f = sessions_file();
    let mut s = f.session[0].clone();
    s.id = SessionId(1);
    s.identity.name = "节点1".into();
    s.auth = Auth::inline("testuser", AuthKind::Password);
    let routes = addrs
        .iter()
        .map(|(host, port)| mullion_store::Route {
            label: None,
            host: host.clone(),
            port: *port,
            network: NetworkPrefs::default(),
        })
        .collect();
    s.set_routes(routes).unwrap();
    f.session = vec![s];
    f.credential.clear();
    f.project[0].nodes = vec![SessionId(1)];
    f.project[0].preferred = None;
    let secrets: BTreeMap<String, SecretEntry> = [(
        "1".to_string(),
        SecretEntry { password: Some("test-password".into()), ..Default::default() },
    )]
    .into_iter()
    .collect();
    let plain = toml::to_string_pretty(&secrets).unwrap();
    let blob = mullion_store::seal_secrets(plain.as_bytes(), DEMO_PASSWORD).unwrap();
    pack_text(
        vec![
            ("sessions.toml", toml::to_string_pretty(&f).unwrap().into_bytes()),
            ("known_hosts.toml", Vec::new()),
        ],
        &blob,
    )
}
```

`open_project.rs`:把 `fixture(dead_first: bool)` 扩成 `fixture_with(dead_first: bool, one_device: bool)`(原 `fixture(x)` = `fixture_with(x, false)`),`one_device` 时用 `open_pack_one_device`;加:

```rust
/// F411:手机端读懂 schema 16 的多线路设备,第 1 条线路首跳不通时走第 2 条。
#[test]
fn a_dead_first_route_falls_over_to_the_next_route_of_the_same_device() {
    let fx = fixture_with(true, true);
    let (t, node, rx) = open_trusting(&fx);
    assert_eq!(node, "节点1", "同一台设备,不是换节点");
    assert!(wait_until(&rx, || sent(&fx).contains("tmux has-session")));
    t.disconnect();
}
```

`dial.rs` 单测(若该文件无测试模块则新建 `#[cfg(test)] mod tests`,用 `tests/common/demo_pack.rs` 不可达——直接用 `mullion_store` 构造内存 vault 的既有写法;若构造成本过高,本条并入上面的集成测试,不单写)。

- [ ] **Step 2: 跑确认失败**:`cargo test -p mullion-ffi --test open_project > /tmp/t.log 2>&1; grep -nE "test result|FAILED|panicked" /tmp/t.log` → 新用例失败(当前只拨第 1 条线路,连拒绝)。

- [ ] **Step 3: 实现**

`runtime.rs`:

```rust
/// F411:进程级首跳账本(D6 降级 + 两级共用探测),与桌面同一份逻辑。
pub(crate) fn ledger() -> &'static mullion_ssh::route_pick::Ledger {
    static L: std::sync::OnceLock<mullion_ssh::route_pick::Ledger> = std::sync::OnceLock::new();
    L.get_or_init(Default::default)
}
```

`dial.rs`:`dial_config` 改名并改造为 `dial_routes`,返回每条线路一份 cfg:

```rust
/// 节点 `id` 每条线路的完整拨号参数,按用户顺序。整台不可拨(不在、SFTP、身份
/// 解析失败)才整体 `Err`;某条线路的跳板/代理坏了只坏那一条。
pub(crate) fn dial_routes(
    vault: &Vault,
    id: SessionId,
    cols: u16,
    rows: u16,
) -> Result<Vec<RouteCand<SshConfig>>, String> {
    let rec = vault
        .get(id)
        .ok_or_else(|| format!("节点 {} 不在本机数据里,请重新导入", id.0))?;
    let name = &rec.identity.name;
    if rec.connection.protocol == Protocol::Sftp {
        return Err(format!("「{name}」是 SFTP 节点,不能开终端"));
    }
    let auth = vault
        .resolve_auth(rec)
        .map_err(|e| format!("「{name}」的认证解析失败:{e}"))?;
    let method = auth_method(&auth).map_err(|why| format!("「{name}」{why}"))?;
    let paths = vault
        .route_paths(id)
        .map_err(|e| format!("「{name}」的网络配置解析失败:{e}"))?;
    // 代理口令只存目标会话级(桌面设计 D4/D9)。
    let proxy_pw = vault.secret(id).and_then(|s| s.proxy_password.clone());
    Ok(paths
        .into_iter()
        .map(|p| {
            let plan = (|| {
                let chain = p
                    .jumps
                    .map_err(|e| format!("「{name}」的跳板链解析失败:{e}"))?;
                let mut hops = Vec::new();
                // 代理排在最前:先出本机网络,才谈得上连跳板。
                match &p.proxy {
                    None | Some(ProxyChoice::Direct) => {}
                    Some(ProxyChoice::Socks5(ep)) => hops.push(Hop::Socks5 {
                        host: ep.host.clone(),
                        port: ep.port,
                        auth: pair(ep.user.as_deref(), proxy_pw.clone()),
                    }),
                    Some(ProxyChoice::HttpConnect(ep)) => hops.push(Hop::HttpConnect {
                        host: ep.host.clone(),
                        port: ep.port,
                        auth: pair(ep.user.as_deref(), proxy_pw.clone()),
                    }),
                }
                for j in &chain {
                    hops.push(jump_hop(vault, j)?);
                }
                Ok(SshConfig {
                    host: p.host.clone(),
                    port: p.port,
                    user: auth.user.clone(),
                    auth: method.clone(),
                    cols,
                    rows,
                    // F211/T2':必须与 sync 登记里按 TERM 匹配的那个名字同源。
                    term: mullion_store::automation::SYNC_TERM.to_string(),
                    hops,
                })
            })();
            let key = plan.as_ref().map_or_else(
                |_: &String| String::new(),
                |c: &SshConfig| first_hop_key(&c.hops, &c.host, c.port),
            );
            RouteCand { label: p.label, key, plan }
        })
        .collect())
}
```

(`AuthMethod` 需 `Clone`;它在 ssh 里若未 derive `Clone`,改为在闭包里每次调用 `auth_method(&auth)` 重建。`use mullion_ssh::route_pick::{first_hop_key, RouteCand};`。`resolve_for`/`expand_jump_chain` 的旧调用随之删除。)

`is_routed`:

```rust
pub(crate) fn is_routed(vault: &Vault, id: SessionId) -> bool {
    let Some(rec) = vault.get(id) else { return true };
    let group = rec
        .identity
        .group_id
        .and_then(|g| vault.groups().iter().find(|x| x.id == g));
    mullion_store::route::is_routed(rec, group)
}
```

`projects.rs` `open_project` 的循环体(:127-176)替换为:

```rust
    let rt = runtime();
    let ledger = crate::runtime::ledger();
    let probe = |c: SshConfig| mullion_ssh::route_pick::probe_cfg(c, PROBE_BUDGET);
    let mut tried = Vec::new();
    for (i, id) in order.iter().enumerate() {
        let last = i + 1 == order.len();
        let node = vault
            .get(*id)
            .map_or_else(|| format!("节点 {}", id.0), |r| r.identity.name.clone());
        let routes = match crate::dial::dial_routes(&vault, *id, cols, rows) {
            Ok(r) => r,
            Err(why) => {
                tried.push(why);
                continue;
            }
        };
        // F304:项目层先问「这台有没有一条线路够得着」;最后一个节点不问 —— 没有退路了。
        if !last {
            if let Err(e) = rt.block_on(mullion_ssh::route_pick::reach_any(routes.clone(), ledger, probe)) {
                tried.push(format!("「{node}」{e}"));
                continue;
            }
        }
        // 设备层选路(30 秒内复用上面的探测),够得着之后的失败就地报错,不换(桌面同口径)。
        let policy = Arc::new(PhonePolicy::load(Path::new(&vault_dir)));
        let connected = rt.block_on(mullion_ssh::route_pick::connect_via(
            routes,
            ledger,
            probe,
            |cfg: SshConfig| {
                let policy = policy.clone();
                async move {
                    connect(&cfg, policy, Arc::new(|| {}))
                        .await
                        .map(|(s, rx)| (cfg, s, rx))
                }
            },
        ));
        let (cfg, session, rx) = match connected {
            Ok((_, v)) => v,
            Err(e) => {
                if let Some(key) = policy.take_pending() {
                    return Ok(OpenOutcome::UnknownHostKey { key });
                }
                return Err(FfiError::Connect(format!("「{node}」{e}")));
            }
        };
        // ...(其后 resolve_for / overlay_project / build_plan / Terminal::start 原样,
        //     `Terminal::start(session, rx, &cfg, listener, plan)` 用选中的 cfg)
```

删掉 `use mullion_ssh::dial::probe_first_hop;`。`connect` 的错误类型若不是 `Display`,按它实际类型在闭包里 `.map_err(|e| e.to_string())`。

- [ ] **Step 4: 跑**:`cargo test -p mullion-ffi > /tmp/t.log 2>&1; grep -nE "test result|FAILED|panicked" /tmp/t.log` 全过(含 `dependency_direction` 三条守护:ffi 只多用了 ssh,方向不变);然后 `cargo test --workspace` + clippy。

- [ ] **Step 5: 提交**

```bash
git add crates/mullion-ffi
git commit -m "feat(ffi): 手机端按线路选路,读懂 schema 16 多线路设备 (F411)" -m "守护:a_dead_first_route_falls_over_to_the_next_route_of_the_same_device;dependency_direction 全绿。" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 13: Android 绿 + 先发手机版

**Files:**
- Modify: `android/app/build.gradle.kts:18-19`

- [ ] **Step 1**:`versionCode = 2` → `3`,`versionName = "0.1.0"` → `"0.1.1"`。

- [ ] **Step 2: Android 绿**(工具链与网络坑见 `docs/android-build.md`)

```bash
android/scripts/emulator.sh start
ANDROID_SERIAL=<模拟器序列号> android/scripts/e2e.sh > /tmp/e2e.log 2>&1; tail -30 /tmp/e2e.log
```

Expected:插桩用例全过(计数以 `am instrument` 实际输出为准,见记忆「am instrument 计数」)。

- [ ] **Step 3: 装到 P50**(已授权,见记忆 `p50-install-test-authorized`):

```bash
cd android && ANDROID_SERIAL=FPP0222808000873 ./gradlew installDebug
```

报告安装结果;**真机打开一个项目的人工验收**列进最终报告(无头验不了)。

- [ ] **Step 4: 提交**

```bash
git add android/app/build.gradle.kts
git commit -m "chore(android): 版本 0.1.1(读懂 schema 16 多线路设备) (F411)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

---

### Task 14: 收尾 —— 全绿、文档、桌面发版

- [ ] **Step 1: 「绿」**

```bash
cargo test --workspace > /tmp/test.log 2>&1; grep -nE "test result|FAILED|panicked" /tmp/test.log
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
cargo check --target x86_64-pc-windows-gnu -p mullion-app
```

全部无失败/无输出。

- [ ] **Step 2: 文档**:`spec.md` 里 F411 条目标注已实现(按该文件既有的状态写法);设计文档 §5「项目层 + 设备层两级选路共用首跳去重缓存」后补一句实现说明「以进程内账本 30 秒备忘实现(`mullion_ssh::route_pick::MEMO_FOR`)」。

```bash
git add spec.md docs/superpowers/specs/2026-12-17-device-routes-design.md
git commit -m "docs: F411 实现说明与 spec 状态 (F411)" -m "Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>"
```

- [ ] **Step 3: 复核**:本片动了主机密钥策略的传递路径(`connect_via` 内调 `establish(&cfg, policy)`)与 F402 授权标识 —— 按全局约定起 review subagent 复核「选路是否可能把 TOFU 确认/主机键不符静默吞掉、F402 键变化是否让授权串到别的机器」。修完再跑 Step 1。

- [ ] **Step 4: 桌面发版**:走 `.claude/skills/release-windows/SKILL.md` 一条龙(升 patch → 绿 → 交叉编译 + objdump → 签名 → Release)。notes 的人工验收清单至少含:
  - 单线路会话连接、打开项目、恢复现场、隧道启动 —— 行为与上一版无差别(无多余提示、无多等 3 秒)。
  - 手改 `sessions.toml` 给一台设备加第 2 条线路(第 1 条填不可达地址):连接时出现「连不上,改走…」提示且连上;5 分钟内再连无 3 秒等待。
  - 同一设备经两条线路分别连上后,F402 标题条按钮状态一致(同一节点)。
