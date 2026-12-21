//! 隧道(端口转发)数据模型。只放数据类型与纯查询,零 IO、零 async。
//!
//! 设计见 `docs/superpowers/specs/2026-08-11-tunnels-design.md`(F110~F117)。
//! 隧道是**引用会话**的一等对象:自己不存主机/认证,只存「转发什么」,
//! 拨号目标一律由 `session_id` 指向的会话提供(设计 D2,纯引用无覆盖)。

use serde::{Deserialize, Serialize};

use crate::model::{SessionId, SessionRecord};

/// 隧道稳定主键。新建时取现有 max+1(见 vault),**与 `SessionId` 各自独立编号**。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TunnelId(pub u64);

/// FNV-1a 64。**不得换实现**:隐藏隧道 id 要在不同进程、不同版本间一致(跨实例发现靠它)。
pub fn fnv1a64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

impl TunnelId {
    /// F402:最高位为 1 的 id 区间保留给「隐藏隧道」(不进库、不进列表、不进迁移包)。
    pub const HIDDEN_BIT: u64 = 1 << 63;

    pub fn is_hidden(self) -> bool {
        self.0 & Self::HIDDEN_BIT != 0
    }

    /// 由节点键确定性导出。同一节点键永远得到同一个 id。
    pub fn hidden_for(node_key: &str) -> Self {
        TunnelId(fnv1a64(node_key) | Self::HIDDEN_BIT)
    }
}

/// 转发类型及其**该类型才有**的字段。
///
/// 用带数据枚举而非「一个 kind 字段 + 一堆可选字段」,是为了让设计 D5/D12
/// (`-D` 锁死本机、`-D` 无目标)成为**编译期保证**:`Dynamic` 变体在类型上
/// 就没有 `target_*` / `expose`,想给动态转发配一个暴露地址,代码写不出来。
/// UI 层因此不需要靠 disabled 兜底。
///
/// `#[serde(tag)]` 与 `TunnelRecord` 的 `#[serde(flatten)]` 配合平铺,
/// 照抄 `Auth`/`AuthKind`(model.rs:52-60)已在 toml 下验证过的组合。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum TunnelKind {
    /// `-L`:本机侦听,连接由**远端主机**发起到 `target`(目标名也由远端解析)。
    Local {
        target_host: String,
        target_port: u16,
        /// `true` = 侦听 0.0.0.0(同网段任意主机可连)。**默认 false = 仅本机**。
        #[serde(default)]
        expose: bool,
    },
    /// `-R`:远端侦听,连接由**本机**发起到 `target`(目标名也由本机解析)。
    Remote {
        target_host: String,
        target_port: u16,
        /// `true` = 请求远端侦听 0.0.0.0。受 sshd 的 `GatewayPorts` 制约,
        /// 服务端可静默降级为仅回环 —— 协议应答只带端口,无法从本地判定(设计 D9)。
        #[serde(default)]
        expose: bool,
        /// F401:启动这条隧道时同时启动本机(Windows)sshd,停止后一并停掉。
        /// 默认 false。**不升 schema**:旧客户端读-改-写会丢掉这个字段,退化成普通 `-R`,
        /// 这是偏安全的方向(sshd 不会被意外拉起),有意接受。
        #[serde(default)]
        link_host_sshd: bool,
    },
    /// `-D`:本机 SOCKS5 代理,目标由每条连接自己携带,故无固定目标。
    /// **恒绑回环**:开放的无认证代理与「暴露一个已知目标」是两类风险(设计 D5)。
    Dynamic,
    /// F389:手机通道。`-R`,节点侧恒绑 `127.0.0.1:listen_port`(默认 15037),回连交给
    /// 进程内 adb 过滤器,另一头是本机 `127.0.0.1:5037`。无字段:目标与绑定都写死。
    Adb,
}

/// F389:手机通道在节点侧的默认侦听端口。
pub const ADB_NODE_PORT: u16 = 15037;

