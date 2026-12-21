//! 换节点弹窗:把某一块分屏挂到另一条会话上。
//!
//! 入口是 pane 标题条上的换节点按钮(`pane_title::TitleAction::rehost`)。这里只
//! **选**节点 —— 真正的断开/重连由 `app.rs::spawn_rehost` 做。
//!
//! **这个弹窗要登记进 `app.rs::modal_open` 的 `Modal` 枚举**:里面有搜索框,
//! 不算模态的话敲的字会同时漏给远端 shell(T8)。**不进 `touched_store`**:
//! 它一行 store 都不写(同 `tab_props` 的姿态)。
//!
//! 只列 `Protocol::Ssh` 的会话:SFTP 节点没有 PTY,换过去只会得到一块永远
//! 不出字的黑屏。这是过滤而不是禁用 —— 灰着一条永远点不动的项,比不列出来
//! 更让人以为是 bug。

use mullion_core::layout::PaneId;
use mullion_store::{ColorTarget, GroupRecord, Protocol, SessionId, SessionRecord};

use crate::theme::{self, Theme};

/// 列表里一行的 id。**必须是稳定的、按会话主键推出来的** —— 由 egui 自动
/// 分配的话,「点第 N 行」在测试里就只能靠猜坐标,而这个弹窗唯一的功能就是
/// 「点对行」。
///
/// `salt` 区分「最近连过」段与主段(F258):主段不去重,同一条会话可能在
/// 两段各画一次,不带 salt 的话两处 id 相同,egui 会让其中一段整段点不动
/// 且不报错(形状同 `project_row::row_id`——项目也要在三处列表里各画一次)。
fn row_id(salt: &'static str, id: SessionId) -> egui::Id {
    egui::Id::new(("rehost_row", salt, id.0))
}

/// 弹窗那块 `Area` 的 id。`show` 与测试都从这里取(同 `pane_title::area_id`
/// 的姿态)——`ctx.memory(|m| m.area_rect(id))` 是「它到底画在哪儿」唯一
/// 能自动验的抓手。按 pane 分 id:两块分屏各自开着的话不该互相抢位置。
pub(crate) fn area_id(pane: PaneId) -> egui::Id {
    egui::Id::new(("rehost_area", pane.0))
}

/// 弹窗离 pane 边缘的留白。
const INSET: f32 = 8.0;

/// 固定部分(说明行 + 搜索框 + 分隔线 + 取消按钮 + 边框内边距)的高度预算。
/// 列表高度 = pane 可用高度 − 这个数,所以宁可估大一点:估小了列表会把取消
/// 按钮顶出 pane 外面,而那是唯一的退出口。
const CHROME_H: f32 = 120.0;

/// 弹窗的状态。`Some` = 开着,里面记着要换的是哪块 pane。
pub struct RehostDraft {
    pub pane: PaneId,
    /// 搜索框里的字。会话多起来之后翻列表不现实。
    pub filter: String,
}

impl RehostDraft {
    pub fn new(pane: PaneId) -> Self {
        Self {
            pane,
            filter: String::new(),
        }
    }
}

/// 用户在弹窗里的结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RehostAction {
    /// 选定了节点。`pane` 一并带出来 —— `app.rs` 收到时弹窗已经关了,
    /// 从 draft 里读不到了。
    Pick {
        pane: PaneId,
        session: SessionId,
    },
    Cancel,
}

/// 一条会话在这个列表里是否匹配搜索词。大小写不敏感,名字和地址都算。
fn matches(rec: &SessionRecord, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let n = needle.to_lowercase();
    rec.identity.name.to_lowercase().contains(&n)
        || rec.connection.host.to_lowercase().contains(&n)
        // F411:多线路设备的其余线路主机也算。
        || rec.routes.iter().any(|r| r.host.to_lowercase().contains(&n))
}

/// 这一帧该列出哪些会话。**顺序来自会话管理器左栏的 `visible_order`**——
/// 两边各排一套的话,左栏里挨着的两条在这儿会隔着半屏,而用户是照着左栏的
/// 记忆找的(F130)。搜索词传空:借它的**顺序**,不借它的过滤规则(左栏还搜
/// 标签,这里只搜名字和地址)。
///
/// `Protocol::Ssh` 同时替掉了原先那道协议过滤:SFTP 节点没有 PTY,换过去
/// 只有一块永远不出字的黑屏。
fn visible<'a>(
    sessions: &'a [SessionRecord],
    groups: &[GroupRecord],
    needle: &str,
) -> Vec<&'a SessionRecord> {
    crate::ui::session_manager::list::visible_order(sessions, groups, "", Protocol::Ssh)
        .into_iter()
        .filter_map(|id| sessions.iter().find(|r| r.id == id))
        .filter(|r| matches(r, needle))
        .collect()
}

