//! F225③:pane 标题条上的「切到另一个项目」弹窗。
//!
//! 入口是 `pane_title::TitleAction::pick_project`。这里只**选**项目 ——
//! 真正的断开/重连走 F223 那条链路(`UiState::project_open_request`),
//! 和项目管理器里点「打开」完全同一条路,不另开一条。
//!
//! 形态照抄 `ui/rehost.rs`(按 pane 定位、搜索框 + 列表 + 取消),**但不合并
//! 进那个弹窗**(设计拍板):底层机制虽然共享,用户心智是两件事 ——「换一条
//! 路线到同一台机器」vs「切到另一个活」。合并成 tab 会让每次普通换节点都先
//! 撞见一个不相干的 tab,把一个已实机验收过的功能搅浑。
//!
//! **这个弹窗要登记进 `app.rs::modal_open` 的 `Modal` 枚举**:里面有搜索框,
//! 不算模态的话敲的字会同时漏给远端 shell(T8)。**不进 `touched_store`**:
//! 它一行 store 都不写。

use mullion_core::layout::PaneId;
use mullion_store::{ProjectId, ProjectRecord, SessionRecord};

use crate::theme::{self, Theme};

/// 取消按钮的 id。同上,手写 id 才点得到。
fn cancel_id() -> egui::Id {
    egui::Id::new("project_pick_cancel")
}

/// 弹窗那块 `Area` 的 id。按 pane 分:两块分屏各自开着的话不该互相抢位置。
pub(crate) fn area_id(pane: PaneId) -> egui::Id {
    egui::Id::new(("project_pick_area", pane.0))
}

/// 弹窗离 pane 边缘的留白。
const INSET: f32 = 8.0;

/// 固定部分(说明行 + 搜索框 + 分隔线 + 取消按钮 + 边框内边距)的高度预算。
/// 宁可估大:估小了列表会把取消按钮顶出 pane 外面,而那是唯一的退出口。
///
/// F233:行从「一行拼接文本」换成 `project_row`(两行 + 时间列,`ROW_H` = 48)
/// 之后,同一块 pane 里能放下的行数少了一半多。这个常量本身只管**固定部分**、
/// 不随行高变 —— 但下面 `list_h` 的下界必须按新行高走,否则最后一行会被切掉
/// 一半,看起来像渲染坏了。
const CHROME_H: f32 = 120.0;

/// 弹窗的状态。`Some` = 开着。
pub struct ProjectPickDraft {
    pub pane: PaneId,
    /// 搜索框里的字。
    pub filter: String,
    /// F258:这一次打开期间冻结的灯。**挂在 draft 上**:弹窗关掉 = draft 置
    /// `None`,冻结的灯跟着没了,不需要任何额外的失效点。
    pub frozen_lamps: Option<std::collections::BTreeMap<ProjectId, crate::project::Lamp>>,
    /// F343:搜索框里 ↑↓ 挪到的行(`None` = 没按过方向键)。搜索词一变就清。
    pub sel: Option<usize>,
    /// F364:还欠一次「把焦点给搜索框」。打开时为真,第一次画完搜索框就清 ——
    /// 只抢一次,用户点到别处后不再拽回来。
    pub focus_pending: bool,
}

impl ProjectPickDraft {
    pub fn new(pane: PaneId) -> Self {
        Self {
            pane,
            filter: String::new(),
            frozen_lamps: None,
            sel: None,
            focus_pending: true,
        }
    }
}

/// 用户在弹窗里的结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickAction {
    /// 选定了项目。`pane` 一并带出来 —— `app.rs` 收到时弹窗已经关了,
    /// 从 draft 里读不到了。
    Pick {
        pane: PaneId,
        project: ProjectId,
    },
    Cancel,
}

