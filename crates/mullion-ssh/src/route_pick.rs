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

impl std::fmt::Debug for Ledger {
    /// 账本里是主机地址和失败原因,不打印 —— 只是让持有它的结构能派生 Debug。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Ledger(..)")
    }
}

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

    /// F412 E3:连接在 TCP 之后失败时作废这条首跳的「探通」备忘,下一次选路重探。
    /// 只删 `oks`:**不降队尾**(降队尾只认探测失败,D6),也不解除已有的降级。
    pub fn forget(&self, key: &str) {
        if key.is_empty() {
            return;
        }
        self.inner().oks.remove(key);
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
        let (mut head, tail): (Vec<T>, Vec<T>) = items
            .into_iter()
            .partition(|t| !self.demoted_at(key(t), now));
        head.extend(tail);
        head
    }
}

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
    /// 选中的是调用方传入列表的第几条(0 起,**排序前**的位置)。
    pub index: usize,
    /// 被跳过的线路,每条「线路名(原因)」。单线路设备恒空。
    pub skipped: Vec<String>,
}

/// 选路 + 连接的失败。
#[derive(Debug)]
pub enum RouteError<E> {
    /// 没有一条能拿去拨(参数都解析失败,或前面的都探死、末位参数坏)。
    NoneUsable(Vec<String>),
    /// 选中了 `label`,连接本身失败。**不换线路**(设计 §5)。
    Connect {
        label: String,
        /// 同 [`Picked::index`]。
        index: usize,
        skipped: Vec<String>,
        err: E,
    },
}

