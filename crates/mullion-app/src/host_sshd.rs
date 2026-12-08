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
}
