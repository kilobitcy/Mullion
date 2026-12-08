//! F401:远程转发隧道联动本机 OpenSSH 服务(Windows)。
//!
//! 三块:
//! - 纯逻辑(`Ledger`/`verdict`):全平台编译、全平台测试;
//! - 标记文件(认领 / 危险确认):只在本机配置目录,**不进迁移包和云备份**
//!   (`mullion_store::portable::TOP_LEVEL_FILES` 只收 sessions/settings/known_hosts);
//! - SCM 调用:`#[cfg(windows)]`,其余平台一律报「仅 Windows 支持」。
//!
//! 关闭顺序是硬约束(实测 E2/E3):停 sshd **不会**断开已有会话,只有断隧道才断。
//! 所以 sshd 只在隧道的收尾任务结束**之后**才停,见 app.rs 的 `HostSshdRelease`。

use std::collections::BTreeMap;
use std::path::Path;

use mullion_store::TunnelId;

/// 一次「联动启动」的凭据。用它来 release,而不是用隧道 id:
/// 同一条隧道停了马上再启,旧一轮的收尾晚到时不会误减新一轮的计数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Token(u64);

#[derive(Debug, Default)]
pub struct Ledger {
    next: u64,
    live: BTreeMap<Token, TunnelId>,
}

impl Ledger {
    pub fn issue(&mut self, tunnel: TunnelId) -> Token {
        self.next += 1;
        let t = Token(self.next);
        self.live.insert(t, tunnel);
        t
    }
    /// 第一次 release 返回 true;同一个 token 再 release 返回 false(空操作)。
    pub fn release(&mut self, token: Token) -> bool {
        self.live.remove(&token).is_some()
    }
    /// 本实例此刻还算「开着」的联动隧道数。
    pub fn live(&self) -> usize {
        self.live.len()
    }
}

/// 一次判定的输入。全是已经采集好的事实,不碰 IO。
#[derive(Debug, Clone, Copy)]
pub struct Facts {
    /// `host-sshd.claimed` 标记在不在(= sshd 是 Mullion 启动的)。
    pub claimed: bool,
    pub sshd: SshdState,
    /// 本实例的 `Ledger::live()`。
    pub own_live: usize,
    /// F338 读到的**存活**实例里,联动隧道且状态不是 Failed 的条数。
    pub others_live: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// 什么都不做。
    Keep,
    /// 停 sshd,并删掉认领标记。
    StopAndUnclaim,
    /// sshd 已经不在跑了(比如 Windows 重启过),只删标记。
    Unclaim,
}

/// SCM 报的 sshd 状态。只有 `Stopped` 是「确定没在跑」;启动中 / 停止中 /
/// 查不到一律 `Unknown` —— 当成 Stopped 会删掉认领标记,而 sshd 随后起来就没人认领、
/// 永远不停(复核 R-1)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshdState {
    Running,
    Stopped,
    Unknown,
}

pub fn verdict(f: Facts) -> Verdict {
    if !f.claimed || f.own_live + f.others_live > 0 {
        return Verdict::Keep;
    }
    match f.sshd {
        SshdState::Running => Verdict::StopAndUnclaim,
        SshdState::Stopped => Verdict::Unclaim,
        SshdState::Unknown => Verdict::Keep,
    }
}

/// 停 sshd 失败只报一次(复核 R-2):判定 2/15 秒一轮,失败会一直重试,
/// 每轮都弹错就把状态栏刷满。照 `tunnels::failure_announcement` 的跃迁口径:
/// 首次失败报,停成功 / 标记消失时复位。
#[derive(Debug, Default)]
pub struct StopFailure {
    failed: bool,
}

impl StopFailure {
    /// 记一次失败。返回 true = 这是复位后的第一次,该报给用户。
    pub fn record(&mut self) -> bool {
        !std::mem::replace(&mut self.failed, true)
    }
    pub fn clear(&mut self) {
        self.failed = false;
    }
}

/// F338 读到的别的实例的隧道里,有几条是联动 sshd 且不是 Failed。
/// 「联动」看的是**发布方**自己报的位(复核 R-3),不查本实例内存里的库:
/// 别的实例新建 / 新勾选的联动隧道,本实例的库副本里可能没有或还是未勾选。
pub fn others_live(others: &[mullion_store::OtherTunnel]) -> usize {
    others
        .iter()
        .filter(|o| o.links_host_sshd && o.state != mullion_store::RemoteTunnelState::Failed)
        .count()
}

