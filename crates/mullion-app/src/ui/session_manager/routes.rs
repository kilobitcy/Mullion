//! F413-a:表单里的线路。选中那条的内容在 `EditorBuffer` 的工作字段里
//! (`route_label/host/port/proxy_*/jump_*`),其余在 `EditorBuffer.routes` 快照里。
//! 一切结构操作先 [`EditorBuffer::flush_route`],否则工作副本里的改动会丢。
//!
//! **代理口令不在这里**:每台设备只有一格(设计 D9),仍是 `EditorBuffer.proxy_password`。

use mullion_store::route::Route;
use mullion_store::{JumpRef, NetworkPrefs, ProxyChoice, ProxyEndpoint, SessionId};

use super::buffer::{EditorBuffer, JumpModeUi, ProxyModeUi};

/// 一条线路的表单形态。字段与 `EditorBuffer` 的同名工作字段一一对应。
#[derive(Debug, Clone, PartialEq)]
pub struct RouteForm {
    pub label: String,
    pub host: String,
    pub port: String,
    pub proxy_mode: ProxyModeUi,
    pub proxy_host: String,
    pub proxy_port: String,
    pub proxy_user: String,
    pub jump_mode: JumpModeUi,
    pub jump_chain: Vec<SessionId>,
}

/// 代理端点 → 表单里的主机/端口/用户三格。
fn fill_proxy(f: &mut RouteForm, ep: &ProxyEndpoint) {
    f.proxy_host = ep.host.clone();
    f.proxy_port = ep.port.to_string();
    f.proxy_user = ep.user.clone().unwrap_or_default();
}

impl RouteForm {
    pub fn from_route(r: &Route) -> Self {
        let mut f = RouteForm {
            label: r.label.clone().unwrap_or_default(),
            host: r.host.clone(),
            port: r.port.to_string(),
            proxy_mode: ProxyModeUi::Inherit,
            proxy_host: String::new(),
            proxy_port: "1080".into(),
            proxy_user: String::new(),
            jump_mode: JumpModeUi::Inherit,
            jump_chain: Vec::new(),
        };
        match &r.network.proxy {
            None => f.proxy_mode = ProxyModeUi::Inherit,
            Some(ProxyChoice::Direct) => f.proxy_mode = ProxyModeUi::Direct,
            Some(ProxyChoice::Socks5(ep)) => {
                f.proxy_mode = ProxyModeUi::Socks5;
                fill_proxy(&mut f, ep);
            }
            Some(ProxyChoice::HttpConnect(ep)) => {
                f.proxy_mode = ProxyModeUi::HttpConnect;
                fill_proxy(&mut f, ep);
            }
        }
        // 三态回填。注意 `Some(vec![])` → 「无」而不是「自定义 + 空链」:
        // 二者写回时等价,但 UI 上「自定义但一跳都没配」是个说不清的中间态。
        f.jump_mode = match &r.network.jump {
            None => JumpModeUi::Inherit,
            Some(c) if c.is_empty() => JumpModeUi::None,
            Some(c) => {
                f.jump_chain = c.iter().map(|j| j.0).collect();
                JumpModeUi::Custom
            }
        };
        f
    }

