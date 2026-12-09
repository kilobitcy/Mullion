//! 录制字节回放(F388)。每个 fixture = 一条连接的节点方向字节。

use mullion_adb::{Action, Gate, Verdict};

fn fixture(name: &str) -> Vec<u8> {
    let p = format!("{}/tests/fixtures/{name}.up", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&p).unwrap_or_else(|e| panic!("{p}: {e}"))
}

/// (fixture, 期望命中的规则 id;None = 放行)。改规则表必须同步改这里。
pub const EXPECT: &[(&str, Option<&str>)] = &[
    ("version", None),
    ("devices_l", None),
    ("features", None),
    ("get_state", None),
    ("serial_features", None),
    ("serial_shell_true", None),
    ("shell_true", None),
    ("shell_v1_true", None),
    ("shell_pty_true", None),
    ("exec_echo", None),
    ("exec_screencap", None),
    ("push", None),
    ("pull", None),
    ("logcat", None),
    ("install_abb", None),
    ("forward_remove", None),
    ("reverse_remove", None),
    ("connect", None),
    ("disconnect", None),
    ("wait_for_device", None),
    ("shell_rm", Some("rm")),
    ("kill_server", Some("kill-server")),
    ("shell_interactive_pty", Some("interactive-shell")),
    ("shell_interactive_stdin", Some("interactive-shell")),
    ("shell_v1_interactive", Some("interactive-shell")),
    ("uninstall", Some("uninstall")),
    ("pm_uninstall", Some("uninstall")),
    ("pm_clear", Some("clear-data")),
    ("reboot", Some("power")),
    ("reboot_recovery", Some("power")),
    ("tcpip", Some("transport-mode")),
    ("usb", Some("transport-mode")),
    ("root", Some("transport-mode")),
    ("unroot", Some("transport-mode")),
    ("remount", Some("transport-mode")),
    ("forward", Some("port-forward")),
    ("reverse", Some("port-forward")),
    ("backup", Some("backup")),
    ("restore", Some("backup")),
    ("sideload_host", Some("wipe")),
    ("sideload", Some("wipe")),
];

/// 喂完整条,遇 Ask 一律回 Allow。返回(命中的规则 id, 转给 server 的全部字节, 其余动作)。
fn run(chunks: impl IntoIterator<Item = Vec<u8>>) -> (Option<&'static str>, Vec<u8>, Vec<Action>) {
    let mut g = Gate::new();
    let mut hit = None;
    let mut server = Vec::new();
    let mut other = Vec::new();
    let mut handle = |acts: Vec<Action>, g: &mut Gate, again: &mut Vec<Action>| {
        for a in acts {
            match a {
                Action::ToServer(b) => server.extend(b),
                Action::Ask { rule, .. } => {
                    hit = Some(rule.id);
                    again.extend(g.resolve(Verdict::Allow));
                }
                Action::Denied { rule, .. } => hit = Some(rule.id),
                a => other.push(a),
            }
        }
    };
    for c in chunks {
        let acts = g.feed(&c);
        let mut again = Vec::new();
        handle(acts, &mut g, &mut again);
        let mut none = Vec::new();
        handle(again, &mut g, &mut none);
    }
    (hit, server, other)
}

#[test]
fn every_fixture_lands_in_its_rule() {
    let dir = format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR"));
    let on_disk = std::fs::read_dir(&dir)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|x| x == "up")
        })
        .count();
    // 防漏登记:目录里每个 fixture 都要出现在 EXPECT 里
    assert_eq!(on_disk, EXPECT.len(), "fixture 数与 EXPECT 不符");
    for (name, want) in EXPECT {
        let (hit, _, _) = run([fixture(name)]);
        assert_eq!(hit, *want, "{name}");
    }
}

#[test]
fn allowed_fixtures_reach_the_server_byte_for_byte() {
    for (name, want) in EXPECT {
        let bytes = fixture(name);
        let (_, server, _) = run([bytes.clone()]);
        if !matches!(*want, Some("rm") | Some("kill-server")) {
            // 放行档与「询问后允许」档:server 收到的应与节点发的完全一致
            assert_eq!(server, bytes, "{name}");
        } else {
            // 拒绝档:server 只该收到选设备帧,一个字节都不多。
            let want_prefix: &[u8] = match *name {
                "shell_rm" => b"000ehost:tport:any",
                "kill_server" => b"",
                other => panic!("拒绝档 fixture {other} 没登记期望前缀"),
            };
            assert_eq!(
                server, want_prefix,
                "{name}:拒绝档的服务请求不应到达 server"
            );
        }
    }
}

#[test]
fn byte_by_byte_feeding_gives_the_same_result_as_one_chunk() {
    for (name, _) in EXPECT {
        let bytes = fixture(name);
        let whole = run([bytes.clone()]);
        let split = run(bytes.iter().map(|b| vec![*b]));
        assert_eq!(whole.0, split.0, "{name}");
        assert_eq!(whole.1, split.1, "{name}");
        assert_eq!(whole.2, split.2, "{name}");
    }
}