/// F401 复核 3.1:本实例自己的心跳断档超过宽限期 = 刚从睡眠/休眠里醒(或事件
/// 循环卡过)。整机一起睡的,别的实例的状态文件此刻同样过期,但它们只是还没
/// 轮到续命 —— 这时读别的实例会把活人判死、停掉它们在用的 sshd。
/// 秒数是墙钟(`now_secs`):睡眠期间墙钟一定走,`Instant` 不保证。
pub fn heartbeat_gap_exceeds_grace(last_beat_secs: i64, now_secs: i64) -> bool {
    now_secs.saturating_sub(last_beat_secs) > mullion_store::ALIVE_GRACE_SECS
}

/// F401 复核 3.1:判停 sshd 前「读别的实例」这一步要不要先跳过(本轮 Keep)。
/// - 自己的心跳还停在睡前(心跳还没来得及跑)→ 跳过;
/// - 心跳刚发现过断档(`woke_at_secs`)→ 再跳一个宽限期,等别的实例都续过命。
///
/// 跳过的代价只是 sshd 晚停一会儿;误判的代价是停掉别人在用的 sshd。
pub fn others_unreliable_after_gap(
    last_beat_secs: i64,
    woke_at_secs: Option<i64>,
    now_secs: i64,
) -> bool {
    heartbeat_gap_exceeds_grace(last_beat_secs, now_secs)
        || woke_at_secs
            .is_some_and(|w| now_secs.saturating_sub(w) <= mullion_store::ALIVE_GRACE_SECS)
}

/// `start_tunnel` 遇到联动隧道时的第一步判定。纯函数。
#[derive(Debug, PartialEq, Eq)]
pub enum Gate {
    /// 先弹危险确认框,这次不启动。
    AskConsent,
    /// 自动启动路径一律拒绝(K4)。
    RefuseAuto,
    Proceed,
}

pub fn gate(auto: bool, consented: bool) -> Gate {
    if auto {
        Gate::RefuseAuto
    } else if !consented {
        Gate::AskConsent
    } else {
        Gate::Proceed
    }
}

/// F402:`gate` 的两个输入 `(auto, consented)`。纯函数。
///
/// 「首连策略」与「闸」原先共用 `mode == Auto`,隐藏隧道把二者拆开:它以 `Auto`
/// 发起(不弹 TOFU 框),但闸不按自动路径拒;同意来自 F402 自己的确认框,
/// 不看本机确认标记。普通隧道照旧:`auto` 跟模式走,`consented` 跟标记走。
pub fn host_sshd_gate_inputs(
    id: TunnelId,
    mode: crate::tunnels::StartMode,
    has_consent: bool,
) -> (bool, bool) {
    if id.is_hidden() {
        (false, true)
    } else {
        (mode == crate::tunnels::StartMode::Auto, has_consent)
    }
}

/// 认领标记:存在 = sshd 是 Mullion 启动的。不记录是哪个实例 —— 用 F338 看谁还活着。
pub const CLAIM_FILE: &str = "host-sshd.claimed";
/// 危险确认标记:本机确认过一次就不再问。按机器记,不进同步数据(复核 F3)。
pub const CONSENT_FILE: &str = "host-sshd.consent";

pub fn is_claimed(dir: &Path) -> bool {
    dir.join(CLAIM_FILE).exists()
}
pub fn claim(dir: &Path) -> std::io::Result<()> {
    std::fs::write(dir.join(CLAIM_FILE), b"")
}
pub fn unclaim(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(CLAIM_FILE));
}
pub fn has_consent(dir: &Path) -> bool {
    dir.join(CONSENT_FILE).exists()
}
pub fn give_consent(dir: &Path) -> std::io::Result<()> {
    std::fs::write(dir.join(CONSENT_FILE), b"")
}

/// `start()` 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Started {
    /// 这次是我们启动的 —— 调用方要 `claim()`。
    ByUs,
    /// 原本就在跑。没有认领标记时,它是用户自己的 sshd,永远不停。
    AlreadyRunning,
}

/// 启动失败的原因,文案直接给用户看。
pub fn fault_text(code: u32) -> String {
    match code {
        1060 => "本机没有 sshd 服务:请先以管理员运行 scripts/win-exec/win-setup.ps1".into(),
        5 => "无权启停 sshd:请以管理员重跑 win-setup.ps1(系统更新可能重置了服务权限)".into(),
        c => format!("启动 sshd 失败(Windows 错误 {c})"),
    }
}

#[cfg(windows)]
mod scm {
    use windows_sys::Win32::Foundation::{
        GetLastError, ERROR_ACCESS_DENIED, ERROR_SERVICE_ALREADY_RUNNING,
        ERROR_SERVICE_DOES_NOT_EXIST,
    };
    use windows_sys::Win32::System::Services::*;