impl<E: std::fmt::Display> std::fmt::Display for RouteError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RouteError::NoneUsable(v) if v.len() == 1 => write!(f, "{}", v[0]),
            RouteError::NoneUsable(v) => write!(f, "所有线路都连不上:{}", v.join(";")),
            RouteError::Connect { err, skipped, .. } if skipped.is_empty() => write!(f, "{err}"),
            RouteError::Connect {
                label,
                skipped,
                err,
                ..
            } => {
                write!(f, "{err}({label};{} 连不上已跳过)", skipped.join(";"))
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
    let cands: Vec<(usize, RouteCand<P>)> = cands.into_iter().enumerate().collect();
    let cands = ledger.order_at(cands, |(_, c)| c.key.as_str(), Instant::now());
    let last_ok = cands.iter().rposition(|(_, c)| c.plan.is_ok());
    let mut skipped = Vec::new();
    for (i, (orig, c)) in cands.into_iter().enumerate() {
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
        return Ok(Picked {
            plan,
            label: c.label,
            index: orig,
            skipped,
        });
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
    let picked = pick(cands, ledger, probe)
        .await
        .map_err(RouteError::NoneUsable)?;
    match connect(picked.plan.clone()).await {
        Ok(t) => Ok((picked, t)),
        Err(err) => Err(RouteError::Connect {
            label: picked.label,
            index: picked.index,
            skipped: picked.skipped,
            err,
        }),
    }
}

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
    vec![RouteCand {
        label: String::new(),
        key,
        plan: Ok(cfg),
    }]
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
        assert!(
            !l.demoted_at("a:22", t0 + Duration::from_secs(301)),
            "D6:5 分钟后回到原位"
        );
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
        assert_eq!(
            l.memo_at("a:22", t0 + Duration::from_secs(29)),
            Some(fail("拒绝连接"))
        );
        assert_eq!(
            l.memo_at("b:22", t0 + Duration::from_secs(29)),
            Some(Ok(()))
        );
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
        assert_eq!(
            got,
            vec!["a", "c", "d", "b"],
            "D5:其余保持用户顺序;D6:降级的仍在,只是排后"
        );
    }

    use std::cell::RefCell;

    fn cand(label: &str, key: &str) -> RouteCand<String> {
        RouteCand {
            label: label.into(),
            key: key.into(),
            plan: Ok(key.to_string()),
        }
    }
    fn broken(label: &str, why: &str) -> RouteCand<String> {
        RouteCand {
            label: label.into(),
            key: String::new(),
            plan: Err(why.into()),
        }
    }

    /// 探针:`dead` 里的键探不通;记下被探过的键。
    fn prober<'a>(
        dead: &'a [&'a str],
        seen: &'a RefCell<Vec<String>>,
    ) -> impl FnMut(String) -> std::future::Ready<Result<(), String>> + 'a {
        move |k: String| {
            seen.borrow_mut().push(k.clone());
            std::future::ready(if dead.contains(&k.as_str()) {
                Err("超时".into())
            } else {
                Ok(())
            })
        }
    }

    fn run<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn a_single_route_is_never_probed() {
        let seen = RefCell::new(vec![]);
        let p = run(pick(
            vec![cand("直连", "a")],
            &Ledger::default(),
            prober(&["a"], &seen),
        ))
        .unwrap();
        assert_eq!(p.plan, "a");
        assert!(seen.borrow().is_empty(), "单线路设备零探测");
        assert!(p.skipped.is_empty());
    }

    #[test]
    fn routes_are_tried_in_user_order_and_the_last_is_not_probed() {
        let seen = RefCell::new(vec![]);
        let l = Ledger::default();
        let p = run(pick(
            vec![cand("直连", "a"), cand("经「J」", "b")],
            &l,
            prober(&["a", "b"], &seen),
        ))
        .unwrap();
        assert_eq!(*seen.borrow(), vec!["a".to_string()], "末位不探");
        assert_eq!(p.plan, "b");
        assert_eq!(p.label, "经「J」");
        assert_eq!(p.skipped, vec!["直连(超时)".to_string()]);
        assert!(l.demoted_at("a", Instant::now()), "探死的记进账本");
    }

    #[test]
    fn the_first_reachable_route_wins() {
        let seen = RefCell::new(vec![]);
        let p = run(pick(
            vec![cand("直连", "a"), cand("经「J」", "b")],
            &Ledger::default(),
            prober(&[], &seen),
        ))
        .unwrap();
        assert_eq!(p.plan, "a");
        assert_eq!(*seen.borrow(), vec!["a".to_string()]);
    }

    #[test]
    fn a_demoted_route_goes_last_and_is_still_tried() {
        let seen = RefCell::new(vec![]);
        let l = Ledger::default();
        l.note_at("a", &Err("超时".into()), Instant::now());
        // 备忘也在,a 排到队尾且是末位 —— 不探,直接用。
        let p = run(pick(
            vec![cand("直连", "a"), cand("经「J」", "b")],
            &l,
            prober(&["b"], &seen),
        ))
        .unwrap();
        assert_eq!(*seen.borrow(), vec!["b".to_string()]);
        assert_eq!(p.plan, "a", "降级的线路仍会被试到");
    }

    #[test]
    fn a_fresh_memo_replaces_the_probe() {
        let seen = RefCell::new(vec![]);
        let l = Ledger::default();
        l.note_at("a", &Ok(()), Instant::now());
        let p = run(pick(
            vec![cand("直连", "a"), cand("经「J」", "b")],
            &l,
            prober(&[], &seen),
        ))
        .unwrap();
        assert_eq!(p.plan, "a");
        assert!(seen.borrow().is_empty(), "两级选路共用一次探测");
    }

    #[test]
    fn a_broken_plan_is_skipped_and_the_last_usable_one_is_not_probed() {
        let seen = RefCell::new(vec![]);
        let p = run(pick(
            vec![broken("经「J」", "跳板悬空"), cand("直连", "a")],
            &Ledger::default(),
            prober(&["a"], &seen),
        ))
        .unwrap();
        assert!(seen.borrow().is_empty(), "a 是最后一条可用的,不探");
        assert_eq!(p.plan, "a");
        assert_eq!(p.skipped, vec!["经「J」(跳板悬空)".to_string()]);
    }

    #[test]
    fn nothing_usable_reports_every_reason() {
        let seen = RefCell::new(vec![]);
        let e = run(pick(
            vec![broken("直连", "x"), broken("经「J」", "y")],
            &Ledger::default(),
            prober(&[], &seen),
        ))
        .unwrap_err();
        assert_eq!(e, vec!["直连(x)".to_string(), "经「J」(y)".to_string()]);
    }

    #[test]
    fn a_single_route_reason_carries_no_route_label() {
        let seen = RefCell::new(vec![]);
        let e = run(pick(
            vec![broken("直连", "凭据悬空")],
            &Ledger::default(),
            prober(&[], &seen),
        ))
        .unwrap_err();
        assert_eq!(
            e,
            vec!["凭据悬空".to_string()],
            "单线路设备的报错与 F411 之前一字不差"
        );
    }

    #[test]
    fn reach_any_probes_every_route_including_the_last() {
        let seen = RefCell::new(vec![]);
        let r = run(reach_any(
            vec![cand("直连", "a"), cand("经「J」", "b")],
            &Ledger::default(),
            prober(&["a", "b"], &seen),
        ));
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

    #[test]
    fn route_error_text_for_a_single_route_is_the_bare_error() {
        let e: RouteError<String> = RouteError::Connect {
            label: "直连".into(),
            index: 0,
            skipped: vec![],
            err: "认证失败".into(),
        };
        assert_eq!(e.to_string(), "认证失败");
        let e: RouteError<String> = RouteError::Connect {
            label: "经「J」".into(),
            index: 0,
            skipped: vec!["直连(超时)".into()],
            err: "认证失败".into(),
        };
        assert_eq!(e.to_string(), "认证失败(经「J」;直连(超时) 连不上已跳过)");
        let e: RouteError<String> = RouteError::NoneUsable(vec!["x".into()]);
        assert_eq!(e.to_string(), "x");
        let e: RouteError<String> = RouteError::NoneUsable(vec!["a(x)".into(), "b(y)".into()]);
        assert_eq!(e.to_string(), "所有线路都连不上:a(x);b(y)");
    }

    #[test]
    fn the_first_hop_key_is_the_same_target_the_dialer_connects_to_first() {
        use crate::hop::Hop;
        let direct = first_hop_key(&[], "h", 22);
        assert_eq!(direct, "h:22");
        let via = first_hop_key(
            &[Hop::Socks5 {
                host: "p".into(),
                port: 1080,
                auth: None,
            }],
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
}