/// 画弹窗。`draft` 是唯一真值来源:`None` = 关着。返回本帧的结论。
///
/// `pane_rect` 是**发起它的那块 pane** 的矩形(逻辑点)。理由同 `rehost`:
/// 飘在窗口正中的框看不出切的是哪一块,而切错分屏是一次看不出错的误操作。
#[allow(clippy::too_many_arguments)]
pub fn show(
    ctx: &egui::Context,
    t: &Theme,
    draft: &mut Option<ProjectPickDraft>,
    projects: &[ProjectRecord],
    lamps: &std::collections::BTreeMap<ProjectId, crate::project::Lamp>,
    sessions: &[SessionRecord],
    appearance: &crate::ui::badge::AppearanceCache,
    pane_rect: Option<egui::Rect>,
) -> Option<PickAction> {
    let d = draft.as_mut()?;
    let pane = d.pane;
    // 一帧取一次(同另外两处列表)。
    let now = time::OffsetDateTime::now_utc();
    // F258:排序读的是这次打开期间冻结的灯 —— 先取出来,再进 `Area::show`
    // 的闭包(闭包里还要再次可变借用 `d.filter`)。
    let frozen = crate::ui::freeze_lamps(&mut d.frozen_lamps, lamps);
    // F267:Esc = 取消。**取在这里、不早退**:关弹窗的唯一出口是函数末尾那句
    // `if action.is_some() { *draft = None; }`,早退就绕过了它,弹窗会留在
    // 屏幕上。同一帧里若还点中了某一行,下面的 `Pick` 会覆盖掉这个 `Cancel`
    // —— 点击是更明确的意图。
    let mut action = ctx
        .input(|i| i.key_pressed(egui::Key::Escape))
        .then_some(PickAction::Cancel);
    let host = pane_rect.unwrap_or_else(|| ctx.screen_rect());
    let avail = host.shrink(INSET);
    let field_w = crate::ui::metrics::field_w(
        avail.width(),
        crate::ui::metrics::FIELD_W_M,
        2.0 * crate::ui::metrics::SP_M,
    );
    // 下界取一整行:放不下一整行的话最后那行会被切一半,看起来像渲染坏了。
    // F259:**不再封顶**(理由同 `rehost::show` 那处)——项目行 `ROW_H` = 48,
    // 封顶 260 时一屏只看得见五条,而这个弹窗的全部功能就是从列表里挑一条。
    let list_h = (avail.height() - CHROME_H).max(crate::ui::project_row::ROW_H);
    // `Area` 而不是 `Window`:`Window` 的位置记在 egui memory 里、还能被拖走,
    // 「永远在这块 pane 里」就守不住了。同 `rehost::show`。
    egui::Area::new(area_id(pane))
        .order(egui::Order::Foreground)
        .fixed_pos(avail.min)
        .constrain_to(host)
        .show(ctx, |ui| {
            ui.set_max_width(field_w + 2.0 * crate::ui::metrics::SP_M);
            // F259:高度预算也要显式给,否则 `Area` 的 sizing pass 把它封在
            // `default_area_size` 的 400 点上,`list_h` 放得再宽也长不出来。
            // 完整原理见 `rehost::show` 里同一行的注释。
            ui.set_max_height(avail.height());
            egui::Frame::popup(&ctx.style())
                .fill(theme::c32(t.panel_bg))
                .stroke(theme::stroke(t))
                .show(ui, |ui| {
                    crate::ui::annotate::mark(ui.ctx(), "切换项目".to_string(), ui.max_rect());
                    ui.label(
                        egui::RichText::new("这块分屏要切到哪个项目").color(theme::c32(t.fg_muted)),
                    );
                    ui.add_space(crate::ui::metrics::SP_S);
                    // F257:同 launcher —— 恒 `Tab::Active`,搜索穿透归档。
                    // F343:行要在画搜索框**之前**算出来 —— 键盘导航得在单行
                    // TextEdit 吃掉 ↑↓/Enter 之前扫,而它要知道有几行。
                    let rows = crate::ui::project_list::rows(
                        projects,
                        crate::ui::project_list::Tab::Active,
                        &d.filter,
                        sessions,
                        frozen,
                    );
                    let search_id = egui::Id::new("project_pick_search");
                    let nav = crate::ui::project_nav::scan(
                        ctx,
                        search_id,
                        &mut d.sel,
                        rows.len(),
                        !d.filter.trim().is_empty(),
                    );
                    if let Some(p) = nav.open.and_then(|i| rows.get(i)) {
                        action = Some(PickAction::Pick {
                            pane,
                            project: p.id,
                        });
                    }
                    let r = crate::ui::search_box::search_box(
                        ui,
                        &mut d.filter,
                        search_id,
                        "搜索项目名 / 目录 / 节点",
                        field_w,
                    );
                    if r.changed() {
                        d.sel = None;
                    }
                    if std::mem::take(&mut d.focus_pending) {
                        r.request_focus();
                    }
                    ui.add_space(crate::ui::metrics::SP_S);
                    // F258:排序读的是这次打开期间冻结的灯,不是 `lamps` 实时表 ——
                    // 取在闭包外面,闭包里还要再借 `d.filter`。
                    if let Some(reason) = crate::ui::project_list::empty_reason(
                        projects,
                        crate::ui::project_list::Tab::Active,
                        &d.filter,
                        sessions,
                        frozen,
                    ) {
                        ui.label(
                            egui::RichText::new(crate::ui::project_list::empty_text(
                                reason,
                                crate::ui::project_list::Surface::Pick,
                            ))
                            .color(theme::c32(t.fg_muted)),
                        );
                    }
                    egui::ScrollArea::vertical()
                        .max_height(list_h)
                        .show(ui, |ui| {
                            ui.set_min_width(field_w);
                            for (i, p) in rows.into_iter().enumerate() {
                                let lamp = lamps
                                    .get(&p.id)
                                    .copied()
                                    .unwrap_or(crate::project::Lamp::Unknown);
                                let r = crate::ui::project_row::show(
                                    ui,
                                    t,
                                    &crate::ui::project_row::Row {
                                        project: p,
                                        lamp,
                                        sessions,
                                        query: &d.filter,
                                        // F343:选中 = 搜索框里 ↑↓ 挪到的那一行。
                                        selected: d.sel == Some(i),
                                        now,
                                        list: "pick",
                                        candidates: &crate::project::candidates(p, |id| {
                                            appearance.is_routed(id)
                                        }),
                                        icon: crate::project::icon_for(p, appearance),
                                        icon_bg: crate::project::icon_bg(
                                            p,
                                            appearance,
                                            mullion_store::ColorTarget::ListItem,
                                        ),
                                        // F297:转圈只在启动页画,这个弹窗没有
                                        // 「哪些在拨」的表。
                                        dialing: false,
                                    },
                                );
                                if nav.moved && d.sel == Some(i) {
                                    r.scroll_to_me(None);
                                }
                                if r.clicked() {
                                    action = Some(PickAction::Pick {
                                        pane,
                                        project: p.id,
                                    });
                                }
                            }
                        });
                    ui.separator();
                    // 手写而不是 `ui.button`:后者的 id 由布局顺序自动
                    // 生成,测试没法取回它的矩形去点 —— 而「取消」是这个
                    // 模态弹窗唯一的退出口,点不动就等于这块 pane 废了。
                    let galley = ui.painter().layout_no_wrap(
                        "取消".to_string(),
                        egui::FontId::proportional(14.0),
                        theme::c32(t.fg_strong),
                    );
                    let (rect, _) = ui.allocate_exact_size(
                        galley.size() + egui::vec2(20.0, 8.0),
                        egui::Sense::hover(),
                    );
                    let resp = ui.interact(rect, cancel_id(), egui::Sense::click());
                    ui.painter().rect(
                        rect,
                        3.0,
                        theme::c32(if resp.hovered() {
                            t.panel_head
                        } else {
                            t.panel_bg
                        }),
                        theme::stroke(t),
                    );
                    ui.painter().galley(
                        rect.center() - galley.size() / 2.0,
                        galley,
                        theme::c32(t.fg_strong),
                    );
                    if resp.clicked() {
                        action = Some(PickAction::Cancel);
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
    use mullion_store::SessionId;

    fn proj(id: u64, name: &str, dir: &str, accessed: Option<&str>) -> ProjectRecord {
        ProjectRecord {
            id: ProjectId(id),
            name: name.into(),
            note: String::new(),
            nodes: Vec::new(),
            preferred: None,
            dir: dir.into(),
            tmux_name: None,
            created_at: "2026-09-01T00:00:00Z".into(),
            last_accessed_at: accessed.map(str::to_string),
            archived_at: None,
            memos: Vec::new(),
            icon: None,
        }
    }

    /// 同 `proj`,但归了档 —— F257 测试专用。
    fn proj_archived(id: u64, name: &str, dir: &str) -> ProjectRecord {
        let mut p = proj(id, name, dir, None);
        p.archived_at = Some("2026-09-01T00:00:00Z".into());
        p
    }

    fn some_projects() -> Vec<ProjectRecord> {
        vec![
            proj(1, "老活", "/srv/old", Some("2026-09-01T00:00:00Z")),
            proj(2, "昨天的活", "/srv/api", Some("2026-09-07T00:00:00Z")),
        ]
    }

    /// 切换项目弹窗同上:默认只列在用的,搜索穿透归档。
    #[test]
    fn the_pick_popup_hides_archived_projects_until_you_search_for_them() {
        let ps = vec![
            proj_archived(1, "老活", "/data/old"),
            proj(2, "在做的", "/data/now", None),
        ];
        assert_eq!(names_drawn(&ps, ""), vec!["在做的"]);
        assert_eq!(names_drawn(&ps, "老活"), vec!["老活"]);
    }

    /// 切换弹窗的行也要带最后打开时间(F234)—— 这个弹窗回答的问题和启动页
    /// 完全一样(「切到哪个活」),两处一个有时间一个没有,用户会以为其中
    /// 一处坏了。
    ///
    /// 自证会变红:把 `project_row::show` 换回原来那个把名字和副标题拼成
    /// 一行的私有 `row`。
    #[test]
    fn each_pick_row_says_when_it_was_last_opened() {
        let joined = pick_texts(&[proj(1, "接口", "/srv/api", None)], "").join(" ");
        assert!(joined.contains("从未打开"), "没显示最后打开时间:{joined}");
    }

    /// 搜索匹配判据与另外两处**同一个函数**(F233)。各写一份的话,同一个
    /// 搜索词在两个界面给出不同结果。这里钉的是「按节点名也搜得到」,那正是
    /// 原来那份私有实现做不到的 —— 它只查 name/dir。
    ///
    /// 自证会变红:把 `crate::project::matches` 换回只查 name/dir 的判据。
    #[test]
    fn the_pick_dialog_finds_a_project_by_its_node_name_like_the_other_two_lists() {
        let mut p = proj(1, "接口", "/srv/api", None);
        p.nodes = vec![SessionId(7)];
        let joined = pick_texts(&[p], "web01").join(" ");
        assert!(joined.contains("接口"), "按节点名搜不到:{joined}");
    }

    /// 哪些项目的行**真被画出来了**——不靠比对画出来的文字:搜索框里的字
    /// 本身也是一段 `Shape::Text`,查询词恰好等于项目名时(下面
    /// `the_pick_popup_hides_archived_projects_until_you_search_for_them`
    /// 就是这种情况)会把搜索框那份也算进去,平白多算一条。改用
    /// `read_response` 查每个项目那一行的 id 有没有被 `ui.interact` 过 ——
    /// 姿态同 `launcher::tests::names_drawn`。
    ///
    /// **`read_response` 必须在 `ctx.run` 的闭包内部调用,在 `show(...)` 之后
    /// 立刻读。** `run()` 返回之后再读,拿到的是上上一帧(N-2)的陈旧记录 ——
    /// 原理和实测数字见 `session_manager/mod.rs:2448` 那条注释(`this_pass`/
    /// `prev_pass` 在 `end_pass` 里 `mem::swap`,`read_response` 优先命中
    /// `this_pass`,在闭包外读到的其实是 swap 之前的旧值)。
    fn names_drawn(projects: &[ProjectRecord], query: &str) -> Vec<String> {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let lamps = std::collections::BTreeMap::new();
        let sessions = vec![node_session()];
        let mut draft = Some(ProjectPickDraft {
            pane: PaneId(7),
            filter: query.to_string(),
            frozen_lamps: None,
            sel: None,
            focus_pending: true,
        });
        let mut drawn = Vec::new();
        for time in [0.0_f64, 1.0] {
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(time),
                    ..base_input()
                },
                |ctx| {
                    show(
                        ctx,
                        &MULLION_DARK,
                        &mut draft,
                        projects,
                        &lamps,
                        &sessions,
                        &crate::ui::badge::AppearanceCache::default(),
                        Some(pane()),
                    );
                    drawn = projects
                        .iter()
                        .filter(|p| {
                            ctx.read_response(crate::ui::project_row::row_id("pick", p.id))
                                .is_some()
                        })
                        .map(|p| p.name.clone())
                        .collect();
                },
            );
        }
        drawn
    }

    /// 跑两帧,把弹窗画出来的全部文字收上来。姿态同 `launcher::tests::texts_with`。
    fn pick_texts(ps: &[ProjectRecord], query: &str) -> Vec<String> {
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(ts) => out.push(ts.galley.text().to_string()),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let lamps = std::collections::BTreeMap::new();
        let sessions = vec![node_session()];
        let mut draft = Some(ProjectPickDraft {
            pane: PaneId(7),
            filter: query.to_string(),
            frozen_lamps: None,
            sel: None,
            focus_pending: true,
        });
        let mut shapes = Vec::new();
        for time in [0.0_f64, 1.0] {
            shapes = ctx
                .run(
                    egui::RawInput {
                        time: Some(time),
                        ..base_input()
                    },
                    |ctx| {
                        show(
                            ctx,
                            &MULLION_DARK,
                            &mut draft,
                            ps,
                            &lamps,
                            &sessions,
                            &crate::ui::badge::AppearanceCache::default(),
                            Some(pane()),
                        );
                    },
                )
                .shapes;
        }
        let mut out = Vec::new();
        for cs in &shapes {
            walk(&cs.shape, &mut out);
        }
        out
    }

    /// 一条能当项目节点的 SSH 会话。
    fn node_session() -> SessionRecord {
        SessionRecord {
            id: SessionId(7),
            modified_at: "t".into(),
            identity: mullion_store::Identity {
                name: "web01".into(),
                note: String::new(),
                group_id: None,
                tags: Vec::new(),
            },
            connection: mullion_store::Connection {
                host: "h".into(),
                port: 22,
                protocol: mullion_store::Protocol::Ssh,
            },
            auth: mullion_store::Auth::inline("u", mullion_store::AuthKind::Password),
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

    /// 点某一行 = 选定那个项目,**并且带上发起它的那块 pane**。
    ///
    /// pane 必须由 draft 带出来:`app.rs` 收到结论时弹窗已经关了,那时再去
    /// 问「当前焦点是哪块」会切错分屏 —— 用户可能在等待期间点了别处。
    ///
    /// 自证会变红:把 `PickAction::Pick` 里的 `pane` 换成任何别的来源。
    #[test]
    fn picking_a_row_reports_both_the_project_and_the_pane_it_was_opened_for() {
        let ps = some_projects();
        let mut draft = Some(ProjectPickDraft::new(PaneId(7)));
        let got = click(
            &mut draft,
            &ps,
            crate::ui::project_row::row_id("pick", ProjectId(2)),
        );
        assert_eq!(
            got,
            Some(PickAction::Pick {
                pane: PaneId(7),
                project: ProjectId(2)
            })
        );
        assert!(draft.is_none(), "选完了弹窗还开着");
    }

    /// 顺序**复用** `project_list::rows`(内部按 `segment_order`/
    /// `newest_first` 排序),与 launcher 列表、项目管理器左栏一致。
    ///
    /// 自证会变红:把 `project_list.rs` 里 `newest_first` 的
    /// `y.cmp(x)` 改成 `x.cmp(y)`(比较方向反过来,最近访问的排到最后面)。
    #[test]
    fn the_list_puts_the_most_recently_used_project_first() {
        let ps = some_projects();
        let mut draft = Some(ProjectPickDraft::new(PaneId(7)));
        let ctx = draw(&mut draft, &ps);
        let first = ctx
            .read_response(crate::ui::project_row::row_id("pick", ProjectId(2)))
            .expect("列表里没有最近那个项目")
            .rect;
        let second = ctx
            .read_response(crate::ui::project_row::row_id("pick", ProjectId(1)))
            .expect("列表里没有老那个项目")
            .rect;
        assert!(
            first.top() < second.top(),
            "最近访问的没排在上面:{first:?} vs {second:?}"
        );
    }

    /// 取消是唯一的退出口 —— 它不工作的话,这块 pane 上就再也点不到别的
    /// 东西了(弹窗盖着,而且是模态)。
    #[test]
    fn cancel_closes_the_dialog_without_switching_anything() {
        let ps = some_projects();
        let mut draft = Some(ProjectPickDraft::new(PaneId(7)));
        let got = click(&mut draft, &ps, egui::Id::new("project_pick_cancel"));
        assert_eq!(got, Some(PickAction::Cancel));
        assert!(draft.is_none(), "点了取消弹窗还开着");
    }

    /// 弹窗必须落在**发起它的那块 pane** 里,理由同 `rehost` 那条:飘在窗口
    /// 正中的框看不出切的是哪一块,而两块 pane 长得一模一样。
    ///
    /// 自证会变红:把 `show` 里的 `host` 定死成 `ctx.screen_rect()`。
    #[test]
    fn the_dialog_sits_inside_the_pane_that_opened_it() {
        let ps = some_projects();
        let mut draft = Some(ProjectPickDraft::new(PaneId(7)));
        let ctx = draw(&mut draft, &ps);
        let rect = ctx
            .memory(|m| m.area_rect(area_id(PaneId(7))))
            .expect("弹窗没画出来");
        assert!(
            pane().contains_rect(rect.shrink(0.5)),
            "弹窗跑出了发起它的那块 pane:{rect:?} 不在 {:?} 里",
            pane()
        );
    }

    /// 一块 pane 也占不满的窗口。刻意不从原点起,几何断言才抓得住「没接
    /// pane 几何」。
    fn pane() -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(120.0, 60.0), egui::vec2(520.0, 480.0))
    }

    fn base_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 700.0),
            )),
            ..Default::default()
        }
    }

    /// 跑两帧预热。**时间必须显式推进**:`Area` 的 fade-in 没走完时内容
    /// 不可交互,点下去毫无反应(同 `pane_title::click_button` 那个坑)。
    fn draw(draft: &mut Option<ProjectPickDraft>, ps: &[ProjectRecord]) -> egui::Context {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let lamps = std::collections::BTreeMap::new();
        for t in [0.0_f64, 1.0] {
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(t),
                    ..base_input()
                },
                |ctx| {
                    show(
                        ctx,
                        &MULLION_DARK,
                        draft,
                        ps,
                        &lamps,
                        &[],
                        &crate::ui::badge::AppearanceCache::default(),
                        Some(pane()),
                    );
                },
            );
        }
        ctx
    }

    /// F267:Esc 关掉弹窗。
    ///
    /// **两条断言缺一不可**:只断言返回 `Cancel` 的话,把末尾 `*draft = None`
    /// 删掉也能过,而弹窗会留在屏幕上不走;只断言 `draft.is_none()` 的话,
    /// 一个「Esc 直接早退、什么都不返回」的实现也能过,而 `app.rs` 那边就
    /// 收不到结论。
    ///
    /// 自证会变红:把 `show` 开头那个 `key_pressed(Escape)` 分支删掉。
    #[test]
    fn escape_closes_the_project_picker() {
        let ps = some_projects();
        let mut draft = Some(ProjectPickDraft::new(PaneId(7)));
        let ctx = draw(&mut draft, &ps);
        let lamps = std::collections::BTreeMap::new();
        let mut out = None;
        let _ = ctx.run(
            egui::RawInput {
                time: Some(2.0),
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::default(),
                }],
                ..base_input()
            },
            |ctx| {
                out = show(
                    ctx,
                    &MULLION_DARK,
                    &mut draft,
                    &ps,
                    &lamps,
                    &[],
                    &crate::ui::badge::AppearanceCache::default(),
                    Some(pane()),
                );
            },
        );
        assert_eq!(out, Some(PickAction::Cancel), "Esc 没被当成取消");
        assert!(draft.is_none(), "Esc 之后弹窗还开着");
    }

    fn click(
        draft: &mut Option<ProjectPickDraft>,
        ps: &[ProjectRecord],
        which: egui::Id,
    ) -> Option<PickAction> {
        let ctx = draw(draft, ps);
        let pos = ctx
            .read_response(which)
            .unwrap_or_else(|| panic!("弹窗里找不到 {which:?}"))
            .rect
            .center();
        let m = egui::Modifiers::default();
        let lamps = std::collections::BTreeMap::new();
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
                ..base_input()
            },
            |ctx| {
                out = show(
                    ctx,
                    &MULLION_DARK,
                    draft,
                    ps,
                    &lamps,
                    &[],
                    &crate::ui::badge::AppearanceCache::default(),
                    Some(pane()),
                );
            },
        );
        out
    }

    /// D13 接线判据(复核 Critical):`show` 传给 `project_list::rows` 的必须
    /// 是**冻结的灯**(`draft.frozen_lamps`),不是每帧的实时 `lamps` 表 ——
    /// 姿态同 `project_manager::tests` 里同名判据那条,理由见该处注释
    /// (灯异步变、按实时灯排会在用户要点某一行时把它挤下去)。
    ///
    /// **`ctx.read_response` 必须在 `ctx.run` 闭包内部读**,理由同本文件
    /// `names_drawn` 的注释。
    ///
    /// 自证会变红:把本文件 `show` 里 `project_list::rows(..)` 最后一个
    /// 实参从 `frozen` 换成 `lamps`。
    #[test]
    fn the_pick_list_order_is_pinned_to_the_lamps_frozen_when_the_dialog_opened() {
        let ps = vec![
            proj(1, "老项目", "/srv/old", Some("2026-09-01T00:00:00Z")),
            proj(2, "新项目", "/srv/new", Some("2026-09-10T00:00:00Z")),
        ];
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let sessions = vec![node_session()];
        let mut draft = Some(ProjectPickDraft::new(PaneId(7)));
        let mut live: std::collections::BTreeMap<ProjectId, crate::project::Lamp> = [
            (ProjectId(1), crate::project::Lamp::Dark),
            (ProjectId(2), crate::project::Lamp::Dark),
        ]
        .into_iter()
        .collect();

        let order = |ctx: &egui::Context,
                     draft: &mut Option<ProjectPickDraft>,
                     live: &std::collections::BTreeMap<ProjectId, crate::project::Lamp>,
                     time: f64|
         -> Vec<u64> {
            let mut rows: Vec<(u64, f32)> = Vec::new();
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(time),
                    ..base_input()
                },
                |ctx| {
                    let _ = show(
                        ctx,
                        &MULLION_DARK,
                        draft,
                        &ps,
                        live,
                        &sessions,
                        &crate::ui::badge::AppearanceCache::default(),
                        Some(pane()),
                    );
                    for id in [1u64, 2] {
                        if let Some(r) =
                            ctx.read_response(crate::ui::project_row::row_id("pick", ProjectId(id)))
                        {
                            rows.push((id, r.rect.top()));
                        }
                    }
                },
            );
            rows.sort_by(|a, b| a.1.total_cmp(&b.1));
            rows.into_iter().map(|(id, _)| id).collect()
        };

        // 预热(同本文件 `draw` 的既有注释:`Area` fade-in 没走完时内容
        // 量不出稳定矩形),不改活灯表。时间必须显式推进。
        order(&ctx, &mut draft, &live, 0.0);
        let frame1 = order(&ctx, &mut draft, &live, 1.0);
        assert_eq!(frame1, vec![2, 1], "都灭灯时该按最近访问排,新的在前");

        // 只改活的灯表,不碰 draft / 不重新打开弹窗。
        live.insert(ProjectId(1), crate::project::Lamp::Lit);
        let frame2 = order(&ctx, &mut draft, &live, 2.0);
        assert_eq!(
            frame2, frame1,
            "排序该读冻结的灯,活灯表变了不该让行序跟着跳"
        );

        // 反向断言:清掉冻结槽,等价于「关掉弹窗再打开」。
        draft.as_mut().expect("弹窗不该被关掉").frozen_lamps = None;
        let frame3 = order(&ctx, &mut draft, &live, 3.0);
        assert_eq!(frame3, vec![1, 2], "重新冻结后,亮着灯的项目该置顶");
    }

    /// F259:项目列表也跟着分屏长。判据与理由同
    /// `rehost::tests::the_list_grows_with_the_pane_instead_of_stopping_at_a_fixed_cap`
    /// ——**两处各扎一条**:两个弹窗各写各的 `list_h`,只钉一处的话另一处
    /// 改回封顶照样全绿,而项目行 `ROW_H` = 48,封顶 260 时一屏只看得见五条。
    ///
    /// 自证会变红:把 `list_h` 那行改回 `.clamp(ROW_H, 260.0)`,或者把
    /// `ui.set_max_height(avail.height())` 删掉(后者单独就够把它压回 400)。
    #[test]
    fn the_project_list_grows_with_the_pane_instead_of_stopping_at_a_fixed_cap() {
        let ps: Vec<ProjectRecord> = (0..40)
            .map(|i| proj(i, &format!("活 {i}"), "/srv/x", None))
            .collect();
        let height_in = |pane_rect: egui::Rect, pane: PaneId| -> f32 {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(1.0);
            let lamps = std::collections::BTreeMap::new();
            let mut draft = Some(ProjectPickDraft::new(pane));
            for t in [0.0_f64, 1.0] {
                let _ = ctx.run(
                    egui::RawInput {
                        time: Some(t),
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
                            &ps,
                            &lamps,
                            &[],
                            &crate::ui::badge::AppearanceCache::default(),
                            Some(pane_rect),
                        );
                    },
                );
            }
            let got = ctx
                .memory(|m| m.area_rect(area_id(pane)))
                .expect("弹窗没画出来");
            assert!(
                pane_rect.contains_rect(got.shrink(0.5)),
                "弹窗跑出 pane(取消按钮是唯一出口):{got:?} 不在 {pane_rect:?} 里"
            );
            got.height()
        };
        let at = |h: f32| egui::Rect::from_min_size(egui::pos2(120.0, 60.0), egui::vec2(520.0, h));
        let short = height_in(at(300.0), PaneId(1));
        let tall = height_in(at(600.0), PaneId(2));
        assert!(
            tall - short >= 250.0,
            "分屏高了 300 点,弹窗只长了 {:.0} 点 —— 列表被封顶了",
            tall - short
        );
    }

    /// F343:搜索后 ↓ 选中、回车切换到高亮的项目。接线守护(判定本身在
    /// `project_nav::tests`)。
    ///
    /// 自证会变红:删掉 `show` 里 `project_nav::scan` 那段。
    #[test]
    fn arrow_down_then_enter_picks_the_highlighted_project() {
        let ps = vec![
            proj(1, "alpha", "/a", None),
            proj(2, "alphabet", "/b", None),
        ];
        let run = |keys: &[egui::Key]| -> Option<PickAction> {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(1.0);
            let lamps = std::collections::BTreeMap::new();
            let sessions = vec![node_session()];
            let mut draft = Some(ProjectPickDraft::new(PaneId(7)));
            draft.as_mut().unwrap().filter = "alph".to_string();
            let mut got = None;
            let mut step = |ctx: &egui::Context, time: f64, events: Vec<egui::Event>| {
                let _ = ctx.run(
                    egui::RawInput {
                        time: Some(time),
                        events,
                        ..base_input()
                    },
                    |ctx| {
                        if let Some(a) = show(
                            ctx,
                            &MULLION_DARK,
                            &mut draft,
                            &ps,
                            &lamps,
                            &sessions,
                            &crate::ui::badge::AppearanceCache::default(),
                            Some(pane()),
                        ) {
                            got = Some(a);
                        }
                    },
                );
            };
            step(&ctx, 0.0, vec![]);
            ctx.memory_mut(|m| m.request_focus(egui::Id::new("project_pick_search")));
            step(&ctx, 1.0, vec![]);
            for (n, k) in keys.iter().enumerate() {
                step(
                    &ctx,
                    2.0 + n as f64,
                    vec![egui::Event::Key {
                        key: *k,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
            got
        };
        let pick = |n| {
            Some(PickAction::Pick {
                pane: PaneId(7),
                project: ProjectId(n),
            })
        };
        assert_eq!(run(&[egui::Key::Enter]), pick(1), "没按方向键:回车选第一行");
        assert_eq!(
            run(&[egui::Key::ArrowDown, egui::Key::ArrowDown, egui::Key::Enter]),
            pick(2),
            "↓↓ 之后回车选第二行"
        );
        assert_eq!(run(&[egui::Key::ArrowDown]), None);
    }

    /// F364:弹窗打开那一帧就把焦点给搜索框 —— 原先要先点一下框,↑↓/Enter
    /// 整条才生效(F343 的测试里是手动 `request_focus` 的,所以一直没发现)。
    /// 而且**只抢一次**:用户点到别处之后不再把焦点拽回来。
    ///
    /// 自证会变红:删掉 `show` 里 `focus_pending` 那一句 `request_focus`。
    #[test]
    fn the_search_box_has_focus_the_moment_the_dialog_opens_and_only_once() {
        let ps = vec![proj(1, "alpha", "/a", None)];
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let lamps = std::collections::BTreeMap::new();
        let sessions = vec![node_session()];
        let mut draft = Some(ProjectPickDraft::new(PaneId(7)));
        let search = egui::Id::new("project_pick_search");
        let mut got = None;
        let mut step = |time: f64, events: Vec<egui::Event>| {
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(time),
                    events,
                    ..base_input()
                },
                |ctx| {
                    if let Some(a) = show(
                        ctx,
                        &MULLION_DARK,
                        &mut draft,
                        &ps,
                        &lamps,
                        &sessions,
                        &crate::ui::badge::AppearanceCache::default(),
                        Some(pane()),
                    ) {
                        got = Some(a);
                    }
                },
            );
        };
        step(0.0, vec![]);
        step(1.0, vec![]);
        assert!(
            ctx.memory(|m| m.has_focus(search)),
            "弹窗开了,搜索框却没焦点"
        );
        let key = |k| egui::Event::Key {
            key: k,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        step(2.0, vec![key(egui::Key::ArrowDown)]);
        step(3.0, vec![key(egui::Key::Enter)]);
        assert_eq!(
            got,
            Some(PickAction::Pick {
                pane: PaneId(7),
                project: ProjectId(1),
            }),
            "不点搜索框,↓+回车就该能选"
        );

        // 只抢一次:焦点交出去之后,后面的帧不再拽回来。
        let mut draft2 = Some(ProjectPickDraft::new(PaneId(8)));
        let ctx2 = egui::Context::default();
        let mut run2 = |time: f64| {
            let _ = ctx2.run(
                egui::RawInput {
                    time: Some(time),
                    ..base_input()
                },
                |ctx| {
                    let _ = show(
                        ctx,
                        &MULLION_DARK,
                        &mut draft2,
                        &ps,
                        &lamps,
                        &sessions,
                        &crate::ui::badge::AppearanceCache::default(),
                        Some(pane()),
                    );
                },
            );
        };
        run2(0.0);
        run2(1.0);
        ctx2.memory_mut(|m| m.surrender_focus(search));
        run2(2.0);
        run2(3.0);
        assert!(
            !ctx2.memory(|m| m.has_focus(search)),
            "焦点交出去之后又被抢回来了"
        );
    }
}