    const NAME: &[u16] = &[b's' as u16, b's' as u16, b'h' as u16, b'd' as u16, 0];

    /// 关句柄的守卫,避免每条错误路径都要手写 CloseServiceHandle。
    struct H(SC_HANDLE);
    impl Drop for H {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CloseServiceHandle(self.0) };
            }
        }
    }

    fn open(access: u32) -> Result<(H, H), u32> {
        unsafe {
            let m = H(OpenSCManagerW(
                std::ptr::null(),
                std::ptr::null(),
                SC_MANAGER_CONNECT,
            ));
            if m.0.is_null() {
                return Err(GetLastError());
            }
            let s = H(OpenServiceW(m.0, NAME.as_ptr(), access));
            if s.0.is_null() {
                return Err(GetLastError());
            }
            Ok((m, s))
        }
    }

    pub fn state() -> super::SshdState {
        use super::SshdState;
        let s = match open(SERVICE_QUERY_STATUS) {
            Ok((_m, s)) => s,
            // 服务根本不存在 = 确定没在跑;其余(无权限等)查不准。
            Err(ERROR_SERVICE_DOES_NOT_EXIST) => return SshdState::Stopped,
            Err(_) => return SshdState::Unknown,
        };
        let mut st: SERVICE_STATUS = unsafe { std::mem::zeroed() };
        if unsafe { QueryServiceStatus(s.0, &mut st) } == 0 {
            return SshdState::Unknown;
        }
        match st.dwCurrentState {
            SERVICE_RUNNING => SshdState::Running,
            SERVICE_STOPPED => SshdState::Stopped,
            _ => SshdState::Unknown, // START_PENDING / STOP_PENDING 等
        }
    }

    /// 服务是否存在(F402:区分「没装」与「装了没跑」)。
    pub fn exists() -> Result<bool, u32> {
        match open(SERVICE_QUERY_STATUS) {
            Ok(_) => Ok(true),
            Err(ERROR_SERVICE_DOES_NOT_EXIST) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// 当前用户能否以 START|STOP 打开 sshd(F402 spec §2 第 3 步)。
    /// 拒绝访问 → `Ok(false)`;其余错误(含服务不存在)原样上抛。
    pub fn can_control() -> Result<bool, u32> {
        match open(SERVICE_START | SERVICE_STOP | SERVICE_QUERY_STATUS) {
            Ok(_) => Ok(true),
            Err(ERROR_ACCESS_DENIED) => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub fn start() -> Result<super::Started, u32> {
        let (_m, s) = open(SERVICE_START | SERVICE_QUERY_STATUS)?;
        unsafe {
            if StartServiceW(s.0, 0, std::ptr::null()) != 0 {
                return Ok(super::Started::ByUs);
            }
            match GetLastError() {
                ERROR_SERVICE_ALREADY_RUNNING => Ok(super::Started::AlreadyRunning),
                e => Err(e),
            }
        }
    }

    pub fn stop() -> Result<(), u32> {
        let (_m, s) = open(SERVICE_STOP)?;
        let mut st: SERVICE_STATUS = unsafe { std::mem::zeroed() };
        unsafe {
            if ControlService(s.0, SERVICE_CONTROL_STOP, &mut st) != 0 {
                Ok(())
            } else {
                Err(GetLastError())
            }
        }
    }
}

/// 同步发起启动,不等就绪(复核 F5):sshd 没起好时,回连失败会经 F393 报在隧道行上。
pub fn start() -> Result<Started, String> {
    #[cfg(windows)]
    {
        scm::start().map_err(fault_text)
    }
    #[cfg(not(windows))]
    {
        Err("联动 sshd 仅 Windows 支持".into())
    }
}

pub fn stop() -> Result<(), String> {
    #[cfg(windows)]
    {
        scm::stop().map_err(|c| format!("停止 sshd 失败(Windows 错误 {c})"))
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

/// sshd 服务是否已安装(F402 开启流程探测用)。
pub fn exists() -> Result<bool, String> {
    #[cfg(windows)]
    {
        scm::exists().map_err(|c| format!("查询 sshd 服务失败(Windows 错误 {c})"))
    }
    #[cfg(not(windows))]
    {
        Err("仅 Windows 支持".into())
    }
}

/// 当前用户能否启停 sshd(F402 开启流程探测用)。无权 → `Ok(false)`。
pub fn can_control() -> Result<bool, String> {
    #[cfg(windows)]
    {
        scm::can_control().map_err(|c| format!("查询 sshd 启停权限失败(Windows 错误 {c})"))
    }
    #[cfg(not(windows))]
    {
        Err("仅 Windows 支持".into())
    }
}

pub fn state() -> SshdState {
    #[cfg(windows)]
    {
        scm::state()
    }
    #[cfg(not(windows))]
    {
        SshdState::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    #[test]
    fn can_control_is_windows_only_elsewhere() {
        assert_eq!(can_control().unwrap_err(), "仅 Windows 支持");
    }

    #[test]
    fn a_token_releases_exactly_once() {
        let mut l = Ledger::default();
        let t = l.issue(TunnelId(1));
        assert_eq!(l.live(), 1);
        assert!(l.release(t));
        assert!(
            !l.release(t),
            "同一个 token 第二次 release 必须是空操作(Failed 行上再点停止)"
        );
        assert_eq!(l.live(), 0);
    }

    /// 复核 F2:停了马上再启同一条隧道,旧一轮的 release 晚到,不能误减新一轮。
    #[test]
    fn a_late_release_from_the_previous_round_does_not_touch_the_new_one() {
        let mut l = Ledger::default();
        let old = l.issue(TunnelId(1));
        let new = l.issue(TunnelId(1));
        assert_ne!(old, new);
        assert!(l.release(old));
        assert_eq!(l.live(), 1, "新一轮还开着");
        assert!(l.release(new));
        assert_eq!(l.live(), 0);
    }

    fn f(claimed: bool, sshd_running: bool, own_live: usize, others_live: usize) -> Facts {
        Facts {
            claimed,
            sshd: if sshd_running {
                SshdState::Running
            } else {
                SshdState::Stopped
            },
            own_live,
            others_live,
        }
    }

    /// 复核 R-1:启动中 / 查不到不是「确定没在跑」。删了标记,sshd 随后起来
    /// 就没人认领、永远不停。
    #[test]
    fn an_sshd_we_cannot_pin_down_keeps_its_claim() {
        let unknown = Facts {
            claimed: true,
            sshd: SshdState::Unknown,
            own_live: 0,
            others_live: 0,
        };
        assert_eq!(verdict(unknown), Verdict::Keep);
    }

    /// 复核 R-2:停失败只在复位后的第一次报。
    #[test]
    fn a_stop_failure_is_announced_once_until_cleared() {
        let mut s = StopFailure::default();
        assert!(s.record());
        assert!(!s.record(), "每轮重试都弹错会刷满状态栏");
        s.clear();
        assert!(s.record(), "成功 / 标记消失之后再失败要重新报");
    }

    #[test]
    fn sshd_that_mullion_did_not_start_is_never_stopped() {
        assert_eq!(verdict(f(false, true, 0, 0)), Verdict::Keep);
    }

    #[test]
    fn a_live_linked_tunnel_here_or_elsewhere_keeps_sshd() {
        assert_eq!(verdict(f(true, true, 1, 0)), Verdict::Keep);
        assert_eq!(
            verdict(f(true, true, 0, 1)),
            Verdict::Keep,
            "别的实例还在用,不能误停"
        );
    }

    #[test]
    fn claimed_and_nobody_using_it_is_stopped() {
        assert_eq!(verdict(f(true, true, 0, 0)), Verdict::StopAndUnclaim);
    }

    #[test]
    fn a_stale_claim_on_a_stopped_sshd_is_just_forgotten() {
        assert_eq!(verdict(f(true, false, 0, 0)), Verdict::Unclaim);
        // sshd 没在跑,但有人在用 —— 不删标记(可能正在启动中)
        assert_eq!(verdict(f(true, false, 1, 0)), Verdict::Keep);
    }

    #[test]
    fn claim_and_consent_markers_live_in_the_given_dir() {
        let d = tempfile::tempdir().unwrap();
        assert!(!is_claimed(d.path()));
        claim(d.path()).unwrap();
        assert!(is_claimed(d.path()));
        unclaim(d.path());
        assert!(!is_claimed(d.path()));
        assert!(!has_consent(d.path()));
        give_consent(d.path()).unwrap();
        assert!(has_consent(d.path()));
    }

    /// 两个标记文件都不能被迁移包带走 —— 危险确认按机器记(复核 F3)。
    #[test]
    fn markers_are_not_packed() {
        for name in [CLAIM_FILE, CONSENT_FILE] {
            assert!(
                !mullion_store::portable::TOP_LEVEL_FILES.contains(&name),
                "{name} 进了迁移包"
            );
        }
    }

    /// 复核 F3:迁移包带来的已勾选配置,在没确认过的机器上点启动必须先弹确认。
    #[test]
    fn an_unconsented_machine_is_asked_before_anything_starts() {
        assert_eq!(gate(false, false), Gate::AskConsent);
        assert_eq!(gate(false, true), Gate::Proceed);
    }

    #[test]
    fn autostart_never_brings_up_a_linked_tunnel() {
        assert_eq!(gate(true, true), Gate::RefuseAuto);
        assert_eq!(gate(true, false), Gate::RefuseAuto);
    }

    /// F402:普通隧道的闸输入照旧 —— 自动 = 拒,手动 = 看本机确认标记。
    #[test]
    fn a_plain_tunnel_feeds_the_gate_its_mode_and_the_machine_consent() {
        use crate::tunnels::StartMode;
        let id = TunnelId(7);
        assert_eq!(
            host_sshd_gate_inputs(id, StartMode::Auto, false),
            (true, false)
        );
        assert_eq!(
            host_sshd_gate_inputs(id, StartMode::Auto, true),
            (true, true)
        );
        assert_eq!(
            host_sshd_gate_inputs(id, StartMode::Manual, false),
            (false, false)
        );
        assert_eq!(
            host_sshd_gate_inputs(id, StartMode::Manual, true),
            (false, true)
        );
    }

    /// F402:隐藏隧道虽以 `Auto` 发起(不弹 TOFU),闸不按自动路径拒;
    /// 也不再看本机确认标记 —— F402 自己的确认框就是同意。
    #[test]
    fn a_hidden_tunnel_passes_the_gate_regardless_of_mode_and_marker() {
        use crate::tunnels::StartMode;
        let id = TunnelId::hidden_for("node-a");
        for mode in [StartMode::Auto, StartMode::Manual] {
            for has in [false, true] {
                assert_eq!(host_sshd_gate_inputs(id, mode, has), (false, true));
                let (a, c) = host_sshd_gate_inputs(id, mode, has);
                assert_eq!(gate(a, c), Gate::Proceed);
            }
        }
    }

    #[test]
    fn faults_tell_the_user_what_to_run() {
        assert!(fault_text(1060).contains("win-setup.ps1"));
        assert!(fault_text(5).contains("win-setup.ps1"));
        assert!(fault_text(1234).contains("1234"));
    }

    /// 别的实例里只数「联动且未失败」的:没勾联动的、Failed 的都不该挡停 sshd。
    #[test]
    fn only_linked_and_not_failed_tunnels_elsewhere_count() {
        use mullion_store::{OtherTunnel, RemoteTunnelState as S};
        let o = |id, state, links_host_sshd| OtherTunnel {
            tunnel: TunnelId(id),
            state,
            links_host_sshd,
            pid: 1,
            started_at: 0,
            instance: "x".into(),
        };
        let others = [
            o(1, S::Running, true),
            o(2, S::Failed, true),
            o(3, S::Running, false),
            o(1, S::Reconnecting, true),
            o(4, S::Connecting, true),
        ];
        assert_eq!(others_live(&others), 3);
    }

    /// 复核 3.1:睡醒后本实例先于别的实例续命,不能把它们判死。宽限期写死 45 秒
    /// (不用 `ALIVE_GRACE_SECS`:拿常量断言常量钉不住任何东西)。
    ///
    /// 自证会变红:`>` 换成 `>=`(45 秒那条);去掉 `woke_at_secs` 那一支
    /// (心跳刚跑过、醒后 30 秒那条);`<=` 换成 `<`(醒后整 45 秒那条)。
    #[test]
    fn reading_other_instances_waits_out_a_heartbeat_gap() {
        let t = 1_000_000;
        // 平时:心跳 15 秒一次,不跳。
        assert!(!others_unreliable_after_gap(t - 15, None, t));
        assert!(
            !others_unreliable_after_gap(t - 45, None, t),
            "整 45 秒还算活着"
        );
        // 刚醒、心跳还没跑:自己断档了,跳。
        assert!(others_unreliable_after_gap(t - 46, None, t));
        assert!(others_unreliable_after_gap(t - 3600, None, t));
        // 心跳已经跑过(记下了醒的时刻),宽限期内继续跳,过了才读。
        assert!(others_unreliable_after_gap(t - 1, Some(t - 30), t));
        assert!(others_unreliable_after_gap(t - 1, Some(t - 45), t));
        assert!(!others_unreliable_after_gap(t - 1, Some(t - 46), t));
        assert!(heartbeat_gap_exceeds_grace(t - 46, t));
        assert!(!heartbeat_gap_exceeds_grace(t - 45, t));
    }
}
