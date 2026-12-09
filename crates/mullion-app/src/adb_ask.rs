//! F390:手机通道的询问队列(纯,无 UI、无 IO)。
//!
//! 桥接任务经 `UserEvent::AdbAsk` 把询问送进来,弹窗只显示队首;
//! 「本次连接内同类都允许」按 (隧道, 规则 id) 记忆,隧道停止/重连/删除时清掉。
//! 裁决经 oneshot 回给桥接任务;发送端被丢弃 = 拒绝(桥接侧把 `Err` 当 Deny)。

use std::collections::{HashSet, VecDeque};
use std::time::{Duration, Instant};

use mullion_adb::{Rule, Verdict};
use mullion_store::TunnelId;
use tokio::sync::oneshot;

pub type AskId = u64;

pub struct Pending {
    pub id: AskId,
    pub tunnel: TunnelId,
    /// 会话名(节点)。
    pub node: String,
    pub rule: &'static Rule,
    /// 完整请求文本。
    pub summary: String,
    pub reply: oneshot::Sender<Verdict>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    AllowOnce,
    AllowSameKind,
    Deny,
}

/// 日志里的请求文本:截到 200 字符并用 `{:?}` 转义(防换行 / 控制字符伪造日志行)。
pub fn loggable(summary: &str) -> String {
    let cut: String = summary.chars().take(200).collect();
    let more = if cut.len() < summary.len() { "..." } else { "" };
    format!("{cut:?}{more}")
}

/// 询问只认还在跑的隧道:停止/失败/重连中/已不存在的隧道发来的是在途旧消息(幽灵询问)。
pub fn tunnel_accepts_asks(state: Option<&mullion_ssh::tunnel::TunnelState>) -> bool {
    use mullion_ssh::tunnel::TunnelState::{Connecting, Running};
    matches!(state, Some(Running | Connecting))
}

/// 队首换人之后这段时间内的点击一律忽略(防双击 / 手快点到下一条)。
pub const CLICK_GUARD: Duration = Duration::from_millis(300);
/// 每条隧道最多排这么多条询问,再多当场拒绝。
pub const MAX_PER_TUNNEL: usize = 8;

#[derive(Default)]
pub struct AskQueue {
    q: VecDeque<Pending>,
    same_kind: HashSet<(TunnelId, &'static str)>,
    /// 当前队首是哪条、从什么时候起是队首(由 `sync_front` 记录)。
    front_since: Option<(AskId, Instant)>,
}

impl AskQueue {
    /// 丢掉接收端已死的条目(桥接任务已走,回答没人收,留着只会成为幽灵弹窗)。
    fn prune(&mut self) {
        self.q.retain(|p| !p.reply.is_closed());
    }

    /// 新询问。若 (tunnel, rule.id) 已在「同类都允许」里:当场回 Allow,不入队,返回 false;
    /// 该隧道排队已满:当场回 Deny,返回 false。
    pub fn push(&mut self, p: Pending) -> bool {
        self.prune();
        if p.reply.is_closed() {
            return false;
        }
        if self.same_kind.contains(&(p.tunnel, p.rule.id)) {
            let _ = p.reply.send(Verdict::Allow);
            return false;
        }
        if self.q.iter().filter(|o| o.tunnel == p.tunnel).count() >= MAX_PER_TUNNEL {
            let _ = p.reply.send(Verdict::Deny);
            return false;
        }
        self.q.push_back(p);
        true
    }

    /// 队首(弹窗显示它);跳过接收端已死的条目。
    pub fn front(&self) -> Option<&Pending> {
        self.q.iter().find(|p| !p.reply.is_closed())
    }

    /// 队首之后还有几条。
    pub fn more(&self) -> usize {
        self.q
            .iter()
            .filter(|p| !p.reply.is_closed())
            .count()
            .saturating_sub(1)
    }

