//! 隧道运行时(F111/F114/F115):谁在跑、跑成什么样,以及状态栏那一格该写什么。
//!
//! **不碰网络** —— 真正的转发在 `mullion_ssh::tunnel`。这里只持有句柄、
//! 记住每条隧道最后一次上报的状态,并把「N 条里有几条在跑、最坏的那条什么样」
//! 算成纯函数(设计 D13)。

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use mullion_ssh::tunnel::{TunnelHandle, TunnelState};
use mullion_store::{SessionId, TunnelId, TunnelRecord};

/// 一条已经起来(或起过)的隧道。
///
/// `handle` 一旦 Drop 隧道就停(`TunnelHandle` 的 `Drop` 会发停止信号),
/// 所以「从表里删掉」和「停止」是同一件事 —— 不会出现「表里没了但端口还占着」。
struct Live {
    handle: TunnelHandle,
    state: TunnelState,
    /// F401:联动 sshd 的隧道才有。停止 / Failed 时交出去 release。
    token: Option<crate::host_sshd::Token>,
}

/// 从表里摘下来的隧道。**丢弃它 = 立即发停止信号**(TunnelHandle 的 Drop),
/// 但联动 sshd 的隧道必须交给收尾任务,见 `App::stop_tunnel`。
#[must_use = "联动 sshd 的隧道要交给收尾任务,不能直接丢"]
pub struct Retired {
    pub handle: TunnelHandle,
    pub token: Option<crate::host_sshd::Token>,
}

/// 当前所有在跑/跑挂了的隧道。
#[derive(Default)]
pub struct TunnelRuntime {
    live: BTreeMap<TunnelId, Live>,
}

impl TunnelRuntime {
    /// 登记一条刚起来的隧道。同 id 已存在时把旧的交回(调用方负责收尾),
    /// 不再静默丢弃 —— 旧那条若联动 sshd,它的凭据也在里面。
    #[must_use = "同 id 的旧隧道要交给收尾任务,不能直接丢"]
    pub fn insert(
        &mut self,
        id: TunnelId,
        handle: TunnelHandle,
        token: Option<crate::host_sshd::Token>,
    ) -> Option<Retired> {
        self.live
            .insert(
                id,
                Live {
                    handle,
                    state: TunnelState::Connecting,
                    token,
                },
            )
            .map(|l| Retired {
                handle: l.handle,
                token: l.token,
            })
    }

    /// 收到一次状态上报。返回**上一个**状态,供调用方判断跃迁(失败 toast
    /// 靠它只弹一次)。
    ///
    /// id 不在表里 = 用户已经停止或删除了这条隧道,而这是一条在途的旧消息,
    /// 直接丢弃。隧道不属于 `Workspace`,用不上 `PaneOpened` 那套世代号;
    /// 「还在不在表里」本身就是这里唯一需要的判据。F401 的 sshd 收尾不走这里,
    /// 走 `Retired` + `Token`。
    pub fn set_state(&mut self, id: TunnelId, state: TunnelState) -> Option<TunnelState> {
        let live = self.live.get_mut(&id)?;
        Some(std::mem::replace(&mut live.state, state))
    }

    pub fn state(&self, id: TunnelId) -> Option<&TunnelState> {
        self.live.get(&id).map(|l| &l.state)
    }

    /// 从表里摘掉并交回。**不再自己调 `handle.stop()`** —— 交给调用方决定是
    /// 立即丢弃(Drop 即发停止信号)还是等收尾。
    #[must_use = "联动 sshd 的隧道要交给收尾任务,不能直接丢"]
    pub fn stop(&mut self, id: TunnelId) -> Option<Retired> {
        self.live.remove(&id).map(|l| Retired {
            handle: l.handle,
            token: l.token,
        })
    }

    /// F401:这条隧道本轮是否联动本机 sshd(带凭据)。发布给别的实例用。
    pub fn links_host_sshd(&self, id: TunnelId) -> bool {
        self.live.get(&id).is_some_and(|l| l.token.is_some())
    }

    /// 每帧交给 UI 的快照。
    pub fn snapshot(&self) -> Vec<(TunnelId, TunnelState)> {
        self.live
            .iter()
            .map(|(id, l)| (*id, l.state.clone()))
            .collect()
    }
}

/// F401:一次状态上报要不要顺带 release 联动 sshd 的凭据,返回要 release 的那张。
///
/// `token` 是状态 sink 闭包**按轮捕获**的凭据,不是按 id 从运行表里取的:
/// 停了马上再启同一条隧道时,旧一轮的监管任务可能在停止信号之后才发 Failed
/// (建链/请求远端转发那段不与停止信号竞争),按 id 取就会拿走新一轮的凭据。
/// Failed = 监管任务已放弃(收尾已做完,本机侧 socket 已断),可以直接 release;
/// 之后 `retire` 再 release 同一张是 `Ledger::release` 的空操作。
pub fn token_to_release(
    state: &TunnelState,
    token: Option<crate::host_sshd::Token>,
) -> Option<crate::host_sshd::Token> {
    if matches!(state, TunnelState::Failed(_)) {
        token
    } else {
        None
    }
}

/// 远程转发「本机目标连不上」的旁路提示(`mullion_ssh::tunnel::TargetSink`)。
///
/// 不并进 [`TunnelState`]:隧道本身仍是运行中 —— 端口徽标(F339)、跨实例
/// 发布(F338)、状态栏计数都该照常把它算作在跑,只有那一行的文字和颜色要变。
#[derive(Default)]
pub struct TargetFaults {
    by_id: BTreeMap<TunnelId, String>,
}

impl TargetFaults {
    /// 收到一次上报(`None` = 恢复)。返回界面要不要重画。
    ///
    /// `is_live` 判这条隧道还在不在运行表里:已停掉的隧道,在途上报直接丢弃
    /// (同 `TunnelRuntime::set_state` 的判据)。
    pub fn set(
        &mut self,
        id: TunnelId,
        fault: Option<String>,
        is_live: impl Fn(TunnelId) -> bool,
    ) -> bool {
        if !is_live(id) {
            return false;
        }
        match fault {
            Some(why) => self.by_id.insert(id, why.clone()).as_ref() != Some(&why),
            None => self.by_id.remove(&id).is_some(),
        }
    }

