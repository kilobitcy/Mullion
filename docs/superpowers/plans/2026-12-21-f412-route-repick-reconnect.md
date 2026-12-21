# F412 重连重选 + 同机校验 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 断线重连(F128)在连上时冻结的整份线路上重新选路;改走另一条线路时主机指纹须与原连接一致;连接失败作废那条线路的探测备忘。

**Architecture:** ssh 层给选路结果补原下标、账本补 `forget`;app 层新增纯数据 `reconnect::FrozenRoutes`(冻结列表 + 当前下标 + 原连接指纹,可单测)挂到 `HostConn.dial` 取代 `cfg`;`host_key::SameHostPolicy` 包在 `PromptingPolicy` 外,只管目标主机(跳板原样委派),首次连接顺带记下服务器实际出示的指纹;`spawn_reconnect` 改走 `connect_via`。

**Tech Stack:** Rust、tokio、russh(经 `mullion_ssh`)、winit 事件循环。

**Spec:** `docs/superpowers/specs/2026-12-21-f412-route-repick-reconnect-design.md`

**与 spec 字面的一处差异(等价):** spec §2 写 `HostConn` 增 `routes/current/host_fp` 三字段。`HostConn` 含 `Arc<SshConnection>`,测试里造不出实例,所以三者收进可单测的 `reconnect::FrozenRoutes`,`HostConn` 只持有 `dial: FrozenRoutes`。

**全程纪律**
- 每个任务结束跑:`cargo test --workspace > /tmp/test.log 2>&1; grep -nE "test result|FAILED|panicked" /tmp/test.log` 与 `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`。只跑单 crate 不叫绿。
- 动 `app.rs` 事件循环前后各跑一次 T1/T3/T7:`cargo test -p mullion-term pty_write_is_collected`、`cargo test -p mullion-app redraw_is_frame_capped`、`cargo test -p mullion-app frame::tests`。
- 提交信息中文,摘要带 `(F412)`,结尾 `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`。不要提交 `CLAUDE.md`、`docs/adr-015-remote-host-exec.md`、f394/f401 的 spec/plan(工作区里那几份未跟踪/已修改文件与本片无关)。
- 源码切片守护必须先剥注释(同文件既有 `strip_comments` / `body_of` / `fn_body` 等 helper,按其实际签名使用);每条新守护写「自证会变红」并实际做一次**行为变异**确认会红,再改回。

---

### Task 1: ssh 层 —— `Picked.index` 与 `RouteError::Connect.index`

**Files:**
- Modify: `crates/mullion-ssh/src/route_pick.rs`(`Picked`、`RouteError`、`pick`、`connect_via`、tests)

- [ ] **Step 1: 写失败测试**(加在 `route_pick.rs` 的 `mod tests` 里,沿用现有 `cand` / `prober` / `run` helper —— `prober(&[死键…], &seen)` 让列出的键探测失败)

```rust
    /// F412:`index` 是**原列表**下标。降队尾之后选中的仍报原下标 ——
    /// 重连靠它写回「当前线路」,报成排序后的位置就会把 F230/F402 指到别的线路。
    ///
    /// 自证会变红:把 `pick` 里的 `index: orig` 改成排序后的枚举序号 `i`。
    #[test]
    fn picked_index_is_the_position_in_the_callers_list_even_after_demotion() {
        let seen = RefCell::new(vec![]);
        let l = Ledger::default();
        // a 已在降级期 → 排序后是 [b, a];b 探通被选中。
        l.note_at("a", &Err("超时".into()), Instant::now());
        let p = run(pick(
            vec![cand("直连", "a"), cand("经「J」", "b"), cand("经代理", "c")],
            &l,
            prober(&[], &seen),
        ))
        .unwrap();
        assert_eq!(p.plan, "b");
        assert_eq!(p.index, 1, "原列表里 b 是第 1 条(0 起)");
    }

    #[test]
    fn a_failed_connect_reports_which_route_it_was() {
        let r = run(connect_via(
            vec![cand("直连", "a"), cand("经「J」", "b")],
            &Ledger::default(),
            |_p: String| async { Ok(()) },
            |_p: String| async { Err::<(), String>("认证失败".into()) },
        ));
        match r {
            Err(RouteError::Connect { index, label, .. }) => {
                assert_eq!(index, 0);
                assert_eq!(label, "直连");
            }
            _ => panic!("应为 Connect 错误"),
        }
    }
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p mullion-ssh route_pick`
Expected: 编译失败,`no field index`。

- [ ] **Step 3: 实现**

`Picked` 增字段:

```rust
pub struct Picked<P> {
    pub plan: P,
    pub label: String,
    /// 选中的是调用方传入列表的第几条(0 起,**排序前**的位置)。
    pub index: usize,
    /// 被跳过的线路,每条「线路名(原因)」。单线路设备恒空。
    pub skipped: Vec<String>,
}
```

`RouteError::Connect` 增 `index: usize`(放在 `label` 之后,文档「同 `Picked::index`」)。Display 不变(两个 arm 已用 `..` 或具名字段,确认编译即可)。

`pick` 改为先带上原下标再排序:

```rust
    let multi = cands.len() > 1;
    let cands: Vec<(usize, RouteCand<P>)> = cands.into_iter().enumerate().collect();
    let cands = ledger.order_at(cands, |(_, c)| c.key.as_str(), Instant::now());
    let last_ok = cands.iter().rposition(|(_, c)| c.plan.is_ok());
    let mut skipped = Vec::new();
    for (i, (orig, c)) in cands.into_iter().enumerate() {
        // ……循环体原样,仅返回处:
        return Ok(Picked {
            plan,
            label: c.label,
            index: orig,
            skipped,
        });
    }
```

