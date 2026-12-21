//! F233/F234:三处项目列表共用的**一行**。
//!
//! 为什么抽出来:改之前三处各写一份 —— 项目管理器左栏是 `selectable_label`,
//! 启动页是 egui 部件嵌套 + `interact`,pane 切换弹窗是纯 painter 手绘。本切片
//! 要往行里同时加搜索命中高亮和相对时间,三份实现各改一遍必然漂移。而「顺序」
//! 这件小得多的事,项目里原来已经为它写了三条注释反复强调复用
//! `by_recent_access`(理由:两处顺序不一样用户第一眼就看得出来;那个函数
//! 已被 `project_list::rows` 取代,理由原样搬了过去)。行的**内容**比顺序更显眼。
//!
//! **手绘而不是 egui 部件拼装**:两行文字 + 右对齐的时间列 + 命中分段着色,
//! `selectable_label` 一样都做不到;而 F141 那条「侧栏本地栏一行都点不中」的
//! 教训要求判定矩形罩住整行 —— 手绘天然是「先 `allocate_exact_size` 整行矩形,
//! 再 `interact`」。
//!
//! F238:图标槽位已加上,画在灯之后、文字之前(见 `ICON_X`/`ICON_SIDE`)。
//! 有图标就画、没有就空着 —— 槽位固定不收窄,理由同灯槽:有灯没灯的行文字
//! 左边界必须对齐,不然搜索结果混排时名字会左右错开一截。

use mullion_store::{ProjectId, ProjectRecord, SessionRecord};

use crate::theme::{self, Theme};

/// 行高。两行文字加上下内边距。
///
/// 与会话侧 `session_manager::list::row_h(Density::Full)` 的 48 **刻意一致** ——
/// 两个列表在同一个程序里,行高不一样会显得像两个软件。
pub const ROW_H: f32 = 48.0;

/// 灯的槽位中心距行左边缘(逻辑点)。
const LAMP_X: f32 = 14.0;
/// 图标槽左边缘距行左边缘。紧挨着灯槽右沿。
const ICON_X: f32 = 24.0;
/// 图标边长。走 F61 那套 32px 纹理档(`paint_icon` 按 `side <= 32` 选档),
/// 比 32 略小一点是为了在 48 点行高里上下留出呼吸。
const ICON_SIDE: f32 = 28.0;
/// 文字左边界 = 图标槽右沿 + 一点呼吸。**恒定**:图标是「有就画、没有就
/// 留空」的,有图标没图标的行文字左边界必须对齐(同灯槽那条理由)。
///
/// F293:启动页会话列**复用**它对齐文字左沿(三列并排,会话列与项目列的
/// 名字左沿错开 10 点比缺图难看),所以开成 `pub(crate)`。
pub(crate) const TEXT_X: f32 = ICON_X + ICON_SIDE + 6.0;
/// 文字区距行右边缘的留白。
pub(crate) const TEXT_RIGHT_PAD: f32 = 8.0;
/// 名称行顶距行顶。
const NAME_TOP: f32 = 6.0;
/// 副标题行顶距行顶。
const SUB_TOP: f32 = 27.0;
/// 名称字号。
const NAME_SIZE: f32 = 14.0;
/// 副标题与时间字号。
const SUB_SIZE: f32 = 11.0;
/// 名称与时间列之间的最小间隙 —— 顶到一起会读成一个词。
const NAME_TIME_GAP: f32 = 8.0;

/// F266:亮灯行上那个标签的字。
///
/// 用户实报:灯就是一个十几像素的小形状,**根本没注意到**。灯本身不动
/// (色觉障碍下靠形状读它,见 `lamp_look`),这里补一条写字的信道。
pub const RUNNING_LABEL: &str = "正在跑";

/// 标签文字的字号。跟副标题同档 —— 它是个状态标记,不该比项目名还响。
const RUNNING_SIZE: f32 = 11.0;
/// 标签文字四周的内边距(左右各一份,上下各一份)。
const RUNNING_PAD: egui::Vec2 = egui::vec2(6.0, 2.0);

/// 一行的图标槽:左边缘 `ICON_X`、边长 `ICON_SIDE`、纵向居中。
///
/// **项目列(本文件)和启动页会话列(`launcher::sessions_column`)共用这一个
/// 函数**:三列并排时两边的图标和名字左沿必须对齐,各写一份几何迟早漂。
pub(crate) fn icon_slot(row: egui::Rect) -> egui::Rect {
    egui::Rect::from_center_size(
        egui::pos2(row.left() + ICON_X + ICON_SIDE / 2.0, row.center().y),
        egui::vec2(ICON_SIDE, ICON_SIDE),
    )
}

/// F266:亮灯行的底色。`t.ok` 压到极低不透明度 —— 再深就会跟选中态抢眼,
/// 而「右栏正在编辑的是哪一条」是项目管理器左栏的主信道。
///
/// **抽成函数**:透明度调一次就会被人反复调,而它是三处列表共用的。
pub fn lit_tint(t: &Theme) -> egui::Color32 {
    let c = theme::c32(t.ok);
    egui::Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 22)
}

/// F266:名称那一行还剩多宽。
///
/// **时间列和「正在跑」标签都要先扣掉**:不扣的话长项目名会一路铺到右边缘,
/// 把标签和时间整列挤出行外 —— 整条看不见,而且没有任何报错(时间列那条
/// 早就踩过一次,见下面 `time_w` 的注释)。
fn name_avail(text_avail: f32, time_w: f32, badge_w: f32) -> f32 {
    let mut left = text_avail - time_w - NAME_TIME_GAP;
    if badge_w > 0.0 {
        left -= badge_w + NAME_TIME_GAP;
    }
    left.max(0.0)
}

/// F340:备忘标记的图标边长。
const MEMO_SIDE: f32 = 12.0;
/// F340:备忘图标与条数数字之间的间隙。
const MEMO_GAP: f32 = 2.0;

/// F340:备忘标记的悬停文字,**新的在上**。没有备忘 = `None`(不画标记,
/// 也不出提示)。每条带相对创建时间,让「这条是什么时候写的」不用点进右栏。
pub fn memo_hover_text(p: &ProjectRecord, now: time::OffsetDateTime) -> Option<String> {
    if p.memos.is_empty() {
        return None;
    }
    let off = crate::localtime::offset();
    let lines: Vec<String> = p
        .memos
        .iter()
        .rev()
        .map(|m| {
            if m.created_at.is_empty() {
                m.text.clone()
            } else {
                format!(
                    "{}({})",
                    m.text,
                    crate::localtime::relative(&m.created_at, now, off)
                )
            }
        })
        .collect();
    Some(lines.join("\n"))
}

/// 画一行要的全部输入。
pub struct Row<'a> {
    pub project: &'a ProjectRecord,
    pub lamp: crate::project::Lamp,
    /// 用来把节点 id 解析成机器名。三处调用方手上都有全表。
    pub sessions: &'a [SessionRecord],
    /// 当前搜索词。空串 = 没在搜索,`segments` 会返回整段不高亮。
    pub query: &'a str,
    /// 这一行是不是右栏正在编辑的那个。只有项目管理器左栏会传 `true`。
    pub selected: bool,
    /// 「现在几点」。由调用方**一帧取一次**传进来 —— 每行各取一次
    /// `now_utc()` 等于每帧几十次系统调用,而这个项目为了空闲期的 CPU 花了
    /// 整整八个切片(F157~F183)。
    pub now: time::OffsetDateTime,
    /// 这是哪个列表(`"manager"` / `"launcher"` / `"pick"`)。
    ///
    /// **必须区分**:项目管理器是弹窗、启动页是 `CentralPanel`,同一个项目在
    /// 两处的行会算出同一个 egui id,交互互相打架。
    pub list: &'static str,
    /// F238:这一行的图标。由调用方用 [`crate::project::icon_for`] 解析好
    /// 传进来 —— 三处列表各解析一遍必然漂移。`None` = 项目没设、首选节点
    /// 也没有,槽位留空但**不收窄**(文字左边界恒定)。
    pub icon: Option<&'a mullion_store::IconSpec>,
    /// 图标底色。走 [`crate::project::icon_bg`],同源回落首选节点的节点色。
    pub icon_bg: Option<egui::Color32>,
    /// F297:这个项目正在拨号。右侧时间列换成 spinner +「连接中…」,
    /// 不画「正在跑」标签(避免抢地方)、也不接归档 hover。
    pub dialing: bool,
    /// F304:打开时按什么顺序试节点,由调用方用 [`crate::project::candidates`]
    /// 算好传进来。副标题写第一条的名字;不止一条时,悬停副标题列出全序。
    pub candidates: &'a [mullion_store::SessionId],
}