    /// 隧道状态变了。离开 `Running` 提示即作废:重连回来之后是否仍连不上,
    /// 由下一次回连重新报。
    pub fn on_state(&mut self, id: TunnelId, state: &TunnelState) {
        if !matches!(state, TunnelState::Running) {
            self.by_id.remove(&id);
        }
    }

    /// 每帧交给 UI 的快照。
    pub fn snapshot(&self) -> Vec<(TunnelId, String)> {
        self.by_id.iter().map(|(id, w)| (*id, w.clone())).collect()
    }
}

/// 删掉某条会话时要顺手停掉的隧道。
///
/// **这是安全属性,不是体验属性**(设计 D3):一条指向已删除会话的本机端口
/// 继续 listen,意味着用户以为已经关掉的通路还开着 —— 而且他再也没法从
/// 界面上找到它并关掉,因为那条会话没了。
/// `running` 用 `TunnelRuntime::snapshot()` 的形状而不是 `&TunnelRuntime`:
/// 后者只能靠真起一条隧道(要 tokio runtime、要 listener、要 `SshConfig`)才
/// 填得出来,而这是条**安全属性**,必须有一个能随手写死输入的测试钉着。
pub fn tunnels_to_stop_on_session_delete(
    session: SessionId,
    tunnels: &[TunnelRecord],
    running: &[(TunnelId, TunnelState)],
) -> Vec<TunnelId> {
    mullion_store::tunnel::tunnels_referencing(session, tunnels)
        .iter()
        .map(|t| t.id)
        .filter(|id| running.iter().any(|(rid, _)| rid == id))
        .collect()
}

/// F401 复核 2.1:运行表里有、库里已经没有的隧道 —— 要停的那些。
///
/// 库内容会在本实例不知情时变掉:别的实例删了隧道后本实例重读、迁移包导入
/// 重开库。记录一没,界面上就再也找不到这条隧道的停止入口,而它照样
/// listen / 照样攥着 sshd 凭据(Ledger 恒 >0、sshd 永不停)。
/// F402:保留区 id(隐藏隧道)不在库里是常态,由 win_link 自己对账。
pub fn running_but_gone_from_store(
    running: &[(TunnelId, TunnelState)],
    records: &[TunnelRecord],
) -> Vec<TunnelId> {
    running
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| !id.is_hidden())
        .filter(|id| !records.iter().any(|r| r.id == *id))
        .collect()
}

/// F338:把本实例的运行表转成要对外发布的形状。`Stopped` 不发布 —— 它表示
/// 已经不占端口。按 id 升序,保证「没变就不重写」的比较稳定。
///
/// F401:第三项是「本轮联动本机 sshd」,由 `links_host_sshd` 按 id 答
/// (= 运行表里这条带凭据)。别的实例判停 sshd 只信这一位。
pub fn publishable(
    snapshot: &[(TunnelId, TunnelState)],
    links_host_sshd: impl Fn(TunnelId) -> bool,
) -> Vec<(TunnelId, mullion_store::RemoteTunnelState, bool)> {
    use mullion_store::RemoteTunnelState as R;
    let mut out: Vec<_> = snapshot
        .iter()
        .filter_map(|(id, s)| {
            let r = match s {
                TunnelState::Connecting => R::Connecting,
                TunnelState::Running => R::Running,
                TunnelState::Reconnecting { .. } => R::Reconnecting,
                TunnelState::Failed(_) => R::Failed,
                TunnelState::Stopped => return None,
            };
            Some((*id, r, links_host_sshd(*id)))
        })
        .collect();
    out.sort_by_key(|(id, ..)| *id);
    out
}

/// F338:读别的实例隧道状态的间隔。隧道页看得见时 2 秒(用户正盯着它),
/// 否则跟心跳 15 秒。**不是每帧读** —— 每帧 `read_dir` 是 T3 违规。
pub fn others_poll_interval(page_visible: bool) -> std::time::Duration {
    if page_visible {
        std::time::Duration::from_secs(2)
    } else {
        std::time::Duration::from_secs(mullion_store::HEARTBEAT_INTERVAL_SECS)
    }
}

/// F338:下一次该读的时刻。只在隧道页看得见时才主动唤醒事件循环
/// (其余时候搭心跳的车,不新增忙转的唤醒路径,T3/T7)。
pub fn others_wake(
    page_visible: bool,
    last_read: std::time::Instant,
) -> Option<std::time::Instant> {
    page_visible.then(|| last_read + others_poll_interval(true))
}

/// 这次状态变化该不该播报。返回 `Some(根因)` = 播一条。
///
/// 判据是**跃迁**,不是当前状态:健康探测 2 秒一次,每次都会走一遍状态上报,
/// 写成「当前是 `Failed` 就播」等于每 2 秒弹一条 toast,界面直接没法用。
pub fn failure_announcement(prev: &TunnelState, next: &TunnelState) -> Option<String> {
    match (prev, next) {
        (TunnelState::Failed(_), _) => None,
        (_, TunnelState::Failed(msg)) => Some(msg.clone()),
        _ => None,
    }
}

/// 状态栏隧道指示器的三档。按**最坏**状态取,不按第一条。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// 全部正常。
    Calm,
    /// 有在重连/在建链的。
    Warn,
    /// 有停下等人工的。
    Danger,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Indicator {
    pub text: String,
    pub severity: Severity,
}