/// 一条隧道。自身不含主机/认证 —— 那些全部来自 `session_id` 指向的会话。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TunnelRecord {
    pub id: TunnelId,
    /// 提供拨号目标与认证的会话。悬垂时**必须报错**,见 `resolve_target`。
    pub session_id: SessionId,
    /// 侦听端口:`Local`/`Dynamic` 在本机,`Remote` 在远端。
    pub listen_port: u16,
    /// F268:用户自己起的名字。空串 = 没起名,列表行退回
    /// `本地 3306 → db:3306` 那种由配置拼出来的标题。
    ///
    /// **不做唯一性校验**:名字是给人读的,撞名的代价是用户自己看着别扭;
    /// 而强制唯一会让「克隆一条再慢慢改」这条路走不通(F229 的会话克隆
    /// 之所以要去重编号,是因为会话名同时是拨号入口的显示名)。
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub note: String,
    /// 已落盘但本切片无 UI、无行为(设计 D6,欠账留给 T-b)。
    #[serde(default)]
    pub autostart: bool,
    /// 平铺进 `[[tunnel]]`,不额外产生一层 table。
    #[serde(flatten)]
    pub kind: TunnelKind,
}

impl TunnelRecord {
    /// F401:这条隧道是否联动本机 sshd。只有 `Remote` 可能为真。
    pub fn links_host_sshd(&self) -> bool {
        matches!(
            self.kind,
            TunnelKind::Remote {
                link_host_sshd: true,
                ..
            }
        )
    }
}

/// 解析隧道要拨的会话。**悬垂必须硬失败**,不返回 `None`、不跳过、不回落到
/// 任何默认会话 —— 与 `jump::expand_chain` 对悬垂跳板的处置是同一条规则。
///
/// 零 IO 纯函数:`sessions` 由调用方(app)从 vault 里索引好传进来。
pub fn resolve_target<'a>(
    t: &TunnelRecord,
    sessions: &'a std::collections::BTreeMap<SessionId, SessionRecord>,
) -> Result<&'a SessionRecord, crate::StoreError> {
    sessions
        .get(&t.session_id)
        .ok_or(crate::StoreError::TunnelDangling(t.session_id))
}

