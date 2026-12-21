//! egui UI 构建,与 app 事件循环解耦。build_ui 每帧在 egui ctx.run 闭包里调。
pub mod adb_ask;
pub mod annotate;
pub mod badge;
pub mod chrome;
pub mod dismiss;
pub mod edit_panel;
pub mod editor_find;
pub mod editor_window;
pub mod file_icon;
pub mod files_dialog;
pub mod files_panel;
pub mod glyphs;
pub mod group_manager;
pub mod highlight;
pub mod history;
pub mod host_key;
pub mod host_sshd_consent;
pub mod ico;
pub mod icon;
pub mod import_dialog;
pub mod launcher;
pub mod link_card;
pub mod memo_popup;
pub mod merge_confirm;
pub mod metrics;
pub mod overwrite_alert;
pub mod pack_dialog;
pub mod pane_edges;
pub mod pane_title;
pub mod password_field;
pub mod paste;
pub mod project_list;
pub mod project_manager;
pub mod project_nav;
pub mod project_pick;
pub mod project_row;
pub mod rehost;
pub mod restored;
pub mod search_box;
pub mod session_manager;
pub mod settings;
pub mod shortcuts;
pub mod tab_props;
pub mod toast;
pub mod toolbar;
pub mod transfer_panel;
pub mod tunnel_popup;
pub mod unlock;
pub mod win_link_confirm;

use std::sync::Arc;

use mullion_store::{GroupId, GroupRecord, SessionId, SessionRecord, TunnelId};

/// 给 egui 挂上系统 CJK 字体作回退。egui 只内嵌拉丁字体,中文菜单/状态栏否则
/// 全渲染成 tofu 方框。按存在顺序取第一个系统字体(Windows 一等公民);非 Windows
/// 或都找不到就静默返回,egui 用默认字体(不崩)。启动时对 egui_ctx 调一次即可。
pub fn install_cjk_font(ctx: &egui::Context) {
    // .ttc 用 FontData 默认 index 0(如 msyh.ttc face 0 = 微软雅黑 Regular)。
    const CANDIDATES: &[&str] = &[
        r"C:\Windows\Fonts\msyh.ttc",   // 微软雅黑
        r"C:\Windows\Fonts\simhei.ttf", // 黑体
        r"C:\Windows\Fonts\Deng.ttf",   // 等线
        r"C:\Windows\Fonts\simsun.ttc", // 宋体
    ];
    let Some(bytes) = CANDIDATES.iter().find_map(|p| std::fs::read(p).ok()) else {
        return;
    };
    // `Box::leak` 是刻意的:这份字体本来就要活到进程结束,leak 换来
    // `&'static [u8]` 才能走 `from_static`(Cow::Borrowed → epaint 用零拷贝的
    // FontRef)。`from_owned`(Cow::Owned)那条分支在 epaint 0.30 里是
    // `bytes.clone()` **再复制一整份**——msyh.ttc 约 19MB,双份 37.6MB
    // (VMMap 实测两个 18.79MB 堆块,N5)。本函数每进程只调一次(app.rs 建
    // egui_ctx 处),不存在反复泄漏。守护:tests::the_cjk_font_is_installed_once。
    let bytes: &'static [u8] = Box::leak(bytes.into_boxed_slice());
    // 从 default 出发:保留内嵌拉丁字体作主字体,只把 CJK 追加为末位回退。
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "system-cjk".to_owned(),
        Arc::new(egui::FontData::from_static(bytes)),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .push("system-cjk".to_owned());
    }
    ctx.set_fonts(fonts);
}

/// App 的 UI 侧状态(与渲染/连接解耦)。
/// F391:手机卡片的内容。`sid` 用于断开该会话手机时收起卡片。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneLinkCard {
    pub sid: mullion_store::SessionId,
    pub title: String,
    /// 提示文字(已自动复制到剪贴板的那段)。
    pub text: String,
}

#[derive(Default)]
pub struct UiState {
    pub session_manager_open: bool,
    pub about_open: bool,
    /// F84:设置弹窗开着没有。菜单项直接置位;`app.rs::sync_settings_dialog`
    /// 看着它建 / 清 `settings_draft`。
    pub settings_open: bool,
    /// F84:设置弹窗正在编辑的那份草稿。`None` = 弹窗关着(或这一帧还没建
    /// 出来)。**不直接改 `App::settings`**:字号拖动即预览,没有草稿就没法
    /// 在「取消」时回滚。
    pub settings_draft: Option<settings::SettingsDraft>,
    /// F2:「导入 ssh config…」被点了 → `app.rs` 事后开系统文件对话框。
    pub import_pick_request: bool,
    /// F2:导入预览弹窗的状态。`Some` = 弹窗开着(文件已解析)。
    ///
    /// **必须计进 `app.rs::modal_open`**:里面有勾选框和按钮,不算模态的话
    /// 键盘会同时被发去远端(T8)。
    pub import: Option<import_dialog::ImportState>,
    /// F2:预览里按了「导入」,值是**勾选后的那份行**。由 `app.rs` 落库。
    pub import_request: Option<Vec<import_dialog::ImportRow>>,
    /// F71:启动解锁框。`Some` = `secrets.enc` 由主密码加密、还没解开,
    /// 此刻**会话库尚未打开**。`None` = 不需要密码或已经解开。
    pub unlock: Option<unlock::UnlockDraft>,
    /// F148:恢复列表弹窗。`Some` = 弹窗开着。
    ///
    /// **必须计进 `app.rs::modal_open`**:里面有一颗一按就摆回整个标签栏的
    /// 按钮,而空格/回车是 egui 的按钮激活键(T8)。
    pub history: Option<history::HistoryDraft>,
    /// F148:菜单里点了「恢复上次的现场…」→ `app.rs` 事后读盘、建草稿。
    ///
    /// **不在这里直接建草稿**:建草稿要读 `layouts` 目录、还要查会话库把
    /// 已删会话的标签滤掉(D16),而 `ui/` 这一层零 IO。
    pub history_request: bool,
    /// F46-a:整机迁移包弹窗(导出设口令 / 导入输口令 / 导入完成)。
    /// `Some` = 弹窗开着。
    ///
    /// **必须计进 `app.rs::modal_open`**:里面有口令输入框,不算模态的话
    /// 敲进去的口令会同时被原样发给远端 shell(T8)。
    pub pack: Option<pack_dialog::PackDialog>,
    /// F46-a:菜单里点了「导入配置…」→ `app.rs` 事后开文件对话框、读包。
    ///
    /// **不在这里读文件**:要读一份几十 KB 的 TOML 再解 base64,而 `ui/`
    /// 这一层零 IO(同 `history_request`)。
    pub pack_pick_request: bool,
    /// F155:菜单/设置里点了「导出脱敏日志…」→ `app.rs` 事后读日志文件、
    /// 脱敏、另存。
    ///
    /// **不在这里直接导出**:要读整个日志文件再写一个新文件,而 `ui/` 这一层
    /// 零 IO(同 `history_request`)。
    pub export_log_request: bool,
    /// F273:菜单里点了「立刻备份到云」→ `app.rs` 事后起一次 spawn_blocking 上传。
    pub cloud_backup_request: bool,
    pub last_error: Option<String>,
    /// F273:最近一次云端备份的结论,状态栏那一格的数据源。
    /// `None` = 从没备份过 → 不占格。
    ///
    /// **住在 `UiState` 而不是 `App`**:状态栏是从 `ui_state` 和 `UiFrame`
    /// 两处取料画出来的,而 `ui/mod.rs:961` 那个调用点根本够不着 `App` 的字段。
    /// 放 `App` 的话这一格只能先传 `None` 占位、等下一个任务再回来接 ——
    /// 而「占位忘了接」正是本项目登记过的「量具存在≠接在那条路上」。
    /// 它跟 `last_error` 同性质:一次性的、不落盘的、纯给人看的结论。
    pub cloud_status: Option<chrome::CloudCell>,
    /// 用户是否关掉了当前这条错误卡片。**只该由 `set_error` 复位** ——
    /// 各处直接写 `last_error` 会绕过复位,导致关掉一次后再也看不到错误。
    pub error_dismissed: bool,
    /// F312:用户在**状态栏**上点「×」收掉了当前这条错误。与 `error_dismissed`
    /// 各管各的:编辑器卡片关了,状态栏的兜底展示还在;状态栏收了,重新打开
    /// 会话管理器时卡片照样能看见。同样**只该由 `set_error` 复位** —— 新错
    /// 必须重新露出来。
    pub status_error_dismissed: bool,
    /// 走查 13:错误卡片的「详情」是不是展开着。同 `error_dismissed`,
    /// **只该由 `set_error` 复位** —— 上一条错误展开着,不代表下一条也要
    /// 劈头甩一屏堆栈。
    pub error_expanded: bool,
    /// 中央区可用像素(egui 布局后写入,喂 `App::compute_geoms` → `shell::workspace::geom::layout_geometry`,
    /// 按像素切分布局树)。
    pub central_px: (u32, u32),
    /// 中央区左上角像素(egui 布局后写入)。终端自绘层必须**整体平移**到这里,
    /// 否则第 0 行画在窗口顶端、被顶部菜单栏盖住(用户看不到首行输出)。
    /// 鼠标坐标换算要用同一个原点,见 `App::cursor_in_grid`。
    pub central_origin_px: (f32, f32),
    /// F320:指针压在抽屉分隔线的命中条带上(或正在拖它)—— 光标要变成上下箭头。
    pub divider_hover: bool,
    /// F320:拖动中的预览线 `(x, w, y)`,物理像素。拖动期间布局树不动(PTY 不收
    /// `window_change`),只画这条线跟手;松手才真正改比例。
    pub divider_ghost: Option<(u32, u32, f32)>,
    pub request_disconnect: bool,
    pub request_quit: bool,

    // --- Task 6:会话管理弹窗。egui 闭包只有 `&mut UiState`,借不到 `&mut store`,
    // 所以下面这些字段只承载「意图」,由 app.rs 在 render_frame 返回、借用释放后
    // 统一施加(与既有 request_disconnect/request_quit 同构)。---
    /// 点了「删除」但还没二次确认;确认后转成 `delete_request`。
    pub pending_delete: Option<SessionId>,
    /// 双击行 / 点「连接」→ app 事后据此 `dial_routes_for` + `spawn_connect`。
    pub connect_request: Option<SessionId>,
    /// F44:本次连接一次性跳过自动化(右键菜单)。app.rs 消费后立即清零 ——
    /// 右键跳过一次之后,普通双击连接若还静默跳过,用户会以为自动化坏了。
    pub connect_skip_automation: bool,
    /// 二次确认后的删除意图 → app 事后据此调 `store.delete`。
    pub delete_request: Option<SessionId>,
    /// 右键「移动到分组」(走查 3)。`None` 的 `GroupId` = 移到「未分组」。
    ///
    /// 不复用 `save_request`:那条通道要一份完整的 draft(整个表单的所有字段),
    /// 右键菜单手上只有一个 id,为了改一个 `group_id` 去凭空造一份 draft,一旦
    /// 哪个字段填漏就是静默地把用户的配置改掉。
    pub move_to_group: Option<(SessionId, Option<GroupId>)>,
    /// F229:右键「克隆」的意图。同 `move_to_group` —— UI 只写意图,真正动
    /// store 在 `app.rs` 的统一施加点(egui 闭包里借不到 `&mut self.store`)。
    ///
    /// 深拷贝**必须**在 store 层做:这里造一份草稿再走 `save_request` 的话,
    /// `EditorBuffer` 里的凭据字段恒为空,新 id 没有 `existing` 可 merge,
    /// 静默产出一份没有密码的会话(见 `Vault::clone_session` 的文档)。
    pub clone_request: Option<SessionId>,
    /// F414:右键「合并到…」子菜单展开时的候选请求。子菜单体每帧都会跑,而候选要读
    /// known_hosts、他实例的现场与隧道状态文件(T3:不能每帧扫),所以 UI 只在缓存
    /// 对不上时写这个请求,`app.rs` 在帧后算好填进 `merge_cands`。
    pub merge_cands_wanted: Option<SessionId>,
    /// F414:子菜单体这一帧跑过。`app.rs` 帧后据此清缓存:没跑 = 菜单已收起。
    pub merge_menu_seen: bool,
    /// F414:`(被并入方, 候选)`。随菜单收起、会话管理器关闭清掉。
    pub merge_cands: Option<(SessionId, Vec<crate::merge_flow::Candidate>)>,
    /// F414:用户点了某个候选:`(被并入方, 保留方)`。app 据此生成确认页。
    pub merge_request: Option<(SessionId, SessionId)>,
    /// F414:合并确认页(`Some` = 开着)。
    pub merge_confirm: Option<merge_confirm::View>,
    pub merge_confirm_reply: Option<bool>,
    /// F121:左栏拖拽排序的结论。同 `move_to_group`:UI 只写意图,
    /// `app.rs` 才碰 store。
    pub reorder_request: Option<session_manager::reorder::ReorderIntent>,
    /// 编辑表单点「保存」→ app 事后据此调 `store.add`/`store.update`。
    pub save_request: Option<session_manager::SaveIntent>,
    /// 正在编辑的会话 id;`None` = 新建。
    pub editor_id: Option<SessionId>,
    /// 编辑表单的跨帧字段缓冲。`None` = 右栏未在编辑任何会话(画空态提示)。
    pub editor: Option<session_manager::EditorBuffer>,
    /// 编辑区当前内容的基线快照,用于脏检查(见 `session_manager::is_dirty`)。
    /// 与 `editor` 同时设置、同时清空。
    pub editor_baseline: Option<session_manager::EditorBuffer>,
    /// 待切换目标。表单脏时先弹确认,用户选「丢弃」才消费它。
    pub pending_switch: Option<session_manager::SwitchTarget>,
    /// 切换时表单是脏的 → 正在等用户确认。为真时右栏顶部压一条确认横幅。
    pub confirm_switch: bool,
    /// 用户在确认横幅上点了「丢弃并切换」。中转一层是因为
    /// `session_manager::editor::show` 正持着 `ui_state.editor` 的 `&mut`,
    /// 不能在那里直接调 `apply_switch`(它要重设 `ui_state.editor`);真正的
    /// 施加挪到 `session_manager::show` 里、`Window::show` 借用释放之后。
    pub discard_and_switch: bool,
    /// 左栏搜索框内容。
    pub search: String,
    /// 走查 21:刚点了「+ 新建」,下一帧把光标放进「名称」框。
    ///
    /// **一次性**:`fields::basic` 消费后立即复位。不复位的话每帧都抢焦点,
    /// 用户按 Tab 走到别的字段会被当场弹回来。
    pub focus_name_request: bool,
    /// 走查 15:哪些必填框已经被用户碰过 —— 只有碰过的才亮红字。
    /// 放这儿而不是 `EditorBuffer` 里的理由见 `validate::Touched`。
    /// 切换会话时随表单一起重置。
    pub touched: session_manager::validate::Touched,
    /// 右栏当前 Tab(0=基础 1=认证 2=网络)。
    pub editor_tab: usize,
    /// 点了「选择…」私钥文件 → app 事后另起线程开系统文件对话框(不能在
    /// egui 闭包里同步阻塞,那是在 winit 事件回调中间停掉整个事件循环)。
    pub pick_key_request: bool,
    /// 右栏「保存」被点了。`Some(true)` = 「保存并连接」。
    /// 中转一层是因为 `build_draft` 要读整个 `EditorBuffer`,而这里正持着
    /// 它的 `&mut`。
    pub save_click: Option<bool>,

    // --- F116 隧道模式。与上面的会话侧字段**各自独立**:两套 editor/baseline
    // 不能共用,否则切一次模式就把另一边未保存的改动静默丢了(守护测试
    // `switching_manager_mode_does_not_clobber_the_other_editors_dirty_state`)。---
    /// 会话管理器当前在「会话」还是「隧道」页。
    pub manager_mode: session_manager::ManagerMode,
    /// 正在编辑的隧道 id;`None` = 新建。
    pub tunnel_editor_id: Option<TunnelId>,
    /// 隧道表单的跨帧缓冲。`None` = 右栏未在编辑任何隧道(画空态提示)。
    pub tunnel_editor: Option<session_manager::TunnelEditorBuffer>,
    /// 隧道表单的基线快照,用于脏检查。与 `tunnel_editor` 同时设置、同时清空。
    pub tunnel_editor_baseline: Option<session_manager::TunnelEditorBuffer>,
    /// 隧道表单点「保存」→ app 事后据此调 `store.add_tunnel`/`update_tunnel`。
    pub tunnel_save_request: Option<session_manager::TunnelSaveIntent>,
    /// 二次确认后的删除意图 → app 事后据此调 `store.delete_tunnel`。
    pub tunnel_delete_request: Option<TunnelId>,
    /// F268:右键「克隆」→ app 事后调 `store.clone_tunnel`。深拷贝在 store 层,
    /// 理由同会话侧的 `clone_request`:UI 层「填一份草稿再保存」那条路会静默
    /// 漏掉字段。
    pub tunnel_clone_request: Option<TunnelId>,
    /// 点了删隧道但还没二次确认;确认后转成 `tunnel_delete_request`。
    pub pending_tunnel_delete: Option<TunnelId>,
    /// 隧道右栏「保存」被点了。中转一层的理由同 `save_click`。
    pub tunnel_save_click: bool,
    /// F111:点了某条隧道的「启动」→ app 事后组 `SshConfig`、bind 端口、
    /// 起监管任务。UI 闭包里做不了这些(要 store、要 runtime、要网络)。
    pub tunnel_start_request: Option<TunnelId>,
    /// F111:点了「停止」。
    pub tunnel_stop_request: Option<TunnelId>,

    // --- F74 凭据模式。与会话侧/隧道侧同样**各自独立**,理由同上。---
    /// 正在编辑的凭据 id;`None` = 新建。
    pub credential_editor_id: Option<mullion_store::CredentialId>,
    /// 凭据表单的跨帧缓冲。`None` = 右栏未在编辑任何凭据(画空态提示)。
    pub credential_editor: Option<session_manager::CredentialEditorBuffer>,
    /// 凭据表单的基线快照,用于脏检查。与 `credential_editor` 同时设置、同时清空。
    pub credential_editor_baseline: Option<session_manager::CredentialEditorBuffer>,
    /// 凭据表单点「保存」→ app 事后据此调 `store.add_credential`/`update_credential`。
    pub credential_save_request: Option<session_manager::CredentialSaveIntent>,
    /// F325-b:会话编辑器点了「创建凭据」→ app 事后据此把内联身份转成
    /// (去重的)共享凭据,并把会话编辑缓冲改为引用它。
    pub credential_from_session_request: Option<session_manager::CredentialFromSession>,
    /// 二次确认后的删除意图 → app 事后据此调 `store.delete_credential`。
    pub credential_delete_request: Option<mullion_store::CredentialId>,
    /// 点了删凭据但还没二次确认;确认后转成 `credential_delete_request`。
    pub pending_credential_delete: Option<mullion_store::CredentialId>,
    /// 凭据右栏「保存」被点了。中转一层的理由同 `save_click`。
    pub credential_save_click: bool,
    /// 凭据表单里点了「导入…」私钥 → app 事后另起线程开系统文件对话框。
    /// 与会话侧的 `pick_key_request` **分开**:回调要把正文写进哪个缓冲,
    /// 共用一位就分不出来了。
    pub pick_credential_key_request: bool,

    /// 主机密钥弹窗的回答(F3)。`Some(true)` = 接受;`Some(false)` = 取消连接。
    /// 同样只承载意图:record + save + 回送 oneshot 都在 app.rs 施加点做。
    pub host_key_reply: Option<bool>,

    /// 多行粘贴确认弹窗的回答(F18)。`Some(true)` = 粘贴;`Some(false)` = 取消。
    /// 同样只承载意图:取出 `pending_paste` 并发送在 app.rs 施加点做。
    pub paste_reply: Option<bool>,

    /// F401:等待危险确认的那条联动 sshd 隧道。`Some` = 确认框开着。
    pub host_sshd_consent: Option<mullion_store::TunnelId>,
    /// F401:确认框的回答。`Some(true)` = 确认启动;`Some(false)` = 取消。
    /// 只承载意图:落确认标记 + 重走启动在 app.rs 施加点做。
    pub host_sshd_consent_reply: Option<bool>,

