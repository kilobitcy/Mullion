//! F410:按实机配置的形状建库(脱敏),走一遍「合并 → 落盘 → 重开」。
//!
//! 形状来自实机:同一台机器两条会话(直连 / 经跳板的回环端口),共用一份
//! 凭据;几十个项目的节点写成 `[经跳板, 直连]`;adb 隧道两边各建了一份;
//! Chrome 调试隧道在两边手工错开了端口。主机名、端口、名称全部是占位。

use mullion_store::model::{
    AppearancePrefs, AuthKind, Connection, Identity, Protocol, SecretEntry, SessionId,
    TerminalPrefs,
};
use mullion_store::{
    Auth, Bookmark, CredentialDraft, HostKeyEntry, InMemoryKey, JumpRef, KnownHostsFile,
    MergeRefusal, NetworkPrefs, SessionDraft, TunnelDraft, TunnelKind, Vault,
};

fn key() -> InMemoryKey {
    InMemoryKey([7u8; 32])
}

fn draft(name: &str, host: &str, port: u16, auth: Auth, jump: Option<SessionId>) -> SessionDraft {
    SessionDraft {
        identity: Identity {
            name: name.into(),
            note: String::new(),
            group_id: None,
            tags: Vec::new(),
        },
        connection: Connection {
            host: host.into(),
            port,
            protocol: Protocol::Ssh,
        },
        auth,
        terminal: TerminalPrefs::default(),
        appearance: AppearancePrefs::default(),
        network: NetworkPrefs {
            proxy: None,
            jump: jump.map(|j| vec![JumpRef(j)]),
        },
        automation: Default::default(),
        sftp: Default::default(),
        secret: None,
    }
}

fn tunnel(session: SessionId, port: u16, kind: TunnelKind) -> TunnelDraft {
    TunnelDraft {
        session_id: session,
        listen_port: port,
        name: String::new(),
        note: String::new(),
        autostart: false,
        kind,
    }
}

fn chrome(target: u16) -> TunnelKind {
    TunnelKind::Local {
        target_host: "127.0.0.1".into(),
        target_port: target,
        expose: false,
    }
}

/// 与 `mullion_ssh::known_hosts::host_key_id` 同一拼法(store 不能依赖 ssh)。
fn host_key_id(host: &str, port: u16) -> String {
    if port == 22 {
        host.to_string()
    } else {
        format!("[{host}]:{port}")
    }
}

struct Lib {
    dir: tempfile::TempDir,
    direct: SessionId,
    via_jump: SessionId,
    projects: Vec<mullion_store::project::ProjectId>,
}

fn build() -> Lib {
    let dir = tempfile::tempdir().unwrap();
    let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
    let cred = v.add_credential(CredentialDraft {
        name: "共用".into(),
        user: "dev".into(),
        kind: AuthKind::PublicKey {
            has_passphrase: false,
        },
        secret: Some(SecretEntry {
            private_key: Some("PLACEHOLDER-KEY".into()),
            ..Default::default()
        }),
    });
    let direct = v.add(draft("A", "a.lan.example", 22, Auth::Ref(cred), None), "t");
    let jump = v.add(draft("J", "jump.example", 22, Auth::Ref(cred), None), "t");
    let via_jump = v.add(
        draft("AR", "127.0.0.1", 47317, Auth::Ref(cred), Some(jump)),
        "t",
    );
    v.add_tunnel(tunnel(direct, 15037, TunnelKind::Adb));
    v.add_tunnel(tunnel(via_jump, 15037, TunnelKind::Adb));
    v.add_tunnel(tunnel(direct, 9222, chrome(9222)));
    v.add_tunnel(tunnel(via_jump, 9322, chrome(9222)));
    let mark = |path: &str| Bookmark {
        name: String::new(),
        path: path.into(),
    };
    v.add_bookmark(direct, mark("/data/a")).unwrap();
    v.add_bookmark(via_jump, mark("/data/a")).unwrap();
    v.add_bookmark(via_jump, mark("/data/b")).unwrap();
    let mut projects = Vec::new();
    for i in 0..40 {
        let p = v.add_project(format!("p{i}"), format!("/srv/p{i}"), "t");
        v.set_project_nodes(p, vec![via_jump, direct], Some(via_jump))
            .unwrap();
        projects.push(p);
    }
    // 直连那条主动连上过;经跳板那条由各测试自己决定。
    v.touch_session_connected(direct, "2026-12-01T00:00:00Z");
    v.save().unwrap();
    Lib {
        dir,
        direct,
        via_jump,
        projects,
    }
}