`connect_via` 的 `Err` 分支补 `index: picked.index`。修好 tests 里直接构造 `RouteError::Connect { .. }` 字面量的两处(约 567、573 行),补 `index: 0`。

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p mullion-ssh route_pick`
Expected: 全过。再全量编译确认 ffi/app 不受影响:`cargo build --workspace`。

- [ ] **Step 5: 行为变异自证**:把 `index: orig` 临时改成 `index: i`,第一条新测试须红;改回。

- [ ] **Step 6: 提交**

```bash
git add crates/mullion-ssh/src/route_pick.rs
git commit -m "feat(ssh): 选路结果带原列表下标 (F412)"
```

---

### Task 2: ssh 层 —— `Ledger::forget`

**Files:**
- Modify: `crates/mullion-ssh/src/route_pick.rs`

- [ ] **Step 1: 写失败测试**

```rust
    /// F412 E3:连接失败只作废「探通」备忘,下一轮重探;**不**降队尾
    /// (TCP 之后的失败不代表首跳不通)。
    ///
    /// 自证会变红:让 `forget` 同时写 `fails`(降队尾)。
    #[test]
    fn forgetting_drops_the_ok_memo_but_does_not_demote() {
        let l = Ledger::default();
        let t0 = Instant::now();
        l.note_at("a", &Ok(()), t0);
        assert_eq!(l.memo_at("a", t0), Some(Ok(())));
        l.forget("a");
        assert_eq!(l.memo_at("a", t0), None, "备忘作废,下一轮重探");
        assert!(!l.demoted_at("a", t0), "不降队尾");
    }

    #[test]
    fn forgetting_keeps_an_existing_demotion() {
        let l = Ledger::default();
        let t0 = Instant::now();
        l.note_at("a", &Err("超时".into()), t0);
        l.forget("a");
        assert!(l.demoted_at("a", t0), "已有的降级不因 forget 解除");
    }
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p mullion-ssh forgetting`
Expected: 编译失败,`no method named forget`。

- [ ] **Step 3: 实现**(加在 `impl Ledger` 里 `memo_at` 之后)

```rust
    /// F412 E3:连接在 TCP 之后失败时作废这条首跳的「探通」备忘,下一次选路重探。
    /// 只删 `oks`:**不降队尾**(降队尾只认探测失败,D6),也不解除已有的降级。
    pub fn forget(&self, key: &str) {
        if key.is_empty() {
            return;
        }
        self.inner().oks.remove(key);
    }
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p mullion-ssh route_pick`
Expected: 全过。

- [ ] **Step 5: 提交**

```bash
git add crates/mullion-ssh/src/route_pick.rs
git commit -m "feat(ssh): 账本 forget 作废探通备忘,不降队尾 (F412)"
```

---

### Task 3: app 层纯数据 —— `reconnect::FrozenRoutes` 与失败分流

**Files:**
- Modify: `crates/mullion-app/src/reconnect.rs`

- [ ] **Step 1: 写失败测试**(加在 `reconnect.rs` 的 `mod tests`)

```rust
    use mullion_ssh::config::SshConfig;
    use mullion_ssh::route_pick::RouteCand;

    fn cfg(host: &str) -> SshConfig {
        SshConfig {
            host: host.into(),
            port: 22,
            user: "u".into(),
            auth: mullion_ssh::config::AuthMethod::Password("x".into()),
            cols: 80,
            rows: 24,
            term: "xterm-256color".into(),
            hops: vec![],
        }
    }
    fn rc(label: &str, host: &str) -> RouteCand<SshConfig> {
        RouteCand {
            label: label.into(),
            key: format!("{host}:22"),
            plan: Ok(cfg(host)),
        }
    }

    /// F412 §3:知道原连接指纹时,重连在整份冻结列表上重选,且每条带着
    /// 冻结列表里的下标(选中后据此写回 `current`)。
    #[test]
    fn with_a_known_fingerprint_every_frozen_route_is_a_redial_candidate() {
        let f = FrozenRoutes::new(vec![rc("直连", "a"), rc("经「J」", "b")], 1, Some("SHA256:X".into()));
        let c = f.redial_cands();
        let idx: Vec<usize> = c.iter().map(|c| c.plan.as_ref().unwrap().0).collect();
        assert_eq!(idx, vec![0, 1]);
        assert_eq!(c[0].key, "a:22", "首跳键原样带过去(账本按它记)");
    }

    /// E2 第三分支:取不到原指纹时只拨 `current` 那条 —— 退化为今天的行为,
    /// 绝不在无法校验同机的情况下换线路。
    ///
    /// 自证会变红:去掉 `host_fp.is_none()` 那个过滤。
    #[test]
    fn without_a_fingerprint_only_the_current_route_is_redialed() {
        let f = FrozenRoutes::new(vec![rc("直连", "a"), rc("经「J」", "b")], 1, None);
        let c = f.redial_cands();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].plan.as_ref().unwrap().0, 1);
    }

    /// 只有改走**别的**线路才要求同机;原线路照旧走原策略(合法换钥仍可经弹框确认)。
    #[test]
    fn same_host_is_only_demanded_when_switching_routes() {
        let f = FrozenRoutes::new(vec![rc("直连", "a"), rc("经「J」", "b")], 1, Some("SHA256:X".into()));
        assert_eq!(f.expect_for(1), None);
        assert_eq!(f.expect_for(0).as_deref(), Some("SHA256:X"));
    }

    /// 重连换了线路之后,「当前线路」读点(F230 同机判断、F402 节点键、标题地址)
    /// 跟着变。
    #[test]
    fn landing_on_another_route_moves_the_current_config() {
        let mut f = FrozenRoutes::new(vec![rc("直连", "a"), rc("经「J」", "b")], 0, Some("SHA256:X".into()));
        assert_eq!(f.current_cfg().unwrap().host, "a");
        f.landed(1, Some("SHA256:X".into()));
        assert_eq!(f.current(), 1);
        assert_eq!(f.current_cfg().unwrap().host, "b");
    }

    /// 成功落地但没拿到指纹(理论上不会)时保留旧指纹,不把同机校验悄悄关掉。
    #[test]
    fn landing_without_a_fingerprint_keeps_the_old_one() {
        let mut f = FrozenRoutes::new(vec![rc("直连", "a")], 0, Some("SHA256:X".into()));
        f.landed(0, None);
        assert_eq!(f.host_fp(), Some("SHA256:X"));
    }

    /// 单线路设备:冻结列表一条,重连候选一条 —— 零探测,与 F411 前一致。
    #[test]
    fn a_single_route_redials_exactly_that_route() {
        let f = FrozenRoutes::new(vec![rc("", "a")], 0, Some("SHA256:X".into()));
        assert_eq!(f.redial_cands().len(), 1);
    }

    /// E2:换线路落到另一台机器 = 本轮立即停,不继续退避(理由同 `is_fatal`
    /// 对 `HostKeyChanged`)。非致命照旧按退避表。
    ///
    /// 自证会变红:让 `next_attempt` 忽略 `fatal`。
    #[test]
    fn another_machine_stops_the_round_but_ordinary_failures_back_off() {
        assert_eq!(next_attempt(1, true), None);
        assert_eq!(next_attempt(1, false), Some(2));
        assert_eq!(
            next_attempt(mullion_ssh::tunnel::MAX_ATTEMPTS, false),
            None,
            "到顶照旧放弃"
        );
    }