    /// 记录队首换人的时刻。每次队列变动后、渲染前调用。
    pub fn sync_front(&mut self, now: Instant) {
        self.prune();
        let id = self.front().map(|p| p.id);
        match (id, self.front_since) {
            (Some(i), Some((j, _))) if i == j => {}
            (Some(i), _) => self.front_since = Some((i, now)),
            (None, _) => self.front_since = None,
        }
    }

    /// 队首还要多久才接受点击;已就绪或队空返回 None。
    pub fn armed_in(&self, now: Instant) -> Option<Duration> {
        let (_, since) = self.front_since?;
        let left = CLICK_GUARD.checked_sub(now.saturating_duration_since(since))?;
        (!left.is_zero()).then_some(left)
    }

    /// 回答 `id` 这一条。只有它**此刻**仍是队首、且已过防误点窗口才生效;
    /// 否则什么都不做并返回 false(弹窗渲染时的那条可能已被撤回,答案不能落到别人头上)。
    /// `AllowSameKind` 记住 (tunnel, rule.id),并把队列里同键的其余条目一并放行。
    pub fn answer(&mut self, id: AskId, c: Choice, now: Instant) -> bool {
        self.prune();
        if self.front().map(|p| p.id) != Some(id) {
            return false;
        }
        if self.armed_in(now).is_some() || self.front_since.map(|(i, _)| i) != Some(id) {
            return false;
        }
        let Some(p) = self.q.pop_front() else {
            return false;
        };
        match c {
            Choice::Deny => {
                let _ = p.reply.send(Verdict::Deny);
            }
            Choice::AllowOnce => {
                let _ = p.reply.send(Verdict::Allow);
            }
            Choice::AllowSameKind => {
                let key = (p.tunnel, p.rule.id);
                let _ = p.reply.send(Verdict::Allow);
                self.same_kind.insert(key);
                let mut rest = VecDeque::with_capacity(self.q.len());
                for o in self.q.drain(..) {
                    if (o.tunnel, o.rule.id) == key {
                        let _ = o.reply.send(Verdict::Allow);
                    } else {
                        rest.push_back(o);
                    }
                }
                self.q = rest;
            }
        }
        true
    }

    /// 撤回(桥接侧超时/拒绝/连接断开)。不回裁决:发送端随条目 drop。
    pub fn withdraw(&mut self, id: AskId) {
        self.q.retain(|p| p.id != id);
    }

    /// 隧道停止/重连/删除:清掉该隧道的「同类都允许」,并把它排队中的询问按拒绝回掉。
    pub fn forget_tunnel(&mut self, t: TunnelId) {
        self.same_kind.retain(|(tid, _)| *tid != t);
        let mut rest = VecDeque::with_capacity(self.q.len());
        for p in self.q.drain(..) {
            if p.tunnel == t {
                let _ = p.reply.send(Verdict::Deny);
            } else {
                rest.push_back(p);
            }
        }
        self.q = rest;
    }

    pub fn is_empty(&self) -> bool {
        self.q.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot::error::TryRecvError;

    fn rule(id: &str) -> &'static Rule {
        mullion_adb::RULES
            .iter()
            .find(|r| r.id == id)
            .unwrap_or_else(|| panic!("规则表里没有 {id}"))
    }

    fn ask(id: AskId, tunnel: TunnelId, rule_id: &str) -> (Pending, oneshot::Receiver<Verdict>) {
        let (tx, rx) = oneshot::channel();
        (
            Pending {
                id,
                tunnel,
                node: "n".into(),
                rule: rule(rule_id),
                summary: "s".into(),
                reply: tx,
            },
            rx,
        )
    }

    fn tid(n: u64) -> TunnelId {
        TunnelId(n)
    }

    /// 队首已过防误点窗口、可以回答的时刻。
    fn ans(q: &mut AskQueue, c: Choice) -> bool {
        let id = q.front().expect("队首为空").id;
        let t0 = Instant::now();
        q.sync_front(t0);
        q.answer(id, c, t0 + CLICK_GUARD)
    }