    /// F402:开启 Windows 连接的危险确认框。`Some((generation, pane, subject))` = 开着;
    /// `generation`+`pane` 是点菜单的那块(确认后 App 据此回到 `begin_win_open`,不按
    /// 「当前活动标签」重新猜),`subject` 是展示串。
    pub win_link_confirm: Option<(u64, mullion_core::layout::PaneId, String)>,
    /// F402:确认框的回答。`Some(true)` = 确认开启;`Some(false)` = 取消。
    pub win_link_confirm_reply: Option<bool>,
    /// F390:手机通道的询问队列。队首就是弹窗显示的那条;`Pending` 里的 oneshot 发送端
    /// 随条目放在这里(`UserEvent` 本来就不派生 Clone/Debug,发送端直接随事件搬进来)。
    pub adb_ask: crate::adb_ask::AskQueue,
    /// F390:队首的请求文本是否展开全文。换队首时由 app.rs 复位。
    pub adb_ask_expanded: bool,
    /// F390:弹窗的回答。只承载意图,`queue.answer` 在 app.rs 施加点做。
    pub adb_ask_reply: Option<(crate::adb_ask::AskId, crate::adb_ask::Choice)>,
    /// F402:开启成功后的右下角卡片标题。`Some` = 卡片开着。**非模态**,不进 `Modal`。
    pub win_link_card: Option<String>,
    /// F391:手机连上后的右下角卡片。`Some` = 卡片开着。**非模态**,不进 `Modal`。
    pub phone_link_card: Option<PhoneLinkCard>,

    /// 「分屏 → 显示/隐藏 pane 标题条」被点了(F83)。app.rs 消费后复位,
    /// 翻转 `Workspace::title_bars` 并重算几何(会改行数 → 必发 window_change)。
    pub toggle_title_bars: bool,
    /// F37:菜单里点了「全部重连」。**一次性** —— `build_ui` 每帧 take 走转成
    /// `UiActions::reconnect_all`。中转一层的理由同 `request_disconnect`:
    /// egui 闭包里借不到 `&mut Tabs`。
    pub reconnect_all_request: bool,

    // --- Task 16:分组管理弹窗(F60)。与会话管理弹窗同构:只写意图,
    // app.rs 在借用释放后统一施加。---
    /// 分组管理弹窗是否展示。
    pub group_manager_open: bool,
    /// 「新建分组」输入框的跨帧缓冲。
    pub group_name_buf: String,
    /// 分组管理弹窗里点了新建/改名/删除 → app 事后据此调 `store` 对应方法。
    pub group_intent: Option<crate::ui::group_manager::GroupIntent>,

    // --- F225②:项目管理弹窗。同上,只写意图。---
    /// 项目管理弹窗是否展示。**必须同时登记进 `app.rs` 的 `Modal` 表**
    /// (里面有文本输入框,不登记的话敲的字会同时漏给远端 shell,T8)。
    pub project_manager_open: bool,
    /// F233:项目管理器左栏搜索框的跨帧缓冲。
    ///
    /// 这个字段原来是「新建项目」的名字输入框(`project_name_buf`)。F236 把
    /// 新建改成了一键「+ 添加项目」—— 名字由 `project::fresh_project_name`
    /// 现算,那个输入框整个让位给搜索。
    pub project_search: String,
    /// F257:项目管理器左栏当前在哪个 tab。**只有项目管理器有 tab**(设计 D3)。
    ///
    /// 搜索态下这个值仍然保留(不清零)—— 清空搜索要能回到你原来看的那一档。
    pub project_tab: crate::ui::project_list::Tab,
    /// F233:启动页项目列表的搜索词。
    ///
    /// 与上面那份**分开**:项目管理器是弹窗、启动页是整页,两个界面在会话
    /// 生命周期里都存在,共用一份的话在一边打字会静默改掉另一边的过滤结果。
    pub launcher_search: String,
    /// F258:项目管理器左栏这一次打开期间**冻结的灯**。`None` = 还没装填。
    ///
    /// 只冻结灯,不冻结整份顺序 —— `last_accessed_at` 只在"打开项目"时变,
    /// 而那个动作本身就会关掉这个列表。整份顺序快照要显式失效,漏一处的症状
    /// 是"顺序永远停在上次",静默;冻结灯的失效点只有"列表关掉"一处,且就写在
    /// 开关那一行的 `else` 里。
    pub pm_frozen_lamps:
        Option<std::collections::BTreeMap<mullion_store::ProjectId, crate::project::Lamp>>,
    /// F258:启动页这一次显示期间冻结的灯。同上。
    pub launcher_frozen_lamps:
        Option<std::collections::BTreeMap<mullion_store::ProjectId, crate::project::Lamp>>,
    /// F343:启动页项目列表里键盘高亮的是第几行(`None` = 没按过方向键)。
    /// 搜索词一变就清;行数变少时 `project_nav::scan` 会夹回去。
    pub launcher_sel: Option<usize>,
    /// F364:这一次进入启动页已经把焦点给过搜索框了。离开启动页时复位。
    pub launcher_focused_once: bool,
    /// F236:下一帧要把焦点打到右栏「名称」框上(刚新建完)。
    ///
    /// 用一位标志而不是在 app 侧直接 `request_focus`:那个 `Response` 只在
    /// 渲染闭包里存在,而新建是在闭包外施加的。
    pub project_focus_name: bool,
    /// 右栏正在编辑哪个项目。`None` = 还没选。
    pub project_selected: Option<mullion_store::ProjectId>,
    /// 右栏那份编辑草稿。**改动只活在这里**,点保存才变成意图 ——
    /// 直接改 store 里那份的话,用户按 Esc 关窗等于「没保存也生效了」。
    pub project_draft: Option<mullion_store::ProjectRecord>,
    /// F364:左栏 ↑↓/回车这一次被右栏的脏草稿挡住了 —— 右栏「有未保存的改动」
    /// 提示据此改醒目色。草稿变干净(保存/撤回)即复位。
    pub pm_nav_blocked: bool,
    /// 项目管理弹窗里点了新建/保存/删除 → app 事后据此调 `store`。
    pub project_intent: Option<crate::ui::project_manager::ProjectIntent>,

    // --- F223:打开项目。---
    /// 「打开这个项目」的请求。`PaneId` 为 `None` = 落在当前焦点 pane 上
    /// (项目管理器里点的);F225③ 从 pane 标题条发起时带上那块 pane 自己
    /// —— 点标题条的按钮**不等于**把焦点切过去。
    pub project_open_request: Option<(
        mullion_store::ProjectId,
        Option<mullion_core::layout::PaneId>,
    )>,
    /// F223:开之前要问的那一下。`None` = 没什么可丢的,直接开。
    /// 判据在 `crate::project::plan_open`,不在 UI 里。
    pub project_open_confirm: Option<crate::ui::project_manager::OpenAsk>,
    /// F223:**已经定下来**的一次打开(要么压根没什么可问,要么用户点了继续)。
    /// app.rs 消费后复位,直接拿里面的 `node` 去拨号 —— **不重新算一遍**:
    /// 确认框开着的那段时间里配置可能已经变了,重算等于用户确认的是 A、
    /// 实际连的是 B。
    pub project_open_go: Option<crate::ui::project_manager::OpenAsk>,
    /// F224:attach 前核对到「项目已在别处打开」,正等用户拍板。
    /// **只放画弹窗要用的那点数据** —— 计划和 sink 在 `App::project_takeover`
    /// 上,UI 层碰不到也不该碰。
    pub project_takeover: Option<crate::ui::project_manager::TakeoverAsk>,
    /// F224:用户的拍板。`Some(true)` = 踢下线继续,`Some(false)` = 取消。
    /// app.rs 消费后复位。
    pub project_takeover_go: Option<bool>,

    // --- P1-b:测试连接(F92)。与 save_click 同构 —— UI 只写意图,
    // 拨测在 app.rs 的施加点起 tokio 任务。---
    /// 「测试连接」被点了。app.rs 消费后复位,按当前表单起一次拨测。
    pub probe_click: bool,
    /// 拨测的四态,由 app.rs 在收到 `UserEvent::ProbeOk/ProbeErr` 时写。
    pub probe: crate::ui::session_manager::ProbeState,
    /// 请求取消在途拨测(切会话 / 关编辑器 / 关会话管理器)。app.rs 消费后
    /// 自增 `probe_epoch` 并 abort 任务。放意图标志而非直接持有世代号:
    /// 世代号和 JoinHandle 都在 App 上,UiState 够不着。
    pub probe_cancel: bool,
    /// 发起拨测那一刻的表单快照。结论(`Ok`/`Err`)只对这份表单有效 ——
    /// 一改字段就不再可信,清掉。
    ///
    /// **不能拿 `editor_baseline` 当这个基线**:那是「上次保存」的基线,
    /// 表达的是「相对保存是否脏」这个持久状态。新建会话时表单天然是脏的,
    /// 用它判定会让拨测结论在产生的下一帧就被清掉,成功卡片一帧都看不见 ——
    /// 而「新建会话、填完、先测一下再保存」正是「测试连接」的主场景。
    ///
    /// **持有的是整份表单的克隆,里面含 `password`/`passphrase`/
    /// `proxy_password` 三个明文字段**——凡是「编辑这条会话结束」的地方
    /// (切会话/新建、关闭会话管理器、点「取消」)都必须把它清成 `None`,
    /// 否则这份明文副本会一直留在进程堆内存里,直到用户对**另一份**表单
    /// 再点一次「测试连接」才被覆盖,驻留窗口可能横跨整个应用生命周期。
    pub probe_form: Option<session_manager::EditorBuffer>,

    // --- P1-b:~/.ssh 私钥候选(F93)。---
    /// 扫描 `~/.ssh` 得到的私钥候选路径。打开编辑器 / 切到认证 Tab 时刷一次,
    /// 之后缓存 —— `read_dir` 是同步 IO,不能每帧调(陷阱 T3)。
    pub key_candidates: Vec<std::path::PathBuf>,
    /// 候选是否已扫过。扫描动作在 `session_manager::editor::
    /// ensure_key_candidates_scanned`——渲染编辑器时调用,`false` 就扫一次
    /// 并把这里置 `true`;`close_session_manager` 关闭会话管理器时会把它
    /// 复位回 `false`,下次打开重新扫(用户可能刚 `ssh-keygen` 生成了新密钥)。
    pub key_candidates_ready: bool,
    /// 拖拽私钥文件时给用户的一次性提示(如「已忽略其余 2 个文件」)。
    pub key_drop_note: Option<String>,
    /// 走查 13:等着进场的 toast 文本。生产端(`app.rs` 施加意图那一段)拿不到
    /// `egui::Context`,也就拿不到帧时间,所以只放文本,时间戳由
    /// `toast::show` 盖。
    pub pending_toast: Option<(toast::Kind, String)>,
    /// 当前正在飘着的那条 toast。
    pub toast: Option<toast::Toast>,

    // --- F61:导入 .ico。---
    /// 图标页的「导入…」等着 app 去开文件对话框。与 `pick_key_request` 同一
    /// 模式:对话框是阻塞调用,只能在 egui 闭包之外另起线程开。
    pub pick_icon_request: bool,
    /// 上一次导入图标失败的原因(已是给用户看的文案)。
    ///
    /// **不放 `EditorBuffer`**:那个结构整体参与 `is_dirty` 比对,一条错误提示
    /// 会让「什么都没改成」的表单显示成脏的、切走时白弹一次确认 —— 触碰位
    /// (`touched`)当初也是为了这个搬到这里的。
    pub icon_error: Option<String>,
    /// F238:文件对话框选完 `.ico` 之后,那份正文该落到哪。
    ///
    /// **一个 flag 两个去处**:会话编辑器和项目管理器共用
    /// `pick_icon_request` 与系统文件框那条路(`picker_busy.icon`),各开
    /// 一条的话「同时开着两个窗」时两条路会互相盖掉 `picker_busy`。
    pub icon_target: IconTarget,

    // --- F50:文件侧栏(D1)。---
    /// 文件侧栏开着没有。**按会话记住**是 D1 的承诺,但记忆落在 `App` 那边
    /// (它才知道当前是哪条会话),这里只有「这一帧开没开」。
    pub files_sidebar_open: bool,
    /// 侧栏宽度(point)。可拖。`UiState` 走 `#[derive(Default)]`,这个字段的
    /// 「默认 360」因此没法写进结构体字面量 —— `0.0`(derive 给的初值)当
    /// 「还没拖过」的哨兵,真正的默认宽度由 `files_panel::sidebar` 在
    /// `0.0` 时代入,见那里的注释。
    pub files_sidebar_w: f32,
    /// F135:文件面板五列的宽度。**全局一份**——远端栏/本地栏/所有标签
    /// 共用一套(跟 `files_sidebar_w` 同款:用户拖一次就该处处生效)。
    ///
    /// **不落盘**(设计 D2):关窗口就回到默认宽度。`UiState` 走
    /// `#[derive(Default)]`,而 `ColWidths` 自己实现了 `Default`,所以
    /// 这里不需要 `files_sidebar_w` 那种 `0.0` 哨兵。
    pub files_cols: files_panel::ColWidths,
    /// F59:文件面板**上一帧**的外框矩形。`None` = 上一帧没画文件面板。
    ///
    /// 为什么是上一帧:拖出交接的判定发生在 `build_ui` 的前段(要在动作
    /// 路由之前算出 `files_drag_out`),而两个宿主(`SidePanel`/`CentralPanel`)
    /// 都在那之后才 show。拖拽持续几十帧,差一帧的矩形对判据没有影响。
    pub files_panel_rect: Option<egui::Rect>,
    /// D2:远端写操作的对话框状态。`None` = 没开。
    ///
    /// 挂在 `UiState` 而不是 `PanelFrame` 上:对话框是**全局模态**,同一时刻
    /// 只该有一个,而 `PanelFrame` 每个标签一份。放进 `PanelFrame` 的话,
    /// 切个标签就会冒出另一个删除确认框。
    pub files_dialog: Option<files_dialog::FilesDialog>,
    /// F366:下载覆盖失败的告警框。**独立一个槽,不占 `files_dialog`**:那条槽
    /// 「已有框开着就等」,批量下载时会与后续冲突框互相排队。
    pub overwrite_alert: Option<overwrite_alert::OverwriteAlert>,
    /// F367:pane 里的项目备忘浮层。`None` = 关着。
    pub memo_popup: Option<memo_popup::MemoDraft>,
    /// F369:状态栏隧道指示器点开的启停浮层。`None` = 关着。
    pub tunnel_popup: Option<tunnel_popup::TunnelPopup>,
    /// F55:传输队列面板是不是折叠着。
    ///
    /// **语义取反成「展开」**,为的是 `Default` 能给出想要的默认值:
    /// `#[derive(Default)]` 只会给 `false`,而默认状态应当是折叠(一行摘要)——
    /// 传输是后台事,不该一入队就把终端挤掉六行。
    pub transfer_expanded: bool,
    /// F308:指针此刻停在传输栏上吗(每帧由 `transfer_panel::show` 写回)。
    /// 和 `transfer_expanded` 一起决定自动收起的计时要不要暂停。
    pub transfer_hovered: bool,
    /// F53:「编辑中」面板是不是展开着。语义取反的理由同 `transfer_expanded`。
    pub edit_expanded: bool,
    /// F53/D3-12:用户点了关闭,但有编辑没传上去 —— 拦下来问一句。
    pub exit_pending: bool,

    // --- F122:标签属性弹窗(改名 + 配色,只作用于这个标签自己)。---
    /// 弹窗的编辑缓冲。`None` = 弹窗关着。双击标签 / 右键菜单请求打开时,
    /// app.rs 据这个标签**当前的有效值**(覆盖优先,否则会话名/会话色)建一份。
    pub tab_props: Option<tab_props::TabPropsDraft>,
    /// 弹窗里按了「保存」,值先落到这里 —— `UiActions::tab_props` 是
    /// `render_frame` 每帧重建的局部量,借用释放前就没了;真正写回
    /// `self.tabs` 要等 `self.active`/`self.ui` 的借用释放之后(同
    /// `save_request` 的中转理由,但这里**不碰 store**)。
    pub tab_props_save: Option<tab_props::TabPropsAction>,

    /// 换节点弹窗(点了 pane 标题条的换节点按钮)。`None` = 关着。
    /// 里面有搜索框 —— 必须同步登记进 `app.rs::modal_open`(T8)。
    pub rehost: Option<rehost::RehostDraft>,
    /// 弹窗里选定了节点,等着 `app.rs` 去拨号。中转一道的理由同
    /// `tab_props_save`:`UiActions` 是渲染闭包里的局部量,而发起连接要
    /// `&mut self`(runtime / proxy),得等闭包对 `self.ui` 的借用释放。
    pub rehost_request: Option<(mullion_core::layout::PaneId, mullion_store::SessionId)>,

    /// F225③:切项目弹窗(点了 pane 标题条的项目按钮)。`None` = 关着。
    /// 里面有搜索框 —— 必须同步登记进 `app.rs::modal_open`(T8)。
    pub project_pick: Option<project_pick::ProjectPickDraft>,
}

/// F258:第一次画的时候把当前的灯拷一份冻住,之后每帧都用这一份排序。
///
/// 「装填」而不是「打开时赋值」:装填点与使用点在同一行代码上,不可能漏 ——
/// 而"打开时赋值"要在每一个能打开这个列表的入口上各写一次。
pub fn freeze_lamps<'a>(
    slot: &'a mut Option<
        std::collections::BTreeMap<mullion_store::ProjectId, crate::project::Lamp>,
    >,
    live: &std::collections::BTreeMap<mullion_store::ProjectId, crate::project::Lamp>,
) -> &'a std::collections::BTreeMap<mullion_store::ProjectId, crate::project::Lamp> {
    slot.get_or_insert_with(|| live.clone())
}

/// [`UiState::icon_target`] 的取值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IconTarget {
    /// 会话编辑器的「外观」页(F61)。
    #[default]
    Session,
    /// 项目管理器右栏的「外观」分节(F238)。
    Project,
}

impl UiState {
    /// 报告一条错误。**所有**错误写入都必须走这里,不要直接赋值 `last_error`。
    /// 报一条「刚才那一下生效了」的短提示(走查 13)。三秒自散,不占位置。
    /// **失败一律走 `set_error`**:那是要用户处理的,不能飘一下就没了。
    /// F213:档位是**必填参数**,不给默认值。给了默认(比如省略即 `Ok`)的话,
    /// 新加的调用点会静默按成功色画一圈绿边 —— 「列举式门控在加档时必然漏」
    /// 在本仓库已经踩过三次,这里把闸门交给编译器:少一个参数就编不过。
    pub fn set_toast(&mut self, kind: toast::Kind, msg: impl Into<String>) {
        self.pending_toast = Some((kind, msg.into()));
    }

    pub fn set_error(&mut self, msg: String) {
        self.last_error = Some(msg);
        self.error_dismissed = false;
        self.status_error_dismissed = false;
        self.error_expanded = false;
    }

    /// F228:发起一次拨测。**所有**发起点都必须走这里,不要直接赋值
    /// `probe_click` —— 这里顺带把粘性的 `last_error` 卡片收起来。
    ///
    /// 为什么在**点击**时收而不是在结果回来时收:两张卡片互斥且 `last_error`
    /// 优先(见 `editor.rs` 的 `error_shown`),不收的话连"正在测试连接…"都
    /// 不画,用户看到的是一个点了毫无反应的按钮 —— 20 秒后才突然出结果。
    ///
    /// 内容**不清**:那条错误多半是刚才保存失败,还需要用户处理,清掉等于
    /// 把一条待办悄悄吞了。这里只把它折起来给结果让位。
    pub fn begin_probe(&mut self, form: session_manager::EditorBuffer) {
        self.probe_click = true;
        self.probe_form = Some(form);
        self.error_dismissed = true;
    }

    /// 关闭会话管理器。**所有**关闭点都必须走这里,不要直接赋值
    /// `session_manager_open = false`:关闭时要顺带清空只属于它的、可能残留
    /// 的临时状态(目前是 `pending_delete`)——否则下次打开时,待确认删除的
    /// 确认框会带着上次的意图凭空重新出现(复核 F90 Task 10 发现的 bug)。
    ///
    /// F92:在途拨测也必须一并取消 —— 否则窗口关了,20 秒后回来的
    /// ProbeOk 还会把结果卡片写回一个已经不属于任何表单的状态上。
    pub fn close_session_manager(&mut self) {
        self.session_manager_open = false;
        self.pending_delete = None;
        // F414:候选缓存跟着菜单走,窗口关了就不留。
        self.merge_cands = None;
        self.merge_cands_wanted = None;
        self.merge_menu_seen = false;
        self.probe = crate::ui::session_manager::ProbeState::Idle;
        // `probe_form` 揣着三个明文凭据字段的表单副本(见字段文档注释),
        // 窗口一关,编辑这件事就结束了,不该让它继续留在内存里。
        self.probe_form = None;
        // F325-b:「创建凭据」请求里同样揣着整份表单(含明文),同一理由。
        self.credential_from_session_request = None;
        self.probe_cancel = true;
        self.key_candidates_ready = false;
        // F93:上一次打开时留下的拖拽提示(如「已取第一个文件,忽略其余
        // 2 个」)不能跟着漂到下次打开、甚至下一条完全不同的会话上——
        // 用户会以为刚才对当前表单做了什么。
        self.key_drop_note = None;
    }
}

