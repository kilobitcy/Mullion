//! F402-C2:开启流程的**纯状态机**。零 IO、零 async、零 UI 类型。
//! 每一步的 IO 由 App 按 `Act` 去做(`win_host`/`win_run`),结果装成 `Ev` 喂回来。

use crate::win_link::{self, Conflict, ExistingCfg, SelfCheck};

/// 自检重试:`NotListening` 每隔 1s 重试,至多 15 次(≈15s)。
pub const SELFCHECK_ATTEMPTS: u32 = 15;
pub const SELFCHECK_INTERVAL_MS: u64 = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnsureMode {
    /// 本机已装配且本节点已登记:不提权。
    Skip,
    /// sshd 已由 Mullion 装配,只给本节点公钥登记(仍需提权)。
    AuthorizeOnly,
    /// 全量装配(装 OpenSSH / 写配置 / 起服务 / 登记公钥)。
    Full,
}

/// `win_host::probe` 读到的本机事实(纯数据,便于单测规划)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WinFacts {
    pub sshd_exists: bool,
    pub sshd_running: bool,
    /// `sshd_config` 里有 `# mullion-win BEGIN` 标记(说明配置由 Mullion 装配)。
    pub cfg_marker: bool,
    /// 本机 `%LOCALAPPDATA%\mullion-win\authorized-<tag>` 存在(上次提权登记成功时写下)。
    pub authorized_marker: bool,
    /// 当前用户能以 START|STOP 打开 sshd 服务(spec §2 第 3 步;`win-setup.ps1` 的 SDDL 授予)。
    /// 服务不存在时无意义(恒 false)。
    pub can_start_stop: bool,
    /// 主机公钥文件在、但当前(未提权)身份读不了。Win32-OpenSSH 生成它时 ACL 只给
    /// SYSTEM/Administrators,得提权让 `win-setup.ps1` 给当前用户加只读。
    pub host_pub_unreadable: bool,
}

pub fn plan_windows(f: WinFacts) -> Result<EnsureMode, String> {
    if !f.sshd_exists {
        return Ok(EnsureMode::Full);
    }
    // 有标记但无启停权(错误 5):授权被重置了,得全量装配重授 —— 否则联动启停 sshd 必败。
    if f.cfg_marker && !f.can_start_stop {
        return Ok(EnsureMode::Full);
    }
    if f.cfg_marker {
        return Ok(if f.authorized_marker && !f.host_pub_unreadable {
            EnsureMode::Skip
        } else {
            EnsureMode::AuthorizeOnly
        });
    }
    if f.sshd_running {
        return Err(
            "本机已有在用的 OpenSSH 服务,且它不是 Mullion 配置的;为免打断你的使用,不去改它。\
             请先停掉它,或手工按 docs/windows-exec-via-tunnel.md 装配。"
                .into(),
        );
    }
    Ok(EnsureMode::Full)
}

/// 隧道 `Failed` 文案是否「远端拒绝在该端口侦听」。文案来自
/// `mullion_ssh::error::ConnectError::RemoteForwardDenied` 的 Display,有对账测试钉着。
pub fn port_denied(msg: &str) -> bool {
    msg.contains("远端拒绝在端口")
}

/// 用户「取消开启」产出的 Abort 原因。
const CANCELLED: &str = "已取消";

/// 这条 Abort 是不是用户自己取消的(App 据此给提示条而不是错误卡片)。
pub fn is_user_cancel(reason: &str) -> bool {
    reason == CANCELLED
}