/// F297:「转圈 + 连接中…」,贴着行右边画。返回它占用的宽度(从行右边缘
/// 算起,含右侧留白 [`TEXT_RIGHT_PAD`])—— 调用方拿它当「时间列」宽度传给
/// [`name_avail`],不然长项目名会把它顶到行外。
///
/// **两处共用**(本文件的项目行、`launcher::sessions_column` 手绘的会话
/// 行):各写一份的话字号/spinner 半径/间距迟早漂移出两种转圈样式。
///
/// **不用 `ui.add(Spinner)`**:那会新分配一块占位矩形,跟本文件「先量整行
/// 矩形再手绘」的姿态冲突;`paint_at` 直接画在算好的矩形里,且它自己会在
/// `is_rect_visible` 时 `request_repaint`(T3:只在拨号在途时存在,不在拨
/// 时零额外重绘)。
pub(crate) fn paint_dialing(ui: &egui::Ui, rect: egui::Rect, t: &Theme) -> f32 {
    let label = "连接中…";
    let font = egui::FontId::proportional(SUB_SIZE);
    let g = ui
        .painter()
        .layout_no_wrap(label.into(), font, theme::c32(t.fg_muted));
    let right = rect.right() - TEXT_RIGHT_PAD;
    let text_pos = egui::pos2(right - g.size().x, rect.center().y - g.size().y / 2.0);
    let s = g.size().y;
    let spin = egui::Rect::from_min_size(
        egui::pos2(text_pos.x - s - 4.0, rect.center().y - s / 2.0),
        egui::vec2(s, s),
    );
    egui::Spinner::new().size(s).paint_at(ui, spin);
    ui.painter().galley(text_pos, g, theme::c32(t.fg_muted));
    // 与 `time_w`(时间文字自身宽度,不含 `TEXT_RIGHT_PAD`)同一基准,
    // 好直接喂给 `name_avail` —— 那边的 `text_avail` 已经先扣过一次
    // `TEXT_RIGHT_PAD`,两处都扣的话名字预算会凭空少一份。
    right - spin.left()
}

/// 一行的副标题:`目录 · 节点名`。
///
/// 节点名解析不出来(会话被别的实例删了、或项目还没勾节点)时**只显示目录**,
/// 不写「(未知)」一类占位:那句话对用户没有任何可操作性,而目录本身已经足以
/// 认出这是哪个活。
///
/// `candidates` 由调用方走 [`crate::project::candidates`] 算 —— 和 `plan_open`
/// 真拨号时用的是**同一个函数**。各写一份的话,列表上写着 A、点下去连的是 B。
pub fn subtitle(
    p: &ProjectRecord,
    sessions: &[SessionRecord],
    candidates: &[mullion_store::SessionId],
) -> String {
    let name = candidates
        .first()
        .and_then(|id| sessions.iter().find(|s| s.id == *id))
        .map(|s| s.identity.name.as_str());
    match name {
        Some(n) => format!("{} · {}", p.dir, n),
        None => p.dir.clone(),
    }
}

/// F245:这一行副标题最终画什么。
///
/// 默认是 [`subtitle`];但当某个查询词**只**在说明 / tmux 名里命中时,换成
/// 那段正文的片段(见 [`crate::project::hidden_hit_snippet`])。
///
/// 为什么必须有这一层:F245 让搜索收了说明和 tmux 名,而这两样**行上一个字
/// 都不显示**。不换的话,搜出来的行既没有高亮、也没有任何线索说明它凭什么
/// 出现 —— 那正是 F233 当初否掉「收 note」的理由,原样吃回去等于确认了它。
///
/// **只在「只有隐藏字段命中」时换**:普通搜索(打项目名)的行不该平白变样,
/// 目录和节点名比一段说明更能认出这是哪个活。
pub fn subtitle_for_query(
    p: &ProjectRecord,
    sessions: &[SessionRecord],
    candidates: &[mullion_store::SessionId],
    query: &str,
) -> String {
    crate::project::hidden_hit_snippet(p, sessions, query)
        .unwrap_or_else(|| subtitle(p, sessions, candidates))
}

/// F304:副标题悬停时的提示 —— 不止一条节点时才有,写明试的先后。
///
/// 解析不出名字的节点(被别的实例删了)跳过,不写占位。
pub fn candidates_hover_text(
    sessions: &[SessionRecord],
    candidates: &[mullion_store::SessionId],
) -> Option<String> {
    if candidates.len() < 2 {
        return None;
    }
    let names: Vec<&str> = candidates
        .iter()
        .filter_map(|id| sessions.iter().find(|s| s.id == *id))
        .map(|s| s.identity.name.as_str())
        .collect();
    Some(format!(
        "依次尝试:{}\n直连优先;前一条 3 秒连不上才换下一条",
        names.join(" → ")
    ))
}

/// 行尾那一列时间。
///
/// 从没打开过的说「从未打开」,不留空 —— 空白会被读成「这一列坏了」,而
/// 「从未打开」本身就是用户要的信息(尤其在按时间排序的列表里,它解释了这些
/// 行为什么都堆在最下面)。
pub fn time_text(p: &ProjectRecord, now: time::OffsetDateTime) -> String {
    // F257:归档态**短式** —— 只写「已归档」,不带相对时间。
    //
    // 这一列不是固定宽度,`show()` 里名字的可用宽度是
    // `text_avail - time_w - NAME_TIME_GAP`,时间列越宽,名字预算越小。实测
    // (真实 `egui::Context::run` 铺排量出来的像素宽,不是估的):
    // `"3 天前"` 30px,`"已归档 · 3 天前"` 70px,`"已归档"` 单独只有 33px。
    // 长式比裸相对时间多吃 40px 的名字预算 —— 在三处调用方里,`project_pick`
    // (pane 里的「切换项目」弹窗)的行宽随发起它的那块 pane 浮动,分屏窄到
    // 200 逻辑点是常见场景。用本文件测试模块 `name_glyph_count` 那套 harness
    // 实测:6 字项目名在 row_w=200 时,长式下在用态显示 6 字、归档态只剩 4 字;
    // 短式(当前实现)两态都是 6 字,打平。短式 33px 只比裸相对时间(30px)
    // 多 3px,对名字预算几乎没有额外挤压。完整的「归档于何时 + 最后打开于
    // 何时」挪进 [`archived_hover_text`],hover 才看,不占这一列的常驻宽度。
    if p.archived_at.is_some() {
        return "已归档".to_string();
    }
    match p.last_accessed_at.as_deref() {
        Some(s) => crate::localtime::relative(s, now, crate::localtime::offset()),
        None => "从未打开".to_string(),
    }
}

/// 归档行的 hover 提示:归档时刻 + 最后打开时间。
///
/// 短式时间列(见 [`time_text`])把这两条信息从常驻文字里拿掉了 ——
/// 但信息本身没有别的落点:`launcher` 和 `project_pick` 这两处调用方
/// 只有行、没有详情面板(`project_manager` 右栏表单还留着),不挪进 hover
/// 的话「最后打开」在这两处就彻底从界面上消失了。
pub fn archived_hover_text(p: &ProjectRecord, now: time::OffsetDateTime) -> String {
    let archived = p
        .archived_at
        .as_deref()
        .map(|at| crate::localtime::relative(at, now, crate::localtime::offset()))
        .unwrap_or_default();
    let opened = match p.last_accessed_at.as_deref() {
        Some(s) => format!(
            "最后打开 · {}",
            crate::localtime::relative(s, now, crate::localtime::offset())
        ),
        None => "从未打开".to_string(),
    };
    format!("已归档 · {archived}\n{opened}")
}

