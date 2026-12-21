//! F410:一条会话(= 一台设备)的多条线路。只放数据类型与纯判定,零 IO。
//!
//! 设计见 `docs/superpowers/specs/2026-12-17-device-routes-design.md` 与 ADR-016。
//!
//! **第 1 条线路不在 `routes` 里**:它仍是 `SessionRecord.connection.host/port` +
//! `SessionRecord.network`,标签在 `SessionRecord.route_label`。这样单线路会话
//! 写出的 TOML 与 v15 逐字节相同,全库读主机/端口的既有代码也不用同时改。

use serde::{Deserialize, Serialize};

use crate::group::GroupRecord;
use crate::model::SessionRecord;
use crate::network::{JumpRef, NetworkPrefs, ProxyChoice, ProxyEndpoint};

/// 到达同一台设备的一种方式。**不带凭据**(设计 D2):凭据是设备级的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    /// 空 = 界面自动起名(「直连」/「经〈跳板名〉」/「经代理」)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub host: String,
    pub port: u16,
    /// 这条线路自己的跳板/代理。字段为 `None` 仍表示继承分组。
    #[serde(default)]
    pub network: NetworkPrefs,
}

/// 线路列表不合法的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteIssue {
    /// 一条线路都没有。最后一条不可删。
    Empty,
    /// 生效的认证代理端点不止一个(设计 D9:代理口令每会话只有一格)。
    TooManyAuthProxies,
}

impl std::fmt::Display for RouteIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RouteIssue::Empty => write!(f, "至少要保留一条线路"),
            RouteIssue::TooManyAuthProxies => write!(
                f,
                "同一台设备的各条线路只能共用一个带用户名的代理 —— 代理口令只存一份"
            ),
        }
    }
}

impl SessionRecord {
    /// 全部线路,按尝试顺序。第 1 条由 `connection` + `network` + `route_label` 合成。
    pub fn all_routes(&self) -> Vec<Route> {
        let mut out = Vec::with_capacity(1 + self.routes.len());
        out.push(Route {
            label: self.route_label.clone(),
            host: self.connection.host.clone(),
            port: self.connection.port,
            network: self.network.clone(),
        });
        out.extend(self.routes.iter().cloned());
        out
    }

    /// 整份替换线路列表:第 1 条写回 `connection`/`network`/`route_label`,其余进
    /// `routes`。空列表拒绝,且**拒绝时不改动任何字段**。
    ///
    /// 只管结构;认证代理的约束要分组信息,走 [`validate_routes`]。
    pub fn set_routes(&mut self, routes: Vec<Route>) -> Result<(), RouteIssue> {
        let mut it = routes.into_iter();
        let first = it.next().ok_or(RouteIssue::Empty)?;
        self.connection.host = first.host;
        self.connection.port = first.port;
        self.network = first.network;
        self.route_label = first.label;
        self.routes = it.collect();
        Ok(())
    }
}

/// 一条线路**生效**的代理与跳板链:线路自己设了就用自己的,否则取分组的。
///
/// 与 `inherit::resolve` 对 `network` 分节的规则一致(第一个 `Some` 胜出)。
/// 单独写一份是因为 `Route` 不是 `PrefsLayer` —— 它没有标签/终端/外观那几节。
pub fn effective_network(
    route: &Route,
    group: Option<&GroupRecord>,
) -> (Option<ProxyChoice>, Vec<JumpRef>) {
    let proxy = route
        .network
        .proxy
        .clone()
        .or_else(|| group.and_then(|g| g.network.proxy.clone()));
    let jump = route
        .network
        .jump
        .clone()
        .or_else(|| group.and_then(|g| g.network.jump.clone()))
        .unwrap_or_default();
    (proxy, jump)
}

/// 「直连」线路:生效后既无跳板也无代理。合并时这类排前面(设计 D5)。
pub fn is_plain(route: &Route, group: Option<&GroupRecord>) -> bool {
    let (proxy, jump) = effective_network(route, group);
    jump.is_empty() && matches!(proxy, None | Some(ProxyChoice::Direct))
}