/// 这一步该给用户看的阶段提示(Busy toast)。`None` = 不更新(沿用上一条)。
/// 开启要等几十秒到几分钟(首次含 UAC),没有它用户只看见一条三秒就消失的「正在开启」。
pub fn progress_text(act: &Act) -> Option<&'static str> {
    match act {
        Act::EnsureWindows { .. } => Some("正在装配 Windows 端(首次可能要几分钟,等管理员授权窗口)"),
        Act::OpenTunnel { .. } => Some("正在建立隧道…"),
        Act::InstallNode { .. } => Some("正在配置节点…"),
        Act::SelfCheck { .. } => Some("正在自检…"),
        Act::Idle
        | Act::GenNodeKey
        | Act::ProbeWindows
        | Act::CheckNode
        | Act::PrepareHelpers
        | Act::Succeed { .. }
        | Act::Abort { .. } => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub mode: Result<EnsureMode, String>,
    /// 主机公钥文件已存在时的规整串(`ssh-ed25519 <base64>`)。
    pub host_pub: Option<String>,
    /// Mullion 进程的 Windows 用户名(已过 `validate_win_user`)。
    pub win_user: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeCfg {
    pub existing: Option<ExistingCfg>,
    pub listening: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ev {
    NodeKey(Result<String, String>),
    Probed(Result<Probe, String>),
    /// 提权装配(或 Skip)完成,附本机主机公钥。
    WindowsReady(Result<String, String>),
    NodeCfg(Result<NodeCfg, String>),
    HelpersReady(Result<(), String>),
    TunnelRunning,
    /// 隐藏隧道在 Opening 阶段进了 `Failed(文案)`。
    TunnelFailed(String),
    NodeInstalled(Result<(), String>),
    SelfChecked(SelfCheck),
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    Idle,
    GenNodeKey,
    ProbeWindows,
    EnsureWindows {
        mode: EnsureMode,
        /// 自检判「公钥未登记」后的再授权:`win_host::ensure` 锁内重探时不得降成 Skip。
        reauth: bool,
    },
    CheckNode,
    PrepareHelpers,
    OpenTunnel {
        port: u16,
    },
    /// 带上已定的端口、Windows 用户名、主机公钥,App 交给 `win_run::install`。
    InstallNode {
        port: u16,
        win_user: String,
        host_pub: String,
    },
    SelfCheck {
        port: u16,
        delay_ms: u64,
    },
    Succeed {
        port: u16,
    },
    Abort {
        reason: String,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct Ctx {
    pub other_instance_open: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Stage {
    NodeKey,
    Probe,
    /// `after_setup`:冲突检查是装配之后才做的(此前没有主机公钥)。
    Conflict {
        after_setup: bool,
    },
    Ensure {
        reauth: bool,
    },
    Helpers,
    Tunnel {
        idx: usize,
    },
    NodeInstall,
    SelfCheck {
        attempt: u32,
        reauthorized: bool,
    },
    Finished,
}

pub struct Flow {
    stage: Stage,
    mode: EnsureMode,
    win_user: String,
    host_pub: Option<String>,
    ports: Vec<u16>,
    port: u16,
}

impl Flow {
    /// 开始。`other_instance_open` 为真 → 立即 Abort(流程进终态)。
    pub fn start(ctx: Ctx) -> (Flow, Act) {
        let mut f = Flow {
            stage: Stage::NodeKey,
            mode: EnsureMode::Full,
            win_user: String::new(),
            host_pub: None,
            ports: win_link::port_candidates().collect(),
            port: 0,
        };
        if ctx.other_instance_open {
            let a = f.abort("另一个 Mullion 窗口已经开着这个节点的 Windows 连接".into());
            return (f, a);
        }
        (f, Act::GenNodeKey)
    }

    fn abort(&mut self, reason: String) -> Act {
        self.stage = Stage::Finished;
        Act::Abort { reason }
    }

    pub fn is_finished(&self) -> bool {
        self.stage == Stage::Finished
    }

    pub fn on(&mut self, ev: Ev) -> Act {
        if self.stage == Stage::Finished {
            return Act::Idle;
        }
        if ev == Ev::Cancel {
            return self.abort(CANCELLED.into());
        }
        match (self.stage.clone(), ev) {
            (Stage::NodeKey, Ev::NodeKey(r)) => match r {
                // 节点公钥本身只在装配时由 App 带去,状态机只确认它合法
                Ok(k) => match win_link::validate_pubkey(&k) {
                    Ok(_) => {
                        self.stage = Stage::Probe;
                        Act::ProbeWindows
                    }
                    Err(e) => self.abort(format!("节点公钥无效:{e:?}")),
                },
                Err(e) => self.abort(format!("生成节点密钥失败:{e}")),
            },
            (Stage::Probe, Ev::Probed(r)) => match r {
                Err(e) => self.abort(e),
                Ok(p) => match p.mode {
                    Err(msg) => self.abort(msg),
                    Ok(mode) => {
                        self.mode = mode;
                        self.win_user = p.win_user;
                        self.host_pub = p.host_pub;
                        if self.host_pub.is_some() {
                            self.stage = Stage::Conflict { after_setup: false };
                            Act::CheckNode
                        } else {
                            self.stage = Stage::Ensure { reauth: false };
                            Act::EnsureWindows {
                                mode,
                                reauth: false,
                            }
                        }
                    }
                },
            },
            (Stage::Conflict { after_setup }, Ev::NodeCfg(r)) => match r {
                Err(e) => self.abort(format!("读取节点现有配置失败:{e}")),
                Ok(n) => {
                    let hp = self.host_pub.clone().unwrap_or_default();
                    // other_instance_open 已在 start 处理,这里恒 false
                    match win_link::conflict_verdict(n.existing.as_ref(), &hp, n.listening, false) {
                        Conflict::None | Conflict::Stale => {
                            if after_setup {
                                self.stage = Stage::Helpers;
                                Act::PrepareHelpers
                            } else {
                                self.stage = Stage::Ensure { reauth: false };
                                Act::EnsureWindows {
                                    mode: self.mode,
                                    reauth: false,
                                }
                            }
                        }
                        Conflict::OtherWindowsLive => self.abort(
                            "这个节点已经连着另一台 Windows,不去覆盖它;请先在那台上关闭连接".into(),
                        ),
                        Conflict::OtherInstanceOpen => {
                            self.abort("另一个 Mullion 窗口已经开着这个节点的 Windows 连接".into())
                        }
                    }
                }
            },
            (Stage::Ensure { reauth }, Ev::WindowsReady(r)) => match r {
                Err(e) => self.abort(e),
                Ok(hp) => {
                    let first = self.host_pub.is_none();
                    self.host_pub = Some(hp);
                    if reauth {
                        self.stage = Stage::SelfCheck {
                            attempt: 0,
                            reauthorized: true,
                        };
                        Act::SelfCheck {
                            port: self.port,
                            delay_ms: 0,
                        }
                    } else if first {
                        self.stage = Stage::Conflict { after_setup: true };
                        Act::CheckNode
                    } else {
                        self.stage = Stage::Helpers;
                        Act::PrepareHelpers
                    }
                }
            },
            (Stage::Helpers, Ev::HelpersReady(r)) => match r {
                Err(e) => self.abort(format!("准备 Windows 辅助件失败:{e}")),
                Ok(()) => {
                    self.stage = Stage::Tunnel { idx: 0 };
                    self.port = self.ports[0];
                    Act::OpenTunnel { port: self.port }
                }
            },
            (Stage::Tunnel { .. }, Ev::TunnelRunning) => {
                self.stage = Stage::NodeInstall;
                Act::InstallNode {
                    port: self.port,
                    win_user: self.win_user.clone(),
                    host_pub: self.host_pub.clone().unwrap_or_default(),
                }
            }
            (Stage::Tunnel { idx }, Ev::TunnelFailed(msg)) => {
                if port_denied(&msg) && idx + 1 < self.ports.len() {
                    self.stage = Stage::Tunnel { idx: idx + 1 };
                    self.port = self.ports[idx + 1];
                    Act::OpenTunnel { port: self.port }
                } else if port_denied(&msg) {
                    self.abort(format!(
                        "端口 {}~{} 都被占用,没有可用的",
                        self.ports[0],
                        self.ports[self.ports.len() - 1]
                    ))
                } else {
                    self.abort(msg)
                }
            }
            (Stage::NodeInstall, Ev::NodeInstalled(r)) => match r {
                Err(e) => self.abort(format!("节点装配失败:{e}")),
                Ok(()) => {
                    // 本轮已提权登记过公钥(非 Skip)就不再为 KeyNotAuthorized 二次提权
                    self.stage = Stage::SelfCheck {
                        attempt: 0,
                        reauthorized: self.mode != EnsureMode::Skip,
                    };
                    Act::SelfCheck {
                        port: self.port,
                        delay_ms: 0,
                    }
                }
            },
            (
                Stage::SelfCheck {
                    attempt,
                    reauthorized,
                },
                Ev::SelfChecked(c),
            ) => match c {
                SelfCheck::Ok => {
                    self.stage = Stage::Finished;
                    Act::Succeed { port: self.port }
                }
                SelfCheck::NotListening => {
                    if attempt + 1 < SELFCHECK_ATTEMPTS {
                        self.stage = Stage::SelfCheck {
                            attempt: attempt + 1,
                            reauthorized,
                        };
                        Act::SelfCheck {
                            port: self.port,
                            delay_ms: SELFCHECK_INTERVAL_MS,
                        }
                    } else {
                        self.abort("Windows 的 sshd 一直没有开始监听".into())
                    }
                }
                SelfCheck::KeyNotAuthorized if !reauthorized => {
                    self.stage = Stage::Ensure { reauth: true };
                    Act::EnsureWindows {
                        mode: EnsureMode::AuthorizeOnly,
                        reauth: true,
                    }
                }
                SelfCheck::KeyNotAuthorized => {
                    self.abort("登记本节点公钥后仍被 Windows 拒绝".into())
                }
                SelfCheck::HostKeyMismatch => self
                    .abort("节点记录的 Windows 主机指纹与当前不符;请先关闭连接再重新开启".into()),
                SelfCheck::Other(s) => self.abort(format!("自检失败:{s}")),
            },
            // 隧道 Running 之后断了:流程还在 Opening,不终止就永远等下去
            (
                Stage::NodeInstall | Stage::SelfCheck { .. } | Stage::Ensure { reauth: true },
                Ev::TunnelFailed(msg),
            ) => self.abort(format!("隧道已断开:{msg}")),
            // 阶段对不上的事件 = 过期回调
            _ => Act::Idle,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mullion_ssh::error::ConnectError;

    const NODE_PUB: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINi4txAl0f2kFdzZnSvbedotWCWagfp1ALA4VoE0Uwju";
    const HOST_PUB: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINwl3vTwwSXKnMYfTFdoP9rOWW/Xer9L0mbu51wKnu4D";
    const OTHER_PUB: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

    #[test]
    fn progress_text_covers_every_act_variant() {
        let t = |a: Act| progress_text(&a);
        assert!(t(Act::EnsureWindows {
            mode: EnsureMode::Full,
            reauth: false
        })
        .unwrap()
        .contains("管理员授权"));
        assert_eq!(t(Act::OpenTunnel { port: 1 }), Some("正在建立隧道…"));
        assert_eq!(
            t(Act::InstallNode {
                port: 1,
                win_user: "u".into(),
                host_pub: "k".into()
            }),
            Some("正在配置节点…")
        );
        assert_eq!(
            t(Act::SelfCheck {
                port: 1,
                delay_ms: 0
            }),
            Some("正在自检…")
        );
        for a in [
            Act::Idle,
            Act::GenNodeKey,
            Act::ProbeWindows,
            Act::CheckNode,
            Act::PrepareHelpers,
            Act::Succeed { port: 1 },
            Act::Abort { reason: "x".into() },
        ] {
            assert_eq!(progress_text(&a), None, "{a:?}");
        }
    }

    fn ctx() -> Ctx {
        Ctx {
            other_instance_open: false,
        }
    }

    fn probe(mode: EnsureMode, host_pub: Option<&str>) -> Ev {
        Ev::Probed(Ok(Probe {
            mode: Ok(mode),
            host_pub: host_pub.map(String::from),
            win_user: "alice".into(),
        }))
    }

    fn no_cfg() -> Ev {
        Ev::NodeCfg(Ok(NodeCfg {
            existing: None,
            listening: false,
        }))
    }

    fn foreign_cfg(listening: bool) -> Ev {
        Ev::NodeCfg(Ok(NodeCfg {
            existing: Some(ExistingCfg {
                port: 2222,
                host_pub_fp: win_link::host_pub_fp(OTHER_PUB),
            }),
            listening,
        }))
    }

    /// 推到 NodeInstalled(Ok) 之后(下一动作为首个 SelfCheck)。探测结论 Skip。
    fn up_to_installed(f: &mut Flow) -> Act {
        up_to_installed_via(f, EnsureMode::Skip)
    }

    /// 同上,探测结论为 `mode`(主机公钥探测时已在)。
    fn up_to_installed_via(f: &mut Flow, mode: EnsureMode) -> Act {
        f.on(Ev::NodeKey(Ok(NODE_PUB.into())));
        f.on(probe(mode, Some(HOST_PUB)));
        f.on(no_cfg());
        f.on(Ev::WindowsReady(Ok(HOST_PUB.into())));
        f.on(Ev::HelpersReady(Ok(())));
        f.on(Ev::TunnelRunning);
        f.on(Ev::NodeInstalled(Ok(())))
    }

    #[test]
    fn happy_path_full_install_reaches_succeed() {
        let (mut f, a) = Flow::start(ctx());
        assert_eq!(a, Act::GenNodeKey);
        assert_eq!(f.on(Ev::NodeKey(Ok(NODE_PUB.into()))), Act::ProbeWindows);
        assert_eq!(
            f.on(probe(EnsureMode::Full, None)),
            Act::EnsureWindows {
                mode: EnsureMode::Full,
                reauth: false,
            }
        );
        assert_eq!(f.on(Ev::WindowsReady(Ok(HOST_PUB.into()))), Act::CheckNode);
        assert_eq!(f.on(no_cfg()), Act::PrepareHelpers);
        assert_eq!(
            f.on(Ev::HelpersReady(Ok(()))),
            Act::OpenTunnel { port: 2222 }
        );
        assert_eq!(
            f.on(Ev::TunnelRunning),
            Act::InstallNode {
                port: 2222,
                win_user: "alice".into(),
                host_pub: HOST_PUB.into()
            }
        );
        assert_eq!(
            f.on(Ev::NodeInstalled(Ok(()))),
            Act::SelfCheck {
                port: 2222,
                delay_ms: 0
            }
        );
        assert_eq!(
            f.on(Ev::SelfChecked(SelfCheck::Ok)),
            Act::Succeed { port: 2222 }
        );
        assert!(f.is_finished());
    }

    #[test]
    fn skip_elevation_when_windows_is_already_set_up() {
        let (mut f, _) = Flow::start(ctx());
        f.on(Ev::NodeKey(Ok(NODE_PUB.into())));
        assert_eq!(
            f.on(probe(EnsureMode::Skip, Some(HOST_PUB))),
            Act::CheckNode
        );
        assert_eq!(
            f.on(no_cfg()),
            Act::EnsureWindows {
                mode: EnsureMode::Skip,
                reauth: false,
            }
        );
        // 公钥探测时已有:装配后不再二次 CheckNode
        assert_eq!(
            f.on(Ev::WindowsReady(Ok(HOST_PUB.into()))),
            Act::PrepareHelpers
        );
    }

    /// F-2:首轮装配 `reauth: false`(`win_host::ensure` 锁内重探后可降级免 UAC);
    /// 只有自检判「公钥未登记」后的那次才 `reauth: true`(重探必说 Skip,不许降)。
    #[test]
    fn first_pass_authorize_only_is_not_marked_as_reauth() {
        let (mut f, _) = Flow::start(ctx());
        f.on(Ev::NodeKey(Ok(NODE_PUB.into())));
        f.on(probe(EnsureMode::AuthorizeOnly, Some(HOST_PUB)));
        assert_eq!(
            f.on(no_cfg()),
            Act::EnsureWindows {
                mode: EnsureMode::AuthorizeOnly,
                reauth: false,
            }
        );
    }

    #[test]
    fn foreign_live_windows_is_refused_before_uac() {
        let (mut f, _) = Flow::start(ctx());
        f.on(Ev::NodeKey(Ok(NODE_PUB.into())));
        assert_eq!(
            f.on(probe(EnsureMode::Full, Some(HOST_PUB))),
            Act::CheckNode
        );
        let a = f.on(foreign_cfg(true));
        assert!(matches!(a, Act::Abort { .. }), "{a:?}");
        // 此后任何事件都不会再冒出 EnsureWindows
        assert_eq!(f.on(Ev::WindowsReady(Ok(HOST_PUB.into()))), Act::Idle);
    }

    #[test]
    fn stale_foreign_config_is_overwritten() {
        let (mut f, _) = Flow::start(ctx());
        f.on(Ev::NodeKey(Ok(NODE_PUB.into())));
        f.on(probe(EnsureMode::Full, Some(HOST_PUB)));
        assert_eq!(
            f.on(foreign_cfg(false)),
            Act::EnsureWindows {
                mode: EnsureMode::Full,
                reauth: false,
            }
        );
    }

    #[test]
    fn fresh_install_checks_conflict_after_setup() {
        let (mut f, _) = Flow::start(ctx());
        f.on(Ev::NodeKey(Ok(NODE_PUB.into())));
        assert_eq!(
            f.on(probe(EnsureMode::Full, None)),
            Act::EnsureWindows {
                mode: EnsureMode::Full,
                reauth: false,
            }
        );
        assert_eq!(f.on(Ev::WindowsReady(Ok(HOST_PUB.into()))), Act::CheckNode);
        // 装配后才判:对方在线 → Abort,不进 PrepareHelpers
        let a = f.on(foreign_cfg(true));
        assert!(matches!(a, Act::Abort { .. }), "{a:?}");
        // 陈旧则继续
        let (mut g, _) = Flow::start(ctx());
        g.on(Ev::NodeKey(Ok(NODE_PUB.into())));
        g.on(probe(EnsureMode::Full, None));
        g.on(Ev::WindowsReady(Ok(HOST_PUB.into())));
        assert_eq!(g.on(foreign_cfg(false)), Act::PrepareHelpers);
    }

    #[test]
    fn other_instance_open_refuses_at_start() {
        let (mut f, a) = Flow::start(Ctx {
            other_instance_open: true,
        });
        assert!(matches!(a, Act::Abort { .. }), "{a:?}");
        assert_eq!(f.on(Ev::NodeKey(Ok(NODE_PUB.into()))), Act::Idle);
        assert_eq!(f.on(Ev::TunnelRunning), Act::Idle);
    }

    #[test]
    fn refuse_plan_aborts_with_its_message() {
        let (mut f, _) = Flow::start(ctx());
        f.on(Ev::NodeKey(Ok(NODE_PUB.into())));
        let a = f.on(Ev::Probed(Ok(Probe {
            mode: Err("不是 Mullion 配置的".into()),
            host_pub: None,
            win_user: "alice".into(),
        })));
        assert_eq!(
            a,
            Act::Abort {
                reason: "不是 Mullion 配置的".into()
            }
        );
    }

    #[test]
    fn port_denied_advances_then_exhausts() {
        let denied = ConnectError::RemoteForwardDenied { port: 2222 }.to_string();
        let (mut f, _) = Flow::start(ctx());
        f.on(Ev::NodeKey(Ok(NODE_PUB.into())));
        f.on(probe(EnsureMode::Skip, Some(HOST_PUB)));
        f.on(no_cfg());
        f.on(Ev::WindowsReady(Ok(HOST_PUB.into())));
        assert_eq!(
            f.on(Ev::HelpersReady(Ok(()))),
            Act::OpenTunnel { port: 2222 }
        );
        for p in 2223..=2241u16 {
            assert_eq!(
                f.on(Ev::TunnelFailed(denied.clone())),
                Act::OpenTunnel { port: p }
            );
        }
        let a = f.on(Ev::TunnelFailed(denied));
        assert!(matches!(a, Act::Abort { .. }), "{a:?}");

        // 非「被拒」文案:立刻 Abort,不顺延
        let (mut g, _) = Flow::start(ctx());
        g.on(Ev::NodeKey(Ok(NODE_PUB.into())));
        g.on(probe(EnsureMode::Skip, Some(HOST_PUB)));
        g.on(no_cfg());
        g.on(Ev::WindowsReady(Ok(HOST_PUB.into())));
        g.on(Ev::HelpersReady(Ok(())));
        assert_eq!(
            g.on(Ev::TunnelFailed("认证失败".into())),
            Act::Abort {
                reason: "认证失败".into()
            }
        );
    }

    #[test]
    fn port_denied_text_matches_the_real_error() {
        assert!(port_denied(
            &ConnectError::RemoteForwardDenied { port: 2222 }.to_string()
        ));
        assert!(!port_denied(
            &ConnectError::ListenFailed {
                port: 2222,
                cause: "地址已被占用".into()
            }
            .to_string()
        ));
    }

    #[test]
    fn selfcheck_retries_until_cap_then_aborts() {
        let (mut f, _) = Flow::start(ctx());
        let a = up_to_installed(&mut f);
        assert_eq!(
            a,
            Act::SelfCheck {
                port: 2222,
                delay_ms: 0
            }
        );
        // 第 1..=14 次 NotListening 仍重试(共 15 次尝试;15 写死,不引用常量以免同改同绿)
        for _ in 1..15 {
            assert_eq!(
                f.on(Ev::SelfChecked(SelfCheck::NotListening)),
                Act::SelfCheck {
                    port: 2222,
                    delay_ms: 1000
                }
            );
        }
        let a = f.on(Ev::SelfChecked(SelfCheck::NotListening));
        assert!(matches!(a, Act::Abort { .. }), "{a:?}");
    }

    /// 本轮已提权登记过公钥(Full / AuthorizeOnly)仍被拒:再提权一次也不会变,
    /// 直接中止 —— 不许为 KeyNotAuthorized 弹第二次 UAC。
    #[test]
    fn key_not_authorized_after_this_run_already_authorized_aborts_without_second_uac() {
        for mode in [EnsureMode::Full, EnsureMode::AuthorizeOnly] {
            let (mut f, _) = Flow::start(ctx());
            assert_eq!(
                up_to_installed_via(&mut f, mode),
                Act::SelfCheck {
                    port: 2222,
                    delay_ms: 0
                },
                "{mode:?}"
            );
            assert_eq!(
                f.on(Ev::SelfChecked(SelfCheck::KeyNotAuthorized)),
                Act::Abort {
                    reason: "登记本节点公钥后仍被 Windows 拒绝".into()
                },
                "{mode:?}"
            );
            assert!(f.is_finished(), "{mode:?}");
        }
    }

    /// Skip(本轮没提权,只凭本机标记)被拒:标记可能陈旧,恰好再授权一次。
    #[test]
    fn key_not_authorized_reauthorizes_exactly_once() {
        let (mut f, _) = Flow::start(ctx());
        up_to_installed(&mut f);
        assert_eq!(
            f.on(Ev::SelfChecked(SelfCheck::KeyNotAuthorized)),
            Act::EnsureWindows {
                mode: EnsureMode::AuthorizeOnly,
                reauth: true,
            }
        );
        assert_eq!(
            f.on(Ev::WindowsReady(Ok(HOST_PUB.into()))),
            Act::SelfCheck {
                port: 2222,
                delay_ms: 0
            }
        );
        let a = f.on(Ev::SelfChecked(SelfCheck::KeyNotAuthorized));
        assert!(matches!(a, Act::Abort { .. }), "{a:?}");
    }

    /// F-3:隧道起来之后(节点装配 / 自检 / 自检后的再授权)隧道断了,不许吞成 Idle ——
    /// 否则流程永远挂在 Opening 等一个不会来的事件。
    #[test]
    fn tunnel_failure_after_running_aborts_in_every_later_stage() {
        let want = Act::Abort {
            reason: "隧道已断开:连接被重置".into(),
        };
        let fail = || Ev::TunnelFailed("连接被重置".into());

        // NodeInstall
        let (mut f, _) = Flow::start(ctx());
        f.on(Ev::NodeKey(Ok(NODE_PUB.into())));
        f.on(probe(EnsureMode::Skip, Some(HOST_PUB)));
        f.on(no_cfg());
        f.on(Ev::WindowsReady(Ok(HOST_PUB.into())));
        f.on(Ev::HelpersReady(Ok(())));
        assert!(matches!(f.on(Ev::TunnelRunning), Act::InstallNode { .. }));
        assert_eq!(f.on(fail()), want);
        assert!(f.is_finished());

        // SelfCheck
        let (mut g, _) = Flow::start(ctx());
        up_to_installed(&mut g);
        assert_eq!(g.on(fail()), want);
        assert!(g.is_finished());

        // Ensure { reauth: true }
        let (mut h, _) = Flow::start(ctx());
        up_to_installed(&mut h);
        assert!(matches!(
            h.on(Ev::SelfChecked(SelfCheck::KeyNotAuthorized)),
            Act::EnsureWindows { reauth: true, .. }
        ));
        assert_eq!(h.on(fail()), want);
        assert!(h.is_finished());
    }

    #[test]
    fn host_key_mismatch_and_other_abort() {
        let (mut f, _) = Flow::start(ctx());
        up_to_installed(&mut f);
        match f.on(Ev::SelfChecked(SelfCheck::HostKeyMismatch)) {
            Act::Abort { reason } => assert!(reason.contains("主机指纹"), "{reason}"),
            a => panic!("{a:?}"),
        }
        let (mut g, _) = Flow::start(ctx());
        up_to_installed(&mut g);
        match g.on(Ev::SelfChecked(SelfCheck::Other("boom".into()))) {
            Act::Abort { reason } => assert!(reason.contains("boom"), "{reason}"),
            a => panic!("{a:?}"),
        }
    }

    #[test]
    fn cancel_aborts_from_any_stage_and_late_events_are_idle() {
        let (mut f, _) = Flow::start(ctx());
        f.on(Ev::NodeKey(Ok(NODE_PUB.into())));
        f.on(probe(EnsureMode::Skip, Some(HOST_PUB)));
        f.on(no_cfg());
        f.on(Ev::WindowsReady(Ok(HOST_PUB.into())));
        f.on(Ev::HelpersReady(Ok(())));
        assert_eq!(
            f.on(Ev::Cancel),
            Act::Abort {
                reason: "已取消".into()
            }
        );
        assert_eq!(f.on(Ev::TunnelRunning), Act::Idle);
        // 终态后连迟到的 Cancel 也不得再产出 Abort(Finished 早退的唯一可观察处)
        assert_eq!(f.on(Ev::Cancel), Act::Idle);
        assert!(f.is_finished());

        // 起步阶段同样可取消
        let (mut g, _) = Flow::start(ctx());
        assert!(matches!(g.on(Ev::Cancel), Act::Abort { .. }));
    }

    /// (c):App 凭 `is_user_cancel` 区分「用户取消」(提示条)与真失败(错误卡片)。
    #[test]
    fn only_the_cancel_abort_counts_as_user_cancel() {
        let (mut f, _) = Flow::start(ctx());
        match f.on(Ev::Cancel) {
            Act::Abort { reason } => assert!(is_user_cancel(&reason), "{reason}"),
            a => panic!("{a:?}"),
        }
        let (mut g, _) = Flow::start(ctx());
        up_to_installed(&mut g);
        match g.on(Ev::SelfChecked(SelfCheck::Other("boom".into()))) {
            Act::Abort { reason } => assert!(!is_user_cancel(&reason), "{reason}"),
            a => panic!("{a:?}"),
        }
        assert!(!is_user_cancel("隧道已断开:已取消"));
    }

    #[test]
    fn plan_windows_table() {
        // (存在, 在跑, 配置标记, 授权标记, 有启停权)
        let f = |e, r, m, a, c| WinFacts {
            sshd_exists: e,
            sshd_running: r,
            cfg_marker: m,
            authorized_marker: a,
            can_start_stop: c,
            host_pub_unreadable: false,
        };
        assert_eq!(
            plan_windows(f(false, false, false, false, false)),
            Ok(EnsureMode::Full)
        );
        // 主机公钥文件在但普通权限读不了(sshd 生成时 ACL 只有 SYSTEM/Administrators):
        // 其余条件都够 Skip 也得提权一次,让脚本加读权限
        assert_eq!(
            plan_windows(WinFacts {
                host_pub_unreadable: true,
                ..f(true, true, true, true, true)
            }),
            Ok(EnsureMode::AuthorizeOnly)
        );
        // 不把别的结论往下拉,也不放过外来 sshd
        assert_eq!(
            plan_windows(WinFacts {
                host_pub_unreadable: true,
                ..f(true, true, true, true, false)
            }),
            Ok(EnsureMode::Full)
        );
        assert!(plan_windows(WinFacts {
            host_pub_unreadable: true,
            ..f(true, true, false, false, true)
        })
        .is_err());
        assert_eq!(
            plan_windows(f(true, true, true, true, true)),
            Ok(EnsureMode::Skip)
        );
        assert_eq!(
            plan_windows(f(true, true, true, false, true)),
            Ok(EnsureMode::AuthorizeOnly)
        );
        let e = plan_windows(f(true, true, false, false, true)).unwrap_err();
        assert!(e.contains("不是 Mullion"), "{e}");
        assert_eq!(
            plan_windows(f(true, false, false, false, true)),
            Ok(EnsureMode::Full)
        );
        // F-4(spec §2 第 3 步):有标记但无启停权(错误 5,如系统更新重置了服务 SDDL)
        // → 全量装配重授权,不能 Skip/AuthorizeOnly(否则之后联动启停 sshd 必败)
        assert_eq!(
            plan_windows(f(true, true, true, true, false)),
            Ok(EnsureMode::Full)
        );
        assert_eq!(
            plan_windows(f(true, false, true, false, false)),
            Ok(EnsureMode::Full)
        );
        // 无标记且在跑的外来 sshd:无启停权也照样拒绝,不去改它
        let e = plan_windows(f(true, true, false, false, false)).unwrap_err();
        assert!(e.contains("不是 Mullion"), "{e}");
        assert_eq!(
            plan_windows(f(true, false, false, false, false)),
            Ok(EnsureMode::Full)
        );
    }
}