/// `states` 是本窗口**已启动**的那些隧道的状态,`configured` 是库里配了多少条,
/// `elsewhere` 是别的窗口里在跑、本窗口没有的条数(`elsewhere_running`),
/// `auto_failed` 是自动拉起后被静默停掉的条数(F368)。
///
/// F369:配了就常驻(它是启停浮层的入口)。F378:一条没配也常驻成灰色
/// 「隧道 0」—— 浮层里能新建,它是隧道最浅的入口。返回 `Option` 留给调用方。
/// (推翻 F115「没有在跑的就不占格」—— 那时这一格只是个读数。)
pub fn indicator(
    states: &[TunnelState],
    configured: usize,
    elsewhere: usize,
    auto_failed: usize,
) -> Option<Indicator> {
    if configured == 0 {
        return Some(Indicator {
            text: "隧道 0".to_string(),
            severity: Severity::Calm,
        });
    }
    let running = states
        .iter()
        .filter(|s| matches!(s, TunnelState::Running))
        .count()
        + elsewhere;
    // 取最坏:一条挂了、九条好着,用户需要知道的是那一条。
    // 写成「取第一条」的话,同一组状态换个顺序会给出不同答案。
    let severity = if auto_failed > 0
        || states
            .iter()
            .any(|s| matches!(s, TunnelState::Failed(_) | TunnelState::Stopped))
    {
        Severity::Danger
    } else if states.iter().any(|s| {
        matches!(
            s,
            TunnelState::Reconnecting { .. } | TunnelState::Connecting
        )
    }) {
        Severity::Warn
    } else {
        Severity::Calm
    };
    // F143:原先那两个符号(U+21BB / U+2717)都不在 GBK,是豆腐块。这里是
    // **纯字符串**(进 `Indicator::text`,由状态栏当普通文本画),没有自绘的
    // 余地 —— 只能换成白名单里的字符。`…` 表「还在路上」,`×` 表「断了」。
    let mark = match severity {
        Severity::Calm => "",
        Severity::Warn => "…",
        Severity::Danger => " ×",
    };
    // F368:自动拉起没起来的,在这一格里说出条数(不弹窗、不 toast)。
    let auto = if auto_failed > 0 {
        format!(" · {auto_failed} 条未自动启动")
    } else {
        String::new()
    };
    Some(Indicator {
        text: format!("隧道 {running}/{configured}{mark}{auto}"),
        severity,
    })
}

/// F402:喂给 [`indicator`] 的本窗口状态 —— 剔掉隐藏隧道(Windows 连接)。
/// 它们在运行表里、也照常经 F338 发布(跨实例发现),但不是用户配的「隧道」:
/// 计进来的话分子会超过分母(`隧道 2/1`),它断开时整格还会变红。
pub fn indicator_states(snapshot: &[(TunnelId, TunnelState)]) -> Vec<TunnelState> {
    snapshot
        .iter()
        .filter(|(id, _)| !id.is_hidden())
        .map(|(_, s)| s.clone())
        .collect()
}

/// F369:别的窗口里**在跑**、而本窗口没有的已配置隧道条数(指示器的分子补项)。
/// 本窗口有这条就以本窗口为准(同 F338 列表行);库里没有的(残留上报)不算。
pub fn elsewhere_running(
    records: &[TunnelRecord],
    local: &[(TunnelId, TunnelState)],
    others: &[mullion_store::OtherTunnel],
) -> usize {
    records
        .iter()
        .filter(|r| !local.iter().any(|(id, _)| *id == r.id))
        .filter(|r| {
            others
                .iter()
                .any(|o| o.tunnel == r.id && o.state == mullion_store::RemoteTunnelState::Running)
        })
        .count()
}

/// F339:标题条上「这块 pane 的会话在远端开着哪些端口」的一格。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePort {
    /// 徽标前缀:远程转发是 `CDP`(F339 的场景),手机通道是 `adb`。
    pub label: &'static str,
    pub port: u16,
    pub hover: String,
}

/// 属于 `session` 的、**正在运行**的远程转发(-R),按远端端口升序。
/// 本窗口的状态优先于别的窗口的上报(同 F338 列表行);同一条隧道只出一次。
pub fn pane_remote_ports(
    session: SessionId,
    records: &[TunnelRecord],
    local: &[(TunnelId, TunnelState)],
    others: &[mullion_store::OtherTunnel],
) -> Vec<RemotePort> {
    use mullion_store::{RemoteTunnelState, TunnelKind};
    let mut out: Vec<RemotePort> = Vec::new();
    for r in records.iter().filter(|r| r.session_id == session) {
        let (label, target) = match &r.kind {
            TunnelKind::Remote {
                target_host,
                target_port,
                ..
            } => ("CDP", format!("{target_host}:{target_port}")),
            // F389:手机通道的「目标」是本机 adb server。
            TunnelKind::Adb => ("adb", "本机 adb".to_string()),
            _ => continue,
        };
        let owner = if let Some((_, st)) = local.iter().find(|(id, _)| *id == r.id) {
            // 本窗口有这条:以本窗口为准,别的窗口的上报不再参与。
            if !matches!(st, TunnelState::Running) {
                continue;
            }
            "本窗口".to_string()
        } else if let Some(o) = others
            .iter()
            .find(|o| o.tunnel == r.id && o.state == RemoteTunnelState::Running)
        {
            format!("另一窗口 PID {}", o.pid)
        } else {
            continue;
        };
        let name = if r.name.is_empty() {
            if label == "adb" {
                format!("手机 (adb) {}", r.listen_port)
            } else {
                format!("远程 {}", r.listen_port)
            }
        } else {
            r.name.clone()
        };
        out.push(RemotePort {
            label,
            port: r.listen_port,
            hover: format!("{name}:远端 {} → {target}({owner})", r.listen_port),
        });
    }
    out.sort_by_key(|p| p.port);
    out
}

/// 标题条上那一格的文字与悬停。没有端口就是 `None`(不占位)。
/// 多个折成 `:9222 +1`,悬停列全部。
pub fn port_badge(ports: &[RemotePort]) -> Option<(String, String)> {
    let first = ports.first()?;
    let text = match ports.len() {
        1 => format!("{}:{}", first.label, first.port),
        n => format!("{}:{} +{}", first.label, first.port, n - 1),
    };
    let hover = ports
        .iter()
        .map(|p| p.hover.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    Some((text, hover))
}

/// F368:这次启动是谁发起的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartMode {
    /// 人在屏幕前点的:首连可弹 TOFU,出「隧道启动中…」。
    Manual,
    /// 库打开后自动拉起:**不做任何交互** —— 首连只信已知主机,不出 toast。
    Auto,
}

/// F368:自动拉起的那条收到一次状态上报之后该怎么办。
#[derive(Debug, PartialEq, Eq)]
pub enum AutoVerdict {
    /// 照普通隧道处理(含 F115 失败 toast)。
    Normal,
    /// 停掉、重新发布、**不出声** —— 计进「N 条未自动启动」。
    StopSilently,
}

