//! pane 标题条(F83)。每个 pane 顶部 32px:序号 + 主机名 + 连接状态点 + 关闭按钮。
//!
//! 用 egui `Area::fixed_pos` 按绝对像素定位,只覆盖标题条那 32px,**不能**盖住
//! 整个 pane —— egui 在它覆盖的区域会吃掉指针事件(T8 的指针路由是"先喂 egui
//! 后判"),盖大了终端就再也划不了选。

use mullion_core::layout::PaneId;

use crate::shell::workspace::{PaneGeom, PaneStatus};
use crate::theme::{self, Theme};

/// 一个标题条要显示的东西。
pub struct TitleView<'a> {
    pub geom: PaneGeom,
    /// 该 pane 在几何顺序中的序号,从 1 起。
    pub index: usize,
    /// 主机标签(会话名或 user@host)。尚未连上时给 `None`。
    pub host: Option<&'a str>,
    pub status: PaneStatus,
    pub focused: bool,
    /// F61/F62:这个 pane 所属会话的已解析外观。`None` = 没有对应会话记录
    /// (快速连接、或 store 不可用)。**必须来自 `badge::AppearanceCache`**,
    /// 不许在这里现解析(陷阱 T3)。
    pub appearance: Option<&'a crate::ui::badge::Appearance>,
    /// ⑥:远端当前目录的最后一级(已由 `dir_leaf` 取好)。`None` = 不知道。
    /// 拼进左区那一整串 `序号 · 节点名 · 目录名 · tmux名`(`title_text`),
    /// 不再是独立右区。
    ///
    /// **拿 `String` 而不是 `&str`**:源头 `PaneState.cwd` 是字节,取最后一级
    /// 要经过 `to_string_lossy`,借不出一个活到本帧结束的 `&str`。每 pane
    /// 每帧一次短字符串分配,相对每帧几千个 glyph 可以忽略。
    pub cwd_leaf: Option<String>,
    /// ⑥:tmux 会话名。`None` = 不在 tmux 里 / 远端没开 `set-titles`。
    /// 拼进左区那一整串 `序号 · 节点名 · 目录名 · tmux名`(`title_text`),
    /// 不再是独立右区。
    pub tmux: Option<&'a str>,
    /// F225③:这块 pane 属于哪个项目的**项目名**。`None` = 不属于任何项目
    /// (或上报还没到)。
    ///
    /// **推导出来的,不是存的**:判据与 F224 同一条(上报 tmux 名 ==
    /// `project_tmux_name`),由构造方现算。存一份 `pane→项目` 映射的话,
    /// 用户手动 detach / 换 tmux 之后没人清(F160~F163 的「意图表换节点
    /// 没人清」同形)。
    pub project: Option<&'a str>,
    /// F238:这块 pane 所属项目的图标(已由 `app.rs` 用
    /// `crate::project::icon_for` 解析好)。`None` = 不属于任何项目。
    pub project_icon: Option<&'a mullion_store::IconSpec>,
    /// F163/D4:挂在这块 pane 上的一句说明(attach 失败 / 会话已删 / 连不上)。
    /// 来自 `PaneState::notice`。**不弹窗** —— 多块 pane 同时失败会连弹好几次。
    pub notice: Option<&'a str>,
    /// F290:这块是抽屉(命令抽屉 pane)。构造点按 `ws.is_drawer` 现查,
    /// 不另记一份 —— 理由与 `project` 字段同形(F160~F163「意图表换节点
    /// 没人清」)。
    pub drawer: bool,
    /// F298:这块 pane 所在连接的节点状态,已由 `node_stats::pieces` 排好。
    /// 空 = 不显示(还没取到 / `host_pending` / 没连上)。**拿 owned**:源头是
    /// `Mutex` 里的快照,借不出活到本帧结束的引用;每 pane 每帧三个短串。
    pub stats: Vec<crate::node_stats::Piece>,
    /// F339:这块 pane 的会话在远端开着的端口(`tunnels::port_badge`),
    /// 文字与悬停。`None` = 没有,不占位。
    pub ports: Option<(String, String)>,
    /// F337:这块 pane 响过铃而你还没看过。画成序号前的 `warn` 色实心点。
    pub attention: bool,
    /// F402:右键菜单该给什么(`win_link::menu_state`)。
    pub win_menu: crate::win_link::WinMenu,
    /// F391/F403:手机图标形态(`phone_link::menu_state`)。`Hidden` 不占位。
    pub phone: crate::phone_link::PhoneMenu,
}

/// ④:焦点分屏标题条上那层 accent 的不透明度。0.14 —— 够看出「这块亮一点」,
/// 又不至于把主机名的对比度压下去。
const FOCUS_TINT: f32 = 0.14;

/// ⑤:图标边长(逻辑点)。
///
/// 目标是 16 点(设计稿尺寸,再大就压过主机名);上限之外还要有下限:
/// 极小 pane 上 `layout_geometry` 会用 `title_bar_px(ppp).min(px.h)` 把标题条
/// 压扁,那时按内高缩到 10 点为止 —— 再小就是一坨糊,不如让它糊得整齐些。
/// 减 2 点是给图标留呼吸空间,不让它顶到边距线上。
pub fn icon_side(inner_h: f32) -> f32 {
    (inner_h - 2.0).clamp(10.0, 16.0)
}

/// F238:这块 pane 的标题条该画哪张图标。
///
/// 属于项目就用项目的 —— 同一台机器上开三个项目时,三块 pane 的会话图标
/// 完全一样,那张图就不承担任何区分职责了。与 `title_text` 里「项目名顶掉
/// tmux 名」是同一条判断,两处**必须同向**:一边写着项目名、一边画着会话
/// 图标,用户读不出这块 pane 到底是什么。
pub fn icon_of<'a>(
    appearance: Option<&'a crate::ui::badge::Appearance>,
    project_icon: Option<&'a mullion_store::IconSpec>,
) -> Option<&'a mullion_store::IconSpec> {
    project_icon.or_else(|| appearance.and_then(|a| a.icon.as_ref()))
}

/// 标题条上的文字。抽成纯函数是因为格式会被人反复调,而它是唯一能自动验的部分。
///
/// 格式:`序号 · 节点名 · 最后一级目录名 · tmux 会话名`。后两段来自 F123 的
/// 远端状态,**拿不到就连分隔符一起消失**(留一个孤零零的 `·` 比不显示更糟)。
///
/// 断开时只留 `序号 · 节点名 (已断开)`:目录名和 tmux 名此刻是陈旧值,
/// 远端早就不说话了,摆着是误导。
///
/// `notice`(F163/D4):挂在这块 pane 上的一句说明,拼在最后。**所有分支都要
/// 拼**——包括 `host` 为 `None` 那条 early return:占位 pane(D3 的会话已删 /
/// D6 的拨号降级)恰恰没有自己的 `host`,而那句说明是它唯一能显示的信息。
///
/// `drawer`(F290):这块是抽屉(命令抽屉 pane),紧跟在序号后面加一段「抽屉」,
/// 其余段(主机/目录/tmux/断开态)照旧拼 —— 用户要一眼分得清它和普通分屏,
/// 断开态也要带这个字样。
#[allow(clippy::too_many_arguments)] // F290 加了 drawer,已到 8 参;同 `session_manager` 那批表单函数一样的豁免
pub fn title_text(
    index: usize,
    host: Option<&str>,
    dir: Option<&str>,
    tmux: Option<&str>,
    project: Option<&str>,
    status: PaneStatus,
    notice: Option<&str>,
    drawer: bool,
) -> String {
    let tail = |mut s: String| {
        if let Some(n) = notice {
            s.push_str(" · ");
            s.push_str(n);
        }
        s
    };
    let tag = if drawer { " · 抽屉" } else { "" };
    let Some(h) = host else {
        // `(None, ..)` 现在可达:占位 pane(`App::place_dead_pane`)的
        // `host_pending == true`,构造点据此不把 `hosts[host_ix]`(别人那台
        // 机器)当成自己的名字传进来,`host` 就是 `None`。这类 pane 没有
        // 自己的主机名,`notice` 是标题条上唯一有用的信息,必须拼上。
        return tail(format!("{index}{tag} · 连接中…"));
    };
    if status == PaneStatus::Disconnected {
        return tail(format!("{index}{tag} · {h} (已断开)"));
    }
    let mut parts = vec![index.to_string()];
    if drawer {
        parts.push("抽屉".to_string());
    }
    parts.push(h.to_string());
    // F225③:认出项目就用 `项目名 · 目录名`,**顶掉 tmux 名**。项目的 tmux
    // 名按 P5 是从项目名推导的,两个一起显示是同一个信息说两遍。
    //
    // 「属于哪个项目」由调用方按 F224 那条判据现推(上报 tmux 名 ==
    // `project_tmux_name`),这里不记账 —— 记一份 `pane→项目` 的映射,用户
    // 手动 detach / 换 tmux 之后没人清(F160~F163 同形)。
    match project {
        Some(pj) => {
            parts.push(pj.to_string());
            parts.extend(dir.map(str::to_string));
        }
        None => {
            parts.extend(dir.map(str::to_string));
            parts.extend(tmux.map(str::to_string));
        }
    }
    tail(parts.join(" · "))
}

/// 窄条上的缩短标题:去掉序号与目录名,只留 `主机 · 项目`(没项目留 tmux 名)。
/// 断开 / 连接中 / 有提示这类自带状态说明的标题不缩短,原样返回 [`title_text`]。
#[allow(clippy::too_many_arguments)]
pub fn title_text_short(
    index: usize,
    host: Option<&str>,
    dir: Option<&str>,
    tmux: Option<&str>,
    project: Option<&str>,
    status: PaneStatus,
    notice: Option<&str>,
    drawer: bool,
) -> String {
    let Some(h) = host else {
        return title_text(index, host, dir, tmux, project, status, notice, drawer);
    };
    if status == PaneStatus::Disconnected || notice.is_some() {
        return title_text(index, host, dir, tmux, project, status, notice, drawer);
    }
    let mut parts = Vec::new();
    if drawer {
        parts.push("抽屉".to_string());
    }
    parts.push(h.to_string());
    parts.extend(project.or(tmux).map(str::to_string));
    parts.join(" · ")
}

/// 画一批标题条,返回被点了 × 的 pane(每帧至多一个)。
///
/// 用 `Area` 而非 `Panel`:标题条要跟着 pane 的绝对像素走,`Panel` 只会
/// 从窗口边缘往里堆。`fixed_pos` 收 point,所以像素要先除 `pixels_per_point`。
///
/// **两处越界坑**(headless 实测坐实过,别再踩,详见函数体内注释):
/// 1. `egui::Frame` 的占用尺寸(进而 `Area` 的可交互矩形,即
///    `ctx.memory(|m| m.area_rect(id))`)取的是 `content_ui.min_rect() + margin`——
///    只要内容(哪怕只有一个"●")的自然尺寸超过预留空间,`min_rect` 就会带着
///    margin 一起把 `Area` 的实际矩形撑到 `title_px` 之外:横向侵入右边邻居 pane、
///    纵向盖住终端第一行,吃掉本该属于终端的指针事件(T8 变体)。极端情形(高
///    DPI + 窄标题条 + 长主机名)哪怕加了下面第 2 条的截断,单个状态点在被压得
///    很矮的行高下仍可能比预留高度还高一丝——**不能**依赖"内容自己不超",必须
///    在几何上钉死。
/// 2. `ui.set_min_size` 只设下限、不设上限,`Label` 不截断的话 `horizontal` 布局
///    会把行撑宽,顶出 `×` 按钮。
///
/// 因此这里不用 `Frame::show`(它会把内容的 `min_rect` 折回父 ui,内容一旦超出
/// 预算,父 ui 跟着超),而是手动摆:背景用 `painter` 按 `full` 直接画死;内容摆进
/// 一个**不参与父 ui 尺寸折算**的 `new_child`(`set_clip_rect` 保证画多了也只是被
/// 裁掉,不会向外泄漏);最后显式 `allocate_rect(full, ..)`——`Area` 的占用尺寸永远
/// 等于 `full`,不多不少,内容长成什么样都不影响这个几何承诺。
/// `Area` 的 id,`show` 和测试都从这里取,别在两处各写一遍字面量。
fn area_id(id: PaneId) -> egui::Id {
    egui::Id::new(("pane_title", id.0))
}

/// ⑥:目录路径的最后一级,给标题条显示用。
///
/// `/` 与 `~` 原样返回(它们本身就是「最后一级」);尾部斜杠忽略;空路径
/// 给 `None`(别在标题条上摆一个空标签)。
///
/// 非 UTF-8 走 `to_string_lossy`:显示层宁可出一个 `�` 也要把目录名摆出来 ——
/// 整段消失的话用户完全不知道自己在哪。**② 那边不吃这个宽容度**,它只接受
/// 绝对路径的原始字节。
pub fn dir_leaf(cwd: &[u8]) -> Option<String> {
    let trimmed = match cwd {
        [] => return None,
        [b'/'] => return Some("/".to_string()),
        // `strip_suffix` 只剥一层:`/tmp//` 剥一次还剩 `/tmp/`,`rposition`
        // 照样定位到那个新暴露出来的尾部 `/`,`leaf` 就成了空串,整段目录名
        // 消失。这里用 `while` 剥掉**全部**尾部斜杠,再走同一套取最后一级的
        // 逻辑,退化成显示 `"tmp"` 而不是什么都不显示。
        _ => {
            let mut t = cwd;
            while let Some(s) = t.strip_suffix(b"/") {
                t = s;
            }
            t
        }
    };
    let leaf = match trimmed.iter().rposition(|&b| b == b'/') {
        Some(i) => &trimmed[i + 1..],
        None => trimmed,
    };
    if leaf.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(leaf).into_owned())
}

/// 两个按钮的 id。**显式给**而不是让 egui 按布局位置自动生成:测试要
/// `ctx.read_response(id)` 取回矩形才点得中它们,而自动 id 依赖布局顺序,
/// 一改布局就失效。
fn close_id(id: PaneId) -> egui::Id {
    egui::Id::new(("pane_title_close", id.0))
}
fn rehost_id(id: PaneId) -> egui::Id {
    egui::Id::new(("pane_title_rehost", id.0))
}
fn project_id(id: PaneId) -> egui::Id {
    egui::Id::new(("pane_title_project", id.0))
}
/// F403:Windows 连接图标的 id(固定,测试靠它取矩形,理由同 `close_id`)。
fn win_icon_id(id: PaneId) -> egui::Id {
    egui::Id::new(("pane_title_win_link", id.0))
}
/// F391/F403:手机图标的 id(固定,理由同 `win_icon_id`)。
fn phone_icon_id(id: PaneId) -> egui::Id {
    egui::Id::new(("pane_title_phone_link", id.0))
}
/// F387:与标题条同款的 `×` 关闭按钮,给标题条之外的面板用(文件侧栏)。
/// 外观与命中逻辑只此一份,不在别处另画一个对不上的。
pub(crate) fn close_button(ui: &mut egui::Ui, id: egui::Id, t: &Theme) -> egui::Response {
    small_action_button(ui, id, Mark::Glyph("×"), t)
}

/// F298:状态段里「国家」那一格的 id,点它触发重取。
fn country_id(id: PaneId) -> egui::Id {
    egui::Id::new(("pane_title_country", id.0))
}

/// 标题条小按钮的字号,也是自绘图标的边长。
const BUTTON_SIZE: f32 = 13.0;

/// 标题条小按钮上画什么。
#[derive(Clone, Copy)]
enum Mark {
    /// 一个字形。**只用于码位一定存在的字符** —— `×` 是 U+00D7(Latin-1
    /// Supplement),任何拉丁字体都有。
    Glyph(&'static str),
    /// F225③:走 [`crate::ui::icon`] 自绘的图标。同 [`Mark::SwapArrows`]
    /// 的理由 —— 零字体依赖;区别只是那一个的形状只此一处用得上,不值得
    /// 进公共图标表。
    Icon(crate::ui::icon::Glyph),
    /// 自绘的「换节点」双向箭头。
    ///
    /// 原来写的是 `⇆`(U+21C6),实机上是个 tofu 方框 □:egui 内嵌的
    /// Ubuntu-Light 没有这个码位,`install_cjk_font` 回退到的微软雅黑也没有
    /// (U+21C6 不在 GBK 里)。换一个"更常见的箭头字符"治不了本 —— F21 允许
    /// 用户换显示字体,换一次就可能再缺一次,而字形缺失这类事**只有人眼能
    /// 发现**(无头环境里 galley 照样有尺寸,测不出来)。自绘完全不依赖字体。
    SwapArrows,
}

/// 标题条上的一个小按钮。
///
/// **手动 `allocate` + `interact`,不用 `ui.small_button`**:后者的 id 由布局
/// 顺序自动生成,测试没法 `ctx.read_response(id)` 取回矩形去点它 ——「点了有没有
/// 反应」「两个挨着的按钮串没串」就永远测不到,而「想换节点结果把 pane 关了」
/// 是一次不可撤销的误操作。
///
/// 字形的尺寸按实测宽度算,不写死:`×` 在不同字体下宽度不同,写死会让它要么被
/// 裁一半、要么留一大块空白。自绘图标没有这个问题,给个正方形边长即可。
fn small_action_button(ui: &mut egui::Ui, id: egui::Id, mark: Mark, t: &Theme) -> egui::Response {
    let galley = match mark {
        Mark::Glyph(g) => Some(ui.painter().layout_no_wrap(
            g.to_string(),
            egui::FontId::proportional(BUTTON_SIZE),
            theme::c32(t.fg_muted),
        )),
        Mark::SwapArrows | Mark::Icon(_) => None,
    };
    let content = galley
        .as_ref()
        .map_or(egui::Vec2::splat(BUTTON_SIZE), |g| g.size());
    let size = content + egui::vec2(8.0, 2.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let resp = ui.interact(rect, id, egui::Sense::click());
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, 3.0, theme::c32(t.panel_head));
    }
    let color = theme::c32(if resp.hovered() {
        t.fg_strong
    } else {
        t.fg_muted
    });
    match galley {
        Some(g) => {
            let at = rect.center() - g.size() / 2.0;
            ui.painter().galley(at, g, color);
        }
        None => match mark {
            Mark::Icon(g) => {
                let stroke = egui::Stroke::new((BUTTON_SIZE * 0.10).max(1.0), color);
                ui.painter()
                    .extend(crate::ui::icon::shapes(rect, g, stroke));
            }
            _ => paint_swap_arrows(ui.painter(), rect, color),
        },
    }
    resp
}

/// F403:Windows 徽标外沿高度。与换位箭头(≈ 0.8·BUTTON_SIZE)齐平。
const WIN_GLYPH_H: f32 = BUTTON_SIZE * 0.8;
/// F403:手机机身高度。窄高形状在同高下显得小,比徽标高一点才视觉等大。
const PHONE_GLYPH_H: f32 = BUTTON_SIZE * 0.92;

/// 反推给 `icon::shapes` 的虚拟方框:使单位半边长 `h` 正好等于 `unit`
/// (`shapes` 内部按 INSET 收边,`h = side · (0.5 − INSET)`)。
fn link_glyph_box(center: egui::Pos2, unit: f32) -> egui::Rect {
    let side = unit / (0.5 - crate::ui::icon::INSET);
    egui::Rect::from_center_size(center, egui::Vec2::splat(side))
}