    /// 表单 → 线路。
    ///
    /// 走查 15:端口校验只有一处真源(`validate::port`),UI 上的红字和这里的
    /// 保存拦截判的是同一个函数——否则会出现「红字说没问题、保存又失败」。
    pub fn to_route(&self) -> Result<Route, String> {
        let host = self.host.trim();
        if host.is_empty() {
            return Err("主机不能为空".into());
        }
        let port = super::validate::port(&self.port).map_err(str::to_string)?;
        let proxy = match self.proxy_mode {
            ProxyModeUi::Inherit => None,
            ProxyModeUi::Direct => Some(ProxyChoice::Direct),
            ProxyModeUi::Socks5 | ProxyModeUi::HttpConnect => {
                let pport: u16 = self
                    .proxy_port
                    .trim()
                    .parse()
                    .map_err(|_| "代理端口非法,须为 1-65535 的整数".to_string())?;
                let ep = ProxyEndpoint {
                    host: self.proxy_host.trim().to_string(),
                    port: pport,
                    user: Some(self.proxy_user.trim().to_string()).filter(|u| !u.is_empty()),
                };
                Some(if self.proxy_mode == ProxyModeUi::Socks5 {
                    ProxyChoice::Socks5(ep)
                } else {
                    ProxyChoice::HttpConnect(ep)
                })
            }
        };
        // 「无」写 `Some(vec![])` 而不是 `None`:后者是继承,分组一旦配了跳板就会
        // 被拉回去走跳板 —— 用户选的明明是「无」。
        let jump = match self.jump_mode {
            JumpModeUi::None => Some(Vec::new()),
            JumpModeUi::Inherit => None,
            JumpModeUi::Custom => Some(self.jump_chain.iter().map(|id| JumpRef(*id)).collect()),
        };
        Ok(Route {
            label: Some(self.label.trim().to_string()).filter(|l| !l.is_empty()),
            host: host.to_string(),
            port,
            network: NetworkPrefs { proxy, jump },
        })
    }
}

impl EditorBuffer {
    /// 工作字段 → 一条 `RouteForm`。
    pub(crate) fn take_route(&self) -> RouteForm {
        RouteForm {
            label: self.route_label.clone(),
            host: self.host.clone(),
            port: self.port.clone(),
            proxy_mode: self.proxy_mode,
            proxy_host: self.proxy_host.clone(),
            proxy_port: self.proxy_port.clone(),
            proxy_user: self.proxy_user.clone(),
            jump_mode: self.jump_mode,
            jump_chain: self.jump_chain.clone(),
        }
    }

    /// 一条 `RouteForm` → 工作字段。
    pub(crate) fn put_route(&mut self, f: RouteForm) {
        self.route_label = f.label;
        self.host = f.host;
        self.port = f.port;
        self.proxy_mode = f.proxy_mode;
        self.proxy_host = f.proxy_host;
        self.proxy_port = f.proxy_port;
        self.proxy_user = f.proxy_user;
        self.jump_mode = f.jump_mode;
        self.jump_chain = f.jump_chain;
    }

    /// 把工作副本写回快照。所有结构操作的第一步。
    pub(crate) fn flush_route(&mut self) {
        let f = self.take_route();
        match self.routes.get_mut(self.route_sel) {
            Some(slot) => *slot = f,
            // 不变量破了(不该发生):宁可补一条,也不丢用户的输入。
            None => {
                self.routes.push(f);
                self.route_sel = self.routes.len() - 1;
            }
        }
    }

    pub(crate) fn select_route(&mut self, i: usize) {
        if i >= self.routes.len() || i == self.route_sel {
            return;
        }
        self.flush_route();
        self.route_sel = i;
        self.put_route(self.routes[i].clone());
    }

    /// 新线路:空主机、端口 22,其余取 `EditorBuffer::default()` 的值(与新建会话的默认一致)。
    pub(crate) fn add_route(&mut self) {
        self.flush_route();
        let blank = EditorBuffer::default().take_route();
        self.routes.push(blank.clone());
        self.route_sel = self.routes.len() - 1;
        self.put_route(blank);
    }

    /// 最后一条不可删(设计 §6)。
    pub(crate) fn remove_route(&mut self, i: usize) {
        if self.routes.len() <= 1 || i >= self.routes.len() {
            return;
        }
        self.flush_route();
        self.routes.remove(i);
        if self.route_sel > i || self.route_sel >= self.routes.len() {
            self.route_sel = self.route_sel.saturating_sub(1);
        }
        self.put_route(self.routes[self.route_sel].clone());
    }

    /// 交换 `a`、`b` 两条。选中跟着线路走。
    pub(crate) fn move_route(&mut self, a: usize, b: usize) {
        if a >= self.routes.len() || b >= self.routes.len() || a == b {
            return;
        }
        self.flush_route();
        self.routes.swap(a, b);
        if self.route_sel == a {
            self.route_sel = b;
        } else if self.route_sel == b {
            self.route_sel = a;
        }
    }