/// 「最近连过」段最多列几条。
///
/// **3 而不是 5**:这个弹窗按 pane 定位,取值时滚动区高度封顶 260pt(F259
/// 之后改成跟着 pane 走,但**小分屏仍然是这个量级**,取舍照旧)。实测这一段
/// 的开销是 段头 16 + 每行 27 + 分隔线 9;按 260pt 算,取 3 条占 106pt,主段
/// 还剩 154pt ≈ 5.7 行,取 5 条占 160pt,主段只剩 100pt ≈ 3.7 行。
///
/// 差的那两行**不是**"下面没东西了"(还在滚动区里,往下滚就有),而是主段
/// (与会话管理器左栏同序)才是"照记忆找"的那一半 —— 一眼能扫到的行数从
/// 5 掉到 3,靠记忆定位就得先滚动,而滚动时没有参照物。
const RECENT_N: usize = 3;

/// 顶部「最近连过」段列哪几条。
///
/// **搜索框非空时整段收起**(设计 D11):主段不去重,两段都过滤的话,一个
/// 五行的框里会出现两个一模一样的行 —— 短列表里的视觉重复是实打实的代价,
/// 而"我记得最近连过某台,搜个关键字"这个动作里时间序帮不上忙(用户已经
/// 明确知道要找谁)。
///
/// 从没连上过的(`last_connected_at` 为 `None`)不进这一段 —— 段名就叫
/// 「最近连过」。一条都没有时返回空,调用方连分隔线一起不画。
///
/// 只收 `Protocol::Ssh`,理由同 `visible`:SFTP 节点没有 PTY,换过去只有
/// 一块永远不出字的黑屏。
fn recent<'a>(sessions: &'a [SessionRecord], needle: &str) -> Vec<&'a SessionRecord> {
    if !needle.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<&SessionRecord> = sessions
        .iter()
        .filter(|r| r.connection.protocol == Protocol::Ssh)
        .filter(|r| r.last_connected_at.is_some())
        .collect();
    // 时间倒序;同刻按 id 升序兜底(不能靠 sort 的稳定性,那样顺序取决于
    // 磁盘上 `[[session]]` 的书写次序)。
    out.sort_by(|a, b| {
        b.last_connected_at
            .cmp(&a.last_connected_at)
            .then(a.id.0.cmp(&b.id.0))
    });
    out.truncate(RECENT_N);
    out
}

/// 画一行。手写而不是 `ui.add(Button)`:egui 0.30 的 `Button` 没有任何
/// 指定 id 的接口,而稳定 id 是「点对行」可测的前提(同 `pane_title` 里
/// 那个 `small_action_button`)。
fn row(
    ui: &mut egui::Ui,
    rec: &SessionRecord,
    color: Option<egui::Color32>,
    t: &Theme,
    salt: &'static str,
) -> bool {
    let text = if rec.connection.host.is_empty() {
        rec.identity.name.clone()
    } else {
        format!("{}  ({})", rec.identity.name, rec.connection.host)
    };
    let font = egui::FontId::proportional(14.0);
    let galley = ui
        .painter()
        .layout_no_wrap(text, font, theme::c32(t.fg_strong));
    let w = ui.available_width().max(galley.size().x + 16.0);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(w, galley.size().y + 8.0), egui::Sense::hover());
    let resp = ui.interact(rect, row_id(salt, rec.id), egui::Sense::click());
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, 3.0, theme::c32(t.panel_head));
    }
    if let Some(c) = color {
        let bar = egui::Rect::from_min_size(
            rect.min + egui::vec2(2.0, 3.0),
            egui::vec2(3.0, rect.height() - 6.0),
        );
        ui.painter().rect_filled(bar, 1.5, c);
    }
    ui.painter().galley(
        rect.min + egui::vec2(12.0, 4.0),
        galley,
        theme::c32(t.fg_strong),
    );
    resp.clicked()
}

