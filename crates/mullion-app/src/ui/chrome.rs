//! 菜单栏(含居中的布局预设按钮组)+ 标签栏(F36)+ 状态栏。
use super::annotate;
use super::icon::{self, Glyph};
use super::session_manager::ManagerMode;
use super::toolbar;
use super::UiState;
use crate::shell::workspace::Preset;
use crate::theme::{self, Theme};

/// 菜单栏上下内边距。F313 由 3 加到 6:按钮组凹槽外框离栏的上下边缘只有
/// 3 点时看着像顶满整条栏。菜单栏随之 34 → 38(凹槽同时缩 2,见 `toolbar::BTN_PAD`)。
const MENU_MARGIN_Y: f32 = 6.0;

/// 菜单栏高度(逻辑点)。
///
/// 由 `toolbar::group_size` 推出来、**不写死**:布局按钮组画在这一行里,两处
/// 各写一个数的话,改了按钮尺寸菜单栏就会把按钮组裁掉半截。
///
/// 固定高度而不是由内容撑开,是因为按钮组只在已连接时画 —— 让 egui 自己撑
/// 会让菜单栏在连接成功那一刻从 30px 跳到 34px,中央区跟着抖一下。
fn menu_px() -> f32 {
    toolbar::group_size(Preset::ALL.len()).y + MENU_MARGIN_Y * 2.0
}

/// 画菜单栏。返回用户这一帧在居中按钮组上点中的布局预设(F82)。
/// `restored` = 当前有几个恢复出来的占位标签(F37)。0 时「全部重连」禁用 ——
/// 灰着比藏起来好:菜单项时有时无,用户下次找不到它在哪一条下面。
pub fn top_menu(
    ctx: &egui::Context,
    t: &Theme,
    ui_state: &mut UiState,
    connected: bool,
    preset: Option<Preset>,
    restored: usize,
) -> Option<Preset> {
    // 菜单栏与状态栏底色不同(§2.1),Visuals::panel_fill 只有一个值,
    // 所以各自带 Frame。
    let mut clicked = None;
    let bar = egui::TopBottomPanel::top("menu")
        .exact_height(menu_px())
        .frame(
            egui::Frame::none()
                .fill(theme::c32(t.bar_menu))
                .inner_margin(egui::Margin::symmetric(6.0, MENU_MARGIN_Y))
                .stroke(theme::stroke(t)),
        )
        .show(ctx, |ui| {
            // F313:「会话/配置/关于」要在整条栏里垂直居中。`menu::bar` 内部走
            // `ui.horizontal`,那一行的高度取的是**进门时**的 `interact_size.y`
            // (约 20),行又贴着内容区顶部 —— 菜单项于是居中在上半截里,栏越高
            // 越往上飘。进门前把它临时撑到整个内容区高,行就铺满、按 `Align::Center`
            // 居中;进门后立刻还原,否则每颗菜单按钮都会被撑成整栏高。
            let row_h = ui.spacing().interact_size.y;
            ui.spacing_mut().interact_size.y = ui.available_height();
            egui::menu::bar(ui, |ui| {
                ui.spacing_mut().interact_size.y = row_h;
                ui.menu_button("会话", |ui| {
                    if icon::menu_item(ui, Glyph::Terminal, "会话管理器", true).clicked() {
                        ui_state.session_manager_open = true;
                        ui.close_menu();
                    }
                    if icon::menu_item(ui, Glyph::Layers, "分组管理器", true).clicked() {
                        ui_state.group_manager_open = true;
                        ui.close_menu();
                    }
                    // F225②:与上面两个并列 —— 三者都是「配置库里的持久实体」。
                    // 不放「配置」菜单:那里装的是本机偏好,混进去会把两类东西
                    // 的边界糊掉。
                    if icon::menu_item(ui, Glyph::Project, "项目管理器", true).clicked() {
                        ui_state.project_manager_open = true;
                        ui.close_menu();
                    }
                    // F378:直达隧道页,原先要 会话管理器 → 隧道 再点一层。
                    if icon::menu_item(ui, Glyph::Tunnel, "隧道管理器…", true).clicked() {
                        ui_state.session_manager_open = true;
                        ui_state.manager_mode = ManagerMode::Tunnels;
                        ui.close_menu();
                    }
                    // F2:导入是一次性动作,不做开机自动发现(设计 D7)。
                    if icon::menu_item(ui, Glyph::Import, "导入 ssh config…", true).clicked() {
                        ui_state.import_pick_request = true;
                        ui.close_menu();
                    }
                    // F46-a:整机迁移。两项挨着放 —— 它们是同一件事的两头,
                    // 而用户在「换新电脑」这个语境下会一次用到两边。
                    if icon::menu_item(ui, Glyph::Export, "导出全部配置…", true).clicked() {
                        ui_state.pack = Some(crate::ui::pack_dialog::PackDialog::export());
                        ui.close_menu();
                    }
                    if icon::menu_item(ui, Glyph::Import, "导入配置…", true).clicked() {
                        ui_state.pack_pick_request = true;
                        ui.close_menu();
                    }
                    if icon::menu_item(ui, Glyph::Unplug, "断开", connected).clicked() {
                        ui_state.request_disconnect = true;
                        ui.close_menu();
                    }
                    // F37:恢复出来的占位标签是「一个一个点重连」的(设计 §1
                    // 否掉了启动即自动重连)。这条是给「确实想把上次那摊全捡
                    // 回来」的用户的批量入口 —— 由用户主动按下,不是开机就跑,
                    // 所以不违背那三条理由。
                    if icon::menu_item(ui, Glyph::Refresh, "全部重连", restored > 0).clicked() {
                        ui_state.reconnect_all_request = true;
                        ui.close_menu();
                    }
                    // F148 D9:常驻入口。只有启动弹窗的话,用户手滑点了
                    // 「不恢复」就再也回不去,而那 10 条记录还在磁盘上躺着。
                    if icon::menu_item(ui, Glyph::History, "恢复上次的现场…", true).clicked()
                    {
                        ui_state.history_request = true;
                        ui.close_menu();
                    }
                    if icon::menu_item(ui, Glyph::Power, "退出", true).clicked() {
                        ui_state.request_quit = true;
                        ui.close_menu();
                    }
                });
                ui.menu_button("配置", |ui| {
                    // F83:标题条占 32px,关掉能换回一行终端。切换后行数会变,
                    // 必须走 apply_geometry 发 window_change(T4),故只置意图。
                    // 原先挂在「分屏」菜单下,该菜单已撤(布局改由同一行的按钮组
                    // 控制),这项是它下面唯一的真功能,挪到「配置」。
                    if icon::menu_item(ui, Glyph::PanelTop, "显示 / 隐藏 pane 标题条", true)
                        .clicked()
                    {
                        ui_state.toggle_title_bars = true;
                        ui.close_menu();
                    }
                    // F50:开关文件侧栏。快捷键 `Ctrl+Shift+B` 的接线在
                    // `app.rs::bound_hotkey_event`,这里只是菜单入口。
                    if icon::menu_item(ui, Glyph::PanelLeft, "文件面板\tCtrl+Shift+B", true)
                        .clicked()
                    {
                        ui_state.files_sidebar_open = !ui_state.files_sidebar_open;
                        ui.close_menu();
                    }
                    // F155:导出脱敏日志。常驻在这里 —— 用户在「把日志发我
                    // 看看」这个语境下会先想到菜单,不会先想到去翻设置弹窗。
                    if icon::menu_item(ui, Glyph::Document, "导出脱敏日志…", true).clicked()
                    {
                        ui_state.export_log_request = true;
                        ui.close_menu();
                    }
                    // F273:手动备份的常驻入口。只有定时的话,用户在
                    // 「刚改完一堆会话、现在要重装系统」这个语境下没有任何
                    // 办法让它立刻推一份 —— 而那正是最需要备份的一刻。
                    //
                    // **有意不按 `cloud_in_flight` 置灰**:在途时点了会走
                    // `spawn_cloud_backup` 里的文字提示(「上一次还在传,
                    // 传完再试」)而不是静默吞掉。置灰需要把 `cloud_in_flight`
                    // 一路传进这个菜单构建函数,为一个几十秒的瞬态多加一条
                    // 跨层参数不划算;给出文案已经解决了「用户不知道发生了
                    // 什么」这个真问题。这是有意的取舍,不是漏做。
                    if icon::menu_item(ui, Glyph::CloudUp, "立刻备份到云", true).clicked() {
                        ui_state.cloud_backup_request = true;
                        ui.close_menu();
                    }
                    // F84:设置弹窗(外观 + 快捷键一览)。原先这里挂着两条
                    // 置灰占位,「快捷键」那条不再单独出现 —— 一览表就在设置
                    // 弹窗里,再给它一个入口只会让人以为是两个不同的东西。
                    if icon::menu_item(ui, Glyph::Gear, "设置…", true).clicked() {
                        ui_state.settings_open = true;
                        ui.close_menu();
                    }
                });
                ui.menu_button("关于", |ui| {
                    if icon::menu_item(ui, Glyph::Info, "关于 Mullion", true).clicked() {
                        ui_state.about_open = true;
                        ui.close_menu();
                    }
                });
                // 布局按钮组:菜单项之后画,自己算居中留白(见 `centering_space`)。
                // 只在已连接时画 —— launcher 态没有 pane 可切布局。
                if connected {
                    clicked = toolbar::show_in(ui, t, preset);
                }
            });
        });
    annotate::mark(ctx, "菜单栏", bar.response.rect);
    clicked
}

/// 标签栏上下内边距。
const TAB_MARGIN_Y: f32 = 3.0;

/// 单个标签的高度与固定宽度(逻辑点)。
///
/// 宽度固定而不是按标题长短自适应:自适应会让「切一下标签,别的标签跟着左右
/// 挪位」——用户点第 3 个标签的手势记忆每次都得重建。
const TAB_H: f32 = 24.0;
const TAB_W: f32 = 160.0;

/// 活动标签底部那条节点色横杠的厚度。
const TAB_UNDERLINE_H: f32 = 2.0;

/// 标签内的图标边长。走 F61 那套 32px 纹理(`paint_icon` 按 `side <= 32` 选档),
/// 只是画小一点 —— 标签栏是常驻横条,每多 1px 高就少一行终端。
const TAB_ICON: f32 = 16.0;

/// 标签栏高度(逻辑点)。由 `TAB_H` 推出来,**不写死**:两处各写一个数的话,
/// 改了标签高度标签栏就会把标签裁掉半截(同 `menu_px` 的理由)。
pub fn tab_bar_px() -> f32 {
    TAB_H + TAB_MARGIN_Y * 2.0
}