    /// 全部线路(含工作副本里的最新改动),按顺序转成 `Route`。
    /// 多条时报错带上「第 N 条线路」,单条时与今天的文案一字不差。
    pub(crate) fn all_routes_out(&self) -> Result<Vec<Route>, String> {
        let multi = self.routes.len() > 1;
        self.routes
            .iter()
            .enumerate()
            .map(|(i, f)| {
                // 选中那格的快照可能是旧的,最新内容在工作字段里;
                // 不 clone 整个缓冲(含口令与书签)。
                if i == self.route_sel {
                    self.take_route()
                } else {
                    f.clone()
                }
                .to_route()
                .map_err(|e| {
                    if multi {
                        format!("第 {} 条线路:{e}", i + 1)
                    } else {
                        e
                    }
                })
            })
            .collect()
    }

    /// 「测试连接」用的草稿:只校验、只用选中那条线路,别的线路填错不拦它。
    pub(crate) fn probe_draft(&self) -> Result<mullion_store::SessionDraft, String> {
        let route = self.take_route().to_route()?;
        super::buffer::build_draft_with(self, vec![route]).map(|(d, _)| d)
    }

    /// 脏判定与「选中哪条」无关:先 flush,再把选中挪回第 1 条。
    pub(crate) fn normalized(&self) -> EditorBuffer {
        let mut me = self.clone();
        me.flush_route();
        me.route_sel = 0;
        me.put_route(me.routes[0].clone());
        me
    }
}

/// 测试连接的结果是否已过期:表单动过,或换了正在看的线路。
pub(crate) fn probe_stale(cur: &EditorBuffer, at_probe: &EditorBuffer) -> bool {
    super::buffer::is_dirty(cur, at_probe) || cur.route_sel != at_probe.route_sel
}

/// 线路层面不能保存的原因(端口/主机填错、认证代理冲突)。`None` = 可以保存。
pub(crate) fn route_issue(
    buf: &EditorBuffer,
    group: Option<&mullion_store::GroupRecord>,
) -> Option<String> {
    match buf.all_routes_out() {
        Err(e) => Some(e),
        Ok(rs) => mullion_store::route::validate_routes(&rs, group)
            .err()
            .map(|e| e.to_string()),
    }
}

/// 一条线路的显示标签:由 store 的 `display_label` 起
/// (与拨号时 `RouteCand.label` 同一个函数),继承的跳板/代理按分组解析。
/// 代理端口坏了等转不成 `Route` 时,退到用户起的名字,没起就「线路」。
pub(crate) fn row_label(
    f: &RouteForm,
    group: Option<&mullion_store::GroupRecord>,
    name_of: impl Fn(SessionId) -> Option<String>,
) -> String {
    let mut probe = f.clone();
    if super::validate::port(&probe.port).is_err() {
        probe.port = "22".into();
    }
    if probe.host.trim().is_empty() {
        probe.host = "?".into();
    }
    match probe.to_route() {
        Ok(r) => {
            let (proxy, chain) = mullion_store::route::effective_network(&r, group);
            mullion_store::route::display_label(&r, &chain, proxy.as_ref(), name_of)
        }
        Err(_) => Some(f.label.trim().to_string())
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| "线路".into()),
    }
}