```

(`SshConfig` 无 `Default`;若字段与上面不符,以 `crates/mullion-ssh/src/config.rs` 的 `pub struct SshConfig` 为准补齐。)

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p mullion-app reconnect::tests`
Expected: 编译失败,`FrozenRoutes` / `next_attempt` 未定义。

- [ ] **Step 3: 实现**(加在 `reconnect.rs`,`status_after_failure` 之后)

```rust
use mullion_ssh::config::SshConfig;
use mullion_ssh::route_pick::RouteCand;

/// F412:一条连接连上那一刻冻结的拨号材料。重连**只**读它,绝不回头查库
/// (断线期间会话可能被改或删,见 `App::spawn_reconnect` 的文档)。
///
/// 单独成型是为了可测:`HostConn` 里有 `Arc<SshConnection>`,测试造不出来。
/// 不派生 `Debug`:`SshConfig` 里有凭据。
#[derive(Clone)]
pub struct FrozenRoutes {
    /// 拨号那一刻的整份候选(用户顺序;快速连接 / CLI 直连为单条)。
    routes: Vec<RouteCand<SshConfig>>,
    /// 实际连上的是第几条。重连换线路后更新。
    current: usize,
    /// 原连接上服务器出示的主机指纹(`SHA256:…`);换线路重连的同机判据(E2)。
    host_fp: Option<String>,
}

impl FrozenRoutes {
    pub fn new(routes: Vec<RouteCand<SshConfig>>, current: usize, host_fp: Option<String>) -> Self {
        Self {
            routes,
            current,
            host_fp,
        }
    }

    pub fn current(&self) -> usize {
        self.current
    }

    pub fn host_fp(&self) -> Option<&str> {
        self.host_fp.as_deref()
    }

    /// 当前实际连着的那条线路的拨号参数。**所有「这条连接连的是哪」的读点都走这里**,
    /// 不得读 `routes[0]` 冒充(多线路下第 1 条未必是连上的那条)。
    pub fn current_cfg(&self) -> Option<&SshConfig> {
        self.routes.get(self.current)?.plan.as_ref().ok()
    }

    /// 重连候选,`plan` 带上冻结列表下标。知道原指纹 → 整份(上位 D3);
    /// 不知道 → 只有 `current`(无法校验同机就不换线路,E2)。
    pub fn redial_cands(&self) -> Vec<RouteCand<(usize, SshConfig)>> {
        self.routes
            .iter()
            .enumerate()
            .filter(|(i, _)| self.host_fp.is_some() || *i == self.current)
            .map(|(i, c)| RouteCand {
                label: c.label.clone(),
                key: c.key.clone(),
                plan: c.plan.clone().map(|p| (i, p)),
            })
            .collect()
    }

    /// 拨第 `i` 条时要求的同机指纹:原线路 `None`(照旧走原策略),别的线路 = 原指纹。
    pub fn expect_for(&self, i: usize) -> Option<String> {
        if i == self.current {
            None
        } else {
            self.host_fp.clone()
        }
    }

    /// 重连成功落在第 `i` 条。新指纹缺失时保留旧的。
    pub fn landed(&mut self, i: usize, host_fp: Option<String>) {
        self.current = i;
        if host_fp.is_some() {
            self.host_fp = host_fp;
        }
    }
}

/// 第 `attempt` 次重拨失败后的下一次序号;`None` = 本轮放弃(落 `Disconnected`)。
/// `fatal` = 换线路落到了另一台机器(E2),立即停。
pub fn next_attempt(attempt: u32, fatal: bool) -> Option<u32> {
    if fatal {
        return None;
    }
    let next = attempt + 1;
    delay_for(next).map(|_| next)
}
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p mullion-app reconnect::tests`
Expected: 全过(新函数暂未被生产代码调用,clippy 的 dead_code 若报,在 Task 5/6 接线后自然消失;本任务提交前用 `cargo clippy --workspace --all-targets -- -D warnings` 确认 —— 若因未使用而红,本任务与 Task 5 合并提交)。

- [ ] **Step 5: 行为变异自证**:去掉 `redial_cands` 里的 `filter`,`without_a_fingerprint…` 须红;改回。

- [ ] **Step 6: 提交**

```bash
git add crates/mullion-app/src/reconnect.rs
git commit -m "feat(app): 冻结线路 FrozenRoutes 与重连失败分流判据 (F412)"
```

---

### Task 4: app 层 —— `host_key::SameHostPolicy`

**Files:**
- Modify: `crates/mullion-app/src/host_key.rs`

- [ ] **Step 1: 写失败测试**(加在 `host_key.rs` 的 `mod tests`)