/// F368:库打开后自动拉起的队列。
///
/// **逐条串行**:每条等到建链有了结果(`Running` / `Reconnecting` / `Failed` /
/// `Stopped`,或当场失败、或已不在运行表)才放行下一条。`Connecting` 不算 ——
/// `spawn_tunnel` 一起来第一句就报它,算的话等于 N 条同时拨。也不必等
/// `Running`:一条进了退避(`Reconnecting`)就放行,免得它拖住全队。
///
/// 「自动集合」= 本次自动拉起、还没到过 `Running` 的。在集合里收到 `Failed`
/// → 静默停掉并计数;到过 `Running` 就离开集合,此后出事是真事,走普通 toast。
/// 用户手动启停某条 → `forget`,从此与自动拉起无关。
#[derive(Debug, Default)]
pub struct Autostart {
    queue: VecDeque<TunnelId>,
    waiting: Option<TunnelId>,
    auto: BTreeSet<TunnelId>,
    failed: BTreeSet<TunnelId>,
}

impl Autostart {
    /// 勾了自动启动的那些,按 id 升序。
    pub fn new(records: &[TunnelRecord]) -> Self {
        let mut ids: Vec<TunnelId> = records
            .iter()
            .filter(|r| r.autostart)
            .map(|r| r.id)
            .collect();
        ids.sort();
        Self {
            queue: ids.into(),
            ..Self::default()
        }
    }

    /// 下一条该拉的。闸:上一条还在运行表里且没上报过 → `None`;
    /// 它已经不在运行表里(被停了 / 根本没起来)→ 放行。已经在跑的(用户
    /// 抢先手动启动了)跳过。
    pub fn next(&mut self, is_live: impl Fn(TunnelId) -> bool) -> Option<TunnelId> {
        if let Some(w) = self.waiting {
            if is_live(w) {
                return None;
            }
            self.waiting = None;
        }
        while let Some(id) = self.queue.pop_front() {
            if is_live(id) {
                continue;
            }
            self.waiting = Some(id);
            self.auto.insert(id);
            return Some(id);
        }
        None
    }

    /// 收到一次状态上报。
    pub fn on_state(&mut self, id: TunnelId, state: &TunnelState) -> AutoVerdict {
        if self.waiting == Some(id) && *state != TunnelState::Connecting {
            self.waiting = None;
        }
        if !self.auto.contains(&id) {
            return AutoVerdict::Normal;
        }
        match state {
            TunnelState::Running => {
                self.auto.remove(&id);
                AutoVerdict::Normal
            }
            TunnelState::Failed(_) => {
                self.auto.remove(&id);
                self.failed.insert(id);
                AutoVerdict::StopSilently
            }
            _ => AutoVerdict::Normal,
        }
    }

    /// `start_tunnel` 当场失败(缺密码 / 端口被占 / 悬垂引用)。
    pub fn on_start_error(&mut self, id: TunnelId) {
        if self.waiting == Some(id) {
            self.waiting = None;
        }
        self.auto.remove(&id);
        self.failed.insert(id);
    }

    /// 用户手动启停了这条:从此不归自动拉起管,也不再算「未自动启动」。
    pub fn forget(&mut self, id: TunnelId) {
        self.queue.retain(|q| *q != id);
        self.auto.remove(&id);
        self.failed.remove(&id);
    }

    /// 状态栏「N 条未自动启动」的 N。
    pub fn failed_count(&self) -> usize {
        self.failed.len()
    }
}

/// F368:多开定主。抢 `<dir>/tunnel-autostart.lock` 的独占锁;抢到返回句柄
/// (持有到进程退出,退出/崩溃由 OS 释放),别的实例已持有 → `None`。
pub fn claim_autostart_lock(dir: &std::path::Path) -> Option<std::fs::File> {
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("tunnel-autostart.lock"))
        .ok()?;
    f.try_lock().ok()?;
    Some(f)
}

#[cfg(test)]
mod tests {

    fn auto_rec(id: u64, autostart: bool) -> TunnelRecord {
        TunnelRecord {
            id: TunnelId(id),
            session_id: SessionId(1),
            listen_port: 1000 + id as u16,
            name: String::new(),
            note: String::new(),
            autostart,
            kind: mullion_store::TunnelKind::Dynamic,
        }
    }

    /// F368:只排勾了自动启动的,按 id 升序;逐条串行,上一条没上报前不放行。
    #[test]
    fn autostart_queues_only_flagged_tunnels_one_at_a_time() {
        let mut a = Autostart::new(&[auto_rec(3, true), auto_rec(2, false), auto_rec(1, true)]);
        let live = std::cell::RefCell::new(BTreeSet::new());
        let is_live = |id| live.borrow().contains(&id);
        assert_eq!(a.next(is_live), Some(TunnelId(1)));
        live.borrow_mut().insert(TunnelId(1));
        assert_eq!(a.next(is_live), None, "第一条还没上报就放行了下一条");
        assert_eq!(
            a.on_state(TunnelId(1), &TunnelState::Connecting),
            AutoVerdict::Normal
        );
        assert_eq!(
            a.next(is_live),
            None,
            "只报了 Connecting 就放行 —— 等于 N 条同时拨"
        );
        let backoff = TunnelState::Reconnecting {
            attempt: 1,
            retry_in: std::time::Duration::from_secs(2),
        };
        assert_eq!(a.on_state(TunnelId(1), &backoff), AutoVerdict::Normal);
        assert_eq!(
            a.next(is_live),
            Some(TunnelId(3)),
            "进了退避的那条拖住了全队"
        );
        live.borrow_mut().insert(TunnelId(3));
        a.on_state(TunnelId(3), &TunnelState::Running);
        assert_eq!(a.next(is_live), None, "队列应已空");
    }

    /// F368:等着的那条被停掉 / 根本没进运行表 → 放行;已在跑的跳过。
    #[test]
    fn autostart_gate_releases_when_the_waiting_one_is_gone_and_skips_live_ones() {
        let mut a = Autostart::new(&[auto_rec(1, true), auto_rec(2, true), auto_rec(3, true)]);
        assert_eq!(a.next(|_| false), Some(TunnelId(1)));
        // 1 没进运行表(没上报也放行);2 已被用户手动启动 → 跳过。
        assert_eq!(a.next(|id| id == TunnelId(2)), Some(TunnelId(3)));
    }