/// F403:标题条上的 Windows 连接图标。形态全由 `menu`(节点级)推导:
/// 灰 = 点击开启;转圈 = 开启中,点击取消;accent = 已开启,点击关闭;暗 = 不可用。
/// 调用方保证 `menu != Hidden`。尺寸同 `small_action_button`,固定 id。
///
/// **双击保护**:开启后图标原地变成「取消」、关闭后原地变成「开启」,双击的第二下
/// 会把第一下抵消,所以只认不是双击/三击的那一下。
fn link_icon(
    ui: &mut egui::Ui,
    id: egui::Id,
    menu: crate::win_link::WinMenu,
    t: &Theme,
) -> (egui::Response, Option<WinMenuPick>) {
    use crate::win_link::WinMenu;
    let size = egui::Vec2::splat(BUTTON_SIZE) + egui::vec2(8.0, 2.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let (pick, hover): (Option<WinMenuPick>, &str) = match menu {
        WinMenu::Start => (Some(WinMenuPick::Start), "开启 Windows 连接"),
        WinMenu::Cancel => (Some(WinMenuPick::Cancel), "正在开启 Windows 连接,点击取消"),
        WinMenu::Close => (Some(WinMenuPick::Close), "Windows 连接已开启,点击关闭"),
        WinMenu::StartDisabled(why) => (None, why),
        WinMenu::Hidden => (None, ""),
    };
    let sense = if pick.is_some() {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let resp = ui.interact(rect, id, sense);
    let hot = pick.is_some() && resp.hovered();
    // 已开启 = 实心 accent 底 + 深色徽标(只换前景色和凹槽底色太接近,实机看不出开没开)。
    let on = (menu == WinMenu::Close).then_some(t.accent);
    if let Some(bg) = on {
        ui.painter().rect_filled(rect, 3.0, theme::c32(bg));
    } else if hot {
        ui.painter()
            .rect_filled(rect, 3.0, theme::c32(t.panel_head));
    }
    let color = theme::c32(match menu {
        WinMenu::Close => t.accent_fg,
        WinMenu::Cancel => t.accent,
        WinMenu::Start if hot => t.fg_strong,
        WinMenu::Start => t.fg_muted,
        WinMenu::StartDisabled(_) | WinMenu::Hidden => t.fg_dim,
    });
    let glyph_rect = egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(BUTTON_SIZE));
    if menu == WinMenu::Cancel {
        // 只有开启中要重绘(转圈);其余形态静止零帧(T3)。
        ui.painter().add(crate::ui::icon::spinner(
            glyph_rect,
            ui.input(|i| i.time),
            egui::Stroke::new(1.5, color),
        ));
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
    } else {
        // 实心四格不能按线条图标的 INSET 收边画(只剩 6px 一点,实机看不清);
        // 撑满 BUTTON_SIZE 又比邻居(文件夹/换位箭头)大一圈(实机截图)。
        // 外沿(±0.9)取 WIN_GLYPH_H 高,与换位箭头的视觉高度齐平。
        ui.painter().extend(crate::ui::icon::shapes(
            link_glyph_box(rect.center(), WIN_GLYPH_H / 1.8),
            crate::ui::icon::Glyph::WinLink,
            egui::Stroke::new((BUTTON_SIZE * 0.10).max(1.0), color),
        ));
    }
    let once = resp.clicked() && !resp.double_clicked() && !resp.triple_clicked();
    let resp = resp.on_hover_text(hover);
    (resp, pick.filter(|_| once))
}

/// F391/F403:标题条上的手机图标。形态全由 `menu` 推导:灰 = 点击开启;转圈 = 连接中,点击取消;
/// accent = 已连接,点击断开;warn = 隧道在但没设备,点击断开;暗 = 不可用。
/// 调用方保证 `menu != Hidden`。尺寸与双击保护同 `link_icon`。
fn phone_icon(
    ui: &mut egui::Ui,
    id: egui::Id,
    menu: &crate::phone_link::PhoneMenu,
    t: &Theme,
) -> (egui::Response, Option<PhonePick>) {
    use crate::phone_link::PhoneMenu;
    let size = egui::Vec2::splat(BUTTON_SIZE) + egui::vec2(8.0, 2.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let (pick, hover): (Option<PhonePick>, String) = match menu {
        PhoneMenu::Idle => (Some(PhonePick::Start), "连接手机到此节点".into()),
        PhoneMenu::Connecting => (Some(PhonePick::Stop), "正在连接手机,点击取消".into()),
        PhoneMenu::Connected(m) => (Some(PhonePick::Stop), format!("手机已连接:{m},点击断开")),
        PhoneMenu::Warn(r) => (Some(PhonePick::Stop), format!("{r},点击断开")),
        PhoneMenu::Disabled(why) => (None, (*why).into()),
        PhoneMenu::Hidden => (None, String::new()),
    };
    let sense = if pick.is_some() {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let resp = ui.interact(rect, id, sense);
    let hot = pick.is_some() && resp.hovered();
    // 已连接 / 告警 = 实心底 + 深色机器人(理由同 `link_icon`)。
    let on = match menu {
        PhoneMenu::Connected(_) => Some(t.accent),
        PhoneMenu::Warn(_) => Some(t.warn),
        _ => None,
    };
    let under = match on {
        Some(bg) => bg,
        None if hot => t.panel_head,
        None => t.sunken_bg,
    };
    if on.is_some() || hot {
        ui.painter().rect_filled(rect, 3.0, theme::c32(under));
    }
    let color = theme::c32(match menu {
        PhoneMenu::Connected(_) | PhoneMenu::Warn(_) => t.accent_fg,
        PhoneMenu::Idle if hot => t.fg_strong,
        PhoneMenu::Idle => t.fg_muted,
        PhoneMenu::Connecting | PhoneMenu::Disabled(_) | PhoneMenu::Hidden => t.fg_dim,
    });
    let glyph_rect = egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(BUTTON_SIZE));
    if *menu == PhoneMenu::Connecting {
        // 只有连接中要重绘(转圈);其余形态静止零帧(T3)。
        ui.painter().add(crate::ui::icon::spinner(
            glyph_rect,
            ui.input(|i| i.time),
            egui::Stroke::new(1.5, theme::c32(t.accent)),
        ));
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
    } else {
        // 按 INSET 收边画只剩 3×6px 一条(实机截图看不清):机身高(±1.0)取 PHONE_GLYPH_H。
        let glyph_box = link_glyph_box(rect.center(), PHONE_GLYPH_H / 2.0);
        ui.painter().extend(crate::ui::icon::shapes(
            glyph_box,
            crate::ui::icon::Glyph::Phone,
            egui::Stroke::new((BUTTON_SIZE * 0.10).max(1.0), color),
        ));
        // 眼睛 = 在实心头上挖洞,用图标底下的颜色画。
        let (eyes, r) = crate::ui::icon::android_eyes(glyph_box);
        for e in eyes {
            ui.painter().circle_filled(e, r, theme::c32(under));
        }
    }
    let once = resp.clicked() && !resp.double_clicked() && !resp.triple_clicked();
    let resp = resp.on_hover_text(hover);
    (resp, pick.filter(|_| once))
}

/// F298:状态段里「国家」那一格 —— 唯一可点的一格。手动 `allocate` + `interact`
/// 给固定 id,理由同 `small_action_button`:测试要 `ctx.read_response(id)`
/// 精确取到它,自动 id 靠布局顺序生成,测不到。
fn country_cell(
    ui: &mut egui::Ui,
    id: egui::Id,
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
    spinning: bool,
    t: &Theme,
) -> egui::Response {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font.clone(), color);
    let size = galley.size() + COUNTRY_PAD;
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let resp = ui.interact(rect, id, egui::Sense::click());
    let hovered = resp.hovered();
    if hovered {
        ui.painter()
            .rect_filled(rect, 3.0, theme::c32(t.panel_head));
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    // 悬停变色要换颜色,galley 的颜色已烘进去,所以重新排一次版。
    let galley = ui.painter().layout_no_wrap(
        text.to_string(),
        font,
        country_text_color(t, color, hovered),
    );
    if spinning {
        // F382:等手动刷新的结果。占原来文字的位置(宽度不变,标题条不跳),
        // 每 100ms 要一帧 —— 只在转的时候要,不转零帧(T3/T7)。
        let side = galley.size().y;
        let r = egui::Rect::from_center_size(rect.center(), egui::vec2(side, side));
        let phase = ui.input(|i| i.time);
        ui.painter().add(crate::ui::icon::spinner(
            r,
            phase,
            egui::Stroke::new(1.5, country_text_color(t, color, hovered)),
        ));
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
    } else {
        let at = rect.center() - galley.size() / 2.0;
        ui.painter().galley(at, galley, color);
    }
    resp
}

/// 国家格内边距(横向合计、纵向合计),让悬停底色不贴字。
/// `show` 里的 `stats_w` 要把横向这一份计入,否则 `stats_fit` 会低估。
const COUNTRY_PAD: egui::Vec2 = egui::vec2(6.0, 2.0);

/// F323:国家格文字色 —— 常态是状态色(warn/fg_muted),悬停提亮到 `fg_strong`。
fn country_text_color(t: &Theme, base: egui::Color32, hovered: bool) -> egui::Color32 {
    if hovered {
        theme::c32(t.fg_strong)
    } else {
        base
    }
}

/// 画「⇆」:上排箭头指右,下排箭头指左。纯线段,零字体依赖。
///
/// 尺寸全部由 `rect` 推,不写死像素 —— DPI 变了(`ScaleFactorChanged`)按钮矩形
/// 跟着变,图标必须一起变,否则高 DPI 下会缩成一小撮。
fn paint_swap_arrows(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let c = rect.center();
    let half_w = BUTTON_SIZE * 0.42;
    let gap = BUTTON_SIZE * 0.18; // 两排的半间距
    let head = BUTTON_SIZE * 0.20; // 箭头斜线的边长
    let stroke = egui::Stroke::new((BUTTON_SIZE * 0.10).max(1.0), color);
    let (l, r) = (c.x - half_w, c.x + half_w);
    for (y, tip, back) in [
        (c.y - gap, r, r - head), // 上排:箭头在右
        (c.y + gap, l, l + head), // 下排:箭头在左
    ] {
        painter.line_segment([egui::pos2(l, y), egui::pos2(r, y)], stroke);
        painter.line_segment([egui::pos2(tip, y), egui::pos2(back, y - head)], stroke);
        painter.line_segment([egui::pos2(tip, y), egui::pos2(back, y + head)], stroke);
    }
}

/// 一帧里标题条上发生的事。每项每帧至多一个(多块 pane 同时被点是不可能的)。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TitleAction {
    /// 点了 ×。
    pub close: Option<PaneId>,
    /// 点了「换节点」——只是**请求**,选哪个节点由 App 弹窗决定。
    pub rehost: Option<PaneId>,
    /// F225③:点了「项目」——把这块 pane 切到另一个活。同上,只是请求。
    ///
    /// **和 `rehost` 分开两个字段、两个按钮**:底层机制共享,用户心智是两件
    /// 事,合并成一个带 tab 的弹窗会让每次普通换节点都先撞见一个不相干的 tab。
    pub pick_project: Option<PaneId>,
    /// F298:点了国家那格 —— 请求立刻重取出口国家。
    pub refresh_node: Option<PaneId>,
    /// F324:把 `.0` 那块拖到 `.1` 那块上松手 —— 请求两块换位。
    pub swap: Option<(PaneId, PaneId)>,
    /// F402:右键菜单点了什么。`(pane, 动作)`,只是请求。
    pub win_menu: Option<(PaneId, WinMenuPick)>,
    /// F391/F403:点了手机图标。只是请求。
    pub phone: Option<(PaneId, PhonePick)>,
}

/// F391/F403:手机图标点下去做什么(由形态决定)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhonePick {
    Start,
    Stop,
}

/// F402:标题条右键菜单里的三个动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WinMenuPick {
    Start,
    Cancel,
    Close,
}

/// F324:标题条整条的拖动感知 id。同 `close_id` 显式给,测试靠它认人。
fn drag_id(id: PaneId) -> egui::Id {
    egui::Id::new(("pane_title_drag", id.0))
}

/// F324:拖动期间落点 pane 上那层遮罩的 accent 不透明度。
const DROP_TINT: f32 = 0.18;

/// F324:指针 `pos`(逻辑点)此刻落在哪块 pane 上 —— 能接住 `from` 的那块。
///
/// 判的是 pane **整块**(`geom.px`,标题条 + 终端区),物理像素除 `ppp` 换成
/// 点。抽屉不当落点(抽屉随父走,单独换位没有意义);`from` 自己不当落点
/// (松在自己身上 = 什么都不做)。
pub(crate) fn drop_target(
    views: &[TitleView<'_>],
    ppp: f32,
    pos: egui::Pos2,
    from: PaneId,
) -> Option<PaneId> {
    views
        .iter()
        .filter(|v| !v.drawer && v.geom.id != from)
        .find(|v| {
            let r = v.geom.px;
            egui::Rect::from_min_size(
                egui::pos2(r.x as f32 / ppp, r.y as f32 / ppp),
                egui::vec2(r.w as f32 / ppp, r.h as f32 / ppp),
            )
            .contains(pos)
        })
        .map(|v| v.geom.id)
}

/// F324:一次标题条拖动松手时的结局。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DragEnd {
    Swap(PaneId, PaneId),
    Cancelled,
}

/// F324:松手时决定换不换。Esc 优先取消;没落点、落在自己身上都取消。
pub(crate) fn drag_end(from: PaneId, target: Option<PaneId>, esc_pressed: bool) -> DragEnd {
    match target {
        _ if esc_pressed => DragEnd::Cancelled,
        Some(to) if to != from => DragEnd::Swap(from, to),
        _ => DragEnd::Cancelled,
    }
}

/// F324:`from` 那块标题条的拖动反馈与松手结局。
///
/// - 起点落在按钮/国家格上(`click_rects`)、或不是左键 → 作废:egui 命中测试
///   会把「上层按钮 + 下层 drag」同时报出,不挡的话按住 × 一挪就成了换位。
/// - 拖动中(过了阈值、未作废):Grabbing 光标 + 落点整块叠 accent 遮罩(画在
///   **落点**上,不是被拖那块)。`request_repaint` **只**在此时调(T3)。
/// - 松手:`drag_end` 定结局,`Swap` 写进 `action.swap`。
/// - Esc:egui 0.30 自己在按 Esc 那帧中止拖动(`interaction.rs`「Abort dragging
///   on escape」),`drag_stopped` 就在**那一帧**触发、指针还停在落点上 —— 所以
///   Esc 必须在松手判定里算作取消(`void || esc`),漏了就是「按 Esc 反而当场换位」。
///
/// 「作废」记在 `ctx.data` 的 temp 里(按 pane 区分 key),松手时取出并清掉。
#[allow(clippy::too_many_arguments)] // 全是 `show` 循环里的局部量,拆结构体只为凑参数数
fn drag_feedback(
    ctx: &egui::Context,
    t: &Theme,
    views: &[TitleView<'_>],
    ppp: f32,
    from: PaneId,
    drag: &egui::Response,
    click_rects: &[egui::Rect],
    action: &mut TitleAction,
) {
    let void_key = drag_id(from).with("void");
    if drag.drag_started() {
        let on_button = ctx
            .input(|i| i.pointer.press_origin())
            .is_some_and(|o| click_rects.iter().any(|r| r.contains(o)));
        // 只认左键:右键在本项目是「贴」,中键也不该发起换位。在起点一次判死,
        // 之后的反馈/松手都读同一个标记 —— 用 `drag_stopped_by` 的话,Esc 中止
        // 那帧没有按键抬起,标记就清不掉。
        let not_primary = !drag.drag_started_by(egui::PointerButton::Primary);
        ctx.data_mut(|d| d.insert_temp(void_key, on_button || not_primary));
    }
    let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    let target = || {
        ctx.pointer_interact_pos()
            .and_then(|p| drop_target(views, ppp, p, from))
    };
    // `dragged()` 在 click_and_drag 感知下只在过了拖动阈值之后为真(egui 自己
    // 判 `is_decidedly_dragging`)—— 单纯按一下不进入拖动态。
    if drag.dragged() {
        let void = ctx.data(|d| d.get_temp::<bool>(void_key)).unwrap_or(false);
        if !void {
            // 作废的拖动不要重绘(T3)。
            ctx.request_repaint();
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            if let Some(to) = target() {
                if let Some(tv) = views.iter().find(|v| v.geom.id == to) {
                    let r = tv.geom.px;
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(r.x as f32 / ppp, r.y as f32 / ppp),
                        egui::vec2(r.w as f32 / ppp, r.h as f32 / ppp),
                    );
                    let accent = theme::c32(t.accent);
                    ctx.layer_painter(egui::LayerId::new(
                        egui::Order::Foreground,
                        egui::Id::new("pane_swap_drop"),
                    ))
                    .rect(
                        rect,
                        0.0,
                        accent.gamma_multiply(DROP_TINT),
                        egui::Stroke::new(1.0, accent),
                    );
                }
            }
        }
    }
    if drag.drag_stopped() {
        let void = ctx
            .data_mut(|d| d.remove_temp::<bool>(void_key))
            .unwrap_or(false);
        if let DragEnd::Swap(f, to) = drag_end(from, target(), void || esc) {
            action.swap = Some((f, to));
        }
    }
}