/// 各线路生效的**带用户名**代理端点,去重。
pub fn auth_proxy_endpoints(routes: &[Route], group: Option<&GroupRecord>) -> Vec<ProxyEndpoint> {
    let mut out: Vec<ProxyEndpoint> = Vec::new();
    for r in routes {
        let ep = match effective_network(r, group).0 {
            Some(ProxyChoice::Socks5(ep)) | Some(ProxyChoice::HttpConnect(ep)) => ep,
            Some(ProxyChoice::Direct) | None => continue,
        };
        if ep.user.is_some() && !out.contains(&ep) {
            out.push(ep);
        }
    }
    out
}

/// 线路列表是否合法:非空,且认证代理端点至多一个(设计 D9)。
pub fn validate_routes(routes: &[Route], group: Option<&GroupRecord>) -> Result<(), RouteIssue> {
    if routes.is_empty() {
        return Err(RouteIssue::Empty);
    }
    if auth_proxy_endpoints(routes, group).len() > 1 {
        return Err(RouteIssue::TooManyAuthProxies);
    }
    Ok(())
}

/// 线路的显示名:用户起的优先;留空自动起「经「跳板名」」/「经代理」/「直连」。
/// 跳板看**这条线路自己链上的最后一跳**(离目标最近的那台)。
pub fn display_label(
    route: &Route,
    chain: &[JumpRef],
    proxy: Option<&ProxyChoice>,
    name_of: impl Fn(crate::model::SessionId) -> Option<String>,
) -> String {
    if let Some(l) = route
        .label
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty())
    {
        return l.to_string();
    }
    if let Some(last) = chain.last() {
        return match name_of(last.0) {
            Some(n) => format!("经「{n}」"),
            None => "经跳板".to_string(),
        };
    }
    match proxy {
        Some(ProxyChoice::Socks5(_)) | Some(ProxyChoice::HttpConnect(_)) => "经代理".to_string(),
        Some(ProxyChoice::Direct) | None => "直连".to_string(),
    }
}

