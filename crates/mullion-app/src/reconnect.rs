//! F128:断线自动重连的**判据层**。
//!
//! 这里只有纯函数 —— 拨号本身要真网络,但「拨不拨、拨哪条、等多久、
//! 什么时候放弃」全都能在无头容器里单测。

use std::time::Duration;

use mullion_core::layout::PaneId;
use mullion_ssh::config::SshConfig;
use mullion_ssh::route_pick::RouteCand;

use crate::shell::workspace::PaneStatus;

/// 这一帧要为哪些 host 发起重拨。
///
/// **按 host 去重**:adr-009 下一条连接承载多个 pane,4 块分屏一起断时
/// 拨 4 次等于 4 次认证 + 远端 4 条登录记录。
/// `in_flight` 是已经在拨的 host,重复发起会让帧循环每秒拨几十次。
pub fn hosts_to_redial(panes: &[(PaneId, usize, PaneStatus)], in_flight: &[usize]) -> Vec<usize> {
    let mut seen: Vec<usize> = Vec::new();
    for (_, host_ix, status) in panes {
        if *status != PaneStatus::Reconnecting {
            continue;
        }
        if in_flight.contains(host_ix) || seen.contains(host_ix) {
            continue;
        }
        seen.push(*host_ix);
    }
    seen
}

/// 一次重连成功之后,这条 host 上**没换到新 channel** 的那些 pane 里,哪些要
/// 补一次重拨(置回 `Reconnecting`,下一帧由 `hosts_to_redial` 收走)。
///
/// 为什么会有"漏网的":`spawn_reconnect` 是按**发起那一刻**已经翻成
/// `Reconnecting` 的 pane 去开 channel 的。而 adr-009 下一条连接承载多块分屏,
/// 各 pane 的 `rx` 不保证同一帧关闭(reader task 各自独立,缓冲里积压的字节还要
/// 先排空)。于是 A 先翻、带着 A 去拨号,B 慢了几帧才翻 —— 拨回来的 channel 里
/// 没有 B 的份,B 手里攥的还是那条已经死掉的旧 channel:输入静默丢失(按项目
/// 惯例 `let _ = pty.write(..)`),而标题条上它看起来一切正常。
///
/// **只捞 `Live`**:`Reconnecting` 的下一帧本来就会被 `hosts_to_redial` 收走,
/// 不用在这里动;`Disconnected` 一律不碰 —— 那是用户敲 `exit` 或者重试到顶
/// 放弃的终态,把它拉回来等于替用户决定"你还想连着"。
///
/// 判据成立的前提:重连只由 `rx_closed_action(transport_alive == false)` 触发,
/// 也就是**整条传输层**死了。传输层死了,这条 host 上的每一条 channel 都死了,
/// 所以"没换到新 channel 的 `Live` pane"必然是攥着死 channel 的。
pub fn strays_after_reconnect(
    panes: &[(PaneId, usize, PaneStatus)],
    host_ix: usize,
    attached: &[PaneId],
) -> Vec<PaneId> {
    panes
        .iter()
        .filter(|(id, ix, status)| {
            *ix == host_ix && *status == PaneStatus::Live && !attached.contains(id)
        })
        .map(|(id, _, _)| *id)
        .collect()
}

/// 第 `attempt` 次重试前该等多久(`attempt` 从 1 开始,同
/// `mullion_ssh::tunnel::backoff_delay` 的约定)。`None` = 到顶,放弃。
///
/// 直接转发隧道那套表(`mullion_ssh::tunnel::backoff_delay`):两套退避会在
/// 同一条链路抖动时互相打架,用户看到的"多久重试一次"也会因为断的是隧道还是
/// 终端而不同。
pub fn delay_for(attempt: u32) -> Option<Duration> {
    mullion_ssh::tunnel::backoff_delay(attempt)
}

/// 喂进 emulator 的那一行屏内提示(§7.3)。
///
/// **不做倒计时**:那要在帧循环里再引一个 deadline,正是 spec §1 修订一要
/// 避免的东西(同 `automation_status` 不做定时淡出)。前后各一个 `\r\n`:
/// 前面那个保证不覆盖远端最后一行输出,后面那个让重连成功后的新输出从行首开始。
pub fn notice_bytes(attempt: u32, delay: Duration) -> Vec<u8> {
    format!(
        "\r\n[Mullion] 连接已断开,第 {attempt} 次重连将在 {} 秒后开始…\r\n",
        delay.as_secs().max(1)
    )
    .into_bytes()
}