/// 列表一行:「标签 · host:port」。端口没填好时原样显示用户输入,
/// 不因一格错把整行变空。
pub(crate) fn row_text(
    f: &RouteForm,
    group: Option<&mullion_store::GroupRecord>,
    name_of: impl Fn(SessionId) -> Option<String>,
) -> String {
    format!(
        "{} · {}:{}",
        row_label(f, group, name_of),
        f.host.trim(),
        f.port.trim()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试连接测的是**正在编辑的那条**线路。
    #[test]
    fn the_probe_targets_the_selected_route() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.user = "brain".into();
        buf.select_route(1);
        let d = buf.probe_draft().unwrap();
        assert_eq!(
            (d.connection.host.as_str(), d.connection.port),
            ("127.0.0.1", 47317)
        );
        assert_eq!(d.network.jump, Some(vec![JumpRef(SessionId(9))]));
    }

    /// 别的线路端口填错,不拦选中线路的测试连接。
    #[test]
    fn a_bad_other_route_does_not_block_probing_the_selected_one() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.user = "brain".into();
        buf.select_route(1);
        buf.port = "x".into();
        buf.select_route(0);
        let d = buf.probe_draft().unwrap();
        assert_eq!(d.connection.host, "192.0.2.23");
    }

    /// 换了选中线路,上一次的测试结果就不再适用(哪怕什么都没改)。
    #[test]
    fn switching_route_makes_a_probe_result_stale() {
        let at_probe = EditorBuffer::from_record(&two_route_record());
        let mut cur = at_probe.clone();
        cur.select_route(1);
        assert!(probe_stale(&cur, &at_probe));
        cur.select_route(0);
        assert!(!probe_stale(&cur, &at_probe));
    }

    /// 两条线路各配一个不同的认证代理:编辑时就给出原因(保存按钮据此禁用)。
    #[test]
    fn two_auth_proxies_are_reported_while_editing() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        for i in 0..2 {
            buf.select_route(i);
            buf.proxy_mode = ProxyModeUi::Socks5;
            buf.proxy_host = format!("p{i}");
            buf.proxy_user = "u".into();
        }
        assert!(route_issue(&buf, None).unwrap().contains("代理"));
    }

    fn route(host: &str, port: u16, network: NetworkPrefs) -> Route {
        Route {
            label: None,
            host: host.into(),
            port,
            network,
        }
    }

    #[test]
    fn a_route_row_shows_its_auto_label_and_address() {
        let f = RouteForm::from_route(&route(
            "127.0.0.1",
            47317,
            NetworkPrefs {
                proxy: None,
                jump: Some(vec![JumpRef(SessionId(9))]),
            },
        ));
        let name_of = |id: SessionId| (id == SessionId(9)).then(|| "J".to_string());
        assert_eq!(row_text(&f, None, name_of), "经「J」 · 127.0.0.1:47317");
        let mut bad = f.clone();
        bad.port = "x".into();
        assert_eq!(
            row_text(&bad, None, name_of),
            "经「J」 · 127.0.0.1:x",
            "端口没填好也照原样显示,不吞掉整行"
        );
    }

    /// 线路跳板为「继承」时,标签取分组的跳板名(`group = Some`)。
    #[test]
    fn a_route_row_label_follows_the_group_jump_when_inheriting() {
        let f = RouteForm::from_route(&route("h", 22, NetworkPrefs::default()));
        let group = mullion_store::GroupRecord {
            id: mullion_store::GroupId(1),
            name: "g".into(),
            tags: Vec::new(),
            terminal: Default::default(),
            appearance: Default::default(),
            network: NetworkPrefs {
                proxy: None,
                jump: Some(vec![JumpRef(SessionId(9))]),
            },
            automation: Default::default(),
        };
        let name_of = |id: SessionId| (id == SessionId(9)).then(|| "GJ".to_string());
        assert_eq!(row_text(&f, Some(&group), name_of), "经「GJ」 · h:22");
        assert_eq!(row_text(&f, None, name_of), "直连 · h:22", "无分组则直连");
    }

    /// 读进来再写出去必须原样:线路本身、跳板三态、代理三种都不能走样。
    #[test]
    fn a_route_survives_form_round_trip() {
        let cases = [
            route("a", 22, NetworkPrefs::default()),
            route(
                "b",
                2222,
                NetworkPrefs {
                    proxy: Some(ProxyChoice::Direct),
                    jump: Some(Vec::new()),
                },
            ),
            route(
                "c",
                8080,
                NetworkPrefs {
                    proxy: Some(ProxyChoice::HttpConnect(ProxyEndpoint {
                        host: "h".into(),
                        port: 3128,
                        user: Some("v".into()),
                    })),
                    jump: None,
                },
            ),
            route(
                "d",
                22,
                NetworkPrefs {
                    proxy: Some(ProxyChoice::Socks5(ProxyEndpoint {
                        host: "p".into(),
                        port: 1080,
                        user: None,
                    })),
                    jump: None,
                },
            ),
            Route {
                label: Some("在家".into()),
                host: "127.0.0.1".into(),
                port: 47317,
                network: NetworkPrefs {
                    proxy: Some(ProxyChoice::Socks5(ProxyEndpoint {
                        host: "p".into(),
                        port: 1080,
                        user: Some("u".into()),
                    })),
                    jump: Some(vec![JumpRef(SessionId(6))]),
                },
            },
        ];
        for r in cases {
            assert_eq!(RouteForm::from_route(&r).to_route().unwrap(), r);
        }
    }

    /// 空白标签等于没起(写回 `None`,界面自动起名)。
    #[test]
    fn a_blank_label_is_written_as_none() {
        let mut f = RouteForm::from_route(&route("a", 22, NetworkPrefs::default()));
        f.label = "  ".into();
        assert_eq!(f.to_route().unwrap().label, None);
    }

    #[test]
    fn a_route_with_an_empty_host_is_refused() {
        let mut f = RouteForm::from_route(&route("a", 22, NetworkPrefs::default()));
        f.host = " ".into();
        assert!(f.to_route().is_err());
    }

    use mullion_store::SessionRecord;

    /// 两条线路的会话记录。
    fn two_route_record() -> SessionRecord {
        let mut r = super::super::buffer::tests_support::record("Brain", "192.0.2.23");
        r.route_label = Some("公司".into());
        r.routes.push(route(
            "127.0.0.1",
            47317,
            NetworkPrefs {
                proxy: None,
                jump: Some(vec![JumpRef(SessionId(9))]),
            },
        ));
        r
    }

    #[test]
    fn from_record_loads_every_route_and_selects_the_first() {
        let buf = EditorBuffer::from_record(&two_route_record());
        assert_eq!(buf.routes.len(), 2);
        assert_eq!(buf.route_sel, 0);
        assert_eq!(buf.host, "192.0.2.23");
        assert_eq!(buf.route_label, "公司");
    }

    /// 切到第 2 条再改主机,切回来:两条各自的改动都在。
    /// 自证会变红:`select_route` 里去掉开头的 `flush_route()`。
    #[test]
    fn edits_survive_switching_between_routes() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.host = "10.0.0.1".into();
        buf.select_route(1);
        assert_eq!(buf.host, "127.0.0.1");
        buf.port = "47318".into();
        buf.select_route(0);
        assert_eq!(buf.host, "10.0.0.1");
        let out = buf.all_routes_out().unwrap();
        assert_eq!(out[0].host, "10.0.0.1");
        assert_eq!(out[1].port, 47318);
    }

    /// 删掉正选中的那条:选中落到相邻一条,工作副本换成它的内容。
    #[test]
    fn removing_the_selected_route_selects_a_neighbour() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.select_route(1);
        buf.remove_route(1);
        assert_eq!(buf.routes.len(), 1);
        assert_eq!(buf.route_sel, 0);
        assert_eq!(buf.host, "192.0.2.23");
    }

    #[test]
    fn the_last_route_cannot_be_removed() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.remove_route(1);
        buf.remove_route(0);
        assert_eq!(buf.routes.len(), 1, "最后一条不可删");
    }

    /// 移动时选中跟着那条线路走,不停在原下标上。
    #[test]
    fn moving_keeps_the_selection_on_the_same_route() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.move_route(0, 1);
        assert_eq!(buf.route_sel, 1);
        assert_eq!(buf.host, "192.0.2.23");
        assert_eq!(buf.all_routes_out().unwrap()[0].port, 47317);
    }

    #[test]
    fn adding_a_route_selects_the_new_blank_one() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.add_route();
        assert_eq!(buf.routes.len(), 3);
        assert_eq!(buf.route_sel, 2);
        assert_eq!(buf.host, "");
        assert_eq!(buf.port, "22");
    }

    /// 只是换了选中、什么都没改:不算脏(否则切走时白弹一次确认)。
    /// 自证会变红:`is_dirty` 改回 `buf != baseline`。
    #[test]
    fn switching_the_selected_route_alone_is_not_dirty() {
        let base = EditorBuffer::from_record(&two_route_record());
        let mut buf = base.clone();
        buf.select_route(1);
        assert!(!super::super::buffer::is_dirty(&buf, &base));
        buf.port = "1".into();
        assert!(super::super::buffer::is_dirty(&buf, &base));
    }

    /// 保存写的是第 1 条线路,不是正在看的那条。
    /// 自证会变红:`build_draft` 改回读 `buf.host`。
    #[test]
    fn the_draft_connection_is_the_first_route_not_the_selected_one() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.user = "brain".into();
        buf.select_route(1);
        let (d, _) = super::super::buffer::build_draft(&buf).unwrap();
        assert_eq!(d.connection.host, "192.0.2.23");
        assert_eq!(d.connection.port, 22);
    }

    /// 第 2 条线路端口填错,保存被拦下,且报的是哪一条。
    #[test]
    fn a_bad_port_on_another_route_blocks_the_save_and_names_the_route() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.select_route(1);
        buf.port = "99999".into();
        buf.select_route(0);
        let e = buf.all_routes_out().unwrap_err();
        assert!(e.contains("第 2 条线路"), "{e}");
    }

    fn three_route_record() -> SessionRecord {
        let mut r = two_route_record();
        r.routes
            .push(route("10.9.9.9", 2200, NetworkPrefs::default()));
        r
    }

    /// 删掉选中线路之前的一条:选中下标跟着减一,工作字段仍是那条线路。
    #[test]
    fn removing_a_route_before_the_selected_one_shifts_the_selection() {
        // 4 条:删完还剩 3 条,选中下标 2 仍在范围内,只能靠「删的在选中之前」这一支减一。
        let mut rec = three_route_record();
        rec.routes
            .push(route("10.8.8.8", 2300, NetworkPrefs::default()));
        let mut buf = EditorBuffer::from_record(&rec);
        buf.select_route(2);
        buf.remove_route(0);
        assert_eq!(buf.route_sel, 1);
        assert_eq!(buf.host, "10.9.9.9");
        assert_eq!(buf.port, "2200");
    }

    /// 删掉选中线路之后的一条:选中不动。
    #[test]
    fn removing_a_route_after_the_selected_one_keeps_the_selection() {
        let mut buf = EditorBuffer::from_record(&three_route_record());
        buf.remove_route(2);
        assert_eq!(buf.route_sel, 0);
        assert_eq!(buf.host, "192.0.2.23");
        assert_eq!(buf.routes.len(), 2);
    }

    /// 选中的是被换到前面的那条:选中跟过去,工作字段不变。
    #[test]
    fn moving_the_selected_route_carries_the_selection_along() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.select_route(1);
        buf.move_route(1, 0);
        assert_eq!(buf.route_sel, 0);
        assert_eq!(buf.host, "127.0.0.1");
        assert_eq!(buf.all_routes_out().unwrap()[0].port, 47317);

        // 选中的是被换走的另一端(`b`):同样跟着走。
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.move_route(1, 0);
        assert_eq!(buf.route_sel, 1);
        assert_eq!(buf.host, "192.0.2.23");
    }

    /// 单线路时错误文案不带「第 N 条线路」前缀(与改造前一字不差)。
    #[test]
    fn a_single_route_error_has_no_route_prefix() {
        let mut buf =
            EditorBuffer::from_record(&super::super::buffer::tests_support::record("A", "h"));
        buf.port = "99999".into();
        let e = buf.all_routes_out().unwrap_err();
        assert!(!e.contains("条线路"), "{e}");
    }

    /// 加一条又删掉:表单回到原样,不算脏。
    #[test]
    fn adding_then_removing_a_route_is_not_dirty() {
        let base = EditorBuffer::from_record(&two_route_record());
        let mut buf = base.clone();
        buf.add_route();
        buf.remove_route(2);
        assert!(!super::super::buffer::is_dirty(&buf, &base));
    }
}