/// 一盏灯长什么样、以及它是什么意思。
///
/// 颜色**不承担区分职责**,形状才是:实心/空心/带点各不相同。色觉障碍、以及
/// 深色底上绿灰难辨的情况下,这盏灯仍然读得出来。**不写字符**:●/○/◐ 都在
/// GBK 外,egui 的两级字体链画不出来就是豆腐块,而那在 Linux 开发机上多半是
/// 正常的(T9)。
fn lamp_look(
    lamp: crate::project::Lamp,
    t: &Theme,
) -> (
    crate::ui::icon::Glyph,
    mullion_term::snapshot::Rgb,
    &'static str,
) {
    use crate::project::Lamp;
    use crate::ui::icon::Glyph;
    match lamp {
        Lamp::Lit => (
            Glyph::LampLit,
            t.ok,
            "正在跑:有终端接在这个项目的 tmux 会话上",
        ),
        Lamp::Dark => (
            Glyph::LampDark,
            t.fg_muted,
            "没在跑:本机所有终端都已上报,没有一个接在它上面",
        ),
        Lamp::Unknown => (
            Glyph::LampUnknown,
            t.warn,
            "还不确定:有终端还没上报过状态,它可能正接在这个项目上",
        ),
    }
}

/// 一行的交互 id。**按项目主键 + 列表名推**,不用自动 id:自动 id 由控件在
/// `Ui` 里的出现次序算出来,测试要点某一行就只能猜坐标。带上 `list` 是因为
/// 同一个项目会同时出现在三处列表里,共用一个 id 的话 egui 会认成同一个控件。
pub fn row_id(list: &'static str, id: ProjectId) -> egui::Id {
    egui::Id::new(("project_row", list, id.0))
}