/// 标签栏上一个标签要显示的东西。
pub struct TabView<'a> {
    pub title: &'a str,
    pub active: bool,
    /// E3:改名与配色改的是**会话记录**,没有记录的标签(快速连接 /
    /// 占位标签)两项都得禁掉。不能拿 `appearance.is_some()` 代替 ——
    /// 那是「有没有配过颜色」,不是「有没有会话记录」。
    ///
    /// F122:右键「重命名…」/「设置颜色…」不再依据这个字段门控(改名配色
    /// 现在改的是 `Tab.title_override`/`color_override`,不需要会话记录)——
    /// 字段本身保留,仍是「切标签」「找会话」等别处逻辑要用的身份。
    pub session_id: Option<mullion_store::SessionId>,
    /// F61/F62:这个标签所属会话的已解析外观。`None` = 没有对应会话记录
    /// (快速连接、或 store 不可用)。**必须来自 `badge::AppearanceCache`**,
    /// 不许在这里现解析(陷阱 T3)。仅供图标(`paint_icon` 的底色仍参考它)——
    /// 标签底色改走下面的 `color`。
    pub appearance: Option<&'a crate::ui::badge::Appearance>,
    /// F122:这个标签的**有效色** = 标签覆盖 ?? 会话色(过 `ColorTarget::Tab`
    /// 闸门)。在 `app.rs` 构造时算好 —— 一个落点一份判定,`one_tab` 里
    /// 不许再自己调一次 `should_paint`,两处迟早分叉。
    pub color: Option<egui::Color32>,
    /// F337:这个标签里有 pane 响过铃而你还没看过。画成 `warn` 色实心点。
    pub attention: bool,
}

/// F122/D5:标签的**有效色** = 标签覆盖 > 会话色 > 无。
///
/// 抽成函数而不是在 `app.rs` 里写 `or_else`:取值序是判据,判据要有一个
/// 测得着的落点。写反的现象是「标签配了色但显示的是会话色」。
///
/// 自证会变红:把 `override_color.or(session_color)` 的两边对调。
pub fn effective_tab_color(
    override_color: Option<egui::Color32>,
    session_color: Option<egui::Color32>,
) -> Option<egui::Color32> {
    override_color.or(session_color)
}

/// 用户这一帧在标签栏上做了什么。每帧至多一个。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabAction {
    Switch(usize),
    Close(usize),
    /// 右侧 `+`:打开会话管理器。**不是「新建空标签」**——没连接的标签在本项目
    /// 里什么都画不了,建出来只是一个空壳。
    NewSession,
    /// E2/E3:请求打开「标签属性」弹窗(改名 + 配色)。双击标签、或右键
    /// 菜单里选「重命名…」/「设置颜色…」都发它。
    ///
    /// **只是「请求打开弹窗」,不是「已经改好了」** —— 真正的写回要等
    /// 用户在弹窗里按保存(同 `FileAsk` 那条约定:右键点一下就把东西改了
    /// 这种事不该存在)。
    Props(usize),
}

/// ⑦:标签栏总开关。当前隐藏 —— 用户嫌它占地方,而多标签今天还能靠
/// `Ctrl+Tab`(D0 的 `crate::hotkeys::Action::NextTab`)和菜单切换,不缺入口。
///
/// **留常量而不是删代码**:F36 的行为约定(一个标签也出条、恒定高度、
/// annotate 注册)全都还有测试守着 —— 那些测试走 `tab_bar_inner(.., true)`,
/// 把这里翻回 `true` 就是完整可用的标签栏,不需要考古。
const SHOW_TAB_BAR: bool = false;

/// 画标签栏(F36)。返回用户这一帧的动作。
///
/// **常驻,不自动隐藏**(spec F36 验收):标签栏的显隐是一次高度跳变,整幅终端
/// 要跟着 reflow 发 `window_change`(T4)。只剩一个标签就藏起来,等于把这条最
/// 昂贵的重排绑在「用户关掉倒数第二个标签」这个高频动作上。launcher 态(零个
/// 标签)同样画,只是里面只有一个 `+` —— 否则「连上第一台机」会多一次高度跳变。
///
/// 固定高度而不是由内容撑开,理由同 `menu_px`。
///
/// ⑦:当前默认**不显示**(见 `SHOW_TAB_BAR`)。上面这些不变量说的是
/// `enabled == true` 时的行为 —— 不因标签数量变化而动态隐藏,不是「这个
/// 函数现在就会把标签栏画出来」。
pub fn tab_bar(ctx: &egui::Context, t: &Theme, views: &[TabView<'_>]) -> Option<TabAction> {
    tab_bar_inner(ctx, t, views, SHOW_TAB_BAR)
}

/// 标签栏本体。`enabled == false` 时**什么都不建**并立刻返回 —— 不能建一个
/// 高度 0 的 panel:`TopBottomPanel` 无论多矮都会从 `available_rect` 里分走
/// 自己那一份,中央区因此变矮,`central_px` → `layout_geometry` →
/// `pty.resize` 白发一次 `window_change`(T4)。
fn tab_bar_inner(
    ctx: &egui::Context,
    t: &Theme,
    views: &[TabView<'_>],
    enabled: bool,
) -> Option<TabAction> {
    if !enabled {
        return None;
    }
    let mut action = None;
    let bar = egui::TopBottomPanel::top("tabs")
        .exact_height(tab_bar_px())
        .frame(
            egui::Frame::none()
                .fill(theme::c32(t.bar_tool))
                .inner_margin(egui::Margin::symmetric(
                    crate::ui::metrics::SP_XS,
                    TAB_MARGIN_Y,
                ))
                .stroke(theme::stroke(t)),
        )
        .show(ctx, |ui| {
            // `+` 先用 right_to_left 占住右端,它**不进滚动区** —— 标签多到要
            // 横滚时,新建入口跟着滚出视野是最不该发生的事。
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let plus = ui.add(egui::Button::new("+").frame(false));
                if plus.clicked() {
                    action = Some(TabAction::NewSession);
                }
                annotate::mark(ctx, "标签栏/新建", plus.rect);
                plus.on_hover_text("打开会话管理器");
                // 剩下的宽度(已扣掉 `+`)给标签本身。排不下就横向滚动,
                // 不做溢出下拉菜单:下拉里的标签点不到、也看不出哪个是活动的。
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    egui::ScrollArea::horizontal()
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                for (ix, v) in views.iter().enumerate() {
                                    if let Some(a) = one_tab(ui, t, ix, v) {
                                        action = Some(a);
                                    }
                                }
                            });
                        });
                });
            });
        });
    annotate::mark(ctx, "标签栏", bar.response.rect);
    action
}

/// F122:标签底色。`color` = 有效色(标签覆盖 ?? 会话色),`None` 时退回主题两档。
///
/// 非活动标签把有效色按 `INACTIVE_MIX` 混面板底色降一档 —— 一排标签全是满色
/// 时,「哪个是当前的」就只能靠底部横杠一条线去认了。
pub fn tab_fill(color: Option<egui::Color32>, active: bool, t: &Theme) -> egui::Color32 {
    match (color, active) {
        (Some(c), true) => c,
        (Some(c), false) => mix(theme::c32(t.bar_tool), c, INACTIVE_MIX),
        (None, true) => theme::c32(t.panel_head),
        (None, false) => theme::c32(t.bar_tool),
    }
}

/// 非活动标签保留多少节点色。0.55 是「一眼还认得出是哪个颜色」与
/// 「和活动标签分得开」两边的折中,人工验收清单里有一条专门看它。
const INACTIVE_MIX: f32 = 0.55;

/// 线性混色。与 `session_manager::list::blend` 同一手法 —— 那个是
/// `pub(crate)` 到 `session_manager` 内部的私有函数,跨模块复用要先提可见性,
/// 而这里只用一处,先各留一份;哪天出现第三处再收敛到 `theme`。
fn mix(base: egui::Color32, top: egui::Color32, a: f32) -> egui::Color32 {
    let f = |b: u8, t: u8| {
        (b as f32 + (t as f32 - b as f32) * a)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    egui::Color32::from_rgb(
        f(base.r(), top.r()),
        f(base.g(), top.g()),
        f(base.b(), top.b()),
    )
}

/// 画一个标签。返回它这一帧被点出来的动作。
///
/// 几何上先 `allocate_exact_size` 把地盘钉死,再用 painter 画底/横杠、用一个
/// **不折回父 ui 尺寸**的 `new_child` 摆内容 —— 同 `pane_title::show` 的两处
/// 越界坑(`Frame` 的 `min_rect + margin` 撑破预算、`set_min_size` 只设下限)。
/// 标签宽度一旦被长标题撑开,固定宽度这条承诺就没了。
fn one_tab(ui: &mut egui::Ui, t: &Theme, ix: usize, v: &TabView<'_>) -> Option<TabAction> {
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(TAB_W, TAB_H),
        egui::Sense::click().union(egui::Sense::hover()),
    );
    let node = v.color;
    // 「有没有上色」这一个判据后面要用两次(标题前景色、活动横杠色),
    // 只判一次,不重复 match 同一个 `node`。
    let colored = node.is_some();
    let bg = tab_fill(node, v.active, t);
    let p = ui.painter();
    p.rect_filled(rect, egui::Rounding::same(4.0), bg);
    // F122:活动横杠**保留**。整块上色之后它不再表达节点色,只表达
    // 「哪个是活动标签」—— 有色时用前景色画,才在满色底上看得见。
    let fg = if colored {
        theme::c32(theme::readable_fg(mullion_term::snapshot::Rgb::new(
            bg.r(),
            bg.g(),
            bg.b(),
        )))
    } else {
        theme::c32(if v.active { t.fg_strong } else { t.fg_muted })
    };
    if v.active {
        p.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(rect.min.x, rect.max.y - TAB_UNDERLINE_H),
                rect.max,
            ),
            egui::Rounding::same(1.0),
            if colored { fg } else { theme::c32(t.accent) },
        );
    }
    let inner = rect.shrink2(egui::vec2(6.0, 2.0));
    let mut content = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    content.set_clip_rect(inner);
    let mut closed = false;
    content.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let x = ui.small_button("×");
        if x.clicked() {
            closed = true;
        }
        annotate::mark(ui.ctx(), format!("标签栏/标签 {}/关闭", ix + 1), x.rect);
        x.on_hover_text("关闭此标签");
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            // F337:待办圆点。有底色时用前景色(满色底上 `warn` 可能看不见),
            // 无底色用 `warn`。标签宽度固定、标题 truncate,圆点不会挤坏布局。
            if v.attention {
                let r = crate::ui::icon::icon_inline_rect(
                    ui,
                    crate::ui::icon::Glyph::LampLit,
                    if colored { fg } else { theme::c32(t.warn) },
                );
                annotate::mark(ui.ctx(), format!("标签栏/标签 {}/待办", ix + 1), r);
            }
            if let Some(icon) = v.appearance.and_then(|a| a.icon.as_ref()) {
                let (r, _) =
                    ui.allocate_exact_size(egui::vec2(TAB_ICON, TAB_ICON), egui::Sense::hover());
                // F122:底色改成 `fg`,不再是 `node` —— 标签整块已经是
                // `node` 那个颜色,拿它给图标垫底会跟标签底色糊成一片,
                // 垫底这道保护就形同虚设了。
                crate::ui::badge::paint_icon(ui.painter(), r, icon, Some(fg));
            }
            ui.add(
                egui::Label::new(egui::RichText::new(v.title).color(fg))
                    .truncate()
                    // E1:**必须关掉**。egui 0.30 默认 `selectable_labels = true`,
                    // 可选中文本的 Label 会 sense click 把命中抢走,自己又不做
                    // 任何事 —— 现象是「点标签的文字那一片没反应,点空白处才切」。
                    .selectable(false),
            );
        });
    });
    annotate::mark(ui.ctx(), format!("标签栏/标签 {}", ix + 1), rect);
    // 标题在固定宽度里多半是截断的,tooltip 给全名 —— 不然用户分不清
    // 「同一台机的两个标签」谁是谁。
    let clicked = resp.clicked();
    let double = resp.double_clicked();
    let mut props = false;
    let resp = resp.on_hover_text(v.title);
    resp.context_menu(|ui| {
        // F122:覆盖挂在标签上,不需要会话记录 —— 快速连接开的标签一样能
        // 改名配色,原来那道 `add_enabled(has_session, ..)` 的前提已经不存在。
        if ui.button("重命名…").clicked() {
            props = true;
            ui.close_menu();
        }
        if ui.button("设置颜色…").clicked() {
            props = true;
            ui.close_menu();
        }
        ui.separator();
        if ui.button("关闭").clicked() {
            closed = true;
            ui.close_menu();
        }
    });
    // × 的判定排在整块之前:它压在标签矩形上面,点它同时也落在标签里,
    // 先判关闭才不会变成「点 × 只是切过去」。
    if closed {
        Some(TabAction::Close(ix))
    } else if props || double {
        Some(TabAction::Props(ix))
    } else if clicked {
        Some(TabAction::Switch(ix))
    } else {
        None
    }
}