    /// F368:自动集合里 Failed → 静默停并计数;到过 Running 之后再 Failed 走普通路。
    #[test]
    fn autostart_failure_is_silent_only_before_it_ever_ran() {
        let mut a = Autostart::new(&[auto_rec(1, true), auto_rec(2, true)]);
        a.next(|_| false);
        assert_eq!(
            a.on_state(TunnelId(1), &TunnelState::Failed("x".into())),
            AutoVerdict::StopSilently
        );
        assert_eq!(a.failed_count(), 1);
        a.next(|_| false);
        assert_eq!(
            a.on_state(TunnelId(2), &TunnelState::Running),
            AutoVerdict::Normal
        );
        assert_eq!(
            a.on_state(TunnelId(2), &TunnelState::Failed("y".into())),
            AutoVerdict::Normal,
            "跑起来之后出事是真事,该播"
        );
        assert_eq!(a.failed_count(), 1);
        // 不是自动拉起的那条永远 Normal。
        assert_eq!(
            a.on_state(TunnelId(9), &TunnelState::Failed("z".into())),
            AutoVerdict::Normal
        );
    }

    /// F368:当场失败放行并计数;手动启停 forget 去计数、出队。
    #[test]
    fn autostart_start_error_counts_and_forget_clears() {
        let mut a2 = Autostart::new(&[auto_rec(1, true), auto_rec(2, true), auto_rec(3, true)]);
        assert_eq!(a2.next(|_| false), Some(TunnelId(1)));
        a2.on_start_error(TunnelId(1));
        assert_eq!(a2.failed_count(), 1);
        // 1 仍「不在运行表」也无所谓:已放行。
        a2.forget(TunnelId(2));
        assert_eq!(
            a2.next(|id| id == TunnelId(1)),
            Some(TunnelId(3)),
            "forget 的那条应已出队"
        );
        a2.forget(TunnelId(1));
        assert_eq!(a2.failed_count(), 0);
    }

