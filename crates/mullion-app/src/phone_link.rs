//! F391/F403:标题条手机图标的纯判据。零 IO、零 async、零 UI 类型,可无头单测。
//! 设计:`docs/superpowers/specs/2026-12-09-f403-title-bar-link-icons-design.md`「手机图标」。

use mullion_adb::DeviceStatus;
use mullion_ssh::tunnel::TunnelState;
use mullion_store::{SessionId, TunnelKind, TunnelRecord, ADB_NODE_PORT};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhoneMenu {
    /// 抽屉:不画。
    Hidden,
    /// 未连接,点击 = 开启。
    Idle,
    /// `ensure_server` 进行中或隧道 Connecting/Reconnecting,点击 = 停止。
    Connecting,
    /// 隧道 Running 且设备已连(型号),点击 = 断开。
    Connected(String),
    /// 隧道 Running 但没设备 / 未授权 / 本机 adb 没跑,悬停说明,点击 = 断开。
    Warn(String),
    /// pane 未连接 / 无会话记录。
    Disabled(&'static str),
}

/// 图标形态。`device` = 最近一次查本机 adb server 的结果(`None` = 还没查到)。
pub fn menu_state(
    drawer: bool,
    connected: bool,
    has_session: bool,
    starting: bool,
    tunnel: Option<&TunnelState>,
    device: Option<&Result<DeviceStatus, String>>,
) -> PhoneMenu {
    if drawer {
        return PhoneMenu::Hidden;
    }
    if !connected {
        return PhoneMenu::Disabled("先连上节点");
    }
    if !has_session {
        return PhoneMenu::Disabled("命令行直连的分屏不支持");
    }
    if starting {
        return PhoneMenu::Connecting;
    }
    match tunnel {
        Some(TunnelState::Connecting | TunnelState::Reconnecting { .. }) => PhoneMenu::Connecting,
        Some(TunnelState::Running) => match device {
            Some(Ok(DeviceStatus::Connected(m))) => PhoneMenu::Connected(m.clone()),
            Some(Ok(DeviceStatus::Unauthorized)) => {
                PhoneMenu::Warn("设备未授权,请在手机上点允许".into())
            }
            Some(Ok(DeviceStatus::NoDevice)) => PhoneMenu::Warn("未检测到设备".into()),
            Some(Err(e)) => PhoneMenu::Warn(e.clone()),
            None => PhoneMenu::Connecting,
        },
        _ => PhoneMenu::Idle,
    }
}

/// 该会话已有的手机隧道记录(复用,不重复建)。
pub fn adb_record_of(records: &[TunnelRecord], sid: SessionId) -> Option<&TunnelRecord> {
    records
        .iter()
        .find(|r| r.session_id == sid && r.kind == TunnelKind::Adb)
}

/// 新建手机隧道用的节点侧端口:默认 15037,同会话其它隧道占了就顺延到第一个空闲。
pub fn pick_port(records: &[TunnelRecord], sid: SessionId) -> u16 {
    let mut port = ADB_NODE_PORT;
    while records
        .iter()
        .any(|r| r.session_id == sid && r.listen_port == port)
    {
        port = port.saturating_add(1);
        if port == u16::MAX {
            break;
        }
    }
    port
}

/// 手机连上后自动复制到剪贴板、并在右下角卡片里展示的提示文字。
/// `port` = 该会话手机隧道的节点侧端口,`model` = adb 报的设备型号。
pub fn claude_md_snippet(port: u16, model: &str) -> String {
    format!(
        "## 手机执行权(adb)\n\
         本节点可通过 `ADB_SERVER_SOCKET=tcp:127.0.0.1:{port} adb` 控制用户的手机(型号 {model})。\
         连接由 Mullion 临时建立,断开后即失效;失败时请告知用户重新连接,不要自行重试。\n"
    )
}

/// 有没有手机隧道正在运行 —— 设备轮询只在这时才发(T3)。
pub fn any_adb_running(
    records: &[TunnelRecord],
    snap: &[(mullion_store::TunnelId, TunnelState)],
) -> bool {
    snap.iter().any(|(id, st)| {
        *st == TunnelState::Running
            && records
                .iter()
                .any(|r| r.id == *id && r.kind == TunnelKind::Adb)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_phone_snippet_names_the_tunnel_port_and_the_model() {
        let s = claude_md_snippet(15038, "JAD-AL50");
        assert!(
            s.contains("`ADB_SERVER_SOCKET=tcp:127.0.0.1:15038 adb`"),
            "{s}"
        );
        assert!(s.contains("型号 JAD-AL50"), "{s}");
        assert!(!s.contains('@'), "不得含用户名@主机");
    }
    use std::time::Duration;

    fn rec(id: u64, sid: u64, port: u16, kind: TunnelKind) -> TunnelRecord {
        TunnelRecord {
            id: mullion_store::TunnelId(id),
            session_id: SessionId(sid),
            listen_port: port,
            name: String::new(),
            note: String::new(),
            autostart: false,
            kind,
        }
    }

    #[test]
    fn menu_state_rules_table() {
        use PhoneMenu::*;
        let run = TunnelState::Running;
        let conn = DeviceStatus::Connected("Pixel 7".into());
        let ok = |d: DeviceStatus| Some(Ok(d));
        let cases: Vec<(&str, PhoneMenu, PhoneMenu)> = vec![
            (
                "抽屉",
                menu_state(true, true, true, false, None, None),
                Hidden,
            ),
            (
                "抽屉优先于未连接",
                menu_state(true, false, false, false, None, None),
                Hidden,
            ),
            (
                "未连接",
                menu_state(false, false, true, false, None, None),
                Disabled("先连上节点"),
            ),
            (
                "无会话",
                menu_state(false, true, false, false, None, None),
                Disabled("命令行直连的分屏不支持"),
            ),
            (
                "starting",
                menu_state(false, true, true, true, None, None),
                Connecting,
            ),
            (
                "隧道 Connecting",
                menu_state(
                    false,
                    true,
                    true,
                    false,
                    Some(&TunnelState::Connecting),
                    None,
                ),
                Connecting,
            ),
            (
                "隧道 Reconnecting",
                menu_state(
                    false,
                    true,
                    true,
                    false,
                    Some(&TunnelState::Reconnecting {
                        attempt: 1,
                        retry_in: Duration::from_secs(1),
                    }),
                    None,
                ),
                Connecting,
            ),
            (
                "Running + 已连",
                menu_state(
                    false,
                    true,
                    true,
                    false,
                    Some(&run),
                    ok(conn.clone()).as_ref(),
                ),
                Connected("Pixel 7".into()),
            ),
            (
                "Running + 未授权",
                menu_state(
                    false,
                    true,
                    true,
                    false,
                    Some(&run),
                    ok(DeviceStatus::Unauthorized).as_ref(),
                ),
                Warn("设备未授权,请在手机上点允许".into()),
            ),
            (
                "Running + 无设备",
                menu_state(
                    false,
                    true,
                    true,
                    false,
                    Some(&run),
                    ok(DeviceStatus::NoDevice).as_ref(),
                ),
                Warn("未检测到设备".into()),
            ),
            (
                "Running + server 连不上",
                menu_state(
                    false,
                    true,
                    true,
                    false,
                    Some(&run),
                    Some(&Err("本机 adb 响应超时".to_string())),
                ),
                Warn("本机 adb 响应超时".into()),
            ),
            (
                "Running + 还没查到",
                menu_state(false, true, true, false, Some(&run), None),
                Connecting,
            ),
            (
                "无隧道",
                menu_state(false, true, true, false, None, None),
                Idle,
            ),
            (
                "Stopped",
                menu_state(false, true, true, false, Some(&TunnelState::Stopped), None),
                Idle,
            ),
            (
                "Failed",
                menu_state(
                    false,
                    true,
                    true,
                    false,
                    Some(&TunnelState::Failed("x".into())),
                    None,
                ),
                Idle,
            ),
        ];
        for (name, got, want) in cases {
            assert_eq!(got, want, "{name}");
        }
    }

    #[test]
    fn port_defaults_then_skips_taken_ones_of_the_same_session_only() {
        let s = SessionId(1);
        assert_eq!(pick_port(&[], s), ADB_NODE_PORT);
        let r = vec![rec(1, 1, ADB_NODE_PORT, TunnelKind::Dynamic)];
        assert_eq!(pick_port(&r, s), ADB_NODE_PORT + 1);
        let r = vec![
            rec(1, 1, ADB_NODE_PORT, TunnelKind::Dynamic),
            rec(2, 1, ADB_NODE_PORT + 1, TunnelKind::Dynamic),
        ];
        assert_eq!(pick_port(&r, s), ADB_NODE_PORT + 2);
        // 别的会话占着不算
        let r = vec![rec(1, 2, ADB_NODE_PORT, TunnelKind::Dynamic)];
        assert_eq!(pick_port(&r, s), ADB_NODE_PORT);
    }

    #[test]
    fn an_existing_adb_record_of_the_session_is_reused() {
        let r = vec![
            rec(1, 1, 1000, TunnelKind::Dynamic),
            rec(2, 2, ADB_NODE_PORT, TunnelKind::Adb),
            rec(3, 1, ADB_NODE_PORT, TunnelKind::Adb),
        ];
        assert_eq!(
            adb_record_of(&r, SessionId(1)).map(|x| x.id),
            Some(mullion_store::TunnelId(3))
        );
        assert!(adb_record_of(&r, SessionId(9)).is_none());
    }

    #[test]
    fn polling_is_wanted_only_while_an_adb_tunnel_runs() {
        let r = vec![
            rec(1, 1, 1000, TunnelKind::Dynamic),
            rec(2, 1, ADB_NODE_PORT, TunnelKind::Adb),
        ];
        let id = |n| mullion_store::TunnelId(n);
        assert!(!any_adb_running(&r, &[]));
        assert!(!any_adb_running(&r, &[(id(1), TunnelState::Running)]));
        assert!(!any_adb_running(&r, &[(id(2), TunnelState::Connecting)]));
        assert!(!any_adb_running(&r, &[(id(2), TunnelState::Stopped)]));
        assert!(any_adb_running(&r, &[(id(2), TunnelState::Running)]));
    }
}