/// 一帧 UI 的全部输入。聚成结构体是为了让新增 UI 元素(F82 工具栏、F83 标题条)
/// 不再推高参数个数 —— B1 时这里已经 9 参并挂着 `too_many_arguments` 豁免。
///
/// 全部字段要么是引用要么是 `Copy` 类型(`&[T]` 恒 `Copy`,与 `T` 是否 `Copy`
/// 无关;`Preset`/`HostKeyView`/`PasteView` 都显式 `derive(Copy)`),故整体
/// `derive(Copy)`——`render_frame` 里 `egui_ctx.run` 的闭包要按值收它,而
/// `egui::Context::run` 的实现是个 loop(见 `render_frame` 内注释),按值
/// 移动一次性数据进 `FnMut` 编译不过,`Copy` 是唯一干净的解法。
#[derive(Clone, Copy)]
pub struct UiFrame<'a> {
    pub sessions: &'a [SessionRecord],
    /// 分组列表(F60)。列表分组折叠 + 编辑器分组下拉都读这个。store 不可用时传 `&[]`。
    pub groups: &'a [GroupRecord],
    /// 共享凭据表(F74)。列表副标题、跳板/隧道下拉里那个 `user@host` 的
    /// `user` 要从这里查 —— 引用凭据的会话自己身上没有用户名。
    /// store 不可用时传 `&[]`。
    pub credentials: &'a [mullion_store::CredentialRecord],
    /// F221 项目表。store 不可用时传 `&[]`。
    pub projects: &'a [mullion_store::ProjectRecord],
    /// F224:每个项目此刻的运行灯。**由调用方算好**(它要遍历全部标签的
    /// pane 加上别的实例的在场文件,两样 UI 层都够不着)。查不到的项目按
    /// [`crate::project::Lamp::Unknown`] 显示 —— 不是「灭」,见那个枚举。
    pub project_lamps:
        &'a std::collections::BTreeMap<mullion_store::ProjectId, crate::project::Lamp>,
    /// F297:正由用户点击发起、还没有结果的拨号(会话 / 项目)。启动页在这些
    /// 行上转圈并忽略重复点击。每帧从票据台账现算,不落任何持久状态。
    pub dialing_sessions: &'a [mullion_store::SessionId],
    pub dialing_projects: &'a [mullion_store::ProjectId],
    /// F288:启动页第三列要列的现场记录。**由 `app.rs` 读盘算好传进来**
    /// (`ui/` 这一层零 IO),非 launcher 态传 `&[]`。
    ///
    /// 与恢复弹窗的 `ui_state.history` 是两份东西:那个是「弹窗开着、正在
    /// 选哪一条」的草稿,这个是「启动页上常驻的那一列」。合成一份的话,
    /// 关掉弹窗就等于把第三列一起清空了。
    pub history: &'a [history::HistoryRow],
    /// F225①:中央区画不画项目列表 —— 一个标签都没有(launcher 态)时为真。
    /// 与 [`Self::restored`] 和文件面板**互斥**:那两个各自也是 `CentralPanel`,
    /// 而 launcher 态压根不存在标签,谈不上占位标签或文件标签。
    pub launcher: bool,
    /// F364:这一帧有模态开着(`App::modal_open`)。启动页据此不抢搜索框焦点。
    pub modal_open: bool,
    /// F222:`known_hosts` 指纹表。**只在项目管理器开着时才是 `Some`** ——
    /// 它在 `App` 里是 `Arc<Mutex<_>>`,SSH 线程握手时也要拿;每帧无条件锁
    /// 会让一次握手白等一帧。`None` 时项目节点一律标「待核」,不会误判同机。
    pub known_hosts: Option<&'a mullion_store::known_hosts::KnownHostsFile>,
    /// 隧道列表(F110)。会话管理器「隧道」页的左栏读它;删会话的确认框也读它
    /// 来列受影响的隧道。store 不可用时传 `&[]`。
    pub tunnels: &'a [mullion_store::TunnelRecord],
    /// F111/F114:**已启动**的隧道各自的运行态。没启动的不在这里 ——
    /// 「不在表里」就是「没跑」,不额外造一个 `NotStarted` 变体。
    pub tunnel_states: &'a [(TunnelId, mullion_ssh::tunnel::TunnelState)],
    /// 运行中的远程转发里,本机目标此刻连不上的那些及原因。隧道仍算在跑,
    /// 只有那一行的文字和颜色要变(见 `tunnels::TargetFaults`)。
    pub tunnel_faults: &'a [(TunnelId, String)],
    /// F338:**别的实例**里正在跑的隧道(只读,来自 `tunnel-state/` 目录)。
    pub tunnel_others: &'a [mullion_store::OtherTunnel],
    /// F368:自动拉起后被静默停掉的条数(状态栏标红并说出条数)。
    pub tunnel_auto_failed: usize,
    pub store_available: bool,
    pub connected: bool,
    /// 状态栏左栏的屏数。必须来自 `Workspace::pane_count()`。
    pub panes: usize,
    /// 当前生效的布局预设(工具栏画选中态)。`None` = 不对应任何预设。
    pub preset: Option<crate::shell::workspace::Preset>,
    /// F242:状态栏「当前选中的路径」那一格。`None` = 不占格(没选区、
    /// 多行选区、或者选区里不是一条路径)。
    pub selection_path: Option<&'a crate::files::reveal::StatusPath>,
    /// F250:当前**聚焦分屏**报的所在目录(OSC 7,`PaneState::cwd`)。
    /// `None` = 没报过 / 这种标签压根没有分屏(SFTP 节点标签)。
    ///
    /// 文件面板右键菜单的「复制相对路径」拿它当基准 —— 用户嘴里的
    /// 「相对路径」指的就是「相对我此刻在 shell 里待的地方」。
    ///
    /// 每帧现算的派生值,**不落任何持久状态**:存一份下来就是影子状态,
    /// pane 换目录之后那一份不会自己变。
    pub pane_cwd: Option<&'a [u8]>,
    /// F301:活动标签 sftp 的登录目录。远端栏书签 `~` 靠它解析。每帧现取,
    /// 不存 —— 理由同 `pane_cwd`。
    pub remote_home: Option<&'a [u8]>,
    /// 每个 pane 的标题条(F83)。空 = 标题条关闭或 launcher 态。
    pub titles: &'a [pane_title::TitleView<'a>],
    pub host_key: Option<host_key::HostKeyView<'a>>,
    pub paste: Option<paste::PasteView<'a>>,
    /// 当前被编辑会话的三个凭据槽位「有没有值」。**只有 bool,无明文**。
    pub secret_presence: session_manager::SecretPresence,
    /// F74:当前选中**凭据**的密文存在情况。与 `secret_presence` 各自独立
    /// (两档各画各的密文框)。
    pub credential_presence: session_manager::SecretPresence,
    /// F40~F44:自动化状态一句话。`None` = 这条连接没跑过自动化。
    /// 生命周期由 `App` 管:一直显示到下一次 `spawn_connect`(那时清空)。
    pub automation: Option<&'a str>,
    /// F402:状态栏 Windows 连接计数格。`None` = 没有连接。`UiFrame` 是 `Copy`,
    /// 装不下 `String`,由 App 在构造处落本地绑定再借出。
    pub win_link_cell: Option<&'a str>,
    /// F61/F62:已解析的会话外观。**必须是缓存**——`inherit::resolve` 不得进
    /// 渲染热路径(陷阱 T3),见 `badge::AppearanceCache` 的文档注释。
    pub appearance: &'a badge::AppearanceCache,
    /// F36:标签栏这一帧要画的标签。空 = launcher 态(栏还是画,只有 `+`)。
    pub tabs: &'a [chrome::TabView<'a>],
    /// F6/设计 D23(代码复核挖出的可达性缺口):键盘焦点这一帧是不是落在
    /// 文件面板上(`App::effective_focus() == Focus::FilesPanel`)。**不放
    /// `shell::input_route::Focus` 本身**——`ui/` 这一层只需要一个 bool 就够
    /// 表达"画不画焦点边框",没必要多绑一个枚举类型的依赖。传给
    /// `files_panel::sidebar`/`content`,由它们再跟各自的 `active_column`
    /// 相与决定具体画在哪一栏。
    pub files_focused: bool,
    /// F262:侧栏是**从哪块分屏调出来的**。`None` = 标签宿主(SFTP 节点标签
    /// 压根没有分屏)、或这一帧算不出唯一归属。
    ///
    /// 只是一个 id,「第几块 / 什么色」由 `files_panel::owner_tag` 在这一帧的
    /// [`Self::titles`] 里现查 —— 把序号和颜色一起存下来就是影子状态,用户
    /// 关掉一块 pane 之后序号会全体前移,而存下来那份不会自己变。
    pub files_owner_pane: Option<mullion_core::layout::PaneId>,
    /// F37:活动标签是**恢复出来的占位标签**时,它这一帧要画的东西。
    /// `None` = 活动标签是真连着的(或 launcher 态)。与 `files_content`
    /// 互斥 —— 占位标签既没有终端也没有 sftp channel。
    pub restored: Option<restored::RestoredView<'a>>,
    /// F37:这一帧一共有几个占位标签(不只活动那个)。菜单里「全部重连」
    /// 是否可点看它。
    pub restored_count: usize,
    /// F84/F21:设置弹窗这一帧要用的、它自己算不出来的东西。`None` = 弹窗
    /// 关着。
    ///
    /// **是缓存不是现算**(同 `appearance` 那条):枚举系统字体要走 fontdb 的
    /// 全部 face,量等宽要 shape 两个字形 —— 每帧来一遍就是陷阱 T3。由
    /// `App::sync_settings_dialog` 在弹窗打开那一刻和每次换字体之后各算一次。
    pub settings: Option<settings::SettingsEnv<'a>>,
}

/// 用户这一帧在 UI 上做的、需要 app 事后施加的布局动作。
/// 与 `UiState` 里那些"意图字段"同构:egui 闭包借不到 `&mut Workspace`。
///
/// **没有 derive `PartialEq`**:`app.rs::render_frame` 里判断"这一趟 egui pass 是否
/// 产出了真实动作"(discard 趟兜底,见该处注释)是手写的 `xxx.is_some() || yyy.is_some()`,
/// 逐字段枚举的。新增字段时**必须**同步那处判断,否则新动作会在 discard 趟被静默丢弃。
#[derive(Default)]
pub struct UiActions {
    /// D2:用户在对话框里**确认**了的远端写操作。到这一步没有回头路,
    /// `app.rs` 收到就直接发请求。
    ///
    /// 加字段时记得同步 `app.rs::has_real_action` —— 漏了的话这个动作会在
    /// egui 的 discard 趟被静默吃掉,而且默认没有任何测试会变红。
    pub files_op: Option<files_dialog::FileOp>,
    /// F55:底部传输队列面板上按下的东西(取消 / 全部取消 / 清除已完成)。
    pub transfer: Option<transfer_panel::TransferUiAction>,
    /// F53:底部「编辑中」面板上按下的东西(结束编辑 / 重开处置框)。
    ///
    /// 加字段时记得同步 `app.rs::has_real_action`。
    pub edit: Option<edit_panel::EditUiAction>,
    /// F53:内置编辑器窗口上按下的东西(保存 / 关闭)。
    pub editor: Option<editor_window::EditorAction>,
    /// F53/D3-12:退出确认框上的选择。
    ///
    /// 加字段时记得同步 `app.rs::has_real_action` —— 这一条尤其:被静默吃掉
    /// 的话「仍然退出」按下去毫无反应,用户只能去杀进程。
    pub exit: Option<edit_panel::ExitChoice>,
    /// 点了工具栏上的某个布局预设。
    pub preset: Option<crate::shell::workspace::Preset>,
    /// 点了某个 pane 标题条上的 ×。
    pub close_pane: Option<mullion_core::layout::PaneId>,
    /// 点了 pane 标题条上的「换节点」。只是**请求**——选哪个节点由 App
    /// 弹出的会话列表决定。
    pub rehost_pane: Option<mullion_core::layout::PaneId>,
    /// F225③:点了 pane 标题条上的「项目」。同上,只是请求。
    pub pick_project_pane: Option<mullion_core::layout::PaneId>,
    /// F298:点了 pane 标题条状态段里的国家那格 —— 请求立刻重取出口国家。
    pub refresh_node_pane: Option<mullion_core::layout::PaneId>,
    /// F402:点了 pane 标题条右键菜单里的 Windows 连接项。只是**请求**。
    pub win_menu_pane: Option<(mullion_core::layout::PaneId, pane_title::WinMenuPick)>,
    /// F391/F403:点了 pane 标题条上的手机图标。只是**请求**。
    pub phone_pane: Option<(mullion_core::layout::PaneId, pane_title::PhonePick)>,
    /// F402:成功卡片上点了「复制文字」。只是请求,剪贴板在 app.rs 写(同 `copy_last_error`)。
    pub win_link_card_copy: bool,
    /// F391:手机卡片上点了「复制」。只是请求,剪贴板在 app.rs 写。
    pub phone_link_card_copy: bool,
    /// F324:把 `.0` 那块 pane 拖到 `.1` 那块上松手 —— 请求两块换位。
    pub swap_panes: Option<(mullion_core::layout::PaneId, mullion_core::layout::PaneId)>,
    /// F36:点了标签栏(切换 / 关闭 / `+`)。
    pub tab: Option<chrome::TabAction>,
    /// F100:标注模式导出的 Markdown,等着送剪贴板。
    ///
    /// 走 `UiActions` 而不是让 `annotate` 自己写剪贴板:剪贴板是 IO,而
    /// `ui/` 下这一层是纯 egui 绘制,IO 一律由 `app.rs` 统一发起(同 F18 的
    /// 复制路径)。
    pub annotate_export: Option<String>,
    /// F50:文件面板这一帧的动作(远端栏 / 本地栏各至多一个)。两者都在
    /// `app.rs` 里落地:本地栏走同步读盘(`apply_local_file_action`),远端栏
    /// 走异步 sftp(`apply_remote_file_action`),都按侧栏属主标签的世代号
    /// 路由,不是投给「当前活动标签」(S1)。
    ///
    /// 加字段时记得同步 `app.rs::has_real_action` —— 漏了的话新动作会在
    /// egui 的 discard 趟被静默吃掉,而且默认没有任何测试会变红。
    pub files_remote: Option<files_panel::FileAction>,
    pub files_local: Option<files_panel::FileAction>,
    /// F199:这一帧用户在文件面板里按下了鼠标 —— 键盘焦点该跟到面板上。
    ///
    /// 活动栏(远端/本地)由面板自己就地改在 `PanelFrame::active_column` 上;
    /// 这条只带「焦点归属」这一件 `app.rs` 才管得了的事。
    ///
    /// 在这之前 `App::focus` 只有 F6 改得动:用户点开侧栏、点了个文件、按
    /// F5,那个 F5 一路发给了远端的 Claude Code(v0.1.84 用户实报)。
    ///
    /// 加字段时记得同步 `app.rs::has_real_action` —— 漏了的话这次切焦点会在
    /// egui 的 discard 趟被静默吃掉,表现为「有时候点了没用」。
    pub files_focus_click: bool,
    /// F52:这一帧从资源管理器**松手**扔进窗口的绝对路径。空 = 没扔。
    ///
    /// 不是 `Option<..>` 而是 `Vec`:一次拖放天然是一批,空 `Vec` 就是
    /// 「没有动作」,不需要再套一层 `Option`。同样受上面那条约束 ——
    /// `app.rs::has_real_action` 里有对应的一条。
    pub files_drop_in: Vec<std::path::PathBuf>,
    /// F59:这一帧要把「远端栏起的那一拖」交给操作系统(设计 N1)。
    ///
    /// 只是一个信号,拖哪几条由 `app.rs` 从属主标签的远端栏选中集现算 ——
    /// UI 侧算好再带过来的话,`UiActions` 就得认识 `DragOutItem`,而那是
    /// 平台层的类型。同样受上面那条约束:`app.rs::has_real_action` 里有
    /// 对应的一条。
    pub files_drag_out: bool,
    /// F37:占位标签上按了「重连」,值是**画那一帧时那个标签的身份**。
    ///
    /// 加字段时记得同步 `app.rs::has_real_action` —— 漏了的话按钮按下去
    /// 毫无反应,而恢复出来的标签除了重连没有第二条出路。
    pub reconnect_tab: Option<crate::shell::tabs::TabId>,
    /// F37:菜单里按了「全部重连」。逐个占位标签走同一条 `reconnect_tab`
    /// 的处置路径,不分叉。同样受上面那条约束。
    pub reconnect_all: bool,
    /// F84:设置弹窗这一帧的结论(预览 / 确定 / 取消)。`None` = 没动过。
    ///
    /// 加字段时记得同步 `app.rs::has_real_action` —— 漏了的话拖字号滑块会
    /// 在 egui 的 discard 趟被静默吃掉,现象是「拖了半天没反应,松手才跳一下」。
    pub settings: Option<settings::SettingsOut>,
    /// F71:解锁框这一帧的结论(提交 / 退出)。`None` = 还在打字。
    ///
    /// 加字段时记得同步 `app.rs::has_real_action` —— 漏了的话按「解锁」
    /// 毫无反应,而解锁框是整个程序此刻唯一能操作的东西。
    pub unlock: Option<unlock::UnlockOut>,
    /// E2/E3:标签属性弹窗这一帧的结论(保存 / 取消)。`None` = 还在编辑。
    ///
    /// 加字段时记得同步 `app.rs::has_real_action` —— 漏了的话按「保存」
    /// 会在 egui 的 discard 趟被静默吃掉。
    pub tab_props: Option<tab_props::TabPropsAction>,
    /// 换节点弹窗这一帧的结论(选定 / 取消)。`None` = 还在挑。
    ///
    /// 加字段时记得同步 `app.rs::has_real_action` —— 漏了的话选中的那一下
    /// 会在 egui 的 discard 趟被静默吃掉,现象是「点了节点毫无反应」。
    pub rehost: Option<rehost::RehostAction>,
    /// F225③:切项目弹窗这一帧的结论(选定 / 取消)。`None` = 还在挑。
    ///
    /// 同 `rehost`:加字段时记得同步 `app.rs::has_real_action`。
    pub project_pick: Option<project_pick::PickAction>,
    /// F148:恢复列表这一帧的结论(恢复某条 / 不恢复)。`None` = 没动过。
    ///
    /// 加字段时记得同步 `app.rs::has_real_action` —— 漏了的话「恢复」按下去
    /// 毫无反应,而这个弹窗是启动后唯一能操作的东西。
    pub history: Option<history::HistoryOut>,
    /// F46-a:迁移包弹窗这一帧的结论。`None` = 还在打字。
    ///
    /// 加字段时记得同步 `app.rs::has_real_action` —— 漏了的话按「导入并替换」
    /// 会在 egui 的 discard 趟被静默吃掉。
    pub pack: Option<pack_dialog::PackOut>,
    /// F281:状态栏错误格上按了「复制」。Ctrl+C 被键盘分流判给了终端(T8),
    /// egui 收不到复制键,这颗按钮是用户唯一的带走通道 —— 剪贴板是 IO,
    /// `ui/` 这层只画不摸,由 `app.rs` 摸(同 `annotate_export` 的分层理由)。
    /// 错误格里的文字为了不把按钮挤出屏幕会按剩余宽度截断,但这个字段传
    /// 的 intent 与显示截断无关:`app.rs` 消费时读的是完整的
    /// `self.ui.last_error`,拿去写剪贴板的是全文,不是截断后的显示串。
    ///
    /// 加字段时记得同步 `app.rs::has_real_action` —— 漏了的话按钮按下去
    /// 毫无反应。
    pub copy_last_error: bool,
    /// F366:覆盖失败告警框上按的东西(重试 / 关闭)。施加要按 job 取回
    /// app 侧另存的传输输入,所以只能在 `app.rs` 做。同步 `has_real_action`。
    pub overwrite_alert: Option<overwrite_alert::AlertOut>,
    /// F367:备忘浮层的出口(加 / 删 / 存备注 / 关)。落盘在 `app.rs`。
    /// 同步 `has_real_action`。
    pub memo_popup: Option<memo_popup::MemoOut>,
    /// F369:隧道浮层的出口(启动 / 停止 / 编辑 / 管理 / 关)。起隧道要 store 与
    /// tokio runtime,施加在 `app.rs`。同步 `has_real_action`。
    pub tunnel_popup: Option<tunnel_popup::TunnelOut>,
}