/// F81 状态栏两栏文案。纯函数,可单测。
///
/// 左栏 `{N} 屏 · {连接态}`,右栏编码。**色点不进字符串**——它要按连接态分别用
/// `ok` / `fg_faint` 上色,塞进文本就只能是一个颜色。
///
/// 「远端 SSH 版本」本来在设计里,复核后砍掉:russh 的 `remote_sshid()` 只在带
/// `session` 参数的 Handler 回调里够得着,F3 用的 `check_server_key` 拿不到,
/// 要做是跨 crate 事件接线,不该混进纯视觉改动(见设计文档 §3.4)。
pub fn status_text(panes: usize, connected: bool) -> (String, String) {
    let left = format!(
        "{} 屏 · {}",
        panes,
        if connected { "已连接" } else { "未连接" }
    );
    (left, "UTF-8".to_string())
}

/// F273:状态栏上的云端备份格。`None` = 没配置,**不占格**
/// (同隧道指示器:每多一格常驻信息,别的信息就少一分被看见的机会)。
pub struct CloudCell {
    pub text: String,
    pub severity: crate::tunnels::Severity,
}

/// 三档严重度各自的颜色。状态栏的隧道格与云端格共用。
///
/// **抽出来是为了让它可测。** 内联在 `status_bar` 里的时候,把三档全写成
/// 同一个色,25 条测试全绿 —— 而「有一条隧道挂了」「备份失败了」这两条
/// 唯一需要被看见的信息就此消失,界面上、日志里、测试里都没有任何痕迹。
/// 本项目在 F265 上刚吃过同族的亏(「灯早就有了,用户根本没注意到」)。
fn severity_color(t: &Theme, s: crate::tunnels::Severity) -> egui::Color32 {
    theme::c32(match s {
        crate::tunnels::Severity::Calm => t.fg_muted,
        crate::tunnels::Severity::Warn => t.warn,
        crate::tunnels::Severity::Danger => t.danger,
    })
}