fn known(rows: &[(&str, u16, &str)]) -> KnownHostsFile {
    let mut t = KnownHostsFile::default();
    for (host, port, fp) in rows {
        t.record(
            &host_key_id(host, *port),
            HostKeyEntry {
                algo: "ssh-ed25519".into(),
                fingerprint: (*fp).into(),
            },
        );
    }
    t
}

#[test]
fn merging_the_pair_leaves_one_device_and_survives_a_reopen() {
    let lib = build();
    let table = known(&[
        ("a.lan.example", 22, "SHA256:SAME"),
        ("127.0.0.1", 47317, "SHA256:SAME"),
    ]);
    let fp = |h: &str, p: u16| table.get(&host_key_id(h, p)).map(|e| e.fingerprint.clone());

    let mut v = Vault::open(lib.dir.path().to_path_buf(), &key()).unwrap();
    v.touch_session_connected(lib.via_jump, "2026-12-02T00:00:00Z");
    // 预览不改库。
    let preview = v
        .preview_merge(lib.via_jump, lib.direct, &fp, "now")
        .unwrap();
    assert_eq!(v.list().len(), 3, "预览不许改库");
    assert_eq!(preview.projects_touched.len(), 40);

    let done = v
        .merge_sessions(lib.via_jump, lib.direct, &fp, "now")
        .unwrap();
    assert_eq!(done.tunnels_deduped.len(), 1, "adb 隧道去重掉一份");
    v.save().unwrap();

    let v = Vault::open(lib.dir.path().to_path_buf(), &key()).unwrap();
    assert!(v.get(lib.direct).is_none(), "被并入方已不存在");
    let dev = v.get(lib.via_jump).unwrap();
    let routes = dev.all_routes();
    assert_eq!(
        routes.iter().map(|r| r.host.as_str()).collect::<Vec<_>>(),
        vec!["a.lan.example", "127.0.0.1"],
        "直连在前"
    );
    assert!(routes[1]
        .network
        .jump
        .as_ref()
        .is_some_and(|j| j.len() == 1));
    assert_eq!(v.tunnels().len(), 3);
    assert!(v.tunnels().iter().all(|t| t.session_id == lib.via_jump));
    assert_eq!(dev.sftp.bookmarks.len(), 2);
    for p in v.projects() {
        assert_eq!(p.nodes, vec![lib.via_jump]);
        assert_eq!(p.preferred, Some(lib.via_jump));
    }
    assert_eq!(v.projects().len(), lib.projects.len());
    // 凭据仍解析得出来(引用没被动)。
    assert_eq!(v.resolve_auth(dev).unwrap().user, "dev");
    // 被并入方的密文条目没有留成孤儿。
    assert!(v.secret(lib.direct).is_none());
}

#[test]
fn a_pair_that_was_not_both_connected_is_refused_and_nothing_changes() {
    let lib = build();
    let table = known(&[("a.lan.example", 22, "SHA256:SAME")]);
    let fp = |h: &str, p: u16| table.get(&host_key_id(h, p)).map(|e| e.fingerprint.clone());
    let mut v = Vault::open(lib.dir.path().to_path_buf(), &key()).unwrap();
    let before = std::fs::read_to_string(lib.dir.path().join("sessions.toml")).unwrap();
    let err = v
        .merge_sessions(lib.via_jump, lib.direct, &fp, "now")
        .unwrap_err();
    // 判定次序:「主动连上过」先于指纹 —— 经跳板那条从没连上过。
    assert_eq!(err, MergeRefusal::NeverConnected(lib.via_jump));
    v.save().unwrap();
    assert_eq!(
        std::fs::read_to_string(lib.dir.path().join("sessions.toml")).unwrap(),
        before,
        "拒绝之后再保存,文件不变"
    );
    // 连上过了但 known_hosts 里还没有它的指纹:照样拒,指出是哪条线路。
    v.touch_session_connected(lib.via_jump, "2026-12-02T00:00:00Z");
    assert_eq!(
        v.merge_sessions(lib.via_jump, lib.direct, &fp, "now")
            .unwrap_err(),
        MergeRefusal::NotVerified {
            host: "127.0.0.1".into(),
            port: 47317
        }
    );
}