/// 退避到顶、放弃重连时喂进 emulator 的那一行提示。同 `notice_bytes`:纯文本
/// + 前后各一个 `\r\n`,不做倒计时。
///
/// **必须是普通字符串字面量**,不是手工 hex 转义的 `b"..."`——那种写法全文件
/// 只有一处,内容靠旁边注释反推,字节和注释谁也不校验谁;日后改文案的人
/// 很可能只改了注释、忘了转 hex,现象是「注释说一套、屏幕显示另一套」。
pub fn give_up_notice_bytes() -> Vec<u8> {
    "\r\n[Mullion] 重连失败次数过多,已停止重试。\r\n"
        .to_owned()
        .into_bytes()
}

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

    /// 当前线路的 `host:port` —— `HostConn::addr` 的来源(格式同首次连接时的构造)。
    /// 重连换了线路后标题地址据此跟着变。
    pub fn current_addr(&self) -> Option<String> {
        self.current_cfg().map(|c| format!("{}:{}", c.host, c.port))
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

#[cfg(test)]
mod tests {
    use super::*;

    /// F128:**按 host 分组**。adr-009 说一条 SSH 连接承载多个 pane,
    /// 4 块分屏挂在同一台机器上时,链路一死是 4 块一起报 `Reconnecting` ——
    /// 每块各拨一次就是 4 条连接、4 次认证,对高延迟代理链路是纯浪费,
    /// 而且远端会看到 4 次登录。
    ///
    /// 自证会变红:把 `hosts_to_redial` 里的去重(`seen`)删掉。
    #[test]
    fn all_panes_of_one_host_share_a_single_redial() {
        let panes = [
            (PaneId(1), 0usize, PaneStatus::Reconnecting),
            (PaneId(2), 0, PaneStatus::Reconnecting),
            (PaneId(3), 1, PaneStatus::Reconnecting),
            (PaneId(4), 0, PaneStatus::Live),
        ];
        assert_eq!(hosts_to_redial(&panes, &[]), vec![0, 1]);
    }

    /// F128:已经在途的那条不再发起 —— 不然每一帧都会再拨一次
    /// (帧循环 60fps,一秒六十条连接)。
    ///
    /// 自证会变红:把 `hosts_to_redial` 里 `in_flight.contains` 那一句删掉。
    #[test]
    fn a_redial_already_in_flight_is_not_started_again() {
        let panes = [(PaneId(1), 0usize, PaneStatus::Reconnecting)];
        assert!(hosts_to_redial(&panes, &[0]).is_empty());
    }

    /// F128:只有 `Reconnecting` 才拨。`Disconnected`(用户敲了 `exit`)
    /// 去拨的话,用户永远退不出登录。
    #[test]
    fn disconnected_panes_are_never_redialed() {
        let panes = [
            (PaneId(1), 0usize, PaneStatus::Disconnected),
            (PaneId(2), 1, PaneStatus::Live),
        ];
        assert!(hosts_to_redial(&panes, &[]).is_empty());
    }

    /// F128 竞态:重连拨回来的 channel 里没份的那些 pane 要补一次重拨。
    ///
    /// adr-009 下一条连接承载多块分屏,各 pane 的 `rx` 不保证同一帧关闭 ——
    /// A 先翻 `Reconnecting`、带着 A 去拨号,B 慢几帧才翻,拨回来的 channel 里
    /// 就没有 B 的份。不补的话 B 攥着一条死 channel:输入静默丢失(项目惯例是
    /// `let _ = pty.write(..)`),而标题条上它看起来一切正常。
    ///
    /// 自证会变红:把 `strays_after_reconnect` 的函数体改成 `Vec::new()`。
    #[test]
    fn a_pane_that_missed_the_redial_gets_picked_up_again() {
        let panes = [
            (PaneId(1), 0usize, PaneStatus::Live), // 换到新 channel 上了
            (PaneId(2), 0, PaneStatus::Live),      // 慢了一步,没赶上这次拨号
            (PaneId(3), 1, PaneStatus::Live),      // 另一台机器,不关这次的事
        ];
        assert_eq!(
            strays_after_reconnect(&panes, 0, &[PaneId(1)]),
            vec![PaneId(2)]
        );
    }

    /// F128:`Disconnected` 一律不碰 —— 那是用户敲了 `exit`(或者重试到顶
    /// 放弃)的终态。捞回来等于替用户决定「你还想连着」,他就永远退不出登录,
    /// 正是 `rx_closed_action` 那条红线要防的现象。
    ///
    /// `Reconnecting` 也不用捞:下一帧 `hosts_to_redial` 本来就会收走它,
    /// 在这里重复置位只是无用功。
    ///
    /// 自证会变红:把 `strays_after_reconnect` 里的 `== PaneStatus::Live`
    /// 换成 `!= PaneStatus::Disconnected`(会多捞 `Reconnecting`),
    /// 或者换成 `true`(连用户 exit 的那块也捞)。
    #[test]
    fn a_pane_the_user_exited_is_never_dragged_back_into_reconnecting() {
        let panes = [
            (PaneId(1), 0usize, PaneStatus::Disconnected),
            (PaneId(2), 0, PaneStatus::Reconnecting),
        ];
        assert!(
            strays_after_reconnect(&panes, 0, &[]).is_empty(),
            "只该捞 Live:Disconnected 是用户的决定,Reconnecting 下一帧自会被收走"
        );
    }

    /// F128:退避表直接用隧道那套(`mullion_ssh::tunnel::backoff_delay`),
    /// 不另写一份 —— 两套退避策略会在同一条链路抖动时互相打架,而且用户
    /// 看到的"多久重试一次"会因为断的是隧道还是终端而不同。
    ///
    /// 自证会变红:把 `delay_for` 改成返回一个常量 `Duration`。
    #[test]
    fn backoff_is_the_same_table_as_tunnels() {
        for attempt in 0..8 {
            assert_eq!(
                delay_for(attempt),
                mullion_ssh::tunnel::backoff_delay(attempt),
                "第 {attempt} 次的退避不一致"
            );
        }
    }

    /// F128:屏内提示是**一行**,喂进 emulator 当普通输出。做倒计时的话要在
    /// 帧循环里再引一个 deadline,正是 spec §1 修订一要避免的东西
    /// (同 `automation_status` 不做定时淡出)。
    #[test]
    fn the_in_screen_notice_is_one_line_of_plain_output() {
        let s = String::from_utf8(notice_bytes(2, std::time::Duration::from_secs(4))).unwrap();
        assert!(s.starts_with("\r\n"), "另起一行,不覆盖远端最后那行输出");
        assert!(s.ends_with("\r\n"));
        assert_eq!(s.matches('\n').count(), 2, "只有一行正文");
        assert!(s.contains("第 2 次"), "实际:{s:?}");
        assert!(s.contains("4"), "要告诉用户等多久,实际:{s:?}");
    }

    /// F128:退避到顶、放弃重连时的屏内提示,同样是**一行**纯文本输出
    /// (同 `notice_bytes`)。
    #[test]
    fn the_give_up_notice_is_one_line_of_plain_output() {
        let s = String::from_utf8(give_up_notice_bytes()).unwrap();
        assert!(s.starts_with("\r\n"), "另起一行,不覆盖远端最后那行输出");
        assert!(s.ends_with("\r\n"));
        assert_eq!(s.matches('\n').count(), 2, "只有一行正文");
        assert!(
            s.contains("重连失败"),
            "要让用户知道已经放弃重试,实际:{s:?}"
        );
    }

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

    /// F412 §3:知道原指纹时,重连在整份冻结列表上重选,且每条带着
    /// 冻结列表里的下标(选中后据此写回 `current`)。
    #[test]
    fn with_a_known_fingerprint_every_frozen_route_is_a_redial_candidate() {
        let f = FrozenRoutes::new(
            vec![rc("直连", "a"), rc("经「J」", "b")],
            1,
            Some("SHA256:X".into()),
        );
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
        let f = FrozenRoutes::new(
            vec![rc("直连", "a"), rc("经「J」", "b")],
            1,
            Some("SHA256:X".into()),
        );
        assert_eq!(f.expect_for(1), None);
        assert_eq!(f.expect_for(0).as_deref(), Some("SHA256:X"));
    }

    /// 重连换了线路之后,「当前线路」读点(F230 同机判断、F402 节点键、标题地址)
    /// 跟着变。
    #[test]
    fn landing_on_another_route_moves_the_current_config() {
        let mut f = FrozenRoutes::new(
            vec![rc("直连", "a"), rc("经「J」", "b")],
            0,
            Some("SHA256:X".into()),
        );
        assert_eq!(f.current_cfg().unwrap().host, "a");
        f.landed(1, Some("SHA256:X".into()));
        assert_eq!(f.current(), 1);
        assert_eq!(f.current_cfg().unwrap().host, "b");
    }

    /// F412:重连换线路后标题地址取自落地那条,不是原线路。
    ///
    /// 自证会变红:让 `current_addr` 读 `routes[0]` 而不是 `current_cfg()`。
    #[test]
    fn the_address_follows_the_route_the_reconnect_landed_on() {
        let mut f = FrozenRoutes::new(
            vec![rc("直连", "a"), rc("经「J」", "b")],
            0,
            Some("SHA256:X".into()),
        );
        assert_eq!(f.current_addr().as_deref(), Some("a:22"));
        f.landed(1, None);
        assert_eq!(f.current_addr().as_deref(), Some("b:22"));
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
}