/// 指针此刻还在**文件面板**里没有(F59 / 设计 N1 的判据,2026-08-20 修正)。
///
/// 原来比的是视口矩形(「还在窗口里没有」)。那个判据在**窗口最大化**时
/// 永远成立 —— 指针无处可去,拖出到资源管理器从 v0.1.37 起没触发过一次。
/// 改成比文件面板自己的矩形:离开面板就说明用户想把文件放到别处去。
///
/// **不能用「egui 有没有收到 `PointerGone`」来判**:拖拽期间 Windows 会把
/// 鼠标捕获给窗口,`WM_MOUSELEAVE` 根本不发,winit 也就没有 `CursorLeft`
/// 可转 —— 指针早飞出去了,egui 这边还以为在原地,F59 永远不触发。
/// 拿坐标跟矩形比才靠得住:捕获期间 `WM_MOUSEMOVE` 照常来,坐标会落在
/// 矩形之外(甚至是负数)。
///
/// `rect` 为 `None`(面板刚开、还没画过一帧)时返回 `true` —— 保守当作
/// 「在面板内」,宁可晚一帧交接,也不要在面板第一帧就把手势甩给 OS。
/// 指针位置取不到时返回 `false`:指针都不知道在哪了,当然不在面板里,
/// 这是旧「出了窗口」行为的超集。
/// F239:「关于」弹窗的标题。`app.rs::dismiss_areas` 要用**同一个**常量算
/// egui area id(`egui::Window::new(t)` 的 area id 恒为 `Id::new(t)`)——
/// 各写一份字面串的话,标题以后一漂移,那个弹窗就永久点不外关掉,而且
/// 编译和测试都不会报错。
pub(crate) const ABOUT_WINDOW_TITLE: &str = "关于";

fn pointer_inside_panel(ctx: &egui::Context, rect: Option<egui::Rect>) -> bool {
    let Some(rect) = rect else { return true };
    ctx.input(|i| i.pointer.latest_pos())
        .is_some_and(|p| rect.contains(p))
}

/// F225③/F367:某块 pane 的矩形(逻辑点)。切项目弹窗与备忘浮层都钉在发起它
/// 的那块 pane 里 —— 飘在窗口正中的框看不出是哪一块。
fn pane_rect_of(
    ctx: &egui::Context,
    titles: &[pane_title::TitleView<'_>],
    pane: mullion_core::layout::PaneId,
) -> Option<egui::Rect> {
    let ppp = ctx.pixels_per_point();
    titles.iter().find(|v| v.geom.id == pane).map(|v| {
        let p = v.geom.px;
        egui::Rect::from_min_size(
            egui::pos2(p.x as f32 / ppp, p.y as f32 / ppp),
            egui::vec2(p.w as f32 / ppp, p.h as f32 / ppp),
        )
    })
}

/// 每帧构建 UI:菜单栏(顶,布局按钮 F82 画在同一行居中)、状态栏(底)、
/// 各 pane 标题条(F83)、弹窗,之后把中央区剩余尺寸写回 `central_px`。
/// 返回本帧的布局动作。
///
/// 参数多是因为它是整个 UI 的唯一入口:每个参数都是一块互斥的、必须由调用方
/// 算好的帧状态,打包成结构体只是把「谁该填什么」从类型系统挪进文档。
#[allow(clippy::too_many_arguments)]
pub fn build_ui(
    ctx: &egui::Context,
    t: &crate::theme::Theme,
    ui_state: &mut UiState,
    frame: UiFrame<'_>,
    // F50:文件侧栏这一帧的两栏状态。`None` = 面板关着 / launcher 态。**不是**
    // `UiFrame` 的字段 —— `UiFrame` 必须保持 `Copy`(见其文档注释),
    // `&mut PanelFrame` 做不到,所以单独作为一个参数。
    files: Option<&mut files_panel::PanelFrame>,
    // D1:SFTP 节点标签的两栏状态(标签宿主,占满内容区)。与上面的 `files`
    // (侧栏宿主)互斥——调用方(`render_frame`)按活动标签是哪种来源只传其中
    // 一个,两个同时 `Some` 不是一个有意义的状态,这里不做互斥校验(调用方
    // 唯一,校验没有实际保护面)。
    files_content: Option<&mut files_panel::PanelFrame>,
    // 代码复核挖出的真 bug 的修法:`files`/`files_content` 挂的是哪个标签,
    // 决定 `ScrollArea` 持久化 id 该掺哪个世代号(见 `files_panel::
    // scroll_id_salt` 的文档——只用 `id`「远端」/「本地」拼 salt 时,两个
    // 标签的同一栏会撞出同一个 egui `Id`,标签 A 滚过的偏移量被标签 B
    // 继承)。`files`/`files_content` 互斥,只需要一份而不是各配一份:
    // 调用方(`App` present 分支)的 `files_owner_generation` 本来就是同一个
    // 值。两个 Option 都是 `None` 时这个参数不会被用到,但仍是必填的
    // `u64` 而不是 `Option<u64>`——靠类型系统强制每个调用点都得算好它,
    // 不是靠测试兜底。
    files_generation: u64,
    // F55:传输队列。只读 —— 面板只把用户按的东西回报成 `UiActions::transfer`,
    // 队列本身由 `app.rs` 改(改动要和取消旗标一起做,分两处必然错位)。
    queue: &crate::files::queue::Queue,
    // F53:在编辑的那些文件。同 `queue`,只读。
    edits: &crate::edit::sessions::EditSessions,
    // F53:内置编辑器窗口。**可写** —— 用户敲进去的字就落在这里面,
    // 跟 `files_dialog` 同一个模式(状态在 UI 侧,提交动作回 `app.rs`)。
    editor: &mut Option<editor_window::EditorState>,
) -> UiActions {
    let mut actions = UiActions::default();
    // F52:从资源管理器拖进来的文件。`hovered_files` = 还悬着(要预告落点),
    // `dropped_files` = 松手了(要真传)。两者都只在**文件面板开着**时才算数:
    // 纯终端标签接不下一批文件,收下它只会变成一次悄无声息的上传。
    let files_open = files.is_some() || files_content.is_some();
    let (hovering, dropped) = ctx.input(|i| {
        (
            i.raw.hovered_files.len(),
            i.raw
                .dropped_files
                .iter()
                // 没有 `path` 的是浏览器/剪贴板那种只给字节的来源,拼不出
                // 本地源路径,收进来就是一条必然失败的 job。
                .filter_map(|f| f.path.clone())
                .collect::<Vec<std::path::PathBuf>>(),
        )
    });
    let hovering = if files_open { hovering } else { 0 };
    if files_open {
        actions.files_drop_in = dropped;
    }
    // F59:远端栏起的那一拖,指针一旦**离开文件面板**就交给操作系统
    // (设计 N1,2026-08-20 修正)。原判据是「出了窗口」——用户窗口最大化时
    // 永远不成立,这个功能从 v0.1.37 起没触发过一次。面板内不交 —— 那一半
    // 手势是 F58(拖到本地栏 = 下载),`DoDragDrop` 一接管鼠标捕获,F58 的
    // 远端→本地方向当场失效。
    let dragging_from =
        egui::DragAndDrop::payload::<crate::files::drag::DragFrom>(ctx).map(|p| p.0);
    if files_open
        && crate::dragout::should_hand_off(
            dragging_from,
            pointer_inside_panel(ctx, ui_state.files_panel_rect),
            crate::dragout::is_running(),
        )
    {
        // D12:全流程日志。拖到别人进程里没反应时这是唯一的诊断手段,
        // 而「判据成不成立」正是 v0.1.37 那个 bug 藏身的地方。
        log::debug!(
            target: crate::dragout::LOG,
            "交给 OS:指针 {:?} 已离开文件面板 {:?}",
            ctx.input(|i| i.pointer.latest_pos()),
            ui_state.files_panel_rect
        );
        // 交出去之后**必须**把 egui 的载荷清掉:`DoDragDrop` 会接管鼠标,
        // egui 再也收不到松手事件,载荷就永远挂着 —— 指针下次晃出窗口
        // 又起一条拖出,而用户根本没按着鼠标。
        egui::DragAndDrop::clear_payload(ctx);
        actions.files_drag_out = true;
    }
    // 主机密钥确认最先画:它是安全关口,任何时候都该盖在最上层(F3)。
    if let Some(view) = &frame.host_key {
        host_key::show(ctx, view, &mut ui_state.host_key_reply);
    }
    // 粘贴确认排在主机密钥之后:安全关口优先级最高,粘贴其次。
    if let Some(view) = &frame.paste {
        paste::show(ctx, view, &mut ui_state.paste_reply);
    }
    // 布局按钮组画在菜单栏那一行里(F82),所以点中的预设由 top_menu 返回。
    actions.preset = chrome::top_menu(
        ctx,
        t,
        ui_state,
        frame.connected,
        frame.preset,
        frame.restored_count,
    );
    // F37:菜单里那条「全部重连」。take 而不是读 —— 留着的话下一帧会再触发
    // 一次,用户点一下拉起两轮拨号。
    actions.reconnect_all = std::mem::take(&mut ui_state.reconnect_all_request);
    // S3:标签栏排在菜单栏之后、状态栏之前 show —— `TopBottomPanel` 按 show 的
    // 先后从窗口边缘往里堆,顺序就是视觉上的上下顺序。
    actions.tab = chrome::tab_bar(ctx, t, frame.tabs);
    // F50/T4:侧栏排在菜单栏、标签栏之后 show —— `SidePanel` 与
    // `TopBottomPanel` 按 show 的先后从窗口边缘往里堆,排在这两条之后,侧栏
    // 才不会顶到菜单栏上面去。
    //
    // **状态栏是排在侧栏之后 show 的**,所以侧栏拿到的可用高度还包含状态栏
    // 那一行:视觉上侧栏一直铺到窗口底部,状态栏止于侧栏左缘。两次裁切互相
    // 正交,`central_px` 的宽高不受这个先后影响 —— 纯视觉取舍,要改成「状态栏
    // 贯穿到底」就把 `status_bar` 挪到这之前 show。
    //
    // 这是 T4 链路里唯一经过 egui 的一步:
    // `SidePanel::show` 参与 egui 的 Panel 空间分配,本函数末尾
    // `ctx.available_rect()` 取到的中央区因此变窄 —— 换成 `egui::Area` 就
    // 不参与分配,链路会在这里断掉(见 `files_panel::sidebar` 的文档注释)。
    if let Some(files) = files {
        let (r, l) = files_panel::sidebar(
            ctx,
            t,
            ui_state,
            files_generation,
            frame.files_focused,
            files,
            hovering,
            &mut actions.files_focus_click,
            frame.pane_cwd,
            frame.remote_home,
            // F262:归属分屏**每帧从 `titles` 现查**(见 `owner_tag`)——
            // 查不到就不写,不存一份会过期的映射。
            files_panel::owner_tag(frame.titles, frame.files_owner_pane).as_ref(),
        );
        actions.files_remote = r;
        actions.files_local = l;
    }
    // F115:分母是**配置了多少条**,不是启动了多少条 —— 见
    // `tunnels::indicator`。这里现算而不是再往 `UiFrame` 加一个字段:
    // 输入就在手边、纯函数、隧道条数是个位数,不构成陷阱 T3 那类每帧重算。
    // F369:分子补上别的窗口在跑的;F368:带上自动拉起没起来的条数。
    let tunnel_indicator = {
        let states = crate::tunnels::indicator_states(frame.tunnel_states);
        crate::tunnels::indicator(
            &states,
            frame.tunnels.len(),
            crate::tunnels::elsewhere_running(
                frame.tunnels,
                frame.tunnel_states,
                frame.tunnel_others,
            ),
            frame.tunnel_auto_failed,
        )
    };
    let mut tunnel_click = None;
    chrome::status_bar(
        ctx,
        t,
        frame.panes,
        frame.connected,
        ui_state.last_error.as_deref(),
        frame.automation,
        tunnel_indicator.as_ref(),
        // F62:状态栏取**当前聚焦 pane**所属会话的色。多 pane 时状态栏该显示
        // 谁的色没有确定答案,所以这个落点默认不勾;勾了就按聚焦那个走 ——
        // 焦点是用户当下正在操作的那个 pane,这是唯一有意义的选择。
        frame
            .titles
            .iter()
            .find(|v| v.focused)
            .and_then(|v| v.appearance)
            .and_then(|a| badge::should_paint(a, mullion_store::ColorTarget::StatusBar)),
        frame.selection_path,
        // F273:云端备份结论,住在 `UiState`(见 `cloud_status` 字段文档)。
        ui_state.cloud_status.as_ref(),
        frame.win_link_cell,
        &mut actions.copy_last_error,
        &mut ui_state.status_error_dismissed,
        &mut tunnel_click,
    );
    // F369:点指示器只**打开**,不做切换 —— 状态栏是面板,按下那一刻 F239 已按
    // 「点外面」把开着的浮层关了,松手这里再开,做切换反而闪一下又开回来。
    if let Some(r) = tunnel_click {
        ui_state.tunnel_popup = Some(tunnel_popup::TunnelPopup::new(r));
    }
    // 关于弹窗(§2:名称/版本/定位/仓库)。
    if ui_state.about_open {
        let mut open = ui_state.about_open;
        egui::Window::new(ABOUT_WINDOW_TITLE)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.heading("Mullion");
                ui.label(format!("版本 {}", env!("CARGO_PKG_VERSION")));
                ui.label("原生 GPU 加速 SSH 客户端");
                ui.hyperlink_to("GitHub", "https://github.com/kilobitcy/Mullion");
            });
        ui_state.about_open = open;
    }
    // F84:设置弹窗。`frame.settings` 与 `settings_draft` 必须同时就位 ——
    // 前者是 `app.rs` 算好的环境,后者是草稿;缺一说明弹窗刚被点开、
    // `sync_settings_dialog` 还没跑到,这一帧先不画。
    if let (Some(env), Some(draft)) = (frame.settings, ui_state.settings_draft.as_mut()) {
        let out = settings::show(ctx, t, draft, env);
        if out != settings::SettingsOut::None {
            actions.settings = Some(out);
        }
    }
    // F71:解锁框。画在设置弹窗**之后**,因为它必须盖在所有东西上面 ——
    // 它开着的时候会话库还没打开,背后任何一个弹窗都在展示空数据。
    if let Some(draft) = ui_state.unlock.as_mut() {
        let out = unlock::show(ctx, t, draft);
        if out != unlock::UnlockOut::None {
            actions.unlock = Some(out);
        }
    }
    // F148:恢复列表。画在解锁框**之后** —— 解锁框开着时会话库还没打开,
    // 这个列表里「哪条会话还在」根本答不上来(它由 `app.rs` 在库打开之后
    // 才建草稿,所以此刻它必然是 `None`,这里只是把顺序写明白)。
    // 排在会话管理器**之前**:启动那一刻它是用户看到的第一样东西。
    actions.history = history::show(ctx, t, &mut ui_state.history);
    if ui_state.session_manager_open {
        session_manager::show(
            ctx,
            t,
            ui_state,
            frame.sessions,
            frame.groups,
            frame.credentials,
            frame.tunnels,
            frame.tunnel_states,
            frame.tunnel_faults,
            frame.tunnel_others,
            frame.store_available,
            frame.secret_presence,
            frame.credential_presence,
            frame.appearance,
        );
    }
    if ui_state.group_manager_open {
        group_manager::show(ctx, ui_state, frame.groups);
    }
    // F225②:项目管理器。与分组管理器并列(同为「配置库里的持久实体」)。
    if ui_state.project_manager_open {
        project_manager::show(
            ctx,
            t,
            ui_state,
            frame.projects,
            frame.project_lamps,
            frame.sessions,
            frame.appearance,
            frame.known_hosts,
        );
    } else {
        // F258:关掉了就把冻结的灯扔掉 —— 下次打开按新灯重排。
        // **写在这个 `else` 里**而不是各个关闭入口:关闭入口有好几个
        // (× / Esc / 打开项目顺手关掉),逐个去清必漏一个,而漏了的症状是
        // 「顺序永远停在上次打开那一刻」,静默。
        ui_state.pm_frozen_lamps = None;
    }
    // F223:打开项目前的确认框。排在项目管理器**之后** —— 它是从那里发起的
    // 模态,该盖在上面。
    if let Some(ask) = ui_state.project_open_confirm.clone() {
        let name = frame
            .projects
            .iter()
            .find(|p| p.id == ask.project)
            .map_or("(已删除)", |p| p.name.as_str());
        match project_manager::show_open_confirm(ctx, t, &ask, name) {
            Some(true) => {
                ui_state.project_open_confirm = None;
                ui_state.project_open_go = Some(ask);
            }
            Some(false) => ui_state.project_open_confirm = None,
            None => {}
        }
    }
    // F224:踢人确认框。排在打开确认框**之后** —— 它是那条流程后半段才
    // 出现的(拨号连上、PTY 就绪、核对回来),该盖在上面。
    if let Some(ask) = ui_state.project_takeover.clone() {
        if let Some(confirmed) = project_manager::show_takeover_confirm(ctx, t, &ask) {
            ui_state.project_takeover = None;
            ui_state.project_takeover_go = Some(confirmed);
        }
    }
    // F2:ssh config 导入预览。排在会话管理器之后 —— 它是从菜单发起的模态,
    // 该盖在会话管理器上面(用户可能是开着管理器时想起来要导入的)。
    import_dialog::show(ctx, t, ui_state);
    // D2:远端写操作确认框。排在会话管理器/分组管理器之后 —— 它是从文件
    // 面板发起的模态,该盖在别的窗口上;排在 toast 之前 —— 操作反馈永远
    // 在最上面(走查 13)。
    actions.files_op = files_dialog::show(ctx, t, &mut ui_state.files_dialog);
    // F366:覆盖失败告警。同为一次性小模态,跟着文件写操作确认框走。
    actions.overwrite_alert = overwrite_alert::show(ctx, t, &ui_state.overwrite_alert);
    // E2/E3:标签属性弹窗。排在文件写操作确认框之后 —— 同为「从别处发起的
    // 一次性小模态」,不需要跟文件面板抢前后顺序,跟着它的位置走就够了。
    actions.tab_props = tab_props::show(ctx, t, &mut ui_state.tab_props);
    // 换节点弹窗。同为「从别处(pane 标题条)发起的一次性小模态」,跟着标签
    // 属性弹窗的位置走。**位置例外**:它要钉在发起它的那块 pane 里,所以先
    // 从本帧的 `titles`(与渲染/命中/window_change 同源的那份几何)里把该
    // pane 的矩形捞出来,像素除 `pixels_per_point` 换成 egui 的逻辑点。
    let rehost_rect = ui_state.rehost.as_ref().and_then(|d| {
        let ppp = ctx.pixels_per_point();
        frame.titles.iter().find(|v| v.geom.id == d.pane).map(|v| {
            let p = v.geom.px;
            egui::Rect::from_min_size(
                egui::pos2(p.x as f32 / ppp, p.y as f32 / ppp),
                egui::vec2(p.w as f32 / ppp, p.h as f32 / ppp),
            )
        })
    });
    actions.rehost = rehost::show(
        ctx,
        t,
        &mut ui_state.rehost,
        frame.sessions,
        frame.groups,
        frame.appearance,
        rehost_rect,
    );
    // F225③:切项目弹窗。与换节点弹窗同形态、同定位方式(钉在发起它的那块
    // pane 里),但**是两个弹窗**:两件事的用户心智不同,见 `project_pick`
    // 的模块文档。
    let pick_rect = ui_state
        .project_pick
        .as_ref()
        .and_then(|d| pane_rect_of(ctx, frame.titles, d.pane));
    actions.project_pick = project_pick::show(
        ctx,
        t,
        &mut ui_state.project_pick,
        frame.projects,
        frame.project_lamps,
        frame.sessions,
        frame.appearance,
        pick_rect,
    );
    // F367:项目备忘浮层。同切项目弹窗的定位方式(钉在焦点 pane 里),画在它
    // 之后 —— 两者不会同开(都是模态,热键在模态开着时整组让位)。
    let memo_rect = ui_state
        .memo_popup
        .as_ref()
        .and_then(|d| pane_rect_of(ctx, frame.titles, d.pane));
    actions.memo_popup = memo_popup::show(ctx, t, &mut ui_state.memo_popup, memo_rect);
    // F369:隧道启停浮层。贴着状态栏指示器往上弹;与备忘浮层同为 pane 之上的
    // 浮层,画在它之后(不会同开:都是模态)。
    actions.tunnel_popup = tunnel_popup::show(
        ctx,
        t,
        &ui_state.tunnel_popup,
        tunnel_popup::View {
            tunnels: frame.tunnels,
            states: frame.tunnel_states,
            faults: frame.tunnel_faults,
            others: frame.tunnel_others,
            sessions: frame.sessions,
        },
    );
    // F401:联动 sshd 的危险确认。画在隧道浮层之后 —— 启动请求可能就是从
    // 浮层发出的,确认框得盖在它上面。
    if let Some(id) = ui_state.host_sshd_consent {
        let subject = host_sshd_consent::subject(id, frame.tunnels, frame.sessions);
        host_sshd_consent::show(ctx, &subject, &mut ui_state.host_sshd_consent_reply);
    }
    // F402:开启 Windows 连接的危险确认。同为模态,画在 F401 之后。
    if let Some((_, _, subject)) = ui_state.win_link_confirm.clone() {
        win_link_confirm::show(ctx, &subject, &mut ui_state.win_link_confirm_reply);
    }
    // F414:「合并到…」子菜单这一帧没展开(体没跑)= 菜单已收起,候选缓存作废。
    // 在**构建界面**这一处判,而不是 app 的施加点:后者每次重绘都跑,包括没重建
    // 界面的那些,会把还开着的菜单的缓存误清掉,变成每次重绘都重算。
    if !ui_state.merge_menu_seen {
        ui_state.merge_cands = None;
    }
    ui_state.merge_menu_seen = false;
    // F414:合并确认。模态,画在会话管理器之后(它是从那里发起的)。
    if let Some(v) = ui_state.merge_confirm.as_ref() {
        merge_confirm::show(
            ctx,
            t,
            &v.title,
            &v.summary,
            &mut ui_state.merge_confirm_reply,
        );
    }
    // F390:手机通道询问。模态,画在 F402 之后(最晚画 = 盖在最上面)。
    if let Some(p) = ui_state.adb_ask.front() {
        let (id, node, what, summary) = (p.id, p.node.clone(), p.rule.what, p.summary.clone());
        let v = adb_ask::View {
            id,
            armed_in: ui_state.adb_ask.armed_in(std::time::Instant::now()),
            node: &node,
            what,
            summary: &summary,
            more: ui_state.adb_ask.more(),
        };
        adb_ask::show(
            ctx,
            &v,
            &mut ui_state.adb_ask_expanded,
            &mut ui_state.adb_ask_reply,
        );
    }
    // F402/F391:成功卡片(非模态,右下角)。dismiss 就地清;复制只举手。
    {
        let win_title = ui_state.win_link_card.clone();
        let phone = ui_state.phone_link_card.clone();
        let mut cards = Vec::new();
        if let Some(t) = win_title.as_deref() {
            cards.push(link_card::Card {
                title: t,
                body: crate::win_link::claude_md_snippet(),
                hint: Some("已在跑的 shell 若找不到 win,重开即可"),
            });
        }
        if let Some(p) = phone.as_ref() {
            cards.push(link_card::Card {
                title: &p.title,
                body: &p.text,
                hint: None,
            });
        }
        let outs = link_card::show(ctx, &cards);
        let mut outs = outs.into_iter();
        if win_title.is_some() {
            let out = outs.next().unwrap_or_default();
            actions.win_link_card_copy |= out.copy;
            if out.dismiss {
                ui_state.win_link_card = None;
            }
        }
        if phone.is_some() {
            let out = outs.next().unwrap_or_default();
            actions.phone_link_card_copy |= out.copy;
            if out.dismiss {
                ui_state.phone_link_card = None;
            }
        }
    }
    // F53:内置编辑器。排在确认框之后 —— 确认框是模态,该盖在编辑器上面。
    actions.editor = editor_window::show(ctx, t, editor);
    // F46-a:迁移包弹窗。排在编辑器之后 —— 它是从菜单发起的模态,该盖在
    // 别的窗口上面;排在退出确认**之前** —— 那个一旦开着别的都不重要了。
    if let Some(d) = ui_state.pack.as_mut() {
        let out = pack_dialog::show(ctx, t, d);
        if out != pack_dialog::PackOut::None {
            actions.pack = Some(out);
        }
    }
    // F53/D3-12:退出确认。排在最后一个模态 —— 它一旦开着,别的都不重要了。
    if ui_state.exit_pending {
        actions.exit = edit_panel::show_exit_confirm(ctx, t, edits);
    }
    // 走查 13:操作反馈飘在所有弹窗之上 —— 保存成功的那条 toast 要在会话
    // 管理器还开着的时候就能看见,不然用户根本不知道刚才那一下有没有生效。
    toast::show(ctx, t, &mut ui_state.pending_toast, &mut ui_state.toast);
    // F55:传输队列面板。**排在状态栏之后 show** —— `TopBottomPanel` 按 show
    // 的先后从窗口边缘往里堆,于是它落在状态栏**上方**(设计要的位置);
    // 又排在下面的 `CentralPanel` 之前,不然它拿不到空间分配。
    actions.transfer = transfer_panel::show(
        ctx,
        t,
        queue,
        &mut ui_state.transfer_expanded,
        &mut ui_state.transfer_hovered,
    );
    // F53:「编辑中」列表。排在传输面板之后 show,于是落在它**上方**
    // (`TopBottomPanel` 从窗口边缘往里堆)——编辑是用户正在做的事,
    // 比后台传输更该靠近视线。
    actions.edit = edit_panel::show(ctx, t, edits, &mut ui_state.edit_expanded);
    // D1:标签宿主的文件面板——`CentralPanel`,egui 的 Panel 空间分配规则
    // 决定了它必须是本帧**最后一个** panel 类部件(见 `files_panel::content`
    // 文档),所以放在这里:菜单栏/标签栏/状态栏/各弹窗都已经 show 完。
    // F37:占位标签的中央区。与上面的 `files_content` 互斥(占位标签没有
    // sftp channel),同样必须排在所有别的 panel 之后 —— `CentralPanel`
    // 铺满剩余空间。
    if let Some(v) = frame.restored {
        actions.reconnect_tab = restored::show(ctx, t, v);
    }
    // F225①/F288:launcher 态的三列(项目 / 会话 / 历史现场)。同样是
    // `CentralPanel`,与上面两支互斥 ——「一个标签都没有」和「当前标签是
    // 占位/文件标签」不可能同时成立。
    if frame.launcher {
        launcher::show(
            ctx,
            t,
            ui_state,
            &launcher::Lists {
                projects: frame.projects,
                lamps: frame.project_lamps,
                sessions: frame.sessions,
                groups: frame.groups,
                credentials: frame.credentials,
                history: frame.history,
                appearance: frame.appearance,
                dialing_sessions: frame.dialing_sessions,
                dialing_projects: frame.dialing_projects,
                focus_blocked: frame.modal_open || ui_state.unlock.is_some(),
            },
            &mut actions,
        );
    } else {
        // F258:同上。离开启动页(第一个标签立起来)就扔掉。
        ui_state.launcher_frozen_lamps = None;
        ui_state.launcher_sel = None;
        ui_state.launcher_focused_once = false;
    }
    if let Some(files) = files_content {
        let (r, l) = files_panel::content(
            ctx,
            t,
            files_generation,
            frame.files_focused,
            files,
            hovering,
            &mut ui_state.files_cols,
            &mut ui_state.files_panel_rect,
            &mut actions.files_focus_click,
            frame.pane_cwd,
            frame.remote_home,
        );
        actions.files_remote = r;
        actions.files_local = l;
    }
    // 中央区剩余像素:available_rect 是 point,× pixels_per_point 换像素。
    // 必须在菜单栏和状态栏两个 TopBottomPanel 都 show 完之后取,拿到的才是
    // 扣掉这两栏的中央区。原点与尺寸一起记:尺寸决定几行几列,
    // 原点决定这几行画在哪儿——只记尺寸就是 B0 那次遮挡 bug 的成因。
    let ppp = ctx.pixels_per_point();
    let rect = ctx.available_rect();
    ui_state.central_px = (
        (rect.width() * ppp).max(0.0) as u32,
        (rect.height() * ppp).max(0.0) as u32,
    );
    ui_state.central_origin_px = ((rect.min.x * ppp).max(0.0), (rect.min.y * ppp).max(0.0));

    // 标题条最后画:它用绝对坐标,而坐标依赖上面几个 Panel 定完的中央区。
    // Area 不参与 Panel 的空间分配,所以放在 available_rect 之后不影响换算。
    // ③④:分界线 + 焦点描边。**在标题条之前画** —— 标题条是 `Area`
    // (`Order::Middle`),分界线是 `Order::Background` 的 layer_painter,
    // 层序由 Order 决定而不是调用顺序,但把「底衬」放前面读起来才顺。
    pane_edges::paint(ctx, t, frame.titles);
    if let Some((x, w, y)) = ui_state.divider_ghost {
        pane_edges::paint_ghost(ctx, t, x, w, y);
    }
    if ui_state.divider_hover {
        ctx.set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    let title_action = pane_title::show(ctx, t, frame.titles);
    actions.close_pane = title_action.close;
    actions.rehost_pane = title_action.rehost;
    actions.pick_project_pane = title_action.pick_project;
    actions.refresh_node_pane = title_action.refresh_node;
    actions.win_menu_pane = title_action.win_menu;
    actions.phone_pane = title_action.phone;
    actions.swap_panes = title_action.swap;

    // F100 标注模式:**必须是最后一步**。它要读的是本帧所有 `annotate::mark()`
    // 登记完之后的候选表,而且铺的那层「吃指针」Area 得盖在包括 toast 在内的
    // 所有东西上面。
    annotate::overlay(ctx, t, &annotate_env(ctx, ui_state, &frame));
    actions.annotate_export = annotate::take_export(ctx);
    actions
}