/// 画换节点弹窗。`draft` 是唯一真值来源:`None` = 弹窗关着。
/// 返回本帧的结论,`None` = 还在挑。
///
/// `pane_rect` 是**发起它的那块 pane** 的矩形(逻辑点,由调用方从 `PaneGeom.px`
/// 除 `pixels_per_point` 换算)。弹窗钉在这块矩形里面:分屏之后飘在窗口正中的
/// 一个「换节点」框根本看不出换的是哪一块,而换错分屏是一次看不出错的误连
/// (两块 pane 长得一样)。`None` = 拿不到几何(pane 已经没了),退回整窗,
/// 总比画不出来强。
pub fn show(
    ctx: &egui::Context,
    t: &Theme,
    draft: &mut Option<RehostDraft>,
    sessions: &[SessionRecord],
    groups: &[GroupRecord],
    appearance: &crate::ui::badge::AppearanceCache,
    pane_rect: Option<egui::Rect>,
) -> Option<RehostAction> {
    let d = draft.as_mut()?;
    let pane = d.pane;
    // F267:Esc = 取消。理由与 `project_pick::show` 里同一行逐字相同 ——
    // 关弹窗的唯一出口是函数末尾那句 `*draft = None`,早退就绕过去了。
    let mut action = ctx
        .input(|i| i.key_pressed(egui::Key::Escape))
        .then_some(RehostAction::Cancel);
    let host = pane_rect.unwrap_or_else(|| ctx.screen_rect());
    let avail = host.shrink(INSET);
    let field_w = crate::ui::metrics::field_w(
        avail.width(),
        crate::ui::metrics::FIELD_W_M,
        2.0 * crate::ui::metrics::SP_M,
    );
    // F259:**只有下界,没有上界**。原来这里封顶 260 点 —— 分屏开得再高,
    // 列表也只给那么长,下面一大片空着而会话要一条条滚。上界本来就由
    // `avail.height()` 和 `constrain_to(host)` 管着,再叠一个常数封顶等于
    // 把「这块 pane 有多高」这条真值扔掉。
    let list_h = (avail.height() - CHROME_H).max(48.0);
    // 用 `Area` 而不是 `Window`:`Window` 的位置记在 egui memory 里、还能被拖走,
    // 「永远在这块 pane 里」就守不住了。`constrain_to` 保证内容比 pane 还大时
    // 是被推回边界内,而不是溢出到邻居分屏上。
    egui::Area::new(area_id(pane))
        .order(egui::Order::Foreground)
        .fixed_pos(avail.min)
        .constrain_to(host)
        .show(ctx, |ui| {
            ui.set_max_width(field_w + 2.0 * crate::ui::metrics::SP_M);
            // F259:**高度预算也得显式给**。`Area` 首帧走 sizing pass,拿的是
            // `style.spacing.default_area_size`(600×400)再 `at_most` 这块
            // pane —— 也就是说不说话的话高度被 400 点封着,里面的 `ScrollArea`
            // 再怎么放宽 `max_height` 也长不出来;之后每帧的预算又变成上一帧
            // 量到的尺寸(`Area::end` 里 `state.size = content_ui.min_size()`),
            // 缩过去就再也涨不回来。光去掉 `list_h` 的 260 上限只能长到 400,
            // 这一行才是把「这块 pane 有多高」真正接上去的地方。
            ui.set_max_height(avail.height());
            egui::Frame::popup(&ctx.style())
                .fill(theme::c32(t.panel_bg))
                .stroke(theme::stroke(t))
                .show(ui, |ui| {
                    crate::ui::annotate::mark(ui.ctx(), "换节点".to_string(), ui.max_rect());
                    ui.label(
                        egui::RichText::new("这块分屏要换到哪个节点").color(theme::c32(t.fg_muted)),
                    );
                    ui.add_space(crate::ui::metrics::SP_S);
                    crate::ui::search_box::search_box(
                        ui,
                        &mut d.filter,
                        egui::Id::new("rehost_search"),
                        "搜索名称或地址",
                        field_w,
                    );
                    ui.add_space(crate::ui::metrics::SP_S);
                    let recents = recent(sessions, &d.filter);
                    let rows = visible(sessions, groups, &d.filter);
                    if rows.is_empty() {
                        ui.label(
                            egui::RichText::new("没有可用的 SSH 会话")
                                .color(theme::c32(t.fg_muted)),
                        );
                    }
                    egui::ScrollArea::vertical()
                        .max_height(list_h)
                        .show(ui, |ui| {
                            ui.set_min_width(field_w);
                            // F258:「最近连过」段。放在滚动区**里面**而不是
                            // 上面 —— 放外面的话它会占掉 `CHROME_H` 没算过的
                            // 高度,把取消按钮顶出 pane 外,而那是这个模态
                            // 弹窗唯一的退出口。
                            if !recents.is_empty() {
                                ui.label(
                                    egui::RichText::new("最近连过")
                                        .size(11.0)
                                        .color(theme::c32(t.fg_muted)),
                                );
                                for rec in &recents {
                                    let color = appearance.get(rec.id).and_then(|a| {
                                        crate::ui::badge::should_paint(a, ColorTarget::ListItem)
                                    });
                                    if row(ui, rec, color, t, "recent") {
                                        action = Some(RehostAction::Pick {
                                            pane,
                                            session: rec.id,
                                        });
                                    }
                                }
                                ui.separator();
                            }
                            for rec in rows {
                                let color = appearance.get(rec.id).and_then(|a| {
                                    crate::ui::badge::should_paint(a, ColorTarget::ListItem)
                                });
                                if row(ui, rec, color, t, "main") {
                                    action = Some(RehostAction::Pick {
                                        pane,
                                        session: rec.id,
                                    });
                                }
                            }
                        });
                    ui.separator();
                    if ui.button("取消").clicked() {
                        action = Some(RehostAction::Cancel);
                    }
                });
        });
    if action.is_some() {
        *draft = None;
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::MULLION_DARK;
    use mullion_store::{Auth, AuthKind, Connection, Identity};

    /// F411:换节点弹窗的搜索也收全部线路主机。
    ///
    /// 自证会变红:删掉 `matches` 里的 `rec.routes` 那一支。
    #[test]
    fn search_finds_a_device_by_any_of_its_route_hosts_f411() {
        let mut rec = rec(1, "A", "a.example", Protocol::Ssh);
        rec.routes.push(mullion_store::Route {
            label: None,
            host: "203.0.113.77".into(),
            port: 22,
            network: Default::default(),
        });
        assert!(matches(&rec, "113.77"));
        assert!(!matches(&rec, "999.99"));
    }

    fn rec(id: u64, name: &str, host: &str, proto: Protocol) -> SessionRecord {
        SessionRecord {
            id: SessionId(id),
            modified_at: "2026-08-17T00:00:00Z".into(),
            identity: Identity {
                name: name.into(),
                note: String::new(),
                group_id: None,
                tags: Vec::new(),
            },
            connection: Connection {
                host: host.into(),
                port: 22,
                protocol: proto,
            },
            auth: Auth::inline("user", AuthKind::Password),
            terminal: Default::default(),
            appearance: Default::default(),
            network: Default::default(),
            automation: Default::default(),
            sftp: Default::default(),
            last_connected_at: None,
            route_label: None,
            routes: Vec::new(),
        }
    }

    /// F258 一批「最近连过」测试共用的最简构造 —— 只关心 id/name,主机和
    /// 协议走 `rec` 的默认值。
    fn base_session(id: u64, name: &str) -> SessionRecord {
        rec(id, name, "", Protocol::Ssh)
    }

    fn sess(id: u64, name: &str, connected: Option<&str>) -> SessionRecord {
        let mut r = base_session(id, name);
        r.last_connected_at = connected.map(str::to_string);
        r
    }

    /// 测试用的「那块分屏」。刻意不占满 900×700 的窗口,也刻意不从原点起:
    /// 弹窗要是没真的跟着 pane 走,下面那条几何断言才抓得住。
    fn pane() -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(120.0, 60.0), egui::vec2(520.0, 480.0))
    }

    /// 跑两帧预热(**时间必须显式推进**:`Area` 的 fade-in 没走完时内容
    /// 不可交互,点下去毫无反应 —— 同 `pane_title::click_button` 那个坑),
    /// 再在 `which` 的中心点一下,返回 `show` 的结论。
    fn click(
        draft: &mut Option<RehostDraft>,
        sessions: &[SessionRecord],
        which: egui::Id,
    ) -> Option<RehostAction> {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let cache = crate::ui::badge::AppearanceCache::default();
        let base = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 700.0),
            )),
            ..Default::default()
        };
        for t in [0.0_f64, 1.0] {
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(t),
                    ..base()
                },
                |ctx| {
                    show(
                        ctx,
                        &MULLION_DARK,
                        draft,
                        sessions,
                        &[],
                        &cache,
                        Some(pane()),
                    );
                },
            );
        }
        let rect = ctx
            .read_response(which)
            .unwrap_or_else(|| panic!("弹窗里找不到 {which:?}"))
            .rect;
        let pos = rect.center();
        let m = egui::Modifiers::default();
        let mut out = None;
        let _ = ctx.run(
            egui::RawInput {
                time: Some(2.0),
                events: vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: m,
                    },
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: m,
                    },
                ],
                ..base()
            },
            |ctx| {
                out = show(
                    ctx,
                    &MULLION_DARK,
                    draft,
                    sessions,
                    &[],
                    &cache,
                    Some(pane()),
                );
            },
        );
        out
    }

    /// 弹窗必须落在**发起它的那块 pane** 里。飘在窗口正中的话,分屏之后根本
    /// 看不出要换的是哪一块 —— 而换错分屏是一次看不出错的误连(两块 pane
    /// 长得一样,用户以为换成功了)。
    ///
    /// 自证会变红:把 `show` 里的 `host` 定死成 `ctx.screen_rect()`(等价于
    /// 「没接 pane 几何」),弹窗跑到 (8,8),断言立刻红。注意 `fixed_pos` 与
    /// `constrain_to` 在这条测试里互为兜底,单独去掉任何一条都还是绿的 ——
    /// 它守的是「落在 pane 里」这个结果,不是某一行的写法。
    #[test]
    fn the_picker_is_drawn_inside_the_pane_that_asked_for_it() {
        let sessions = vec![rec(7, "web", "10.0.0.1", Protocol::Ssh)];
        let mut draft = Some(RehostDraft::new(PaneId(3)));
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let cache = crate::ui::badge::AppearanceCache::default();
        for time in [0.0_f64, 1.0] {
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(time),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 700.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    show(
                        ctx,
                        &MULLION_DARK,
                        &mut draft,
                        &sessions,
                        &[],
                        &cache,
                        Some(pane()),
                    );
                },
            );
        }
        let got = ctx
            .memory(|m| m.area_rect(area_id(PaneId(3))))
            .expect("弹窗开着却没有 Area —— 它根本没画出来");
        assert!(
            pane().contains_rect(got),
            "换节点弹窗跑到 pane 外面去了:pane={:?} 弹窗={got:?}",
            pane()
        );
    }

    /// F267:Esc 关掉弹窗。
    ///
    /// **两条断言缺一不可**:只断言返回 `Cancel` 的话,把 `*draft = None`
    /// 那句删掉也能过,而弹窗会留在屏幕上不走;只断言 `draft.is_none()` 的话,
    /// 一个「Esc 直接早退、什么都不返回」的实现也能过,而 `app.rs` 那边就
    /// 收不到结论。
    ///
    /// 自证会变红:把 `show` 开头那个 `key_pressed(Escape)` 分支删掉。
    #[test]
    fn escape_closes_the_rehost_picker() {
        let sessions = vec![rec(7, "web", "10.0.0.1", Protocol::Ssh)];
        let mut draft = Some(RehostDraft::new(PaneId(3)));
        let out = press_escape(&mut draft, &sessions);
        assert_eq!(out, Some(RehostAction::Cancel), "Esc 没被当成取消");
        assert!(draft.is_none(), "Esc 之后弹窗还开着");
    }

    /// 跑两帧预热(同 `click`:`Area` 的 fade-in 没走完时内容不可交互),
    /// 再在第三帧按一下 Esc。
    fn press_escape(
        draft: &mut Option<RehostDraft>,
        sessions: &[SessionRecord],
    ) -> Option<RehostAction> {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let cache = crate::ui::badge::AppearanceCache::default();
        let base = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 700.0),
            )),
            ..Default::default()
        };
        let mut out = None;
        for (t, events) in [
            (0.0_f64, vec![]),
            (1.0, vec![]),
            (
                2.0,
                vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::default(),
                }],
            ),
        ] {
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(t),
                    events,
                    ..base()
                },
                |ctx| {
                    out = show(
                        ctx,
                        &MULLION_DARK,
                        draft,
                        sessions,
                        &[],
                        &cache,
                        Some(pane()),
                    );
                },
            );
        }
        out
    }

    /// 用户点的是哪一行,换的就该是哪个节点。点第二行却连到第一行那台上,
    /// 是一次**看不出错**的误连:两块分屏长得一样,用户以为换成功了。
    ///
    /// 自证会变红:把 `show` 里的 `session: rec.id` 改成 `sessions[0].id`。
    #[test]
    fn picking_a_row_reports_that_rows_session_and_the_pane_it_came_from() {
        let sessions = vec![
            rec(7, "web", "10.0.0.1", Protocol::Ssh),
            rec(9, "db", "10.0.0.2", Protocol::Ssh),
        ];
        let mut draft = Some(RehostDraft::new(PaneId(3)));
        let out = click(&mut draft, &sessions, row_id("main", SessionId(9)));
        assert_eq!(
            out,
            Some(RehostAction::Pick {
                pane: PaneId(3),
                session: SessionId(9)
            })
        );
        assert!(draft.is_none(), "选完节点弹窗该自己关上");
    }

    /// F258 接线层守护:光是 `recent()` 测得扎实守不住「`show` 真的把这一段
    /// 画出来、点了真的发 `Pick`」—— 上一个任务就因为这类接线没人看着被
    /// 打回过。这里真的走一遍 `ctx.run` → 点 `row_id("recent", ..)`,而不是
    /// 只调纯函数。
    ///
    /// 自证会变红:把 `show` 里「最近连过」段那个 `for` 循环里的
    /// `action = Some(...)` 删掉(或整段 if 块删掉)—— `row_id("recent", ..)`
    /// 在 widget 表里就查不到了,`click` 会 panic 在 `unwrap_or_else`。
    #[test]
    fn clicking_a_row_in_the_recent_section_reports_a_pick_too() {
        let sessions = vec![
            sess(7, "web", Some("2026-09-01T00:00:00Z")),
            sess(9, "db", Some("2026-09-02T00:00:00Z")),
        ];
        let mut draft = Some(RehostDraft::new(PaneId(3)));
        let out = click(&mut draft, &sessions, row_id("recent", SessionId(9)));
        assert_eq!(
            out,
            Some(RehostAction::Pick {
                pane: PaneId(3),
                session: SessionId(9)
            }),
            "「最近连过」段里的行没有真的接上 action"
        );
        assert!(draft.is_none(), "选完节点弹窗该自己关上");
    }

    /// D11「主段不去重」的判据必须钉在**画出来的东西**上。
    ///
    /// 已有的 `the_main_section_still_lists_sessions_that_are_in_the_recent_section`
    /// 断的是 `visible` 的返回值 —— 将来若有人改在 `show` 里对主段做去重
    /// (`rows.retain(|r| !recents.contains(r))` 之类),那条照样绿,而「照左栏
    /// 记忆找」已经破了。这条走真实渲染:同一条会话在两段**各有一行**,
    /// 且两行都点得动。
    ///
    /// 顺带钉住 salt:两段的 `row_id` 若撞号,egui 会让其中一段整段点不动
    /// 而**不报错**,这里会表现为其中一次 `click` 取到的是另一段那行。
    ///
    /// 自证会变红:在 `show` 里主段循环前加一句把 `recents` 里那几条从
    /// `rows` 剔掉 —— `row_id("main", SessionId(9))` 就查不到了,`click`
    /// panic 在 `unwrap_or_else`。
    #[test]
    fn a_session_in_both_sections_gets_two_rows_that_are_each_clickable() {
        let sessions = vec![sess(9, "db", Some("2026-09-02T00:00:00Z"))];
        let want = Some(RehostAction::Pick {
            pane: PaneId(3),
            session: SessionId(9),
        });
        for salt in ["recent", "main"] {
            let mut draft = Some(RehostDraft::new(PaneId(3)));
            let out = click(&mut draft, &sessions, row_id(salt, SessionId(9)));
            assert_eq!(out, want, "「{salt}」段里这条会话没有自己那一行");
        }
    }

    /// SFTP 会话没有 PTY,换过去只会是一块永远不出字的黑屏。它连行都不该有,
    /// 所以 `row_id` 在 widget 表里查不到 —— 这是比「点了没反应」强得多的判据。
    ///
    /// 自证会变红:把 `visible` 里的 `protocol == Protocol::Ssh` 过滤删掉。
    #[test]
    fn sftp_nodes_are_not_offered_because_they_have_no_pty() {
        let sessions = vec![
            rec(7, "web", "10.0.0.1", Protocol::Ssh),
            rec(8, "files", "10.0.0.2", Protocol::Sftp),
        ];
        assert_eq!(
            visible(&sessions, &[], "")
                .iter()
                .map(|r| r.id)
                .collect::<Vec<_>>(),
            vec![SessionId(7)],
            "SFTP 节点不该出现在换节点列表里"
        );
    }

    /// F130:弹窗的行顺序必须跟会话管理器左栏一模一样。两边各排一套的话,
    /// 左栏里挨着的两条在这儿可能隔着半屏 —— 而用户是照着左栏的记忆找的。
    ///
    /// 顺序的唯一真值来源是 `list::visible_order`(左栏渲染与键盘导航也用它)。
    ///
    /// fixture 刻意让**数组顺序与分组顺序相反**:`sessions` 里 7、8、9 依次是
    /// 未分组、组 2、组 1,而 `groups` 是 [组 1, 组 2]。照数组顺序出是
    /// [7,8,9],照分组出是 [9,8,7] —— 不这么造的话这条断言在旧实现下也是绿的。
    ///
    /// 自证会变红:把 `visible` 改回 `sessions.iter().filter(..)`。
    #[test]
    fn rows_are_ordered_exactly_like_the_session_manager_list() {
        use mullion_store::{GroupId, GroupRecord};

        let groups = vec![
            GroupRecord {
                id: GroupId(1),
                name: "一组".into(),
                tags: Vec::new(),
                terminal: Default::default(),
                appearance: Default::default(),
                network: Default::default(),
                automation: Default::default(),
            },
            GroupRecord {
                id: GroupId(2),
                name: "二组".into(),
                tags: Vec::new(),
                terminal: Default::default(),
                appearance: Default::default(),
                network: Default::default(),
                automation: Default::default(),
            },
        ];
        let mut a = rec(7, "未分组", "10.0.0.7", Protocol::Ssh);
        let mut b = rec(8, "二组的", "10.0.0.8", Protocol::Ssh);
        let mut c = rec(9, "一组的", "10.0.0.9", Protocol::Ssh);
        a.identity.group_id = None;
        b.identity.group_id = Some(GroupId(2));
        c.identity.group_id = Some(GroupId(1));
        let sessions = vec![a, b, c];

        let got: Vec<SessionId> = visible(&sessions, &groups, "")
            .iter()
            .map(|r| r.id)
            .collect();
        let want =
            crate::ui::session_manager::list::visible_order(&sessions, &groups, "", Protocol::Ssh);
        assert_eq!(got, want, "换节点弹窗的顺序跟左栏对不上");
        assert_eq!(
            got,
            vec![SessionId(9), SessionId(8), SessionId(7)],
            "分组顺序没生效 —— fixture 或实现有一处没按分组排"
        );
    }

    /// 搜索框:名字和地址都要能搜到。只搜名字的话,记得住 IP 记不住名字的
    /// 用户(这个项目的典型场景)就只能一行行翻。
    ///
    /// 自证会变红:把 `matches` 里 `rec.connection.host` 那一项去掉。
    #[test]
    fn the_filter_matches_both_name_and_host() {
        let sessions = vec![
            rec(7, "生产机", "10.0.0.7", Protocol::Ssh),
            rec(8, "测试机", "192.168.1.8", Protocol::Ssh),
        ];
        assert_eq!(visible(&sessions, &[], "").len(), 2, "空搜索词该全放行");
        assert_eq!(
            visible(&sessions, &[], "生产")
                .iter()
                .map(|r| r.id)
                .collect::<Vec<_>>(),
            vec![SessionId(7)],
            "按名字搜不到"
        );
        assert_eq!(
            visible(&sessions, &[], "192.168")
                .iter()
                .map(|r| r.id)
                .collect::<Vec<_>>(),
            vec![SessionId(8)],
            "按地址搜不到"
        );
    }

    /// D11:顶部「最近连过」段取 **3 条**,按最后连上时间倒序。
    ///
    /// 3 而不是 5 的数值依据见 [`RECENT_N`] 的文档(实测:取 3 主段还剩
    /// ≈5.7 行,取 5 只剩 ≈3.7 行)。
    ///
    /// 自证会变红:把 `RECENT_N` 改成 5。
    #[test]
    fn the_recent_section_takes_the_three_most_recently_connected() {
        let all = vec![
            sess(1, "a", Some("2026-09-01T00:00:00Z")),
            sess(2, "b", Some("2026-09-04T00:00:00Z")),
            sess(3, "c", Some("2026-09-03T00:00:00Z")),
            sess(4, "d", Some("2026-09-02T00:00:00Z")),
            sess(5, "e", None),
        ];
        let got: Vec<u64> = recent(&all, "").iter().map(|r| r.id.0).collect();
        assert_eq!(got, vec![2, 3, 4], "取最近 3 条,按时间倒序");
    }

    /// 同刻的两条按 **id 升序**兜底,**不能靠 `sort_by` 的稳定性** —— 靠稳定性
    /// 的话顺序就取决于入参次序,而入参次序来自磁盘上 `[[session]]` 的书写
    /// 顺序,用户手改一次配置文件这一段就重排了。
    ///
    /// 判据造成:入参次序**故意**与 id 升序相反(先 9 后 7)。两条时间戳完全
    /// 相同,所以时间那一档比下来是平手,只剩兜底那一档说话 —— 靠稳定性的
    /// 实现会原样吐出 `[9, 7]`。
    ///
    /// 自证会变红:把 `recent` 里 `.then(a.id.0.cmp(&b.id.0))` 整段删掉。
    #[test]
    fn two_sessions_connected_at_the_same_moment_fall_back_to_id_not_to_file_order() {
        let all = vec![
            sess(9, "后建的", Some("2026-09-04T00:00:00Z")),
            sess(7, "先建的", Some("2026-09-04T00:00:00Z")),
        ];
        let got: Vec<u64> = recent(&all, "").iter().map(|r| r.id.0).collect();
        assert_eq!(got, vec![7, 9], "同刻按 id 升序,不是按它们在文件里的次序");
    }

    /// 从没连过的会话不进这一段 —— 那一段的名字就叫「最近连过」。
    #[test]
    fn a_session_never_connected_is_not_in_the_recent_section() {
        let all = vec![sess(1, "a", None), sess(2, "b", None)];
        assert!(recent(&all, "").is_empty(), "一条都没连过时整段不该出现");
    }

    /// 不足 3 条就有几条画几条。
    #[test]
    fn fewer_than_three_recent_sessions_just_draw_what_there_is() {
        let all = vec![
            sess(1, "a", Some("2026-09-01T00:00:00Z")),
            sess(2, "b", None),
        ];
        let got: Vec<u64> = recent(&all, "").iter().map(|r| r.id.0).collect();
        assert_eq!(got, vec![1]);
    }

    /// D11:**搜索框非空时整段收起**。两段都过滤的话,一个五行的框里会出现两个
    /// 一模一样的行(主段不去重),用户会以为是 bug。
    ///
    /// 自证会变红:把 `recent` 里那句 `if !needle.is_empty() { return Vec::new(); }`
    /// 删掉。
    #[test]
    fn searching_collapses_the_recent_section_so_no_row_appears_twice() {
        let all = vec![sess(1, "alpha", Some("2026-09-01T00:00:00Z"))];
        assert!(
            recent(&all, "alpha").is_empty(),
            "搜索时「最近连过」段必须整段收起 —— 否则同一条会在框里出现两次"
        );
    }

    /// 主段**不去重**:下半段要与左栏严格同序,挖掉几条的话「照左栏记忆找」
    /// 那条既有决策(F130)就又破了。
    #[test]
    fn the_main_section_still_lists_sessions_that_are_in_the_recent_section() {
        let all = vec![sess(1, "a", Some("2026-09-01T00:00:00Z"))];
        let main: Vec<u64> = visible(&all, &[], "").iter().map(|r| r.id.0).collect();
        assert_eq!(main, vec![1], "主段不许把「最近连过」里那几条挖掉");
    }

    /// 同一条会话在两段各画一次,行 id 必须不同 —— 撞 id 的话 egui 会让其中
    /// 一段整段点不动,而**不报错**。
    ///
    /// 自证会变红:把 `row_id` 的 `salt` 参数去掉。
    #[test]
    fn the_same_session_gets_different_ids_in_the_two_sections() {
        assert_ne!(row_id("recent", SessionId(7)), row_id("main", SessionId(7)));
    }

    /// 在给定的 pane 里把弹窗画出来,回报它的实际高度。顺带断言它没跑出
    /// pane —— 取消按钮是这个模态弹窗唯一的出口,被顶出去就等于关不掉。
    fn popup_height_in(pane_rect: egui::Rect, pane: PaneId, sessions: &[SessionRecord]) -> f32 {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let cache = crate::ui::badge::AppearanceCache::default();
        let mut draft = Some(RehostDraft::new(pane));
        for time in [0.0_f64, 1.0] {
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(time),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 900.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    show(
                        ctx,
                        &MULLION_DARK,
                        &mut draft,
                        sessions,
                        &[],
                        &cache,
                        Some(pane_rect),
                    );
                },
            );
        }
        let got = ctx
            .memory(|m| m.area_rect(area_id(pane)))
            .expect("弹窗开着却没有 Area —— 它根本没画出来");
        assert!(
            pane_rect.contains_rect(got),
            "弹窗跑到 pane 外面去了(取消按钮是唯一出口):pane={pane_rect:?} 弹窗={got:?}"
        );
        got.height()
    }

    /// F259:列表高度**跟着这块分屏走**。分屏高一截,弹窗就该长一截。
    ///
    /// 原来 `list_h` 被 `clamp(.., 260.0)` 封顶 —— 分屏拉得再高,列表也停在
    /// 260 点,下面一大片空着,而会话要一条条滚。
    ///
    /// 判据是**两块高度不同的 pane 之间的差值**,不是某个绝对高度:钉绝对
    /// 值的话,chrome 那几行的高度一变(多一行说明、换字号)测试就假红。
    /// 会话给够 40 条,保证两种高度下列表都是「内容比框长」,量到的才是框高
    /// 本身而不是内容高。
    ///
    /// 自证会变红:把 `.max(48.0)` 改回 `.clamp(48.0, 260.0)` —— 高度差会从
    /// 300 缩到 96(两边都顶在 260 那一段上)。
    #[test]
    fn the_list_grows_with_the_pane_instead_of_stopping_at_a_fixed_cap() {
        let sessions: Vec<SessionRecord> = (0..40)
            .map(|i| rec(i, &format!("node{i}"), "10.0.0.1", Protocol::Ssh))
            .collect();
        let at = |h: f32| egui::Rect::from_min_size(egui::pos2(120.0, 60.0), egui::vec2(520.0, h));
        let short = popup_height_in(at(300.0), PaneId(1), &sessions);
        let tall = popup_height_in(at(600.0), PaneId(2), &sessions);
        assert!(
            tall - short >= 250.0,
            "分屏高了 300 点,弹窗只长了 {:.0} 点 —— 列表被封顶了",
            tall - short
        );
    }
}