/// 画一行,返回它的 `Response`。调用方自己判 `clicked()`。
pub fn show(ui: &mut egui::Ui, t: &Theme, row: &Row) -> egui::Response {
    let w = ui.available_width();
    // 先占整行矩形再 `interact`:靠里面某个 label 的 `sense` 的话,只有字上那
    // 几十个像素点得中 —— F141 那条「侧栏本地栏一行都点不中」就是这么来的,
    // 而它的症状**完全静默**:界面画得好好的,点了没反应。
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, ROW_H), egui::Sense::hover());
    let id = row_id(row.list, row.project.id);
    let resp = ui.interact(rect, id, egui::Sense::click());
    // F297:在拨的行点了不理,不给「可点」手型。
    if resp.hovered() && !row.dialing {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    // 自绘的行在 accesskit 树里是个没名字的空节点 —— 补一个名字,给屏幕阅读器
    // 和 F100 的自动候选用(同 `icon_button` / `lamp_dot` 的理由)。**在早退
    // 之前登记**:滚出可视区的行不画,但它仍然是个存在的部件。
    let label = row.project.name.clone();
    resp.widget_info(move || egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
    if !ui.is_rect_visible(rect) {
        return resp;
    }

    // F266:亮灯行的底色。**画在 `row_bg` 之前**(垫在最下面)—— 反过来的话
    // 「正在跑」这层会盖在选中态上,用户就分不出右栏正在编辑的是哪一条。
    if row.lamp == crate::project::Lamp::Lit {
        ui.painter().rect_filled(rect, 4.0, lit_tint(t));
    }
    // F364:选中态走 F150 那份 accent 底 + 竖条(原先的 `sunken_bg` 与面板底、
    // 悬停灰太近,用户实报「高亮不明显」)。**不改 `row_bg` 本身**:会话管理器
    // 列表共用它,且有「选中 = sunken_bg」的断言。悬停仍走 `row_bg` 的灰,
    // 与键盘高亮分得开。
    if row.selected {
        theme::paint_selected_row(ui.painter(), rect, t);
    } else if let Some(bg) =
        crate::ui::session_manager::list::row_bg(false, resp.hovered(), None, t)
    {
        ui.painter().rect_filled(rect, 4.0, bg);
    }

    let p = ui.painter();

    // 灯。形状与含义见 `lamp_look`。
    let side = ROW_H * 0.28;
    let dot = egui::Rect::from_center_size(
        egui::pos2(rect.left() + LAMP_X, rect.center().y),
        egui::vec2(side, side),
    );
    let (glyph, color, tip) = lamp_look(row.lamp, t);
    p.extend(crate::ui::icon::shapes(
        dot,
        glyph,
        egui::Stroke::new(1.4, theme::c32(color)),
    ));
    // 三态各配一句话。「未知」尤其需要说明 —— 一个既不亮也不灭的圈,不解释的话
    // 用户只会当它坏了(F224 定的)。
    //
    // 手画 tooltip、**不新建部件**:在灯上再 `interact` 一次会跟整行那个判定
    // 矩形重叠,而整行可点是这一行存在的理由(F141)。
    if resp.hovered()
        && ui
            .ctx()
            .pointer_latest_pos()
            .is_some_and(|q| dot.expand(4.0).contains(q))
    {
        egui::show_tooltip_at_pointer(ui.ctx(), ui.layer_id(), id.with("lamp"), |ui| {
            ui.label(tip);
        });
    }

    // 图标(F238)。**画在灯之后、文字之前**:槽位固定,有就画、没有就空着。
    if let Some(icon) = row.icon {
        crate::ui::badge::paint_icon(p, icon_slot(rect), icon, row.icon_bg);
    }

    let text_left = rect.left() + TEXT_X;
    let text_avail = (rect.right() - TEXT_RIGHT_PAD - text_left).max(0.0);

    // F297:在拨的行,时间列整块换成「转圈 + 连接中…」——不画时间、
    // 不画「正在跑」标签(避免跟转圈抢地方)、也不接归档 hover。
    let (time_w, badge_w) = if row.dialing {
        (paint_dialing(ui, rect, t), 0.0)
    } else {
        // 时间先量宽度:名称的可用宽度要**先**扣掉它。不扣的话长项目名会一路
        // 截断到右边缘,把时间整列挤出行外 —— 整条看不见,而且没有任何报错。
        let time = time_text(row.project, row.now);
        let time_galley = p.layout_no_wrap(
            time,
            egui::FontId::proportional(SUB_SIZE),
            theme::c32(t.fg_muted),
        );
        let time_w = time_galley.size().x;
        let time_pos = egui::pos2(
            rect.right() - TEXT_RIGHT_PAD - time_w,
            rect.top() + NAME_TOP + (NAME_SIZE - SUB_SIZE) / 2.0,
        );
        let time_rect = egui::Rect::from_min_size(time_pos, time_galley.size());
        p.galley(time_pos, time_galley, theme::c32(t.fg_muted));

        // F266:「正在跑」标签。**右对齐贴着时间列**,不跟在名字后面 ——
        // 名字是截断过的,画完拿不回它的实际宽度,跟在后面就只能猜位置。
        let badge = (row.lamp == crate::project::Lamp::Lit).then(|| {
            p.layout_no_wrap(
                RUNNING_LABEL.to_string(),
                egui::FontId::proportional(RUNNING_SIZE),
                theme::c32(t.ok),
            )
        });
        let badge_w = badge
            .as_ref()
            .map_or(0.0, |g| g.size().x + 2.0 * RUNNING_PAD.x);
        if let Some(g) = badge {
            let size = g.size() + 2.0 * RUNNING_PAD;
            let pill = egui::Rect::from_min_size(
                egui::pos2(
                    rect.right() - TEXT_RIGHT_PAD - time_w - NAME_TIME_GAP - size.x,
                    rect.top() + NAME_TOP + (NAME_SIZE - g.size().y) / 2.0 - RUNNING_PAD.y,
                ),
                size,
            );
            p.rect_filled(pill, 3.0, lit_tint(t));
            p.galley(pill.min + RUNNING_PAD, g, theme::c32(t.ok));
        }

        // 归档行的完整时间信息(归档于何时 + 最后打开于何时)挂在时间列这一
        // 小块上,不挂整行:整行的 hover 已经被灯占了(见上面 `resp.hovered()`
        // 那处 `lamp` tooltip),两个 tooltip 抢同一块热区会互相打架。挂载点
        // 只在 `time_rect` 而不是整行,判定精确到用户视线真正落的那几个字上。
        if row.project.archived_at.is_some()
            && resp.hovered()
            && ui
                .ctx()
                .pointer_latest_pos()
                .is_some_and(|q| time_rect.expand(4.0).contains(q))
        {
            egui::show_tooltip_at_pointer(ui.ctx(), ui.layer_id(), id.with("time"), |ui| {
                ui.label(archived_hover_text(row.project, row.now));
            });
        }
        (time_w, badge_w)
    };

    // F340:备忘标记。贴在「正在跑」标签(没有则时间列)的左边;宽度要一并从
    // 名字预算里扣掉,否则长项目名会把它盖住(同标签那条的教训)。没有备忘的
    // 行零变化 —— 这是「有/无备忘一眼能分」的全部前提。
    let memo_w = if row.project.memos.is_empty() {
        0.0
    } else {
        let count = row.project.memos.len();
        let num = (count >= 2).then(|| {
            p.layout_no_wrap(
                count.to_string(),
                egui::FontId::proportional(SUB_SIZE),
                theme::c32(t.fg_muted),
            )
        });
        let w = MEMO_SIDE + num.as_ref().map_or(0.0, |g| MEMO_GAP + g.size().x);
        let right = rect.right()
            - TEXT_RIGHT_PAD
            - time_w
            - NAME_TIME_GAP
            - if badge_w > 0.0 {
                badge_w + NAME_TIME_GAP
            } else {
                0.0
            };
        let cy = rect.top() + NAME_TOP + NAME_SIZE / 2.0;
        let icon_rect = egui::Rect::from_min_size(
            egui::pos2(right - w, cy - MEMO_SIDE / 2.0),
            egui::vec2(MEMO_SIDE, MEMO_SIDE),
        );
        p.extend(crate::ui::icon::shapes(
            icon_rect,
            crate::ui::icon::Glyph::Memo,
            egui::Stroke::new(1.2, theme::c32(t.fg_muted)),
        ));
        if let Some(g) = num {
            let pos = egui::pos2(icon_rect.right() + MEMO_GAP, cy - g.size().y / 2.0);
            p.galley(pos, g, theme::c32(t.fg_muted));
        }
        // 悬停只圈图标 + 数字这一小块,同灯/时间列的理由:整行 hover 已被占。
        let hot =
            egui::Rect::from_min_max(icon_rect.min, egui::pos2(right, icon_rect.max.y)).expand(4.0);
        if resp.hovered()
            && ui
                .ctx()
                .pointer_latest_pos()
                .is_some_and(|q| hot.contains(q))
        {
            if let Some(tip) = memo_hover_text(row.project, row.now) {
                egui::show_tooltip_at_pointer(ui.ctx(), ui.layer_id(), id.with("memo"), |ui| {
                    ui.label(tip);
                });
            }
        }
        w
    };
    let badge_w = if memo_w > 0.0 {
        // 标记与标签并排时,两者之间也要一份间隙。
        badge_w + memo_w + if badge_w > 0.0 { NAME_TIME_GAP } else { 0.0 }
    } else {
        badge_w
    };

    // 名称和副标题都过命中着色。副标题里就是目录和节点名 —— 搜「web01」命中的
    // 正是那里,不标出来的话用户完全不知道这一行为什么会出现。
    crate::ui::session_manager::list::paint_highlighted(
        p,
        egui::pos2(text_left, rect.top() + NAME_TOP),
        &row.project.name,
        row.query,
        egui::FontId::proportional(NAME_SIZE),
        theme::c32(t.fg_strong),
        t,
        name_avail(text_avail, time_w, badge_w),
    );
    crate::ui::session_manager::list::paint_highlighted(
        p,
        egui::pos2(text_left, rect.top() + SUB_TOP),
        &subtitle_for_query(row.project, row.sessions, row.candidates, row.query),
        row.query,
        egui::FontId::proportional(SUB_SIZE),
        theme::c32(t.fg_muted),
        t,
        text_avail,
    );
    // F304:节点先后挂在副标题这一条上 —— 整行 hover 已经给了灯、时间列给了
    // 归档提示,同一个理由:热区只圈用户视线真正落的那几个字。
    let sub_rect = egui::Rect::from_min_size(
        egui::pos2(text_left, rect.top() + SUB_TOP),
        egui::vec2(text_avail, SUB_SIZE + 4.0),
    );
    if resp.hovered()
        && ui
            .ctx()
            .pointer_latest_pos()
            .is_some_and(|q| sub_rect.contains(q))
    {
        if let Some(tip) = candidates_hover_text(row.sessions, row.candidates) {
            egui::show_tooltip_at_pointer(ui.ctx(), ui.layer_id(), id.with("nodes"), |ui| {
                ui.label(tip);
            });
        }
    }

    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use mullion_store::{ProjectId, Protocol, SessionId};

    fn proj(id: u64, name: &str, dir: &str, accessed: Option<&str>) -> ProjectRecord {
        ProjectRecord {
            id: ProjectId(id),
            name: name.into(),
            note: String::new(),
            nodes: vec![SessionId(7)],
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

    fn sess(id: u64, name: &str) -> SessionRecord {
        SessionRecord {
            id: SessionId(id),
            modified_at: "t".into(),
            identity: mullion_store::Identity {
                name: name.into(),
                note: String::new(),
                group_id: None,
                tags: Vec::new(),
            },
            connection: mullion_store::Connection {
                host: "h".into(),
                port: 22,
                protocol: Protocol::Ssh,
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

    fn now() -> time::OffsetDateTime {
        time::OffsetDateTime::parse(
            "2026-09-08T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .expect("测试基准时间写错了")
    }

    const SCREEN_W: f32 = 600.0;

    /// 一行必须同时说清**在哪台机器上的哪个目录** —— 只有项目名的话,
    /// 「api」和「api(测试机)」这种命名在列表里根本分不出来。
    #[test]
    fn a_row_names_both_the_directory_and_the_node_it_will_dial() {
        let s = vec![sess(7, "web01")];
        assert_eq!(
            subtitle(&proj(1, "接口", "/srv/api", None), &s, &[SessionId(7)]),
            "/srv/api · web01"
        );
    }

    /// 节点解析不出来(会话被别的实例删了)只显示目录,**不写占位文字**。
    #[test]
    fn a_row_whose_node_is_gone_still_says_which_directory_it_is() {
        assert_eq!(
            subtitle(&proj(1, "接口", "/srv/api", None), &[], &[SessionId(7)]),
            "/srv/api"
        );
    }

    /// 从没打开过的行要说「从未打开」,不能留空 —— 空白会被读成「这一列坏了」,
    /// 而「从未打开」本身就是用户要的信息。
    ///
    /// 自证会变红:把 `None` 那一臂改成 `String::new()`。
    #[test]
    fn a_project_that_was_never_opened_says_so_instead_of_leaving_a_blank() {
        assert_eq!(
            time_text(&proj(1, "接口", "/srv/api", None), now()),
            "从未打开"
        );
    }

    #[test]
    fn a_project_opened_this_morning_shows_a_relative_time() {
        let p = proj(1, "接口", "/srv/api", Some("2026-09-08T09:00:00Z"));
        assert_eq!(time_text(&p, now()), "3 小时前");
    }

    /// F257:归档项目的时间列要一眼看得见「已归档」。
    ///
    /// 搜索穿透两态之后,结果里会混着在用的和归档的 —— 不标的话用户点开一个
    /// 归档项目却不知道它是归档的,而「为什么它在列表里」这个问题没人回答。
    ///
    /// 短式(不带相对时间):实测「已归档 · 3 天前」70px、「已归档」单独
    /// 33px —— 长式比裸相对时间(30px)多吃 40px 的名字预算,在 `project_pick`
    /// 那种行宽随分屏浮动的弹窗里,窄到 200 点时 6 字名字可见字数从 6 掉到 4
    /// (见下面 `narrow_row_does_not_truncate_the_archived_name_more_than_the_active_one`
    /// 的实测记录)。完整信息挪进 [`archived_hover_text`](见下面
    /// `the_archived_hover_shows_when_it_was_archived_not_when_it_was_opened`)。
    ///
    /// 自证会变红:把 `time_text` 里的归档分支删掉。
    #[test]
    fn an_archived_project_says_so_in_the_time_column() {
        let now = time::OffsetDateTime::parse(
            "2026-09-11T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
        let mut p = proj(1, "老活", "/data/old", Some("2026-09-01T00:00:00Z"));
        assert!(!time_text(&p, now).contains("归档"), "在用的项目不该说归档");
        p.archived_at = Some("2026-09-10T12:00:00Z".into());
        let s = time_text(&p, now);
        assert!(s.starts_with("已归档"), "归档态要一眼看得见:{s}");
    }

    /// 归档态的「归档于」取的是**归档时间**,不是最后打开时间 —— 两者在这条
    /// 判据里被造成不同的相对档位,取错会红。
    ///
    /// F257 挪窝:短式时间列(`time_text`)不再带相对时间,这条判据原来钉的
    /// 「时间列里的相对时间取归档时间不取最后打开时间」现在没有落点了 ——
    /// 完整的两段时间挪进了 [`archived_hover_text`],判据跟着挪过去:
    /// hover 文本里「已归档 · …」那一段要对应 `archived_at`,不能混进
    /// `last_accessed_at` 的相对档位。
    #[test]
    fn the_archived_hover_shows_when_it_was_archived_not_when_it_was_opened() {
        let now = time::OffsetDateTime::parse(
            "2026-09-11T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();
        let mut p = proj(1, "老活", "/data/old", Some("2026-01-01T00:00:00Z"));
        p.archived_at = Some("2026-09-11T11:00:00Z".into());
        let s = archived_hover_text(&p, now);
        let opened =
            crate::localtime::relative("2026-01-01T00:00:00Z", now, crate::localtime::offset());
        let archived_line = s.lines().next().unwrap_or_default();
        assert!(
            !archived_line.contains(&opened),
            "「已归档」那一行取成了最后打开时间:{s}"
        );
        assert!(
            s.contains("最后打开"),
            "最后打开时间被短式挤掉之后应该挪进 hover,而不是彻底消失:{s}"
        );
    }

    /// **整行**可点,不是只有那几个字可点。
    ///
    /// 列表里一行有一大片空白(名字右边到时间列之间),用户瞄准的是「那一条」,
    /// 落点几乎不可能正好在字上。F141 那条「侧栏本地栏一行都点不中」就是判定
    /// 矩形只罩住了内容 —— 症状**完全静默**:界面画得好好的,点了没反应。
    ///
    /// 自证会变红:把 `show` 里 `ui.interact(rect, ..)` 的矩形换成
    /// `egui::Rect::from_min_size(rect.min, egui::vec2(60.0, ROW_H))`。
    #[test]
    fn the_whole_row_is_clickable_not_just_the_name() {
        assert!(
            clicked_at(0.85),
            "点在行的右半边没反应 —— 判定矩形没罩住整行"
        );
        assert!(clicked_at(0.1), "点在行的左端没反应");
    }

    /// 跑两帧,在**行占位区**宽度的 `frac` 处点一下,返回是否点中。
    ///
    /// **落点必须从 `show` 调用之前的可用区算,不能从它返回的 `Response.rect`
    /// 算。** 后者就是判定矩形本身:判定矩形一缩小,落点按比例跟着缩小,永远
    /// 命中 —— 这条守护会变成恒绿。这不是假设,是本切片实测到的:第一版就是
    /// 那么写的,把 `ui.interact` 的矩形砍成 60px 宽,测试照样全绿。
    ///
    /// **两帧**:`CentralPanel` 首帧只记 `Shape::Noop`,布局矩形要下一帧才稳。
    fn clicked_at(frac: f32) -> bool {
        let t = crate::theme::MULLION_DARK;
        let ctx = egui::Context::default();
        let p = proj(3, "接口", "/srv/api", None);
        let ss = vec![sess(7, "web01")];
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(SCREEN_W, 400.0));
        let base = || egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let row = || Row {
            project: &p,
            lamp: crate::project::Lamp::Unknown,
            sessions: &ss,
            query: "",
            selected: false,
            now: now(),
            list: "test",
            icon: None,
            icon_bg: None,
            dialing: false,
            candidates: &[SessionId(7)],
        };
        // 这一行**应该**占住的地方:光标位置 + 整条可用宽 + `ROW_H`。
        let mut slot = egui::Rect::NOTHING;
        for _ in 0..2 {
            let _ = ctx.run(base(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    slot = egui::Rect::from_min_size(
                        ui.next_widget_position(),
                        egui::vec2(ui.available_width(), ROW_H),
                    );
                    let _ = show(ui, &t, &row());
                });
            });
        }
        let pos = egui::pos2(slot.left() + slot.width() * frac, slot.center().y);
        let mut input = base();
        input.events.push(egui::Event::PointerMoved(pos));
        for pressed in [true, false] {
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
        let mut hit = false;
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                hit = show(ui, &t, &row()).clicked();
            });
        });
        hit
    }

    /// 搜索命中的片段要染成 accent。**过滤了却标不出命中在哪,用户会以为搜索
    /// 坏了**(走查 22 的原话)—— 尤其在项目列表里,搜「web01」命中的是副标题
    /// 里的节点名,不标出来的话这一行为什么会出现完全没线索。
    ///
    /// 判据是「画出来的文字里有 accent 色的那一段」,不是「调用了
    /// `paint_highlighted`」—— 后者是读源码,换个函数名就恒绿。
    ///
    /// 自证会变红:把两处 `paint_highlighted` 的 `row.query` 实参换成 `""`。
    #[test]
    fn the_matching_piece_is_tinted_so_the_user_can_see_why_this_row_showed_up() {
        let t = crate::theme::MULLION_DARK;
        let accent = crate::theme::c32(t.accent);
        let ctx = egui::Context::default();
        let p = proj(3, "接口", "/srv/api", None);
        let ss = vec![sess(7, "web01")];
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(SCREEN_W, 400.0));
        let mut shapes = Vec::new();
        for _ in 0..2 {
            shapes = ctx
                .run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            show(
                                ui,
                                &t,
                                &Row {
                                    project: &p,
                                    lamp: crate::project::Lamp::Unknown,
                                    sessions: &ss,
                                    query: "web01",
                                    selected: false,
                                    now: now(),
                                    list: "test",
                                    icon: None,
                                    icon_bg: None,
                                    dialing: false,
                                    candidates: &[SessionId(7)],
                                },
                            );
                        });
                    },
                )
                .shapes;
        }
        assert!(
            shapes.iter().any(|cs| has_accent_text(&cs.shape, accent)),
            "命中「web01」的那一段没有染成 accent —— 用户看不出这一行为什么会出现"
        );
    }

    /// 这堆 shape 里有没有一段用 accent 色画的文字。
    ///
    /// `Shape::Text` 的每个 section 各带自己的 `format.color`,所以要下钻到
    /// `galley.job.sections` —— 只看 `TextShape` 顶层那个 `fallback_color` 的话,
    /// 分段着色的命中色根本不在那里。
    fn has_accent_text(shape: &egui::Shape, accent: egui::Color32) -> bool {
        match shape {
            egui::Shape::Vec(v) => v.iter().any(|s| has_accent_text(s, accent)),
            egui::Shape::Text(ts) => ts
                .galley
                .job
                .sections
                .iter()
                .any(|s| s.format.color == accent),
            _ => false,
        }
    }

    /// F245:只命中说明时,副标题换成那段说明的片段;否则照旧是「目录 · 节点名」。
    #[test]
    fn the_subtitle_falls_back_to_the_note_only_when_nothing_visible_matched() {
        let ss = vec![sess(7, "web01")];
        let mut p = proj(1, "proj-7", "/srv/api", None);
        p.note = "每天凌晨跑爬虫".into();
        assert!(
            subtitle_for_query(&p, &ss, &[SessionId(7)], "爬虫").contains("爬虫"),
            "只命中说明,副标题该换成说明片段"
        );
        assert_eq!(
            subtitle_for_query(&p, &ss, &[SessionId(7)], "web01"),
            "/srv/api · web01",
            "命中的是节点名,副标题不该变样"
        );
        assert_eq!(
            subtitle_for_query(&p, &ss, &[SessionId(7)], ""),
            "/srv/api · web01",
            "没在搜索时副标题不该变样"
        );
    }

    /// F245:**行上真的画出了**那段说明片段。
    ///
    /// 判据是「画出来的文字里有说明的正文」,不是「`show` 里调了
    /// `subtitle_for_query`」—— 后者是读源码,换个函数名就恒绿。这条守的正是
    /// 「纯函数测得扎实、接线没人看着」那类缺口。
    ///
    /// 自证会变红:把 `show` 里的 `subtitle_for_query(row.project, row.sessions,
    /// row.query)` 换回 `subtitle(row.project, row.sessions)`。
    #[test]
    fn a_row_that_only_matched_the_note_actually_paints_the_note() {
        let mut p = proj(3, "proj-7", "/srv/api", None);
        p.note = "每天凌晨跑爬虫".into();
        let painted = painted_text(&p, "爬虫");
        assert!(
            painted.iter().any(|s| s.contains("爬虫")),
            "行上没画出说明片段,用户看不出这一行凭什么出现:{painted:?}"
        );
    }

    /// 跑两帧,收集这一行画出来的全部文字。
    fn painted_text(p: &ProjectRecord, query: &str) -> Vec<String> {
        let t = crate::theme::MULLION_DARK;
        let ctx = egui::Context::default();
        let ss = vec![sess(7, "web01")];
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(SCREEN_W, 400.0));
        let mut out = Vec::new();
        for _ in 0..2 {
            out = ctx
                .run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            show(
                                ui,
                                &t,
                                &Row {
                                    project: p,
                                    lamp: crate::project::Lamp::Unknown,
                                    sessions: &ss,
                                    query,
                                    selected: false,
                                    now: now(),
                                    list: "test",
                                    icon: None,
                                    icon_bg: None,
                                    dialing: false,
                                    candidates: &[SessionId(7)],
                                },
                            );
                        });
                    },
                )
                .shapes;
        }
        let mut texts = Vec::new();
        fn walk(s: &egui::Shape, out: &mut Vec<String>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(ts) => out.push(ts.galley.job.text.clone()),
                _ => {}
            }
        }
        out.iter().for_each(|cs| walk(&cs.shape, &mut texts));
        texts
    }

    /// 三盏灯各自有一句**互不相同**的说明。
    ///
    /// 「未知」尤其需要它:一个既不亮也不灭的圈,不解释的话用户只会当它坏了
    /// (F224 定的)。这条判据钉的是「说明还在、且三态确实说的是三件事」——
    /// 原来那份说明挂在 `project_manager::lamp_dot` 上,换成共享行的时候差点
    /// 连着那个函数一起被删掉,而丢了它**画面上完全看不出来**。
    ///
    /// 自证会变红:把任意两臂的 tip 写成同一句。
    #[test]
    fn all_three_lamps_explain_themselves_differently() {
        use crate::project::Lamp;
        let t = &crate::theme::MULLION_DARK;
        let tips: Vec<&str> = [Lamp::Lit, Lamp::Dark, Lamp::Unknown]
            .into_iter()
            .map(|l| lamp_look(l, t).2)
            .collect();
        assert!(
            tips.iter().all(|s| !s.is_empty()),
            "有一盏灯没有说明:{tips:?}"
        );
        let uniq: std::collections::BTreeSet<_> = tips.iter().collect();
        assert_eq!(uniq.len(), 3, "三态的说明重了:{tips:?}");
    }

    // ---- F238:图标 --------------------------------------------------------

    /// F238:行上真的画出了那张图。
    ///
    /// 判据是「画面上出现了一张 `Shape::Mesh` 且纹理不是字体图集」,不是
    /// 「调用了 `paint_icon`」—— 后者是读源码,换个函数名就恒绿。
    ///
    /// 自证会变红:把 `show` 里那段 `paint_icon` 删掉;或把 `ICON_SIDE`
    /// 改成 `0.0`(矩形退化,`paint_icon` 走降级不画)。
    #[test]
    fn a_row_paints_the_icon_it_was_given() {
        assert!(
            has_image(&row_shapes(Some(&test_ico()))),
            "给了图标却一张图都没画出来"
        );
        assert!(!has_image(&row_shapes(None)), "没给图标却凭空画了一张图");
    }

    /// 有图标没图标的行,**文字左边界必须一样** —— 两种行混在一列里,
    /// 名字左右错开 30 点比缺一张图难看得多(同灯槽那条恒定判据)。
    ///
    /// 自证会变红:把 `show` 里的 `text_left` 改成
    /// `rect.left() + if row.icon.is_some() { TEXT_X } else { LAMP_X + 12.0 }`。
    #[test]
    fn the_text_starts_at_the_same_x_whether_or_not_there_is_an_icon() {
        let with = first_text_x(&row_shapes(Some(&test_ico())));
        let without = first_text_x(&row_shapes(None));
        assert_eq!(
            with, without,
            "有图标/没图标两种行的文字左边界不一样:{with:?} vs {without:?}"
        );
    }

    fn test_ico() -> mullion_store::IconSpec {
        // 一张真 ico:`paint_icon` 会先解码,解不开就整段不画,
        // 拿假 base64 的话这条测试会因为「解码失败」而假红。
        mullion_store::IconSpec {
            kind: mullion_store::IconKind::Ico,
            value: crate::ui::ico::import(&crate::ui::ico::tests_support::solid_ico(
                32,
                [255, 0, 0, 255],
            ))
            .expect("测试用 ico 应能导入"),
            bg: None,
        }
    }

    /// 跑两帧,返回这一行画出来的全部 shape。
    fn row_shapes(icon: Option<&mullion_store::IconSpec>) -> Vec<egui::epaint::ClippedShape> {
        row_shapes_with(icon, crate::project::Lamp::Unknown)
    }

    /// 同 `row_shapes`,但指定灯的档位(F266)。
    fn row_shapes_with(
        icon: Option<&mullion_store::IconSpec>,
        lamp: crate::project::Lamp,
    ) -> Vec<egui::epaint::ClippedShape> {
        row_shapes_sel(icon, lamp, false)
    }

    /// 同 `row_shapes_with`,但指定是否选中(F364)。
    fn row_shapes_sel(
        icon: Option<&mullion_store::IconSpec>,
        lamp: crate::project::Lamp,
        selected: bool,
    ) -> Vec<egui::epaint::ClippedShape> {
        let t = crate::theme::MULLION_DARK;
        let ctx = egui::Context::default();
        let p = proj(3, "接口", "/srv/api", None);
        let ss = vec![sess(7, "web01")];
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(SCREEN_W, 400.0));
        let mut out = Vec::new();
        for _ in 0..2 {
            out = ctx
                .run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            show(
                                ui,
                                &t,
                                &Row {
                                    project: &p,
                                    lamp,
                                    sessions: &ss,
                                    query: "",
                                    selected,
                                    now: now(),
                                    list: "test",
                                    icon,
                                    icon_bg: None,
                                    dialing: false,
                                    candidates: &[SessionId(7)],
                                },
                            );
                        });
                    },
                )
                .shapes;
        }
        out
    }

    fn has_image(shapes: &[egui::epaint::ClippedShape]) -> bool {
        shapes.iter().any(|cs| contains_image(&cs.shape))
    }

    fn contains_image(s: &egui::Shape) -> bool {
        match s {
            egui::Shape::Vec(v) => v.iter().any(contains_image),
            // 「有面积」这一半不是凑数:`paint_icon` 对退化矩形没有 early-return,
            // 边长 0 的槽照样发出一个带真纹理的 `Mesh` —— 只判纹理的话,把
            // `ICON_SIDE` 改成 0 这条变异杀不掉(实测过),而画面上一张图都看不见。
            egui::Shape::Mesh(m) => {
                let b = m.calc_bounds();
                m.texture_id != egui::TextureId::default() && b.width() > 0.0 && b.height() > 0.0
            }
            _ => false,
        }
    }

    /// 这一行第一段文字的左边界 x。
    fn first_text_x(shapes: &[egui::epaint::ClippedShape]) -> Option<u32> {
        fn walk(s: &egui::Shape, out: &mut Vec<f32>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(ts) => out.push(ts.pos.x),
                _ => {}
            }
        }
        let mut xs = Vec::new();
        shapes.iter().for_each(|cs| walk(&cs.shape, &mut xs));
        // 时间列在最右,名称/副标题在左 —— 取最小的那个就是文字左边界。
        xs.into_iter().map(|x| x.round() as u32).min()
    }

    // ---- F266:「正在跑」看得见 --------------------------------------------

    /// F266:亮灯的行写「正在跑」,不亮的行一个字都不写。
    ///
    /// 用户实报:灯就是一个十几像素的小形状,**根本没注意到**。
    ///
    /// **「灭」和「未知」两态都要断**:只断「灭」的话,一个
    /// `lamp != Dark` 的实现照样过 —— 而「未知」是最常见的那一态(有 pane
    /// 还没上报),它要是也写「正在跑」,这个标签就成了谎话。
    ///
    /// 自证会变红:把 `show` 里那个 `(row.lamp == Lamp::Lit).then(..)` 的
    /// 判据改成 `true`,或整段删掉。
    #[test]
    fn only_a_lit_row_says_it_is_running() {
        use crate::project::Lamp;
        assert!(
            texts_of(&row_shapes_with(None, Lamp::Lit)).contains(&RUNNING_LABEL.to_string()),
            "亮灯的行没写「{RUNNING_LABEL}」—— 灯太小,用户看不见"
        );
        for lamp in [Lamp::Dark, Lamp::Unknown] {
            assert!(
                !texts_of(&row_shapes_with(None, lamp)).contains(&RUNNING_LABEL.to_string()),
                "{lamp:?} 的行也写了「{RUNNING_LABEL}」—— 这个标签就成了谎话"
            );
        }
    }

    /// F266:标签的宽度**真的从名字的预算里扣了**。
    ///
    /// 这条扎的是接线:`name_avail` 那条纯函数测得再扎实,`show` 里把
    /// `badge_w` 传成 `0.0` 也一个字都不会变红,而症状是长项目名把标签和
    /// 时间整列挤出行外 —— 整条看不见,且没有任何报错(时间列那条早踩过一次,
    /// 见 `narrow_row_does_not_truncate_the_archived_name_more_than_the_active_one`)。
    ///
    /// 自证会变红:把 `show` 里传给 `name_avail` 的 `badge_w` 改成 `0.0`。
    #[test]
    fn the_running_badge_takes_its_width_out_of_the_name_budget() {
        const NAME: &str = "接口服务测试项目"; // 8 个汉字,窄行下必被截
        const ROW_W: f32 = 200.0;
        let dark = name_glyph_count(ROW_W, false, NAME, crate::project::Lamp::Dark);
        let lit = name_glyph_count(ROW_W, false, NAME, crate::project::Lamp::Lit);
        assert!(
            lit < dark,
            "亮灯行的名字可见 {lit} 字、不亮的 {dark} 字 —— 标签的宽度没从名字预算里扣"
        );
    }

    /// F266:预算函数本身。没标签时与原来逐字等价(`text_avail - time_w -
    /// NAME_TIME_GAP`),有标签时再扣一份标签宽 + 一份间隙;且**永不为负**
    /// —— 负数传给 `paint_highlighted` 会让整段名字消失。
    ///
    /// 自证会变红:把 `name_avail` 里的 `if badge_w > 0.0` 整块删掉。
    #[test]
    fn the_name_budget_subtracts_the_badge_and_never_goes_negative() {
        assert_eq!(name_avail(300.0, 40.0, 0.0), 300.0 - 40.0 - NAME_TIME_GAP);
        assert_eq!(
            name_avail(300.0, 40.0, 30.0),
            300.0 - 40.0 - NAME_TIME_GAP - 30.0 - NAME_TIME_GAP
        );
        assert_eq!(name_avail(10.0, 40.0, 30.0), 0.0, "预算算成了负数");
    }

    /// F266:亮灯的行**整行**垫一层底色,不亮的行不垫。
    ///
    /// 判据是「有一块 `lit_tint` 色的填充矩形,宽度跟整行一样宽」——
    /// 只判颜色的话,标签那颗药丸用的是同一个色,把整行底色那句删掉也杀不掉。
    ///
    /// 自证会变红:把 `show` 里 `if row.lamp == Lamp::Lit { rect_filled(..) }`
    /// 那句删掉。
    #[test]
    fn a_lit_row_is_tinted_across_its_whole_width() {
        use crate::project::Lamp;
        let tint = lit_tint(&crate::theme::MULLION_DARK);
        let wide = |shapes: &[egui::epaint::ClippedShape]| {
            fn walk(s: &egui::Shape, out: &mut Vec<(egui::Color32, f32)>) {
                match s {
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                    egui::Shape::Rect(r) => out.push((r.fill, r.rect.width())),
                    _ => {}
                }
            }
            let mut rects = Vec::new();
            shapes.iter().for_each(|cs| walk(&cs.shape, &mut rects));
            // 整行宽度由 `ui.available_width()` 决定,这里只要求「远宽于那颗
            // 药丸」—— 钉死具体像素值会让这条测试随主题内边距变红。
            rects.iter().any(|(c, w)| *c == tint && *w > 200.0)
        };
        assert!(
            wide(&row_shapes_with(None, Lamp::Lit)),
            "亮灯的行没垫整行底色"
        );
        for lamp in [Lamp::Dark, Lamp::Unknown] {
            assert!(
                !wide(&row_shapes_with(None, lamp)),
                "{lamp:?} 的行也垫了「正在跑」的底色"
            );
        }
    }

    /// 这一行画出来的全部填充矩形:(颜色, 宽度)。
    fn filled_rects(shapes: &[egui::epaint::ClippedShape]) -> Vec<(egui::Color32, f32)> {
        fn walk(s: &egui::Shape, out: &mut Vec<(egui::Color32, f32)>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Rect(r) => out.push((r.fill, r.rect.width())),
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|cs| walk(&cs.shape, &mut out));
        out
    }

    /// F364:选中行 = accent 薄底铺满 + 行首 accent 竖条(复用 F150 的画法)。
    /// 原来走 `row_bg` 的 `sunken_bg`,与面板底、悬停灰太近,用户实报「高亮不明显」。
    ///
    /// 自证会变红:把 `show` 里 `selected` 那一支改回 `row_bg(row.selected, ..)`。
    #[test]
    fn a_selected_row_paints_an_accent_fill_and_an_accent_bar() {
        use crate::project::Lamp;
        let t = crate::theme::MULLION_DARK;
        let accent = theme::c32(t.accent);
        let fill = theme::selection_fill(&t);
        for lamp in [Lamp::Lit, Lamp::Unknown] {
            let rects = filled_rects(&row_shapes_sel(None, lamp, true));
            assert!(
                rects
                    .iter()
                    .any(|(c, w)| *c == accent && *w <= theme::SEL_BAR_W + 0.01),
                "{lamp:?}:选中行没有 accent 竖条"
            );
            assert!(
                rects.iter().any(|(c, w)| *c == fill && *w > 200.0),
                "{lamp:?}:选中行没有铺满整行的 accent 薄底"
            );
        }
        let plain = filled_rects(&row_shapes_sel(None, Lamp::Unknown, false));
        assert!(
            !plain.iter().any(|(c, _)| *c == fill || *c == accent),
            "没选中的行也画了选中态"
        );
    }

    /// 这一行画出来的全部文字。
    fn texts_of(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        fn walk(s: &egui::Shape, out: &mut Vec<String>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(ts) => out.push(ts.galley.job.text.clone()),
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|cs| walk(&cs.shape, &mut out));
        out
    }

    // ---- F257:归档短式时间列不该多吃名字预算 ------------------------------

    /// 名字的可用宽度是从时间列宽度里扣出来的(见 `show()` 里
    /// `text_avail - time_w - NAME_TIME_GAP`)。这条测试钉的是**回归本身**:
    /// 拿真实 `egui::Context::run` 在窄行宽(row_w=200,`project_pick` 那种
    /// 随分屏浮动的弹窗常见宽度)下铺排同一个 6 字项目名,分别量在用态和
    /// 归档态的可见字形数。
    ///
    /// 实测(本用例里量到的真值,用的是下面 `name_glyph_count` 这套 harness,
    /// 不是估的):短式(当前代码)下在用态 6 字、归档态 6 字,完全打平;
    /// 把 `time_text` 的归档分支临时改回长式 `已归档 · <相对时间>` 之后
    /// 重跑,在用态仍是 6 字,归档态掉到 4 字 —— 差值从 0 变成 2,自证确实
    /// 变红了。
    ///
    /// 自证会变红:把 `time_text` 的归档分支改回长式
    /// `format!("已归档 · {}", ...)`。
    #[test]
    fn narrow_row_does_not_truncate_the_archived_name_more_than_the_active_one() {
        const NAME: &str = "接口服务测试"; // 6 个汉字
        const ROW_W: f32 = 200.0;
        let active = name_glyph_count(ROW_W, false, NAME, crate::project::Lamp::Unknown);
        let archived = name_glyph_count(ROW_W, true, NAME, crate::project::Lamp::Unknown);
        assert!(
            active.abs_diff(archived) <= 1,
            "row_w={ROW_W} 下,在用态可见 {active} 字、归档态可见 {archived} 字 \
             —— 时间列变长又在挤名字预算了"
        );
    }

    /// 铺排一行,量出**名称**那段文字实际画出来的可见字形数
    /// (`galley.rows[].glyphs.len()`,不是 `job.text.len()` —— 后者恒是原串,
    /// 截断只发生在 `rows`/`glyphs` 里,量 `text` 量不出回归,复核在这上头
    /// 踩过一次)。
    fn name_glyph_count(
        row_w: f32,
        archived: bool,
        name: &str,
        lamp: crate::project::Lamp,
    ) -> usize {
        let mut p = proj(9, name, "/srv/x", Some("2026-09-01T00:00:00Z"));
        if archived {
            p.archived_at = Some("2026-09-05T00:00:00Z".into());
        }
        name_glyph_count_of(row_w, &p, lamp)
    }

    /// 渲一帧(两遍,让布局稳定)并返回形状。
    fn render_row(
        row_w: f32,
        p: &ProjectRecord,
        lamp: crate::project::Lamp,
    ) -> Vec<egui::epaint::ClippedShape> {
        let t = crate::theme::MULLION_DARK;
        let ctx = egui::Context::default();
        let ss = vec![sess(7, "web01")];
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 400.0));
        let mut shapes = Vec::new();
        for _ in 0..2 {
            shapes = ctx
                .run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            // `CentralPanel` 的 `Frame::show` 在跑内容前先
                            // `expand_to_include_rect(ui.max_rect())`,min_rect
                            // 已经等于整块面板宽 —— 这时候再 `set_width`/
                            // `set_max_width` 缩不下去(egui 文档写明「缩不到
                            // 当前 min 以下」)。`allocate_ui` 另开一块**没有
                            // 预先撑满**的子区域,宽度才真的是 `row_w`。
                            ui.allocate_ui(egui::vec2(row_w, ROW_H), |ui| {
                                let _ = show(
                                    ui,
                                    &t,
                                    &Row {
                                        project: p,
                                        lamp,
                                        sessions: &ss,
                                        query: "",
                                        selected: false,
                                        now: now(),
                                        list: "test",
                                        icon: None,
                                        icon_bg: None,
                                        dialing: false,
                                        candidates: &[SessionId(7)],
                                    },
                                );
                            });
                        });
                    },
                )
                .shapes;
        }
        shapes
    }

    fn name_glyph_count_of(row_w: f32, p: &ProjectRecord, lamp: crate::project::Lamp) -> usize {
        let shapes = render_row(row_w, p, lamp);
        fn walk<'a>(s: &'a egui::Shape, out: &mut Vec<&'a egui::epaint::TextShape>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(ts) => out.push(ts),
                _ => {}
            }
        }
        let mut texts = Vec::new();
        shapes.iter().for_each(|cs| walk(&cs.shape, &mut texts));
        // 名称走 `NAME_SIZE`(14.0),副标题/时间都走 `SUB_SIZE`(11.0)—— 按
        // 字号挑出名称那一段,不靠画的顺序猜。
        let name_ts = texts
            .iter()
            .find(|ts| {
                ts.galley
                    .job
                    .sections
                    .first()
                    .map(|s| s.format.font_id.size)
                    == Some(NAME_SIZE)
            })
            .expect("没找到名称那段文字");
        name_ts.galley.rows.iter().map(|r| r.glyphs.len()).sum()
    }
    fn memo(text: &str, at: &str) -> mullion_store::Memo {
        mullion_store::Memo {
            text: text.into(),
            created_at: at.into(),
        }
    }

    fn count_line_segments(shapes: &[egui::epaint::ClippedShape]) -> usize {
        fn walk(s: &egui::Shape) -> usize {
            match s {
                egui::Shape::Vec(v) => v.iter().map(walk).sum(),
                egui::Shape::LineSegment { .. } => 1,
                _ => 0,
            }
        }
        shapes.iter().map(|cs| walk(&cs.shape)).sum()
    }

    /// F340:有备忘的行画出标记,没有的行**一笔都不多**。
    ///
    /// 用 `Lamp::Dark`(空心圈,不含线段)当底,所以线段只可能来自便签图标
    /// (两道横线)。自证会变红:把 `show` 里 `memo_w` 那段整个删掉(有备忘
    /// 的行数出 0 条)或让无备忘也画(无备忘数出 2 条)。
    #[test]
    fn only_a_project_with_memos_gets_the_marker() {
        let mut p = proj(9, "接口", "/srv/x", Some("2026-09-01T00:00:00Z"));
        let plain = render_row(400.0, &p, crate::project::Lamp::Dark);
        assert_eq!(count_line_segments(&plain), 0, "没有备忘的行多画了东西");
        p.memos = vec![memo("查状态", "2026-11-06T10:00:00Z")];
        let marked = render_row(400.0, &p, crate::project::Lamp::Dark);
        assert_eq!(count_line_segments(&marked), 2, "有备忘的行没画标记");
    }

    /// F340:窄行里标记要从名字预算里扣掉,**名字只能变短、不能变长**,
    /// 且有备忘时名字不许把标记压在底下(预算守护同 F266 标签那条)。
    #[test]
    fn the_marker_takes_its_width_out_of_the_name_budget() {
        let mut p = proj(
            9,
            "接口服务测试项目",
            "/srv/x",
            Some("2026-09-01T00:00:00Z"),
        );
        let without = name_glyph_count_of(200.0, &p, crate::project::Lamp::Dark);
        p.memos = vec![memo("a", ""), memo("b", "")];
        let with = name_glyph_count_of(200.0, &p, crate::project::Lamp::Dark);
        assert!(with < without, "标记没占名字的预算:{with} vs {without}");
    }

    /// F340:悬停文字新的在上;没有备忘时不出提示。
    #[test]
    fn the_memo_hover_lists_newest_first_and_is_absent_without_memos() {
        let mut p = proj(9, "接口", "/srv/x", None);
        assert_eq!(memo_hover_text(&p, now()), None);
        p.memos = vec![memo("旧的", ""), memo("新的", "")];
        assert_eq!(memo_hover_text(&p, now()).as_deref(), Some("新的\n旧的"));
    }

    /// F304:副标题写的是**头一个候选**,不是首选 —— 首选是跳板那条时,直连
    /// 那条排第一,副标题跟着它。
    ///
    /// 自证会变红:`subtitle` 里改回 `crate::project::node_for` 按首选取名。
    #[test]
    fn the_subtitle_names_the_first_candidate_and_the_hover_lists_the_whole_order() {
        let ss = vec![sess(7, "web01-跳板"), sess(9, "web01")];
        let mut p = proj(1, "接口", "/srv/api", None);
        p.nodes = vec![SessionId(7), SessionId(9)];
        p.preferred = Some(SessionId(7));
        let order = [SessionId(9), SessionId(7)];
        assert_eq!(subtitle(&p, &ss, &order), "/srv/api · web01");
        let tip = candidates_hover_text(&ss, &order).expect("两条节点该有悬停提示");
        assert!(tip.contains("web01 → web01-跳板"), "{tip}");
        assert!(
            candidates_hover_text(&ss, &order[..1]).is_none(),
            "只有一条节点时没有先后可说"
        );
    }
}