```rust
    use std::sync::Arc;
    use mullion_ssh::known_hosts::{Fingerprint, HostKeyDecision, HostKeyFuture, HostKeyPolicy};

    /// 记录被问过哪些 host、一律放行的假内层策略。
    struct Spy(std::sync::Mutex<Vec<String>>);
    impl HostKeyPolicy for Spy {
        fn decide<'a>(&'a self, host_id: &'a str, _a: &'a str, _f: &'a Fingerprint) -> HostKeyFuture<'a> {
            self.0.lock().unwrap().push(host_id.to_owned());
            Box::pin(std::future::ready(HostKeyDecision::Accept))
        }
    }

    fn block<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(f)
    }

    #[test]
    fn same_host_verdict_table() {
        use SameHost::*;
        assert_eq!(same_host_verdict(None, "X", None), Delegate, "原线路走原策略");
        assert_eq!(same_host_verdict(Some("X"), "Y", None), Reject, "换线路换了机器");
        assert_eq!(same_host_verdict(Some("X"), "X", None), AcceptAndRecord, "同机、该端点没记过 → 不弹框、记下");
        assert_eq!(same_host_verdict(Some("X"), "X", Some("X")), Accept);
        assert_eq!(
            same_host_verdict(Some("X"), "X", Some("Z")),
            Delegate,
            "该端点记着别的指纹 —— 交给原策略按『变更』处理,不替用户覆盖"
        );
    }

    /// 跳板不归同机校验管(它不是那台设备),原样委派。
    ///
    /// 自证会变红:删掉 `host_id != self.target` 的早退。
    #[test]
    fn jump_hosts_are_delegated_untouched() {
        let spy = Arc::new(Spy(Default::default()));
        let known = Arc::new(Mutex::new(KnownHostsFile::default()));
        let p = SameHostPolicy::new(spy.clone(), known, "target", 22, Some("SHA256:AAAA".into()));
        let other = Fingerprint(vec![9; 32]);
        let d = block(p.decide("jump", "ssh-ed25519", &other));
        assert!(matches!(d, HostKeyDecision::Accept));
        assert_eq!(*spy.0.lock().unwrap(), vec!["jump".to_string()]);
    }

    /// E2:换线路后目标主机指纹不同 → 拒绝,且不打扰内层(不弹框)。
    #[test]
    fn switching_routes_onto_another_machine_is_rejected_without_prompting() {
        let spy = Arc::new(Spy(Default::default()));
        let known = Arc::new(Mutex::new(KnownHostsFile::default()));
        let orig = Fingerprint(vec![1; 32]);
        let p = SameHostPolicy::new(spy.clone(), known, "target", 22, Some(orig.to_ssh_string()));
        let d = block(p.decide("target", "ssh-ed25519", &Fingerprint(vec![2; 32])));
        assert!(matches!(d, HostKeyDecision::Reject(_)));
        assert!(spy.0.lock().unwrap().is_empty());
    }

    /// E2:同机且该端点没记过 → 放行、写进 known_hosts、不弹框;并记下所见指纹。
    #[test]
    fn same_machine_on_an_unrecorded_route_is_accepted_and_recorded() {
        let spy = Arc::new(Spy(Default::default()));
        let known = Arc::new(Mutex::new(KnownHostsFile::default()));
        let fp = Fingerprint(vec![1; 32]);
        let p = SameHostPolicy::new(spy.clone(), known.clone(), "target", 22, Some(fp.to_ssh_string()));
        let seen = p.seen();
        let d = block(p.decide("target", "ssh-ed25519", &fp));
        assert!(matches!(d, HostKeyDecision::Accept));
        assert!(spy.0.lock().unwrap().is_empty(), "不弹框");
        assert_eq!(known.lock().unwrap().get("target").unwrap().fingerprint, fp.to_ssh_string());
        assert_eq!(seen.lock().unwrap().as_deref(), Some(fp.to_ssh_string().as_str()));
    }

    /// 首次连接(`expect = None`):委派给原策略,放行后记下服务器出示的指纹 ——
    /// 这就是之后换线路重连的同机判据来源。
    ///
    /// 自证会变红:在 `Delegate` 分支里不写 `seen`。
    #[test]
    fn the_first_connection_records_the_fingerprint_it_accepted() {
        let spy = Arc::new(Spy(Default::default()));
        let known = Arc::new(Mutex::new(KnownHostsFile::default()));
        let fp = Fingerprint(vec![3; 32]);
        let p = SameHostPolicy::new(spy.clone(), known, "target", 22, None);
        let seen = p.seen();
        let d = block(p.decide("target", "ssh-ed25519", &fp));
        assert!(matches!(d, HostKeyDecision::Accept));
        assert_eq!(*spy.0.lock().unwrap(), vec!["target".to_string()]);
        assert_eq!(seen.lock().unwrap().as_deref(), Some(fp.to_ssh_string().as_str()));
    }
```

(若 `Fingerprint::to_ssh_string` 对 32 字节任意内容的输出与 `parse_ssh` 往返有问题,测试里只比较字符串,不调 `parse_ssh`。`KnownHostsFile::default()` 是纯内存表,`save()` 为 no-op。)

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p mullion-app host_key::tests`
Expected: 编译失败,`SameHostPolicy` / `same_host_verdict` 未定义。

- [ ] **Step 3: 实现**(加在 `host_key.rs`,`TrustedOnlyPolicy` 之后;顶部 `use mullion_store::known_hosts::{HostKeyEntry, KnownHostsFile};`)

```rust
/// F412 E2 的纯判据。`expect` = 原连接指纹(只在改走别的线路时给),
/// `got` = 这次服务器出示的,`known` = 该端点在 known_hosts 里的记录。
#[derive(Debug, PartialEq, Eq)]
pub enum SameHost {
    /// 交给内层策略(原线路;或端点记着别的指纹,按「变更」走原流程)。
    Delegate,
    /// 同机且端点已记同一指纹。
    Accept,
    /// 同机、端点没记过:放行并按同机写入 known_hosts,不弹 TOFU 框。
    AcceptAndRecord,
    /// 换线路落到了另一台机器。
    Reject,
}

pub fn same_host_verdict(expect: Option<&str>, got: &str, known: Option<&str>) -> SameHost {
    let Some(e) = expect else {
        return SameHost::Delegate;
    };
    if e != got {
        return SameHost::Reject;
    }
    match known {
        None => SameHost::AcceptAndRecord,
        Some(k) if k == got => SameHost::Accept,
        Some(_) => SameHost::Delegate,
    }
}

/// F412:包在拨号策略外的同机校验层。**只管目标主机**(`host_id == target`),
/// 跳板原样委派。顺带把目标主机上被放行的指纹记进 `seen` —— 首次连接靠它
/// 拿到之后换线路重连的同机判据。
pub struct SameHostPolicy {
    inner: Arc<dyn HostKeyPolicy>,
    known: Arc<Mutex<KnownHostsFile>>,
    target: String,
    expect: Option<String>,
    seen: Arc<Mutex<Option<String>>>,
}