    /// F368:同一把锁第二次抢不到(另开文件描述即模拟另一个实例);放手后能抢到。
    #[test]
    fn the_autostart_lock_admits_only_one_holder() {
        let dir = std::env::temp_dir().join(format!("mullion-autolock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = claim_autostart_lock(&dir).expect("第一次应能抢到");
        assert!(claim_autostart_lock(&dir).is_none(), "第二个实例也抢到了锁");
        drop(first);
        assert!(claim_autostart_lock(&dir).is_some(), "持有者退出后锁没释放");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// F339:只认本会话、-R、Running;本窗口优先;别窗口的 Running 也算。
    #[test]
    fn pane_ports_collect_running_remote_forwards_of_this_session() {
        use mullion_store::{OtherTunnel, RemoteTunnelState as R, TunnelKind};
        let remote = |id: u64, sess: u64, port: u16| TunnelRecord {
            id: TunnelId(id),
            session_id: SessionId(sess),
            listen_port: port,
            name: String::new(),
            note: String::new(),
            autostart: false,
            kind: TunnelKind::Remote {
                target_host: "127.0.0.1".into(),
                target_port: 9222,
                expose: false,
                link_host_sshd: false,
            },
        };
        let mut local_fwd = remote(5, 1, 7000);
        local_fwd.kind = TunnelKind::Dynamic;
        let recs = vec![
            remote(1, 1, 9322),
            remote(2, 1, 9222),
            remote(3, 2, 9111), // 别的会话
            remote(4, 1, 9400), // 本窗口里是 Connecting
            local_fwd,          // 非 -R
            remote(6, 1, 9500), // 只有别的窗口在跑
            remote(7, 1, 9600), // 别的窗口里是 Failed
        ];
        let local = vec![
            (TunnelId(1), TunnelState::Running),
            (TunnelId(2), TunnelState::Running),
            (TunnelId(3), TunnelState::Running),
            (TunnelId(4), TunnelState::Connecting),
            (TunnelId(5), TunnelState::Running),
        ];
        let other = |id: u64, state| OtherTunnel {
            tunnel: TunnelId(id),
            state,
            links_host_sshd: false,
            pid: 42,
            started_at: 0,
            instance: "x".into(),
        };
        let others = vec![
            other(4, R::Running), // 本窗口有记录,不能被别窗口翻盘
            other(6, R::Running),
            other(7, R::Failed),
        ];
        let got = pane_remote_ports(SessionId(1), &recs, &local, &others);
        let ports: Vec<u16> = got.iter().map(|p| p.port).collect();
        assert_eq!(ports, vec![9222, 9322, 9500]);
        assert!(got[2].hover.contains("另一窗口 PID 42"));
        assert!(got[0].hover.contains("本窗口"));
    }

    /// F389:运行中的手机通道也进标题条端口格,标签为 adb。
    #[test]
    fn a_running_adb_tunnel_is_badged_as_adb() {
        let rec = TunnelRecord {
            id: TunnelId(1),
            session_id: SessionId(1),
            listen_port: 15037,
            name: String::new(),
            note: String::new(),
            autostart: false,
            kind: mullion_store::TunnelKind::Adb,
        };
        let local = vec![(TunnelId(1), TunnelState::Running)];
        let got = pane_remote_ports(SessionId(1), std::slice::from_ref(&rec), &local, &[]);
        assert_eq!(port_badge(&got).unwrap().0, "adb:15037");
        assert!(got[0].hover.contains("本机 adb"));
        let stopped = vec![(TunnelId(1), TunnelState::Stopped)];
        assert!(pane_remote_ports(SessionId(1), &[rec], &stopped, &[]).is_empty());
    }

    /// F339:徽标文字——无/单个/多个。
    #[test]
    fn port_badge_folds_extra_ports() {
        let p = |port: u16| RemotePort {
            label: "CDP",
            port,
            hover: format!("h{port}"),
        };
        assert_eq!(port_badge(&[]), None);
        assert_eq!(port_badge(&[p(9222)]).unwrap().0, "CDP:9222");
        let (t, h) = port_badge(&[p(9222), p(9322)]).unwrap();
        assert_eq!(t, "CDP:9222 +1");
        assert_eq!(h, "h9222\nh9322");
    }

    /// F338:已停止的不发布;其余四态各映射一档;顺序稳定。
    #[test]
    fn publishable_skips_stopped_and_orders_by_id() {
        use mullion_store::RemoteTunnelState as R;
        let snap = vec![
            (TunnelId(9), TunnelState::Running),
            (TunnelId(2), TunnelState::Stopped),
            (
                TunnelId(4),
                TunnelState::Reconnecting {
                    attempt: 1,
                    retry_in: std::time::Duration::from_secs(1),
                },
            ),
            (TunnelId(1), TunnelState::Failed("x".into())),
            (TunnelId(3), TunnelState::Connecting),
        ];
        assert_eq!(
            publishable(&snap, |id| id == TunnelId(3)),
            vec![
                (TunnelId(1), R::Failed, false),
                (TunnelId(3), R::Connecting, true),
                (TunnelId(4), R::Reconnecting, false),
                (TunnelId(9), R::Running, false),
            ]
        );
    }

    /// F338:隧道页看得见才 2 秒一读并主动唤醒;看不见时不排唤醒、间隔回到心跳。
    /// 自证会变红:把 `others_wake` 改成恒 `Some`(空闲窗口 2 秒醒一次,T3)。
    #[test]
    fn the_fast_poll_and_its_wakeup_exist_only_while_the_tunnel_page_is_visible() {
        let t0 = std::time::Instant::now();
        assert_eq!(
            others_poll_interval(true),
            std::time::Duration::from_secs(2)
        );
        assert_eq!(
            others_poll_interval(false),
            std::time::Duration::from_secs(mullion_store::HEARTBEAT_INTERVAL_SECS)
        );
        assert_eq!(
            others_wake(true, t0),
            Some(t0 + std::time::Duration::from_secs(2))
        );
        assert_eq!(others_wake(false, t0), None);
    }
    use super::*;
    use std::time::Duration;

    fn reconnecting() -> TunnelState {
        TunnelState::Reconnecting {
            attempt: 2,
            retry_in: Duration::from_secs(2),
        }
    }

    /// D13 的守护。**同一组状态换个顺序必须给同一个答案** —— 写成
    /// 「取第一条」时这条会红,而「取第一条」的实际后果是:两条隧道
    /// 挂了一条,状态栏照样是安静的灰色,用户永远不知道。
    #[test]
    fn indicator_takes_the_worst_state_not_the_first() {
        let a = indicator(
            &[TunnelState::Running, TunnelState::Failed("x".into())],
            2,
            0,
            0,
        )
        .unwrap();
        let b = indicator(
            &[TunnelState::Failed("x".into()), TunnelState::Running],
            2,
            0,
            0,
        )
        .unwrap();
        assert_eq!(a, b, "顺序不该影响结论");
        assert_eq!(a.severity, Severity::Danger);

        // 重连中比正常坏、比失败好。
        let w = indicator(&[TunnelState::Running, reconnecting()], 2, 0, 0).unwrap();
        assert_eq!(w.severity, Severity::Warn);
        assert_eq!(
            indicator(&[TunnelState::Running], 1, 0, 0)
                .unwrap()
                .severity,
            Severity::Calm
        );
        // 表里还留着但已经 `Stopped` 的,也算需要注意 —— 正常停止是
        // 「从表里摘掉」,还挂在表里说明是意外停的。
        assert_eq!(
            indicator(&[TunnelState::Running, TunnelState::Stopped], 2, 0, 0)
                .unwrap()
                .severity,
            Severity::Danger
        );
    }

    #[test]
    fn indicator_counts_running_over_total() {
        let i = indicator(&[TunnelState::Running, reconnecting()], 2, 0, 0).unwrap();
        assert!(i.text.contains("1/2"), "实际: {}", i.text);
        // 配了 5 条只起了 2 条时,分母是**配置数**不是已起数 ——
        // 否则「隧道 2/2」会让人以为全都在跑。
        let i = indicator(&[TunnelState::Running, TunnelState::Running], 5, 0, 0).unwrap();
        assert!(i.text.contains("2/5"), "实际: {}", i.text);
    }

    /// F369 推翻 F115「没有在跑的就不占格」:配了就常驻(它现在是浮层的入口),
    /// 一条都没跑是安静的灰色 `0/N`。F378 再推翻「一条都没配才不占格」:没配
    /// 也常驻成灰色「隧道 0」—— 浮层里能新建,这一格是最浅的入口。
    ///
    /// 自证会变红:恢复 `configured == 0` 时返回 `None`。
    #[test]
    fn indicator_is_always_shown_once_something_is_configured() {
        let none = indicator(&[], 0, 0, 0).expect("F378:一条都没配也常驻");
        assert_eq!(none.text, "隧道 0");
        assert_eq!(none.severity, Severity::Calm);
        let i = indicator(&[], 3, 0, 0).expect("配了就该常驻");
        assert_eq!(i.text, "隧道 0/3");
        assert_eq!(i.severity, Severity::Calm, "没跑不是出事,不该上色");
    }

    /// F369:分子含别的窗口里在跑的 —— 否则多开时这边显示「0/3」,
    /// 列表里却写着「在另一个窗口运行中」,自相矛盾。
    #[test]
    fn indicator_counts_what_runs_in_other_windows() {
        let i = indicator(&[TunnelState::Running], 3, 1, 0).unwrap();
        assert!(i.text.contains("2/3"), "实际: {}", i.text);
    }

    /// F368:自动拉起失败只在状态栏标红,并说出条数。
    #[test]
    fn autostart_failures_turn_the_indicator_red_and_say_how_many() {
        let i = indicator(&[], 3, 0, 2).unwrap();
        assert_eq!(i.severity, Severity::Danger);
        assert!(i.text.contains("2 条未自动启动"), "实际: {}", i.text);
        assert!(!indicator(&[], 3, 0, 0).unwrap().text.contains("未自动启动"));
    }

    /// F369:别处在跑的条数。本窗口表里有的不算(以本窗口为准,同 F338 列表行);
    /// 别处非 Running 的不算;没配置的(别的库残留)不算。
    #[test]
    fn elsewhere_running_counts_only_configured_tunnels_not_held_here() {
        use mullion_store::{OtherTunnel, RemoteTunnelState as R};
        let rec = |id: u64| TunnelRecord {
            id: TunnelId(id),
            session_id: SessionId(1),
            listen_port: 3306,
            name: String::new(),
            note: String::new(),
            autostart: false,
            kind: mullion_store::TunnelKind::Dynamic,
        };
        let other = |id: u64, state: R| OtherTunnel {
            tunnel: TunnelId(id),
            state,
            links_host_sshd: false,
            pid: 1,
            started_at: 0,
            instance: String::new(),
        };
        let records = [rec(1), rec(2), rec(3)];
        let local = [(TunnelId(1), TunnelState::Failed("x".into()))];
        let others = [
            other(1, R::Running),
            other(2, R::Running),
            other(3, R::Connecting),
            other(9, R::Running),
        ];
        assert_eq!(elsewhere_running(&records, &local, &others), 1);
    }

    /// 跌进失败态播一次,之后连报三次都不再播。
    ///
    /// 自证会变红:把 `failure_announcement` 改成「只看 `next` 是不是
    /// `Failed`」,下面那三次就都会返回 `Some`。
    #[test]
    fn entering_failed_state_announces_once_not_every_report() {
        let failed = TunnelState::Failed("端口被占".into());
        assert_eq!(
            failure_announcement(&TunnelState::Running, &failed).as_deref(),
            Some("端口被占"),
            "跌进失败态必须播报,且带上根因"
        );
        for _ in 0..3 {
            assert_eq!(
                failure_announcement(&failed, &failed),
                None,
                "已经在失败态了就别再播 —— 健康探测每 2 秒就会来一次"
            );
        }
        // 换了一条失败原因也不重播:用户已经知道这条隧道挂了,
        // 详细根因在列表行里写着。
        assert_eq!(
            failure_announcement(&failed, &TunnelState::Failed("别的原因".into())),
            None
        );
        assert_eq!(
            failure_announcement(&reconnecting(), &TunnelState::Running),
            None
        );
    }

    /// D3 的守护。删会话必须停掉它名下**正在跑**的隧道,且**只**停这些。
    ///
    /// 这是安全属性:会话一删,那些隧道在界面上就再也找不到了,而本机端口还
    /// listen 着 —— 用户以为关掉的通路仍然开着,且没有任何办法关掉它。
    ///
    /// 自证会变红:把实现里的 `filter` 去掉(会连没启动的一起「停」,返回值
    /// 多出 `TunnelId(2)`),或把 `tunnels_referencing` 换成全表(会多出
    /// 别的会话的 `TunnelId(3)`)。
    #[test]
    fn deleting_a_session_stops_exactly_its_running_tunnels() {
        fn rec(id: u64, session: u64) -> TunnelRecord {
            TunnelRecord {
                id: TunnelId(id),
                session_id: SessionId(session),
                listen_port: 3306,
                name: String::new(),
                note: String::new(),
                autostart: false,
                kind: mullion_store::TunnelKind::Local {
                    target_host: "db".into(),
                    target_port: 3306,
                    expose: false,
                },
            }
        }
        let tunnels = vec![rec(1, 7), rec(2, 7), rec(3, 8)];
        let running = vec![
            (TunnelId(1), TunnelState::Running),
            (TunnelId(3), TunnelState::Running),
        ];
        assert_eq!(
            tunnels_to_stop_on_session_delete(SessionId(7), &tunnels, &running),
            vec![TunnelId(1)],
            "只停这条会话名下、且确实在跑的那些"
        );
        assert!(tunnels_to_stop_on_session_delete(SessionId(9), &tunnels, &running).is_empty());
    }

    /// F401 复核 2.1:库里没了的在跑隧道一律停;库里还在的、库里有但没在跑的都不碰。
    ///
    /// 自证会变红:把 `!records...any(..)` 的 `!` 去掉(返回 `[1]` 而非 `[3]`);
    /// 或改成遍历 `records`(多出没在跑的 2、漏掉 3)。
    #[test]
    fn a_running_tunnel_whose_record_is_gone_is_stopped() {
        fn rec(id: u64) -> TunnelRecord {
            TunnelRecord {
                id: TunnelId(id),
                session_id: SessionId(7),
                listen_port: 3306,
                name: String::new(),
                note: String::new(),
                autostart: false,
                kind: mullion_store::TunnelKind::Local {
                    target_host: "db".into(),
                    target_port: 3306,
                    expose: false,
                },
            }
        }
        let records = vec![rec(1), rec(2)];
        let running = vec![
            (TunnelId(1), TunnelState::Running),
            (TunnelId(3), TunnelState::Connecting),
        ];
        assert_eq!(
            running_but_gone_from_store(&running, &records),
            vec![TunnelId(3)]
        );
        assert!(running_but_gone_from_store(&running[..1], &records).is_empty());
        assert_eq!(
            running_but_gone_from_store(&running, &[]),
            vec![TunnelId(1), TunnelId(3)],
            "库整个空了(导入了一份没有隧道的包)= 全停"
        );
    }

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

    /// F402:隐藏隧道在运行表里时,状态栏读数不变(连它断了也不变红)。
    ///
    /// 自证会变红:去掉 `indicator_states` 里的 `!id.is_hidden()`。
    #[test]
    fn a_hidden_tunnel_in_the_running_table_does_not_change_the_status_bar() {
        let hidden = TunnelId::hidden_for("u@h:22");
        let plain = vec![(TunnelId(1), TunnelState::Running)];
        let mut with_hidden = plain.clone();
        with_hidden.push((hidden, TunnelState::Running));
        let before = indicator(&indicator_states(&plain), 1, 0, 0);
        assert_eq!(indicator(&indicator_states(&with_hidden), 1, 0, 0), before);
        with_hidden[1].1 = TunnelState::Failed("断了".into());
        assert_eq!(
            indicator(&indicator_states(&with_hidden), 1, 0, 0),
            before,
            "Windows 连接断开不该把隧道格染红"
        );
        assert_eq!(before.unwrap().text, "隧道 1/1");
    }

    /// F402:隐藏隧道照常发布(带联动位原样),别的实例才看得见同一节点已有连接。
    #[test]
    fn a_hidden_tunnel_is_still_published_for_other_instances() {
        use mullion_store::RemoteTunnelState as R;
        let hidden = TunnelId::hidden_for("u@h:22");
        let snap = vec![
            (TunnelId(1), TunnelState::Running),
            (hidden, TunnelState::Running),
        ];
        assert_eq!(
            publishable(&snap, |_| false),
            vec![
                (TunnelId(1), R::Running, false),
                (hidden, R::Running, false)
            ]
        );
    }

    /// 「本机目标连不上」只在隧道**运行中**时有意义:一旦掉线重连/停止,那条
    /// 提示就过期了 —— 重连回来之后是否仍连不上,要等下一次回连重新报。
    ///
    /// 自证会变红:去掉 `set_state` 里的清除 → 最后一条断言红(提示挂到下一次
    /// 回连成功为止,而一条没人连的隧道可能永远等不到)。
    #[test]
    fn a_target_fault_lives_only_while_the_tunnel_is_running() {
        let mut live = BTreeMap::new();
        live.insert(TunnelId(1), TunnelState::Running);
        let mut faults = TargetFaults::default();

        assert!(faults.set(TunnelId(1), Some("连不上".into()), |id| live
            .contains_key(&id)));
        assert_eq!(faults.snapshot(), vec![(TunnelId(1), "连不上".to_string())]);
        assert!(
            !faults.set(TunnelId(9), Some("x".into()), |id| live.contains_key(&id)),
            "已停掉的隧道,在途上报必须丢弃"
        );
        assert!(
            faults.set(TunnelId(1), None, |id| live.contains_key(&id)),
            "恢复要清掉"
        );
        assert!(faults.snapshot().is_empty());

        faults.set(TunnelId(1), Some("连不上".into()), |id| {
            live.contains_key(&id)
        });
        faults.on_state(TunnelId(1), &TunnelState::Running);
        assert_eq!(faults.snapshot().len(), 1, "仍在运行中:提示留着");
        let recon = TunnelState::Reconnecting {
            attempt: 1,
            retry_in: std::time::Duration::from_secs(1),
        };
        faults.on_state(TunnelId(1), &recon);
        assert!(faults.snapshot().is_empty(), "离开运行中:提示作废");
    }

    /// 一条拨 `127.0.0.1:1`(必然拒绝)的 `-D` 隧道:只为拿到一个真 `TunnelHandle`。
    /// 须在 tokio 运行时里调(`spawn_tunnel` 内部 `tokio::spawn`)。
    async fn dummy_handle() -> TunnelHandle {
        use std::sync::{Arc, Mutex};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let known = Arc::new(Mutex::new(mullion_ssh::known_hosts::KnownHosts::new()));
        let dial = mullion_ssh::tunnel::TunnelDial {
            routes: mullion_ssh::route_pick::single(mullion_ssh::config::SshConfig {
                host: "127.0.0.1".into(),
                port: 1,
                user: "u".into(),
                auth: mullion_ssh::config::AuthMethod::Password("x".into()),
                cols: 80,
                rows: 24,
                term: "xterm-256color".into(),
                hops: Vec::new(),
            }),
            ledger: Default::default(),
            first_policy: Arc::new(mullion_ssh::known_hosts::TofuAccept::new(known.clone())),
            retry_policy: Arc::new(mullion_ssh::known_hosts::TofuAccept::new(known)),
        };
        mullion_ssh::tunnel::spawn_tunnel(
            mullion_ssh::tunnel::Forward::Dynamic { listener },
            dial,
            Arc::new(|_| {}),
        )
    }

    /// F401:停止时把句柄和凭据一起交出去 —— 收尾任务要等句柄真结束才 release。
    #[tokio::test]
    async fn stopping_hands_back_the_handle_and_its_token() {
        let mut rt = TunnelRuntime::default();
        let mut ledger = crate::host_sshd::Ledger::default();
        let tok = ledger.issue(TunnelId(1));
        assert!(rt
            .insert(TunnelId(1), dummy_handle().await, Some(tok))
            .is_none());
        assert!(
            rt.links_host_sshd(TunnelId(1)),
            "带凭据 = 联动,要发布给别的实例"
        );
        let r = rt.stop(TunnelId(1)).expect("在表里就必须交回");
        assert_eq!(r.token, Some(tok));
        assert!(rt.stop(TunnelId(1)).is_none());
    }

    /// F401:同 id 重复 insert 把旧的(连同凭据)交回,不再静默丢弃。
    #[tokio::test]
    async fn inserting_over_a_live_id_hands_back_the_old_one() {
        let mut rt = TunnelRuntime::default();
        let mut ledger = crate::host_sshd::Ledger::default();
        let tok = ledger.issue(TunnelId(1));
        let _ = rt.insert(TunnelId(1), dummy_handle().await, Some(tok));
        let old = rt
            .insert(TunnelId(1), dummy_handle().await, None)
            .expect("旧的必须交回");
        assert_eq!(old.token, Some(tok));
    }

    /// F401 复核 F-1:同一条隧道停了马上再启,旧一轮的 Failed 晚到,**不许**
    /// 动新一轮的凭据。release 认的是 sink 闭包按轮捕获的那张凭据,不是按 id
    /// 从表里取 —— 按 id 取的话旧 Failed 会把新一轮的凭据拿走 release,新隧道
    /// 还在跑 sshd 就被停了。
    ///
    /// 自证会变红:把 `token_to_release` 改成不看状态恒返回 `token`(第一条
    /// 非 Failed 断言红)。
    #[test]
    fn a_late_failed_from_the_old_round_cannot_release_the_new_rounds_token() {
        let failed = TunnelState::Failed("x".into());
        let mut ledger = crate::host_sshd::Ledger::default();
        let old = ledger.issue(TunnelId(1));
        // 用户点停止:收尾任务 release 旧凭据。
        assert!(ledger.release(old));
        // 马上再启:新一轮。
        let new = ledger.issue(TunnelId(1));
        // 旧监管任务在停止信号之后才发 Failed —— 它的 sink 捕获的是 `old`。
        let late = token_to_release(&failed, Some(old));
        assert_eq!(late, Some(old), "Failed 必须交出本轮的凭据");
        assert!(!ledger.release(old), "旧凭据重复 release 必须是空操作");
        assert_eq!(ledger.live(), 1, "新一轮的凭据被旧 Failed 误减了");
        // 只有 Failed 才 release;没有凭据(普通隧道)什么都不交。
        assert_eq!(token_to_release(&TunnelState::Running, Some(new)), None);
        assert_eq!(token_to_release(&TunnelState::Stopped, Some(new)), None);
        assert_eq!(token_to_release(&failed, None), None);
        assert_eq!(token_to_release(&failed, Some(new)), Some(new));
    }

    #[test]
    fn stale_state_for_a_removed_tunnel_is_dropped() {
        let mut rt = TunnelRuntime::default();
        assert!(
            rt.set_state(TunnelId(1), TunnelState::Running).is_none(),
            "已停止/已删除的隧道,在途状态必须丢弃而不是凭空建一条"
        );
        assert!(rt.state(TunnelId(1)).is_none());
        assert!(rt.snapshot().is_empty());
    }
}