/// 删除会话前的影响面:哪些隧道引用了它。
///
/// 按 `TunnelId` 升序返回 —— 确认框里的清单顺序必须稳定(不能沿用
/// `tunnels` 的存储顺序,那个会随增删漂移)。
pub fn tunnels_referencing(id: SessionId, tunnels: &[TunnelRecord]) -> Vec<&TunnelRecord> {
    let mut hit: Vec<&TunnelRecord> = tunnels.iter().filter(|t| t.session_id == id).collect();
    hit.sort_by_key(|t| t.id);
    hit
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        Auth, AuthKind, Connection, Identity, Protocol, SessionRecord, TerminalPrefs,
    };
    use std::collections::BTreeMap;

    #[test]
    fn a_hidden_id_is_stable_across_runs_and_lives_in_the_reserved_half() {
        // 钉死数值:换哈希实现会让「同机另一实例认同一节点」静默失效,这条要当场红
        assert_eq!(fnv1a64("ubuntu@192.168.1.77:22"), 0xa882_4973_f977_5c86);
        let id = TunnelId::hidden_for("chenyu@example.com:2222");
        assert_eq!(id.0, 0xf9f6_f801_3e61_5820);
        assert!(id.is_hidden());
        assert_eq!(id, TunnelId::hidden_for("chenyu@example.com:2222"));
    }

    #[test]
    fn different_nodes_get_different_hidden_ids_and_normal_ids_are_never_hidden() {
        assert_ne!(
            TunnelId::hidden_for("a@h:22"),
            TunnelId::hidden_for("b@h:22")
        );
        for n in [1u64, 2, 999, u32::MAX as u64, (1 << 63) - 1] {
            assert!(!TunnelId(n).is_hidden(), "{n}");
        }
    }

    /// 只为让测试能产出真实的 `[[tunnel]]` 数组形态,不进生产代码。
    #[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    struct Wrap {
        tunnel: Vec<TunnelRecord>,
    }

    fn local() -> TunnelRecord {
        TunnelRecord {
            id: TunnelId(1),
            session_id: SessionId(7),
            listen_port: 3306,
            name: String::new(),
            note: "本地连库".into(),
            autostart: false,
            kind: TunnelKind::Local {
                target_host: "db.internal".into(),
                target_port: 3306,
                expose: false,
            },
        }
    }

    /// F389:手机隧道是无字段变体;TOML 往返不丢、不带多余键。
    #[test]
    fn an_adb_tunnel_round_trips_as_a_bare_kind() {
        let mut t = local();
        t.listen_port = ADB_NODE_PORT;
        t.kind = TunnelKind::Adb;
        assert!(!t.links_host_sshd());
        let w = Wrap { tunnel: vec![t] };
        let text = toml::to_string(&w).unwrap();
        assert!(text.contains("kind = \"adb\""), "{text}");
        assert!(!text.contains("target_"), "{text}");
        let back: Wrap = toml::from_str(&text).unwrap();
        assert_eq!(back, w);
    }

    /// F401:旧配置没有这个字段,读出来必须是 false —— 默认不联动 sshd。
    #[test]
    fn a_remote_tunnel_without_the_field_does_not_link_host_sshd() {
        let text = r#"
[[tunnel]]
id = 3
session_id = 7
listen_port = 2222
kind = "remote"
target_host = "127.0.0.1"
target_port = 22
"#;
        let w: Wrap = toml::from_str(text).unwrap();
        assert!(!w.tunnel[0].links_host_sshd());
    }

    /// F401:写下去再读回来字段不丢(迁移包/云备份走的就是这条序列化路径)。
    #[test]
    fn link_host_sshd_round_trips() {
        let mut t = local();
        t.kind = TunnelKind::Remote {
            target_host: "127.0.0.1".into(),
            target_port: 22,
            expose: false,
            link_host_sshd: true,
        };
        let text = toml::to_string(&Wrap {
            tunnel: vec![t.clone()],
        })
        .unwrap();
        let back: Wrap = toml::from_str(&text).unwrap();
        assert_eq!(back.tunnel[0], t);
        assert!(back.tunnel[0].links_host_sshd());
    }

    /// 只有 Remote 才可能联动 —— Local/Dynamic 在类型上就没有这个字段。
    #[test]
    fn only_remote_can_link_host_sshd() {
        assert!(!local().links_host_sshd());
    }

    #[test]
    fn local_tunnel_round_trips_through_toml() {
        let file = Wrap {
            tunnel: vec![local()],
        };
        let text = toml::to_string(&file).unwrap();

        // `kind` 必须平铺在 `[[tunnel]]` 下,不额外产生一层 table
        // ——照抄 `Auth`/`AuthKind`(model.rs:52-60)已验证过的组合。
        assert!(text.contains("[[tunnel]]"), "实际:\n{text}");
        assert!(text.contains(r#"kind = "local""#), "实际:\n{text}");
        assert!(
            !text.contains("[tunnel.kind]"),
            "kind 不能变成子 table,实际:\n{text}"
        );

        let back: Wrap = toml::from_str(&text).unwrap();
        assert_eq!(back, file);
    }

    #[test]
    fn dynamic_tunnel_has_no_target_or_expose_fields() {
        // D5/D12 的守护:动态转发(-D)在**类型上**就没有目标与暴露字段。
        // 有人把 `Dynamic` 改成带字段的变体时这条会红 —— 那意味着
        // 「给 SOCKS5 代理配一个全网卡绑定」重新变得可表示。
        let file = Wrap {
            tunnel: vec![TunnelRecord {
                id: TunnelId(2),
                session_id: SessionId(7),
                listen_port: 1080,
                name: String::new(),
                note: String::new(),
                autostart: false,
                kind: TunnelKind::Dynamic,
            }],
        };
        let text = toml::to_string(&file).unwrap();

        for forbidden in ["target_host", "target_port", "expose"] {
            assert!(
                !text.contains(forbidden),
                "动态转发不该产出 {forbidden},实际:\n{text}"
            );
        }
    }

    #[test]
    fn expose_defaults_to_false_when_key_absent() {
        // serde 对 `bool` 的 `#[serde(default)]` 是 `false`,而 `false` 正是**安全值**
        // (仅本机可连)。若字段取名 `local_only`,缺键会默认成 `false` = 全网卡暴露
        // ——手改文件漏一个键就静默开放端口。字段命名方向本身就是一道安全闸门。
        let text = r#"
[[tunnel]]
id = 1
session_id = 7
listen_port = 3306
kind = "local"
target_host = "db.internal"
target_port = 3306
"#;
        let back: Wrap = toml::from_str(text).unwrap();
        let TunnelKind::Local { expose, .. } = back.tunnel[0].kind else {
            panic!("应解析为 Local");
        };
        assert!(!expose, "缺 expose 键必须默认为仅本机");
    }

    fn session(id: u64) -> SessionRecord {
        SessionRecord {
            id: SessionId(id),
            modified_at: "t".into(),
            identity: Identity {
                name: format!("s{id}"),
                note: String::new(),
                group_id: None,
                tags: Vec::new(),
            },
            connection: Connection {
                host: format!("host{id}"),
                port: 22,
                protocol: Protocol::Ssh,
            },
            auth: Auth::inline("u", AuthKind::Password),
            terminal: TerminalPrefs::default(),
            appearance: Default::default(),
            network: Default::default(),
            automation: Default::default(),
            sftp: Default::default(),
            last_connected_at: None,
            route_label: None,
            routes: Vec::new(),
        }
    }

    fn index(ids: &[u64]) -> BTreeMap<SessionId, SessionRecord> {
        ids.iter().map(|&i| (SessionId(i), session(i))).collect()
    }

    fn t(id: u64, session: u64) -> TunnelRecord {
        TunnelRecord {
            id: TunnelId(id),
            session_id: SessionId(session),
            listen_port: 3306,
            name: String::new(),
            note: String::new(),
            autostart: false,
            kind: TunnelKind::Dynamic,
        }
    }

    /// 命名刻意对齐 `jump.rs` 的 `dangling_reference_is_rejected_never_degraded_to_direct`
    /// ——两处是**同一条规则**:引用不存在的会话必须硬失败。
    ///
    /// 隧道这边的降级后果更隐蔽:静默跳到「第一个会话」会把一条本机端口
    /// 悄悄接到另一台机器上,用户以为自己在连测试库,实际连的是生产库。
    #[test]
    fn dangling_tunnel_reference_is_rejected_never_silently_dropped() {
        let sessions = index(&[1, 2]);
        let err = resolve_target(&t(1, 42), &sessions).unwrap_err();
        assert!(
            matches!(err, crate::StoreError::TunnelDangling(SessionId(42))),
            "悬垂引用必须报错,实际: {err:?}"
        );
        // 反面:存在的引用要能解析到**那一条**,不是别的。
        let got = resolve_target(&t(1, 2), &sessions).unwrap();
        assert_eq!(got.id, SessionId(2));
    }

    #[test]
    fn tunnels_referencing_finds_all_and_only_the_affected() {
        let tunnels = vec![t(1, 7), t(2, 8), t(3, 7)];
        let got = tunnels_referencing(SessionId(7), &tunnels);
        assert_eq!(
            got.iter().map(|x| x.id).collect::<Vec<_>>(),
            vec![TunnelId(1), TunnelId(3)]
        );
        assert!(tunnels_referencing(SessionId(99), &tunnels).is_empty());
    }

    /// 删除确认框里列出的顺序不能每次刷新都变 —— 用户在读一份「即将失效的
    /// 清单」,顺序跳动会让人怀疑自己看错了。
    #[test]
    fn tunnels_referencing_is_stable_ordered() {
        let tunnels = vec![t(9, 7), t(2, 7), t(5, 7)];
        let got = tunnels_referencing(SessionId(7), &tunnels);
        assert_eq!(
            got.iter().map(|x| x.id).collect::<Vec<_>>(),
            vec![TunnelId(2), TunnelId(5), TunnelId(9)],
            "必须按 TunnelId 升序,不能沿用输入顺序"
        );
    }
}
