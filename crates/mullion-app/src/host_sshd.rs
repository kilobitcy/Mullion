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
    pub sshd_running: bool,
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

pub fn verdict(f: Facts) -> Verdict {
    if !f.claimed || f.own_live + f.others_live > 0 {
        return Verdict::Keep;
    }
    if f.sshd_running {
        Verdict::StopAndUnclaim
    } else {
        Verdict::Unclaim
    }
}

/// F338 读到的别的实例的隧道里,有几条是联动 sshd 且不是 Failed。
/// `linked` 是本机库里勾了联动的隧道 id 集合(几个实例共用同一个库)。
pub fn others_live(
    others: &[mullion_store::OtherTunnel],
    linked: &std::collections::BTreeSet<TunnelId>,
) -> usize {
    others
        .iter()
        .filter(|o| {
            linked.contains(&o.tunnel) && o.state != mullion_store::RemoteTunnelState::Failed
        })
        .count()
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
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_SERVICE_ALREADY_RUNNING};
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

    pub fn is_running() -> bool {
        let Ok((_m, s)) = open(SERVICE_QUERY_STATUS) else {
            return false;
        };
        let mut st: SERVICE_STATUS = unsafe { std::mem::zeroed() };
        unsafe { QueryServiceStatus(s.0, &mut st) != 0 && st.dwCurrentState == SERVICE_RUNNING }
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

pub fn is_running() -> bool {
    #[cfg(windows)]
    {
        scm::is_running()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            sshd_running,
            own_live,
            others_live,
        }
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
        let o = |id, state| OtherTunnel {
            tunnel: TunnelId(id),
            state,
            pid: 1,
            started_at: 0,
            instance: "x".into(),
        };
        let linked = [TunnelId(1), TunnelId(2)].into_iter().collect();
        let others = [
            o(1, S::Running),
            o(2, S::Failed),
            o(3, S::Running),
            o(1, S::Reconnecting),
        ];
        assert_eq!(others_live(&others, &linked), 2);
    }
}