/// 攒出 F100 导出时写在开头那行的全局上下文。
///
/// **只放「Claude 从代码里看不出来的运行时事实」**:窗口多大、缩放多少、当下
/// 在看哪个界面、开了几个 pane。逐 widget 的样式值一律不进(共识第 3 条)——
/// 那些读代码更准,写进来只会让人以为它是权威。
fn annotate_env(ctx: &egui::Context, ui_state: &UiState, frame: &UiFrame<'_>) -> annotate::Env {
    let screen = if ui_state.session_manager_open {
        match ui_state.editor_id {
            // Tab 名跟 `session_manager::editor` 那边的顺序同源,别在这儿重新起名。
            Some(_) => format!(
                "会话管理器(编辑器「{}」页)",
                session_manager::tab_title(ui_state.editor_tab)
            ),
            None => "会话管理器(未选中会话)".to_string(),
        }
    } else if ui_state.group_manager_open {
        "分组管理器".to_string()
    } else if ui_state.project_manager_open {
        "项目管理器".to_string()
    } else {
        "主界面(终端)".to_string()
    };
    let mut extra = vec![format!("{} 个 pane", frame.panes.max(1))];
    if frame.connected {
        extra.push("已连接".into());
    }
    annotate::Env {
        size: ctx.screen_rect().size(),
        ppp: ctx.pixels_per_point(),
        theme: "mullion-dark".into(),
        screen,
        extra,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::workspace::{title_bar_px, PaneStatus, PxRect};
    use mullion_core::layout::PaneId;

    /// F312:状态栏上收掉一条报错后,**下一条**必须重新露出来;且状态栏的
    /// 收起与编辑器卡片的关闭各管各的,互不带动。
    ///
    /// 自证会变红:删掉 `set_error` 里的 `self.status_error_dismissed = false;`。
    #[test]
    fn set_error_brings_a_dismissed_status_bar_error_back() {
        let mut st = UiState::default();
        st.set_error("第一个错误".into());
        st.status_error_dismissed = true; // 用户在状态栏点了 ×
        assert!(!st.error_dismissed, "状态栏收起不该带着把编辑器卡片也关了");

        st.set_error("第二个错误".into());
        assert!(
            !st.status_error_dismissed,
            "新错误必须重新出现在状态栏上,否则收过一次就再也看不到任何错误"
        );
    }

    /// 用户关掉错误卡片后,**下一个**错误必须重新弹出来。
    /// 自证会变红:删掉 `set_error` 里的 `self.error_dismissed = false;`
    /// 这一行(这正是漏写时会发生的事),断言 2 立刻红。
    #[test]
    fn set_error_reopens_the_card_after_the_user_dismissed_the_previous_one() {
        let mut st = UiState::default();
        st.set_error("第一个错误".into());
        assert!(!st.error_dismissed);

        st.error_dismissed = true; // 用户点了 ×

        st.set_error("第二个错误".into());
        assert!(
            !st.error_dismissed,
            "新错误必须重新展开卡片,否则用户再也看不到任何错误"
        );
        assert_eq!(st.last_error.as_deref(), Some("第二个错误"));
    }

    /// F273:状态栏那一格必须**真的接在** `ui_state.cloud_status` 上。
    ///
    /// `CloudCell` 画得再对,只要生产调用点传的是字面 `None`,用户就永远
    /// 看不见备份结论 —— 而编译、测试、clippy 全干净。本项目已登记同一形状
    /// (「量具存在≠接在那条路上」)。
    ///
    /// 扎在 `ui/mod.rs` 上而不是 `chrome.rs`:调用点在那边。
    ///
    /// 自证会变红:把那个实参改回 `None`。
    #[test]
    fn the_status_bar_is_actually_fed_the_cloud_cell() {
        let src = include_str!("mod.rs");
        let prod = src
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("测试模块分界变了,这条测试的锚点失效了");
        assert!(prod.len() < src.len(), "没能切掉测试模块 —— 下面那条会恒真");
        assert!(
            prod.contains("ui_state.cloud_status.as_ref()"),
            "状态栏没接上云备份结论 —— 那一格会永远空着"
        );
    }

    /// F258 的自证:`freeze_lamps` 装填一次之后,后续帧传入不同的 `live`
    /// 表**不许**改动已经装填的那份 —— 这是「冻结」这件事本身唯一的直接
    /// 判据。三处调用点(项目管理器 / 启动页 / 切换项目弹窗)现有的测试
    /// 全是单帧,或者多帧但灯从没变过,一条都没有钉住「灯变了、顺序不该跟
    /// 着变」这件事 —— 漏了这条,`freeze_lamps` 退化成透传实时表,冻结名存
    /// 实亡,而且没有任何测试会因此变红。
    ///
    /// 自证会变红:把 `freeze_lamps` 每次都重新写入 `*slot`
    /// (`*slot = Some(live.clone())`)而不是只在 `None` 时装填一次
    /// (字面上「改成直接返回 `live`」这个版本连编译都过不了 —— `live` 的
    /// 生命周期与 `slot` 无关,类型系统本身就先一步挡住了那个更直白的变异)。
    #[test]
    fn freeze_lamps_keeps_the_first_snapshot_even_after_live_changes() {
        let mut slot = None;
        let mut first = std::collections::BTreeMap::new();
        first.insert(mullion_store::ProjectId(1), crate::project::Lamp::Dark);
        {
            let frozen = freeze_lamps(&mut slot, &first);
            assert_eq!(
                frozen.get(&mullion_store::ProjectId(1)),
                Some(&crate::project::Lamp::Dark)
            );
        }

        let mut second = std::collections::BTreeMap::new();
        second.insert(mullion_store::ProjectId(1), crate::project::Lamp::Lit);
        let frozen = freeze_lamps(&mut slot, &second);
        assert_eq!(
            frozen.get(&mullion_store::ProjectId(1)),
            Some(&crate::project::Lamp::Dark),
            "第二次传入变了的 live 表,冻结的那份不该跟着变"
        );
    }

    /// 复核坑:关闭会话管理器时若只清 `session_manager_open`、不清
    /// `pending_delete`,下次打开(或搜索词恢复匹配)时,上次待确认删除的
    /// 确认框会带着旧意图凭空重新出现,用户可能在不知情下点到「删除」。
    /// `close_session_manager` 是**所有**关闭点(窗口 X / 连接成功后自动关闭)
    /// 唯一允许调的入口,必须把这类残留状态一并清空。
    ///
    /// 自证会变红:把 `close_session_manager` 里 `self.pending_delete = None;`
    /// 这一行删掉,断言立刻报 `pending_delete` 仍是 `Some(SessionId(1))`。
    #[test]
    fn close_session_manager_clears_pending_delete_so_it_cannot_resurface() {
        let mut st = UiState {
            session_manager_open: true,
            pending_delete: Some(SessionId(1)),
            ..Default::default()
        };
        st.close_session_manager();
        assert!(!st.session_manager_open);
        assert_eq!(
            st.pending_delete, None,
            "关闭会话管理器必须清空待确认删除,否则下次打开会凭空复现确认框"
        );
    }

    /// 复核 Important 1:`probe_form` 是发起拨测那一刻整份表单的克隆,里面
    /// 揣着 `password`/`passphrase`/`proxy_password` 三个明文字段(见字段
    /// 文档注释)。原先只在点「测试连接」时被覆盖写入,从来没有任何地方
    /// 清空过——用户点一次后,这份明文副本会一直留在进程堆内存里,直到
    /// 对**另一份**表单再点一次「测试连接」才被覆盖,驻留窗口可能横跨
    /// 整个应用生命周期。`close_session_manager` 是**所有**关闭点的唯一
    /// 入口,必须把它一并清空,缩短明文驻留窗口。
    ///
    /// 断言刻意不用 `assert_eq!`/`{:?}` 直接比对整个 `EditorBuffer`——它
    /// 刻意没有 `derive(Debug)`(`buffer.rs` 顶部注释:避免 `{:?}` 把三个
    /// 明文字段打印出来),只能用 `is_none()` 这种不需要 `Debug` 的判定。
    ///
    /// 自证会变红:把 `close_session_manager` 里 `self.probe_form = None;`
    /// 这一行删掉,断言立刻报 `probe_form` 仍是 `Some(..)`。
    #[test]
    fn close_session_manager_clears_probe_form_so_plaintext_credentials_do_not_linger() {
        let mut st = UiState {
            session_manager_open: true,
            probe_form: Some(session_manager::EditorBuffer::default()),
            ..Default::default()
        };
        st.close_session_manager();
        assert!(
            st.probe_form.is_none(),
            "关闭会话管理器必须清空 probe_form,否则含明文凭据的表单副本会滞留内存"
        );
    }

    /// F325-b:关窗时「创建凭据」请求(含明文表单克隆)也要清掉。
    ///
    /// 自证会变红:删掉 `close_session_manager` 里
    /// `self.credential_from_session_request = None;`。
    #[test]
    fn close_session_manager_clears_the_create_credential_request() {
        let mut st = UiState {
            session_manager_open: true,
            credential_from_session_request: Some(session_manager::CredentialFromSession {
                editing_id: None,
                buffer: session_manager::EditorBuffer::default(),
            }),
            ..Default::default()
        };
        st.close_session_manager();
        assert!(st.credential_from_session_request.is_none());
    }

    /// F228:拨测结果卡片与 `last_error` 卡片互斥,而 `last_error` 是**粘性**的
    /// (只有用户点 × 才 dismiss)。上一次失败留下的错误会把整张拨测卡片压住 ——
    /// 连"正在测试连接…"都不画,按钮看起来像坏了。发起拨测这一刻必须让旧错误
    /// 让位:`error_dismissed = true`,但**内容不清**(它可能是保存失败,还得留着)。
    ///
    /// 自证会变红:把 `begin_probe` 里的 `self.error_dismissed = true;` 删掉,
    /// 第二条断言立刻报「旧错误仍展开着」。
    #[test]
    fn starting_a_probe_folds_away_the_stale_error_so_the_verdict_is_visible() {
        let mut st = UiState::default();
        st.set_error("保存失败:权限不足".to_owned());
        assert!(!st.error_dismissed, "前提:刚报的错是展开着的");

        st.begin_probe(session_manager::EditorBuffer::default());

        assert!(st.probe_click, "必须把点击意图传下去");
        assert!(st.probe_form.is_some(), "必须冻结当时的表单副本");
        assert!(
            st.error_dismissed,
            "点「测试连接」必须让旧错误卡片让位,否则拨测卡片整张不画"
        );
        assert_eq!(
            st.last_error.as_deref(),
            Some("保存失败:权限不足"),
            "只是收起来,内容不许清 —— 那条错误可能还没被处理"
        );
    }

    /// F228:置 `probe_click` 只许发生在 `begin_probe` 里。绕过它直接赋值的
    /// 调用点不会折叠旧错误,于是 bug 原样复发,而且**画面上看不出来** ——
    /// 只有在「上一次报过错」这个前提下才复现。
    ///
    /// 判据用裸赋值串而不是函数名:检查的就是"有没有人手写这一句"。
    ///
    /// 自证会变红:把 `begin_probe` 的实现搬回 `editor.rs` 的按钮体内。
    #[test]
    fn probe_click_is_only_ever_set_inside_begin_probe() {
        let src = include_str!("session_manager/editor.rs");
        assert!(
            !src.contains("probe_click = true"),
            "editor.rs 不许直接置 probe_click,必须走 UiState::begin_probe(F228)"
        );
        assert!(
            src.contains("begin_probe("),
            "editor.rs 的测试连接按钮必须调 begin_probe"
        );
    }

    /// F93:关闭会话管理器必须把私钥候选相关的两处临时状态一并清空——
    /// `key_candidates_ready` 复位成 `false`,下次打开时 `editor.rs` 才会
    /// 重新扫 `~/.ssh`(用户可能刚 `ssh-keygen` 生成了新密钥,缓存的候选
    /// 已经过时);`key_drop_note` 清空,否则上一次打开(甚至上一条完全
    /// 不同的会话)留下的拖拽提示会凭空出现在下一次打开的表单上,让用户
    /// 误以为刚才对当前表单做了什么。
    ///
    /// 前一半(`key_candidates_ready = false`)在 Task 5 就已经加了,这条
    /// 测试同时钉住这两个属性,避免以后有人只改了其中一个。
    ///
    /// 自证会变红:把 `close_session_manager` 里新加的
    /// `self.key_drop_note = None;` 这一行删掉,`key_drop_note` 断言会报
    /// 仍是 `Some("已忽略其余 2 个文件".into())`。
    #[test]
    fn close_session_manager_resets_key_candidates_ready_and_clears_drop_note() {
        let mut st = UiState {
            session_manager_open: true,
            key_candidates_ready: true,
            key_candidates: vec![std::path::PathBuf::from("/home/u/.ssh/id_ed25519")],
            key_drop_note: Some("已忽略其余 2 个文件".to_owned()),
            ..Default::default()
        };
        st.close_session_manager();
        assert!(
            !st.key_candidates_ready,
            "关闭后必须复位 ready,否则下次打开不会重新扫描,漏掉刚生成的新密钥"
        );
        assert_eq!(
            st.key_drop_note, None,
            "关闭后必须清空拖拽提示,否则会凭空出现在下一次打开的表单上"
        );
    }

    /// 一个空 `UiFrame`,测试各自按需覆盖需要的字段。
    fn base_frame() -> UiFrame<'static> {
        UiFrame {
            settings: None,
            sessions: &[],
            groups: &[],
            credentials: &[],
            projects: &[],
            project_lamps: {
                static EMPTY: std::sync::OnceLock<
                    std::collections::BTreeMap<mullion_store::ProjectId, crate::project::Lamp>,
                > = std::sync::OnceLock::new();
                EMPTY.get_or_init(Default::default)
            },
            dialing_sessions: &[],
            dialing_projects: &[],
            launcher: false,
            modal_open: false,
            history: &[],
            known_hosts: None,
            tunnels: &[],
            tunnel_states: &[],
            tunnel_faults: &[],
            tunnel_others: &[],
            tunnel_auto_failed: 0,
            store_available: false,
            connected: true,
            panes: 1,
            preset: None,
            selection_path: None,
            pane_cwd: None,
            remote_home: None,
            titles: &[],
            tabs: &[],
            host_key: None,
            paste: None,
            secret_presence: session_manager::SecretPresence::default(),
            credential_presence: session_manager::SecretPresence::default(),
            automation: None,
            win_link_cell: None,
            // 测试专用:`AppearanceCache` 没有 const 构造,借 `Box::leak` 换一个
            // `'static` 引用——只在测试进程里泄漏一次,不是生产路径。
            appearance: Box::leak(Box::new(badge::AppearanceCache::default())),
            files_focused: false,
            files_owner_pane: None,
            restored: None,
            restored_count: 0,
        }
    }

    /// 真跑一帧 `build_ui`,复用调用方给的 `ctx`(才能跨帧读上一帧的 widget)
    /// 和 `input`(才能塞指针事件模拟点击)。
    ///
    /// `files` 同 `render_frame`(`app.rs`):`ctx.run` 的闭包是 `FnMut`、内部
    /// 是个多趟 loop,不能按值把一个 `&mut` 移进去,用 `as_deref_mut()` 每趟
    /// 取一个新的 reborrow(`Option<&mut T>: DerefMut` 恒成立,见 `render_frame`
    /// 的注释)。
    fn run_frame(
        ctx: &egui::Context,
        ui_state: &mut UiState,
        frame: UiFrame<'_>,
        input: egui::RawInput,
        mut files: Option<&mut files_panel::PanelFrame>,
    ) -> (egui::FullOutput, UiActions) {
        let mut actions = UiActions::default();
        let out = ctx.run(input, |ctx| {
            actions = build_ui(
                ctx,
                &crate::theme::MULLION_DARK,
                ui_state,
                frame,
                files.as_deref_mut(),
                // D1:标签宿主参数留给专门测这条路径的 `run_frame_content`——
                // 这里保持 `run_frame` 的既有签名/调用点不变(改了会牵动一大片
                // 既有测试)。
                None,
                // 世代号(`ScrollArea` id salt 用)对这批既有测试全都无关——
                // 它们测的是布局/文案有没有画出来,不测滚动位置跨标签隔离
                // (那条专门的行为测试落在 `files_panel::
                // scroll_id_salt_differs_by_generation`,直接测抽出来的纯
                // 函数,不需要走这整条 `build_ui` 管线)。随便给一个固定值。
                0,
                // F55:这批既有测试都不涉及传输队列,给一个空队列 ——
                // 队列空时 `transfer_panel::show` 直接不画,对它们是 no-op。
                &crate::files::queue::Queue::new(4),
                // F53:同理,没有在编辑的文件 = 「编辑中」面板不画。
                &crate::edit::sessions::EditSessions::new(),
                &mut None,
            );
        });
        (out, actions)
    }

    /// D1:同 `run_frame`,测标签宿主(`files_content`)那条路径。拆成单独
    /// 一个函数而不是给 `run_frame` 加参数——后者已有一大片调用点,改签名
    /// 牵连过广;两条路径(侧栏 vs 标签宿主)本来就互斥,分开测更直接。
    fn run_frame_content(
        ctx: &egui::Context,
        ui_state: &mut UiState,
        frame: UiFrame<'_>,
        input: egui::RawInput,
        mut files_content: Option<&mut files_panel::PanelFrame>,
    ) -> (egui::FullOutput, UiActions) {
        let mut actions = UiActions::default();
        let out = ctx.run(input, |ctx| {
            actions = build_ui(
                ctx,
                &crate::theme::MULLION_DARK,
                ui_state,
                frame,
                None,
                files_content.as_deref_mut(),
                // 同 `run_frame`:这批测试不关心具体世代号。
                0,
                // 同 `run_frame`:空队列 = 不画传输面板。
                &crate::files::queue::Queue::new(4),
                &crate::edit::sessions::EditSessions::new(),
                &mut None,
            );
        });
        (out, actions)
    }

    /// 真跑一帧 `build_ui`,把返回的形状树递归展平成纯文本,用来断言某段文案
    /// 确实被画了出来(而不是像上一版那样只构造结构体、从不调用 `build_ui`)。
    ///
    /// 跑两遍同一个 `ctx`:`egui::Area`(`pane_title.rs` 用它画标题条)在
    /// **第一次**遇到某个 id 时会先做一趟不可见的 sizing pass(只记 `area_rect`
    /// 到 memory,不产生任何 Shape,靠 `request_repaint` 排到下一帧才真正画出
    /// 内容——见 `egui-0.30.0/src/containers/area.rs:549`
    /// `ui_builder.sizing_pass().invisible()`)。只跑一遍会漏掉标题条的所有
    /// Shape,不是 `build_ui` 没接线,是 egui 自身的首帧行为。第二遍复用同一个
    /// `ctx`(memory 里已有上一遍存的 `AreaState`),`sizing_pass` 不再触发,
    /// 才能看到真实绘制内容。
    /// F242 **接线守护**:`UiFrame.selection_path` 一路传到 `status_bar`。
    ///
    /// 这一层单独钉,是因为 `chrome::tests` 那条是**直接调** `status_bar` 的
    /// —— 它证明不了 `ui::show` 把 frame 上那个字段递了进去。中间少递一个
    /// 参数(填 `None`)编译照过、全套测试照绿,只有人眼在真机上看得出来。
    ///
    /// 自证会变红:把 `ui/mod.rs` 里 `status_bar(..)` 那个
    /// `frame.selection_path` 实参改成 `None`。
    #[test]
    fn the_frames_selected_path_reaches_the_status_bar() {
        let sp = crate::files::reveal::StatusPath {
            from: None,
            to: Some("node-b".to_string()),
            path: "/data/only-here.rs".to_string(),
        };
        let mut frame = base_frame();
        frame.selection_path = Some(&sp);
        let (text, _) = rendered_text(frame);
        assert!(
            text.contains("/data/only-here.rs"),
            "选中的路径没到状态栏:{text}"
        );
    }

    fn rendered_text(frame: UiFrame<'_>) -> (String, UiActions) {
        let ctx = egui::Context::default();
        let mut ui_state = UiState::default();
        let _ = run_frame(&ctx, &mut ui_state, frame, egui::RawInput::default(), None);
        let (out, actions) = run_frame(&ctx, &mut ui_state, frame, egui::RawInput::default(), None);
        (collect_text(&out), actions)
    }

    /// 把 `FullOutput` 的形状树递归展平成纯文本,用来断言某段文案确实被画了
    /// 出来。从 `rendered_text` 里抽出来,供需要自己控制帧数/`ui_state`(比如
    /// Task 15 的空态/降级/脏切换测试要在跑帧之间读回 `ui_state` 字段)的用例
    /// 复用,不重复抄一份 `walk`。
    fn collect_text(out: &egui::FullOutput) -> String {
        fn walk(shape: &egui::Shape, out: &mut String) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(t) => {
                    out.push_str(&t.galley.job.text);
                    out.push('\n');
                }
                _ => {}
            }
        }
        let mut text = String::new();
        for cs in &out.shapes {
            walk(&cs.shape, &mut text);
        }
        text
    }

    /// F55:队列非空时,传输面板必须真的挂进 `build_ui` —— 面板文件自己的
    /// 测试只证明它「画得对」,证明不了「它被画了」。删掉 `build_ui` 里那行
    /// `actions.transfer = transfer_panel::show(...)`,这条会红。
    #[test]
    fn a_non_empty_transfer_queue_is_actually_drawn_by_build_ui() {
        let mut queue = crate::files::queue::Queue::new(4);
        queue.push(crate::files::queue::NewJob {
            dir: crate::files::queue::Direction::Upload,
            generation: 1,
            label: "报告.pdf".into(),
            total: 100,
        });
        queue.take_runnable();
        let ctx = egui::Context::default();
        let mut ui_state = UiState::default();
        let mut out = None;
        // 两帧:`TopBottomPanel` 首帧 `fade_in` 只记 `Shape::Noop`。
        for _ in 0..2 {
            out = Some(ctx.run(egui::RawInput::default(), |ctx| {
                build_ui(
                    ctx,
                    &crate::theme::MULLION_DARK,
                    &mut ui_state,
                    base_frame(),
                    None,
                    None,
                    0,
                    &queue,
                    &crate::edit::sessions::EditSessions::new(),
                    &mut None,
                );
            }));
        }
        let text = collect_text(&out.expect("上面刚跑过两帧"));
        assert!(text.contains("传输"), "传输面板没被画出来:{text}");
    }

    /// F52:一帧带 `dropped_files` 的输入,必须变成 `files_drop_in`。
    ///
    /// 这一条守的是**接线**——`files/drag.rs` 的分组逻辑自己有单测,但
    /// 「`build_ui` 到底有没有去 `ctx.input` 里读这批路径」只有跑一帧
    /// `build_ui` 才证得了。删掉 `build_ui` 里那句 `actions.files_drop_in =
    /// dropped`,这条会红。
    #[test]
    fn files_dropped_from_the_explorer_become_a_drop_in_action() {
        let ctx = egui::Context::default();
        let mut ui_state = UiState::default();
        let mut files = files_panel::PanelFrame::default();
        let input = egui::RawInput {
            dropped_files: vec![egui::DroppedFile {
                path: Some(std::path::PathBuf::from("/tmp/报告.pdf")),
                ..Default::default()
            }],
            ..Default::default()
        };
        let (_, actions) =
            run_frame_content(&ctx, &mut ui_state, base_frame(), input, Some(&mut files));
        assert_eq!(
            actions.files_drop_in,
            vec![std::path::PathBuf::from("/tmp/报告.pdf")],
        );
    }

    /// F52:面板没开着的时候拖进来**什么也不发生**。
    ///
    /// 纯终端标签接不下一批文件:收下它就是一次用户看不见落点、也没有面板
    /// 能显示进度的上传。
    #[test]
    fn dropping_files_with_no_panel_open_dispatches_nothing() {
        let ctx = egui::Context::default();
        let mut ui_state = UiState::default();
        let input = egui::RawInput {
            dropped_files: vec![egui::DroppedFile {
                path: Some(std::path::PathBuf::from("/tmp/报告.pdf")),
                ..Default::default()
            }],
            ..Default::default()
        };
        let (_, actions) = run_frame_content(&ctx, &mut ui_state, base_frame(), input, None);
        assert!(
            actions.files_drop_in.is_empty(),
            "面板关着还收下拖入 = 一次没人看得见的上传"
        );
    }

    /// F52 / 设计 D9(规则先于动作可见):**悬停期间**就要把落点写在屏幕上。
    ///
    /// winit 的拖放事件不带坐标,落点恒为远端 cwd —— 这条规则反直觉,松手
    /// 之后再说就晚了(东西已经传出去了)。删掉 `files_panel::show` 里那句
    /// `colored_label(... drop_in_hint ...)`,这条会红。
    #[test]
    fn hovering_files_over_the_window_announces_the_target_directory_before_release() {
        let ctx = egui::Context::default();
        let mut ui_state = UiState::default();
        let mut files = files_panel::PanelFrame::default();
        files.remote.cwd = mullion_ssh::sftp::RemotePath::from_bytes(b"/srv/www".to_vec());
        let hovering = || egui::RawInput {
            hovered_files: vec![egui::HoveredFile::default(), egui::HoveredFile::default()],
            ..Default::default()
        };
        // 两帧:`CentralPanel` 首帧 `fade_in` 只记 `Shape::Noop`。
        let _ = run_frame_content(
            &ctx,
            &mut ui_state,
            base_frame(),
            hovering(),
            Some(&mut files),
        );
        let (out, _) = run_frame_content(
            &ctx,
            &mut ui_state,
            base_frame(),
            hovering(),
            Some(&mut files),
        );
        let text = collect_text(&out);
        assert!(
            text.contains("松开上传 2 项到 /srv/www"),
            "悬停时没把落点写出来,用户只能松手之后才知道传到哪:{text}"
        );
    }

    /// F59 的手势输入:窗口 1000×700,载荷说这一拖从哪一栏起,指针停在
    /// `pointer` 上(可以在窗口外 —— 拖拽期间 Windows 把鼠标捕获给窗口,
    /// `WM_MOUSEMOVE` 照常来,坐标会超出宽高)。
    fn dragging(
        ctx: &egui::Context,
        from: crate::files::PanelColumn,
        pointer: egui::Pos2,
    ) -> egui::RawInput {
        egui::DragAndDrop::set_payload(ctx, crate::files::drag::DragFrom(from));
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 700.0),
            )),
            events: vec![egui::Event::PointerMoved(pointer)],
            ..Default::default()
        }
    }

    /// 跑一帧只为把文件面板的矩形填进 `UiState::files_panel_rect` ——
    /// 交接判据用的是**上一帧**的矩形(见 `pointer_inside_panel`),
    /// 单帧测试里那个字段还是 `None`,判据会保守地不交接。
    ///
    /// 预热帧的指针放在面板正中,免得它自己先触发一次交接。
    fn warm_up_panel_rect(
        ctx: &egui::Context,
        ui_state: &mut UiState,
        files: &mut files_panel::PanelFrame,
    ) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 700.0),
            )),
            events: vec![egui::Event::PointerMoved(egui::pos2(500.0, 350.0))],
            ..Default::default()
        };
        let _ = run_frame_content(ctx, ui_state, base_frame(), input, Some(files));
        assert!(
            ui_state.files_panel_rect.is_some(),
            "预热帧没把面板矩形填进 UiState —— 脚手架本身有问题"
        );
    }

    /// F59 / 设计 N1:远端栏起的拖,指针**离开文件面板**就交给操作系统。
    ///
    /// 这是正向自证 —— 手势真的发生过。删掉 `build_ui` 里那段
    /// `should_hand_off` 判断,这条会红。
    #[test]
    fn a_remote_drag_that_leaves_the_panel_is_handed_to_the_operating_system() {
        let ctx = egui::Context::default();
        let mut ui_state = UiState::default();
        let mut files = files_panel::PanelFrame::default();
        warm_up_panel_rect(&ctx, &mut ui_state, &mut files);
        let input = dragging(
            &ctx,
            crate::files::PanelColumn::Remote,
            egui::pos2(1200.0, 350.0),
        );
        let (_, actions) =
            run_frame_content(&ctx, &mut ui_state, base_frame(), input, Some(&mut files));
        assert!(actions.files_drag_out, "指针都飞到桌面上了,还没交给系统");
    }

    /// **F59 在 v0.1.54 之前的真 bug**:窗口最大化时,指针离开文件面板却
    /// 仍在窗口里 —— 旧判据(`pointer_inside_window`)恒为真,拖出永远不触发。
    ///
    /// 这条用**侧栏**宿主:面板只占右侧一条,左边是终端区,正是用户实际
    /// 拖过去的地方。把 `pointer_inside_panel(...)` 换回按 `ctx.screen_rect()`
    /// 判的写法,这条必红。
    #[test]
    fn a_remote_drag_that_left_the_panel_but_not_the_window_is_still_handed_off() {
        let ctx = egui::Context::default();
        let mut ui_state = UiState::default();
        let mut files = files_panel::PanelFrame::default();
        // 预热:侧栏宿主自己把矩形填进 `UiState`。
        let warm = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 700.0),
            )),
            events: vec![egui::Event::PointerMoved(egui::pos2(900.0, 350.0))],
            ..Default::default()
        };
        let _ = run_frame(&ctx, &mut ui_state, base_frame(), warm, Some(&mut files));
        let panel = ui_state
            .files_panel_rect
            .expect("侧栏没把矩形填进 UiState —— 脚手架本身有问题");
        // 指针挪到终端区:在窗口**里**,在面板**外**。
        let outside = egui::pos2(panel.left() - 100.0, 350.0);
        assert!(
            ctx.screen_rect().contains(outside),
            "这个点必须还在窗口里,否则测不出旧判据的毛病"
        );
        let input = dragging(&ctx, crate::files::PanelColumn::Remote, outside);
        let (_, actions) = run_frame(&ctx, &mut ui_state, base_frame(), input, Some(&mut files));
        assert!(
            actions.files_drag_out,
            "指针已经拖出文件面板(还在窗口里),没有交给系统 —— \
             窗口最大化时这就是「拖了完全没反应」的成因(F59)"
        );
    }

    /// F59 / 设计 N1:**指针还在窗口里就不交** —— 这是 F58 的命根子。
    ///
    /// 远端栏起拖的手势同时属于 F58(拖到本地栏 = 下载)。窗口内就交给
    /// 系统的话,`DoDragDrop` 接管鼠标捕获,F58 的远端→本地方向当场失效。
    /// 把 `should_hand_off` 里的 `!pointer_inside_window` 删掉,这条会红。
    #[test]
    fn a_remote_drag_still_inside_the_window_stays_with_f58() {
        let ctx = egui::Context::default();
        let mut ui_state = UiState::default();
        let mut files = files_panel::PanelFrame::default();
        let input = dragging(
            &ctx,
            crate::files::PanelColumn::Remote,
            egui::pos2(500.0, 350.0),
        );
        let (_, actions) =
            run_frame_content(&ctx, &mut ui_state, base_frame(), input, Some(&mut files));
        assert!(
            !actions.files_drag_out,
            "窗口内就交给系统,F58 的远端→本地方向会被鼠标捕获抢走"
        );
    }

    /// F59 / 设计 D5:本地栏的文件拖到别处是资源管理器自己的事。
    #[test]
    fn a_local_drag_that_leaves_the_window_is_not_handed_to_the_operating_system() {
        let ctx = egui::Context::default();
        let mut ui_state = UiState::default();
        let mut files = files_panel::PanelFrame::default();
        let input = dragging(
            &ctx,
            crate::files::PanelColumn::Local,
            egui::pos2(1200.0, 350.0),
        );
        let (_, actions) =
            run_frame_content(&ctx, &mut ui_state, base_frame(), input, Some(&mut files));
        assert!(!actions.files_drag_out);
    }

    /// F59:交出去的**同一帧**必须把 egui 的载荷清掉。
    ///
    /// `DoDragDrop` 会接管鼠标,egui 再也收不到松手事件 —— 不清的话载荷
    /// 永远挂着,指针下次晃出窗口又起一条拖出,而用户根本没按着鼠标。
    #[test]
    fn handing_off_clears_the_egui_payload_so_it_cannot_fire_twice() {
        let ctx = egui::Context::default();
        let mut ui_state = UiState::default();
        let mut files = files_panel::PanelFrame::default();
        warm_up_panel_rect(&ctx, &mut ui_state, &mut files);
        let input = dragging(
            &ctx,
            crate::files::PanelColumn::Remote,
            egui::pos2(1200.0, 350.0),
        );
        let (_, first) =
            run_frame_content(&ctx, &mut ui_state, base_frame(), input, Some(&mut files));
        assert!(first.files_drag_out, "第一帧就没交出去,后面这一半白测");
        // 第二帧只挪指针,不重置载荷。
        let again = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 700.0),
            )),
            events: vec![egui::Event::PointerMoved(egui::pos2(1300.0, 360.0))],
            ..Default::default()
        };
        let (_, second) =
            run_frame_content(&ctx, &mut ui_state, base_frame(), again, Some(&mut files));
        assert!(!second.files_drag_out, "载荷没清掉,同一拖又交了一次");
    }

    fn title_view(host: &str) -> crate::ui::pane_title::TitleView<'_> {
        crate::ui::pane_title::TitleView {
            geom: crate::shell::workspace::PaneGeom {
                id: PaneId(1),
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
                    h: title_bar_px(1.0),
                },
                term_px: PxRect {
                    x: 0,
                    y: title_bar_px(1.0),
                    w: 800,
                    h: 600 - title_bar_px(1.0),
                },
                grid: (80, 28),
            },
            index: 1,
            project: None,
            project_icon: None,
            host: Some(host),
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
        }
    }

    /// 跑两帧(`rendered_text` 里解释了为什么要两帧)后,数一数工具栏上到底
    /// 画出了几个布局按钮。按钮是**纯图标**,没有任何文字可查(F82),所以探针
    /// 从「文案出现在 shapes 里」换成「按 `toolbar::button_id(i)` 能读到
    /// widget」—— 这也是 `button_id` 存在的理由。
    fn drawn_preset_buttons(frame: UiFrame<'_>) -> usize {
        let ctx = egui::Context::default();
        let mut ui_state = UiState::default();
        let _ = run_frame(&ctx, &mut ui_state, frame, egui::RawInput::default(), None);
        let _ = run_frame(&ctx, &mut ui_state, frame, egui::RawInput::default(), None);
        (0..crate::shell::workspace::Preset::ALL.len())
            .filter(|&i| ctx.read_response(toolbar::button_id(i)).is_some())
            .count()
    }

    /// F82:布局按钮只在已连接时露出(launcher 态没有 pane 可切布局),
    /// 且一次画出全部 7 个(一排平铺、始终全可见)。
    ///
    /// 破坏性验证:把 `chrome::top_menu` 里 `if connected` 改成 `if !connected`,
    /// 两条断言都红。
    #[test]
    fn build_ui_preset_buttons_show_only_when_connected_f82() {
        let n = crate::shell::workspace::Preset::ALL.len();
        assert_eq!(
            drawn_preset_buttons(UiFrame {
                connected: true,
                ..base_frame()
            }),
            n,
            "已连接时应画出全部 {n} 个布局按钮"
        );
        assert_eq!(
            drawn_preset_buttons(UiFrame {
                connected: false,
                ..base_frame()
            }),
            0,
            "未连接(launcher 态)不该画布局按钮"
        );
    }

    /// 菜单栏顶层只剩「会话 / 配置 / 关于」——「分屏」菜单已撤(布局改由同一行
    /// 的按钮组控制),F83 的标题条开关搬进了「配置」。
    ///
    /// 破坏性验证:把 `chrome.rs` 里的 `ui.menu_button("分屏", …)` 加回去,
    /// 最后一条断言红。
    #[test]
    fn menu_bar_no_longer_has_a_split_menu() {
        let (text, _) = rendered_text(UiFrame {
            connected: true,
            ..base_frame()
        });
        for item in ["会话", "配置", "关于"] {
            assert!(text.contains(item), "菜单栏缺了「{item}」: {text:?}");
        }
        assert!(
            !text.contains("分屏"),
            "菜单栏不该再有「分屏」菜单: {text:?}"
        );
    }

    /// F81/技术债 2:状态栏的屏数必须来自 `frame.panes`,不是硬编码。
    /// 破坏性验证:把 `build_ui` 里传给 `status_bar` 的 `frame.panes` 改回
    /// 硬编码 `1`,下面两次调用会得到同一段文本("1 屏"),两条断言至少一条红。
    #[test]
    fn build_ui_status_bar_pane_count_is_wired_not_hardcoded_f81() {
        let (text4, _) = rendered_text(UiFrame {
            panes: 4,
            ..base_frame()
        });
        assert!(
            text4.contains("4 屏"),
            "panes=4 时状态栏应显示 4 屏,实际文本: {text4:?}"
        );

        let (text3, _) = rendered_text(UiFrame {
            panes: 3,
            ..base_frame()
        });
        assert!(
            text3.contains("3 屏") && !text3.contains("4 屏"),
            "panes=3 时状态栏应显示 3 屏(不是残留的 4 屏),实际文本: {text3:?}"
        );
    }

    /// F40~F44:自动化状态必须真的流到状态栏,不能被 `build_ui` 吃掉。
    ///
    /// 破坏性验证:把 `build_ui` 里传给 `status_bar` 的 `frame.automation`
    /// 改成硬编码 `None`,第一条断言会红。
    #[test]
    fn build_ui_status_bar_shows_automation_status() {
        let (with_status, _) = rendered_text(UiFrame {
            automation: Some("自动化:进行中"),
            ..base_frame()
        });
        assert!(
            with_status.contains("自动化:进行中"),
            "自动化状态没画进状态栏,实际文本: {with_status:?}"
        );

        let (without, _) = rendered_text(UiFrame {
            automation: None,
            ..base_frame()
        });
        assert!(
            !without.contains("自动化"),
            "没有自动化状态时不该凭空出现文案,实际文本: {without:?}"
        );
    }

    /// F402:Windows 连接计数必须真的流到状态栏。
    ///
    /// 破坏性验证:把 `build_ui` 里传给 `status_bar` 的 `frame.win_link_cell`
    /// 改成硬编码 `None`,第一条断言会红。
    #[test]
    fn build_ui_status_bar_shows_the_win_link_cell() {
        let (with_cell, _) = rendered_text(UiFrame {
            win_link_cell: Some("Windows 连接 3"),
            ..base_frame()
        });
        assert!(
            with_cell.contains("Windows 连接 3"),
            "Windows 连接计数没画进状态栏,实际文本: {with_cell:?}"
        );
        let (without, _) = rendered_text(UiFrame {
            win_link_cell: None,
            ..base_frame()
        });
        assert!(
            !without.contains("Windows 连接"),
            "没有连接时不该凭空出现文案,实际文本: {without:?}"
        );
    }

    /// F83:`frame.titles` 必须真的流到 `pane_title::show`,不能被忽略。
    /// 破坏性验证:把 `build_ui` 里传给 `pane_title::show` 的 `frame.titles`
    /// 改成硬编码 `&[]`,本测试的 "有标题条" 断言会红(标题条文案再也画不出来)。
    #[test]
    fn build_ui_titles_flow_into_pane_title_show_f83() {
        let view = title_view("uniquehostmarker");
        let (with_title, _) = rendered_text(UiFrame {
            titles: std::slice::from_ref(&view),
            ..base_frame()
        });
        assert!(
            with_title.contains("uniquehostmarker"),
            "titles 非空时应画出标题条文案,实际文本: {with_title:?}"
        );

        let (without_title, _) = rendered_text(UiFrame {
            titles: &[],
            ..base_frame()
        });
        assert!(
            !without_title.contains("uniquehostmarker"),
            "titles 为空时不该出现任何标题条文案,实际文本: {without_title:?}"
        );
    }

    /// 换节点弹窗的位置必须由 `frame.titles` 里那块 pane 的几何决定。
    /// `rehost.rs` 自己那条只证了「`show` 收到矩形会用」,证不了 `build_ui`
    /// 真的把矩形算出来传下去 —— 上一次「闸门覆盖缺口」就是这么漏的。
    ///
    /// 破坏性验证:把 `build_ui` 里传给 `rehost::show` 的 `rehost_rect` 改成
    /// 硬编码 `None`,弹窗退回整窗左上角,本测试红。
    #[test]
    fn build_ui_puts_the_rehost_picker_inside_that_panes_geometry() {
        let mut view = title_view("h");
        // 刻意偏离原点、也刻意不占满窗口:弹窗要是没跟着 pane 走就落不进来。
        view.geom.px = PxRect {
            x: 300,
            y: 200,
            w: 460,
            h: 360,
        };
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let mut ui_state = UiState {
            rehost: Some(crate::ui::rehost::RehostDraft::new(PaneId(1))),
            ..Default::default()
        };
        for time in [0.0_f64, 1.0] {
            let _ = run_frame(
                &ctx,
                &mut ui_state,
                UiFrame {
                    titles: std::slice::from_ref(&view),
                    ..base_frame()
                },
                egui::RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                None,
            );
        }
        let got = ctx
            .memory(|m| m.area_rect(crate::ui::rehost::area_id(PaneId(1))))
            .expect("换节点弹窗开着却没有 Area");
        let pane = egui::Rect::from_min_size(egui::pos2(300.0, 200.0), egui::vec2(460.0, 360.0));
        assert!(
            pane.contains_rect(got),
            "换节点弹窗没落在那块 pane 里:pane={pane:?} 弹窗={got:?}"
        );
    }

    /// F225③:切项目弹窗同理 —— `project_pick.rs` 自己那条只证了「`show`
    /// 收到矩形会用」,证不了 `build_ui` 真的把矩形算出来传下去。
    ///
    /// 破坏性验证:把 `build_ui` 里传给 `project_pick::show` 的 `pick_rect`
    /// 改成硬编码 `None`,弹窗退回整窗左上角,本测试红。
    #[test]
    fn build_ui_puts_the_project_picker_inside_that_panes_geometry() {
        let mut view = title_view("h");
        view.geom.px = PxRect {
            x: 300,
            y: 200,
            w: 460,
            h: 360,
        };
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let mut ui_state = UiState {
            project_pick: Some(crate::ui::project_pick::ProjectPickDraft::new(PaneId(1))),
            ..Default::default()
        };
        for time in [0.0_f64, 1.0] {
            let _ = run_frame(
                &ctx,
                &mut ui_state,
                UiFrame {
                    titles: std::slice::from_ref(&view),
                    ..base_frame()
                },
                egui::RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                None,
            );
        }
        let got = ctx
            .memory(|m| m.area_rect(crate::ui::project_pick::area_id(PaneId(1))))
            .expect("切项目弹窗开着却没有 Area");
        let pane = egui::Rect::from_min_size(egui::pos2(300.0, 200.0), egui::vec2(460.0, 360.0));
        assert!(
            pane.contains_rect(got),
            "切项目弹窗没落在那块 pane 里:pane={pane:?} 弹窗={got:?}"
        );
    }

    /// F367:备忘浮层同理,钉在发起它的那块 pane 里。
    ///
    /// 破坏性验证:把 `build_ui` 里传给 `memo_popup::show` 的 `memo_rect`
    /// 改成硬编码 `None`,浮层退回整窗左上角,本测试红。
    #[test]
    fn build_ui_puts_the_memo_popup_inside_that_panes_geometry() {
        let mut view = title_view("h");
        view.geom.px = PxRect {
            x: 300,
            y: 200,
            w: 460,
            h: 360,
        };
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let mut ui_state = UiState {
            memo_popup: Some(crate::ui::memo_popup::MemoDraft {
                pane: PaneId(1),
                project: mullion_store::ProjectId(1),
                title: "web · 备忘".into(),
                memos: Vec::new(),
                input: String::new(),
                note: String::new(),
                note_baseline: String::new(),
                note_open: false,
                focus_pending: true,
                error: None,
                dirty_hint: false,
                editing: None,
            }),
            ..Default::default()
        };
        for time in [0.0_f64, 1.0] {
            let _ = run_frame(
                &ctx,
                &mut ui_state,
                UiFrame {
                    titles: std::slice::from_ref(&view),
                    ..base_frame()
                },
                egui::RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                None,
            );
        }
        let got = ctx
            .memory(|m| m.area_rect(crate::ui::memo_popup::area_id(PaneId(1))))
            .expect("备忘浮层开着却没有 Area");
        let pane = egui::Rect::from_min_size(egui::pos2(300.0, 200.0), egui::vec2(460.0, 360.0));
        assert!(
            pane.contains_rect(got),
            "备忘浮层没落在那块 pane 里:pane={pane:?} 弹窗={got:?}"
        );
    }

    /// 没点任何东西时两个动作都必须是 `None` —— 否则 app 会在每一帧被动重排
    /// 布局(每次重排都发 window_change,T4)。
    #[test]
    fn build_ui_actions_are_none_when_nothing_clicked() {
        let view = title_view("h");
        let (_, actions) = rendered_text(UiFrame {
            connected: true,
            titles: std::slice::from_ref(&view),
            preset: Some(crate::shell::workspace::Preset::Single),
            ..base_frame()
        });
        assert_eq!(actions.preset, None);
        assert_eq!(actions.close_pane, None);
    }

    /// F82 接线:点第 i 个按钮,`actions.preset` 就得是 `Preset::ALL[i]`。
    ///
    /// 这条关掉了上一版留下的盲区(「无头环境拿不到按钮矩形,证不了点击链路
    /// 真的接通」)—— `toolbar::button_id` 给了显式 id,`Context::read_response`
    /// 就能拿到精确矩形,往它中心发一次真实的指针按下/抬起即可。
    ///
    /// 破坏性验证:把 `toolbar::show_in` 结尾的 `clicked` 改成恒 `None`,
    /// 或把 `build_ui` 里 `actions.preset = chrome::top_menu(…)` 的返回值丢掉,
    /// 本测试红。**逐个索引都点一遍**是必须的:只点第一个的话,
    /// `button_rect`/`button_id` 的索引错位(比如全都返回第 0 个)不会被发现。
    #[test]
    fn build_ui_clicking_a_preset_button_wires_through_to_actions_f82() {
        let frame = UiFrame {
            connected: true,
            ..base_frame()
        };
        let ctx = egui::Context::default();
        let mut ui_state = UiState::default();
        let _ = run_frame(&ctx, &mut ui_state, frame, egui::RawInput::default(), None);
        let _ = run_frame(&ctx, &mut ui_state, frame, egui::RawInput::default(), None);

        for (i, expected) in crate::shell::workspace::Preset::ALL.into_iter().enumerate() {
            let pos = ctx
                .read_response(toolbar::button_id(i))
                .unwrap_or_else(|| panic!("第 {i} 个布局按钮没画出来"))
                .rect
                .center();
            let click = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            };
            let input = egui::RawInput {
                events: vec![egui::Event::PointerMoved(pos), click(true), click(false)],
                ..Default::default()
            };
            let (_, actions) = run_frame(&ctx, &mut ui_state, frame, input, None);
            assert_eq!(
                actions.preset,
                Some(expected),
                "点第 {i} 个按钮(位置 {pos:?})应得到 {expected:?}"
            );
        }
    }

    /// F90:会话管理器必须是**单窗**。设计稿把「列表 / 编辑器 / 删除确认」三个弹窗
    /// 合成一个 880×560 双栏窗口,再冒出第二个顶层 `egui::Window` 就是回归。
    ///
    /// 计数机制:`Areas::order()` 是 `pub(crate)`,拿不到;改用公开的
    /// `Areas::visible_layer_ids()`(`egui-0.30.0/src/memory/mod.rs`),同样不带
    /// `UiKind` 标签,没法按「是不是 Window」过滤。但 `egui::Window` 默认落在
    /// `Order::Middle`,而 `ComboBox` / `Popup` / tooltip 走 `Order::Foreground`,
    /// 菜单栏与状态栏是 `TopBottomPanel`(`Order::Background`)——按
    /// `Order::Middle` 过滤即等价于数窗口。
    ///
    /// 自证会变红:把 `session_manager::editor::show` 的内容重新包一层
    /// `egui::Window::new("编辑会话").show(ctx, ..)`(即本切片要消灭的那个窗口),
    /// 这条断言立刻报 `2 != 1`。
    #[test]
    fn session_manager_is_a_single_window_so_the_editor_cannot_pop_out_again() {
        let ctx = egui::Context::default();
        crate::theme::apply_egui(&ctx, &crate::theme::MULLION_DARK);
        let mut st = UiState {
            session_manager_open: true,
            ..Default::default()
        };
        let frame = UiFrame {
            store_available: true,
            ..base_frame()
        };
        // 跑两遍:egui 的 Area 首帧是不可见的 sizing pass,第二帧才落进 areas order。
        for _ in 0..2 {
            run_frame(&ctx, &mut st, frame, egui::RawInput::default(), None);
        }

        let windows = ctx.memory(|m| {
            m.areas()
                .visible_layer_ids()
                .iter()
                .filter(|l| l.order == egui::Order::Middle)
                .count()
        });
        assert_eq!(
            windows, 1,
            "会话管理器必须是单窗;新增任何顶层 egui::Window 都会让这条变红"
        );
    }

    /// 打开一条会话后,基线必须同步设置好 —— 否则刚打开就被判成脏,
    /// 用户什么都没改也会挨一次「有未保存的更改」。
    /// 自证会变红:删掉 `apply_switch` 末尾的
    /// `ui_state.editor_baseline = ui_state.editor.clone();`,这条报「不该脏」。
    #[test]
    fn opening_a_session_sets_the_baseline_so_it_is_not_immediately_dirty() {
        let mut st = UiState {
            session_manager_open: true,
            pending_switch: Some(crate::ui::session_manager::SwitchTarget::NewDraft),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        crate::theme::apply_egui(&ctx, &crate::theme::MULLION_DARK);
        let frame = UiFrame {
            store_available: true,
            ..base_frame()
        };
        for _ in 0..2 {
            run_frame(&ctx, &mut st, frame, egui::RawInput::default(), None);
        }

        assert!(st.editor.is_some(), "新建草稿应已切入编辑区");
        assert_eq!(
            st.editor, st.editor_baseline,
            "基线必须与刚打开的表单一致,否则会立刻被判成脏"
        );
        assert!(!st.confirm_switch, "刚打开不该弹未保存确认");
    }

    /// 没选中会话时,右栏给空态提示而不是一张填不进去的空表单。这里 `sessions`
    /// 是空的,所以走的是走查 21 的首次使用引导那一支(两支文案的分流由
    /// `session_manager::editor` 自己的测试守)。
    #[test]
    fn editor_shows_empty_state_when_nothing_is_selected() {
        let frame = UiFrame {
            store_available: true,
            ..base_frame()
        };
        let mut st = UiState {
            session_manager_open: true,
            ..Default::default()
        };
        let ctx = egui::Context::default();
        crate::theme::apply_egui(&ctx, &crate::theme::MULLION_DARK);
        let mut text = String::new();
        for _ in 0..2 {
            let (out, _) = run_frame(&ctx, &mut st, frame, egui::RawInput::default(), None);
            text = collect_text(&out);
        }
        assert!(
            text.contains("还没有任何会话"),
            "应显示空态提示,实得:{text}"
        );
    }

    /// §3.1 降级:会话库打不开时不画双栏,只给一句话 —— 否则用户对着一张
    /// 永远存不下去的表单填半天。
    #[test]
    fn store_unavailable_degrades_to_a_single_line_instead_of_a_dead_form() {
        let frame = UiFrame {
            store_available: false,
            ..base_frame()
        };
        let mut st = UiState {
            session_manager_open: true,
            ..Default::default()
        };
        let ctx = egui::Context::default();
        crate::theme::apply_egui(&ctx, &crate::theme::MULLION_DARK);
        let mut text = String::new();
        for _ in 0..2 {
            let (out, _) = run_frame(&ctx, &mut st, frame, egui::RawInput::default(), None);
            text = collect_text(&out);
        }
        assert!(text.contains("会话库不可用"), "应给降级提示,实得:{text}");
        assert!(!text.contains("从左侧选一条会话"), "降级时不该画双栏");
    }

    /// 表单脏时切走,必须先弹确认、且用户刚打的字一个都不能丢。
    /// 静默丢弃是这个窗口最伤人的失败模式 —— 用户填了半张表,点错一行就没了。
    /// 自证会变红:把 `session_manager::show` 里那段
    /// `if dirty { confirm_switch = true } else { apply_switch(..) }`
    /// 改成无条件 `apply_switch(..)`,断言 2/3 立刻红。
    #[test]
    fn switching_away_from_a_dirty_form_asks_before_discarding_the_users_typing() {
        let baseline = session_manager::EditorBuffer::default();
        let mut edited = baseline.clone();
        edited.name = "用户刚打的名字".to_string();

        let mut st = UiState {
            session_manager_open: true,
            editor: Some(edited.clone()),
            editor_baseline: Some(baseline),
            pending_switch: Some(session_manager::SwitchTarget::NewDraft),
            ..Default::default()
        };
        let frame = UiFrame {
            store_available: true,
            ..base_frame()
        };
        let ctx = egui::Context::default();
        crate::theme::apply_egui(&ctx, &crate::theme::MULLION_DARK);

        let mut text = String::new();
        for _ in 0..2 {
            let (out, _) = run_frame(&ctx, &mut st, frame, egui::RawInput::default(), None);
            text = collect_text(&out);
        }

        assert!(st.confirm_switch, "表单脏时切走必须先弹确认");
        assert!(
            text.contains("有未保存的更改"),
            "确认横幅文案应画出来,实得:{text}"
        );
        assert_eq!(
            st.editor.as_ref().map(|b| b.name.as_str()),
            Some(edited.name.as_str()),
            "确认之前不能静默应用切换,用户刚打的字必须还在"
        );
    }

    /// T4 / 设计 D2 的前半段:开侧栏后,`build_ui` 拿 `ctx.available_rect()`
    /// 算出的中央区必须变窄。这是 T4 整条链路里**唯一经过 egui** 的一步——
    /// 后半段(中央区变窄之后要不要发一次 `window_change`、列数是否真的变少)
    /// 不经过 egui,由 `app.rs` 的
    /// `opening_the_files_sidebar_reaches_the_remote_as_a_window_change` 守;
    /// 那条测试对「侧栏用 `SidePanel` 还是 `Area`」完全无感,这条才是。
    ///
    /// 破坏性验证:把 `files_panel::sidebar` 里的 `egui::SidePanel` 换成
    /// `egui::Area`(Area 不参与 Panel 的空间分配,`available_rect()` 不会
    /// 变)—— 这条必须变红。
    #[test]
    fn opening_the_files_sidebar_shrinks_the_central_area() {
        let frame = UiFrame {
            connected: true,
            ..base_frame()
        };

        // 侧栏关:两帧(sizing pass 的坑,见 `rendered_text` 的注释)。
        let closed_ctx = egui::Context::default();
        let mut closed_state = UiState::default();
        for _ in 0..2 {
            run_frame(
                &closed_ctx,
                &mut closed_state,
                frame,
                egui::RawInput::default(),
                None,
            );
        }
        let closed_w = closed_state.central_px.0;

        // 侧栏开:同一套输入,换一个全新的 ctx/ui_state(两边不能共用同一个
        // `ui_state`——`files_sidebar_w` 会跨场景污染宽度)。
        let open_ctx = egui::Context::default();
        let mut open_state = UiState {
            files_sidebar_open: true,
            ..Default::default()
        };
        let mut panel = files_panel::PanelFrame {
            remote: crate::files::state::PaneState::new(mullion_ssh::sftp::RemotePath::from_bytes(
                b"/".to_vec(),
            )),
            local: crate::files::state::PaneState::new(mullion_ssh::sftp::RemotePath::from_bytes(
                b"/".to_vec(),
            )),
            bookmarks: Vec::new(),
            local_bookmarks: Vec::new(),
            session_bound: false,
            active_column: files_panel::PanelColumn::default(),
            clip: None,
            find: None,
            find_seq: 0,
        };
        for _ in 0..2 {
            run_frame(
                &open_ctx,
                &mut open_state,
                frame,
                egui::RawInput::default(),
                Some(&mut panel),
            );
        }
        let open_w = open_state.central_px.0;

        assert!(
            open_w + 200 < closed_w,
            "开侧栏后中央区应明显变窄:关 {closed_w}px → 开 {open_w}px"
        );
    }

    /// F216:开一个**内置**编辑,中央区尺寸必须一点都不变。
    ///
    /// 用户实报「点『在 Mullion 里编辑』,后面的 pane 整体抖一次、像刷了屏,
    /// 关掉编辑窗再抖一次」。根因不在渲染,在这里:底部「编辑中」列表是
    /// `TopBottomPanel::bottom`,列表从空变非空就把中央区吃矮三四十点 →
    /// `central_px` → `compute_geoms` → `apply_geometry` 发一次
    /// `window_change`(T4)→ 远端 tmux 整屏重排。
    ///
    /// 反面那一半是必需的:只断言「内置不影响」的话,一个**压根不画这个面板**
    /// 的实现同样全绿,而外部编辑的可见性就跟着一起没了。
    ///
    /// 自证会变红:把 `edit_panel::listed` 的过滤条件去掉(改回 `edits.iter()`)。
    #[test]
    fn opening_an_inline_edit_does_not_move_the_central_area() {
        use crate::edit::sessions::{EditKind, EditSessions};

        fn central(edits: &EditSessions) -> (u32, u32) {
            let frame = UiFrame {
                connected: true,
                ..base_frame()
            };
            let ctx = egui::Context::default();
            let mut st = UiState::default();
            // 两帧:panel 首帧 fade_in 只记 `Shape::Noop`,尺寸还没落定。
            for _ in 0..2 {
                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    build_ui(
                        ctx,
                        &crate::theme::MULLION_DARK,
                        &mut st,
                        frame,
                        None,
                        None,
                        0,
                        &crate::files::queue::Queue::new(4),
                        edits,
                        // 编辑器窗口本身是浮窗(`egui::Window`),不参与 Panel
                        // 的空间分配 —— 这条测的是**列表面板**偷不偷行数,
                        // 所以这里恒 `None`,免得把两件事混在一个断言里。
                        &mut None,
                    );
                });
            }
            st.central_px
        }

        fn one(kind: EditKind) -> EditSessions {
            let mut s = EditSessions::new();
            s.add(
                1,
                kind,
                mullion_ssh::sftp::RemotePath::from_bytes(b"/etc/hosts".to_vec()),
                std::path::PathBuf::from("/tmp/hosts"),
                (1, 1),
            );
            s
        }

        let none = central(&EditSessions::new());
        let inline = central(&one(EditKind::Inline));
        assert_eq!(
            inline, none,
            "开内置编辑后中央区变了({none:?} → {inline:?})—— 那一次 window_change \
             就是用户看到的刷屏"
        );

        let external = central(&one(EditKind::External));
        assert!(
            external.1 < none.1,
            "外部编辑必须让中央区变矮({none:?} → {external:?})—— 不变的话说明\
             面板压根没画,上一条断言什么也没守住"
        );
    }

    /// D1/D4:标签宿主(`files_content`)跟侧栏是两种不同的占位方式。侧栏是
    /// `SidePanel`,会挤占 egui 的 Panel 空间分配,让 `central_px` 变窄
    /// (见上一条测试);标签宿主画的是 `CentralPanel`,天然铺满**已经**
    /// 让出来的中央区,不会、也不该再把这块区域进一步挤压——它取代的是
    /// 终端自绘(wgpu)那次填充,而不是在中央区里再切一刀。所以这里断言的
    /// 是「不变」:同一份 `frame`,开不开 `files_content`,`central_px`
    /// 应该一致 —— 标签宿主确实吃满了整个中央区,而不是只占一部分。
    ///
    /// 破坏性验证:把 `files_panel::content` 误包一层 `SidePanel`(比如手滑
    /// 加个预览栏)——`central_px` 会跟着变窄,断言必须变红。
    #[test]
    fn opening_a_files_tab_fills_the_same_central_area_as_the_terminal_would() {
        let frame = UiFrame {
            connected: true,
            ..base_frame()
        };

        let closed_ctx = egui::Context::default();
        let mut closed_state = UiState::default();
        for _ in 0..2 {
            run_frame(
                &closed_ctx,
                &mut closed_state,
                frame,
                egui::RawInput::default(),
                None,
            );
        }
        let closed_w = closed_state.central_px.0;
        let closed_h = closed_state.central_px.1;

        let content_ctx = egui::Context::default();
        let mut content_state = UiState::default();
        let mut panel = files_panel::PanelFrame {
            remote: crate::files::state::PaneState::new(mullion_ssh::sftp::RemotePath::from_bytes(
                b"/".to_vec(),
            )),
            local: crate::files::state::PaneState::new(mullion_ssh::sftp::RemotePath::from_bytes(
                b"/".to_vec(),
            )),
            bookmarks: Vec::new(),
            local_bookmarks: Vec::new(),
            session_bound: false,
            active_column: files_panel::PanelColumn::default(),
            clip: None,
            find: None,
            find_seq: 0,
        };
        for _ in 0..2 {
            run_frame_content(
                &content_ctx,
                &mut content_state,
                frame,
                egui::RawInput::default(),
                Some(&mut panel),
            );
        }
        let content_w = content_state.central_px.0;
        let content_h = content_state.central_px.1;

        assert_eq!(
            (content_w, content_h),
            (closed_w, closed_h),
            "标签宿主应铺满跟终端一样的中央区,不该被额外挤窄:关闭态 {closed_w}x{closed_h}px,标签宿主 {content_w}x{content_h}px"
        );
    }

    /// F225①:同上一条的形状 —— `build_ui` 收了 `frame.launcher` 却没接
    /// `launcher::show`,编译期完全无感:launcher 态中央区**本来就是空的**
    /// (终端 GPU 自绘,egui 在那儿一个部件都没有),漏接的症状和「本来就
    /// 没这个功能」一模一样,`central_px` 也分毫不差。
    ///
    /// 破坏性验证:把 `build_ui` 里 `if frame.launcher { .. }` 整段删掉 ——
    /// 项目名画不出来,断言变红。
    #[test]
    fn build_ui_actually_draws_the_project_launcher_when_asked_to() {
        let ps = [mullion_store::ProjectRecord {
            id: mullion_store::ProjectId(1),
            name: "启动页上的项目".into(),
            note: String::new(),
            nodes: Vec::new(),
            preferred: None,
            dir: "/srv/api".into(),
            tmux_name: None,
            created_at: "2026-09-01T00:00:00Z".into(),
            last_accessed_at: None,
            archived_at: None,
            memos: Vec::new(),
            icon: None,
        }];
        let frame = UiFrame {
            launcher: true,
            projects: &ps,
            ..base_frame()
        };
        let ctx = egui::Context::default();
        let mut ui_state = UiState::default();
        let mut text = String::new();
        for _ in 0..2 {
            let (out, _) = run_frame(&ctx, &mut ui_state, frame, egui::RawInput::default(), None);
            text = collect_text(&out);
        }
        assert!(
            text.contains("启动页上的项目"),
            "launcher 中央区没画出来 —— build_ui 收了 frame.launcher 却没接上 \
             launcher::show,实际画出来的文本: {text}"
        );
    }

    /// F37:`build_ui` 收了 `frame.restored` 却忘了调 `restored::show`,是
    /// 一种**编译期完全无感**的漏接 —— 中央区什么都不画、什么都不返回,
    /// `central_px` 也一模一样(`CentralPanel` 只是铺满剩余区,不产生新的
    /// 边界),没有任何既有断言会红。恢复出来的标签就是一片空白,用户
    /// 除了关掉它没有别的出路。
    ///
    /// 破坏性验证:把 `build_ui` 里 `if let Some(v) = frame.restored { .. }`
    /// 整段删掉 —— 会话名画不出来,断言变红。
    #[test]
    fn build_ui_actually_draws_the_restored_placeholder_when_given_one() {
        let frame = UiFrame {
            restored: Some(restored::RestoredView {
                tab_id: crate::shell::tabs::TabId(3),
                title: "占位会话名",
                panes: 2,
                dialing: false,
            }),
            restored_count: 1,
            ..base_frame()
        };
        let ctx = egui::Context::default();
        let mut ui_state = UiState::default();
        let mut text = String::new();
        for _ in 0..2 {
            let (out, _) = run_frame(&ctx, &mut ui_state, frame, egui::RawInput::default(), None);
            text = collect_text(&out);
        }
        assert!(
            text.contains("占位会话名"),
            "占位中央区没画出来 —— build_ui 收了 frame.restored 却没接上 \
             restored::show,实际画出来的文本: {text}"
        );
        assert!(
            text.contains("重连"),
            "占位中央区没有「重连」按钮 —— 恢复出来的标签就没有出路了,\
             实际画出来的文本: {text}"
        );
    }

    /// F37:点「重连」必须一路穿到 `UiActions::reconnect_tab`。上一条只证明
    /// 「画出来了」,这条证明「按下去有人接」—— 两者缺一,现象都是「按钮
    /// 在那儿,按了没反应」。
    ///
    /// 破坏性验证:把 `actions.reconnect_tab = restored::show(..)` 改成
    /// `let _ = restored::show(..)`。
    #[test]
    fn build_ui_clicking_reconnect_wires_through_to_actions_f37() {
        let frame = UiFrame {
            restored: Some(restored::RestoredView {
                tab_id: crate::shell::tabs::TabId(3),
                title: "占位会话名",
                panes: 2,
                dialing: false,
            }),
            restored_count: 1,
            ..base_frame()
        };
        let ctx = egui::Context::default();
        let mut ui_state = UiState::default();
        let mut out = None;
        for _ in 0..2 {
            let (o, _) = run_frame(&ctx, &mut ui_state, frame, egui::RawInput::default(), None);
            out = Some(o);
        }
        let pos = text_pos(&out.expect("至少跑过一帧"), "重连").expect("中央区里没有「重连」按钮");
        let mut input = egui::RawInput::default();
        for pressed in [true, false] {
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
        let (_, actions) = run_frame(&ctx, &mut ui_state, frame, input, None);
        assert_eq!(
            actions.reconnect_tab,
            Some(crate::shell::tabs::TabId(3)),
            "点了「重连」却没落进 UiActions —— app.rs 那侧永远收不到"
        );
    }

    /// 本帧画出来的、内容恰好等于 `label` 的那段文字的中心点。点按钮用。
    fn text_pos(out: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
        fn find(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, label)),
                egui::Shape::Text(ts) if ts.galley.text() == label => {
                    Some(ts.pos + ts.galley.size() / 2.0)
                }
                _ => None,
            }
        }
        out.shapes.iter().find_map(|cs| find(&cs.shape, label))
    }

    /// D1:光比对 `central_px` 的「不变」测不出「`build_ui` 干脆没调
    /// `files_panel::content`」这种漏接——不画东西的话,`available_rect()`
    /// 一样等于关闭态那个值(`CentralPanel` 只是铺满剩余区,不产生新的边界),
    /// 上一条测试反而会误判「通过」。这条走 `collect_text` 真的把
    /// `run_frame_content` 这一帧的形状树展平,断言两栏各自的文件名都被画
    /// 了出来——`Some(files_content)` 传进去之后,标签宿主那条渲染路径必须
    /// 真的被触达,而不只是「参数存在但没人用」。
    ///
    /// 破坏性验证:把 `build_ui` 里 `if let Some(files) = files_content { .. }`
    /// 整段删掉(等价于「接了参数但忘了接线」)——两个文件名都不会出现在
    /// 画出来的文本里,断言必须变红。
    #[test]
    fn build_ui_actually_draws_files_content_when_given_one() {
        let frame = UiFrame {
            connected: true,
            ..base_frame()
        };
        let mut panel = files_panel::PanelFrame {
            remote: crate::files::state::PaneState::new(mullion_ssh::sftp::RemotePath::from_bytes(
                b"/".to_vec(),
            )),
            local: crate::files::state::PaneState::new(mullion_ssh::sftp::RemotePath::from_bytes(
                b"/".to_vec(),
            )),
            bookmarks: Vec::new(),
            local_bookmarks: Vec::new(),
            session_bound: false,
            active_column: files_panel::PanelColumn::default(),
            clip: None,
            find: None,
            find_seq: 0,
        };
        fn entry(name: &[u8]) -> mullion_ssh::sftp::Entry {
            mullion_ssh::sftp::Entry {
                name: mullion_ssh::sftp::RemotePath::from_bytes(name.to_vec()),
                kind: mullion_ssh::sftp::EntryKind::File,
                size: 1024,
                mtime: 1_700_000_000,
                mode: 0o644,
                uid: 1000,
                gid: 1000,
                link_target: None,
            }
        }
        panel.remote.entries = vec![entry(b"remote-tab-only.txt")];
        panel.remote.load = crate::files::state::Load::Ready;
        panel.local.entries = vec![entry(b"local-tab-only.txt")];
        panel.local.load = crate::files::state::Load::Ready;

        let ctx = egui::Context::default();
        let mut ui_state = UiState::default();
        let mut text = String::new();
        for _ in 0..2 {
            let (out, _) = run_frame_content(
                &ctx,
                &mut ui_state,
                frame,
                egui::RawInput::default(),
                Some(&mut panel),
            );
            text = collect_text(&out);
        }

        assert!(
            text.contains("remote-tab-only.txt"),
            "远端栏没画出来 —— build_ui 传了 files_content 却没真的接上 \
             files_panel::content,实际画出来的文本: {text}"
        );
        assert!(
            text.contains("local-tab-only.txt"),
            "本地栏没画出来 —— build_ui 传了 files_content 却没真的接上 \
             files_panel::content,实际画出来的文本: {text}"
        );
    }

    /// N5:`install_cjk_font` 必须走 `FontData::from_static`(零拷贝 FontRef)。
    /// `from_owned` 在 epaint 0.30 里是 `bytes.clone()` 再复制一整份——
    /// msyh.ttc 约 19MB,双份 37.6MB,而编译、测试、渲染结果全部一样,
    /// 只有任务管理器看得出来。
    ///
    /// 只扫 `#[cfg(test)]` 之前的正文(测试模块自己会提到这两个名字,不切
    /// 的话本测试恒绿);按行跳过注释。
    /// 自证会变红:把 install_cjk_font 里的 from_static 改回 from_owned。
    #[test]
    fn the_cjk_font_is_installed_once() {
        let src = include_str!("mod.rs");
        let src = &src[..src.find("#[cfg(test)]").expect("mod.rs 应有测试模块")];
        let code_lines: Vec<&str> = src
            .lines()
            .map(str::trim_start)
            .filter(|l| !l.starts_with("//"))
            .collect();
        assert_eq!(
            code_lines
                .iter()
                .filter(|l| l.contains("FontData::from_owned"))
                .count(),
            0,
            "ui/mod.rs 正文不许用 FontData::from_owned——epaint 会把字体整份再复制一遍(+18.8MB)"
        );
        assert_eq!(
            code_lines
                .iter()
                .filter(|l| l.contains("FontData::from_static"))
                .count(),
            1,
            "install_cjk_font 必须恰好走一次 FontData::from_static(零拷贝)"
        );
    }
}