impl SameHostPolicy {
    pub fn new(
        inner: Arc<dyn HostKeyPolicy>,
        known: Arc<Mutex<KnownHostsFile>>,
        host: &str,
        port: u16,
        expect: Option<String>,
    ) -> Self {
        Self {
            inner,
            known,
            target: mullion_ssh::known_hosts::host_key_id(host, port),
            expect,
            seen: Arc::new(Mutex::new(None)),
        }
    }

    /// 目标主机上被放行的指纹(握手结束后读)。
    pub fn seen(&self) -> Arc<Mutex<Option<String>>> {
        self.seen.clone()
    }
}

impl HostKeyPolicy for SameHostPolicy {
    fn decide<'a>(
        &'a self,
        host_id: &'a str,
        algo: &'a str,
        fp: &'a Fingerprint,
    ) -> HostKeyFuture<'a> {
        if host_id != self.target {
            return self.inner.decide(host_id, algo, fp);
        }
        let got = fp.to_ssh_string();
        // 锁只在读表那一瞬持有,不跨 await(同 `PromptingPolicy`)。
        let known_fp = {
            let k = self.known.lock().unwrap_or_else(|e| e.into_inner());
            k.get(host_id).map(|e| e.fingerprint.clone())
        };
        let note = |s: &Arc<Mutex<Option<String>>>, v: String| {
            *s.lock().unwrap_or_else(|e| e.into_inner()) = Some(v);
        };
        match same_host_verdict(self.expect.as_deref(), &got, known_fp.as_deref()) {
            SameHost::Reject => Box::pin(std::future::ready(HostKeyDecision::Reject(
                HostKeyOutcome::Changed {
                    host: host_id.to_owned(),
                    expected: self
                        .expect
                        .as_deref()
                        .and_then(Fingerprint::parse_ssh)
                        .unwrap_or_else(|| Fingerprint(Vec::new())),
                    got: fp.clone(),
                },
            ))),
            SameHost::AcceptAndRecord => {
                {
                    let mut k = self.known.lock().unwrap_or_else(|e| e.into_inner());
                    k.record(
                        host_id,
                        HostKeyEntry {
                            algo: algo.to_owned(),
                            fingerprint: got.clone(),
                        },
                    );
                    if let Err(e) = k.save() {
                        log::warn!(target: "mullion", "同机线路写 known_hosts 失败: {e}");
                    }
                }
                note(&self.seen, got);
                Box::pin(std::future::ready(HostKeyDecision::Accept))
            }
            SameHost::Accept => {
                note(&self.seen, got);
                Box::pin(std::future::ready(HostKeyDecision::Accept))
            }
            SameHost::Delegate => {
                let seen = self.seen.clone();
                let fut = self.inner.decide(host_id, algo, fp);
                Box::pin(async move {
                    let d = fut.await;
                    if matches!(d, HostKeyDecision::Accept) {
                        *seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(got);
                    }
                    d
                })
            }
        }
    }
}
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p mullion-app host_key::tests`
Expected: 全过。

- [ ] **Step 5: 行为变异自证**:删掉 `host_id != self.target` 早退,`jump_hosts_are_delegated_untouched` 须红;`Delegate` 分支不写 `seen`,`the_first_connection_records…` 须红。各改回。

- [ ] **Step 6: 提交**(若 clippy 因未使用报 dead_code,与 Task 5 合并提交)

```bash
git add crates/mullion-app/src/host_key.rs
git commit -m "feat(app): 换线路同机校验策略 SameHostPolicy (F412)"
```

---

### Task 5: 两个生产点冻结整份线路 + 记下原指纹;读点改走 `current_cfg`

**Files:**
- Modify: `crates/mullion-app/src/shell/workspace/mod.rs`(`HostConn`、两条结构守护)
- Modify: `crates/mullion-app/src/app.rs`(`Via`、`spawn_connect`、`accept_connect_ok`、`spawn_rehost_on`、`on_pane_rehosted`、`host_fingerprint_for`、`host_node_key`、守护)

- [ ] **Step 1: 先跑 T1/T3/T7 留底**(见「全程纪律」)。

- [ ] **Step 2: 改 `HostConn`**:删 `pub cfg: Option<mullion_ssh::config::SshConfig>` 及其文档,换成:

```rust
    /// F128/F412:拨出这条连接用的材料 —— 连上那一刻冻结的整份线路、实际连上的
    /// 那条、原连接主机指纹。**按连接存,不是按标签存**(理由同旧 `cfg` 字段:
    /// 标签级 `last_cfg` 只记得最初那台机器,换节点后重拨会静默连到另一台)。
    /// 重连只读它,绝不回头查库;「这条连接连的是哪」一律 `dial.current_cfg()`。
    pub dial: crate::reconnect::FrozenRoutes,
```

同步 `workspace/mod.rs` 的 `dial_config_lives_on_the_host_connection` 守护:断言改为 `body.contains("pub dial:")`,失败信息与「自证会变红」改成删掉 `pub dial:` 那行。

- [ ] **Step 3: 改 `Via`**(app.rs 约 56 行):

```rust
pub struct Via {
    pub cfg: SshConfig,
    pub label: String,
    /// 被跳过的线路,每条「线路名(原因)」。单线路恒空。
    pub skipped: Vec<String>,
    /// F412:这次拨号的整份候选(冻结进 `HostConn.dial`)与选中的下标。
    pub routes: Vec<mullion_ssh::route_pick::RouteCand<SshConfig>>,
    pub index: usize,
    /// F412:目标主机上被放行的指纹(`SameHostPolicy::seen`)。
    pub host_fp: Option<String>,
}
```

- [ ] **Step 4: 改 `spawn_connect`**:`connect_via(routes, ..)` 之前 `let frozen = routes.clone();`,并 `let known = self.known_hosts.clone();`;连接闭包里把策略包一层、把所见指纹带出:

```rust
                |cfg| async move {
                    let same = Arc::new(crate::host_key::SameHostPolicy::new(
                        policy, known, &cfg.host, cfg.port, None,
                    ));
                    let seen = same.seen();
                    let handle = Arc::new(
                        mullion_ssh::session::establish(&cfg, same)
                            .await
                            .map_err(|e| e.to_string())?,
                    );
                    let host_fp = seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    if wants_sftp {
                        return Ok((handle, None, host_fp));
                    }
                    let pty = mullion_ssh::session::open_pty(handle.clone(), &cfg, wake)
                        .await
                        .map_err(|e| e.to_string())?;
                    Ok::<_, String>((handle, Some(pty), host_fp))
                },