pub fn show(ctx: &egui::Context, t: &Theme, views: &[TitleView<'_>]) -> TitleAction {
    let ppp = ctx.pixels_per_point();
    let mut action = TitleAction::default();
    for v in views {
        let tp = v.geom.title_px;
        // F100:pane 三处插桩。终端网格是 GPU 自绘的,accesskit 那条腿看不见它,
        // 而「这块终端」恰恰是最常要指的东西。**放在下面那个 `continue` 之前** ——
        // 标题条关掉时(F83)pane 和终端区仍然要能标。
        let px = |r: crate::shell::workspace::PxRect| {
            egui::Rect::from_min_size(
                egui::pos2(r.x as f32 / ppp, r.y as f32 / ppp),
                egui::vec2(r.w as f32 / ppp, r.h as f32 / ppp),
            )
        };
        crate::ui::annotate::mark(ctx, format!("分屏 {}", v.index), px(v.geom.px));
        crate::ui::annotate::mark(ctx, format!("分屏 {}/终端区", v.index), px(v.geom.term_px));
        if tp.h != 0 {
            crate::ui::annotate::mark(ctx, format!("分屏 {}/标题条", v.index), px(tp));
        }
        if tp.h == 0 {
            continue; // 标题条关掉了(F83 开关)
        }
        let id = area_id(v.geom.id);
        let pos = egui::pos2(tp.x as f32 / ppp, tp.y as f32 / ppp);
        let size = egui::vec2(tp.w as f32 / ppp, tp.h as f32 / ppp);
        let full = egui::Rect::from_min_size(pos, size);
        egui::Area::new(id)
            .fixed_pos(pos)
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                ui.painter()
                    .rect(full, 0.0, theme::c32(t.panel_bg), theme::stroke(t));
                // ④:焦点分屏的标题条上叠一层薄 accent。底色统一走 `panel_bg`
                // 再叠色,而不是焦点时换成 `panel_head` —— `panel_head` 是
                // 「面板表头」那一档灰,跟 F62 的会话语义色、跟未聚焦态都太近,
                // 分屏一多就分不出来。`gamma_multiply` 把不透明的 accent 变成
                // 半透明,叠出来是一层薄色而不是一块纯 accent 底。
                if v.focused {
                    ui.painter().rect_filled(
                        full,
                        0.0,
                        theme::c32(t.accent).gamma_multiply(FOCUS_TINT),
                    );
                }
                // F62:语义色竖条走左边缘。**用 painter 直接画在 `full` 里**,
                // 不新增任何 widget、不参与布局计算 —— 这是绕开本文件顶部
                // 那两个越界坑的做法(`Frame` 的 min_rect+margin 撑破 Area、
                // `set_min_size` 只设下限)。守护:
                // `area_rect_stays_exact_even_with_appearance_bar_and_icon`。
                let bar_color = v.appearance.and_then(|a| {
                    crate::ui::badge::should_paint(a, mullion_store::ColorTarget::PaneTitle)
                });
                if let Some(c) = bar_color {
                    crate::ui::badge::paint_edge_bar(
                        ui.painter(),
                        full,
                        crate::ui::badge::Side::Left,
                        c,
                    );
                }
                // F324:整条标题条的拖动感知。**必须早于**下面按钮/国家格的
                // `interact` 登记 —— egui 里后登记的在上层先吃指针,按钮才仍是
                // 点击。抽屉不登记(不可拖)。
                //
                // **click_and_drag 而非 drag**:egui 0.30 对只感知 drag 的部件在
                // 按下当帧就判「在拖」(没有阈值),单纯按一下就进拖动态;而且
                // 拖动中只有被拖者算 hovered,按住按钮时按钮的悬停高亮会消失。
                let drag = (!v.drawer)
                    .then(|| ui.interact(full, drag_id(v.geom.id), egui::Sense::click_and_drag()));
                // F402:次键菜单(只在标题条空白处;抽屉没有 `drag`,不提供入口)。
                // 菜单文字不放图标字符(T9)。
                if let Some(d) = &drag {
                    if v.win_menu != crate::win_link::WinMenu::Hidden {
                        d.context_menu(|ui| {
                            use crate::win_link::WinMenu;
                            let mut pick = |ui: &mut egui::Ui, label: &str, p: WinMenuPick| {
                                if ui.button(label).clicked() {
                                    action.win_menu = Some((v.geom.id, p));
                                    ui.close_menu();
                                }
                            };
                            match v.win_menu {
                                WinMenu::Start => pick(ui, "开启 Windows 连接", WinMenuPick::Start),
                                WinMenu::StartDisabled(why) => {
                                    ui.add_enabled(false, egui::Button::new("开启 Windows 连接"))
                                        .on_disabled_hover_text(why);
                                }
                                WinMenu::Cancel => pick(ui, "取消开启", WinMenuPick::Cancel),
                                WinMenu::Close => pick(ui, "关闭 Windows 连接", WinMenuPick::Close),
                                WinMenu::Hidden => {}
                            }
                        });
                    }
                }
                // 按钮/国家格的矩形,拖动起点落在其中时作废这次拖动(见下)。
                let mut click_rects: Vec<egui::Rect> = Vec::new();
                let inner = full.shrink2(egui::vec2(8.0, 4.0));
                let mut content = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(inner)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                content.set_clip_rect(inner);
                content.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // F306:三个按钮坐进一块凹槽(同菜单栏布局按钮组),与左边
                    // 的状态段分开。先占一个形状位、按钮画完知道范围后回填 ——
                    // 凹槽必须在按钮**之下**,后画会盖住图标。painter 直接画,
                    // 不引入 `Frame`(顶部越界坑 1)。
                    let group_slot = ui.painter().add(egui::Shape::Noop);
                    ui.add_space(crate::ui::toolbar::GROUP_PAD);
                    let close = small_action_button(ui, close_id(v.geom.id), Mark::Glyph("×"), t)
                        .on_hover_text("关闭此分屏");
                    if close.clicked() {
                        action.close = Some(v.geom.id);
                    }
                    // 用户要的入口:分屏之后在这里把这块 pane 换到别的节点。
                    // 放在 × 左边而不是做成"点主机名":主机名会被 `.truncate()`
                    // 截断,长主机名时点击靶子会缩到几个像素宽。
                    let rehost = small_action_button(ui, rehost_id(v.geom.id), Mark::SwapArrows, t)
                        .on_hover_text("把这块分屏换到别的节点");
                    if rehost.clicked() {
                        action.rehost = Some(v.geom.id);
                    }
                    // F225③:第三个按钮 —— 切到另一个活。摆在换节点左边,
                    // 危险程度从右往左递减(× 最右)。
                    let project = small_action_button(
                        ui,
                        project_id(v.geom.id),
                        Mark::Icon(crate::ui::icon::Glyph::Project),
                        t,
                    )
                    .on_hover_text("把这块分屏切到另一个项目");
                    if project.clicked() {
                        action.pick_project = Some(v.geom.id);
                    }
                    click_rects.extend([close.rect, rehost.rect, project.rect]);
                    ui.add_space(crate::ui::toolbar::GROUP_PAD);
                    // 横向留 GROUP_PAD,纵向只多 1 点;夹进 `full`,高度不够时
                    // 凹槽贴着标题条上下沿,不越界、不加高标题条。
                    let group = close
                        .rect
                        .union(rehost.rect)
                        .union(project.rect)
                        .expand2(egui::vec2(crate::ui::toolbar::GROUP_PAD, 1.0))
                        .intersect(full);
                    ui.painter().set(
                        group_slot,
                        egui::epaint::RectShape::new(
                            group,
                            crate::ui::toolbar::GROUP_ROUNDING,
                            theme::c32(t.sunken_bg),
                            theme::stroke(t),
                        ),
                    );
                    // F403:连接图标组,自成一块凹槽,紧贴三按钮凹槽左侧。**先于**端口格与
                    // 状态段加入:位置固定不随它们横跳,它们的 `stats_fit` 也自动扣掉这段宽。
                    // 抽屉不画(与右键菜单一致)。
                    let show_win = !v.drawer && v.win_menu != crate::win_link::WinMenu::Hidden;
                    let show_phone = !v.drawer && v.phone != crate::phone_link::PhoneMenu::Hidden;
                    if show_win || show_phone {
                        // 与三按钮凹槽之间的空隙来自两边各自的 GROUP_PAD + item_spacing(实测 8px),
                        // 不另加。
                        let slot = ui.painter().add(egui::Shape::Noop);
                        ui.add_space(crate::ui::toolbar::GROUP_PAD);
                        // 布局是从右往左加的:手机图标先加 = 在 Windows 图标右侧。
                        // 两个图标共一块凹槽;Windows 为 Hidden(非 Windows 版)时手机单独成槽。
                        let mut icons: Option<egui::Rect> = None;
                        if show_phone {
                            let (ph, pick) = phone_icon(ui, phone_icon_id(v.geom.id), &v.phone, t);
                            if let Some(p) = pick {
                                action.phone = Some((v.geom.id, p));
                            }
                            click_rects.push(ph.rect);
                            icons = Some(ph.rect);
                        }
                        if show_win {
                            let (win, pick) = link_icon(ui, win_icon_id(v.geom.id), v.win_menu, t);
                            if let Some(p) = pick {
                                action.win_menu = Some((v.geom.id, p));
                            }
                            // 可点与禁用都登记:在图标上按下拖动一律不算拖标题条(F324)。
                            click_rects.push(win.rect);
                            icons = Some(icons.map_or(win.rect, |r| r.union(win.rect)));
                        }
                        ui.add_space(crate::ui::toolbar::GROUP_PAD);
                        let link_group = icons
                            .expect("show_win 或 show_phone 至少一个")
                            .expand2(egui::vec2(crate::ui::toolbar::GROUP_PAD, 1.0))
                            .intersect(full);
                        ui.painter().set(
                            slot,
                            egui::epaint::RectShape::new(
                                link_group,
                                crate::ui::toolbar::GROUP_ROUNDING,
                                theme::c32(t.sunken_bg),
                                theme::stroke(t),
                            ),
                        );
                    }
                    // F339/F298:端口格与状态段。这一刻 `available_width` 已扣掉按钮组与
                    // 连接图标组,由 `node_stats::plan` 一次定档:完整 → 缩写 → 标题缩短
                    // → 端口让位 → 状态段让位(用户确认的顺序)。降级过的,悬停任一处
                    // 弹出完整内容。
                    let small = egui::FontId::proportional(12.0);
                    let body = egui::TextStyle::Body.resolve(ui.style());
                    let spacing = ui.spacing().item_spacing.x;
                    let measure = |ui: &egui::Ui, s: &str, f: &egui::FontId| -> f32 {
                        ui.painter()
                            .layout_no_wrap(s.to_string(), f.clone(), egui::Color32::WHITE)
                            .size()
                            .x
                    };
                    let sep = " · ";
                    let stats_w = |ui: &egui::Ui, short: bool| -> f32 {
                        if v.stats.is_empty() {
                            return 0.0;
                        }
                        v.stats
                            .iter()
                            .map(|p| {
                                let t = if short {
                                    crate::node_stats::short_text(&p.text)
                                } else {
                                    p.text.clone()
                                };
                                measure(ui, &t, &small)
                            })
                            .sum::<f32>()
                            // 实际画的是 `sep.trim()`(「·」),不是带两侧空格的 `sep`;
                            // n 格 + (n-1) 个分隔符 = 2n-1 个部件,各隔一个 item_spacing。
                            + measure(ui, sep.trim(), &small)
                                * v.stats.len().saturating_sub(1) as f32
                            + spacing * (2 * v.stats.len()).saturating_sub(1) as f32
                            // 国家格比文字多出内边距(F323),计入以免低估占宽。
                            + if v.stats.iter().any(|p| p.is_country) {
                                COUNTRY_PAD.x
                            } else {
                                0.0
                            }
                    };
                    let ports_w = |ui: &egui::Ui, short: bool| -> f32 {
                        let Some((text, _)) = &v.ports else {
                            return 0.0;
                        };
                        let t = if short {
                            crate::node_stats::short_ports(text)
                        } else {
                            text.clone()
                        };
                        // 后面跟着竖线时(状态段非空)一并计入。
                        measure(ui, &t, &small)
                            + spacing * 2.0
                            + if v.stats.is_empty() {
                                0.0
                            } else {
                                measure(ui, "|", &small) + spacing * 2.0
                            }
                    };
                    let full_title = title_text(
                        v.index,
                        v.host,
                        v.cwd_leaf.as_deref(),
                        v.tmux,
                        v.project,
                        v.status,
                        v.notice,
                        v.drawer,
                    );
                    let short_title = title_text_short(
                        v.index,
                        v.host,
                        v.cwd_leaf.as_deref(),
                        v.tmux,
                        v.project,
                        v.status,
                        v.notice,
                        v.drawer,
                    );
                    // 标题左侧的状态点、图标、待办灯占的宽度。
                    let side = icon_side(inner.height());
                    let lead = measure(ui, "●", &body)
                        + spacing
                        + if icon_of(v.appearance, v.project_icon).is_some() {
                            side + spacing
                        } else {
                            0.0
                        }
                        + if v.attention { side + spacing } else { 0.0 };
                    let plan = crate::node_stats::bar_plan(
                        ui.available_width(),
                        &crate::node_stats::Widths {
                            ports_full: ports_w(ui, false),
                            ports_short: ports_w(ui, true),
                            stats_full: stats_w(ui, false),
                            stats_short: stats_w(ui, true),
                            title_full: lead + measure(ui, &full_title, &body),
                            title_short: lead + measure(ui, &short_title, &body),
                        },
                    );
                    use crate::node_stats::Form;
                    let degraded = (v.ports.is_some() && plan.ports != Form::Full)
                        || (!v.stats.is_empty() && plan.stats != Form::Full)
                        || (plan.title_short && short_title != full_title);
                    let tip: Option<String> = degraded.then(|| {
                        let mut t = full_title.clone();
                        if !v.stats.is_empty() {
                            let line: Vec<&str> = v.stats.iter().map(|p| p.text.as_str()).collect();
                            t.push('\n');
                            t.push_str(&line.join(sep));
                        }
                        if let Some((text, _)) = &v.ports {
                            t.push('\n');
                            t.push_str(text);
                        }
                        t
                    });
                    let with_tip = |own: &str| -> String {
                        match &tip {
                            Some(t) => format!("{own}\n\n{t}"),
                            None => own.to_string(),
                        }
                    };
                    if let Some(t) = &tip {
                        if let Some(d) = &drag {
                            d.clone().on_hover_text(t.clone());
                        }
                    }
                    if let Some((text, hover)) = &v.ports {
                        if plan.ports != Form::Hidden {
                            let shown = if plan.ports == Form::Short {
                                crate::node_stats::short_ports(text)
                            } else {
                                text.clone()
                            };
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(shown)
                                        .font(small.clone())
                                        .color(theme::c32(t.fg_muted)),
                                )
                                .selectable(false),
                            )
                            .on_hover_text(with_tip(hover));
                            // 与状态段之间的竖线(状态段为空时不画)。
                            if !v.stats.is_empty() {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new("|")
                                            .font(egui::FontId::proportional(12.0))
                                            .color(theme::c32(t.fg_dim)),
                                    )
                                    .selectable(false),
                                );
                            }
                        }
                    }
                    // F298:`.rev()`——`pieces()` 给的是从左到右的阅读顺序,
                    // right_to_left 布局里要反过来加才能保持同样的阅读顺序。
                    if !v.stats.is_empty() && plan.stats != Form::Hidden {
                        let font = small.clone();
                        for (i, p) in v.stats.iter().rev().enumerate() {
                            if i > 0 {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(sep.trim())
                                            .font(font.clone())
                                            .color(theme::c32(t.fg_dim)),
                                    )
                                    .selectable(false),
                                );
                            }
                            let color = theme::c32(if p.warn { t.warn } else { t.fg_muted });
                            let shown = if plan.stats == Form::Short {
                                crate::node_stats::short_text(&p.text)
                            } else {
                                p.text.clone()
                            };
                            if p.is_country {
                                let r = country_cell(
                                    ui,
                                    country_id(v.geom.id),
                                    &shown,
                                    font.clone(),
                                    color,
                                    p.spinning,
                                    t,
                                );
                                click_rects.push(r.rect);
                                if r.on_hover_text(with_tip(&p.hover)).clicked() {
                                    action.refresh_node = Some(v.geom.id);
                                }
                            } else {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(shown).font(font.clone()).color(color),
                                    )
                                    .selectable(false),
                                )
                                .on_hover_text(with_tip(&p.hover));
                            }
                        }
                    }
                    // 剩下的空间(已扣掉 × / 换节点按钮)左对齐摆状态点 + 一整串标题文字;
                    // 排版用的 available_width 到这里已经是扣掉 × 之后的余量。
                    // × 不被顶出条外,靠的是 right_to_left 先占位 + 外层 set_clip_rect
                    // 裁剪(clip 同时裁交互,见 egui `Ui::interact`,egui-0.30 `ui.rs:1057`
                    // 的 `interact_rect: self.clip_rect().intersect(rect)`);
                    // Area 的外部几何已被
                    // `allocate_rect(full, ..)` 硬钉死,与内容截不截断完全解耦。
                    // `.truncate()` 现在唯一的作用是视觉观感(省略号 vs 硬裁切),
                    // 不是防止 × 被顶出条外的兜底。这个观感由
                    // `a_title_too_long_for_the_bar_gets_an_ellipsis_not_a_hard_cut`
                    // 钉着(删掉 `.truncate()` 它会红)。
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        // F61:图标画在状态点之前。`content` 是个 `new_child` +
                        // `set_clip_rect`,画多了只会被裁掉,不会把 `Area` 撑大。
                        // F337:待办圆点排最前 —— 它是这一条上唯一「要你做点什么」的
                        // 信号。走 `ui::icon` 自绘,不用字符(T9)。
                        if v.attention {
                            let r = crate::ui::icon::icon_inline_rect(
                                ui,
                                crate::ui::icon::Glyph::LampLit,
                                theme::c32(t.warn),
                            );
                            crate::ui::annotate::mark(
                                ui.ctx(),
                                format!("分屏 {}/待办", v.index),
                                r,
                            );
                        }
                        if let Some(icon) = icon_of(v.appearance, v.project_icon) {
                            // ⑤:边长按内容区高度算,不写死 —— 见 `icon_side`。
                            let side = icon_side(inner.height());
                            let (r, _) = ui
                                .allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
                            crate::ui::badge::paint_icon(
                                ui.painter(),
                                r,
                                icon,
                                v.appearance.and_then(|a| {
                                    crate::ui::badge::should_paint(
                                        a,
                                        mullion_store::ColorTarget::PaneTitle,
                                    )
                                }),
                            );
                        }
                        let dot = match v.status {
                            PaneStatus::Live => t.ok,
                            // F128:重连中 = 黄色(还有救),与 Disconnected 的灰
                            // 明确区分:用户看一眼就知道要不要自己动手。
                            PaneStatus::Reconnecting => t.warn,
                            PaneStatus::Disconnected => t.fg_dim,
                        };
                        // F324:内容区的 Label 一律 `.selectable(false)`:egui 0.30
                        // 默认可选中的 Label 会 sense click_and_drag 叠在整条的
                        // 拖动感知之上,在字上一拖就变成选字、换位静默不发生。
                        ui.add(
                            egui::Label::new(egui::RichText::new("●").color(theme::c32(dot)))
                                .selectable(false),
                        );
                        let title =
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(if plan.title_short {
                                        short_title.as_str()
                                    } else {
                                        full_title.as_str()
                                    })
                                    .color(theme::c32(
                                        if v.focused { t.fg_strong } else { t.fg_muted },
                                    )),
                                )
                                .truncate()
                                .selectable(false),
                            );
                        if let Some(t) = &tip {
                            title.on_hover_text(t.clone());
                        }
                    });
                });
                if let Some(drag) = drag {
                    drag_feedback(
                        ctx,
                        t,
                        views,
                        ppp,
                        v.geom.id,
                        &drag,
                        &click_rects,
                        &mut action,
                    );
                }
                // 不把 content 的占用尺寸折回 ui——见函数文档注释第 1 条。
                ui.allocate_rect(full, egui::Sense::hover());
            });
    }
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ⑥/F123:一整串按「序号 · 节点名 · 目录名 · tmux 名」拼。
    ///
    /// 序号保留:分屏一多要靠它认哪块是哪块。
    #[test]
    fn title_puts_host_then_directory_then_tmux_on_one_line() {
        assert_eq!(
            title_text(
                2,
                Some("build-01"),
                Some("Mullion"),
                Some("main"),
                None,
                PaneStatus::Live,
                None,
                false
            ),
            "2 · build-01 · Mullion · main"
        );
    }

    /// F290:抽屉的标题条在序号后面写「抽屉」,其余段照旧 —— 用户要一眼分得清
    /// 它和普通分屏。断开态也带。
    ///
    /// 自证会变红:`title_text` 里 `drawer` 那句 `parts.push("抽屉"…)` 删掉。
    #[test]
    fn a_drawer_title_says_so_right_after_the_index() {
        assert_eq!(
            title_text(
                3,
                Some("build-01"),
                Some("app"),
                None,
                None,
                PaneStatus::Live,
                None,
                true
            ),
            "3 · 抽屉 · build-01 · app"
        );
        assert_eq!(
            title_text(
                3,
                Some("build-01"),
                None,
                None,
                None,
                PaneStatus::Disconnected,
                None,
                true
            ),
            "3 · 抽屉 · build-01 (已断开)"
        );
    }

    /// F225③:认出这块 pane 属于某个项目时,`项目名 · 目录名` **顶掉 tmux 名**。
    ///
    /// 项目的 tmux 名按 P5 就是从项目名推导的,两个一起显示是同一个信息
    /// 说两遍 —— 而标题条那一行本来就不够用。
    ///
    /// 自证会变红:把实现里的 `project` 分支删掉(退回 `dir · tmux`)。
    #[test]
    fn a_pane_that_belongs_to_a_project_shows_the_project_instead_of_the_tmux_name() {
        assert_eq!(
            title_text(
                2,
                Some("build-01"),
                Some("api"),
                Some("mullion-我的项目"),
                Some("我的项目"),
                PaneStatus::Live,
                None,
                false
            ),
            "2 · build-01 · 我的项目 · api"
        );
    }

    /// 缺的段**连分隔符一起消失** —— 留一个孤零零的 `·` 比不显示更糟。
    ///
    /// 自证会变红:把实现改成无条件 `format!("{index} · {host} · {dir} · {tmux}")`
    /// 并把 `None` 渲染成空串。
    #[test]
    fn missing_pieces_take_their_separator_with_them() {
        assert_eq!(
            title_text(
                3,
                Some("build-01"),
                Some("Mullion"),
                None,
                None,
                PaneStatus::Live,
                None,
                false
            ),
            "3 · build-01 · Mullion"
        );
        assert_eq!(
            title_text(
                4,
                Some("build-01"),
                None,
                Some("main"),
                None,
                PaneStatus::Live,
                None,
                false
            ),
            "4 · build-01 · main"
        );
        assert_eq!(
            title_text(
                5,
                Some("build-01"),
                None,
                None,
                None,
                PaneStatus::Live,
                None,
                false
            ),
            "5 · build-01"
        );
    }

    /// §6.3:断开的 pane 内容留着可滚可复制,但状态必须写在脸上 ——
    /// 不然用户会对着一块不响应的终端反复敲键。
    ///
    /// **断开时不带目录和 tmux 名**:那两个此刻是陈旧值(远端早就不说话了),
    /// 摆着是误导。
    ///
    /// 自证会变红:把 `Disconnected` 分支也拼上 dir/tmux。
    #[test]
    fn a_disconnected_pane_says_so_and_drops_the_stale_context() {
        let s = title_text(
            1,
            Some("build-01"),
            Some("Mullion"),
            Some("main"),
            None,
            PaneStatus::Disconnected,
            None,
            false,
        );
        assert_eq!(s, "1 · build-01 (已断开)");
    }

    /// 预分配了叶子位但 channel 还没开好的空窗期(见 Workspace::apply_preset)。
    #[test]
    fn pane_without_a_host_yet_says_connecting() {
        assert_eq!(
            title_text(
                3,
                None,
                Some("Mullion"),
                Some("main"),
                None,
                PaneStatus::Live,
                None,
                false
            ),
            "3 · 连接中…"
        );
    }

    /// F163/D4:attach 失败的说明挂在**这块 pane 的标题条**上,不弹窗 ——
    /// 多块 pane 同时失败时会连弹好几次。
    ///
    /// 自证会变红:把 `title_text` 的 `notice` 参数忽略掉。
    #[test]
    fn a_pane_notice_shows_up_on_its_own_title_bar() {
        let got = title_text(
            2,
            Some("prod"),
            Some("srv"),
            None,
            None,
            PaneStatus::Live,
            Some("当初的会话 web01 已不存在"),
            false,
        );
        assert!(got.contains("web01 已不存在"), "{got}");
        assert!(got.contains("prod"), "说明不该把原来那串顶掉:{got}");
    }

    /// 断开态 pane 的说明同样要出得来(D3 占位 / D6 降级都是断开态)——
    /// 断开分支原本是一条 early return,漏了它就整条看不见。
    #[test]
    fn a_disconnected_pane_still_shows_its_notice() {
        let got = title_text(
            1,
            Some("prod"),
            None,
            None,
            None,
            PaneStatus::Disconnected,
            Some("会话已被删除,无法自动恢复"),
            false,
        );
        assert!(got.contains("会话已被删除"), "{got}");
    }

    /// D3/D6:占位 pane 没有自己的 `HostConn`(`host_ix` 是哑值 0),标题条
    /// 不许显示成**别人那台机器**的名字 —— 那台其实连得好好的,用户会以为
    /// 它断了。没有主机名时,那句说明是标题条上唯一有用的信息,必须出得来。
    ///
    /// 自证会变红:把 `title_text` 里 `host: None` 那条 early return 的
    /// `tail(...)` 去掉。
    #[test]
    fn a_pane_with_no_host_of_its_own_still_shows_why() {
        let got = title_text(
            2,
            None,
            None,
            None,
            None,
            PaneStatus::Disconnected,
            Some("会话已被删除,无法自动恢复"),
            false,
        );
        assert!(got.contains("会话已被删除"), "{got}");
        assert!(!got.contains("prod"), "{got}");
    }

    /// 800×600 物理像素、开着标题条的单 pane 几何。
    ///
    /// ⑤:标题条高度现在随 DPI 走,所以要传 ppp —— 传死 32 的话高 DPI 的
    /// 用例量的就不是真实几何。
    fn geom_800x600_title32(id: u32, ppp: f32) -> PaneGeom {
        use crate::shell::workspace::{title_bar_px, PxRect};
        PaneGeom {
            id: PaneId(id),
            px: PxRect {
                x: 0,
                y: 100,
                w: 800,
                h: 600,
            },
            title_px: PxRect {
                x: 0,
                y: 100,
                w: 800,
                h: title_bar_px(ppp),
            },
            term_px: PxRect {
                x: 0,
                y: 132,
                w: 800,
                h: 568,
            },
            grid: (80, 28),
        }
    }

    /// F337:待办圆点画出来且过 F100 登记(矩形非空、落在标题条内);
    /// 没有待办就不登记。
    ///
    /// 自证会变红:删掉 `show` 里 `if v.attention { .. }` 那一段。
    #[test]
    fn a_pane_with_attention_shows_and_registers_its_dot() {
        for attention in [false, true] {
            let ctx = egui::Context::default();
            crate::ui::annotate::toggle(&ctx);
            let view = TitleView {
                geom: geom_800x600_title32(1, 1.0),
                index: 1,
                project: None,
                project_icon: None,
                host: Some("dev@build-01"),
                status: PaneStatus::Live,
                focused: false,
                appearance: None,
                cwd_leaf: None,
                tmux: None,
                notice: None,
                drawer: false,
                stats: Vec::new(),
                ports: None,
                attention,
                win_menu: crate::win_link::WinMenu::Hidden,
                phone: crate::phone_link::PhoneMenu::Hidden,
            };
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                show(
                    ctx,
                    &crate::theme::MULLION_DARK,
                    std::slice::from_ref(&view),
                );
            });
            let paths = crate::ui::annotate::spot_paths(&ctx);
            assert_eq!(
                paths.contains(&"分屏 1/待办".to_string()),
                attention,
                "attention={attention}: {paths:?}"
            );
            if attention {
                let dot = crate::ui::annotate::spot_rect(&ctx, "分屏 1/待办").unwrap();
                let bar = crate::ui::annotate::spot_rect(&ctx, "分屏 1/标题条").unwrap();
                assert!(dot.is_positive(), "{dot:?}");
                assert!(bar.contains_rect(dot), "圆点 {dot:?} 不在标题条 {bar:?} 内");
                assert!(dot.width() < bar.width() / 4.0, "圆点 {dot:?} 不该是整条宽");
            }
        }
    }

    /// pane 整块 / 标题条 / 终端区都要能在标注模式(F100)里选中。终端网格是
    /// GPU 自绘的,不是 egui widget,accesskit 那条腿覆盖不到它 —— 只能手工插桩。
    ///
    /// **标题条关掉时(F83)仍要能标 pane 与终端区**:`show` 里那句
    /// `if tp.h == 0 { continue }` 在插桩之后,不能把它们一起跳过。
    ///
    /// 自证会变红:把 `show` 里三句 `annotate::mark` 中任意一句注释掉。
    #[test]
    fn panes_are_markable_even_when_the_title_bar_is_hidden() {
        for title_h in [0, 32] {
            let ctx = egui::Context::default();
            crate::ui::annotate::toggle(&ctx);
            let mut view = TitleView {
                geom: geom_800x600_title32(1, 1.0),
                index: 1,
                project: None,
                project_icon: None,
                host: Some("dev@build-01"),
                status: PaneStatus::Live,
                focused: true,
                appearance: None,
                cwd_leaf: None,
                tmux: None,
                notice: None,
                drawer: false,
                stats: Vec::new(),
                ports: None,
                attention: false,
                win_menu: crate::win_link::WinMenu::Hidden,
                phone: crate::phone_link::PhoneMenu::Hidden,
            };
            view.geom.title_px.h = title_h;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                show(
                    ctx,
                    &crate::theme::MULLION_DARK,
                    std::slice::from_ref(&view),
                );
            });
            let paths = crate::ui::annotate::spot_paths(&ctx);
            assert!(
                paths.contains(&"分屏 1".to_string()),
                "title_h={title_h}: {paths:?}"
            );
            assert!(
                paths.contains(&"分屏 1/终端区".to_string()),
                "title_h={title_h}: {paths:?}"
            );
            assert_eq!(
                paths.contains(&"分屏 1/标题条".to_string()),
                title_h != 0,
                "title_h={title_h}: 标题条关掉时不该登记一个零高的标题条"
            );
        }
    }

    /// 真正驱动 egui 跑一帧,用 `Memory::area_rect` 取回 `show()` 画出来的
    /// `Area` 的**实际**占用矩形——这是本函数唯一能自动验证「标题条到底占了
    /// 多大地方」的手段。egui 面板层是逻辑点,`title_px` 是物理像素,断言前
    /// 先按 `ppp` 换算。
    ///
    /// 这条测试同时守两件事:
    /// 1. 不多占(Critical 1):`Frame` 的 `inner_margin` 双向外扩 + 长文本不截断,
    ///    实测过会把 `Area` 撑出 `title_px` 之外,盖住终端首行或侵入邻居 pane。
    /// 2. 用的是 `title_px` 不是 `px`(Critical 2):`px.h`=600 与 `title_px.h`=32
    ///    差一个数量级,`show()` 里如果手滑把 `v.geom.title_px` 换成
    ///    `v.geom.px`,这里的期望值会被打得面目全非,测试必红。
    ///
    /// ppp 覆盖 100% / 125% / 150%——Windows 最常见的三档缩放。
    #[test]
    fn area_rect_matches_title_px_exactly_across_dpi_scales() {
        use crate::shell::workspace::title_bar_px;
        for ppp in [1.0f32, 1.25, 1.5] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(ppp);
            let views = [TitleView {
                geom: geom_800x600_title32(1, ppp),
                index: 1,
                project: None,
                project_icon: None,
                host: Some("dev@build-01"),
                status: PaneStatus::Live,
                focused: true,
                appearance: None,
                cwd_leaf: None,
                tmux: None,
                notice: None,
                drawer: false,
                stats: Vec::new(),
                ports: None,
                attention: false,
                win_menu: crate::win_link::WinMenu::Hidden,
                phone: crate::phone_link::PhoneMenu::Hidden,
            }];
            let _ = ctx.run(Default::default(), |ctx| {
                show(ctx, &crate::theme::MULLION_DARK, &views);
            });
            let rect = ctx
                .memory(|m| m.area_rect(area_id(PaneId(1))))
                .unwrap_or_else(|| panic!("ppp={ppp}: 标题条没画出任何 Area"));
            let want_w = 800.0 / ppp;
            let want_h = title_bar_px(ppp) as f32 / ppp;
            assert!(
                (rect.width() - want_w).abs() < 0.5,
                "ppp={ppp}: Area 宽 {} 应约等于 title_px 换算值 {want_w},差太多说明撑出了标题条",
                rect.width()
            );
            assert!(
                (rect.height() - want_h).abs() < 0.5,
                "ppp={ppp}: Area 高 {} 应约等于 title_px 换算值 {want_h},差太多说明撑出了标题条",
                rect.height()
            );
        }
    }

    /// 极端情形:标题条本身很窄、主机名又很长。不截断的话 `×` 会被文字顶出
    /// `title_px` 右边界,侵入邻居 pane 的地盘。
    #[test]
    fn long_host_name_does_not_push_area_past_title_px() {
        use crate::shell::workspace::{title_bar_px, PxRect};
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let geom = PaneGeom {
            id: PaneId(2),
            px: PxRect {
                x: 0,
                y: 0,
                w: 160,
                h: 600,
            },
            title_px: PxRect {
                x: 0,
                y: 0,
                w: 160,
                h: title_bar_px(1.0),
            },
            term_px: PxRect {
                x: 0,
                y: 32,
                w: 160,
                h: 568,
            },
            grid: (16, 28),
        };
        let views = [TitleView {
            geom,
            index: 1,
            project: None,
            project_icon: None,
            host: Some("this-is-a-ridiculously-long-hostname-that-will-never-fit.example.com"),
            status: PaneStatus::Live,
            focused: true,
            appearance: None,
            cwd_leaf: None,
            tmux: None,
            notice: None,
            drawer: false,
            stats: Vec::new(),
            ports: None,
            attention: false,
            win_menu: crate::win_link::WinMenu::Hidden,
            phone: crate::phone_link::PhoneMenu::Hidden,
        }];
        let _ = ctx.run(Default::default(), |ctx| {
            show(ctx, &crate::theme::MULLION_DARK, &views);
        });
        let rect = ctx
            .memory(|m| m.area_rect(area_id(PaneId(2))))
            .expect("标题条没画出任何 Area");
        assert!(
            (rect.width() - 160.0).abs() < 0.5,
            "长主机名把 Area 撑宽到 {},应截断在 160 逻辑点以内",
            rect.width()
        );
    }

    /// 在指定的**逻辑点**位置完整点一下(移入 → 按下 → 抬起)。
    ///
    /// 三个事件必须在同一帧里发全:egui 的 `clicked()` 判据是「本帧收到了
    /// 抬起、且按下时指针也在这个 widget 上」,只发按下或只发抬起都点不出来。
    fn click_at(pos: egui::Pos2) -> egui::RawInput {
        let modifiers = egui::Modifiers::default();
        egui::RawInput {
            events: vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers,
                },
            ],
            ..Default::default()
        }
    }

    /// 跑一帧拿按钮位置、再跑一帧点它,返回 `show` 的动作。
    fn click_button(which: egui::Id) -> TitleAction {
        let views = [TitleView {
            geom: geom_800x600_title32(1, 1.0),
            index: 1,
            project: None,
            project_icon: None,
            host: Some("dev@build-01"),
            status: PaneStatus::Live,
            focused: true,
            appearance: None,
            cwd_leaf: None,
            tmux: None,
            notice: None,
            drawer: false,
            stats: Vec::new(),
            ports: None,
            attention: false,
            win_menu: crate::win_link::WinMenu::Hidden,
            phone: crate::phone_link::PhoneMenu::Hidden,
        }];
        click_button_with(&views, which)
    }

    /// 同 `click_button`,视图由调用方给 —— 需要自定义 `stats` / 标题条
    /// 宽度等字段时用这个变体,别再复制一份点击流程。
    fn click_button_with(views: &[TitleView<'_>], which: egui::Id) -> TitleAction {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        // **必须显式把时间推过 `Area` 的 fade_in**。默认 `RawInput` 的
        // `time` 是 `None`,egui 会拿墙钟凑,两帧之间可能只过了几微秒 ——
        // 淡入没走完时 `Area` 的内容不可交互,点下去毫无反应,而现象是
        // 「测试红,但代码看着没错」。跟 `icon_backdrop_uses_the_pane_title_target`
        // 同一个坑、同一个解法。
        let frame = |ctx: &egui::Context, t: f64| {
            ctx.run(
                egui::RawInput {
                    time: Some(t),
                    ..Default::default()
                },
                |ctx| {
                    show(ctx, &crate::theme::MULLION_DARK, views);
                },
            )
        };
        // 两帧预热:第一帧让按钮登记进 widget 表,第二帧把淡入走完。
        let _ = frame(&ctx, 0.0);
        let _ = frame(&ctx, 1.0);
        let rect = ctx
            .read_response(which)
            .unwrap_or_else(|| panic!("标题条上找不到 {which:?} 这个按钮"))
            .rect;
        let mut out = TitleAction::default();
        let _ = ctx.run(
            egui::RawInput {
                time: Some(2.0),
                ..click_at(rect.center())
            },
            |ctx| {
                out = show(ctx, &crate::theme::MULLION_DARK, views);
            },
        );
        out
    }

    /// 用户要的入口:分屏之后在 **pane 标题条上**把这块换到别的节点。
    ///
    /// 自证会变红:把 `show` 里换节点按钮的 `rehost = Some(..)` 删掉。
    #[test]
    fn clicking_the_rehost_button_asks_to_change_this_panes_node() {
        let a = click_button(rehost_id(PaneId(1)));
        assert_eq!(a.rehost, Some(PaneId(1)), "点「换节点」应报告这块 pane");
        assert_eq!(a.close, None, "点「换节点」不该顺带把 pane 关了");
    }

    /// F225③:标题条第三个按钮 —— 把手上这块 pane 切到另一个活。
    ///
    /// 与「换节点」**分开两个按钮**(设计拍板):底层机制共享,但用户心智是
    /// 两件事 ——「换一条路线到同一台机器」vs「切到另一个活」。合并成 tab 会
    /// 让每次普通换节点都先撞见一个不相干的 tab。
    ///
    /// 自证会变红:把 `show` 里 `pick_project = Some(..)` 删掉。
    #[test]
    fn clicking_the_project_button_asks_to_switch_this_pane_to_another_project() {
        let a = click_button(project_id(PaneId(1)));
        assert_eq!(a.pick_project, Some(PaneId(1)), "点「项目」应报告这块 pane");
        assert_eq!(a.rehost, None, "点「项目」不该弹换节点");
        assert_eq!(a.close, None, "点「项目」不该把 pane 关了");
    }

    /// 三个按钮挨在一起,串一个就是一次误操作。上面两条各自钉了自己那一个,
    /// 这条从**另一头**钉:点 × 不许顺带触发另外两个。
    #[test]
    fn clicking_close_triggers_nothing_else() {
        let a = click_button(close_id(PaneId(1)));
        assert_eq!(a.close, Some(PaneId(1)));
        assert_eq!(a.pick_project, None, "点 × 不该弹项目选择");
    }

    /// F298:内存 43%、磁盘 95%(≥ `WARN_PCT`)、出口国家 JP —— 三格里
    /// `pieces()` 已经排好。
    fn wide_stats() -> Vec<crate::node_stats::Piece> {
        crate::node_stats::pieces(&crate::node_stats::Snapshot {
            cpu: crate::node_stats::Reading::Unknown,
            mem: crate::node_stats::Reading::Ok(crate::node_stats::Usage {
                used_kb: 43,
                total_kb: 100,
            }),
            disk: crate::node_stats::Reading::Ok(crate::node_stats::Usage {
                used_kb: 95,
                total_kb: 100,
            }),
            country: crate::node_stats::Reading::Ok("JP".into()),
        })
    }

    /// 一块指定像素宽的标题条几何,ppp 恒 1.0(测宽度让位,DPI 不是本条的
    /// 变量)。
    fn geom_with_title_width(id: u32, title_w: u32) -> PaneGeom {
        use crate::shell::workspace::{title_bar_px, PxRect};
        PaneGeom {
            id: PaneId(id),
            px: PxRect {
                x: 0,
                y: 0,
                w: title_w,
                h: 600,
            },
            title_px: PxRect {
                x: 0,
                y: 0,
                w: title_w,
                h: title_bar_px(1.0),
            },
            term_px: PxRect {
                x: 0,
                y: title_bar_px(1.0),
                w: title_w,
                h: 600 - title_bar_px(1.0),
            },
            grid: (80, 28),
        }
    }

    /// 递归找命中 `needle` 的 `Shape::Text`,取它第一个 section 的颜色 ——
    /// 同 `editor_window.rs::the_body_is_coloured_by_syntax_...` 的技法:
    /// 颜色分段挂在 `galley.job.sections`,不是 `TextShape` 顶层。
    fn text_color_of(shapes: &[egui::Shape], needle: &str) -> Option<egui::Color32> {
        fn walk(s: &egui::Shape, needle: &str) -> Option<egui::Color32> {
            match s {
                egui::Shape::Vec(v) => v.iter().find_map(|x| walk(x, needle)),
                egui::Shape::Text(ts) if ts.galley.text().contains(needle) => {
                    ts.galley.job.sections.first().map(|s| s.format.color)
                }
                _ => None,
            }
        }
        shapes.iter().find_map(|s| walk(s, needle))
    }

    /// F306:`[项目][⇄][×]` 三个按钮坐在同一块凹槽里(`sunken_bg` 底,同菜单栏
    /// 布局按钮组),凹槽不罩住左边的状态段、不越出标题条,且画在按钮**之下**。
    ///
    /// 自证会变红:删掉凹槽那一笔(找不到);凹槽只包 × 一个(不含另外两个);
    /// 改成按钮画完后再 `painter().rect` 追加(盖住图标,顺序断言红)。
    #[test]
    fn the_three_buttons_sit_in_one_sunken_group_apart_from_the_stats() {
        let views = [TitleView {
            geom: geom_with_title_width(1, 1200),
            index: 1,
            project: None,
            project_icon: None,
            host: Some("dev@build-01"),
            status: PaneStatus::Live,
            focused: true,
            appearance: None,
            cwd_leaf: None,
            tmux: None,
            notice: None,
            drawer: false,
            stats: wide_stats(),
            ports: None,
            attention: false,
            win_menu: crate::win_link::WinMenu::Hidden,
            phone: crate::phone_link::PhoneMenu::Hidden,
        }];
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let t = crate::theme::MULLION_DARK;
        let mut shapes = Vec::new();
        // 三帧:`read_response` 读的是**上一帧**登记的矩形,而第一帧的行高
        // 还没撑开(按钮贴顶),拿它跟最后一帧的凹槽比会错位。
        for i in 0..3 {
            let out = ctx.run(
                egui::RawInput {
                    time: Some(i as f64),
                    ..Default::default()
                },
                |ctx| {
                    show(ctx, &t, &views);
                },
            );
            shapes = out.shapes.into_iter().map(|cs| cs.shape).collect();
        }
        fn flat(s: &egui::Shape, out: &mut Vec<egui::Shape>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|x| flat(x, out)),
                other => out.push(other.clone()),
            }
        }
        let mut all = Vec::new();
        shapes.iter().for_each(|s| flat(s, &mut all));
        let groups: Vec<(usize, egui::Rect)> = all
            .iter()
            .enumerate()
            .filter_map(|(i, s)| match s {
                egui::Shape::Rect(r) if r.fill == theme::c32(t.sunken_bg) => Some((i, r.rect)),
                _ => None,
            })
            .collect();
        assert_eq!(groups.len(), 1, "标题条上该有且只有一块凹槽:{groups:?}");
        let (at, group) = groups[0];
        let rect_of = |id| ctx.read_response(id).expect("按钮不见了").rect;
        for id in [
            close_id(PaneId(1)),
            rehost_id(PaneId(1)),
            project_id(PaneId(1)),
        ] {
            assert!(
                group.contains_rect(rect_of(id)),
                "凹槽没罩住按钮 {id:?}:{group:?} vs {:?}",
                rect_of(id)
            );
        }
        assert!(
            !group.intersects(rect_of(country_id(PaneId(1)))),
            "凹槽罩到状态段上了"
        );
        let bar = egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, crate::shell::workspace::title_bar_px(1.0) as f32),
        );
        assert!(bar.contains_rect(group), "凹槽越出标题条:{group:?}");
        let cross = all
            .iter()
            .position(|s| matches!(s, egui::Shape::Text(ts) if ts.galley.text() == "×"))
            .expect("× 不见了");
        assert!(at < cross, "凹槽画在按钮之上,会盖住图标");
    }

    /// F298:宽条上画出三格,磁盘 95% 用 warn 色。
    ///
    /// 自证会变红:删掉 `show()` 里画状态段的那整段;或把 `p.warn` 那支的
    /// 颜色换成 `t.fg_muted`。
    #[test]
    fn a_wide_title_bar_shows_node_stats_with_the_warning_color_over_ninety() {
        let views = [TitleView {
            geom: geom_with_title_width(1, 1200),
            index: 1,
            project: None,
            project_icon: None,
            host: Some("dev@build-01"),
            status: PaneStatus::Live,
            focused: true,
            appearance: None,
            cwd_leaf: None,
            tmux: None,
            notice: None,
            drawer: false,
            stats: wide_stats(),
            ports: None,
            attention: false,
            win_menu: crate::win_link::WinMenu::Hidden,
            phone: crate::phone_link::PhoneMenu::Hidden,
        }];
        let ctx = egui::Context::default();
        let t = crate::theme::MULLION_DARK;
        let mut shapes = Vec::new();
        for _ in 0..2 {
            let out = ctx.run(Default::default(), |ctx| {
                show(ctx, &t, &views);
            });
            shapes = out.shapes.into_iter().map(|cs| cs.shape).collect();
        }
        assert!(
            text_color_of(&shapes, "内存 43%").is_some(),
            "宽条上没画出内存这一格:{shapes:?}"
        );
        assert!(
            text_color_of(&shapes, "JP").is_some(),
            "宽条上没画出国家这一格:{shapes:?}"
        );
        assert_eq!(
            text_color_of(&shapes, "磁盘 95%"),
            Some(theme::c32(t.warn)),
            "磁盘 95% ≥ WARN_PCT,该用 warn 色"
        );
    }

    /// F339:宽条画出远端端口格;没有端口时什么都不画。
    ///
    /// 自证会变红:删掉 `show()` 里画端口格的那段。
    #[test]
    fn a_wide_title_bar_shows_the_open_remote_ports() {
        let run = |ports: Option<(String, String)>| {
            let views = [TitleView {
                geom: geom_with_title_width(1, 1200),
                index: 1,
                project: None,
                project_icon: None,
                host: Some("h"),
                status: PaneStatus::Live,
                focused: true,
                appearance: None,
                cwd_leaf: None,
                tmux: None,
                notice: None,
                drawer: false,
                stats: Vec::new(),
                ports,
                attention: false,
                win_menu: crate::win_link::WinMenu::Hidden,
                phone: crate::phone_link::PhoneMenu::Hidden,
            }];
            let ctx = egui::Context::default();
            let t = crate::theme::MULLION_DARK;
            let mut shapes = Vec::new();
            for _ in 0..2 {
                let out = ctx.run(Default::default(), |ctx| {
                    show(ctx, &t, &views);
                });
                shapes = out.shapes.into_iter().map(|cs| cs.shape).collect();
            }
            shapes
        };
        let with = run(Some(("CDP:9222 +1".into(), "h".into())));
        assert!(
            text_color_of(&with, "CDP:9222 +1").is_some(),
            "宽条上没画出端口格:{with:?}"
        );
        let without = run(None);
        assert!(text_color_of(&without, "CDP:9222 +1").is_none());
    }

    /// F339:窄条上端口格让位,标题文字仍在。
    ///
    /// 自证会变红:删掉端口格前的宽度判断(恒画)。
    #[test]
    fn a_narrow_title_bar_drops_the_ports_before_the_title() {
        let views = [TitleView {
            geom: geom_with_title_width(1, 150),
            index: 1,
            project: None,
            project_icon: None,
            host: Some("h"),
            status: PaneStatus::Live,
            focused: true,
            appearance: None,
            cwd_leaf: None,
            tmux: None,
            notice: None,
            drawer: false,
            stats: Vec::new(),
            ports: Some(("CDP:9222".into(), "h".into())),
            attention: false,
            win_menu: crate::win_link::WinMenu::Hidden,
            phone: crate::phone_link::PhoneMenu::Hidden,
        }];
        let ctx = egui::Context::default();
        let t = crate::theme::MULLION_DARK;
        let mut shapes = Vec::new();
        for _ in 0..2 {
            let out = ctx.run(Default::default(), |ctx| {
                show(ctx, &t, &views);
            });
            shapes = out.shapes.into_iter().map(|cs| cs.shape).collect();
        }
        assert!(
            text_color_of(&shapes, "CDP:9222").is_none(),
            "窄条应让位:{shapes:?}"
        );
    }

    /// F298:窄条上状态段让位,标题文字仍在。
    ///
    /// 自证会变红:删掉 `stats_fit` 那道判断(恒画状态段)。
    #[test]
    fn a_narrow_title_bar_drops_the_stats_before_the_title() {
        let views = [TitleView {
            geom: geom_with_title_width(1, 260),
            index: 1,
            project: None,
            project_icon: None,
            host: Some("h"),
            status: PaneStatus::Live,
            focused: true,
            appearance: None,
            cwd_leaf: None,
            tmux: None,
            notice: None,
            drawer: false,
            stats: wide_stats(),
            ports: None,
            attention: false,
            win_menu: crate::win_link::WinMenu::Hidden,
            phone: crate::phone_link::PhoneMenu::Hidden,
        }];
        let ctx = egui::Context::default();
        let t = crate::theme::MULLION_DARK;
        let mut shapes = Vec::new();
        for _ in 0..2 {
            let out = ctx.run(Default::default(), |ctx| {
                show(ctx, &t, &views);
            });
            shapes = out.shapes.into_iter().map(|cs| cs.shape).collect();
        }
        assert!(
            text_color_of(&shapes, "内存").is_none(),
            "窄条上不该再画状态段:{shapes:?}"
        );
        let want_title = title_text(
            1,
            Some("h"),
            None,
            None,
            None,
            PaneStatus::Live,
            None,
            false,
        );
        assert!(
            text_color_of(&shapes, &want_title).is_some(),
            "标题让位给状态段之后自己反而不见了:{shapes:?}"
        );
    }

    fn narrowing_view(title_w: u32) -> (egui::Context, Vec<egui::Shape>) {
        let views = [TitleView {
            geom: geom_with_title_width(1, title_w),
            index: 3,
            project: Some("本地部署LLM"),
            project_icon: None,
            host: Some("Brain"),
            status: PaneStatus::Live,
            focused: true,
            appearance: None,
            cwd_leaf: Some("LocalLLMLab".to_string()),
            tmux: None,
            notice: None,
            drawer: false,
            stats: wide_stats(),
            ports: Some(("CDP:9222".into(), "h".into())),
            attention: false,
            win_menu: crate::win_link::WinMenu::Hidden,
            phone: crate::phone_link::PhoneMenu::Hidden,
        }];
        let ctx = egui::Context::default();
        let t = crate::theme::MULLION_DARK;
        let mut shapes = Vec::new();
        for _ in 0..2 {
            let out = ctx.run(Default::default(), |ctx| {
                show(ctx, &t, &views);
            });
            shapes = out.shapes.into_iter().map(|cs| cs.shape).collect();
        }
        (ctx, shapes)
    }

    /// 缩短标题:去掉序号与目录名,只留 `主机 · 项目`;自带状态说明的标题不缩短。
    #[test]
    fn the_short_title_drops_the_index_and_the_directory() {
        let live = |notice| {
            title_text_short(
                3,
                Some("Brain"),
                Some("LocalLLMLab"),
                Some("tm"),
                Some("本地部署LLM"),
                PaneStatus::Live,
                notice,
                false,
            )
        };
        assert_eq!(live(None), "Brain · 本地部署LLM");
        assert_eq!(
            title_text_short(
                3,
                Some("Brain"),
                Some("d"),
                Some("tm"),
                None,
                PaneStatus::Live,
                None,
                false
            ),
            "Brain · tm"
        );
        assert_eq!(
            live(Some("n")),
            title_text(
                3,
                Some("Brain"),
                Some("LocalLLMLab"),
                Some("tm"),
                Some("本地部署LLM"),
                PaneStatus::Live,
                Some("n"),
                false
            ),
            "带提示的标题原样"
        );
    }

    /// 条一路变窄:先是状态段缩写(`M 43%`)而标题仍完整,然后标题缩短,最后状态段才消失;
    /// 且「完整 → 缩写 → 隐藏」只会单向走,不会窄了反而又出现全称。
    /// 自证会变红:把 `show()` 里的 `Form::Short` 分支换成恒画全称。
    #[test]
    fn a_narrowing_title_bar_shortens_the_stats_then_the_title_then_hides_the_stats() {
        let full_title = "3 · Brain · 本地部署LLM · LocalLLMLab";
        let (mut saw_short_stats_with_full_title, mut saw_short_title_with_short_stats) =
            (false, false);
        let mut seen_full_stats_after_losing_them = false;
        let mut lost_full_stats = false;
        let mut hidden_stats = false;
        for w in (200..=1500).rev().step_by(10) {
            let (_, shapes) = narrowing_view(w);
            let full_stats = text_color_of(&shapes, "内存 43%").is_some();
            let short_stats = text_color_of(&shapes, "M 43%").is_some();
            let full = text_color_of(&shapes, full_title).is_some();
            let short = text_color_of(&shapes, "Brain · 本地部署LLM").is_some();
            if full_stats && lost_full_stats {
                seen_full_stats_after_losing_them = true;
            }
            if !full_stats {
                lost_full_stats = true;
            }
            saw_short_stats_with_full_title |= short_stats && full;
            saw_short_title_with_short_stats |= short_stats && short;
            hidden_stats |= !full_stats && !short_stats;
        }
        assert!(
            saw_short_stats_with_full_title,
            "没出现「状态缩写、标题完整」这一档"
        );
        assert!(
            saw_short_title_with_short_stats,
            "没出现「状态缩写、标题缩短」这一档"
        );
        assert!(hidden_stats, "最窄时状态段应让位");
        assert!(!seen_full_stats_after_losing_them, "变窄后全称又冒出来了");
    }

    /// 降级之后鼠标停在标题条上,弹出完整标题 + 完整状态段;宽条(没降级)不弹。
    /// 自证会变红:删掉 `show()` 里 `d.clone().on_hover_text(..)` 与标题 `Label` 上的 `on_hover_text`。
    #[test]
    fn hovering_a_degraded_title_bar_shows_everything_in_full() {
        let run = |w: u32| -> Vec<egui::Shape> {
            let views = [TitleView {
                geom: geom_with_title_width(1, w),
                index: 3,
                project: Some("本地部署LLM"),
                project_icon: None,
                host: Some("Brain"),
                status: PaneStatus::Live,
                focused: true,
                appearance: None,
                cwd_leaf: Some("LocalLLMLab".to_string()),
                tmux: None,
                notice: None,
                drawer: false,
                stats: wide_stats(),
                ports: Some(("CDP:9222".into(), "h".into())),
                attention: false,
                win_menu: crate::win_link::WinMenu::Hidden,
                phone: crate::phone_link::PhoneMenu::Hidden,
            }];
            let ctx = egui::Context::default();
            ctx.style_mut(|s| s.interaction.tooltip_delay = 0.0);
            let t = crate::theme::MULLION_DARK;
            let pos = egui::pos2(60.0, 10.0);
            let mut shapes = Vec::new();
            for i in 0..4 {
                let input = egui::RawInput {
                    events: vec![egui::Event::PointerMoved(pos)],
                    time: Some(i as f64),
                    ..Default::default()
                };
                let out = ctx.run(input, |ctx| {
                    show(ctx, &t, &views);
                });
                shapes = out.shapes.into_iter().map(|cs| cs.shape).collect();
            }
            shapes
        };
        let tip = "3 · Brain · 本地部署LLM · LocalLLMLab\n内存 43% · 磁盘 95% · JP\nCDP:9222";
        let narrow = run(300);
        assert!(
            text_color_of(&narrow, tip).is_some(),
            "窄条悬停没弹出完整内容:{narrow:?}"
        );
        let wide = run(1500);
        assert!(text_color_of(&wide, tip).is_none(), "没降级不该弹");
    }

    /// v0.1.162 实机(DPI 1.5、窄条、Windows 与手机两个连接图标都在):状态段整段消失,「CPU、国家都没了」。
    /// 现在状态缩写优先留着,标题用缩短形态(`LLY · Mullion`)。
    /// (第 5 档本身的临界点由 `node_stats::tests::the_title_bar_degrades_in_the_agreed_order` 钉。)
    #[test]
    fn at_high_dpi_on_a_narrow_bar_the_short_stats_survive_and_the_title_shortens() {
        let views = [TitleView {
            geom: geom_with_title_width(1, 600),
            index: 2,
            project: Some("Mullion"),
            project_icon: None,
            host: Some("LLY"),
            status: PaneStatus::Live,
            focused: true,
            appearance: None,
            cwd_leaf: Some("Mullion".to_string()),
            tmux: None,
            notice: None,
            drawer: false,
            stats: wide_stats(),
            ports: None,
            attention: false,
            win_menu: crate::win_link::WinMenu::Start,
            phone: crate::phone_link::PhoneMenu::Idle,
        }];
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.5);
        let t = crate::theme::MULLION_DARK;
        let mut shapes = Vec::new();
        for _ in 0..2 {
            let out = ctx.run(Default::default(), |ctx| {
                show(ctx, &t, &views);
            });
            shapes = out.shapes.into_iter().map(|cs| cs.shape).collect();
        }
        assert!(
            text_color_of(&shapes, "M 43%").is_some(),
            "状态缩写不见了:{shapes:?}"
        );
        assert!(
            text_color_of(&shapes, "LLY · Mullion").is_some(),
            "标题没缩短"
        );
        assert!(
            text_color_of(&shapes, "2 · LLY").is_none(),
            "标题仍是完整形态"
        );
    }

    /// F298:点国家那格报 `refresh_node`,不串到 × / 换节点。
    ///
    /// F323:国家格悬停时文字提亮到 `fg_strong`,常态保持传入的状态色。
    /// 自证会变红:`country_text_color` 悬停时仍返回 `base`,或常态误返回 `fg_strong`。
    #[test]
    fn the_country_cell_brightens_on_hover() {
        let t = crate::theme::MULLION_DARK;
        let base = theme::c32(t.warn);
        assert_eq!(country_text_color(&t, base, false), base);
        assert_eq!(country_text_color(&t, base, true), theme::c32(t.fg_strong));
    }

    /// F382:国家格在等手动刷新时画转圈、不画国家字,并每 100ms 要一帧;
    /// 不转时零额外重绘(T3)。
    ///
    /// 自证会变红:删掉 `country_cell` 里的 `request_repaint_after`(第一段红);
    /// 改成无条件调用(第二段红);转圈时仍画字(「JP」那条红)。
    #[test]
    fn a_refreshing_country_spins_and_asks_for_frames_only_while_it_spins() {
        let run = |spinning: bool| {
            let views = [TitleView {
                geom: geom_with_title_width(1, 1200),
                index: 1,
                project: None,
                project_icon: None,
                host: Some("dev@build-01"),
                status: PaneStatus::Live,
                focused: true,
                appearance: None,
                cwd_leaf: None,
                tmux: None,
                notice: None,
                drawer: false,
                stats: crate::node_stats::with_spinner(wide_stats(), spinning),
                ports: None,
                attention: false,
                win_menu: crate::win_link::WinMenu::Hidden,
                phone: crate::phone_link::PhoneMenu::Hidden,
            }];
            let t = crate::theme::MULLION_DARK;
            let ctx = egui::Context::default();
            let mut last = None;
            for i in 0..3 {
                let input = egui::RawInput {
                    time: Some(i as f64),
                    ..Default::default()
                };
                last = Some(ctx.run(input, |ctx| {
                    show(ctx, &t, &views);
                }));
            }
            last.unwrap()
        };
        let draws_jp = |o: &egui::FullOutput| {
            o.shapes.iter().any(|c| match &c.shape {
                egui::epaint::Shape::Text(tx) => tx.galley.text() == "JP",
                _ => false,
            })
        };
        let spin = run(true);
        assert!(
            delay(&spin) <= std::time::Duration::from_millis(100),
            "转圈时没要帧,圈不会动"
        );
        assert!(!draws_jp(&spin), "转圈时还在画国家字");
        let idle = run(false);
        assert_eq!(delay(&idle), std::time::Duration::MAX, "不转时也在要帧(T3)");
        assert!(draws_jp(&idle));
    }

    /// 自证会变红:国家那格不 `Sense::click()`,或报成 `rehost`。
    #[test]
    fn clicking_the_country_asks_for_a_refresh_of_this_pane() {
        let views = [TitleView {
            geom: geom_with_title_width(1, 1200),
            index: 1,
            project: None,
            project_icon: None,
            host: Some("dev@build-01"),
            status: PaneStatus::Live,
            focused: true,
            appearance: None,
            cwd_leaf: None,
            tmux: None,
            notice: None,
            drawer: false,
            stats: wide_stats(),
            ports: None,
            attention: false,
            win_menu: crate::win_link::WinMenu::Hidden,
            phone: crate::phone_link::PhoneMenu::Hidden,
        }];
        let a = click_button_with(&views, country_id(PaneId(1)));
        assert_eq!(a.refresh_node, Some(PaneId(1)));
        assert_eq!(a.close, None);
        assert_eq!(a.rehost, None);
        assert_eq!(a.pick_project, None);
    }

    /// 标题条上的按钮**不许**用超出 Latin-1 的字符画。
    ///
    /// 原来的换节点按钮写的是 `⇆`(U+21C6),实机上是个 tofu 方框 □ —— egui 内嵌
    /// 的 Ubuntu-Light 没这个码位,`install_cjk_font` 回退到的微软雅黑也没有。
    /// 这类事**只有人眼能发现**:字形缺失时 `layout_no_wrap` 照样返回一个正常
    /// 尺寸的 galley,任何几何断言都是绿的。所以守护只能落在"用了什么字符"上。
    ///
    /// 阈值取 0x100(Latin-1 Supplement 及以下):`×` U+00D7 在这里面,任何拉丁
    /// 字体都有它;想画别的就走 `Mark` 的自绘分支,那条路零字体依赖。
    /// F21 允许用户换显示字体,换一次就可能再缺一次 —— 这也是不能靠"挑一个更
    /// 常见的箭头字符"了事的原因。
    ///
    /// 锚点拆开拼 **且** 先剥掉注释行:两层都要。拼是防扫到测试自己这行代码;
    /// 剥注释是防扫到任何一处**文档里写全的字面量** —— 本项目在源码级守护上
    /// 反复栽在这上面(注释里写全字面量是第五类恒绿模式的第二种形态),
    /// 这条测试第一版就因为文档里举了反例而假红。所以文档里也不写全 `⇆`
    /// 那个实参,只说码位。
    ///
    /// 自证会变红:把换节点按钮改回 `Mark::Glyph` 加 U+21C6 那个字符。
    #[test]
    fn title_bar_buttons_never_use_a_glyph_the_font_might_not_have() {
        let raw = include_str!("pane_title.rs");
        let src: String = raw
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        let needle = concat!("Mark::Gly", "ph(\"");
        let mut seen = 0;
        for tail in src.split(needle).skip(1) {
            let arg = &tail[..tail.find('"').expect("Mark::Glyph 的实参没有闭引号")];
            seen += 1;
            for ch in arg.chars() {
                assert!(
                    (ch as u32) < 0x100,
                    "标题条按钮用了 {ch:?}(U+{:04X})—— 超出 Latin-1,\
                     实机上很可能画成 tofu 方框。改走 Mark 的自绘分支",
                    ch as u32
                );
            }
        }
        assert!(
            seen > 0,
            "一个 Mark::Glyph 都没扫到 —— 锚点失效,这条测试恒绿了"
        );
    }

    /// 反面:两个按钮挨着,串了的话用户想换节点却把 pane 关掉了 —— 一次
    /// 不可撤销的误操作。
    ///
    /// 自证会变红:把 `show` 里两个按钮的赋值对调。
    #[test]
    fn clicking_close_still_closes_and_does_not_ask_to_rehost() {
        let a = click_button(close_id(PaneId(1)));
        assert_eq!(a.close, Some(PaneId(1)));
        assert_eq!(a.rehost, None, "点 × 不该弹换节点");
    }

    /// F83 标题条开关关闭(`title_px.h == 0`)时,这个 pane 不该画出任何 `Area`——
    /// 删掉 `show()` 里 `if tp.h == 0 { continue }` 这段此前仍然全绿,是测试盲区。
    #[test]
    fn title_bar_off_draws_no_area() {
        use crate::shell::workspace::PxRect;
        let ctx = egui::Context::default();
        let geom = PaneGeom {
            id: PaneId(3),
            px: PxRect {
                x: 0,
                y: 0,
                w: 800,
                h: 600,
            },
            title_px: PxRect {
                x: 0,
                y: 0,
                w: 800,
                h: 0,
            },
            term_px: PxRect {
                x: 0,
                y: 0,
                w: 800,
                h: 600,
            },
            grid: (80, 30),
        };
        let views = [TitleView {
            geom,
            index: 1,
            project: None,
            project_icon: None,
            host: Some("h"),
            status: PaneStatus::Live,
            focused: true,
            appearance: None,
            cwd_leaf: None,
            tmux: None,
            notice: None,
            drawer: false,
            stats: Vec::new(),
            ports: None,
            attention: false,
            win_menu: crate::win_link::WinMenu::Hidden,
            phone: crate::phone_link::PhoneMenu::Hidden,
        }];
        let _ = ctx.run(Default::default(), |ctx| {
            show(ctx, &crate::theme::MULLION_DARK, &views);
        });
        assert!(
            ctx.memory(|m| m.area_rect(area_id(PaneId(3)))).is_none(),
            "title_px.h == 0(标题条关闭)时不该为这个 pane 画 Area"
        );
    }

    fn count_shapes(shapes: &[egui::epaint::ClippedShape]) -> usize {
        fn walk(s: &egui::Shape) -> usize {
            match s {
                egui::Shape::Vec(v) => v.iter().map(walk).sum(),
                egui::Shape::Noop => 0,
                _ => 1,
            }
        }
        shapes.iter().map(|cs| walk(&cs.shape)).sum()
    }

    fn appearance_with(targets: Vec<mullion_store::ColorTarget>) -> crate::ui::badge::Appearance {
        crate::ui::badge::Appearance {
            icon: None,
            color: Some(mullion_store::ColorSpec {
                hex: "#e06767".into(),
                apply_to: targets,
            }),
        }
    }

    fn run_title(appearance: Option<&crate::ui::badge::Appearance>) -> usize {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let views = [TitleView {
            geom: geom_800x600_title32(1, 1.0),
            index: 1,
            project: None,
            project_icon: None,
            host: Some("dev@build-01"),
            status: PaneStatus::Live,
            focused: true,
            appearance,
            cwd_leaf: None,
            tmux: None,
            notice: None,
            drawer: false,
            stats: Vec::new(),
            ports: None,
            attention: false,
            win_menu: crate::win_link::WinMenu::Hidden,
            phone: crate::phone_link::PhoneMenu::Hidden,
        }];
        // 跑两帧:`Area` 默认 `fade_in`,第一帧 opacity 是 0,画的图形会被
        // painter 记成 `Shape::Noop`(egui-0.30 `painter.rs::Painter::add`),
        // 数不出来。跟 `ui/mod.rs::rendered_text` 同一个理由、同一个套路。
        let _ = ctx.run(Default::default(), |ctx| {
            show(ctx, &crate::theme::MULLION_DARK, &views);
        });
        let out = ctx.run(Default::default(), |ctx| {
            show(ctx, &crate::theme::MULLION_DARK, &views);
        });
        count_shapes(&out.shapes)
    }

    /// F62:勾了「pane 标题条」的会话,标题条左边缘要多一条竖条。
    #[test]
    fn pane_title_paints_an_edge_bar_when_apply_to_includes_pane_title() {
        use mullion_store::ColorTarget;
        let none = run_title(None);
        let with = run_title(Some(&appearance_with(vec![ColorTarget::PaneTitle])));
        assert!(
            with > none,
            "勾了「pane 标题条」的会话应该多画一条竖条(无 {none} 个图形,有 {with} 个)"
        );
    }

    /// 没勾就不画。
    #[test]
    fn pane_title_paints_nothing_when_apply_to_excludes_pane_title() {
        use mullion_store::ColorTarget;
        let none = run_title(None);
        let other = run_title(Some(&appearance_with(vec![ColorTarget::ListItem])));
        assert_eq!(other, none, "只勾了会话列表的会话不该在 pane 标题条上画");
    }

    /// 造一张真能解出来的 .ico(走的是生产代码那条归一化路径)。
    fn real_ico() -> String {
        let px: Vec<u8> = std::iter::repeat_n([7u8, 8, 9, 255], 32 * 32)
            .flatten()
            .collect();
        let img = ico::IconImage::from_rgba_data(32, 32, px);
        let mut dir = ico::IconDir::new(ico::ResourceType::Icon);
        dir.add_entry(ico::IconDirEntry::encode_as_png(&img).unwrap());
        let mut raw = Vec::new();
        dir.write(&mut raw).unwrap();
        crate::ui::ico::import(&raw).unwrap()
    }

    /// **本任务最关键的回归**:加了竖条和图标之后,`Area` 的几何承诺不能变。
    ///
    /// 本文件顶部注释警告过两个越界坑(`Frame` 的 `min_rect + margin` 撑破
    /// `Area`、`set_min_size` 只设下限)。竖条用 painter 直接画在已经
    /// `allocate_rect(full, ..)` 的矩形里、不新增任何 widget,就是为了绕开
    /// 它们 —— 这条测试钉死这个前提在有外观的情况下依然成立。
    #[test]
    fn area_rect_stays_exact_even_with_appearance_bar_and_icon() {
        use crate::shell::workspace::title_bar_px;
        use mullion_store::{ColorTarget, IconKind, IconSpec};
        let a = crate::ui::badge::Appearance {
            // 必须用**真能画出来**的图标。用 `IconKind::Builtin`/`Emoji` 的话
            // `paint_icon` 直接走降级不画(内置形状 v0.1.24 已撤、emoji
            // v0.1.26 已撤),这条「加了图标几何也不变」的断言就变成了空跑。
            icon: Some(IconSpec {
                kind: IconKind::Ico,
                value: real_ico(),
                bg: None,
            }),
            color: Some(mullion_store::ColorSpec {
                hex: "#e06767".into(),
                apply_to: vec![ColorTarget::PaneTitle],
            }),
        };
        for ppp in [1.0f32, 1.25, 1.5] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(ppp);
            let views = [TitleView {
                geom: geom_800x600_title32(1, ppp),
                index: 1,
                project: None,
                project_icon: None,
                host: Some("dev@build-01"),
                status: PaneStatus::Live,
                focused: true,
                appearance: Some(&a),
                cwd_leaf: None,
                tmux: None,
                notice: None,
                drawer: false,
                stats: Vec::new(),
                ports: None,
                attention: false,
                win_menu: crate::win_link::WinMenu::Hidden,
                phone: crate::phone_link::PhoneMenu::Hidden,
            }];
            let _ = ctx.run(Default::default(), |ctx| {
                show(ctx, &crate::theme::MULLION_DARK, &views);
            });
            let rect = ctx
                .memory(|m| m.area_rect(area_id(PaneId(1))))
                .unwrap_or_else(|| panic!("ppp={ppp}: 标题条没画出任何 Area"));
            assert!(
                (rect.width() - 800.0 / ppp).abs() < 0.5,
                "ppp={ppp}: 加了外观后 Area 宽 {} 撑出了 title_px",
                rect.width()
            );
            assert!(
                (rect.height() - title_bar_px(ppp) as f32 / ppp).abs() < 0.5,
                "ppp={ppp}: 加了外观后 Area 高 {} 撑出了 title_px",
                rect.height()
            );
        }
    }

    /// F61/F62 复核挖出的真缺口,与 `list.rs` 的
    /// `icon_backdrop_uses_the_list_item_target_not_pane_title` 互为镜像:
    /// 标题条画图标底色时必须钉死用的是 `ColorTarget::PaneTitle`,不是随手
    /// 传了别的落点。`area_rect_stays_exact_even_with_appearance_bar_and_icon`
    /// 虽然同时设了 icon 和 color,但只查 `Area` 几何,查不出底色到底有没有
    /// 垫、垫没垫对颜色——复核之前这条调用完全没有安全网。
    ///
    /// 用「填色 + 方形」而不是数图形总数区分图标底色和边缘竖条:两者用的是
    /// 同一次 `should_paint` 系调用结果,颜色一样,但边缘竖条是 `EDGE_BAR_W`
    /// 宽、标题条高的细长条,图标底色是 14x14 的正方形。
    ///
    /// 自证会变红:把画图标那次 `should_paint` 调用的 `ColorTarget::PaneTitle`
    /// 改成 `ColorTarget::ListItem`(边缘竖条那次不动)。
    #[test]
    fn icon_backdrop_uses_the_pane_title_target_not_list_item() {
        use mullion_store::{ColorTarget, IconKind, IconSpec};
        let color = egui::Color32::from_rgb(0x1e, 0x88, 0xe5);

        fn appearance_with_icon(targets: Vec<ColorTarget>) -> crate::ui::badge::Appearance {
            crate::ui::badge::Appearance {
                icon: Some(IconSpec {
                    kind: IconKind::Ico,
                    value: real_ico(),
                    bg: None,
                }),
                color: Some(mullion_store::ColorSpec {
                    hex: "#1e88e5".into(),
                    apply_to: targets,
                }),
            }
        }

        fn run_title_shapes(appearance: Option<&crate::ui::badge::Appearance>) -> egui::FullOutput {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(1.0);
            let views = [TitleView {
                geom: geom_800x600_title32(1, 1.0),
                index: 1,
                project: None,
                project_icon: None,
                host: Some("dev@build-01"),
                status: PaneStatus::Live,
                focused: true,
                appearance,
                cwd_leaf: None,
                tmux: None,
                notice: None,
                drawer: false,
                stats: Vec::new(),
                ports: None,
                attention: false,
                win_menu: crate::win_link::WinMenu::Hidden,
                phone: crate::phone_link::PhoneMenu::Hidden,
            }];
            // 显式推进时间,而不是像 `run_title` 那样跑两帧靠墙钟走时间:
            // 这条测试要比较**颜色**,`fade_in` 半路上的不透明度会把 RGB
            // 也跟着缩放(premultiplied),两帧之间墙钟走了多久是不确定的,
            // 缩放比例就对不上、颜色比不出来。显式把第二帧的时间戳推到远
            // 超过 `animation_time`(默认 1/12s)之后,拿到的就是稳定的
            // 满不透明度颜色。
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(0.0),
                    ..Default::default()
                },
                |ctx| {
                    show(ctx, &crate::theme::MULLION_DARK, &views);
                },
            );
            ctx.run(
                egui::RawInput {
                    time: Some(1.0),
                    ..Default::default()
                },
                |ctx| {
                    show(ctx, &crate::theme::MULLION_DARK, &views);
                },
            )
        }

        fn square_fill_count(shapes: &[egui::epaint::ClippedShape], color: egui::Color32) -> usize {
            fn walk(s: &egui::Shape, color: egui::Color32) -> usize {
                match s {
                    egui::Shape::Vec(v) => v.iter().map(|s| walk(s, color)).sum(),
                    egui::Shape::Rect(r)
                        if r.fill == color && (r.rect.width() - r.rect.height()).abs() < 0.5 =>
                    {
                        1
                    }
                    _ => 0,
                }
            }
            shapes.iter().map(|cs| walk(&cs.shape, color)).sum()
        }

        let list_item_only = appearance_with_icon(vec![ColorTarget::ListItem]);
        let baseline = square_fill_count(&run_title_shapes(Some(&list_item_only)).shapes, color);
        assert_eq!(
            baseline, 0,
            "只勾了「会话列表」的会话,不该在标题条的图标下垫这个颜色的方块"
        );

        let pane_title_only = appearance_with_icon(vec![ColorTarget::PaneTitle]);
        let with_bg = square_fill_count(&run_title_shapes(Some(&pane_title_only)).shapes, color);
        assert_eq!(
            with_bg, 1,
            "勾了「pane 标题条」的会话,图标下应该恰好垫一块这个颜色的方块"
        );
    }

    /// ⑤:图标必须**整个**画在标题条内容区里,任何 DPI 下都不许被裁。
    ///
    /// `paint_icon` 走 `painter.image`,在形状列表里是唯一的 `Shape::Mesh`
    /// (文字是 `Shape::Text`,底色/竖条是 `Shape::Rect`)—— 拿它的
    /// `visual_bounding_rect()` 跟 `inner`(= `full.shrink2(8, 4)`)比。
    ///
    /// 曾经的 bug:标题条高度是 32 **物理**像素常量,而边距/图标是逻辑点,
    /// 150% 缩放下内高只有 13.33 点,装不下 14 点的图标,底部被
    /// `set_clip_rect(inner)` 裁掉。
    ///
    /// 自证会变红:把 Task 3a 的 `title_bar_px` 改回 `|_| 32`(高 DPI 下标题条
    /// 只剩 21.33 点,内高 13.33 点,装不下图标)。
    ///
    /// **这条测试验的是 3a,验不到 `icon_side` 本身** —— `icon_side` 里那个
    /// `- 2.0` 已经保证结果恒小于内高,与 clamp 的两个边界无关;而 3a 修好之后
    /// `inner.height()` 在任何 ppp 下都恒为 24 点,压根走不到边界。`icon_side`
    /// 的边界行为由 `icon_side_stays_inside_the_content_box_until_the_bar_is_squashed`
    /// 单独钉。
    #[test]
    fn the_icon_fits_inside_the_title_bar_at_every_scale() {
        for ppp in [1.0_f32, 1.25, 1.5, 2.0] {
            let ap = crate::ui::badge::Appearance {
                icon: Some(mullion_store::IconSpec {
                    kind: mullion_store::IconKind::Ico,
                    value: real_ico(),
                    bg: None,
                }),
                ..Default::default()
            };
            let id = PaneId(7);
            let views = [TitleView {
                geom: geom_800x600_title32(id.0, ppp),
                index: 1,
                project: None,
                project_icon: None,
                host: Some("h"),
                status: PaneStatus::Live,
                focused: false,
                appearance: Some(&ap),
                cwd_leaf: None,
                tmux: None,
                notice: None,
                drawer: false,
                stats: Vec::new(),
                ports: None,
                attention: false,
                win_menu: crate::win_link::WinMenu::Hidden,
                phone: crate::phone_link::PhoneMenu::Hidden,
            }];

            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(ppp);
            let t = crate::theme::MULLION_DARK;
            let mut shapes = Vec::new();
            for _ in 0..2 {
                let out = ctx.run(Default::default(), |ctx| {
                    show(ctx, &t, &views);
                });
                shapes = out.shapes;
            }

            let full = {
                let tp = views[0].geom.title_px;
                egui::Rect::from_min_size(
                    egui::pos2(tp.x as f32 / ppp, tp.y as f32 / ppp),
                    egui::vec2(tp.w as f32 / ppp, tp.h as f32 / ppp),
                )
            };
            let inner = full.shrink2(egui::vec2(8.0, 4.0));

            let mut seen = 0;
            for cs in &shapes {
                collect_meshes(&cs.shape, &mut |r: egui::Rect| {
                    seen += 1;
                    assert!(
                        inner.contains_rect(r),
                        "ppp={ppp}: 图标 {r:?} 没装进内容区 {inner:?}(内高 {:.2} 点)",
                        inner.height()
                    );
                });
            }
            assert_eq!(seen, 1, "ppp={ppp}: 该恰好画出一个图标 mesh,实际 {seen} 个");
        }
    }

    /// 装不下时给**省略号**,不是硬裁在半个字上。
    ///
    /// 合成一整串之后这条才有分量:以前主机名和右区各自分开、各自短,现在
    /// `序号 · 节点 · 目录 · tmux` 一条串起来,长度是四段之和,窄 pane 上
    /// 「装不下」从边角情况变成了常态。
    ///
    /// **不是在验「不换行」** —— 这个 `Layout` 下 `wrap_mode` 本来就是
    /// `Extend`,删掉 `.truncate()` 也不会换行(已实测,`show()` 里那段注释
    /// 也是这么写的)。删掉它真正的后果是文字被 `set_clip_rect(inner)` 硬裁
    /// 在半个字形上、没有任何「后面还有」的提示。
    ///
    /// 另外那条 `a_long_cwd_and_tmux_name_do_not_push_the_area_past_title_px`
    /// 验不到这个:它钉的是 `show()` 末尾 `allocate_rect(full, ..)`,`Area`
    /// 的尺寸跟 `content` 里截不截断完全解耦(它自己的文档也这么写)。
    ///
    /// 自证会变红:删掉 `show()` 里 `Label` 上的 `.truncate()`。
    #[test]
    fn a_title_too_long_for_the_bar_gets_an_ellipsis_not_a_hard_cut() {
        let id = PaneId(11);
        let views = [TitleView {
            geom: geom_800x600_title32(id.0, 1.0),
            index: 1,
            project: None,
            project_icon: None,
            // 连缩短形态(去掉序号与目录名,只剩 主机 · tmux)也装不下,才轮到省略号。
            host: Some(
                "dev@a-very-long-hostname-that-eats-the-whole-row-by-itself-and-then-keeps-going-for-quite-a-while-longer-than-any-bar-could-hold-at-all",
            ),
            status: PaneStatus::Live,
            focused: true,
            appearance: None,
            cwd_leaf: Some("a-directory-name-that-is-also-absurdly-long".to_string()),
            tmux: Some("a-tmux-session-name-that-is-long-too"),
            notice: None,
            drawer: false,
            stats: Vec::new(),
            ports: None,
            attention: false,
            win_menu: crate::win_link::WinMenu::Hidden,
            phone: crate::phone_link::PhoneMenu::Hidden,
        }];

        let ctx = egui::Context::default();
        let t = crate::theme::MULLION_DARK;
        let mut shapes = Vec::new();
        for _ in 0..2 {
            let out = ctx.run(Default::default(), |ctx| {
                show(ctx, &t, &views);
            });
            shapes = out.shapes;
        }

        let mut texts = Vec::new();
        for cs in &shapes {
            collect_galleys(&cs.shape, &mut |t: &str, elided| {
                texts.push((t.to_string(), elided));
            });
        }
        let title = texts
            .iter()
            .find(|(t, _)| t.contains("dev@"))
            .expect("标题文字一个 shape 都没画出来,测试失去意义");
        assert!(
            title.1,
            "标题装不下却没打省略号 —— 会被内容区硬裁在半个字上:{:?}",
            title.0
        );
    }

    /// 递归找 `Shape::Text`,给出每个 galley 的原文与「是否被省略」。
    fn collect_galleys(s: &egui::Shape, f: &mut impl FnMut(&str, bool)) {
        match s {
            egui::Shape::Text(t) => f(t.galley.text(), t.galley.elided),
            egui::Shape::Vec(v) => {
                for x in v {
                    collect_galleys(x, f);
                }
            }
            _ => {}
        }
    }

    /// 递归找 `Shape::Mesh`(`Vec` / `Callback` 之外的容器只有 `Vec`)。
    fn collect_meshes(s: &egui::Shape, f: &mut impl FnMut(egui::Rect)) {
        match s {
            egui::Shape::Mesh(_) => f(s.visual_bounding_rect()),
            egui::Shape::Vec(v) => {
                for x in v {
                    collect_meshes(x, f);
                }
            }
            _ => {}
        }
    }

    /// ⑤:`icon_side` 的三条契约。
    ///
    /// 上面那条 DPI 测试验不到这里(见它的注释),所以边界单独钉:
    /// - **正常标题条**(内高 24 点)下图标恒装得进内容区,且留着呼吸空间;
    /// - **上界 16**:再大就压过主机名 —— 这是观感约束,不是安全约束;
    /// - **下界 10**:极小 pane 上 `layout_geometry` 用
    ///   `title_bar_px(ppp).min(px.h)` 把标题条压扁,那时**故意**不再跟着缩,
    ///   宁可糊得整齐也不要缩成一坨。所以内高小于 12 点时图标确实会被
    ///   `set_clip_rect` 裁 —— 这是有意为之的取舍,不是 bug,钉在这里免得
    ///   将来有人当 bug「修」掉。
    ///
    /// 自证会变红:把 clamp 上限改成 `f32::MAX`(24.0/100.0 两条红);把下限
    /// 改成 0.0(6.0/0.0 两条红);把 `- 2.0` 去掉(14.0 那条红 —— **24.0 那条
    /// 抓不到这处删改**:24-2=22 与 24 都会被上界 16 吃掉,结果一样;14.0 落在
    /// 两个边界都够不着的区间,`icon_side(14.0)` 才会因为少了这 2 点从
    /// 12.0 变成 14.0)。
    #[test]
    fn icon_side_stays_inside_the_content_box_until_the_bar_is_squashed() {
        // 正常标题条:32 点高、上下各 4 点边距 → 内高 24 点,超出上界。
        assert!(icon_side(24.0) < 24.0, "正常内高下图标该装得进去");
        assert_eq!(icon_side(24.0), 16.0, "正常内高下取上界 16");
        // 两个边界都够不着的中间地带:直接体现 `- 2.0` 这个呼吸空间。
        assert_eq!(icon_side(14.0), 12.0, "两个边界都够不着时应是内高减 2");
        // 上界:标题条再高图标也不跟着长。
        assert_eq!(icon_side(100.0), 16.0);
        // 下界:压扁到这个程度就不再缩了,图标反而比内高大 —— 有意为之。
        assert_eq!(icon_side(6.0), 10.0);
        assert_eq!(icon_side(0.0), 10.0);
    }

    /// ④:焦点分屏的标题条要叠一层半透明 accent。
    ///
    /// 判据取「有一个覆盖整条标题条、且 alpha < 255 的填充」——
    /// 不能只数形状个数(加一个别的装饰就跟着变绿),也不能比精确颜色
    /// (`gamma_multiply` 的结果依赖 egui 内部的 gamma 曲线,钉死就成了
    /// 测 egui 而不是测我们)。
    ///
    /// 自证会变红:把 `if v.focused` 那段 `rect_filled` 删掉;或把
    /// `FOCUS_TINT` 改成 1.0(alpha 变 255,不再是「薄」的一层)。
    #[test]
    fn the_focused_panes_title_bar_is_tinted_with_translucent_accent() {
        let id = PaneId(3);
        let g = geom_800x600_title32(id.0, 1.0);
        let full = egui::Rect::from_min_size(
            egui::pos2(g.title_px.x as f32, g.title_px.y as f32),
            egui::vec2(g.title_px.w as f32, g.title_px.h as f32),
        );

        let tinted = |focused: bool| {
            let views = [TitleView {
                geom: g,
                index: 1,
                project: None,
                project_icon: None,
                host: Some("h"),
                status: PaneStatus::Live,
                focused,
                appearance: None,
                cwd_leaf: None,
                tmux: None,
                notice: None,
                drawer: false,
                stats: Vec::new(),
                ports: None,
                attention: false,
                win_menu: crate::win_link::WinMenu::Hidden,
                phone: crate::phone_link::PhoneMenu::Hidden,
            }];
            let ctx = egui::Context::default();
            let t = crate::theme::MULLION_DARK;
            // **必须显式把时间推过 `Area` 的 fade_in**(同 `click_button` /
            // `icon_backdrop_uses_the_pane_title_target_not_list_item` 的坑):
            // 淡入没走完时,连不透明的 `panel_bg` 底色本身都会被 opacity 缩成
            // 半透明,被误判成第二层「半透明覆盖」,现象是「有 accent 那层,
            // 但计数多了一个」。
            let mut shapes = Vec::new();
            for t_sec in [0.0, 1.0] {
                shapes = ctx
                    .run(
                        egui::RawInput {
                            time: Some(t_sec),
                            ..Default::default()
                        },
                        |ctx| {
                            show(ctx, &t, &views);
                        },
                    )
                    .shapes;
            }
            let mut hits = 0;
            for cs in &shapes {
                count_translucent_covers(&cs.shape, full, &mut hits);
            }
            hits
        };

        assert_eq!(tinted(true), 1, "焦点标题条上该有一层半透明 accent");
        assert_eq!(tinted(false), 0, "非焦点标题条不该有任何半透明覆盖");
    }

    fn count_translucent_covers(s: &egui::Shape, full: egui::Rect, hits: &mut usize) {
        match s {
            egui::Shape::Rect(r) => {
                let a = r.fill.a();
                if a > 0 && a < 255 && r.rect.contains_rect(full.shrink(0.5)) {
                    *hits += 1;
                }
            }
            egui::Shape::Vec(v) => {
                for x in v {
                    count_translucent_covers(x, full, hits);
                }
            }
            _ => {}
        }
    }

    /// ⑥:目录名取最后一级。
    #[test]
    fn dir_leaf_takes_the_last_component() {
        assert_eq!(dir_leaf(b"/home/dev/Mullion").as_deref(), Some("Mullion"));
        assert_eq!(dir_leaf(b"/home/dev/Mullion/").as_deref(), Some("Mullion"));
        assert_eq!(
            dir_leaf(b"/").as_deref(),
            Some("/"),
            "根目录自己就是最后一级"
        );
        assert_eq!(dir_leaf(b"~").as_deref(), Some("~"));
        assert_eq!(dir_leaf(b"~/Mullion").as_deref(), Some("Mullion"));
        assert_eq!(dir_leaf(b""), None, "空路径没有最后一级,别显示一个空标签");
    }

    /// 连续尾斜杠曾经会让整段目录名消失(`strip_suffix` 只剥一层,`/tmp//`
    /// 剥一次还剩 `/tmp/`,`leaf` 算出来是空串,直接 `return None`)。
    /// 这类值可能从 `mullion-term::parse_title`(按空白切 token,不做路径
    /// 规范化)流进来,不能假设远端只给单斜杠结尾。
    ///
    /// 自证会变红:把 `dir_leaf` 里剥全部尾斜杠的 `while` 循环换回单次
    /// `cwd.strip_suffix(b"/").unwrap_or(cwd)`。
    #[test]
    fn dir_leaf_strips_all_trailing_slashes_not_just_one() {
        assert_eq!(dir_leaf(b"/tmp//").as_deref(), Some("tmp"));
    }

    /// 全是斜杠、没有可显示的末级——**有意保留**的现状:剥完尾斜杠只剩空串,
    /// 走到「空路径没有最后一级」同一条分支,给 `None` 而不是伪造一个标签。
    #[test]
    fn dir_leaf_of_all_slashes_is_none() {
        assert_eq!(
            dir_leaf(b"//"),
            None,
            "剥完尾斜杠只剩空串,没有可显示的末级,有意给 None"
        );
    }

    /// 非 UTF-8 的远端路径不能让标题条整段消失 —— 显示层宁可出一个 `�`
    /// 也要把目录名摆出来(用户至少知道自己在哪个目录)。
    ///
    /// 自证会变红:把 `dir_leaf` 里的 `to_string_lossy` 换成
    /// `std::str::from_utf8(..).ok()?`。
    #[test]
    fn a_non_utf8_dir_name_is_shown_lossily_rather_than_dropped() {
        let leaf = dir_leaf(b"/tmp/\xff\xfe").expect("非 UTF-8 也要给出个东西来");
        assert!(!leaf.is_empty());
    }

    /// **右区不许把 `Area` 撑出 `title_px`**(本文件顶部越界坑第 1 条):
    /// 撑出去就会横向侵入右边邻居、纵向盖住终端第一行,吃掉本该属于终端的
    /// 指针事件(T8 变体)。长目录名 + 长 tmux 名 + 高 DPI 一起上。
    ///
    /// **这条测试实际守住的是 `show()` 末尾 `ui.allocate_rect(full, ..)` 这条
    /// 既有防线本身**(不是本任务新写的右区代码):`content` 是个独立
    /// `UiBuilder` 建的 `new_child`,不参与父 `ui` 的尺寸折算;`show()` 最后
    /// 显式 `allocate_rect(full, ..)` 把 `Area` 的占用尺寸硬钉成 `full`,跟
    /// `content` 里长什么样完全解耦。**因此把右区换成任何实现(哪怕是不截断
    /// 的 `Label::new(s)`,已实测)都验不出来**——那条防线挡在更外层,右区
    /// 自己怎么写都到不了能撑爆 `Area` 的位置。
    ///
    /// 自证会变红(冲着真正被这条测试钉住的机制去):把 `show()` 末尾的
    /// `ui.allocate_rect(full, egui::Sense::hover())` 换成
    /// `ui.allocate_rect(full.shrink(50.0), egui::Sense::hover())`。已实测:
    /// `ppp=1: Area 是 [750.0 0.0],该是 800×32`。
    #[test]
    fn a_long_cwd_and_tmux_name_do_not_push_the_area_past_title_px() {
        for ppp in [1.0_f32, 1.5, 2.0] {
            let id = PaneId(9);
            let g = geom_800x600_title32(id.0, ppp);
            let views = [TitleView {
                geom: g,
                index: 1,
                project: None,
                project_icon: None,
                host: Some("dev@a-very-long-hostname-that-eats-the-row"),
                status: PaneStatus::Live,
                focused: true,
                appearance: None,
                cwd_leaf: Some("a-directory-name-that-is-also-absurdly-long".to_string()),
                tmux: Some("a-tmux-session-name-that-is-long-too"),
                notice: None,
                drawer: false,
                stats: Vec::new(),
                ports: None,
                attention: false,
                win_menu: crate::win_link::WinMenu::Hidden,
                phone: crate::phone_link::PhoneMenu::Hidden,
            }];

            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(ppp);
            let t = crate::theme::MULLION_DARK;
            for _ in 0..2 {
                let _ = ctx.run(Default::default(), |ctx| {
                    show(ctx, &t, &views);
                });
            }
            let rect = ctx
                .memory(|m| m.area_rect(area_id(id)))
                .expect("标题条的 Area 该存在");
            let want_w = g.title_px.w as f32 / ppp;
            let want_h = g.title_px.h as f32 / ppp;
            assert!(
                (rect.width() - want_w).abs() < 0.5 && (rect.height() - want_h).abs() < 0.5,
                "ppp={ppp}: Area 是 {:?},该是 {want_w}×{want_h}",
                rect.size()
            );
        }
    }

    /// F238:pane 属于某个项目时,标题条画的是**项目**的图标,不是会话的。
    ///
    /// 理由与 `title_text` 里「项目名顶掉 tmux 名」逐字相同:用户此刻的
    /// 心智单位是项目,一台机器上开着三个项目时三块 pane 图标全一样,
    /// 那个图标就不承担任何区分职责了。
    ///
    /// 自证会变红:把 `icon_of` 里 `project_icon` 那一支去掉。
    #[test]
    fn a_pane_that_belongs_to_a_project_shows_the_project_icon() {
        let sess = title_test_ico("SESSION");
        let proj = title_test_ico("PROJECT");
        let a = crate::ui::badge::Appearance {
            icon: Some(sess.clone()),
            color: None,
        };
        assert_eq!(
            icon_of(Some(&a), Some(&proj)).map(|i| i.value.as_str()),
            Some("PROJECT"),
            "属于项目时该用项目图标"
        );
        assert_eq!(
            icon_of(Some(&a), None).map(|i| i.value.as_str()),
            Some("SESSION"),
            "不属于任何项目时仍用会话图标"
        );
        assert!(icon_of(None, None).is_none());
    }

    fn title_test_ico(v: &str) -> mullion_store::IconSpec {
        mullion_store::IconSpec {
            kind: mullion_store::IconKind::Ico,
            value: v.into(),
            bg: None,
        }
    }

    // ---------------- F324:拖标题条换位 ----------------

    /// 一块从 `x` 起、宽 `w` 物理像素、高 600 的 pane(ppp 恒按 1.0 算标题条高)。
    fn geom_at(id: u32, x: u32, w: u32) -> PaneGeom {
        use crate::shell::workspace::{title_bar_px, PxRect};
        let th = title_bar_px(1.0);
        PaneGeom {
            id: PaneId(id),
            px: PxRect { x, y: 0, w, h: 600 },
            title_px: PxRect { x, y: 0, w, h: th },
            term_px: PxRect {
                x,
                y: th,
                w,
                h: 600 - th,
            },
            grid: (40, 28),
        }
    }

    fn plain_view(geom: PaneGeom, index: usize, drawer: bool) -> TitleView<'static> {
        TitleView {
            geom,
            index,
            project: None,
            project_icon: None,
            host: Some("dev@build-01"),
            status: PaneStatus::Live,
            focused: index == 1,
            appearance: None,
            cwd_leaf: None,
            tmux: None,
            notice: None,
            drawer,
            stats: Vec::new(),
            ports: None,
            attention: false,
            win_menu: crate::win_link::WinMenu::Hidden,
            phone: crate::phone_link::PhoneMenu::Hidden,
        }
    }

    /// A(0..400)、B(400..800) 两块普通 pane,C(800..1200)是抽屉。
    fn three_views() -> [TitleView<'static>; 3] {
        [
            plain_view(geom_at(1, 0, 400), 1, false),
            plain_view(geom_at(2, 400, 400), 2, false),
            plain_view(geom_at(3, 800, 400), 3, true),
        ]
    }

    /// 自证会变红:`drop_target` 不按 `geom.px` 判(比如只判标题条,终端区那点
    /// 落空),或忘了除 `ppp`(第二段 ppp=2 时 (300,150) 物理上在 A 里)。
    #[test]
    fn a_drop_on_another_plain_pane_targets_it() {
        let v = three_views();
        assert_eq!(
            drop_target(&v, 1.0, egui::pos2(600.0, 300.0), PaneId(1)),
            Some(PaneId(2))
        );
        // ppp=2:B 的点坐标是 x∈[200,400)。
        assert_eq!(
            drop_target(&v, 2.0, egui::pos2(300.0, 150.0), PaneId(1)),
            Some(PaneId(2))
        );
    }

    /// 自证会变红:`drop_target` 不排除 `from` 自己。
    #[test]
    fn a_drop_on_the_pane_being_dragged_targets_nothing() {
        let v = three_views();
        assert_eq!(
            drop_target(&v, 1.0, egui::pos2(200.0, 300.0), PaneId(1)),
            None
        );
    }

    /// 自证会变红:`drop_target` 不排除抽屉。
    #[test]
    fn a_drawer_is_never_a_drop_target() {
        let v = three_views();
        assert_eq!(
            drop_target(&v, 1.0, egui::pos2(1000.0, 300.0), PaneId(1)),
            None
        );
    }

    /// 自证会变红:`drop_target` 找不到时回落成「最近的那块」或任意一块。
    #[test]
    fn a_drop_outside_every_pane_targets_nothing() {
        let v = three_views();
        assert_eq!(
            drop_target(&v, 1.0, egui::pos2(2000.0, 300.0), PaneId(1)),
            None
        );
        assert_eq!(
            drop_target(&v, 1.0, egui::pos2(600.0, 900.0), PaneId(1)),
            None
        );
    }

    /// 自证会变红:`drag_end` 不把 (from, to) 原样交出,或顺序写反。
    #[test]
    fn releasing_over_another_pane_swaps_them() {
        assert_eq!(
            drag_end(PaneId(1), Some(PaneId(2)), false),
            DragEnd::Swap(PaneId(1), PaneId(2))
        );
    }

    /// 自证会变红:`drag_end` 先看落点后看 Esc(有落点时 Esc 被无视)。
    #[test]
    fn esc_cancels_even_with_a_valid_target() {
        assert_eq!(
            drag_end(PaneId(1), Some(PaneId(2)), true),
            DragEnd::Cancelled
        );
    }

    /// 自证会变红:`drag_end` 在 `None` 落点上不返回 Cancelled。
    #[test]
    fn releasing_with_no_target_cancels() {
        assert_eq!(drag_end(PaneId(1), None, false), DragEnd::Cancelled);
    }

    /// 自证会变红:`drag_end` 不判 `to == from`(纯函数要自己挡,不靠
    /// `drop_target` 先过滤 —— 两者解耦后谁都可能单独被调)。
    #[test]
    fn releasing_on_itself_cancels() {
        assert_eq!(
            drag_end(PaneId(1), Some(PaneId(1)), false),
            DragEnd::Cancelled
        );
    }

    /// 一次完整拖动跑下来留下的东西。
    struct DragRun {
        /// 指针停在落点上、尚未松手那一帧的输出。
        mid: egui::FullOutput,
        /// 那一帧之后 `wants_pointer_input()` —— app.rs 拿它判指针归谁(T5/T8)。
        mid_wants_pointer: bool,
        /// 拖动中按住不动(无输入事件)那一帧的输出。
        held: egui::FullOutput,
        /// 那一帧之后的 `wants_pointer_input()`。
        held_wants_pointer: bool,
        /// 静止那帧里本文件有没有要重绘(T3)。
        idle_ours: bool,
        /// 按住不动那帧里本文件有没有要重绘。
        held_ours: bool,
        /// 静止一帧(还没按下)的输出,量「不拖时零额外重绘」(T3)。
        idle: egui::FullOutput,
        /// 每一帧 `show` 的返回,最后一项是松手那帧。
        actions: Vec<TitleAction>,
    }

    /// 在 `press` 按下 → 移动过拖动阈值 → 停到 `over` →(可选按 Esc)→ 松手。
    ///
    /// 时间显式推进:默认 `time: None` 会让 `Area` 淡入没走完、点下去没反应
    /// (同 `click_button_with` 的坑)。
    fn drag_run(
        views: &[TitleView<'_>],
        press: egui::Pos2,
        over: egui::Pos2,
        esc: bool,
    ) -> DragRun {
        drag_run_by(views, press, over, esc, egui::PointerButton::Primary)
    }

    /// 同 `drag_run`,按哪个键由调用方给(R2:只认左键)。
    fn drag_run_by(
        views: &[TitleView<'_>],
        press: egui::Pos2,
        over: egui::Pos2,
        esc: bool,
        button: egui::PointerButton,
    ) -> DragRun {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let mut actions = Vec::new();
        let frame = |t: f64, events: Vec<egui::Event>, actions: &mut Vec<TitleAction>| {
            ctx.run(
                egui::RawInput {
                    time: Some(t),
                    events,
                    ..Default::default()
                },
                |ctx| actions.push(show(ctx, &crate::theme::MULLION_DARK, views)),
            )
        };
        let m = egui::Modifiers::default();
        let btn = |pos, pressed| egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: m,
        };
        let _ = frame(0.0, vec![], &mut actions);
        let _ = frame(1.0, vec![], &mut actions);
        let _ = frame(1.5, vec![egui::Event::PointerMoved(press)], &mut actions);
        // 悬停后再静置几帧:有输入事件的那帧 egui 自己会要一次重绘,不算数。
        let mut idle = frame(1.6, vec![], &mut actions);
        for t in [1.7, 1.8, 1.9] {
            idle = frame(t, vec![], &mut actions);
        }
        let _ = frame(1.95, vec![], &mut actions);
        let idle_ours = pane_title_asked_for_repaint(&ctx);
        let _ = frame(2.0, vec![btn(press, true)], &mut actions);
        let _ = frame(
            2.05,
            vec![egui::Event::PointerMoved(press + egui::vec2(20.0, 20.0))],
            &mut actions,
        );
        let mut ev = vec![egui::Event::PointerMoved(over)];
        if esc {
            ev.push(egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: m,
            });
        }
        let mid = frame(2.1, ev, &mut actions);
        let mid_wants_pointer = ctx.wants_pointer_input();
        // 按住不动、没有输入事件的一帧。
        let held = frame(2.12, vec![], &mut actions);
        let held_wants_pointer = ctx.wants_pointer_input();
        let _ = frame(2.13, vec![], &mut actions);
        let held_ours = pane_title_asked_for_repaint(&ctx);
        let _ = frame(2.15, vec![btn(over, false)], &mut actions);
        DragRun {
            mid,
            mid_wants_pointer,
            held,
            held_wants_pointer,
            idle,
            idle_ours,
            held_ours,
            actions,
        }
    }

    /// **上上一帧**里有没有本文件的代码要过重绘。
    ///
    /// 不能看 `repaint_delay`:按键按住期间 egui 自己每帧都要重绘,我们那句
    /// `request_repaint` 删不删都一样(实测恒绿)。`repaint_causes()` 带
    /// `#[track_caller]` 记下的调用点文件名,能把「我们要的」单独拎出来。
    /// egui 在每帧开头把上一帧的 causes 换进 `prev_causes`,所以调用方要在
    /// 被测帧之后**再跑一帧**才读得到被测帧的。
    fn pane_title_asked_for_repaint(ctx: &egui::Context) -> bool {
        ctx.repaint_causes()
            .iter()
            .any(|c| c.file.ends_with("pane_title.rs"))
    }

    /// 输出里有没有一块「accent 半透明填充」正好盖在 `want` 上的矩形。
    fn has_drop_cover(out: &egui::FullOutput, want: egui::Rect) -> bool {
        let fill = theme::c32(crate::theme::MULLION_DARK.accent).gamma_multiply(DROP_TINT);
        fn walk(s: &egui::Shape, fill: egui::Color32, want: egui::Rect) -> bool {
            match s {
                egui::Shape::Vec(v) => v.iter().any(|x| walk(x, fill, want)),
                egui::Shape::Rect(r) => {
                    r.fill == fill
                        && (r.rect.min - want.min).length() < 0.5
                        && (r.rect.max - want.max).length() < 0.5
                }
                _ => false,
            }
        }
        out.shapes.iter().any(|c| walk(&c.shape, fill, want))
    }

    fn rect_of(g: &PaneGeom) -> egui::Rect {
        egui::Rect::from_min_size(
            egui::pos2(g.px.x as f32, g.px.y as f32),
            egui::vec2(g.px.w as f32, g.px.h as f32),
        )
    }

    /// 主路径:从 A 标题条空白处按住,拖到 B 的**终端区**上松手 → 请求 (A,B)。
    /// 拖动中遮罩画在 B 上而不是 A 上;指针在终端区上方时 egui 仍要指针
    /// (`wants_pointer_input`),app.rs 的 `pointer_route` 因此判给 egui,
    /// 不会漏给终端划选/鼠标上报(T5/T8)。
    ///
    /// 自证会变红:`show` 里不登记 drag 感知 / 不在 `drag_stopped` 写
    /// `action.swap`;遮罩画在被拖那块上;把 drag 的 `interact` 挪到按钮之后
    /// 也无妨此条,但删掉它此条必红。
    #[test]
    fn dragging_a_title_bar_onto_another_pane_asks_to_swap_them() {
        let v = three_views();
        let r = drag_run(&v, egui::pos2(250.0, 10.0), egui::pos2(600.0, 300.0), false);
        let last = r.actions.last().unwrap();
        assert_eq!(last.swap, Some((PaneId(1), PaneId(2))));
        assert_eq!(last.close, None);
        assert!(
            r.actions[..r.actions.len() - 1]
                .iter()
                .all(|a| a.swap.is_none()),
            "松手之前就报了换位"
        );
        assert!(
            has_drop_cover(&r.mid, rect_of(&v[1].geom)),
            "落点 B 上没画遮罩"
        );
        assert!(
            !has_drop_cover(&r.mid, rect_of(&v[0].geom)),
            "遮罩画到被拖的 A 上了"
        );
        assert!(
            r.mid_wants_pointer && r.held_wants_pointer,
            "拖动中指针在终端区上方时 egui 不要指针 —— 指针会漏给终端(T5/T8)"
        );
    }

    /// 标题**文字**那一片也能拖(它占了标题条大半)。egui 0.30 默认
    /// `selectable_labels = true`,可选中的 Label sense 了 click_and_drag,
    /// 叠在整条的 drag 感知之上 —— 一拖变成选字,换位静默不发生。
    ///
    /// 自证会变红:删掉 `show` 里标题 Label 的 `.selectable(false)`。
    #[test]
    fn dragging_from_the_title_text_also_swaps() {
        let v = three_views();
        // 先跑两帧找标题字形的位置(`Area` 首帧不出形状)。
        let ctx = egui::Context::default();
        let mut out = None;
        for t in [0.0, 1.0] {
            out = Some(ctx.run(
                egui::RawInput {
                    time: Some(t),
                    ..Default::default()
                },
                |ctx| {
                    show(ctx, &crate::theme::MULLION_DARK, &v);
                },
            ));
        }
        let out = out.unwrap();
        fn find(s: &egui::Shape) -> Option<egui::Rect> {
            match s {
                egui::Shape::Vec(v) => v.iter().find_map(find),
                egui::Shape::Text(t) if t.galley.text().starts_with("1 · dev@") => {
                    Some(s.visual_bounding_rect())
                }
                _ => None,
            }
        }
        let text = out
            .shapes
            .iter()
            .find_map(|c| find(&c.shape))
            .expect("A 的标题文字没画出来");
        let r = drag_run(&v, text.center(), egui::pos2(600.0, 300.0), false);
        assert_eq!(r.actions.last().unwrap().swap, Some((PaneId(1), PaneId(2))));
    }

    /// 拖到一半按 Esc,松在 B 上也不换。egui 在按 Esc 那帧自己中止拖动、
    /// `drag_stopped` 当帧触发,指针此刻正停在 B 上。
    ///
    /// 自证会变红:`drag_feedback` 松手判定里的 `void || esc` 去掉 `|| esc`
    /// (实测:按 Esc 当场换位)。
    #[test]
    fn esc_during_a_drag_cancels_the_swap() {
        let v = three_views();
        let r = drag_run(&v, egui::pos2(250.0, 10.0), egui::pos2(600.0, 300.0), true);
        assert!(r.actions.iter().all(|a| a.swap.is_none()));
    }

    /// 从 × 上按下再拖过去:按钮仍只是点击,不触发换位,也不关 pane。
    /// (egui 的命中测试会把「上层按钮 + 下层 drag」同时报出,所以拖动起点在
    /// 按钮上时要由 `show` 自己作废这次拖动。)
    ///
    /// 作废的拖动也不要重绘(I2,T3)。
    ///
    /// 自证会变红:删掉 `drag_started` 时按 `press_origin` 判按钮的那段;或把
    /// `request_repaint()` 挪回 `if !void` 之外(最后一条红)。
    #[test]
    fn a_drag_that_starts_on_a_button_does_not_swap() {
        let v = three_views();
        // 先跑两帧拿 × 的矩形(淡入走完)。
        let ctx = egui::Context::default();
        for t in [0.0, 1.0] {
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(t),
                    ..Default::default()
                },
                |ctx| {
                    show(ctx, &crate::theme::MULLION_DARK, &v);
                },
            );
        }
        let close = ctx.read_response(close_id(PaneId(1))).unwrap().rect;
        let r = drag_run(&v, close.center(), egui::pos2(600.0, 300.0), false);
        assert!(r
            .actions
            .iter()
            .all(|a| a.swap.is_none() && a.close.is_none()));
        assert!(
            !has_drop_cover(&r.mid, rect_of(&v[1].geom)),
            "作废的拖动不该画遮罩"
        );
        assert_ne!(
            r.held.platform_output.cursor_icon,
            egui::CursorIcon::Grabbing
        );
        assert!(!r.held_ours, "作废的拖动不该要重绘(T3)");
    }

    /// 抽屉的标题条拖不动。
    ///
    /// 自证会变红:`show` 里给抽屉也登记 drag 感知(去掉 `!v.drawer`)。
    #[test]
    fn a_drawer_title_bar_cannot_be_dragged() {
        let v = three_views();
        let r = drag_run(
            &v,
            egui::pos2(1050.0, 10.0),
            egui::pos2(200.0, 300.0),
            false,
        );
        assert!(r.actions.iter().all(|a| a.swap.is_none()));
    }

    /// T3:不拖时零额外重绘;真在拖时由我们要重绘(遮罩跟指针)。
    ///
    /// 自证会变红:`request_repaint()` 挪到 `if drag.dragged()` 之外无条件调用
    /// (idle 两条红);或删掉它(held 那条红)。
    #[test]
    fn repaint_is_requested_only_while_dragging() {
        let v = three_views();
        let r = drag_run(&v, egui::pos2(250.0, 10.0), egui::pos2(600.0, 300.0), false);
        assert_eq!(
            delay(&r.idle),
            std::time::Duration::MAX,
            "不拖时也在要重绘(T3)"
        );
        assert!(!r.idle_ours, "不拖时本文件在要重绘(T3)");
        assert!(r.held_ours, "拖动中按住不动时本文件没要重绘,遮罩不跟指针");
    }

    fn delay(o: &egui::FullOutput) -> std::time::Duration {
        o.viewport_output[&egui::ViewportId::ROOT].repaint_delay
    }

    /// 预热两帧后,指针移到 `at` 按下(不松、不动),再静置一帧。返回静置那帧
    /// 的输出、上下文(调用方可 `read_response`)、静置那帧本文件要没要重绘。
    fn press_and_hold(
        views: &[TitleView<'_>],
        at: egui::Pos2,
    ) -> (egui::FullOutput, egui::Context, bool) {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let frame = |t: f64, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    time: Some(t),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    let a = show(ctx, &crate::theme::MULLION_DARK, views);
                    assert_eq!(a.swap, None);
                },
            )
        };
        let _ = frame(0.0, vec![]);
        let _ = frame(1.0, vec![]);
        let _ = frame(1.5, vec![egui::Event::PointerMoved(at)]);
        let _ = frame(
            2.0,
            vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            }],
        );
        let held = frame(2.1, vec![]);
        let _ = frame(2.2, vec![]);
        let ours = pane_title_asked_for_repaint(&ctx);
        (held, ctx, ours)
    }

    /// I1:在标题条空白处按下但没挪过拖动阈值,**不算拖动** —— 光标不变
    /// Grabbing、不要重绘。egui 0.30 对只感知 drag 的部件按下当帧就判「在拖」。
    ///
    /// 自证会变红:drag 感知改回 `Sense::drag()`。
    #[test]
    fn a_press_that_has_not_moved_past_the_threshold_is_not_a_drag() {
        let v = three_views();
        let (held, _, ours) = press_and_hold(&v, egui::pos2(250.0, 10.0));
        assert_ne!(held.platform_output.cursor_icon, egui::CursorIcon::Grabbing);
        assert!(!ours, "只是按着,本文件就在要重绘(T3)");
    }

    /// I1:按住 × 不放时它仍是 hovered(悬停高亮不消失)。egui 拖动中只有被拖
    /// 那个部件算 hovered,整条若在按下当帧就进拖动态,按钮的高亮就被收走。
    ///
    /// 自证会变红:drag 感知改回 `Sense::drag()`。
    #[test]
    fn holding_a_button_keeps_its_hover_highlight() {
        let v = three_views();
        let ctx = egui::Context::default();
        for t in [0.0, 1.0] {
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(t),
                    ..Default::default()
                },
                |ctx| {
                    show(ctx, &crate::theme::MULLION_DARK, &v);
                },
            );
        }
        let close = ctx.read_response(close_id(PaneId(1))).unwrap().rect;
        let (_, ctx, _) = press_and_hold(&v, close.center());
        assert!(ctx.read_response(close_id(PaneId(1))).unwrap().hovered());
    }

    /// R2:右键在标题条空白处拖过去不换位(本项目右键语义是「贴」)。
    ///
    /// 自证会变红:`drag_feedback` 去掉 `drag_started_by(Primary)` 那条作废判据。
    #[test]
    fn a_right_button_drag_does_not_swap() {
        let v = three_views();
        let r = drag_run_by(
            &v,
            egui::pos2(250.0, 10.0),
            egui::pos2(600.0, 300.0),
            false,
            egui::PointerButton::Secondary,
        );
        assert!(r.actions.iter().all(|a| a.swap.is_none()));
        assert!(!has_drop_cover(&r.mid, rect_of(&v[1].geom)));
    }

    /// 从国家格上按下再拖过去:国家格仍只是点击,不换位、不触发刷新。
    ///
    /// 自证会变红:`show` 里不把国家格的矩形放进 `click_rects`。
    #[test]
    fn a_drag_that_starts_on_the_country_cell_does_not_swap() {
        let mut a = plain_view(geom_at(1, 0, 1200), 1, false);
        a.stats = wide_stats();
        let v = [a, plain_view(geom_at(2, 1200, 400), 2, false)];
        let ctx = egui::Context::default();
        for t in [0.0, 1.0] {
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(t),
                    ..Default::default()
                },
                |ctx| {
                    show(ctx, &crate::theme::MULLION_DARK, &v);
                },
            );
        }
        let country = ctx
            .read_response(country_id(PaneId(1)))
            .expect("国家格没画出来,前提不成立")
            .rect;
        let r = drag_run(&v, country.center(), egui::pos2(1400.0, 300.0), false);
        assert!(r
            .actions
            .iter()
            .all(|a| a.swap.is_none() && a.refresh_node.is_none()));
        assert!(!has_drop_cover(&r.mid, rect_of(&v[1].geom)));
    }

    // ---- F402 右键菜单与标记 ----

    fn win_view(menu: crate::win_link::WinMenu) -> [TitleView<'static>; 1] {
        let mut v = plain_view(geom_at(1, 0, 800), 1, false);
        v.win_menu = menu;
        [v]
    }

    /// 输出里所有文字形状的 (文本, 外框)。
    fn texts_of(out: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
        fn walk(s: &egui::Shape, acc: &mut Vec<(String, egui::Rect)>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, acc)),
                egui::Shape::Text(t) => {
                    acc.push((t.galley.text().to_string(), t.visual_bounding_rect()))
                }
                _ => {}
            }
        }
        let mut acc = Vec::new();
        out.shapes.iter().for_each(|c| walk(&c.shape, &mut acc));
        acc
    }

    /// 次键点标题条空白处(250,10),再跑几帧让菜单画出来;返回 (ctx, 菜单帧输出)。
    fn open_context_menu(views: &[TitleView<'_>]) -> (egui::Context, egui::FullOutput) {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let at = egui::pos2(250.0, 10.0);
        let frame = |t: f64, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    time: Some(t),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    show(ctx, &crate::theme::MULLION_DARK, views);
                },
            )
        };
        let btn = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        let _ = frame(0.0, vec![]);
        let _ = frame(1.0, vec![]);
        let _ = frame(1.5, vec![egui::Event::PointerMoved(at)]);
        let _ = frame(2.0, vec![btn(true)]);
        let _ = frame(2.1, vec![btn(false)]);
        let _ = frame(2.2, vec![]);
        let out = frame(2.3, vec![]);
        (ctx, out)
    }

    /// 在菜单已开的 `ctx` 里点 `at`,返回期间出现过的 win_menu 动作。
    fn click_in(ctx: &egui::Context, views: &[TitleView<'_>], at: egui::Pos2) -> TitleAction {
        let mut out = TitleAction::default();
        let btn = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        for (t, events) in [
            (3.0, vec![egui::Event::PointerMoved(at)]),
            (3.1, vec![btn(true)]),
            (3.2, vec![btn(false)]),
            (3.3, vec![]),
        ] {
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(t),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    let a = show(ctx, &crate::theme::MULLION_DARK, views);
                    if a.win_menu.is_some() {
                        out = a;
                    }
                },
            );
        }
        out
    }

    /// F402:次键点标题条 -> 菜单里有「开启 Windows 连接」,点它 -> 请求 Start。
    ///
    /// 自证会变红:删 `show` 里的 `d.context_menu(..)`;或 Start 分支不写 `action.win_menu`。
    #[test]
    fn right_click_on_the_title_bar_offers_start_and_clicking_it_asks_for_it() {
        let v = win_view(crate::win_link::WinMenu::Start);
        let (ctx, out) = open_context_menu(&v);
        let item = texts_of(&out)
            .into_iter()
            .find(|(t, _)| t == "开启 Windows 连接")
            .expect("次键后菜单里没有「开启 Windows 连接」")
            .1;
        let a = click_in(&ctx, &v, item.center());
        assert_eq!(a.win_menu, Some((PaneId(1), WinMenuPick::Start)));
    }

    /// 取消/关闭两态各自的文案与动作。
    #[test]
    fn the_cancel_and_close_menu_items_map_to_their_picks() {
        for (menu, label, pick) in [
            (
                crate::win_link::WinMenu::Cancel,
                "取消开启",
                WinMenuPick::Cancel,
            ),
            (
                crate::win_link::WinMenu::Close,
                "关闭 Windows 连接",
                WinMenuPick::Close,
            ),
        ] {
            let v = win_view(menu);
            let (ctx, out) = open_context_menu(&v);
            let item = texts_of(&out)
                .into_iter()
                .find(|(t, _)| t == label)
                .unwrap_or_else(|| panic!("菜单里没有 {label}"))
                .1;
            let a = click_in(&ctx, &v, item.center());
            assert_eq!(a.win_menu, Some((PaneId(1), pick)));
        }
    }

    /// F402:`Hidden` 时次键后没有任何菜单项。
    ///
    /// 自证会变红:去掉 `v.win_menu != Hidden` 判断且 Hidden 分支给个按钮。
    #[test]
    fn a_hidden_menu_state_shows_no_menu_items() {
        let v = win_view(crate::win_link::WinMenu::Hidden);
        let (_, out) = open_context_menu(&v);
        let texts = texts_of(&out);
        assert!(
            !texts
                .iter()
                .any(|(t, _)| t.contains("Windows") || t == "取消开启"),
            "Hidden 仍画出菜单项:{texts:?}"
        );
    }

    /// F402:`StartDisabled` 画得出来但真点不出 action(`add_enabled(false)`,不只是变灰)。
    ///
    /// 自证会变红:把 `add_enabled(false, ..)` 改成 `ui.button` + 写 `action.win_menu`。
    #[test]
    fn a_disabled_start_item_is_drawn_but_cannot_be_clicked() {
        let v = win_view(crate::win_link::WinMenu::StartDisabled("先连上"));
        let (ctx, out) = open_context_menu(&v);
        let item = texts_of(&out)
            .into_iter()
            .find(|(t, _)| t == "开启 Windows 连接")
            .expect("禁用态也该画出菜单项")
            .1;
        let a = click_in(&ctx, &v, item.center());
        assert_eq!(a.win_menu, None);
    }

    /// 抽屉没有 `drag`,不提供入口。
    #[test]
    fn a_drawer_title_bar_has_no_windows_menu() {
        let mut v = win_view(crate::win_link::WinMenu::Start);
        v[0].drawer = true;
        let (_, out) = open_context_menu(&v);
        assert!(!texts_of(&out).iter().any(|(t, _)| t == "开启 Windows 连接"));
    }

    /// T3:只有「开启中」的图标要重绘(转圈),其余三种形态静置零额外重绘。
    ///
    /// 自证会变红:把 `link_icon` 里的 `request_repaint_after` 挪到 `if` 之外无条件调用
    /// (Start/Close/StartDisabled 三条红);或删掉它(Cancel 那条红)。
    #[test]
    fn only_the_opening_icon_asks_for_repaints() {
        use crate::win_link::WinMenu;
        let run = |menu: WinMenu| {
            let v = win_view(menu);
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(1.0);
            let mut last = None;
            for t in [0.0, 1.0, 1.1, 1.2, 1.3] {
                last = Some(ctx.run(
                    egui::RawInput {
                        time: Some(t),
                        ..Default::default()
                    },
                    |ctx| {
                        show(ctx, &crate::theme::MULLION_DARK, &v);
                    },
                ));
            }
            delay(&last.unwrap())
        };
        assert!(run(WinMenu::Cancel) <= std::time::Duration::from_millis(100));
        for m in [
            WinMenu::Start,
            WinMenu::Close,
            WinMenu::StartDisabled("先连上"),
        ] {
            assert_eq!(run(m), std::time::Duration::MAX, "{m:?} 在空转(T3)");
        }
    }

    /// F403:图标一个,点下去做什么由形态决定。
    ///
    /// 自证会变红:`show` 里不把 `link_icon` 的结果写进 `action.win_menu`;
    /// 或 `link_icon` 里三种形态的 pick 对调。
    #[test]
    fn clicking_the_windows_icon_starts_cancels_or_closes_by_state() {
        use crate::win_link::WinMenu;
        for (menu, pick) in [
            (WinMenu::Start, WinMenuPick::Start),
            (WinMenu::Cancel, WinMenuPick::Cancel),
            (WinMenu::Close, WinMenuPick::Close),
        ] {
            let a = click_button_with(&win_view(menu), win_icon_id(PaneId(1)));
            assert_eq!(a.win_menu, Some((PaneId(1), pick)), "{menu:?}");
            assert_eq!(a.close, None);
            assert_eq!(a.pick_project, None);
        }
    }

    /// F403:不可用时图标在(暗)、点不出动作。
    ///
    /// 自证会变红:`link_icon` 里 `StartDisabled` 给 `Some(WinMenuPick::Start)`。
    #[test]
    fn a_disabled_windows_icon_is_drawn_but_does_nothing() {
        let v = win_view(crate::win_link::WinMenu::StartDisabled("先连上"));
        let a = click_button_with(&v, win_icon_id(PaneId(1)));
        assert_eq!(a.win_menu, None);
    }

    /// 预热三帧后各 id 的矩形(没登记的为 `None`)与输出里的凹槽。
    fn settled(
        views: &[TitleView<'_>],
        ids: &[egui::Id],
    ) -> (Vec<Option<egui::Rect>>, Vec<egui::Rect>, egui::Context) {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let t = crate::theme::MULLION_DARK;
        let mut grooves = Vec::new();
        for i in 0..3 {
            let out = ctx.run(
                egui::RawInput {
                    time: Some(i as f64),
                    ..Default::default()
                },
                |ctx| {
                    show(ctx, &t, views);
                },
            );
            fn walk(s: &egui::Shape, fill: egui::Color32, acc: &mut Vec<egui::Rect>) {
                match s {
                    egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, fill, acc)),
                    egui::Shape::Rect(r) if r.fill == fill => acc.push(r.rect),
                    _ => {}
                }
            }
            grooves.clear();
            out.shapes
                .iter()
                .for_each(|c| walk(&c.shape, theme::c32(t.sunken_bg), &mut grooves));
        }
        let rects = ids
            .iter()
            .map(|id| ctx.read_response(*id).map(|r| r.rect))
            .collect();
        (rects, grooves, ctx)
    }

    /// F403:`Hidden`(非 Windows 版)与抽屉不画图标、不占位 —— 三按钮原地不动,凹槽仍只一块。
    ///
    /// 自证会变红:去掉 `show` 里的 `v.win_menu != Hidden` 或 `!v.drawer` 判断。
    #[test]
    fn a_hidden_windows_icon_takes_no_room() {
        use crate::win_link::WinMenu;
        let ids = [
            win_icon_id(PaneId(1)),
            close_id(PaneId(1)),
            rehost_id(PaneId(1)),
            project_id(PaneId(1)),
        ];
        let (shown, shown_grooves, _) = settled(&win_view(WinMenu::Start), &ids);
        assert!(shown[0].is_some());
        assert_eq!(shown_grooves.len(), 2);
        let (hidden, grooves, _) = settled(&win_view(WinMenu::Hidden), &ids);
        assert_eq!(hidden[0], None, "Hidden 仍登记了图标");
        assert_eq!(grooves.len(), 1, "Hidden 仍画了图标凹槽");
        assert_eq!(&hidden[1..], &shown[1..], "图标在场与否不该挪动三按钮");
        let mut drawer = win_view(WinMenu::Start);
        drawer[0].drawer = true;
        let (d, grooves, _) = settled(&drawer, &ids);
        assert_eq!(d[0], None, "抽屉不该有图标");
        assert_eq!(grooves.len(), 1);
    }

    /// F403:图标自成一块凹槽,在三按钮凹槽左边,两块不相连,都不越出标题条。
    ///
    /// 自证会变红:把图标两侧的 `add_space(GROUP_PAD)` 换成负值让两块相接;
    /// 或把图标挪到三按钮之前加入(图标凹槽跑到右边)。
    #[test]
    fn the_link_icon_sits_in_its_own_groove_left_of_the_buttons() {
        let v = win_view(crate::win_link::WinMenu::Start);
        let (r, grooves, _) = settled(&v, &[win_icon_id(PaneId(1)), project_id(PaneId(1))]);
        let (icon, project) = (r[0].unwrap(), r[1].unwrap());
        assert_eq!(grooves.len(), 2, "{grooves:?}");
        let link = *grooves.iter().find(|g| g.contains_rect(icon)).unwrap();
        let btns = *grooves.iter().find(|g| g.contains_rect(project)).unwrap();
        assert!(
            link.right() + 6.0 <= btns.left(),
            "两块凹槽没隔开:{link:?} {btns:?}"
        );
        let bar = egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, crate::shell::workspace::title_bar_px(1.0) as f32),
        );
        assert!(bar.contains_rect(link), "图标凹槽越出标题条:{link:?}");
    }

    /// F403:四格徽标高 = `WIN_GLYPH_H` —— 按线条图标的 INSET 收边只剩 6px 一点
    /// (用户实报「太小了」);撑满按钮又比邻居大一圈(2026-12-09 实机截图)。
    ///
    /// 自证会变红:`link_icon` 里把徽标改回直接画进按钮 rect(`shapes(rect, ..)`),
    /// 或改回撑满 BUTTON_SIZE。
    #[test]
    fn the_windows_logo_is_as_tall_as_the_swap_arrows() {
        let v = win_view(crate::win_link::WinMenu::Start);
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let mut out = None;
        for i in 0..3 {
            out = Some(ctx.run(
                egui::RawInput {
                    time: Some(i as f64),
                    ..Default::default()
                },
                |ctx| {
                    show(ctx, &crate::theme::MULLION_DARK, &v);
                },
            ));
        }
        let icon = ctx.read_response(win_icon_id(PaneId(1))).unwrap().rect;
        fn walk(s: &egui::Shape, acc: &mut Vec<egui::Pos2>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, acc)),
                egui::Shape::Path(p) if p.closed && p.fill != egui::Color32::TRANSPARENT => {
                    acc.extend(p.points.iter().copied())
                }
                _ => {}
            }
        }
        let mut pts = Vec::new();
        out.unwrap()
            .shapes
            .iter()
            .for_each(|c| walk(&c.shape, &mut pts));
        pts.retain(|p| icon.contains(*p));
        let logo = egui::Rect::from_points(&pts);
        assert!(
            (logo.height() - WIN_GLYPH_H).abs() < 0.5 && icon.contains_rect(logo),
            "徽标 {logo:?} 太小或越出图标框 {icon:?}"
        );
    }

    /// F403:图标位置固定 —— 状态段有没有、放不放得下,图标都在同一处;标题条再窄也在。
    /// (原案放在状态段左边,会随状态段异步到达/让位横跳,而它一点就关连接。)
    ///
    /// 自证会变红:把图标那段挪到状态段之后加入。
    #[test]
    fn the_windows_icon_stays_put_whatever_the_stats_do() {
        let at = |title_w: u32, stats: bool| {
            let mut v = plain_view(geom_with_title_width(1, title_w), 1, false);
            v.win_menu = crate::win_link::WinMenu::Close;
            if stats {
                v.stats = wide_stats();
            }
            let (r, _, ctx) = settled(&[v], &[win_icon_id(PaneId(1))]);
            let area = ctx
                .memory(|m| m.area_rect(area_id(PaneId(1))))
                .expect("标题条 Area 不见了");
            assert!(
                (area.width() - title_w as f32).abs() < 0.5,
                "图标把标题条撑破了:{area:?}"
            );
            title_w as f32 - r[0].expect("图标不见了").right()
        };
        let wide = at(1200, false);
        assert_eq!(at(1200, true), wide, "状态段到达后图标挪了位置");
        assert_eq!(at(300, true), wide, "窄标题条上图标挪了位置或让位了");
    }

    /// F403:双击只算一次 —— 第一下之后图标原地变成相反动作,第二下不能把它抵消。
    ///
    /// 自证会变红:去掉 `link_icon` 里的 `!resp.double_clicked()`。
    #[test]
    fn a_double_click_on_the_windows_icon_acts_only_once() {
        let v = win_view(crate::win_link::WinMenu::Start);
        let (r, _, ctx) = settled(&v, &[win_icon_id(PaneId(1))]);
        let at = r[0].unwrap().center();
        let mut picks = Vec::new();
        for t in [3.0, 3.1] {
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(t),
                    ..click_at(at)
                },
                |ctx| picks.push(show(ctx, &crate::theme::MULLION_DARK, &v).win_menu),
            );
        }
        assert_eq!(
            picks,
            vec![Some((PaneId(1), WinMenuPick::Start)), None],
            "双击的第二下不该再产出动作"
        );
    }

    /// F403:在图标上按下再拖到别的 pane,不算拖标题条(可点与禁用两种都不算)。
    ///
    /// 自证会变红:`show` 里不把图标矩形放进 `click_rects`(禁用态那条必红:
    /// 它只 sense hover,指针会直接落到整条的拖动感知上)。
    #[test]
    fn pressing_on_the_windows_icon_never_starts_a_title_bar_drag() {
        use crate::win_link::WinMenu;
        for menu in [WinMenu::Start, WinMenu::StartDisabled("先连上")] {
            let mut v = three_views();
            v[0].win_menu = menu;
            let (r, _, _) = settled(&v, &[win_icon_id(PaneId(1))]);
            let run = drag_run(&v, r[0].unwrap().center(), egui::pos2(600.0, 300.0), false);
            assert!(
                run.actions.iter().all(|a| a.swap.is_none()),
                "{menu:?}:从图标上起拖触发了换位"
            );
        }
    }

    // ---- F391/F403 手机图标 ----

    fn phone_view(
        phone: crate::phone_link::PhoneMenu,
        win: crate::win_link::WinMenu,
    ) -> [TitleView<'static>; 1] {
        let mut v = plain_view(geom_at(1, 0, 800), 1, false);
        v.phone = phone;
        v.win_menu = win;
        [v]
    }

    /// 手机机身高 = `PHONE_GLYPH_H`、且是竖长的 —— 按 INSET 收边画只剩 3×6px 一条
    /// (2026-12-09 实机截图看不清)。
    ///
    /// 自证会变红:`phone_icon` 里改回 `shapes(glyph_rect, ..)`。
    #[test]
    fn the_phone_glyph_is_tall_enough_to_read() {
        let v = phone_view(
            crate::phone_link::PhoneMenu::Idle,
            crate::win_link::WinMenu::Hidden,
        );
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let mut out = None;
        for i in 0..3 {
            out = Some(ctx.run(
                egui::RawInput {
                    time: Some(i as f64),
                    ..Default::default()
                },
                |ctx| {
                    show(ctx, &crate::theme::MULLION_DARK, &v);
                },
            ));
        }
        let icon = ctx.read_response(phone_icon_id(PaneId(1))).unwrap().rect;
        fn walk(s: &egui::Shape, acc: &mut Vec<egui::Pos2>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, acc)),
                egui::Shape::Path(p) => acc.extend(p.points.iter().copied()),
                egui::Shape::LineSegment { points, .. } => acc.extend(points.iter().copied()),
                _ => {}
            }
        }
        let mut pts = Vec::new();
        out.unwrap()
            .shapes
            .iter()
            .for_each(|c| walk(&c.shape, &mut pts));
        pts.retain(|p| icon.contains(*p));
        let body = egui::Rect::from_points(&pts);
        assert!(
            (body.height() - PHONE_GLYPH_H).abs() < 0.5
                && body.width() < body.height()
                && body.width() > body.height() * 0.5
                && icon.contains_rect(body),
            "机身 {body:?} 尺寸不对或越出图标框 {icon:?}"
        );
    }

    /// 已开启/已连接 = 图标格铺实心底(accent;手机告警为 warn)—— 只换前景色时与凹槽底差异
    /// 太小,实机看不出开没开(2026-12-09 用户实报)。未开启不铺。
    ///
    /// 自证会变红:`link_icon` / `phone_icon` 里删掉 `on` 那支的 `rect_filled`。
    #[test]
    fn an_open_link_icon_sits_on_a_solid_accent_block() {
        use crate::phone_link::PhoneMenu;
        use crate::win_link::WinMenu;
        let t = crate::theme::MULLION_DARK;
        let filled_under = |views: &[TitleView<'static>; 1], id: egui::Id, fill: egui::Color32| {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(1.0);
            let mut out = None;
            for i in 0..3 {
                out = Some(ctx.run(
                    egui::RawInput {
                        time: Some(i as f64),
                        ..Default::default()
                    },
                    |ctx| {
                        show(ctx, &t, views);
                    },
                ));
            }
            let icon = ctx.read_response(id).unwrap().rect;
            fn walk(s: &egui::Shape, f: egui::Color32, acc: &mut Vec<egui::Rect>) {
                match s {
                    egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, f, acc)),
                    egui::Shape::Rect(r) if r.fill == f => acc.push(r.rect),
                    _ => {}
                }
            }
            let mut rs = Vec::new();
            out.unwrap()
                .shapes
                .iter()
                .for_each(|c| walk(&c.shape, fill, &mut rs));
            rs.contains(&icon)
        };
        let accent = theme::c32(t.accent);
        let win = win_icon_id(PaneId(1));
        assert!(
            filled_under(&win_view(WinMenu::Close), win, accent),
            "Windows 已开启没铺底"
        );
        assert!(
            !filled_under(&win_view(WinMenu::Start), win, accent),
            "未开启不该铺底"
        );
        let ph = phone_icon_id(PaneId(1));
        let v = phone_view(PhoneMenu::Connected("X".into()), WinMenu::Hidden);
        assert!(filled_under(&v, ph, accent), "手机已连接没铺底");
        let v = phone_view(PhoneMenu::Warn("w".into()), WinMenu::Hidden);
        assert!(filled_under(&v, ph, theme::c32(t.warn)), "手机告警没铺底");
        let v = phone_view(PhoneMenu::Idle, WinMenu::Hidden);
        assert!(!filled_under(&v, ph, accent), "未连接不该铺底");
    }

    /// 点下去做什么由形态决定。
    ///
    /// 自证会变红:`phone_icon` 里 Idle 与 Connected 的 pick 对调;或 `show` 不写 `action.phone`。
    #[test]
    fn clicking_the_phone_icon_starts_or_stops_by_state() {
        use crate::phone_link::PhoneMenu;
        for (menu, pick) in [
            (PhoneMenu::Idle, PhonePick::Start),
            (PhoneMenu::Connecting, PhonePick::Stop),
            (PhoneMenu::Connected("Pixel".into()), PhonePick::Stop),
            (PhoneMenu::Warn("未检测到设备".into()), PhonePick::Stop),
        ] {
            let a = click_button_with(
                &phone_view(menu.clone(), crate::win_link::WinMenu::Hidden),
                phone_icon_id(PaneId(1)),
            );
            assert_eq!(a.phone, Some((PaneId(1), pick)), "{menu:?}");
            assert_eq!(a.win_menu, None);
            assert_eq!(a.close, None);
        }
    }

    /// 不可用时图标在、点不出动作。
    ///
    /// 自证会变红:`phone_icon` 里 `Disabled` 给 `Some(PhonePick::Start)`。
    #[test]
    fn a_disabled_phone_icon_is_drawn_but_does_nothing() {
        let v = phone_view(
            crate::phone_link::PhoneMenu::Disabled("先连上节点"),
            crate::win_link::WinMenu::Hidden,
        );
        let a = click_button_with(&v, phone_icon_id(PaneId(1)));
        assert_eq!(a.phone, None);
    }

    /// `Hidden`(抽屉)不画、不占位;抽屉标志同样不画。
    ///
    /// 自证会变红:去掉 `show` 里的 `v.phone != Hidden` 或 `!v.drawer` 判断。
    #[test]
    fn a_hidden_phone_icon_takes_no_room() {
        use crate::phone_link::PhoneMenu;
        use crate::win_link::WinMenu;
        let ids = [
            phone_icon_id(PaneId(1)),
            close_id(PaneId(1)),
            project_id(PaneId(1)),
        ];
        let (shown, g, _) = settled(&phone_view(PhoneMenu::Idle, WinMenu::Hidden), &ids);
        assert!(shown[0].is_some());
        assert_eq!(g.len(), 2, "手机单独成槽");
        let (hidden, g, _) = settled(&phone_view(PhoneMenu::Hidden, WinMenu::Hidden), &ids);
        assert_eq!(hidden[0], None);
        assert_eq!(g.len(), 1);
        assert_eq!(&hidden[1..], &shown[1..], "图标在场与否不该挪动三按钮");
        let mut d = phone_view(PhoneMenu::Idle, WinMenu::Hidden);
        d[0].drawer = true;
        let (d, g, _) = settled(&d, &ids);
        assert_eq!(d[0], None);
        assert_eq!(g.len(), 1);
    }

    /// 手机图标在 Windows 图标右侧,两个共一块凹槽(总共仍是两块:连接槽 + 三按钮槽)。
    ///
    /// 自证会变红:把手机图标那段挪到 Windows 图标之后加入(位置对调);
    /// 或给手机单独另起一块凹槽。
    #[test]
    fn the_phone_icon_sits_right_of_the_windows_icon_in_the_same_groove() {
        use crate::phone_link::PhoneMenu;
        use crate::win_link::WinMenu;
        let v = phone_view(PhoneMenu::Idle, WinMenu::Start);
        let (r, grooves, _) = settled(
            &v,
            &[
                phone_icon_id(PaneId(1)),
                win_icon_id(PaneId(1)),
                project_id(PaneId(1)),
            ],
        );
        let (phone, win, project) = (r[0].unwrap(), r[1].unwrap(), r[2].unwrap());
        assert!(
            win.right() <= phone.left(),
            "手机不在 Windows 右侧:{win:?} {phone:?}"
        );
        assert_eq!(grooves.len(), 2, "{grooves:?}");
        let link = *grooves.iter().find(|g| g.contains_rect(win)).unwrap();
        assert!(
            link.contains_rect(phone),
            "手机不在同一块凹槽:{link:?} {phone:?}"
        );
        let btns = *grooves.iter().find(|g| g.contains_rect(project)).unwrap();
        assert!(link.right() + 6.0 <= btns.left());
    }

    /// 双击只算一次。
    ///
    /// 自证会变红:去掉 `phone_icon` 里的 `!resp.double_clicked()`。
    #[test]
    fn a_double_click_on_the_phone_icon_acts_only_once() {
        let v = phone_view(
            crate::phone_link::PhoneMenu::Idle,
            crate::win_link::WinMenu::Hidden,
        );
        let (r, _, ctx) = settled(&v, &[phone_icon_id(PaneId(1))]);
        let at = r[0].unwrap().center();
        let mut picks = Vec::new();
        for t in [3.0, 3.1] {
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(t),
                    ..click_at(at)
                },
                |ctx| picks.push(show(ctx, &crate::theme::MULLION_DARK, &v).phone),
            );
        }
        assert_eq!(picks, vec![Some((PaneId(1), PhonePick::Start)), None]);
    }

    /// T3:只有 `Connecting` 要重绘(转圈),其余形态静置零额外重绘。
    ///
    /// 自证会变红:把 `phone_icon` 里的 `request_repaint_after` 挪到 `if` 之外无条件调用。
    #[test]
    fn only_the_connecting_phone_icon_asks_for_repaints() {
        use crate::phone_link::PhoneMenu;
        let run = |menu: PhoneMenu| {
            let v = phone_view(menu, crate::win_link::WinMenu::Hidden);
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(1.0);
            let mut last = None;
            for t in [0.0, 1.0, 1.1, 1.2, 1.3] {
                last = Some(ctx.run(
                    egui::RawInput {
                        time: Some(t),
                        ..Default::default()
                    },
                    |ctx| {
                        show(ctx, &crate::theme::MULLION_DARK, &v);
                    },
                ));
            }
            delay(&last.unwrap())
        };
        assert!(run(PhoneMenu::Connecting) <= std::time::Duration::from_millis(100));
        for m in [
            PhoneMenu::Idle,
            PhoneMenu::Connected("P".into()),
            PhoneMenu::Warn("w".into()),
            PhoneMenu::Disabled("先连上节点"),
        ] {
            assert_eq!(run(m.clone()), std::time::Duration::MAX, "{m:?} 在空转(T3)");
        }
    }

    /// 两个图标都在时 Area 仍恰好等于标题条宽度(不撑破)。
    #[test]
    fn two_link_icons_do_not_stretch_the_title_area() {
        let mut v = plain_view(geom_with_title_width(1, 300), 1, false);
        v.phone = crate::phone_link::PhoneMenu::Idle;
        v.win_menu = crate::win_link::WinMenu::Start;
        v.stats = wide_stats();
        let (_, _, ctx) = settled(&[v], &[]);
        let area = ctx
            .memory(|m| m.area_rect(area_id(PaneId(1))))
            .expect("标题条 Area 不见了");
        assert!((area.width() - 300.0).abs() < 0.5, "{area:?}");
    }

    /// 在手机图标上按下拖动不算拖标题条。
    ///
    /// 自证会变红:`show` 里不把手机图标矩形放进 `click_rects`。
    #[test]
    fn pressing_on_the_phone_icon_never_starts_a_title_bar_drag() {
        use crate::phone_link::PhoneMenu;
        for menu in [PhoneMenu::Idle, PhoneMenu::Disabled("先连上节点")] {
            let mut v = three_views();
            v[0].phone = menu.clone();
            let (r, _, _) = settled(&v, &[phone_icon_id(PaneId(1))]);
            let run = drag_run(&v, r[0].unwrap().center(), egui::pos2(600.0, 300.0), false);
            assert!(
                run.actions.iter().all(|a| a.swap.is_none()),
                "{menu:?}:从图标上起拖触发了换位"
            );
        }
    }
}