    #[test]
    fn same_kind_allow_answers_later_asks_without_queueing() {
        let mut q = AskQueue::default();
        let (p, mut rx1) = ask(1, tid(1), "power");
        assert!(q.push(p));
        ans(&mut q, Choice::AllowSameKind);
        assert_eq!(rx1.try_recv(), Ok(Verdict::Allow));
        let (p, mut rx2) = ask(2, tid(1), "power");
        assert!(!q.push(p), "同类已放行,不该入队");
        assert!(q.is_empty());
        assert_eq!(rx2.try_recv(), Ok(Verdict::Allow));
    }

    #[test]
    fn same_kind_allow_also_releases_queued_siblings_of_that_tunnel_only() {
        let mut q = AskQueue::default();
        let (a, mut ra) = ask(1, tid(1), "power");
        let (b, mut rb) = ask(2, tid(1), "power");
        let (c, mut rc) = ask(3, tid(2), "power");
        let (d, mut rd) = ask(4, tid(1), "uninstall");
        for p in [a, b, c, d] {
            assert!(q.push(p));
        }
        ans(&mut q, Choice::AllowSameKind);
        assert_eq!(ra.try_recv(), Ok(Verdict::Allow));
        assert_eq!(rb.try_recv(), Ok(Verdict::Allow));
        assert_eq!(rc.try_recv(), Err(TryRecvError::Empty), "别的隧道被放行了");
        assert_eq!(rd.try_recv(), Err(TryRecvError::Empty), "别的规则被放行了");
        assert_eq!(q.front().map(|p| p.id), Some(3));
        assert_eq!(q.more(), 1);
    }

    #[test]
    fn deny_and_allow_once_answer_only_the_front() {
        let mut q = AskQueue::default();
        let (a, mut ra) = ask(1, tid(1), "power");
        let (b, mut rb) = ask(2, tid(1), "power");
        let (c, mut rc) = ask(3, tid(1), "power");
        for p in [a, b, c] {
            q.push(p);
        }
        ans(&mut q, Choice::Deny);
        assert_eq!(ra.try_recv(), Ok(Verdict::Deny));
        assert_eq!(rb.try_recv(), Err(TryRecvError::Empty));
        ans(&mut q, Choice::AllowOnce);
        assert_eq!(rb.try_recv(), Ok(Verdict::Allow));
        assert_eq!(rc.try_recv(), Err(TryRecvError::Empty));
        // 允许一次不留记忆
        let (d, _rd) = ask(4, tid(1), "power");
        assert!(q.push(d));
    }

    #[test]
    fn withdraw_removes_without_answering() {
        let mut q = AskQueue::default();
        let (a, mut ra) = ask(1, tid(1), "power");
        q.push(a);
        q.withdraw(1);
        assert!(q.is_empty());
        assert_eq!(ra.try_recv(), Err(TryRecvError::Closed));
    }

    #[test]
    fn forgetting_a_tunnel_clears_its_memory_and_denies_its_queue() {
        let mut q = AskQueue::default();
        let (a, _ra) = ask(1, tid(1), "power");
        q.push(a);
        ans(&mut q, Choice::AllowSameKind);
        let (b, mut rb) = ask(2, tid(1), "uninstall");
        let (c, mut rc) = ask(3, tid(2), "uninstall");
        q.push(b);
        q.push(c);
        q.forget_tunnel(tid(1));
        assert_eq!(rb.try_recv(), Ok(Verdict::Deny));
        assert_eq!(rc.try_recv(), Err(TryRecvError::Empty));
        let (d, _rd) = ask(4, tid(1), "power");
        assert!(q.push(d), "记忆没清:同类还在自动放行");
    }

    #[test]
    fn log_text_is_escaped_and_capped() {
        assert_eq!(loggable("a\nb"), "\"a\\nb\"");
        let l = loggable(&"x".repeat(500));
        assert!(l.len() < 220 && l.ends_with("..."));
    }