/// F304 的「经路由」判据,多线路版:**没有任何一条**直连线路才算。
/// 桌面 `AppearanceCache` 与手机 `ffi::dial::is_routed` 共用。
pub fn is_routed(rec: &SessionRecord, group: Option<&GroupRecord>) -> bool {
    !rec.all_routes().iter().any(|r| is_plain(r, group))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SessionsFile;

    /// 一条单线路会话。用结构体建再序列化,不手抄 TOML ——
    /// `Auth` 的磁盘形状是手写 serde(`source` 键),抄错了测的就不是真实形状。
    fn single() -> SessionsFile {
        SessionsFile {
            schema_version: crate::model::CURRENT_SCHEMA,
            group: Vec::new(),
            session: vec![crate::model::SessionRecord {
                id: crate::model::SessionId(1),
                modified_at: "t".into(),
                identity: crate::model::Identity {
                    name: "A".into(),
                    note: String::new(),
                    group_id: None,
                    tags: Vec::new(),
                },
                connection: crate::model::Connection {
                    host: "a.example".into(),
                    port: 22,
                    protocol: crate::model::Protocol::Ssh,
                },
                auth: crate::credential::Auth::inline("u", crate::model::AuthKind::Password),
                terminal: Default::default(),
                appearance: Default::default(),
                network: Default::default(),
                automation: Default::default(),
                sftp: Default::default(),
                last_connected_at: None,
                route_label: None,
                routes: Vec::new(),
            }],
            tunnel: Vec::new(),
            credential: Vec::new(),
            project: Vec::new(),
        }
    }

    /// v15 写出的文件长什么样:单线路会话序列化后把版本号改回 15。
    fn v15_text() -> String {
        toml::to_string_pretty(&single()).unwrap().replace(
            &format!("schema_version = {}", crate::model::CURRENT_SCHEMA),
            "schema_version = 15",
        )
    }

    /// 旧文件没有 `routes`/`route_label` → 读成单线路,不报错。
    #[test]
    fn an_old_file_without_routes_reads_as_a_single_route_session() {
        let f: SessionsFile = toml::from_str(&v15_text()).unwrap();
        assert!(f.session[0].routes.is_empty());
        assert!(f.session[0].route_label.is_none());
    }

    /// 单线路会话写出去**不出现** `routes` 与 `route_label` 两个键
    /// (与 v15 的字节形状一致,升级后 diff 里只有版本号)。
    #[test]
    fn a_single_route_session_writes_no_route_keys() {
        let s = toml::to_string_pretty(&single()).unwrap();
        assert!(!s.contains("routes"), "{s}");
        assert!(!s.contains("route_label"), "{s}");
    }

    /// 多线路往返:第 2 条线路连同它自己的跳板、标签原样读回。
    ///
    /// 自证会变红:给 `SessionRecord.routes` 加 `#[serde(skip)]`。
    #[test]
    fn a_multi_route_session_round_trips() {
        let mut f = single();
        f.session[0].route_label = Some("公司".into());
        f.session[0].routes.push(Route {
            label: Some("在家".into()),
            host: "127.0.0.1".into(),
            port: 47317,
            network: NetworkPrefs {
                proxy: None,
                jump: Some(vec![crate::network::JumpRef(crate::model::SessionId(6))]),
            },
        });
        let s = toml::to_string_pretty(&f).unwrap();
        assert!(s.contains("[[session.routes]]"), "{s}");
        let back: SessionsFile = toml::from_str(&s).unwrap();
        assert_eq!(back.session, f.session);
    }

    use crate::group::GroupRecord;
    use crate::model::{GroupId, SessionId};
    use crate::network::{JumpRef, ProxyChoice, ProxyEndpoint};

    fn route(host: &str, port: u16) -> Route {
        Route {
            label: None,
            host: host.into(),
            port,
            network: NetworkPrefs::default(),
        }
    }

    fn auth_proxy(host: &str) -> ProxyChoice {
        ProxyChoice::Socks5(ProxyEndpoint {
            host: host.into(),
            port: 1080,
            user: Some("u".into()),
        })
    }

    fn group_with(network: NetworkPrefs) -> GroupRecord {
        GroupRecord {
            id: GroupId(1),
            name: "g".into(),
            tags: Vec::new(),
            terminal: Default::default(),
            appearance: Default::default(),
            network,
            automation: Default::default(),
        }
    }

    /// 第 1 条线路由 connection + network + route_label 合成,其后接 `routes`。
    #[test]
    fn all_routes_puts_the_connection_first() {
        let mut f = single();
        let rec = &mut f.session[0];
        rec.route_label = Some("公司".into());
        rec.routes.push(route("127.0.0.1", 47317));
        let all = rec.all_routes();
        assert_eq!(all.len(), 2);
        assert_eq!((all[0].host.as_str(), all[0].port), ("a.example", 22));
        assert_eq!(all[0].label.as_deref(), Some("公司"));
        assert_eq!(all[1].port, 47317);
    }

    /// `set_routes` 是 `all_routes` 的逆:第 1 条写回 connection/network/route_label。
    /// 协议留在设备层,不被线路动到。
    #[test]
    fn set_routes_is_the_inverse_of_all_routes() {
        let mut f = single();
        let rec = &mut f.session[0];
        let mut second = route("b.example", 2222);
        second.label = Some("备用".into());
        rec.set_routes(vec![second.clone(), route("a.example", 22)])
            .unwrap();
        assert_eq!(rec.connection.host, "b.example");
        assert_eq!(rec.connection.port, 2222);
        assert_eq!(rec.connection.protocol, crate::model::Protocol::Ssh);
        assert_eq!(rec.route_label.as_deref(), Some("备用"));
        assert_eq!(rec.routes, vec![route("a.example", 22)]);
        assert_eq!(rec.all_routes()[0], second);
    }

    /// 最后一条线路不可删。
    #[test]
    fn a_session_cannot_be_left_with_no_route() {
        let mut f = single();
        assert_eq!(f.session[0].set_routes(Vec::new()), Err(RouteIssue::Empty));
        assert_eq!(f.session[0].connection.host, "a.example", "拒绝时不许改动");
    }

    /// 线路自己没设的,取分组的;设了的(含显式直连)以线路为准。
    #[test]
    fn effective_network_falls_back_to_the_group() {
        let g = group_with(NetworkPrefs {
            proxy: Some(auth_proxy("p")),
            jump: Some(vec![JumpRef(SessionId(6))]),
        });
        let inherit = route("h", 22);
        assert_eq!(
            effective_network(&inherit, Some(&g)),
            (Some(auth_proxy("p")), vec![JumpRef(SessionId(6))])
        );
        let mut explicit = route("h", 22);
        explicit.network = NetworkPrefs {
            proxy: Some(ProxyChoice::Direct),
            jump: Some(Vec::new()),
        };
        assert_eq!(
            effective_network(&explicit, Some(&g)),
            (Some(ProxyChoice::Direct), Vec::new())
        );
        assert!(is_plain(&explicit, Some(&g)));
        assert!(!is_plain(&inherit, Some(&g)));
        assert!(is_plain(&inherit, None));
    }

    /// D9:一格代理口令只能服务一个认证代理端点。
    ///
    /// 自证会变红:把 `validate_routes` 里的 `> 1` 改成 `> 2`。
    #[test]
    fn two_different_authenticated_proxies_are_refused() {
        let mut a = route("h", 22);
        a.network.proxy = Some(auth_proxy("p1"));
        let mut b = route("h2", 22);
        b.network.proxy = Some(auth_proxy("p2"));
        assert_eq!(
            validate_routes(&[a.clone(), b], None),
            Err(RouteIssue::TooManyAuthProxies)
        );
        // 同一个端点出现两次不算两个。
        assert_eq!(validate_routes(&[a.clone(), a], None), Ok(()));
    }

    /// 两条线路都继承分组的同一个认证代理:合法。
    #[test]
    fn two_routes_inheriting_the_same_group_proxy_are_fine() {
        let g = group_with(NetworkPrefs {
            proxy: Some(auth_proxy("p")),
            jump: None,
        });
        assert_eq!(
            validate_routes(&[route("h", 22), route("h2", 22)], Some(&g)),
            Ok(())
        );
    }

    /// 免认证代理不占口令格,不受限制。
    #[test]
    fn unauthenticated_proxies_are_not_counted() {
        let open = |h: &str| {
            let mut r = route(h, 22);
            r.network.proxy = Some(ProxyChoice::HttpConnect(ProxyEndpoint {
                host: h.into(),
                port: 8080,
                user: None,
            }));
            r
        };
        assert_eq!(validate_routes(&[open("p1"), open("p2")], None), Ok(()));
    }

    #[test]
    fn auto_labels() {
        use crate::model::SessionId;
        let plain = Route {
            label: None,
            host: "h".into(),
            port: 22,
            network: NetworkPrefs::default(),
        };
        assert_eq!(display_label(&plain, &[], None, |_| None), "直连");
        let blank = Route {
            label: Some("  ".into()),
            ..plain.clone()
        };
        assert_eq!(
            display_label(&blank, &[], None, |_| None),
            "直连",
            "空白名字等于没起"
        );
        let proxy = Some(ProxyChoice::Socks5(ProxyEndpoint {
            host: "p".into(),
            port: 1080,
            user: None,
        }));
        assert_eq!(
            display_label(&plain, &[], proxy.as_ref(), |_| None),
            "经代理"
        );
        let chain = [JumpRef(SessionId(7))];
        assert_eq!(
            display_label(&plain, &chain, proxy.as_ref(), |_| Some("J".into())),
            "经「J」",
            "跳板优先于代理"
        );
        assert_eq!(
            display_label(&plain, &chain, None, |_| None),
            "经跳板",
            "跳板悬空时不编名字"
        );
    }

    #[test]
    fn a_device_is_routed_only_when_no_route_is_plain() {
        use crate::model::SessionId;
        let mut rec = single().session.remove(0);
        assert!(!is_routed(&rec, None));
        rec.network.jump = Some(vec![JumpRef(SessionId(2))]);
        assert!(is_routed(&rec, None));
        rec.routes.push(Route {
            label: None,
            host: "h2".into(),
            port: 22,
            network: NetworkPrefs::default(),
        });
        assert!(
            !is_routed(&rec, None),
            "有一条直连线路就不算「经路由」(F304 排序)"
        );
    }
}