```

`Ok((picked, (handle, pty, host_fp)))` 构造 `Via { cfg: picked.plan, label: picked.label, skipped: picked.skipped, routes: frozen, index: picked.index, host_fp }`。

- [ ] **Step 5: 改 `accept_connect_ok`** 里 `HostConn` 构造:`cfg: cfg.clone(),` 换成

```rust
            // F412:冻结整份线路 + 实际连上的那条 + 原指纹,重连在其上重选。
            dial: crate::reconnect::FrozenRoutes::new(via.routes, via.index, via.host_fp),
```

(若 `via` 在此之前已被部分 move,先在函数开头取出这三样;`let cfg = Some(via.cfg.clone());` 与 `last_cfg: cfg` 保持不变 —— `last_cfg` 只供分屏开 channel,`open_pty` 只读 `term/cols/rows`,与线路无关,不改。)

- [ ] **Step 6: 改 `spawn_rehost_on` / `on_pane_rehosted`**,与 Step 4/5 同样做法:`spawn_rehost_on` 里 `let frozen = routes.clone(); let known = self.known_hosts.clone();`,闭包包 `SameHostPolicy::new(policy, known, &cfg.host, cfg.port, None)`,返回 `(handle, ssh, rx, host_fp)`,`Via` 补三字段;`on_pane_rehosted` 里 `cfg: Some(via.cfg.clone()),` 换成 `dial: crate::reconnect::FrozenRoutes::new(via.routes, via.index, via.host_fp),`(`addr` 仍用 `via.cfg` 先算好)。

- [ ] **Step 7: 改读点**
  - `host_fingerprint_for`(约 9076 行):`let cfg = t.ws.hosts.get(ix)?.cfg.as_ref()?;` → `let cfg = t.ws.hosts.get(ix)?.dial.current_cfg()?;`
  - `host_node_key`(约 20268 行):`h.cfg.as_ref().map(|c| {` → `h.dial.current_cfg().map(|c| {`,文档里「`cfg` 的 user/host/port」改成「当前线路的 user/host/port」。
  - 再 `grep -n "\.cfg\b" crates/mullion-app/src/**/*.rs`,凡读 `HostConn` 的 `.cfg` 一律改 `dial.current_cfg()`(编译器会逐个指出)。`spawn_reconnect` 暂时改成 `h.dial.current_cfg().cloned()` 保持编译,Task 6 再重写。

- [ ] **Step 8: 新守护**(app.rs tests 模块,靠近 F411 那组 `…_f411` 守护):

```rust
    /// F412:`HostConn` 的每个生产点都冻结**整份**线路(含选中下标与原指纹),
    /// 不是只存选中那条 —— 否则换节点挂上的连接重连时 D3 静默失效。
    ///
    /// 自证会变红:把任一处改成 `FrozenRoutes::new(route_pick::single(..), 0, None)`。
    #[test]
    fn every_host_conn_freezes_all_routes_of_its_dial_f412() {
        let src = strip_comments(prod_src());
        let n = src.matches("workspace::HostConn {").count();
        let frozen = src
            .matches("dial: crate::reconnect::FrozenRoutes::new(via.routes, via.index, via.host_fp)")
            .count();
        assert!(n >= 2);
        assert_eq!(n, frozen, "HostConn 构造 {n} 处,冻结整份线路的 {frozen} 处");
    }

    /// F412:首次连接与换节点都经 `SameHostPolicy` 握手 —— 它记下的指纹是之后
    /// 换线路重连的同机判据;漏包一处,那条连接重连就永远不换线路(`host_fp = None`)。
    ///
    /// 自证会变红:在 `spawn_rehost_on` 里直接把 `policy` 传给 `establish`。
    #[test]
    fn first_connect_and_rehost_record_the_host_fingerprint_f412() {
        for sig in ["fn spawn_connect(", "fn spawn_rehost_on("] {
            let body = strip_comments(&body_of(prod_src(), sig));
            assert!(body.contains("SameHostPolicy::new("), "{sig}");
            assert!(body.contains("establish(&cfg, same)"), "{sig}");
        }
    }
```

(按同文件 `strip_comments` / `body_of` 的实际签名调整参数形态;若二者已返回 `String`/接受 `&str`,照用。)

- [ ] **Step 9: 编译 + 全量测试 + clippy**,修好因 `Via` 新字段、`HostConn.cfg` 删除而断掉的既有测试与守护(只改到与新结构一致,不削弱断言)。跑 T1/T3/T7。

- [ ] **Step 10: 行为变异自证**两条新守护各做一次,确认红后改回。

- [ ] **Step 11: 提交**

```bash
git add crates/mullion-app/src/app.rs crates/mullion-app/src/shell/workspace/mod.rs crates/mullion-app/src/reconnect.rs crates/mullion-app/src/host_key.rs
git commit -m "feat(app): 连接冻结整份线路并记下原主机指纹,读点改走当前线路 (F412)

守护:T1 pty_write_is_collected、T3 redraw_is_frame_capped、T7 frame::tests 改前改后均过。"
```

---

### Task 6: `spawn_reconnect` 在冻结列表上重选 + 同机校验 + 作废备忘

**Files:**
- Modify: `crates/mullion-app/src/app.rs`(`UserEvent::PaneReconnected` / `PaneReconnectErr`、`spawn_reconnect`、`on_pane_reconnected`、`PaneReconnectErr` 处理分支、守护)

- [ ] **Step 1: 先跑 T1/T3/T7 留底。**

- [ ] **Step 2: 事件补字段**

```rust
    PaneReconnected {
        generation: u64,
        host_ix: usize,
        handle: Arc<SshConnection>,
        channels: Vec<(PaneId, SshSession, Receiver<Vec<u8>>)>,
        /// F412:这次落在冻结列表第几条、目标主机放行的指纹。
        index: usize,
        host_fp: Option<String>,
    },
    PaneReconnectErr {
        generation: u64,
        host_ix: usize,
        attempt: u32,
        msg: String,
        /// F412 E2:换线路落到了另一台机器 —— 本轮立即停,不再退避。
        fatal: bool,
    },
```

`user_event` 里两处解构补上新字段并传给 `on_pane_reconnected(generation, host_ix, handle, channels, index, host_fp)`。

- [ ] **Step 3: 重写 `spawn_reconnect` 的取材与任务体**。文档注释里「凭据取 `ws.hosts[host_ix].cfg`」改为「取 `ws.hosts[host_ix].dial`(连上那一刻冻结的整份线路)」,两条纪律原样保留。取材:

```rust
        let Some(frozen) = t.ws.hosts.get(host_ix).map(|h| h.dial.clone()) else {
            log::warn!(target: "mullion", "重连:世代 {generation} host {host_ix} 不存在,放弃");
            return;
        };
```

任务体(`policy` 的构造保持在 spawn 之前,另取 `let known = self.known_hosts.clone(); let ledger = self.route_ledger.clone();`):

```rust
        let task = self._runtime.spawn(async move {
            tokio::time::sleep(delay).await;
            let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                let _ = wake_proxy.send_event(UserEvent::Wake);
            });
            // F412:在冻结列表上重选(上位 D3);不知道原指纹时只有原线路。
            let cands = frozen.redial_cands();
            let keys: Vec<String> = cands.iter().map(|c| c.key.clone()).collect();
            let r = mullion_ssh::route_pick::connect_via(
                cands,
                &ledger,
                |(_, c)| mullion_ssh::route_pick::probe_cfg(c, mullion_ssh::route_pick::PROBE_BUDGET),
                |(i, cfg)| async move {
                    let same = Arc::new(crate::host_key::SameHostPolicy::new(
                        policy,
                        known,
                        &cfg.host,
                        cfg.port,
                        frozen.expect_for(i),
                    ));
                    let seen = same.seen();
                    let switching = frozen.expect_for(i).is_some();
                    let handle = match mullion_ssh::session::establish(&cfg, same).await {
                        Ok(h) => Arc::new(h),
                        Err(e) => {
                            // E2:换线路时的「主机密钥变更」= 落到了另一台机器。
                            let other = switching
                                && matches!(e, mullion_ssh::error::ConnectError::HostKeyChanged { .. });
                            return Err((e.to_string(), other));
                        }
                    };
                    let mut channels = Vec::new();
                    for id in panes {
                        match mullion_ssh::session::open_pty(handle.clone(), &cfg, wake.clone()).await {
                            Ok((ssh, rx)) => channels.push((id, ssh, rx)),
                            Err(e) => return Err((e.to_string(), false)),
                        }
                    }
                    let host_fp = seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    Ok((i, handle, channels, host_fp))
                },
            )
            .await;
            let ev = match r {
                Ok((_, (index, handle, channels, host_fp))) => UserEvent::PaneReconnected {
                    generation,
                    host_ix,
                    handle,
                    channels,
                    index,
                    host_fp,
                },
                Err(mullion_ssh::route_pick::RouteError::Connect {
                    label, index, err: (msg, other), ..
                }) => {
                    // E3:TCP 之后失败,作废这条首跳的探通备忘,下一轮重探(不降队尾)。
                    if let Some(k) = keys.get(index) {
                        ledger.forget(k);
                    }
                    let msg = if other {
                        format!("{label}上的主机与原连接不是同一台机器,已停止重连")
                    } else {
                        msg
                    };
                    UserEvent::PaneReconnectErr { generation, host_ix, attempt, msg, fatal: other }
                }
                Err(mullion_ssh::route_pick::RouteError::NoneUsable(v)) => UserEvent::PaneReconnectErr {
                    generation,
                    host_ix,
                    attempt,
                    msg: mullion_ssh::route_pick::RouteError::<String>::NoneUsable(v).to_string(),
                    fatal: false,
                },
            };
            let _ = proxy.send_event(ev);
        });
```

注意:
- `ConnectError` 的实际路径与 `HostKeyChanged` 变体形态先 `grep -n "HostKeyChanged" crates/mullion-ssh/src/error.rs` 核对再写。
- 单线路时 `label` 为空串,`other` 恒为 `false`(`expect_for(current)` 为 `None`),报错文本与今天一字不差。
- `frozen` 被闭包 move,`cands`/`keys` 须在闭包之前算好(上面已是此序)。
- 闭包是 `FnOnce`;`ledger` 在 `connect_via(.., &ledger, ..)` 借用结束后才用于 `forget`,顺序如上即可。

- [ ] **Step 4: `on_pane_reconnected` 落地**:签名补 `index: usize, host_fp: Option<String>`;在就地替换分支(`h.handle = handle;` 之后)加:

```rust
                // F412:重连可能换了线路 —— 「当前线路」跟着走(F230 同机判断、
                // F402 节点键、标题地址都读它)。
                h.dial.landed(index, host_fp);
                if let Some(c) = h.dial.current_cfg() {
                    h.addr = format!("{}:{}", c.host, c.port);
                }
```

并把上方「`label`/`addr`/`session_id`/`cfg` 原样留着」那段注释改成「`label`/`session_id` 原样留着;`dial` 记下落在哪条线路,`addr` 随之更新」。

- [ ] **Step 5: `PaneReconnectErr` 处理分支**改用 `next_attempt`:

```rust
            UserEvent::PaneReconnectErr {
                generation,
                host_ix,
                attempt,
                msg,
                fatal,
            } => {
                self.reconnecting
                    .retain(|(g, h, _)| !(*g == generation && *h == host_ix));
                log::warn!(
                    target: "mullion",
                    "世代 {generation} host {host_ix} 第 {attempt} 次重连失败: {msg}"
                );
                if let Some(next) = crate::reconnect::next_attempt(attempt, fatal) {
                    self.spawn_reconnect(generation, host_ix, next);
                } else {
                    // ……原「退避到顶」分支体原样,但 pane 状态一律落 `Disconnected`:
                    // `p.status = crate::shell::workspace::PaneStatus::Disconnected;`
                    // (原来的 `status_after_failure(next)` 在 fatal 时会算出 Reconnecting,
                    //  那样 `hosts_to_redial` 下一帧又会拨,E2 的「停下」就失效了。)
                }
```

若 `status_after_failure` 因此不再有生产调用者,保留其测试与函数(它是 F128 既有判据,本片不删既有代码;clippy 若报 dead_code 则在函数上加 `#[cfg_attr(not(test), allow(dead_code))]` 并注明原因,或改为在测试中使用 —— 先看 clippy 实际输出再定,别猜)。

- [ ] **Step 6: 守护**
  - 更新 `reconnect_dials_the_host_it_lost_not_the_first_one`:保留 `hosts.get(host_ix)` 与不含 `last_cfg` 两条断言(取材写法如 Step 3,仍含 `hosts.get(host_ix)`)。
  - 新增:

```rust
    /// F412:重连在冻结列表上经 `connect_via` 重选、经同机校验握手、连接失败作废备忘。
    ///
    /// 自证会变红(行为变异):把 `frozen.redial_cands()` 换成只取当前那条
    /// (`route_pick::single(frozen.current_cfg().unwrap().clone())`),或删掉 `ledger.forget(`。
    #[test]
    fn reconnect_repicks_over_the_frozen_routes_f412() {
        let src = include_str!("app.rs");
        let body = strip_comments(&fn_body(src, concat!("    fn ", "spawn_reconnect(")));
        assert!(body.contains("frozen.redial_cands()"), "{body}");
        assert!(body.contains("route_pick::connect_via("), "{body}");
        assert!(body.contains("SameHostPolicy::new("), "{body}");
        assert!(body.contains("frozen.expect_for(i)"), "{body}");
        assert!(body.contains("ledger.forget("), "{body}");
        assert!(!body.contains("route_pick::single("), "{body}");
    }

    /// F412 E2:同机校验失败必须真的停下 —— 退避分支用 `next_attempt(attempt, fatal)`,
    /// 且放弃时 pane 落 `Disconnected`(否则 `hosts_to_redial` 下一帧又拨)。
    ///
    /// 自证会变红:处理分支里改回 `attempt + 1` + `delay_for(next)`,或放弃时仍用
    /// `status_after_failure(next)`。
    #[test]
    fn a_reconnect_onto_another_machine_stops_the_round_f412() {
        let src = strip_comments(prod_src());
        let arm = src
            .split("UserEvent::PaneReconnectErr {")
            .find(|s| s.contains("next_attempt("))
            .expect("PaneReconnectErr 处理分支没走 next_attempt");
        let arm = &arm[..arm.find("UserEvent::KeyPathPicked").unwrap_or(arm.len())];
        assert!(arm.contains("next_attempt(attempt, fatal)"), "{arm}");
        assert!(arm.contains("PaneStatus::Disconnected"), "{arm}");
        assert!(!arm.contains("status_after_failure("), "{arm}");
    }
```

(`fn_body` / `strip_comments` / `prod_src` 按同文件实际 helper 使用;既有 `reconnect_uses_the_cfg_frozen_at_connect_time` 不动,它断言不查库,仍应通过。)

- [ ] **Step 7: 编译、全量测试、clippy、fmt**;跑 T1/T3/T7;修好因事件新字段而断的既有测试(如 `user_event_marks_dirty` 之类构造 `PaneReconnectErr` 的地方补 `fatal: false`)。

- [ ] **Step 8: 行为变异自证**:按两条新守护的「自证会变红」各做一次,确认红后改回。

- [ ] **Step 9: 提交**

```bash
git add crates/mullion-app/src/app.rs crates/mullion-app/src/reconnect.rs
git commit -m "feat(app): 断线重连在冻结线路上重选,换线路须同机,连接失败作废探测备忘 (F412)

守护:T1 pty_write_is_collected、T3 redraw_is_frame_capped、T7 frame::tests 改前改后均过。"
```

---

### Task 7: 文档与 spec 状态

**Files:**
- Modify: `spec.md`(F412 行状态)
- Modify: `docs/superpowers/specs/2026-12-21-f412-route-repick-reconnect-design.md`(末尾加「实现说明」)

- [ ] **Step 1:** `spec.md` 第 335 行 F412 的状态列由「设计定案,未实现」改为「已实现,未发版」。

- [ ] **Step 2:** 设计文档末尾追加:

```markdown
## 7. 实现说明

- `HostConn` 的 `routes/current/host_fp` 收进 `reconnect::FrozenRoutes`(`HostConn` 测试里造不出,收拢后可单测),字段名 `dial`。
- 同机校验在 `host_key::SameHostPolicy`,只管目标主机,跳板原样委派;首次连接与换节点也包这一层,用于记下原指纹。
- 「另一台机器」的判据:换线路(`expect_for(i).is_some()`)且握手得到 `HostKeyChanged`。本轮立即停、pane 落 `Disconnected`。
- 账本 `forget` 只删探通备忘,不降队尾、不解除已有降级。
```

- [ ] **Step 3:** 全量绿:`cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`。

- [ ] **Step 4: 提交**

```bash
git add spec.md docs/superpowers/specs/2026-12-21-f412-route-repick-reconnect-design.md
git commit -m "docs: F412 实现说明与 spec 状态 (F412)"
```

---

### 收尾(计划外、按项目约定)

- 本片触及主机密钥策略(安全相关):全部任务完成后起 review subagent 复核 `host_key.rs` 与 `spawn_reconnect` 的改动。
- 改动落在 `mullion-app`:按 `.claude/skills/release-windows/SKILL.md` 一条龙发版(升 patch → 绿 → 交叉编译 + objdump → 签名 → Release),人工验收清单取设计文档 §6。
- 手机端不受影响(ffi 只用 `connect_via`/`reach_any` 返回值,新增字段不破坏);不要求跑 Android e2e。