    #[test]
    fn only_live_tunnels_may_ask() {
        use mullion_ssh::tunnel::TunnelState as S;
        assert!(tunnel_accepts_asks(Some(&S::Running)));
        assert!(tunnel_accepts_asks(Some(&S::Connecting)));
        assert!(!tunnel_accepts_asks(Some(&S::Stopped)));
        assert!(!tunnel_accepts_asks(Some(&S::Failed("x".into()))));
        assert!(!tunnel_accepts_asks(None));
    }

    #[test]
    fn an_answer_for_a_withdrawn_ask_does_not_land_on_the_next_one() {
        let mut q = AskQueue::default();
        let (a, _ra) = ask(1, tid(1), "power");
        let (b, mut rb) = ask(2, tid(1), "power");
        q.push(a);
        q.push(b);
        q.withdraw(1);
        let t0 = Instant::now();
        q.sync_front(t0);
        assert!(!q.answer(1, Choice::AllowSameKind, t0 + CLICK_GUARD));
        assert_eq!(rb.try_recv(), Err(TryRecvError::Empty), "B 吃了 A 的答案");
        assert_eq!(q.front().map(|p| p.id), Some(2));
    }

    #[test]
    fn clicks_right_after_the_front_changed_are_ignored() {
        let mut q = AskQueue::default();
        let (a, _ra) = ask(1, tid(1), "power");
        let (b, mut rb) = ask(2, tid(1), "power");
        q.push(a);
        q.push(b);
        let t0 = Instant::now();
        q.sync_front(t0);
        assert!(!q.answer(1, Choice::Deny, t0 + CLICK_GUARD / 2));
        assert!(q.armed_in(t0 + CLICK_GUARD / 2).is_some());
        assert!(q.answer(1, Choice::Deny, t0 + CLICK_GUARD));
        // 队首换成 B:窗口重新计时,双击的第二下落在窗口里
        let t1 = t0 + CLICK_GUARD;
        q.sync_front(t1);
        assert!(!q.answer(2, Choice::AllowOnce, t1 + CLICK_GUARD / 2));
        assert_eq!(rb.try_recv(), Err(TryRecvError::Empty));
        assert!(q.armed_in(t1 + CLICK_GUARD).is_none());
    }

    #[test]
    fn entries_whose_receiver_is_gone_never_show_and_are_not_remembered() {
        let mut q = AskQueue::default();
        let (a, ra) = ask(1, tid(1), "power");
        drop(ra);
        q.push(a);
        assert!(q.front().is_none(), "死条目露出来了");
        assert!(q.is_empty());
        // 死条目夹在活条目前面:前端看到的是活的
        let (b, rb) = ask(2, tid(1), "power");
        let (c, _rc) = ask(3, tid(1), "power");
        q.push(b);
        q.push(c);
        drop(rb);
        assert_eq!(q.front().map(|p| p.id), Some(3));
        assert_eq!(q.more(), 0);
    }

    #[test]
    fn answering_a_dead_ask_cannot_plant_same_kind_memory() {
        let mut q = AskQueue::default();
        let (a, ra) = ask(1, tid(1), "power");
        q.push(a);
        let t0 = Instant::now();
        q.sync_front(t0);
        drop(ra);
        assert!(!q.answer(1, Choice::AllowSameKind, t0 + CLICK_GUARD));
        let (b, mut rb) = ask(2, tid(1), "power");
        assert!(q.push(b), "死询问留下了同类记忆");
        assert_eq!(rb.try_recv(), Err(TryRecvError::Empty));
    }

    #[test]
    fn a_tunnel_over_the_queue_cap_is_denied_immediately() {
        let mut q = AskQueue::default();
        let mut keep = Vec::new();
        for i in 0..MAX_PER_TUNNEL as u64 {
            let (p, rx) = ask(i, tid(1), "power");
            assert!(q.push(p));
            keep.push(rx);
        }
        let (p, mut rx) = ask(100, tid(1), "power");
        assert!(!q.push(p));
        assert_eq!(rx.try_recv(), Ok(Verdict::Deny));
        // 别的隧道不受影响
        let (p, _rx2) = ask(101, tid(2), "power");
        assert!(q.push(p));
    }
}