/// `last_error`(F3 落盘失败等)必须总有个展示位:它可能是在会话管理器/编辑器
/// 都已关闭之后才产生的(如主机密钥确认后 `ConnectOk` 顺手关掉了会话管理器),
/// 那两处的 `last_error` 渲染此时根本不会被调用到(复核 A4)。状态栏常驻,
/// 不受那两个弹窗开关状态影响,兜底展示。
// 状态栏就是「一格一个参数」的东西,聚成结构体只是把同样的字段换个地方写
// (理由同 `session_manager::show`:内部叶子函数,压参数数没有实际收益)。
#[allow(clippy::too_many_arguments)]
pub fn status_bar(
    ctx: &egui::Context,
    t: &Theme,
    panes: usize,
    connected: bool,
    last_error: Option<&str>,
    automation: Option<&str>,
    // F115:隧道指示器。`None` = 一条都没配置,那就**不占格** ——
    // 状态栏每多常驻一格,别的信息就少一分被看见的机会。
    // (F369 起配了就常驻:它是启停浮层的入口。)
    tunnel: Option<&crate::tunnels::Indicator>,
    // F62:当前聚焦 pane 所属会话的语义色。**只有勾了「状态栏」落点才是
    // `Some`**(过滤在 `badge::should_paint` 里做,这里只负责画)。
    session_color: Option<egui::Color32>,
    // F242:当前选中的那条路径。`None` = 不占格,同 `tunnel` 那条的理由。
    selection_path: Option<&crate::files::reveal::StatusPath>,
    // F273:云端备份结论。`None` = 没配置,不占格(同 `tunnel` 那条的理由)。
    cloud: Option<&CloudCell>,
    // F402:Windows 连接计数。`None` = 没有连接,不占格;不上严重度色(它是事实,不是告警)。
    win_link: Option<&str>,
    // F281:分层理由见 `UiActions::copy_last_error`。
    copy_last_error: &mut bool,
    // F312:状态栏这条报错被用户点「×」收掉了。见 `UiState::status_error_dismissed`。
    error_dismissed: &mut bool,
    // F369:点了隧道指示器 → 写回那一格的矩形(浮层贴着它弹)。
    tunnel_click: &mut Option<egui::Rect>,
) {
    let (left, right) = status_text(panes, connected);
    let bar = egui::TopBottomPanel::bottom("status")
        .frame(
            egui::Frame::none()
                .fill(theme::c32(t.bar_status))
                .inner_margin(egui::Margin::symmetric(crate::ui::metrics::SP_S, 2.0))
                .stroke(theme::stroke(t)),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                // F62:会话语义色是**画**出来的一个小竖块,不是拼进 `status_text`
                // 的字形 —— 那条纯函数有 `status_text_carries_no_dot_glyph` 守着
                // 「字形不进字符串」,而它是对的:塞进文本就只能是一个颜色。
                if let Some(c) = session_color {
                    let (r, _) = ui.allocate_exact_size(
                        egui::vec2(crate::ui::badge::EDGE_BAR_W, 12.0),
                        egui::Sense::hover(),
                    );
                    ui.painter().rect_filled(r, egui::Rounding::same(1.5), c);
                }
                let dot = if connected { t.ok } else { t.fg_faint };
                ui.colored_label(theme::c32(dot), "●");
                ui.colored_label(theme::c32(t.fg_faint), left);
                // F242:选中的路径接在左栏后面。比 `fg_faint` 亮一档 ——
                // 它是「这一刻按 Ctrl+Shift+B 会发生什么」的唯一预告,而
                // 屏数/连接态是常驻背景信息。
                //
                // 预算按**这一刻的剩余宽度**算,不是常数:窗口拉窄时右侧那
                // 几格(错误/自动化/隧道)是右对齐画的,左边这一格再不让位
                // 就会把它们挤出可视区。
                if let Some(sp) = selection_path {
                    let budget = crate::files::reveal::char_budget(ui.available_width());
                    let (text, full) = crate::files::reveal::status_cell(sp, budget);
                    let r = ui.colored_label(theme::c32(t.fg_muted), text);
                    annotate::mark(ui.ctx(), "状态栏/选中路径", r.rect);
                    // 中段被省略掉的那截只能靠悬停找回来。
                    r.on_hover_text(full);
                }
                // last_error 必须可见:右对齐区先画它,再画常规右栏。
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let (Some(err), false) = (last_error, *error_dismissed) {
                        // F281:RTL 布局里先 add 的画在最右 —— 按钮先 add,
                        // 占住最右侧,报错再长也不会被挤出屏幕;文字后 add,
                        // 按剩余宽度截断,悬停给回全文。分层理由见
                        // `UiActions::copy_last_error`。
                        //
                        // F312:「×」在最右。`last_error` 从不被清成 `None`,
                        // 没有这颗按钮红字就挂到重启。只收状态栏这一处,
                        // 内容不清(「复制」和编辑器卡片还要读它)。
                        if ui.small_button("×").on_hover_text("收起这条报错").clicked() {
                            *error_dismissed = true;
                        }
                        if ui
                            .small_button("复制")
                            .on_hover_text("复制这条报错")
                            .clicked()
                        {
                            *copy_last_error = true;
                        }
                        let budget = crate::files::reveal::char_budget(ui.available_width());
                        let text = crate::files::reveal::elide_middle(err, budget);
                        let r = ui.colored_label(theme::c32(t.danger_text), text);
                        r.on_hover_text(err);
                        ui.separator();
                    }
                    // F40~F44:自动化状态排在错误之后、常规右栏之前。
                    // 它是「这次连接发生了什么」的唯一可见证据——用户看不见,
                    // 就无法判断自动化是没跑还是跑了没效果。
                    if let Some(a) = automation {
                        ui.colored_label(theme::c32(t.fg_muted), a);
                        ui.separator();
                    }
                    // F115:隧道排在自动化之后。颜色跟着**最坏**那条走
                    // (见 `tunnels::indicator`)—— 一律画成灰的,等于把
                    // 「有一条挂了」这条唯一需要被看见的信息藏起来。
                    // F369:可点,点开启停浮层。
                    if let Some(ind) = tunnel {
                        let r = ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(&ind.text)
                                        .color(severity_color(t, ind.severity)),
                                )
                                .frame(false),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("点开启停隧道");
                        annotate::mark(ui.ctx(), "状态栏/隧道指示器", r.rect);
                        if r.clicked() {
                            *tunnel_click = Some(r.rect);
                        }
                        ui.separator();
                    }
                    // F273:云端备份排在隧道之后。**失败必须看得见** ——
                    // 「静默失败」是备份功能唯一致命的失败模式:用户以为有
                    // 备份,直到需要它的那天才发现没有。
                    if let Some(c) = cloud {
                        let r = ui.colored_label(severity_color(t, c.severity), &c.text);
                        annotate::mark(ui.ctx(), "状态栏/云端备份", r.rect);
                        ui.separator();
                    }
                    // F402:Windows 连接计数排在云端备份之后。
                    if let Some(w) = win_link {
                        let r = ui.colored_label(theme::c32(t.fg_muted), w);
                        annotate::mark(ui.ctx(), "状态栏/Windows 连接", r.rect);
                        ui.separator();
                    }
                    ui.colored_label(theme::c32(t.fg_faint), right);
                });
            });
        });
    annotate::mark(ctx, "状态栏", bar.response.rect);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **接线守护 / F148 D9**:菜单里必须留一个常驻入口。
    ///
    /// 只有启动弹窗的话,用户手滑点了「不恢复」就再也回不去,而那 10 条记录
    /// 还在磁盘上躺着。
    ///
    /// **扎的是源码结构**(菜单项要展开 `menu_button` 才画得出来,跑帧测不到)。
    /// 判据串带上行首缩进,避免匹配到这条测试自己(第五类恒绿模式)。
    #[test]
    fn the_session_menu_has_a_permanent_entry_to_the_history_dialog() {
        // F383 起改为先切测试模块(同下面几条),不再靠行首缩进躲开自己。
        let src = include_str!("chrome.rs");
        let prod = src.split("\n#[cfg(test)]\nmod tests {").next().unwrap();
        assert!(prod.len() < src.len(), "测试模块分界变了");
        let at = prod
            .find("icon::menu_item(ui, Glyph::History, \"恢复上次的现场…\", true).clicked()")
            .expect("「会话」菜单里没有恢复现场的常驻入口 —— 点过一次「不恢复」就再也回不去了");
        assert!(
            prod[at..at + 200].contains("ui_state.history_request = true;"),
            "恢复现场入口没落到 history_request"
        );
    }

    /// F378:「会话」菜单直达隧道页 —— 原先要 会话 → 会话管理器 → 隧道 三层。
    /// 扎源码结构(理由同上一条);先切掉测试模块,免得 needle 命中自己。
    ///
    /// 自证会变红:删掉「隧道管理器…」菜单项,或漏设 `ManagerMode::Tunnels`。
    #[test]
    fn the_session_menu_opens_the_tunnel_page_directly() {
        let src = include_str!("chrome.rs");
        let prod = src.split("\n#[cfg(test)]\nmod tests {").next().unwrap();
        assert!(prod.len() < src.len(), "测试模块分界变了");
        let at = prod
            .find("icon::menu_item(ui, Glyph::Tunnel, \"隧道管理器…\", true).clicked()")
            .expect("「会话」菜单里没有隧道管理器入口");
        let body = &prod[at..at + 400];
        assert!(
            body.contains("ui_state.session_manager_open = true;")
                && body.contains("ui_state.manager_mode = ManagerMode::Tunnels;"),
            "隧道管理器入口没落到隧道页:{body}"
        );
    }

    /// F155:「配置」菜单里必须留一个常驻的「导出脱敏日志…」入口 —— 只放设置
    /// 弹窗里的话,用户在「把日志发我看看」这个语境下找不到它。
    ///
    /// **扎的是源码结构**(菜单项要展开 `menu_button` 才画得出来,跑帧测不到),
    /// 且**先切掉测试模块**再找 needle —— `include_str!` 拿到的是含这条测试
    /// 自己的全文,不切的话 needle 字面量写在测试体里就已经让 `contains`
    /// 恒真了(本项目记过这个恒绿模式)。`str::split` 找不到分隔符时会把整串
    /// 原样还回来,所以额外钉一条「切完确实变短了」的兜底。
    ///
    /// 自证会变红:把 `chrome.rs` 里「导出脱敏日志…」那个菜单项删掉。
    #[test]
    fn the_settings_menu_has_a_permanent_entry_to_export_the_redacted_log() {
        let src = include_str!("chrome.rs");
        let prod = src
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("测试模块分界变了,这条测试的锚点失效了");
        assert!(
            prod.len() < src.len(),
            "没能切掉测试模块 —— 下面这条断言会恒真"
        );
        assert!(
            prod.contains(
                "icon::menu_item(ui, Glyph::Document, \"导出脱敏日志…\", true).clicked()"
            ),
            "「配置」菜单里没有导出脱敏日志的常驻入口"
        );
    }

    /// F273:「配置」菜单里必须有一个**常驻的手动备份入口**。
    ///
    /// 只有定时的话,用户在「我刚改完一堆会话，现在要重装系统」这个语境下
    /// 没有任何办法让它立刻推一份 —— 而那正是最需要备份的一刻。
    ///
    /// **扎的是源码结构**(菜单项要展开 `menu_button` 才画得出来,跑帧测不到),
    /// 且**先切掉测试模块**再找 needle —— `include_str!` 拿到的是含这条测试
    /// 自己的全文。`str::split` 找不到分隔符时会把整串原样还回来,所以额外
    /// 钉一条「切完确实变短了」的兜底。
    ///
    /// 照抄同文件 `the_settings_menu_has_a_permanent_entry_to_export_the_redacted_log`
    /// 的形态。**刻意不用同文件另一条(F156 那条)的「靠行首缩进躲开自己」写法**:
    /// 那招能成立只是因为测试体里的 needle 带反斜杠转义、字节恰好与生产代码不同,
    /// 一旦有人把它抽成常量或改写成 raw string 就当场恒真。
    ///
    /// 自证会变红:把 `chrome.rs` 里「立刻备份到云」那个菜单项删掉。
    #[test]
    fn the_config_menu_has_a_permanent_entry_to_back_up_now() {
        let src = include_str!("chrome.rs");
        let prod = src
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("测试模块分界变了,这条测试的锚点失效了");
        assert!(
            prod.len() < src.len(),
            "没能切掉测试模块 —— 下面这条断言会恒真"
        );
        assert!(
            prod.contains(
                "if icon::menu_item(ui, Glyph::CloudUp, \"立刻备份到云\", true).clicked() {"
            ),
            "「配置」菜单里没有手动备份入口"
        );
    }

    /// F383:菜单栏三个菜单里每一项都走 `icon::menu_item` —— 新加一项忘了配
    /// 图标的话,文字会比别的项靠左一截,只有人眼看得出来。
    ///
    /// 扎源码结构(菜单要展开才画得出来)。先切测试模块、再**剥掉注释行**:
    /// 注释里提到 `ui.button(` 不该算违规,注释里的字面量也不该让它假绿。
    ///
    /// 自证会变红:把任一菜单项改回 `ui.button("…")`。
    #[test]
    fn every_menu_item_in_the_menu_bar_has_an_icon() {
        let src = include_str!("chrome.rs");
        let prod = src.split("\n#[cfg(test)]\nmod tests {").next().unwrap();
        assert!(prod.len() < src.len(), "测试模块分界变了");
        let body = prod
            .split("egui::menu::bar(ui, |ui| {")
            .nth(1)
            .expect("找不到菜单栏");
        let body = body
            .split("toolbar::show_in(")
            .next()
            .expect("找不到菜单栏的结尾");
        let code: String = body
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        for bare in ["ui.button(", "Button::new("] {
            assert!(!code.contains(bare), "菜单栏里还有没配图标的菜单项:{bare}");
        }
        assert!(
            code.matches("icon::menu_item(").count() >= 17,
            "菜单项数对不上,切片可能切错了地方"
        );
    }

    #[test]
    fn status_text_connected_single_pane() {
        let (left, right) = status_text(1, true);
        assert_eq!(left, "1 屏 · 已连接");
        assert_eq!(right, "UTF-8");
    }

    #[test]
    fn status_text_disconnected() {
        let (left, _) = status_text(1, false);
        assert_eq!(left, "1 屏 · 未连接");
    }

    /// 分屏(F30)落地后 N 会变;格式化提前按多屏写好,免得那时再动状态栏。
    #[test]
    fn status_text_multi_pane() {
        let (left, _) = status_text(4, true);
        assert_eq!(left, "4 屏 · 已连接");
    }

    /// 色点不进字符串:它要按连接态分别用 ok / fg_faint 上色,
    /// 混在文本里就只能是一个颜色。
    #[test]
    fn status_text_carries_no_dot_glyph() {
        let (left, right) = status_text(1, true);
        assert!(!left.contains('●'), "色点应由调用方单独上色绘制");
        assert!(!right.contains('●'));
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

    fn run_status(session_color: Option<egui::Color32>) -> usize {
        let ctx = egui::Context::default();
        // 跑两帧:egui 的面板/Area 默认 `fade_in`,第一帧 opacity=0 会让
        // `Painter::add` 把所有形状记成 `Shape::Noop`,数出来全是 0。
        // 同 `ui/mod.rs::rendered_text` 的做法。
        let _ = ctx.run(Default::default(), |ctx| {
            status_bar(
                ctx,
                &crate::theme::MULLION_DARK,
                1,
                true,
                None,
                None,
                None,
                session_color,
                None,
                None,
                None,
                &mut false,
                &mut false,
                &mut None,
            );
        });
        let out = ctx.run(Default::default(), |ctx| {
            status_bar(
                ctx,
                &crate::theme::MULLION_DARK,
                1,
                true,
                None,
                None,
                None,
                session_color,
                None,
                None,
                None,
                &mut false,
                &mut false,
                &mut None,
            );
        });
        count_shapes(&out.shapes)
    }

    /// 状态栏文字的**绘制顺序**。`right_to_left` 布局里先画的在最右,
    /// 所以这个顺序就是视觉上从右往左。
    fn status_texts(
        automation: Option<&str>,
        tunnel: Option<&crate::tunnels::Indicator>,
        selection_path: Option<&crate::files::reveal::StatusPath>,
        cloud: Option<&CloudCell>,
        win_link: Option<&str>,
    ) -> Vec<String> {
        let ctx = egui::Context::default();
        let mut acc = Vec::new();
        // 同 `run_status`:面板首帧 `fade_in`,形状全被记成 Noop,必须跑两帧。
        for _ in 0..2 {
            let out = ctx.run(Default::default(), |ctx| {
                status_bar(
                    ctx,
                    &crate::theme::MULLION_DARK,
                    1,
                    true,
                    None,
                    automation,
                    tunnel,
                    None,
                    selection_path,
                    cloud,
                    win_link,
                    &mut false,
                    &mut false,
                    &mut None,
                );
            });
            acc.clear();
            fn walk(s: &egui::Shape, out: &mut Vec<String>) {
                match s {
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                    egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                    _ => {}
                }
            }
            out.shapes.iter().for_each(|cs| walk(&cs.shape, &mut acc));
        }
        acc
    }

    /// F115:隧道那一格排在自动化和编码之间。三条信息挤在同一个右对齐区里,
    /// 顺序一变用户就得每次重新找 —— 而这一格恰恰是「有没有出事」的那一格。
    #[test]
    fn status_bar_shows_the_tunnel_indicator_between_automation_and_encoding() {
        let ind = crate::tunnels::Indicator {
            text: "隧道 1/2 ↻".to_string(),
            severity: crate::tunnels::Severity::Warn,
        };
        let texts = status_texts(Some("自动化已就绪"), Some(&ind), None, None, None);
        let pos = |needle: &str| {
            texts
                .iter()
                .position(|s| s.contains(needle))
                .unwrap_or_else(|| panic!("状态栏没画出「{needle}」:{texts:?}"))
        };
        assert!(
            pos("自动化") < pos("隧道"),
            "隧道要排在自动化之后:{texts:?}"
        );
        assert!(pos("隧道") < pos("UTF-8"), "隧道要排在编码之前:{texts:?}");
    }

    /// F369:点隧道指示器,写回那一格的矩形(浮层贴着它弹)。
    ///
    /// 自证会变红:删掉 `*tunnel_click = Some(r.rect);`。
    #[test]
    fn clicking_the_tunnel_indicator_reports_its_rect() {
        let ind = crate::tunnels::Indicator {
            text: "隧道 0/3".to_string(),
            severity: crate::tunnels::Severity::Calm,
        };
        let ctx = egui::Context::default();
        let frame = |input: egui::RawInput, click: &mut Option<egui::Rect>| {
            let out = ctx.run(input, |ctx| {
                status_bar(
                    ctx,
                    &crate::theme::MULLION_DARK,
                    1,
                    true,
                    None,
                    None,
                    Some(&ind),
                    None,
                    None,
                    None,
                    None,
                    &mut false,
                    &mut false,
                    click,
                );
            });
            let mut pos = None;
            fn walk(s: &egui::Shape, pos: &mut Option<egui::Pos2>) {
                match s {
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, pos)),
                    egui::Shape::Text(t) if t.galley.text() == "隧道 0/3" => {
                        *pos = Some(t.pos + t.galley.size() / 2.0)
                    }
                    _ => {}
                }
            }
            out.shapes.iter().for_each(|cs| walk(&cs.shape, &mut pos));
            pos
        };
        let mut click = None;
        let mut pos = None;
        for _ in 0..2 {
            pos = frame(Default::default(), &mut click);
        }
        let pos = pos.expect("指示器没画出来");
        assert!(click.is_none(), "没点就不该有回报");
        let mut input = egui::RawInput::default();
        for pressed in [true, false] {
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
        frame(input, &mut click);
        let r = click.expect("点了指示器没有回报");
        assert!(r.contains(pos), "回报的矩形不是那一格:{r:?} vs {pos:?}");
    }

    /// 一条都没**配置**时不占格(F369 起配了就常驻,`None` 只剩这一种来源,
    /// 见 `tunnels::indicator_is_always_shown_once_something_is_configured`)。
    #[test]
    fn status_bar_has_no_tunnel_indicator_when_none_configured() {
        let texts = status_texts(None, None, None, None, None);
        assert!(
            !texts.iter().any(|s| s.contains("隧道")),
            "一条隧道都没配置时不该占一格:{texts:?}"
        );
    }

    /// F242 **接线守护**:`status_cell` 那对纯函数测得再扎实,也保证不了
    /// 状态栏真的调了它 —— 「纯函数测得扎实、接线没人看着」是本项目反复踩中
    /// 的恒绿形态。这一条盯的是「这一格真的画在了屏幕上,而且排在左栏之后、
    /// 右侧几格之前」。
    ///
    /// 自证会变红:把 `status_bar` 里那个 `if let Some(sp) = selection_path`
    /// 整块删掉。
    #[test]
    fn the_selected_path_is_painted_between_the_left_column_and_the_right_ones() {
        let sp = crate::files::reveal::StatusPath {
            from: None,
            to: Some("node-b".to_string()),
            path: "/data/x.rs".to_string(),
        };
        let texts = status_texts(None, None, Some(&sp), None, None);
        let pos = |needle: &str| {
            texts
                .iter()
                .position(|s| s.contains(needle))
                .unwrap_or_else(|| panic!("状态栏没画出「{needle}」:{texts:?}"))
        };
        assert!(pos("屏 ·") < pos("/data/x.rs"), "排在左栏之后:{texts:?}");
        assert!(pos("/data/x.rs") < pos("UTF-8"), "排在编码之前:{texts:?}");
        assert!(
            texts.iter().any(|s| s.contains("node-b")),
            "目的地节点名也要画出来:{texts:?}"
        );
    }

    /// 没选中路径时**不占格**,理由同隧道那条:状态栏每多常驻一格,别的信息
    /// 就少一分被看见的机会。
    #[test]
    fn nothing_selected_means_no_path_cell_at_all() {
        let texts = status_texts(None, None, None, None, None);
        assert_eq!(
            texts.iter().filter(|s| s.contains('·')).count(),
            1,
            "只该有左栏那一处 `·`:{texts:?}"
        );
    }

    /// 状态栏的云指示器在**没配置时不占格**(同隧道指示器那条理由:
    /// 每多一格常驻信息,别的信息就少一分被看见的机会)。
    ///
    /// **判据是两态的条数差,不只是「没有『云』字」。** 只判没有「云」字的话,
    /// 「`None` 时画一个空标签」这条变异逃得掉 —— 空串里当然没有「云」,
    /// 而格子实实在在占掉了。条数差把「根本没画」(差 0)、「画了」(差 1)、
    /// 「跟着多画了别的」(差 ≥2)三种分开。
    #[test]
    fn the_cloud_cell_is_absent_when_cloud_backup_is_off() {
        let off = status_texts(None, None, None, None, None);
        let cell = CloudCell {
            text: "云 已备份 #1".into(),
            severity: crate::tunnels::Severity::Calm,
        };
        let on = status_texts(None, None, None, Some(&cell), None);
        assert!(
            !off.iter().any(|t| t.contains("云")),
            "关着的时候还占了一格:{off:?}"
        );
        assert_eq!(
            on.len(),
            off.len() + 1,
            "开关两态画出来的文字条数应该正好差一条。差 0 = 那一格根本没画;\
             差 ≥2 = 有别的东西跟着变了。off={off:?} on={on:?}"
        );
    }

    /// 配了就必须画出来,而且**失败要看得见**。
    /// 「静默失败」是备份功能唯一致命的失败模式 —— 用户以为有备份,直到需要
    /// 它的那天才发现没有。
    #[test]
    fn a_failing_cloud_backup_is_shown_in_the_status_bar() {
        let cell = CloudCell {
            text: "云 备份失败".into(),
            severity: crate::tunnels::Severity::Danger,
        };
        let texts = status_texts(None, None, None, Some(&cell), None);
        assert!(
            texts.iter().any(|t| t.contains("备份失败")),
            "备份失败没出现在状态栏:{texts:?}"
        );
    }

    /// 三档严重度必须落在调色板的三格上,而且**三格必须真的分得开**。
    ///
    /// 前三条钉「取的是哪一格」:把三档全写成 `t.fg_muted`(实测过,
    /// 这个变异能让 25 条测试全绿通过)会当场变红。
    ///
    /// 后三条钉「分得开」:只有前三条的话,哪天有人把调色板里的 `warn`
    /// 调成跟 `fg_muted` 一样的值,映射条条正确而屏幕上三档还是一个样 ——
    /// 判据落在「读回了源码」这一层,看不出用户那边有没有差别。
    #[test]
    fn the_three_severities_get_three_colors_that_are_actually_different() {
        use crate::tunnels::Severity::{Calm, Danger, Warn};
        let t = &crate::theme::MULLION_DARK;
        assert_eq!(severity_color(t, Calm), theme::c32(t.fg_muted));
        assert_eq!(severity_color(t, Warn), theme::c32(t.warn));
        assert_eq!(severity_color(t, Danger), theme::c32(t.danger));
        assert_ne!(
            severity_color(t, Calm),
            severity_color(t, Warn),
            "正常与告警同色 —— 状态栏上分不出来"
        );
        assert_ne!(
            severity_color(t, Warn),
            severity_color(t, Danger),
            "告警与危险同色 —— 状态栏上分不出来"
        );
        assert_ne!(
            severity_color(t, Calm),
            severity_color(t, Danger),
            "正常与危险同色 —— 「备份失败」跟「已备份」长得一样"
        );
    }

    /// 状态栏里**不许再出现裸的 severity match** —— 唯一合法的那份在
    /// `severity_color` 里,它有守护。把 match 重新内联回 `status_bar`
    /// 的话,上面那条纯函数测试照样全绿,而屏幕上两格又塌成一个色:
    /// 这正是本项目登记过的「量具存在≠接在那条路上」。
    ///
    /// 自证会变红:把任一格的 `severity_color(t, ..)` 换回内联的三档 match。
    #[test]
    fn the_status_bar_cells_go_through_severity_color() {
        let src = include_str!("chrome.rs");
        let prod = src
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("测试模块分界变了,这条测试的锚点失效了");
        assert!(
            prod.len() < src.len(),
            "没能切掉测试模块 —— 下面会考到测试自己"
        );
        let body = prod
            .split("pub fn status_bar(")
            .nth(1)
            .expect("没有 status_bar");
        let body = body.split("\nfn ").next().unwrap_or(body);
        assert!(
            !body.contains("Severity::Danger =>"),
            "`status_bar` 里又出现了裸的 severity match —— 它没有守护,\
             三档塌成一档不会有任何测试变红:\n{body}"
        );
        assert_eq!(
            body.matches("severity_color(t,").count(),
            2,
            "状态栏上该有两格按严重度上色(隧道、云端备份),实际 {} 处走了 \
             `severity_color`。新加的格子也要走它,否则它天生没有守护。",
            body.matches("severity_color(t,").count()
        );
    }

    /// F402:Windows 连接格有值才画,没值不占格;不走 `severity_color`。
    ///
    /// 自证会变红:把 `if let Some(w) = win_link` 改成无条件画,或删掉那段绘制。
    #[test]
    fn the_win_link_cell_is_drawn_only_when_there_is_one() {
        let off = status_texts(None, None, None, None, None);
        assert!(!off.iter().any(|t| t.contains("Windows 连接")), "{off:?}");
        let on = status_texts(None, None, None, None, Some("Windows 连接 2"));
        assert!(on.iter().any(|t| t == "Windows 连接 2"), "{on:?}");
        assert_eq!(on.len(), off.len() + 1, "多出的应恰好是这一格:{on:?}");
    }

    /// F281:错误格必须带复制按钮,且按钮只写 intent(出参),不在 ui 层摸
    /// 剪贴板 —— Ctrl+C 进不了 egui(T8),这颗按钮是用户唯一的带走通道。
    ///
    /// 自证会变红:把 `*copy_last_error = true` 删掉,或者在 `status_bar` 体内
    /// 直接写一句摸剪贴板的代码。
    #[test]
    fn the_error_cell_writes_a_copy_intent_instead_of_touching_the_clipboard() {
        let src = include_str!("chrome.rs");
        let prod = src
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("测试模块分界变了,这条测试的锚点失效了");
        assert!(
            prod.len() < src.len(),
            "没能切掉测试模块 —— 下面会考到测试自己"
        );
        let body = prod
            .split("pub fn status_bar(")
            .nth(1)
            .expect("没有 status_bar");
        let body = body.split("\nfn ").next().unwrap_or(body);
        assert!(
            body.contains("*copy_last_error = true"),
            "复制按钮没写 intent"
        );
        assert!(
            !body.contains("clipboard"),
            "chrome 里直接摸了剪贴板 —— 分层破了(IO 该在 app.rs 里做)"
        );
    }

    /// 画一帧带报错的状态栏,`input` 为这一帧的输入;返回画出来的全部文字
    /// 及其中心点。`dismissed` 是 `status_bar` 的 F312 出参。
    fn error_bar_frame(
        ctx: &egui::Context,
        input: egui::RawInput,
        dismissed: &mut bool,
    ) -> Vec<(String, egui::Pos2)> {
        fn walk(s: &egui::Shape, out: &mut Vec<(String, egui::Pos2)>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(t) => {
                    out.push((t.galley.text().to_string(), t.pos + t.galley.size() / 2.0))
                }
                _ => {}
            }
        }
        let out = ctx.run(input, |ctx| {
            status_bar(
                ctx,
                &crate::theme::MULLION_DARK,
                1,
                true,
                Some("写入 sessions.toml 失败"),
                None,
                None,
                None,
                None,
                None,
                None,
                &mut false,
                dismissed,
                &mut None,
            );
        });
        let mut acc = Vec::new();
        out.shapes.iter().for_each(|cs| walk(&cs.shape, &mut acc));
        acc
    }

    /// F312:状态栏上的报错能被「×」收掉。`last_error` 全程序没有任何地方清成
    /// `None`,不给这颗按钮的话红字从出现起挂到重启。
    ///
    /// 判据是**真点一下**之后下一帧报错不再画出来,不是源码里有没有「×」。
    /// 自证会变红:删掉 `*error_dismissed = true;`,或把 `if let` 里的
    /// `*error_dismissed` 判断拿掉。
    #[test]
    fn clicking_the_cross_takes_the_error_off_the_status_bar() {
        let ctx = egui::Context::default();
        let mut dismissed = false;
        let mut texts = Vec::new();
        // 面板首帧 `fade_in`,形状全是 Noop —— 跑两帧(同 `run_status`)。
        for _ in 0..2 {
            texts = error_bar_frame(&ctx, Default::default(), &mut dismissed);
        }
        assert!(
            texts.iter().any(|(s, _)| s.contains("sessions.toml")),
            "前提不成立:报错根本没画出来 {texts:?}"
        );
        let pos = texts
            .iter()
            .find(|(s, _)| s == "×")
            .map(|(_, p)| *p)
            .unwrap_or_else(|| panic!("状态栏报错旁边没有「×」:{texts:?}"));
        let mut input = egui::RawInput::default();
        for pressed in [true, false] {
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
        let _ = error_bar_frame(&ctx, input, &mut dismissed);
        assert!(dismissed, "点了「×」没有写出参");
        let texts = error_bar_frame(&ctx, Default::default(), &mut dismissed);
        assert!(
            !texts.iter().any(|(s, _)| s.contains("sessions.toml")),
            "收起之后报错还挂在状态栏上:{texts:?}"
        );
        assert!(
            texts.iter().any(|(s, _)| s == "UTF-8"),
            "收起报错把常规右栏也带没了:{texts:?}"
        );
    }

    /// 画两帧已连接态的菜单栏,返回 (「会话」二字的中心 y, 第 0 颗布局按钮的矩形)。
    fn menu_geometry() -> (f32, egui::Rect) {
        fn find(s: &egui::Shape, needle: &str) -> Option<egui::Pos2> {
            match s {
                egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, needle)),
                egui::Shape::Text(t) if t.galley.text() == needle => {
                    Some(t.pos + t.galley.size() / 2.0)
                }
                _ => None,
            }
        }
        let ctx = egui::Context::default();
        let mut ui_state = UiState::default();
        let mut shapes = Vec::new();
        // 面板首帧 `fade_in`,形状全是 Noop —— 跑两帧(同 `run_status`)。
        for _ in 0..2 {
            shapes = ctx
                .run(Default::default(), |ctx| {
                    top_menu(
                        ctx,
                        &crate::theme::MULLION_DARK,
                        &mut ui_state,
                        true,
                        None,
                        0,
                    );
                })
                .shapes;
        }
        let menu = shapes
            .iter()
            .find_map(|cs| find(&cs.shape, "会话"))
            .expect("菜单栏上没画出「会话」");
        let btn = ctx
            .read_response(toolbar::button_id(0))
            .expect("已连接态没画出布局按钮组")
            .rect;
        (menu.y, btn)
    }

    /// F313:「会话/配置/关于」在菜单栏里垂直居中。
    ///
    /// 判据是**画出来的文字中心**对栏的中线,不是源码里有没有那两句
    /// `interact_size`。菜单栏从 0 开始(顶层面板),中线就是 `menu_px() / 2`。
    ///
    /// 自证会变红:删掉 `menu::bar` 前那句 `interact_size.y = ui.available_height()`
    /// —— 菜单行退回约 20 高、贴着内容区顶部,文字中心上移约 3 点。
    #[test]
    fn the_menu_titles_sit_on_the_bars_center_line() {
        let (y, _) = menu_geometry();
        let mid = menu_px() / 2.0;
        assert!(
            (y - mid).abs() <= 1.0,
            "「会话」中心 y={y},菜单栏中线 {mid} —— 没有垂直居中"
        );
    }

    /// F313:布局按钮组的凹槽上下都离菜单栏边缘留白 `MENU_MARGIN_Y`,且凹槽
    /// 自身也居中 —— 菜单项和按钮组得在同一条中线上,否则一高一低。
    ///
    /// 自证会变红:把 `MENU_MARGIN_Y` 改回 3(留白不够),或把 `BTN_PAD` 改回 3
    /// 而不动菜单栏(凹槽顶出去)。
    #[test]
    fn the_preset_group_leaves_a_margin_above_and_below_and_is_centered() {
        let (_, btn) = menu_geometry();
        let top = btn.top() - toolbar::GROUP_PAD;
        let bottom = btn.bottom() + toolbar::GROUP_PAD;
        assert!(
            top >= 6.0 - 0.5 && menu_px() - bottom >= 6.0 - 0.5,
            "凹槽 y={top}..{bottom},菜单栏高 {} —— 上下留白不足 6",
            menu_px()
        );
        let mid = menu_px() / 2.0;
        assert!(
            (btn.center().y - mid).abs() <= 1.0,
            "按钮组中心 y={},菜单栏中线 {mid} —— 与菜单项不在同一条线上",
            btn.center().y
        );
        assert_eq!(menu_px(), 38.0, "F313 定的菜单栏高是 38");
    }

    /// F100:菜单栏与状态栏也要登记 —— 走查里「状态栏那行字太靠边」这类反馈
    /// 很常见,标不到它就得回到「用嘴描述」。
    ///
    /// 自证会变红:注释掉 `top_menu` / `status_bar` 末尾任一句 `annotate::mark`。
    #[test]
    fn annotate_mode_registers_the_menu_and_status_bars() {
        let ctx = egui::Context::default();
        let mut ui_state = UiState::default();
        annotate::toggle(&ctx);
        let mut paths = Vec::new();
        // 同 `run_status`:面板首帧 `fade_in`,跑两帧再取。
        for _ in 0..2 {
            let _ = ctx.run(Default::default(), |ctx| {
                top_menu(
                    ctx,
                    &crate::theme::MULLION_DARK,
                    &mut ui_state,
                    true,
                    None,
                    0,
                );
                status_bar(
                    ctx,
                    &crate::theme::MULLION_DARK,
                    1,
                    true,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    &mut false,
                    &mut false,
                    &mut None,
                );
                paths = annotate::spot_paths(ctx);
            });
        }
        assert!(
            paths.iter().any(|p| p == "菜单栏"),
            "菜单栏没登记:{paths:?}"
        );
        assert!(
            paths.iter().any(|p| p == "状态栏"),
            "状态栏没登记:{paths:?}"
        );
    }

    // ⑦:走 `tab_bar_inner(.., true)` 而不是 `tab_bar` —— 标签栏默认隐藏了,
    // 这个辅助函数被下面几条测试复用,守的是「开关打开时的行为」,不该跟着
    // 开关一起失效。
    fn tab_titles(views: &[TabView<'_>]) -> Vec<String> {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let mut acc = Vec::new();
        // 同 `run_status`:面板首帧 `fade_in`,形状全被记成 Noop,必须跑两帧。
        for _ in 0..2 {
            let out = ctx.run(Default::default(), |ctx| {
                tab_bar_inner(ctx, &crate::theme::MULLION_DARK, views, true);
            });
            acc.clear();
            fn walk(s: &egui::Shape, out: &mut Vec<String>) {
                match s {
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                    egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                    _ => {}
                }
            }
            out.shapes.iter().for_each(|cs| walk(&cs.shape, &mut acc));
        }
        acc
    }

    /// S3 / spec F36 验收:**只剩一个标签也画标签栏**。
    ///
    /// 标签栏的显隐是一次高度跳变,整幅终端要跟着 reflow 发 `window_change`
    /// (T4)。「只剩一个就自动隐藏」等于把这条最昂贵的重排绑在「关掉倒数第二个
    /// 标签」这个高频动作上,而用户看到的是整屏 TUI 抖一下。
    ///
    /// 自证会变红:在 `tab_bar` 开头加 `if views.len() < 2 { return None; }`。
    #[test]
    fn tab_bar_is_shown_even_with_a_single_tab() {
        let views = [TabView {
            title: "build-01",
            active: true,
            session_id: None,
            appearance: None,
            color: None,
            attention: false,
        }];
        let texts = tab_titles(&views);
        assert!(
            texts.iter().any(|s| s.contains("build-01")),
            "只剩一个标签时标签栏消失了:{texts:?}"
        );
    }

    /// F122:标签底色从「底部横杠」改成整块背景之后,`TabView.color`(有效色)
    /// 该不该染已经在 `app.rs` 构造时用 `should_paint`/`ColorTarget::Tab` 判完
    /// (那道闸门由 `badge::should_paint_only_where_apply_to_says_so` 守着,
    /// 不该在这里重测)——这条测试收窄成只测「染了色确实进了渲染」。
    ///
    /// 数「这个颜色的填充矩形」而不是数图形总数:活动标签无论有没有色都会画
    /// 一块底,总数不变,数总数这条断言会恒绿。
    ///
    /// 自证会变红:把 `one_tab` 里 `tab_fill(node, v.active, t)` 换成恒
    /// `tab_fill(None, v.active, t)`。
    // ⑦:走 `tab_bar_inner(.., true)` 而不是 `tab_bar` —— 标签栏默认隐藏了,
    // 这条测试守的是「开关打开时的行为」,不该跟着开关一起失效。
    #[test]
    fn active_tab_paints_its_effective_color_as_full_background() {
        let color = egui::Color32::from_rgb(0x1e, 0x88, 0xe5);

        fn fills_of(views: &[TabView<'_>], want: egui::Color32) -> usize {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(1.0);
            // 显式推进时间而不是跑两帧靠墙钟:这条测试比的是**颜色**,
            // `fade_in` 半路上的不透明度会把 RGB 一起缩放(premultiplied),
            // 颜色就对不上了。同 `pane_title` 里
            // `icon_backdrop_uses_the_pane_title_target_not_list_item` 的做法。
            let mut out = None;
            for time in [0.0f64, 1.0] {
                out = Some(ctx.run(
                    egui::RawInput {
                        time: Some(time),
                        ..Default::default()
                    },
                    |ctx| {
                        tab_bar_inner(ctx, &crate::theme::MULLION_DARK, views, true);
                    },
                ));
            }
            fn walk(s: &egui::Shape, want: egui::Color32) -> usize {
                match s {
                    egui::Shape::Vec(v) => v.iter().map(|s| walk(s, want)).sum(),
                    egui::Shape::Rect(r) if r.fill == want => 1,
                    _ => 0,
                }
            }
            out.unwrap()
                .shapes
                .iter()
                .map(|cs| walk(&cs.shape, want))
                .sum()
        }

        let none = [TabView {
            title: "build-01",
            active: true,
            session_id: None,
            appearance: None,
            color: None,
            attention: false,
        }];
        assert_eq!(
            fills_of(&none, color),
            0,
            "没配有效色的标签不该出现这个颜色的填充"
        );

        let colored = [TabView {
            title: "build-01",
            active: true,
            session_id: None,
            appearance: None,
            color: Some(color),
            attention: false,
        }];
        assert_eq!(
            fills_of(&colored, color),
            1,
            "配了有效色的活动标签,底色应该恰好用这个颜色整块画一次"
        );
    }

    /// F122:标签底色四象限。有色时整块上色(活动满色、非活动降一档),
    /// 无色时维持原来的两档主题底色。
    ///
    /// 自证会变红:让非活动有色标签也返回满色 —— 第二条断言会红。
    #[test]
    fn tab_fill_covers_the_four_cases() {
        let t = &crate::theme::MULLION_DARK;
        let c = egui::Color32::from_rgb(0xe0, 0x67, 0x67);
        assert_eq!(tab_fill(Some(c), true, t), c, "活动 + 有色 = 满色");
        assert_ne!(tab_fill(Some(c), false, t), c, "非活动要降一档");
        assert_ne!(
            tab_fill(Some(c), false, t),
            theme::c32(t.bar_tool),
            "降一档不等于不上色"
        );
        assert_eq!(tab_fill(None, true, t), theme::c32(t.panel_head));
        assert_eq!(tab_fill(None, false, t), theme::c32(t.bar_tool));
    }

    /// F122/D5:取值序的判据要有一个测得着的落点(`effective_tab_color`),
    /// 不是在测试体里现造一个闭包重新定义一遍语义 —— 那样测的是
    /// `Option::or` 自己的行为,跟生产代码里真正的取值序毫无连接,写反了
    /// 也照样绿(本项目记过教训的「常量重言式」恒绿模式)。
    ///
    /// 自证会变红:把 `effective_tab_color` 里 `override_color.or(session_color)`
    /// 的两边对调。
    #[test]
    fn the_override_colour_wins_over_the_session_colour() {
        let over = egui::Color32::from_rgb(1, 2, 3);
        let session = egui::Color32::from_rgb(4, 5, 6);
        assert_eq!(effective_tab_color(Some(over), Some(session)), Some(over));
        assert_eq!(effective_tab_color(None, Some(session)), Some(session));
        assert_eq!(effective_tab_color(None, None), None);
    }

    /// 标签栏占了中央区多少高度。`None` = 这一帧根本没画标签栏。
    ///
    /// ⑦:走 `tab_bar_inner(.., true)` 而不是 `tab_bar` —— 标签栏默认隐藏了,
    /// 这条测试守的是「开关打开时的行为」,不该跟着开关一起失效。
    fn bar_height(tabs: usize) -> f32 {
        let views: Vec<TabView<'_>> = (0..tabs)
            .map(|i| TabView {
                title: "build-01",
                active: i == 0,
                session_id: None,
                appearance: None,
                color: None,
                attention: false,
            })
            .collect();
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let mut h = 0.0;
        for _ in 0..2 {
            let _ = ctx.run(Default::default(), |ctx| {
                tab_bar_inner(ctx, &crate::theme::MULLION_DARK, &views, true);
                h = ctx.screen_rect().height() - ctx.available_rect().height();
            });
        }
        h
    }

    /// **T4 链路的入口**:标签栏一旦出现就吃掉中央区的高度,而且**高度恒定**。
    ///
    /// 两条断言各挡一件事:
    /// 1. **占位**:`central_px` 是 `compute_geoms` → `apply_geometry` →
    ///    `window_change` 这条链的源头。标签栏不占位就意味着它画在终端上面 ——
    ///    遮住第一行,还吃掉那一行的指针事件(T8 变体)。
    /// 2. **恒高**:launcher 态(零标签,栏里只有 `+`)与有标签时必须一样高。
    ///    实测过 `exact_height` 在 egui 0.30 只是**下限**、内容更高会把面板撑开
    ///    (零标签时内容自然高 24 < 30,靠 `exact_height` 顶到 30;有标签时恰好
    ///    30)。也就是说这条承诺全靠 `exact_height` 那个数比内容大——标签内容
    ///    哪天长高一点(加个状态点、换个字号),有标签时会撑高而 launcher 态不会,
    ///    于是「连上第一台机」凭空多一次高度跳变 = 整幅终端 reflow。
    ///
    /// 自证会变红:把 `exact_height(tab_bar_px())` 改成 `exact_height(0.0)`
    /// (第 2 条红),或把 `TopBottomPanel` 换成不参与面板空间分配的 `Area`
    /// (第 1 条红)。
    #[test]
    fn tab_bar_takes_a_constant_slice_of_the_central_rect() {
        let one = bar_height(1);
        assert!(
            one >= tab_bar_px(),
            "标签栏只占了 {one} 点,至少该占 {}(没占位 = 它盖在终端上面)",
            tab_bar_px()
        );
        for tabs in [0usize, 2, 8] {
            let h = bar_height(tabs);
            assert!(
                (h - one).abs() < 0.5,
                "{tabs} 个标签时标签栏高 {h},1 个标签时高 {one} —— 高度一变\
                 整幅终端就要 reflow 发 window_change(T4)"
            );
        }
    }

    /// F337:标签上的待办圆点画出来且过 F100 登记(矩形非空、落在该标签内;
    /// 有底色的标签同样);没有待办就不登记。
    ///
    /// 自证会变红:删掉 `one_tab` 里 `if v.attention { .. }` 那一段。
    #[test]
    fn a_tab_with_attention_shows_and_registers_its_dot() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        annotate::toggle(&ctx);
        let views = [
            TabView {
                title: "build-01",
                active: true,
                session_id: None,
                appearance: None,
                color: None,
                attention: false,
            },
            TabView {
                title: "build-02",
                active: false,
                session_id: None,
                appearance: None,
                color: None,
                attention: true,
            },
            TabView {
                title: "build-03",
                active: false,
                session_id: None,
                appearance: None,
                color: Some(egui::Color32::from_rgb(200, 60, 60)),
                attention: true,
            },
        ];
        let mut paths = Vec::new();
        // 同 `annotate_mode_registers_the_tab_bar_and_each_tab`:面板首帧 fade_in,跑两帧再取。
        for _ in 0..2 {
            let _ = ctx.run(Default::default(), |ctx| {
                tab_bar_inner(ctx, &crate::theme::MULLION_DARK, &views, true);
                paths = annotate::spot_paths(ctx);
            });
        }
        assert!(
            !paths.iter().any(|p| p == "标签栏/标签 1/待办"),
            "{paths:?}"
        );
        for n in [2, 3] {
            let dot_path = format!("标签栏/标签 {n}/待办");
            assert!(paths.contains(&dot_path), "{paths:?}");
            let dot = annotate::spot_rect(&ctx, &dot_path).unwrap();
            let tab = annotate::spot_rect(&ctx, &format!("标签栏/标签 {n}")).unwrap();
            assert!(dot.is_positive(), "{dot:?}");
            assert!(tab.contains_rect(dot), "圆点 {dot:?} 不在标签 {tab:?} 内");
            assert!(dot.width() < tab.width() / 4.0, "圆点 {dot:?} 不该是整块宽");
        }
    }

    /// F100:标签栏、每个标签、每个关闭按钮、`+` 都要登记 —— 走查里
    /// 「第 2 个标签的 × 太小」这类反馈标不到就只能用嘴描述。
    ///
    /// 自证会变红:注释掉 `tab_bar` / `one_tab` 里任一句 `annotate::mark`。
    ///
    /// ⑦:走 `tab_bar_inner(.., true)` 而不是 `tab_bar` —— 标签栏默认隐藏了,
    /// 这条测试守的是「开关打开时的行为」,不该跟着开关一起失效。
    #[test]
    fn annotate_mode_registers_the_tab_bar_and_each_tab() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        annotate::toggle(&ctx);
        let views = [
            TabView {
                title: "build-01",
                active: true,
                session_id: None,
                appearance: None,
                color: None,
                attention: false,
            },
            TabView {
                title: "build-02",
                active: false,
                session_id: None,
                appearance: None,
                color: None,
                attention: false,
            },
        ];
        let mut paths = Vec::new();
        for _ in 0..2 {
            let _ = ctx.run(Default::default(), |ctx| {
                tab_bar_inner(ctx, &crate::theme::MULLION_DARK, &views, true);
                paths = annotate::spot_paths(ctx);
            });
        }
        for want in [
            "标签栏",
            "标签栏/新建",
            "标签栏/标签 1",
            "标签栏/标签 2",
            "标签栏/标签 2/关闭",
        ] {
            assert!(
                paths.iter().any(|p| p == want),
                "「{want}」没登记:{paths:?}"
            );
        }
    }

    /// F62:状态栏的会话色是**画**出来的一个小色块,不是拼进文本的字形。
    #[test]
    fn status_bar_paints_a_session_color_block_when_given_one() {
        let none = run_status(None);
        let with = run_status(Some(egui::Color32::from_rgb(0xe0, 0x67, 0x67)));
        assert!(
            with > none,
            "给了会话色就该多画一个色块(无 {none} 个图形,有 {with} 个)"
        );
    }

    /// 在渲染结果的形状树里找**第一处**含 `needle` 的文字中心点,用来给点击
    /// 事件定位。抄自 `files_panel`/`session_manager` 几处同名测试辅助
    /// (项目里没有跨文件复用的路子,按既有做法各自留一份)。
    fn find_text_pos(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<egui::Pos2> {
        fn walk(shape: &egui::Shape, needle: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Vec(v) => v.iter().find_map(|s| walk(s, needle)),
                egui::Shape::Text(ts) if ts.galley.text().contains(needle) => {
                    Some(ts.pos + ts.galley.size() / 2.0)
                }
                _ => None,
            }
        }
        shapes.iter().find_map(|cs| walk(&cs.shape, needle))
    }

    /// E1:点标签**标题文字**要能切换标签,不是只有空白处才有反应。
    ///
    /// 过去点标题文字那一片没反应:egui 0.30 默认 `selectable_labels = true`,
    /// 标题 `Label` 会 sense click 把命中抢走,而它自己什么也不做。
    ///
    /// 直接点渲染出来的标题**字形正中**(用 `find_text_pos` 从形状树里找),
    /// 而不是按标签矩形比例猜坐标 —— 这样才是真的在复现「点文字那一片」,
    /// 也不受标签宽度改动影响。
    ///
    /// (最初按 annotate 的 `spot_rect("标签栏/标签 2")` 取矩形,但那个 needle
    /// 对 `.contains()` 来说也匹配同一标签更早注册的
    /// `标签栏/标签 2/关闭`,取到的是 × 的矩形而不是整个标签 —— 点出来变成
    /// `Close`,是测试自己的取点方式有歧义,不是生产代码的锅,故换用
    /// `find_text_pos` 绕开。)
    ///
    /// 自证会变红:把标题 `Label` 的 `.selectable(false)` 去掉。
    ///
    /// ⑦:走 `tab_bar_inner(.., true)` 而不是 `tab_bar` —— 标签栏默认隐藏了,
    /// 这条测试守的是「开关打开时的行为」,不该跟着开关一起失效。
    #[test]
    fn clicking_anywhere_on_a_tab_switches_to_it() {
        let t = crate::theme::MULLION_DARK;
        // 标签 1 是活动的,点标签 2 的标题文字应该切过去。
        let views = [
            TabView {
                title: "第一个",
                active: true,
                session_id: None,
                appearance: None,
                color: None,
                attention: false,
            },
            TabView {
                title: "第二个",
                active: false,
                session_id: None,
                appearance: None,
                color: None,
                attention: false,
            },
        ];
        let ctx = egui::Context::default();
        // 两帧稳定布局(egui Panel 首帧 fade_in 只记 Shape::Noop)。
        let mut out = None;
        for _ in 0..2 {
            out = Some(ctx.run(egui::RawInput::default(), |ctx| {
                tab_bar_inner(ctx, &t, &views, true);
            }));
        }
        let pos = find_text_pos(&out.unwrap().shapes, "第二个").expect("标签栏该画出「第二个」");

        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::PointerMoved(pos));
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        });
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        });
        let mut got = None;
        let _ = ctx.run(input, |ctx| {
            got = tab_bar_inner(ctx, &t, &views, true);
        });
        assert_eq!(
            got,
            Some(TabAction::Switch(1)),
            "点标签 2 的标题文字没切过去 —— 标题 Label 把点击吃了"
        );
    }

    /// E2:双击标签 = 请求打开属性弹窗(改名 + 配色),不是切换。
    ///
    /// 两次点击挤在**同一帧**的一批事件里(抄 `files_panel.rs` 里
    /// `double_clicking_a_plain_file_opens_the_external_editor_instead_of_doing_nothing`
    /// 的做法):`RawInput::time` 必须显式给一个非零值 —— egui 0.30 的连击
    /// 计数看的是相对上一次点击的时间间隔,默认 `RawInput` 的 `time` 是
    /// `None`(按 0 处理),会和首帧的隐式 0 撞在一起判不出「两次」。
    ///
    /// 自证会变红:把 `props || double` 里的 `double` 去掉。
    ///
    /// ⑦:走 `tab_bar_inner(.., true)` 而不是 `tab_bar` —— 标签栏默认隐藏了,
    /// 这条测试守的是「开关打开时的行为」,不该跟着开关一起失效。
    #[test]
    fn double_clicking_a_tab_asks_for_the_properties_dialog() {
        let t = crate::theme::MULLION_DARK;
        let views = [
            TabView {
                title: "第一个",
                active: true,
                session_id: None,
                appearance: None,
                color: None,
                attention: false,
            },
            TabView {
                title: "第二个",
                active: false,
                session_id: Some(mullion_store::SessionId(1)),
                appearance: None,
                color: None,
                attention: false,
            },
        ];
        let ctx = egui::Context::default();
        let mut out = None;
        for _ in 0..2 {
            out = Some(ctx.run(egui::RawInput::default(), |ctx| {
                tab_bar_inner(ctx, &t, &views, true);
            }));
        }
        let pos = find_text_pos(&out.unwrap().shapes, "第二个").expect("标签栏该画出「第二个」");

        let mut input = egui::RawInput {
            time: Some(1.0),
            ..Default::default()
        };
        input.events.push(egui::Event::PointerMoved(pos));
        for _ in 0..2 {
            for pressed in [true, false] {
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::default(),
                });
            }
        }
        let mut got = None;
        let _ = ctx.run(input, |ctx| {
            got = tab_bar_inner(ctx, &t, &views, true);
        });
        assert_eq!(
            got,
            Some(TabAction::Props(1)),
            "双击标签 2 没请求属性弹窗(拿到的是 {got:?})"
        );
    }

    /// 右键点 `tab_title` 命中的标签打开右键菜单,再点菜单里含 `item_text`
    /// 的那一项,回它这一帧触发的 `TabAction`(`None` = 没触发,包括「按钮
    /// 被禁用点不动」)。
    ///
    /// 手法照抄 `session_manager::list::sftp_row_context_menu_connect_button_is_truly_unclickable_not_just_grey`:
    /// 真实指针事件右键打开菜单、`find_text_pos` 反推按钮矩形再点下去,不直接
    /// 读 `Response` 的 enabled 标记 —— 这样测的是「真的点不动/点得动」,
    /// 不是「看起来对不对」。
    ///
    /// ⑦:走 `tab_bar_inner(.., true)` 而不是 `tab_bar` —— 标签栏默认隐藏了,
    /// 这个辅助函数被下面的测试复用,守的是「开关打开时的行为」,不该跟着
    /// 开关一起失效。
    fn click_context_menu_item(
        t: &crate::theme::Theme,
        views: &[TabView<'_>],
        tab_title: &str,
        item_text: &str,
    ) -> Option<TabAction> {
        let ctx = egui::Context::default();
        let mut out = None;
        for _ in 0..2 {
            out = Some(ctx.run(egui::RawInput::default(), |ctx| {
                tab_bar_inner(ctx, t, views, true);
            }));
        }
        let tab_pos = find_text_pos(&out.unwrap().shapes, tab_title).expect("标签栏该画出这个标签");

        let secondary = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        let _ = ctx.run(
            egui::RawInput {
                events: vec![
                    egui::Event::PointerMoved(tab_pos),
                    secondary(tab_pos, true),
                    secondary(tab_pos, false),
                ],
                ..Default::default()
            },
            |ctx| {
                tab_bar_inner(ctx, t, views, true);
            },
        );

        // 菜单弹出用的是 `Area`,首次遇到某个 id 先做一趟不可见的 sizing
        // pass,真正把内容画出来要等下一帧,所以再空跑一帧。
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            tab_bar_inner(ctx, t, views, true);
        });
        let item_pos = find_text_pos(&out.shapes, item_text)
            .unwrap_or_else(|| panic!("右键菜单里应该画出了「{item_text}」"));

        let primary = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        let mut got = None;
        let _ = ctx.run(
            egui::RawInput {
                events: vec![
                    egui::Event::PointerMoved(item_pos),
                    primary(item_pos, true),
                    primary(item_pos, false),
                ],
                ..Default::default()
            },
            |ctx| {
                got = tab_bar_inner(ctx, t, views, true);
            },
        );
        got
    }

    /// F122/D6:标签属性(改名/配色)现在改的是 `Tab.title_override`/
    /// `color_override`,挂在标签自己身上,不再依赖会话记录 —— 快速连接开出
    /// 的标签(`session_id == None`)右键「重命名…」「设置颜色…」也必须点得动。
    ///
    /// 这条测试的前身(`has_session_gate_is_keyed_on_session_id_not_on_appearance`)
    /// 测的是「没有会话记录时必须禁用」,前提已被本 task 反转,原地改写成
    /// 「没有会话记录也必须能点」。
    ///
    /// 自证会变红:把 `one_tab` 右键菜单里的按钮换回
    /// `add_enabled(v.session_id.is_some(), ..)`。
    #[test]
    fn context_menu_items_are_clickable_even_without_a_session_record() {
        let t = crate::theme::MULLION_DARK;
        let quick_connect = [TabView {
            title: "快速连接",
            active: true,
            session_id: None,
            appearance: None,
            color: None,
            attention: false,
        }];
        assert_eq!(
            click_context_menu_item(&t, &quick_connect, "快速连接", "重命名…"),
            Some(TabAction::Props(0)),
            "没有会话记录的标签,右键「重命名…」现在也该能点通"
        );
        assert_eq!(
            click_context_menu_item(&t, &quick_connect, "快速连接", "设置颜色…"),
            Some(TabAction::Props(0)),
            "没有会话记录的标签,右键「设置颜色…」现在也该能点通"
        );
    }

    /// ⑦:标签栏现在默认隐藏 —— **一个像素都不占**(不是画成透明、也不是
    /// 高度置 0 的空 panel:空 panel 仍会分掉中央区,`central_px` 跟着变,
    /// 白发一次 `window_change`,T4)。
    ///
    /// 同时钉住「只是隐藏、没被删掉」:`tab_bar_inner(.., true)` 必须照旧
    /// 出条 —— 这条测试和下面三条既有测试一起构成「开关能翻回来」的证据。
    ///
    /// 自证会变红:把 `SHOW_TAB_BAR` 改回 `true`(第一条断言红);把
    /// `tab_bar_inner` 里的 `TopBottomPanel` 删掉(第二条红)。
    #[test]
    fn the_tab_bar_is_hidden_by_default_but_still_buildable() {
        let views = [TabView {
            title: "a",
            active: true,
            session_id: None,
            appearance: None,
            color: None,
            attention: false,
        }];

        let ctx = egui::Context::default();
        let t = crate::theme::MULLION_DARK;
        let mut before = 0.0;
        let mut after = 0.0;
        let _ = ctx.run(Default::default(), |ctx| {
            before = ctx.available_rect().height();
            tab_bar(ctx, &t, &views);
            after = ctx.available_rect().height();
        });
        assert!(
            (before - after).abs() < f32::EPSILON,
            "标签栏关掉之后还在吃中央区的高度({before} → {after})"
        );

        let ctx2 = egui::Context::default();
        let mut enabled_after = 0.0;
        let mut enabled_before = 0.0;
        let _ = ctx2.run(Default::default(), |ctx| {
            enabled_before = ctx.available_rect().height();
            tab_bar_inner(ctx, &t, &views, true);
            enabled_after = ctx.available_rect().height();
        });
        assert!(
            enabled_before - enabled_after > 1.0,
            "把开关打开之后标签栏应该照旧出条,实测中央区只矮了 {}",
            enabled_before - enabled_after
        );
    }
}
