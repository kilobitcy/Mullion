//! 文件面板的 egui 渲染(F50)。远端栏与本地栏共用这一套 —— 差别只有
//! 数据来源与「哪些操作可用」,不是两份代码(设计 D1)。
//!
//! **大目录用 `ScrollArea::show_rows` 虚拟滚动**(设计 D21):一次
//! `readdir` 全量取回,但每帧只画可见那几十行。两万项的目录不做这一步
//! 会直接把帧时间打穿(陷阱 T3 的同类)。

use egui::Ui;

use crate::files::clip::{ClipMode, RemoteClip};
use crate::files::state::{Load, PaneState};
use crate::files::{human_size, perm_string, SortKey};
use crate::theme::{self, Theme};
use crate::ui::annotate;
use mullion_ssh::sftp::EntryKind;

/// 用户在这一栏里做了什么。app 侧据此发异步请求。
#[derive(Debug, Clone, PartialEq)]
pub enum FileAction {
    /// 进这个目录(双击目录 / 跟随链接 / 点书签 / 点路径面包屑)。
    Goto(mullion_ssh::sftp::RemotePath),
    /// F131:用户在路径条里敲完回车的**原文**。故意不在面板里解析 ——
    /// `~` 要用远端登录目录展开,而那个值挂在 `TabContent` 上,面板不知道
    /// 也不该知道(同 `Reconnect` 不带参数的理由)。
    GotoInput(String),
    /// 回上一级。
    Up,
    /// 刷新当前目录。
    Refresh,
    /// 切隐藏文件显示。
    ToggleHidden,
    /// D2:请求**打开一个对话框**。真正的写操作要等用户在对话框里确认之后,
    /// 由 `UiActions::files_op` 发出 —— 右键点一下就把远端文件删了这种事
    /// 不该存在。
    Ask(FileAsk),
    /// D5:本地栏专属 —— 用系统文件管理器打开当前目录。
    OpenInExplorer,
    /// F52:把这一栏选中的东西传到对面那一栏(远端栏 = 下载,本地栏 = 上传)。
    /// **方向由发起的栏决定**,不需要额外参数 —— 调用方本来就知道自己是哪栏。
    Transfer,
    /// F53:用系统默认程序编辑**光标行**那个远端文件。
    ///
    /// 不带路径:跟 `FileAsk::Rename`/`Chmod` 一样走「光标行」这条既有约定,
    /// app 侧本来就要按光标行解析目标。双击那条路径会先把光标挪到被双击的
    /// 行上再发这个动作,所以两个入口拿到的是同一个目标。
    EditExternal,
    /// F53:在内置编辑器里编辑光标行。
    EditInline,
    /// F58:**另一栏**的东西拖过来松手了,收进来。
    ///
    /// 方向由收到这条动作的栏决定,跟 `Transfer` 正好相反 —— `Transfer` 是
    /// 「把我这栏选中的送出去」,`Drop` 是「把对面栏选中的收进来」。源永远是
    /// 另一栏的选中集(载荷里只带栏,见 `drag::DragFrom`)。
    Drop(crate::files::drag::Landing),
    /// F227:远端栏**栏内**拖放。`into` 是当前目录下那个目标子目录的名字,
    /// `mode` 是移动还是复制。
    ///
    /// **不是 `Drop`** —— 它走的是 F220 的粘贴流水线,不是传输通路
    /// (「把远端文件上传给它自己」会把文件清零,理由见 `drag::drop_intent`)。
    DropWithin {
        into: Vec<u8>,
        mode: crate::files::clip::ClipMode,
    },
    /// B3:这一栏所在的连接断了,用户按了「重连」。
    ///
    /// **不带参数**:重连的目标是「这个标签」,而标签是谁由 app 侧知道
    /// (面板本身不知道自己挂在哪个标签上)。两种宿主的语义不同,分派在
    /// app 侧做:SFTP 节点标签重建整条连接;终端标签的侧栏只重开
    /// sftp channel(SSH 本体断了是终端的事,侧栏不越权)。
    Reconnect,
    /// F139:把当前目录收进书签。`name` 由 UI 按路径末段算好 —— app 侧只管
    /// 落盘,不重复一遍命名规则。
    BookmarkAdd {
        path: String,
        name: String,
    },
    /// F139:取消收藏。按 `path` 相等匹配 —— 书签的身份就是路径(重名允许,
    /// 同路径不允许重复收藏)。
    BookmarkRemove {
        path: String,
    },
    /// F200:就地改名提交。**两条都是绝对路径**,在面板里用同一个 `cwd`
    /// 拼好 —— 不像 `GotoInput` 那样把原文丢给 app 侧解析:改名从开始编辑
    /// 到敲回车中间可能隔着好几秒,期间用户完全可能换了目录,app 侧再拿
    /// 「当前 cwd」去拼就是改另一个目录里的同名文件。
    ///
    /// 名字已经过 `files_dialog::validate_name`(挡 `/`、`.`、`..`、空)。
    Rename {
        from: mullion_ssh::sftp::RemotePath,
        to: mullion_ssh::sftp::RemotePath,
    },
    /// F219:请求进入就地新建态(右键菜单 / `Ctrl+N`)。
    /// 真正的写操作要等用户在那一行里敲完名字回车,由 `NewFile` 发出。
    BeginNewFile,
    /// F219:就地新建文件提交。**绝对路径**,在面板里用同一个 `cwd` 拼好 ——
    /// 理由与 `Rename` 逐字相同:从开始输入到敲回车中间用户完全可能换了
    /// 目录,app 侧再拿「当前 cwd」去拼就是在另一个目录里建文件。
    ///
    /// 名字已经过 `files_dialog::validate_name` 与「目录里没有同名」两道闸。
    NewFile(mullion_ssh::sftp::RemotePath),
    /// F226:请求进入就地**新建文件夹**态(右键菜单 / `Ctrl+Shift+N`)。
    /// 同 `BeginNewFile`,纯 UI 状态,不发任何请求。
    BeginNewDir,
    /// F226:就地新建文件夹提交。**绝对路径**,在面板里用同一个 `cwd` 拼好 ——
    /// 与 `NewFile` 同一条约定(拼在面板侧,app 侧只管发),理由见那一条。
    NewDir(mullion_ssh::sftp::RemotePath),
    /// F220:把选中集放进这个标签的远端剪贴板。
    ClipCopy,
    ClipCut,
    /// F220:粘到当前目录。剪贴板空时这一项是置灰的。
    ClipPaste,
    /// F250:把选中集的路径写进**系统剪贴板**(一行纯文本)。
    ///
    /// 跟 `ClipCopy` 完全是两回事 —— 那个放的是「待粘贴的文件」,粘到别的
    /// 目录会真的搬字节;这个放的是一行字,粘到哪儿都只是那行字。
    ///
    /// `relative = true` 时写成相对**当前分屏所在目录**(OSC 7 上报)的
    /// 写法。基准从哪来面板不知道也不该知道(同 `GotoInput` 里 `~` 的
    /// 理由):调用方按栏算好「能不能相对」传进 `menu_items_for`,真正的
    /// 相对化在 app 侧做。
    CopyPath {
        relative: bool,
    },
    /// F278:点了路径条上的放大镜。开搜索条;已经开着就关掉(同一颗按钮
    /// 两用,与侧栏开关同一种心智)。
    FindToggle,
    /// F278:在搜索框里按了回车。串是**原文**,匹配判据在 `files::find` 里,
    /// 起搜要拿当前目录当根 —— 而当前目录 app 侧本来就知道。
    FindStart(String),
    /// F278:用户按了取消(或 Esc)—— 停在原地,已经找到的结果留着。
    FindCancel,
    /// F278:关掉搜索条,回到普通列表。
    FindClose,
    /// F278:点中了一条搜索结果。**绝对路径**,由面板从 `Hit` 里直接取 ——
    /// 与 `Rename`/`NewFile` 同一条约定(路径在面板侧拼好),理由见那两条。
    FindPick {
        path: mullion_ssh::sftp::RemotePath,
        is_dir: bool,
    },
}

/// F139:画书签相关控件要的两样东西。
///
/// 合成一个结构体而不是给 `show` 再加一个参数:两者永远一起出现,
/// 而且分开传很容易在本地栏那个调用点只改一个(「列表给空、可编辑忘了关」
/// 会画出一个点得动但存不进任何地方的 ☆)。
#[derive(Clone, Copy)]
pub struct BookmarkView<'a> {
    /// 该会话已配的书签。
    pub list: &'a [mullion_store::Bookmark],
    /// 这个标签绑着一条会话记录(有 `SessionId`),收藏才有地方落盘。
    pub can_edit: bool,
    /// F301:**远端栏**的登录目录(SFTP `canonicalize(".")` 的结果,见
    /// `TabContent::sftp_home`)。书签 `~` / `~/…` 靠它解析,★ 判定与
    /// 「在主目录收藏存成 `~`」都要它。`None` = 还不知道(sftp 没开好)或
    /// 这是本地栏 —— 本地栏的主目录走 `local::home_dir_cached()`,不经这里。
    pub home: Option<&'a [u8]>,
}

impl BookmarkView<'_> {
    /// 「这一栏不关心书签」的视图。F154 之后**生产代码里没有调用方**了
    /// (本地栏也接上了真列表),只剩测试拿它当脚手架 —— 那些测试测的是
    /// 别的东西,不该被迫编一份书签列表出来。
    ///
    /// 别拿它去填新的生产调用点:`can_edit: false` 的症状是 ☆ 点不动,
    /// 而编译器一声不吭(这正是 F154 要修的那个 bug)。
    pub fn none() -> Self {
        Self {
            list: &[],
            can_edit: false,
            home: None,
        }
    }
}

/// 要打开哪个对话框。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileAsk {
    /// 重命名**光标行**(单目标)。
    Rename,
    /// 删除**选中集**(可多条)。
    Delete,
    /// 改**光标行**的权限(单目标)。
    Chmod,
}

/// 右键菜单里的一项。抽成枚举(而不是直接在渲染里写按钮)是为了让
/// 「哪些项该出现」能脱离 egui 单测 —— egui 的 `context_menu` 要一次
/// 右键 + 一帧才展开,在测试里驱动它又脆又慢,而「本地栏不许出现删除」
/// 恰恰是这一片最不能出错的一条。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuItem {
    Ask(FileAsk),
    OpenInExplorer,
    Refresh,
    Transfer,
    EditExternal,
    EditInline,
    /// F219:就地新建文件。**不是 `Ask`** —— 它不弹框,是让列表首行长出一个
    /// 输入框(同 F200 的改名)。
    NewFile,
    /// F226:就地新建**文件夹**。同 `NewFile`,不是 `Ask` —— 它不弹框。
    NewDir,
    /// F220:把选中集放进这个标签的远端剪贴板。
    ClipCopy,
    ClipCut,
    /// F220:粘到当前目录。剪贴板空时这一项是置灰的。
    ClipPaste,
    /// F250:复制**绝对**路径(纯文本)。两栏都有 —— 本地栏虽然不做写操作
    /// (D5),但「把这个文件的路径抄出去」跟改远端一点关系都没有。
    CopyAbsPath,
    /// F250:复制**相对**路径。只在远端栏 —— 基准是远端分屏 OSC 7 报的
    /// 目录,本地栏的文件相对它没有意义。
    CopyRelPath,
}

/// 右键那一刻的光标行。**只有「是不是普通文件」和大小** —— 那一刻手上
/// 只有 `Entry`,没有内容,所以「是不是二进制」在这里判不了
/// (D3-3:二进制留到读回内容之后判)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuTarget {
    /// 目录 / 链接 / 设备文件都不是。编辑只对普通文件成立。
    pub is_file: bool,
    pub size: u64,
}

/// F251:菜单的功能分档。**分隔线不单独占一项,而是由相邻两项的档位差异
/// 算出来**(见 [`separator_before`])。
///
/// 显式存一条「分隔线项」看着更直白,代价是必须另写一道「首尾折叠 + 连续
/// 合并」:菜单里哪些项出现是随光标行/剪贴板变的,只要有一档整档消失,那条
/// 线就会跑到开头、跑到结尾、或者跟另一条挨在一起。而那三种畸形编译得过、
/// 跑得过,**只有人眼看得出来**。改成从档位算,它们根本构造不出来。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuGroup {
    /// 把东西取过来 / 打开:下载、上传、编辑、在资源管理器中打开。
    Fetch,
    /// 剪贴板:复制、剪切、粘贴,以及 F250 的复制绝对/相对路径。
    Clip,
    /// 改**已有**的这一个:重命名、属性、删除。
    Modify,
    /// 造新的 / 重看一遍:新建文件夹、新建文件、刷新。
    Make,
}

/// 菜单里的一项。带 `disabled` 是因为「这个文件太大所以编不了」必须**说出来**:
/// 悄悄少一项,用户只会以为程序坏了(D3-2)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuEntry {
    pub label: &'static str,
    pub item: MenuItem,
    /// 置灰的理由。`None` = 可点。
    pub disabled: Option<&'static str>,
    /// F251:归哪一档。决定它前面画不画分隔线。
    pub group: MenuGroup,
    /// F251:行首的图标。`None` = 只留**等宽空位**,不是不缩进 ——
    /// 有图标的行文字被推右、没图标的顶格,一份菜单就成了锯齿。
    pub icon: Option<crate::ui::icon::Glyph>,
}

fn on(label: &'static str, item: MenuItem, group: MenuGroup) -> MenuEntry {
    MenuEntry {
        label,
        item,
        disabled: None,
        group,
        icon: None,
    }
}

impl MenuEntry {
    /// 给这一项挂个图标。链式而不是加参数:绝大多数项**没有**图标
    /// (共识:只给少数几个高频/高危的加,加满等于没加)。
    fn with(mut self, glyph: crate::ui::icon::Glyph) -> Self {
        self.icon = Some(glyph);
        self
    }

    /// 置灰并说明理由。`None` = 可点。参数是 `Option` 而不是 `bool + &str`,
    /// 是为了让调用处直接写 `(条件).then_some("理由")` —— 「灰」和「为什么灰」
    /// 分不开,分成两个参数就能写出「灰了但没理由」。
    fn grey(mut self, why: Option<&'static str>) -> Self {
        self.disabled = why;
        self
    }
}

/// F251:第 `i` 项**前面**要不要画一条分隔线。长度与 `items` 一致。
///
/// 判据只有一条:档位跟上一项不同。首项没有「上一项」,所以永远是 `false`
/// —— 菜单不会以一条横线开头。同理最后一项之后没有位置,也就不会收尾。
pub fn separator_before(items: &[MenuEntry]) -> Vec<bool> {
    items
        .iter()
        .enumerate()
        .map(|(i, e)| i > 0 && items[i - 1].group != e.group)
        .collect()
}

/// 这一栏此刻该有哪些右键菜单项。
///
/// - `column`:远端栏才有写操作(设计 D5:本地文件管理外包给资源管理器)。
/// - `target`:光标行。`None` 就不给单目标操作 ——
///   给一个点了没反应的菜单项比不给更让人困惑。
/// - `clip_ready`:这个标签的远端剪贴板里有东西没(F220)。空的时候
///   「粘贴」**置灰并说明理由**,不是消失 —— 悄悄少一项,用户只会以为
///   程序坏了(D3-2)。
/// - `rel_ready`:F250 —— 这一栏的东西能不能写成相对路径。判据由调用方
///   算(它才知道当前分屏报了哪个目录),不能不能就**置灰并说理由**,
///   同 `clip_ready` 那条口径。
///
///   置灰文案是**固定的**,不把算出来的基准目录嵌进去:`MenuEntry` 的两个
///   字段都是 `&'static str`,要嵌就得改成 `String`,让整份菜单每帧多几次
///   分配 —— 而用户从这句话里真正需要的只有「为什么灰」,不是「基准是谁」。
pub fn menu_items_for(
    column: PanelColumn,
    target: Option<MenuTarget>,
    clip_ready: bool,
    rel_ready: bool,
) -> Vec<MenuEntry> {
    use crate::ui::icon::Glyph;
    use MenuGroup::{Clip, Fetch, Make, Modify};
    let mut out: Vec<MenuEntry> = Vec::new();
    if column == PanelColumn::Remote {
        // —— Fetch:把它取过来 / 打开它 ——
        if let Some(tg) = target {
            out.push(on("下载到本地", MenuItem::Transfer, Fetch).with(Glyph::ArrowDown));
            // F53:只对普通文件出现。目录/链接上给一个「编辑」纯属误导。
            if tg.is_file {
                out.push(
                    on("用默认程序编辑", MenuItem::EditExternal, Fetch).grey(
                        (tg.size > crate::edit::EXTERNAL_LIMIT)
                            .then_some("文件太大,用「下载到本地」取回来再处理"),
                    ),
                );
                out.push(
                    on("在 Mullion 里编辑", MenuItem::EditInline, Fetch).grey(
                        (tg.size > crate::edit::INLINE_LIMIT)
                            .then_some("超过 1 MB,请用「用默认程序编辑」"),
                    ),
                );
            }
        }
        // —— Clip:剪贴板 ——
        if target.is_some() {
            out.push(on("复制", MenuItem::ClipCopy, Clip));
            out.push(on("剪切", MenuItem::ClipCut, Clip));
        }
        out.push(
            on("粘贴", MenuItem::ClipPaste, Clip)
                .grey((!clip_ready).then_some("剪贴板是空的 —— 先在远端栏复制或剪切")),
        );
        if target.is_some() {
            // F250:跟上面那两条只是名字像 —— 见 `MenuItem::CopyAbsPath`。
            out.push(on("复制绝对路径", MenuItem::CopyAbsPath, Clip));
            out.push(
                on("复制相对路径", MenuItem::CopyRelPath, Clip)
                    .grey((!rel_ready).then_some("当前分屏没报告它在哪个目录,或这一栏不在它下面")),
            );
        }
        // —— Modify:改这一个 ——
        if target.is_some() {
            // F200:**没有省略号** —— 省略号在这套界面里的意思是「会弹个框」
            // (「新建文件夹…」「删除…」都弹),而改名现在是就地编辑。
            out.push(on("重命名", MenuItem::Ask(FileAsk::Rename), Modify));
            out.push(on("属性(权限)…", MenuItem::Ask(FileAsk::Chmod), Modify));
            out.push(on("删除…", MenuItem::Ask(FileAsk::Delete), Modify).with(Glyph::Cross));
        }
        // —— Make:造新的 ——
        out.push(on("新建文件夹", MenuItem::NewDir, Make).with(Glyph::Project));
        out.push(on("新建文件", MenuItem::NewFile, Make));
    } else {
        if target.is_some() {
            out.push(on("上传到远端", MenuItem::Transfer, Fetch).with(Glyph::ArrowUp));
        }
        out.push(on("在资源管理器中打开", MenuItem::OpenInExplorer, Fetch));
        if target.is_some() {
            // F250:本地栏只给绝对路径 —— 相对的基准是远端分屏报的目录,
            // 本机文件相对它没有意义(L1)。
            out.push(on("复制绝对路径", MenuItem::CopyAbsPath, Clip));
        }
    }
    out.push(on("刷新", MenuItem::Refresh, Make).with(Glyph::Refresh));
    out
}

impl MenuItem {
    fn into_action(self) -> FileAction {
        match self {
            MenuItem::Ask(a) => FileAction::Ask(a),
            MenuItem::OpenInExplorer => FileAction::OpenInExplorer,
            MenuItem::Refresh => FileAction::Refresh,
            MenuItem::Transfer => FileAction::Transfer,
            MenuItem::EditExternal => FileAction::EditExternal,
            MenuItem::EditInline => FileAction::EditInline,
            MenuItem::NewFile => FileAction::BeginNewFile,
            MenuItem::NewDir => FileAction::BeginNewDir,
            MenuItem::ClipCopy => FileAction::ClipCopy,
            MenuItem::ClipCut => FileAction::ClipCut,
            MenuItem::ClipPaste => FileAction::ClipPaste,
            MenuItem::CopyAbsPath => FileAction::CopyPath { relative: false },
            MenuItem::CopyRelPath => FileAction::CopyPath { relative: true },
        }
    }
}

/// 画一份右键菜单的内容。背景和每一行各挂一份(见 `show` 里的说明),
/// 抽出来免得两处的菜单项悄悄长得不一样。
fn menu_body(
    ui: &mut Ui,
    id: &str,
    column: PanelColumn,
    target: Option<MenuTarget>,
    clip_ready: bool,
    rel_ready: bool,
    hit: &mut Option<MenuItem>,
) {
    annotate::mark(ui.ctx(), format!("文件面板/{id}/右键菜单"), ui.max_rect());
    let items = menu_items_for(column, target, clip_ready, rel_ready);
    let lines = separator_before(&items);
    // F251:图标不进按钮的文本,而是画进按钮**左内边距**里 —— 先量下原值
    // (它决定图标画在哪),再把整份菜单的左内边距撑开一格图标的宽度。
    //
    // 这么绕是因为 egui 的 `Button` 只吃文本:想同时有图标和文字,要么找一
    // 张纹理(我们的图标是 epaint 直接画的,没有纹理),要么自己手写一行 ——
    // 而手写 clickable 行在这个项目里已经栽过两次「右半边点不中」。撑内边距
    // 则把命中区、hover 高亮、禁用态全留给 `Button` 自己。
    //
    // 顺带解决「等宽空位」:整份菜单的左内边距是**同一个值**,没图标的行
    // 那一格就是空的,文字左缘照样对齐。
    let pad = ui.spacing().button_padding;
    let cell = ui.spacing().interact_size.y * 0.75;
    ui.spacing_mut().button_padding.x = pad.x * 2.0 + cell;
    // F342:标签一律不折行,菜单宽度跟着最长那条走。默认的 `Wrap` 在菜单首帧
    // 按「当时能用的宽度」排字 —— 左内边距被撑大一格图标之后,侧栏又窄,
    // 「用默认程序编辑」「在 Mullion 里编辑」偶发被折成两行(时有时无,
    // 取决于首帧可用宽度)。
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
    for (e, &line) in items.iter().zip(&lines) {
        if line {
            ui.separator();
        }
        let resp = match e.disabled {
            // 置灰项仍然画出来,并且把理由挂成 hover —— 灰着不说话等于没说。
            Some(why) => ui
                .add_enabled(false, egui::Button::new(e.label))
                .on_disabled_hover_text(why),
            None => {
                let r = ui.button(e.label);
                if r.clicked() {
                    *hit = Some(e.item);
                    ui.close_menu();
                }
                r
            }
        };
        if let Some(g) = e.icon {
            // 灰项的图标也得跟着灰:图标照常亮着的话,这一行看上去像半启用。
            let color = if e.disabled.is_some() {
                ui.visuals().weak_text_color()
            } else {
                ui.visuals().text_color()
            };
            let at = egui::Rect::from_center_size(
                egui::pos2(resp.rect.left() + pad.x + cell * 0.5, resp.rect.center().y),
                egui::Vec2::splat(cell),
            );
            ui.painter().extend(crate::ui::icon::shapes(
                at,
                g,
                egui::Stroke::new(1.2, color),
            ));
        }
    }
}

/// 把一行折成右键菜单要看的那两个事实。
fn menu_target(e: &mullion_ssh::sftp::Entry) -> MenuTarget {
    MenuTarget {
        // `is_operable()` 而不是 `is_utf8()`:名字送不上线的行,任何
        // 单目标操作都做不了(D1 定的 UI 闸门)。
        is_file: e.kind == EntryKind::File && e.name.is_operable(),
        size: e.size,
    }
}

/// 列宽的默认值。用户可以拖(F135),拖出来的值放在 `ColWidths` 里;
/// 这几个常量只负责给出「第一次打开时长什么样」。
const W_SIZE: f32 = 78.0;
const W_MTIME: f32 = 132.0;
const W_PERM: f32 = 86.0;
/// 属主列(`用户名:组名`)。
///
/// D2 原本定的是 `uid:gid` 加 92pt —— 理由是「名字在 SFTP 协议层拿不到,
/// 不为此去 exec」(设计 D21)。**F142 推翻了 D21 的后半句**:用户要看名字,
/// 于是列完目录后按需批量问一次 `getent`(`files::owners`)。前半句仍然成立,
/// 这也正是必须额外跑一条命令的原因。
///
/// 宽度随之从 92 放到 120:`deploy:docker` 这种两段名字在 92pt 下会被截成
/// `deploy:doc…`,而属主列**截了就等于没有**(看不出是谁)。用户仍可拖
/// (F135)。
const W_OWNER: f32 = 120.0;
const ROW_H: f32 = 22.0;
/// D1:图标格子的边长 + 它和名称之间的空隙。
const W_ICON: f32 = 16.0;
const ICON_GAP: f32 = 4.0;
/// 图标格子的左内边距。**单一定义源**——`icon_rect()` 用它摆图标,
/// `name_start_x_offset()` 用它算名称起点该让到哪。复核挖出的坑:曾经
/// 这个 `4.0` 散落在 `row()` 里构造 `icon_rect`、`name_start_x_offset()`、
/// 以及测试里**独立重建**的 `icon_rect` 三处——测试拿自己重建的矩形去比,
/// 生产代码里的那一份改错了照样测不出来。
const ICON_LEFT_PAD: f32 = 4.0;

/// 图标格子(相对 `row_rect` 摆放)。`row()` 和测试都调这个,不各自重建
/// ——理由见 `ICON_LEFT_PAD` 的文档注释。
fn icon_rect(row_rect: egui::Rect) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(
            row_rect.left() + ICON_LEFT_PAD,
            row_rect.center().y - W_ICON * 0.5,
        ),
        egui::vec2(W_ICON, W_ICON),
    )
}

/// 名称文字的起点 x(相对 `rect.left()` 的偏移)。抽成纯函数只为了能脱离
/// egui 单测(见 `tests::name_start_clears_the_icon_cell`)——图标格子从
/// `rect.left() + ICON_LEFT_PAD` 起、宽 `W_ICON`,名称必须让在它右边,
/// 否则名字会压在图标上面。
fn name_start_x_offset() -> f32 {
    ICON_LEFT_PAD + W_ICON + ICON_GAP
}

/// 五列的当前宽度(point)。**名称列的宽度含图标格** —— 沿用列头
/// 「图标 + 名称 = 一个合并区域」的既有语义,不额外记一份图标宽。
///
/// 放 `ui::UiState`(全局一份,远端/本地/所有标签共用),**不落盘**:
/// 拖列宽是个随手调整,不值得为它动 store schema(设计 D2)。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColWidths {
    pub name: f32,
    pub size: f32,
    pub mtime: f32,
    pub perm: f32,
    pub owner: f32,
    /// 名称列右边那几列的从左到右顺序(用户可拖列头换位)。名称列恒在最左
    /// (图标格 / 改名框 / 选中色条都以行左边界为锚),不参与换位。
    /// 本地栏没有属主列,`col_lefts` 会把它滤掉。
    pub order: [SortKey; 4],
}

/// 可换位的四列的默认顺序。
const DEFAULT_ORDER: [SortKey; 4] = [SortKey::Size, SortKey::Mtime, SortKey::Perm, SortKey::Owner];

impl Default for ColWidths {
    /// 名称列 220:比旧模型在默认侧栏(360px)下算出来的 130 宽不少,
    /// 代价是一打开就是横向滚动状态 —— 这是设计 D1 明确接受的取舍
    /// (五列恒在 > 一眼看全)。不满意改这一行就行。
    fn default() -> Self {
        Self {
            name: 220.0,
            size: W_SIZE,
            mtime: W_MTIME,
            perm: W_PERM,
            owner: W_OWNER,
            order: DEFAULT_ORDER,
        }
    }
}

/// 列 → 宽度字段序号(`col_min` / `col_w_mut` 认的是这个固定序号,与当前
/// 显示顺序无关)。
fn canon_index(k: SortKey) -> usize {
    match k {
        SortKey::Name => 0,
        SortKey::Size => 1,
        SortKey::Mtime => 2,
        SortKey::Perm => 3,
        SortKey::Owner => 4,
    }
}

/// 把 `from` 列挪到 `to` 列当前的位置(其余列顺势让位)。
fn move_column(order: &mut [SortKey; 4], from: SortKey, to: SortKey) {
    let (Some(f), Some(t)) = (
        order.iter().position(|k| *k == from),
        order.iter().position(|k| *k == to),
    ) else {
        return;
    };
    let k = order[f];
    if f < t {
        order.copy_within(f + 1..=t, f);
    } else {
        order.copy_within(t..f, t + 1);
    }
    order[t] = k;
}

/// 指针横坐标(相对行左边界)落在哪一列上 —— 换位的落点。落在名称列或
/// 最左之外取第一个可换位列,超出最右取最后一个。
fn drop_target(lay: &[(&'static str, SortKey, f32, f32)], x: f32) -> Option<SortKey> {
    let movable: Vec<_> = lay.iter().filter(|c| c.1 != SortKey::Name).collect();
    movable
        .iter()
        .find(|(_, _, left, w)| x < left + w)
        .or(movable.last())
        .map(|c| c.1)
}

/// 列序号 → 最小宽度。名称列要放得下图标格 + 几个字;其余列至少要能
/// 放下被截断后的标题(一个字 + 省略号)。
fn col_min(i: usize) -> f32 {
    if i == 0 {
        80.0
    } else {
        48.0
    }
}

/// 列宽上限。拖到几千 px 不会崩,但滚动条会退化成一条几乎抓不住的细线。
const COL_MAX: f32 = 800.0;

/// 列序号 → 可变引用。拖拽热区按序号改宽度,`match` 只写这一份 ——
/// 散成五处 `if i == 0 { .. } else if ..` 的话,加一列必漏一处。
fn col_w_mut(c: &mut ColWidths, i: usize) -> &mut f32 {
    match i {
        0 => &mut c.name,
        1 => &mut c.size,
        2 => &mut c.mtime,
        3 => &mut c.perm,
        _ => &mut c.owner,
    }
}

/// **列布局的唯一真值来源**:`(标签, SortKey, 左边界, 宽度)`,
/// 左边界从 0 起算(相对行/列头的左边界)。
///
/// 列头(`header_at`)和行体(`row`)调的是同一份 —— 旧模型里两边各自
/// 累加、靠一条对齐测试守着不许分家,现在坐标同源,分家在物理上不可能
/// 发生。**不许在别处再写一遍这个累加。**
///
/// F146:**本地栏没有属主列**,所以列数按栏走(远端 5、本地 4)。
/// `files/local.rs` 构造 `Entry` 时 uid/gid 恒填 0,那一列在数据源头上
/// 就不存在。判据按栏静态、不按数据 —— 理由见
/// `tests::the_local_column_has_no_owner_column_but_the_remote_one_does`。
fn col_lefts(c: &ColWidths, column: PanelColumn) -> Vec<(&'static str, SortKey, f32, f32)> {
    let mut specs: Vec<(&'static str, SortKey, f32)> = vec![("名称", SortKey::Name, c.name)];
    for k in c.order {
        match k {
            SortKey::Size => specs.push(("大小", k, c.size)),
            SortKey::Mtime => specs.push(("修改时间", k, c.mtime)),
            SortKey::Perm => specs.push(("权限", k, c.perm)),
            SortKey::Owner if column == PanelColumn::Remote => specs.push(("属主", k, c.owner)),
            _ => {}
        }
    }
    let mut out = Vec::with_capacity(specs.len());
    let mut x = 0.0;
    for (label, key, w) in specs {
        out.push((label, key, x, w));
        x += w;
    }
    out
}

/// 内容总宽 = 各列之和。视口比它窄就出横向滚动条(F136)。
///
/// 必须跟 `col_lefts` 走同一份列表 —— 各写一遍的话本地栏会多出一整列宽
/// 的空白可滚区域,横向滚动条比内容还长。
fn content_w(c: &ColWidths, column: PanelColumn) -> f32 {
    col_lefts(c, column).iter().map(|(_, _, _, w)| w).sum()
}

/// 路径条只读态那块的 id。**必须是稳定的** ——「点得中路径条」是 F131 唯一
/// 的入口,而 egui 自动分配的 id 在测试里只能靠猜坐标。按栏分:两栏各一条。
fn path_label_id(id: &str) -> egui::Id {
    egui::Id::new(("files-path-label", id))
}

/// 编辑框自己的 id。同上。
fn path_edit_id(id: &str) -> egui::Id {
    egui::Id::new(("files-path-edit", id))
}

/// F278:搜索框自己的 id。
///
/// **必须掺 `generation`**,理由与 `scroll_id_salt` 那段长注释一字不差:
/// `id` 全仓库只有 `"远端"`/`"本地"` 两个字面值,不掺世代号的话两个标签的
/// 搜索框共用同一个持久化 `Id`,egui 存在 `Id` 上的光标位置/选区会从上一个
/// 标签漏到下一个标签(切回来时光标落在别处)。
fn find_edit_id(id: &str, generation: u64) -> egui::Id {
    egui::Id::new(("files-find-edit", id, generation))
}

/// F278:回车/「搜索」/「重新搜索」三处入口共用的防抖判据 —— 输入框里的
/// 原始文本收拢成「要不要发 `FindStart`,发的话发哪个词」。
///
/// **必须抽出来给三处共用,不能各自写一遍 `trim().is_empty()`**:三份文本
/// 相同不代表逻辑联动,改判据时漏改一处、或者哪次重构删错了一处的判断,
/// 编译照样过、其余两处的测试照样绿 —— 唯一测得出来的办法是三处入口都调
/// 同一个函数,对这一个函数下断言。
///
/// 空串(或全是空白)不起搜:`find::matches` 对空查询恒不命中,发出去就是
/// 白爬一整棵树(最多 2000 次网络往返)。
fn find_query_to_start(buf: &str) -> Option<String> {
    let q = buf.trim().to_string();
    if q.is_empty() {
        None
    } else {
        Some(q)
    }
}

/// F278:搜索条上那句进度/结论。
///
/// **四种收场各说各的话**(`find::Stop` 的四档):「翻完了,没找到」和
/// 「翻了 2000 个目录还没翻完」对用户的含义相反 —— 混成一句「没有结果」
/// 会让他以为文件不存在,而它可能就在第 2001 个目录里。
///
/// 写成收 `&Walk` 的自由函数:这条判据是纯文本,挂在渲染函数里的话就再也
/// 没法单测了,而「哪种收场说哪句话」正是最容易写反的地方。
pub fn find_progress_text(w: &crate::files::find::Walk) -> String {
    use crate::files::find::Stop;
    let n = w.hits().len();
    let d = w.visited();
    let skipped = if w.skipped() > 0 {
        format!(",{} 个目录没权限读", w.skipped())
    } else {
        String::new()
    };
    match w.status() {
        None => format!("正在搜索…已找到 {n} 个,已翻 {d} 个目录{skipped}"),
        Some(Stop::Exhausted) if n == 0 => format!("没有找到(翻了 {d} 个目录{skipped})"),
        Some(Stop::Exhausted) => format!("找到 {n} 个(翻了 {d} 个目录{skipped})"),
        Some(Stop::HitCap) => format!(
            "已达 {} 个结果上限,结果可能不全 —— 换个更长的关键词试试{skipped}",
            crate::files::find::MAX_HITS
        ),
        Some(Stop::DirCap) => format!(
            "已翻 {} 个目录到上限,结果可能不全 —— 换个更深的目录再搜{skipped}",
            crate::files::find::MAX_DIRS
        ),
        Some(Stop::Canceled) => format!("已取消,当时已找到 {n} 个{skipped}"),
    }
}

/// F200:就地改名那个输入框的 id。**每栏一个固定 id,不掺行名**:
/// 同一时刻一栏里最多只有一行在改名,而掺了行名的话 egui 会把它当成
/// 另一个部件 —— 改名途中列表重排(点了列头 / 自动刷新)会让输入框
/// 连同键盘焦点一起消失。
fn rename_edit_id(id: &str) -> egui::Id {
    egui::Id::new(("files-rename-edit", id))
}

/// F219:新建输入框的 egui id。与 `rename_edit_id` 分开 —— 同 id 的两个
/// `TextEdit` 会共享 egui 的 `TextEditState`(选区/光标位置),互相把对方的
/// 选区改掉。
fn new_edit_id(id: &str) -> egui::Id {
    egui::Id::new(("files-new", id))
}

/// F201:让 `id` 那个编辑框下一帧一进来就整条选中。
///
/// 路径条这个框的用途几乎全是「整条换掉」,而不是「在中间改一个字」——
/// 不全选的话光标停在末尾,用户得先按住退格删掉三四十个字符。
///
/// 只在**进入编辑态那一刻**调一次。每帧调的话用户拖出来的选区会被反复
/// 覆盖,鼠标一放开就跳回全选,框里根本选不中任何一段。
fn select_all(ctx: &egui::Context, id: egui::Id, len: usize) {
    use egui::text::{CCursor, CCursorRange};
    let mut s = egui::text_edit::TextEditState::default();
    s.cursor
        .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(len))));
    s.store(ctx, id);
}

/// F131:退出编辑态。`commit` = 这一下是回车(要跳),否则是 Esc / 失焦
/// (丢弃)。返回要发出去的动作。
///
/// **默认丢弃**:失焦最常见的原因是用户去点了别处,那不是「确认」。
fn finish_path_edit(state: &mut PaneState, commit: bool) -> Option<FileAction> {
    let buf = state.path_edit.take()?;
    commit.then_some(FileAction::GotoInput(buf))
}

/// F139:新书签的默认名 = 路径末段。
///
/// 根目录没有末段,回退成 `/` —— 空名字虽然 store 允许(界面会回退显示
/// 整条路径),但那会让下拉里冒出一条 `/`……的长路径,不如直接给个 `/`。
fn bookmark_default_name(path: &str) -> String {
    match path.trim_end_matches('/').rsplit('/').next() {
        Some(seg) if !seg.is_empty() => seg.to_owned(),
        _ => "/".to_owned(),
    }
}

/// F301:这条书签此刻指向哪里。只对 `~` 开头的解析;其余原样 —— 字面比较
/// 是既有行为,解析普通路径会把 `/a/../b` 这类写法悄悄规整掉,改变 ★ 语义。
/// 解析不出来(`~` 但主目录未知)= `None`,★ 判定当作不匹配。
fn bookmark_target(
    column: PanelColumn,
    raw: &str,
    cwd: &mullion_ssh::sftp::RemotePath,
    remote_home: Option<&[u8]>,
) -> Option<String> {
    if !raw.starts_with('~') {
        return Some(raw.to_owned());
    }
    let p = match column {
        PanelColumn::Remote => {
            crate::files::path_input::resolve_remote_input(raw, cwd, remote_home)
        }
        PanelColumn::Local => crate::files::path_input::resolve_local_input(
            raw,
            cwd,
            crate::files::local::home_dir_cached(),
        ),
    }?;
    Some(p.display().to_string())
}

/// F301:这一栏的主目录(显示形),用于「在主目录收藏存成 `~`」。
fn column_home(column: PanelColumn, remote_home: Option<&[u8]>) -> Option<String> {
    match column {
        PanelColumn::Remote => remote_home.map(|h| String::from_utf8_lossy(h).into_owned()),
        PanelColumn::Local => {
            crate::files::local::home_dir_cached().map(|h| h.display().to_string())
        }
    }
}

/// 把主目录前缀折叠成 `~`:`home` → `~`,`home/sub` → `~/sub`,其余原样。
/// 只按路径分量边界匹配(`/home/ab` 不算在 `/home/a` 之下);主目录未知 / 是 `/`
/// 时不折叠。显示、收藏保存、路径条编辑初值共用这一个口径,解析仍走既有
/// `resolve_*_input`。
fn tilde_form(path: &str, home: Option<&str>) -> String {
    let Some(h) = home
        .map(|h| h.trim_end_matches('/'))
        .filter(|h| !h.is_empty())
    else {
        return path.to_owned();
    };
    if path == h {
        return "~".to_owned();
    }
    match path.strip_prefix(h) {
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_owned(),
    }
}

/// `ScrollArea` 持久化 id 的拼装,抽成纯函数只为了能脱离 egui 单测
/// (见 `tests::scroll_id_salt_differs_by_generation`)。
///
/// **`id` 单独不够**:`id` 只有 `"远端"`/`"本地"` 两个取值,跟哪个标签
/// 无关。`egui::Context` 整窗口只建一次、跨标签切换复用,`ScrollArea::
/// id_salt` 最终落到 `ui.id.with(salt)`(`egui-0.30.0` `scroll_area.rs`);
/// `sidebar()`/`content()` 各自的根 `ui.id`(`SidePanel::right("files")`/
/// `CentralPanel` 的 viewport id)对同一种宿主而言是恒定的,不随标签变——
/// 光靠 `id` 两个标签的同一栏会撞出同一个持久化 `Id`,A 标签滚过的偏移量
/// 直接被 B 标签继承。掺进 `generation`(S1 路由键,`App::next_ws_generation`
/// 单调递增、标签一多就必然互不相同)才能让每个标签自己的滚动位置独立。
fn scroll_id_salt(id: &str, generation: u64) -> String {
    format!("files-{generation}-{id}")
}

/// F220:剪切源要画淡的那批**末段名字**。抽成纯函数只为了能脱离 egui
/// 单测(同 `scroll_id_salt` 的理由)——原来这段逻辑埋在 `show()` 里,
/// 复核挖出「删掉 `row()` 里的 `dimmed` 分支,`cargo test --workspace`
/// 全绿」,得先能单独测这份算法本身。
///
/// - `clip.mode == Cut` 才有值,`Copy` 恒空集(复制的源行不该变淡)。
/// - **只在远端栏算**(D5:剪贴板只在远端出现),本地栏恒空集,不会被
///   同名文件误伤。
/// - **逐条比较父目录 == `cwd`**,不是整批信一个目录(代码质量复核挖出
///   的缺口):剪贴板里的路径可能横跨好几个目录被攒下(今天调用方总是
///   一批同目录选中项,但那是调用方的巧合,不是这份函数能假设的前提 ——
///   本切片已经吃过一次「隐含前提不成立就静默失效」的亏,见 `mullion-ssh`
///   那道覆盖闸的尾斜杠)。在 `/a` 剪切 `foo` 后切到 `/b`,`/b` 里那个从没
///   被剪切过的 `foo` 不该被画淡——那是谎报「已剪走待落地」的假信号。
///
/// 末段名字复用 `clip::last_segment`(权威定义处,`unique_name`/
/// `conflicts`/`plan_paste` 都靠它),不在这里另拷一份。
fn cut_names_for(
    clip: Option<&RemoteClip>,
    column: PanelColumn,
    cwd: &mullion_ssh::sftp::RemotePath,
) -> std::collections::BTreeSet<Vec<u8>> {
    if column != PanelColumn::Remote {
        return std::collections::BTreeSet::new();
    }
    clip.filter(|c| c.mode == ClipMode::Cut)
        .map(|c| {
            c.items
                .iter()
                .filter(|(p, _)| &p.parent() == cwd)
                .map(|(p, _)| crate::files::clip::last_segment(p))
                .collect()
        })
        .unwrap_or_default()
}

/// 画一栏。返回本帧的动作(至多一个 —— 一帧里用户点不了两下)。
///
/// `generation`:调用方(`sidebar`/`content`)所属那个标签的世代号,只用来
/// 拼 `ScrollArea` 的持久化 id(见 `scroll_id_salt`),不参与任何业务判断。
///
/// `column`:这是远端栏还是本地栏。**只用来决定右键菜单里有哪些项**
/// (D5:写操作只在远端栏)。不复用 `id` 那个字符串做判据 —— 拿显示用的
/// 中文标签当权限开关,哪天有人把 `"远端"` 改成 `"服务器"`,本地栏就会
/// 长出一个删除远端文件的菜单。
///
/// `focused`:F6/Tab 换焦点(设计 D23,代码复核挖出的可达性缺口)——这一栏
/// 此刻是不是键盘真正落点的那一栏。`true` 才画边框,调用方(`sidebar`/
/// `content`)已经把「面板本身有没有键盘焦点」与「`active_column` 是不是
/// 这一栏」两个条件都算进去了,这里不用再判。
///
/// `drop_in`:F52 —— 此刻从资源管理器往窗口里拖着几个文件。调用方只给
/// **远端栏**传非零值(本地栏恒 `0`):拖进来的东西一律上传,本地栏收下
/// 只会是「把本地文件复制到本地」,那是资源管理器自己的事(D5)。
///
/// `clip`:F220 —— 这个标签的远端剪贴板(挂在 `PanelFrame` 上,per-tab)。
/// 只用来算「粘贴」置不置灰、以及剪切源行要不要画淡,本地栏传的这份
/// 与远端栏共用同一个值也无妨 —— 本地栏压根不画剪贴板相关的项/效果。
#[allow(clippy::too_many_arguments)] // 跟 session_manager 那批 egui 渲染函数同款,一帧要画的东西天然多
pub fn show(
    ui: &mut Ui,
    t: &Theme,
    id: &str,
    generation: u64,
    column: PanelColumn,
    state: &mut PaneState,
    focused: bool,
    bookmarks: BookmarkView<'_>,
    drop_in: usize,
    cols: &mut ColWidths,
    clip: Option<&RemoteClip>,
    rel_base: Option<&[u8]>,
    find: Option<&mut Option<Find>>,
) -> Option<FileAction> {
    let mut action = None;
    let clip_ready = clip.is_some();
    // F278:本地栏恒 `None`(范围决策:本切片只做远端栏)。用 `Option<&mut _>`
    // 而不是在函数体里 `if column == Remote` —— 本地栏压根传不进来,
    // 漏判一处也不会静默出现一个点了没反应的放大镜。
    let mut find = find.and_then(|s| s.as_mut());
    // F278:这一帧要不要用搜索结果**取代**文件列表。**算一次给两处用**
    // (下面右键菜单的门 + 结果列表那条早退):两处各写一遍判据的话,改了
    // 一处就会出现「列表已经被结果取代、右键菜单却还挂着」这个组合 ——
    // 而那个组合会把用户送进一个画不出来却吃着全窗口键盘的就地编辑态
    // (详见下面那道门上的注释)。
    let showing_hits = find.as_ref().is_some_and(|f| f.walk.is_some());
    // F250:判据是「**这一栏的当前目录**在不在基准之下」,不是逐条比选中项。
    // 两者等价(选中项一律是 `cwd.join(单段名字)`,见 `delete_targets`),而
    // 这一份是 O(路径长度)、每帧算得起 —— 逐条比要遍历整个 `entries`,
    // 两万项的目录里每帧来一遍正是陷阱 T3 那类。
    let rel_ready = rel_base
        .is_some_and(|b| crate::files::copy_path::relative_to(b, state.cwd.as_bytes()).is_some());
    annotate::mark(ui.ctx(), format!("文件面板/{id}"), ui.max_rect());
    // 焦点在场才画——常亮等于没有信息量(协调者复核 #2)。颜色取既有语义色
    // `t.accent`(选中态同款),不新造色值(UI 视觉规格已冻结,见 spec §4.6)。
    //
    // F206:线宽/圆角改走 `theme::focus_ring` 一个出口 —— 从前这里是
    // 2 点圆角框、pane 那边是 1 点直角线,同一个语义两种长相。下面那两处
    // 也画整栏描边,但**语义不同**(拖放落点,不是焦点),故意留粗留圆角:
    // 两者能同时出现,长得一样的话用户分不出「键盘归我」和「松手会落这儿」。
    //
    // F261:框画在**扩出去一圈**的矩形上(`FOCUS_RING_GAP`),不贴着内容。
    // 借的是宿主 `shrink2(column_pad())` 让出来的那圈留白 —— 布局预算
    // (`ui.max_rect()`)一点没动,内容位置和列宽预算因此零损失。
    if focused {
        ui.painter().rect_stroke(
            ui.max_rect().expand(theme::FOCUS_RING_GAP),
            theme::FOCUS_RING_ROUNDING,
            theme::focus_ring(t),
        );
    }

    // 整栏背景的右键菜单:空白处右键也要能「新建文件夹」/「刷新」——
    // 那是用户在一个空目录里唯一的入口。
    //
    // **必须注册在所有内容之前**:egui 同层内后注册的部件压在先注册的上面,
    // 挂到栏尾会把整栏罩住,书签按钮和行的左键点击全被它吃掉
    // (`clicking_a_bookmark_dispatches_goto_to_its_path` 逮到过这一版)。
    let mut menu_hit = None;
    let bg_target = state
        .cursor
        .as_ref()
        .and_then(|c| state.entries.iter().find(|e| e.name == *c))
        .map(menu_target);
    let bg = ui.interact(
        ui.max_rect(),
        ui.id().with(("files-bg-menu", id, generation)),
        egui::Sense::click(),
    );
    // F278:**正在展示搜索结果时不挂右键菜单。**
    //
    // 结果列表把文件列表整个取代掉(下面那条 `return action;`),于是
    // `rename_row`/`name_edit_row` 的渲染这一帧压根到不了;而
    // `begin_rename`/`begin_new_file`/`begin_new_dir` 只看 `PaneState` 自己
    // 的字段,对「这一帧在展示搜索结果」一无所知,照样会把 `rename_edit`/
    // `new_edit` 置上。后果是 `Modal::FilesRename`/`FilesNewName` 判成真、
    // `modal_open()` 把整窗口键盘交给 egui,而 egui 里根本没有那个 `TextEdit`
    // 部件 —— 键全部掉地上,连终端都收不到,屏幕上却什么都没变化。
    // T8 家族:无任何线索、无自愈路径。
    //
    // **挡整个菜单而不是挑那三项**:spec 的范围决策本来就是「不在搜索结果
    // 里做写操作」,挑着挡等于又建一张列举表,加一档就漏一档(本项目已经
    // 为这个形状付过三次代价)。
    //
    // **只跳过菜单,`bg` 本身照常 interact**:下面的拖拽描边要用它的
    // `contains_pointer()`。
    if !showing_hits {
        bg.context_menu(|ui| {
            menu_body(
                ui,
                id,
                column,
                bg_target,
                clip_ready,
                rel_ready,
                &mut menu_hit,
            )
        });
    }
    // F58:对面栏正拖着东西过来 —— 整栏描边,让「松手会传到这儿」在松手
    // **之前**就看得见。判据是「载荷来自另一栏」而不是「有载荷」:同栏内
    // 拖不成立(`drag::drop_target`),给它描边等于承诺一个不会发生的动作。
    let incoming = egui::DragAndDrop::payload::<crate::files::drag::DragFrom>(ui.ctx())
        .filter(|f| f.0 != column)
        .is_some();
    // F151:本栏正被拖 —— 在指针旁画一个跟随的小胶囊。
    //
    // 判据是「载荷来自**本栏**」:两栏都会走到这里,不区分的话同一次拖拽
    // 会被画两遍(两个胶囊叠在一起,边缘毛糙)。
    //
    // 画在 `Order::Tooltip` 层:那是 egui 里唯一保证压在所有 panel 之上的
    // 常规层,画在当前 `ui` 的 painter 上会被另一栏的背景盖掉。
    let outgoing = egui::DragAndDrop::payload::<crate::files::drag::DragFrom>(ui.ctx())
        .is_some_and(|f| f.0 == column);
    if incoming && bg.contains_pointer() {
        ui.painter().rect_stroke(
            ui.max_rect(),
            egui::Rounding::same(4.0),
            egui::Stroke::new(2.0, theme::c32(t.accent)),
        );
    }
    // F52:资源管理器里正拖着文件悬在窗口上。整栏描边 + **明写落点**。
    //
    // 落点不看指针在哪:winit 0.30 的 `HoveredFile`/`DroppedFile` 不带坐标,
    // Windows 在 OLE 拖放期间也不发 `CursorMoved`,「指针压在哪一栏/哪一行」
    // 这一帧根本判不出来。于是规则定死为「扔在窗口哪儿都上传到远端当前
    // 目录」。规则反直觉,就必须在用户**松手之前**写在屏幕上(设计 D9:
    // 规则先于动作可见),而不是松手之后用一条 toast 告诉他传到别处去了。
    if drop_in > 0 {
        ui.painter().rect_stroke(
            ui.max_rect(),
            egui::Rounding::same(4.0),
            egui::Stroke::new(2.0, theme::c32(t.accent)),
        );
        ui.colored_label(
            theme::c32(t.accent),
            crate::files::drag::drop_in_hint(&state.cwd, drop_in),
        );
    }
    // 就地收口,不留到函数末尾 —— 下面 `Load` 不是 `Ready` 时会提前 return,
    // 挂在末尾的话「正在读取目录…」时右键点刷新没反应。
    if let Some(item) = menu_hit.take() {
        action = Some(item.into_action());
    }

    // 路径条 + 上级 + 刷新。
    ui.horizontal(|ui| {
        if ui
            .small_button("↑")
            .on_hover_text("上一级(Backspace)")
            .clicked()
        {
            action = Some(FileAction::Up);
        }
        // F143:原先写的 U+27F3 不在 GBK,微软雅黑与 egui 内置字体两边都
        // 没有 —— 画出来是豆腐块。自绘不受字体覆盖面影响。
        if crate::ui::icon::icon_button(ui, crate::ui::icon::Glyph::Refresh, true, "刷新(F5)") {
            action = Some(FileAction::Refresh);
        }
        let path = state.cwd.display().to_string();
        // 主目录内一律折叠成 `~` 显示 / 保存 / 作为编辑初值。
        let home_str = column_home(column, bookmarks.home);
        let path_shown = tilde_form(&path, home_str.as_deref());
        // F139:收藏当前目录 + 书签下拉。**必须画在路径标签之前** —— 下面
        // 那个 `Label` 用 `available_width` 吃掉整行剩余宽度,排在它后面的
        // 按钮会被挤出可视区。
        //
        // ★/☆ 由「当前 cwd 在不在书签列表里」现算:列表就是唯一真值,
        // 不另存一个会跟它不同步的标志位。
        //
        // F301:先解析再比 —— `~` 书签在主目录下要亮。命中的那条留着,
        // 取消收藏要按它的**原始路径**删(传 cwd 的话 store 里找不到 `~`)。
        let hit_mark = bookmarks.list.iter().find(|b| {
            bookmark_target(column, &b.path, &state.cwd, bookmarks.home).as_deref()
                == Some(path.as_str())
        });
        let starred = hit_mark.is_some();
        ui.add_enabled_ui(bookmarks.can_edit, |ui| {
            let hit = ui
                .small_button(if starred { "★" } else { "☆" })
                .on_hover_text(if starred {
                    "取消收藏这个目录"
                } else {
                    "收藏这个目录"
                })
                // 置灰时 egui 不显示普通 tooltip,得用这一个 —— 一个点不动
                // 又不说为什么的按钮比没有更糟。
                .on_disabled_hover_text("这个标签不来自已保存的会话,书签无处存放");
            if hit.clicked() {
                action = Some(match hit_mark {
                    Some(b) => FileAction::BookmarkRemove {
                        path: b.path.clone(),
                    },
                    None => {
                        // F301:主目录内 → 存 `~` / `~/子路径`,换机器/换用户也指得对。
                        let saved = tilde_form(&path, home_str.as_deref());
                        FileAction::BookmarkAdd {
                            name: bookmark_default_name(&path),
                            path: saved,
                        }
                    }
                });
            }
        });
        ui.add_enabled_ui(!bookmarks.list.is_empty(), |ui| {
            // F143:原先写的 U+25BE 不在 GBK,是豆腐块(用户 v0.1.56 实测
            // 报的就是这一个)。`menu_button` 只收文本,换不了自绘 —— 改用
            // `menu_custom_button` 传一个空文本按钮,再把三角画进它的 rect。
            let btn =
                egui::Button::new("").min_size(egui::Vec2::splat(ui.spacing().interact_size.y));
            let menu = egui::menu::menu_custom_button(ui, btn, |ui| {
                // F300:菜单宽度按内容走、封顶 60% 屏宽。切断 Area 尺寸棘轮
                // (F259/F263 同形):egui 把菜单 Area 上一帧的内容宽记成这一帧
                // 的预算,上一帧是一条 `/`,下一帧的长路径就被压成 11 点宽的竖条。
                // `set_max_width` 直接改 `max_rect.max` 把预算改大;下面按钮的
                // `TextWrapMode::Extend` 也能独立撑开当帧尺寸 —— 两道互为兜底,
                // 只删一道测不红(已实测),同时删掉才红。`cap` 另作省略上限。
                // 守护:`a_long_bookmark_after_a_short_one_still_fits_on_one_line`
                // (必须是先短后长两帧)。
                let cap = ui.ctx().screen_rect().width() * 0.6;
                let font = egui::TextStyle::Button.resolve(ui.style());
                let pad = ui.spacing().button_padding.x * 2.0;
                let width_of = |s: &str| {
                    ui.fonts(|f| {
                        f.layout_no_wrap(s.to_owned(), font.clone(), egui::Color32::WHITE)
                            .size()
                            .x
                    })
                };
                // F300:放不下时按像素中段省略,完整路径挪到 hover。
                let shown: Vec<String> = bookmarks
                    .list
                    .iter()
                    .map(|b| {
                        fit_middle(
                            &tilde_form(&b.path, home_str.as_deref()),
                            cap - pad,
                            width_of,
                        )
                    })
                    .collect();
                // F303:预算取「最长一条」与上限的较小者,而不是直接取上限 ——
                // 菜单是 `top_down_justified`,按钮撑满预算;Area 又记着上一次
                // 的尺寸,开过一次长书签之后短书签也铺满上限(v0.1.119 实报)。
                // 每帧按当帧内容重设,宽度能涨也能缩。
                // 守护:`a_menu_of_short_bookmarks_is_only_as_wide_as_the_longest_one`。
                let widest = shown.iter().map(|s| width_of(s)).fold(0.0, f32::max);
                ui.set_max_width((widest + pad).min(cap));
                for (b, shown) in bookmarks.list.iter().zip(shown) {
                    // F145:主文本恒是**完整绝对路径**。用户点开这个下拉
                    // 就是为了确认「这条书签指哪儿」,只给个 `nginx` 等于
                    // 没回答 —— 同名目录在不同机器、不同层级下遍地都是。
                    //
                    // 用户自己起的名字不丢:非空且与路径不同时挂到 hover 上。
                    // (空名是 store 明确允许的合法状态,见 `Bookmark::name`
                    // 的文档 —— 现在这个分支不再影响主文本,只影响 hover。)
                    let elided = shown != b.path;
                    let mut item =
                        ui.add(egui::Button::new(shown).wrap_mode(egui::TextWrapMode::Extend));
                    let named = !b.name.is_empty() && b.name != b.path;
                    let hover = match (elided, named) {
                        (true, true) => Some(format!("{}\n{}", b.path, b.name)),
                        (true, false) => Some(b.path.clone()),
                        (false, true) => Some(b.name.clone()),
                        (false, false) => None,
                    };
                    if let Some(h) = hover {
                        item = item.on_hover_text(h);
                    }
                    if item.clicked() {
                        // F301:`~` 书签交给 App 侧按这一栏的主目录解析
                        // (`GotoInput` 两栏各有一条既有通路)。
                        action = Some(if b.path.starts_with('~') {
                            FileAction::GotoInput(b.path.clone())
                        } else {
                            FileAction::Goto(mullion_ssh::sftp::RemotePath::from_bytes(
                                b.path.as_bytes().to_vec(),
                            ))
                        });
                        ui.close_menu();
                    }
                }
                annotate::mark(
                    ui.ctx(),
                    format!("文件面板/{id}/路径/书签/菜单"),
                    ui.min_rect(),
                );
            });
            let resp = menu.response;
            // 按钮体是空的,三角自己画上去。颜色走 `interact()` 取当前交互
            // 态;禁用时不用另外压暗 —— `add_enabled_ui` 已经给这个 `Ui` 的
            // painter 挂了 fade,画上去自动跟着淡。
            if ui.is_rect_visible(resp.rect) {
                let fg = ui.style().interact(&resp).fg_stroke.color;
                ui.painter().extend(crate::ui::icon::shapes(
                    resp.rect,
                    crate::ui::icon::Glyph::TriangleDown,
                    egui::Stroke::new(1.5, fg),
                ));
            }
            // 按钮体没有文字了,标注模式下靠文本认不出它是什么;显式登记一
            // 个候选。测试也拿它定位(原先是 `find_text_pos("▾")`)。
            annotate::mark(ui.ctx(), format!("文件面板/{id}/路径/书签"), resp.rect);
            resp.on_hover_text("收藏的路径")
                .on_disabled_hover_text("还没有收藏任何路径");
        });
        // F278:递归搜索。**必须画在路径标签之前** —— 理由与上面书签那两颗
        // 逐字相同:下面那个 `Label` 用 `available_width` 吃掉整行剩余宽度,
        // 排在它后面的按钮会被挤出可视区。
        //
        // **只有远端栏有**(本切片范围):本地栏递归要另配一条
        // `spawn_blocking` 通路 —— 本地列目录目前同步跑在事件循环线程上,
        // 递归 2000 个目录会把整个窗口连同终端一起卡住。
        if column == PanelColumn::Remote {
            let on = find.is_some();
            if crate::ui::icon::icon_button(
                ui,
                crate::ui::icon::Glyph::Search,
                true,
                if on {
                    "关闭搜索"
                } else {
                    "在这个目录下递归搜索"
                },
            ) {
                action = Some(FileAction::FindToggle);
            }
        }
        annotate::mark(ui.ctx(), format!("文件面板/{id}/路径"), ui.max_rect());
        match state.path_edit.as_mut() {
            // 编辑态。**注意它能收到键盘全靠 `Modal::FilesPathEdit`**(下一个
            // 任务接)—— 面板拿着键盘焦点时,键根本不喂给 egui
            // (`input_route::egui_should_see_focused`,T8 的注入点),不算
            // 模态的话这个框里一个字都打不出来(同 `Modal::Editor` 的坑)。
            Some(buf) => {
                let resp = ui.add(
                    egui::TextEdit::singleline(buf)
                        .id(path_edit_id(id))
                        .desired_width(ui.available_width()),
                );
                // **不在这里 `request_focus()`**——焦点只在「进入编辑态那一刻」
                // (下面 `None` 分支的点击处)请求一次。质量复核实测过:改成
                // 无条件每帧 `request_focus()`,两栏各自发现自己没焦点就抢
                // 回去,先进编辑态的那栏永远 `lost_focus()` 不了,退不出来。
                //
                // 收口条件是 `lost_focus() || clicked_elsewhere()`:光凭
                // `lost_focus()` 只覆盖 Esc/Tab/被别的控件抢焦点——复核实测
                // 点击文件行这类普通控件并不会让 `TextEdit` 失焦,不加
                // `clicked_elsewhere()` 的话「点别处取消编辑」根本不成立。
                // `clicked_elsewhere()` 触发时当帧没有 Enter 事件,`commit`
                // 自然是 `false`,不会把这一下误判成提交。
                if resp.lost_focus() || resp.clicked_elsewhere() {
                    let commit = ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if let Some(a) = finish_path_edit(state, commit) {
                        action = Some(a);
                    }
                }
            }
            None => {
                // 命中区域用**整行剩余宽度**,不能用 `label.rect`——`Label`
                // 按文字实际宽度分配,复核实测 `cwd == "/"` 时那个 rect 只有
                // 4px 宽,路径条右侧一大片空白点了没反应(而这是这个功能
                // 唯一的入口)。`available_rect_before_wrap()` 在加 `Label`
                // 之前取,拿到的是这一行到行尾的整块剩余区域;`ui.interact`
                // 不会因为传了更大的 rect 而重新分配布局,`Label` 自己的
                // `.truncate()` 视觉效果不受影响。
                let row_rect = ui.available_rect_before_wrap();
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(path_shown.clone()).color(theme::c32(t.fg_mid)),
                    )
                    .truncate(),
                );
                let hit = ui.interact(row_rect, path_label_id(id), egui::Sense::click());
                if hit.clicked() {
                    // F201:进编辑态就整条选中,敲第一个字直接换掉。
                    // 长度按**字符**数,不是字节 —— 路径里有中文时按字节
                    // 算出来的选区末端会落到某个字的中间。
                    select_all(ui.ctx(), path_edit_id(id), path_shown.chars().count());
                    state.path_edit = Some(path_shown);
                    ui.ctx().memory_mut(|m| m.request_focus(path_edit_id(id)));
                }
            }
        }
    });

    // F139:原来这里有一条横排书签栏(`if !bookmarks.is_empty()` + 一排
    // `small_button`)。已去掉 —— 它只在该会话已经配过书签时才出现,用户
    // 根本不知道它存在,还白占一整行高度。书签改走路径条上的 ▾ 下拉。

    // F278:搜索条。画在路径条下面一行,`None` 时一点高度都不占。
    if let Some(f) = find.as_mut() {
        ui.horizontal(|ui| {
            let resp = crate::ui::search_box::search_box(
                ui,
                &mut f.buf,
                find_edit_id(id, generation),
                "文件名(模糊匹配,支持 * ?,回车开始)",
                ui.available_width() * 0.5,
            );
            // **只在刚打开那一刻请求一次焦点**。无条件每帧 `request_focus()`
            // 会让它跟路径条的输入框互抢,先进去的那个永远退不出来。
            //
            // 第二个条件是**自愈**,不是便利:`Modal::FilesFind` 开着的时候
            // 整个窗口的键盘都路由给 egui(`route_focused` 先判 `modal_open`),
            // 所以「搜索条开着而 egui 谁都没焦点」等于**键全部掉地上**,终端
            // 也收不到。这种状态真会出现 —— 用户切到别的标签再切回来,这一
            // 路上搜索条没被画过,egui 会把焦点丢掉。`focused().is_none()`
            // 这道门保证它只在没人要键的时候才抢,跟路径框互抢的老问题不会回来。
            //
            // F318:「是否提交」**必须在自愈之前求值**。单行框按回车会交出焦点,
            // 自愈随即把它抢回来,而 `lost_focus()` 是实时查询 —— 抢回之后再问
            // 恒为假,回车就永远起不了搜。
            let submitted = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if f.focus_pending || ui.ctx().memory(|m| m.focused()).is_none() {
                resp.request_focus();
                f.focus_pending = false;
            }
            if submitted {
                if let Some(q) = find_query_to_start(&f.buf) {
                    action = Some(FileAction::FindStart(q));
                }
            }
            match f.walk.as_ref() {
                None => {
                    if ui.button("搜索").clicked() {
                        if let Some(q) = find_query_to_start(&f.buf) {
                            action = Some(FileAction::FindStart(q));
                        }
                    }
                }
                Some(w) => {
                    let done = w.status();
                    ui.colored_label(theme::c32(t.fg_dim), find_progress_text(w));
                    if done.is_none() && ui.button("取消").clicked() {
                        action = Some(FileAction::FindCancel);
                    }
                    if done.is_some() && ui.button("重新搜索").clicked() {
                        if let Some(q) = find_query_to_start(&f.buf) {
                            action = Some(FileAction::FindStart(q));
                        }
                    }
                }
            }
            if crate::ui::icon::icon_button(
                ui,
                crate::ui::icon::Glyph::Cross,
                true,
                "关闭搜索(Esc)",
            ) {
                action = Some(FileAction::FindClose);
            }
        });
        annotate::mark(ui.ctx(), format!("文件面板/{id}/搜索"), ui.max_rect());
    }

    match &state.load {
        Load::Idle => {
            ui.colored_label(theme::c32(t.fg_dimmer), "未连接");
            return action;
        }
        Load::Loading => {
            ui.colored_label(theme::c32(t.fg_dim), "正在读取目录…");
            return action;
        }
        Load::Failed(msg) => {
            ui.colored_label(theme::c32(t.danger_text), msg.clone());
            return action;
        }
        Load::Disconnected => {
            ui.colored_label(theme::c32(t.danger_text), "连接已断开");
            if ui.button("重连").clicked() {
                action = Some(FileAction::Reconnect);
            }
            return action;
        }
        Load::Ready => {}
    }

    // F278:搜索结果**取代**这一栏的文件列表。
    //
    // 取代而不是挤在下面:两个列表叠在一栏里,用户分不清「选中的这一条」
    // 是哪个列表里的,而选中集本来就只有一份(`PaneState::selected`)。
    // 关掉搜索条就回到原来那个目录,一个字节都没动过。
    if showing_hits {
        // 判据就是函数开头算好的那一个,这里**不再重算一遍** —— 两处各判
        // 一次正是「列表被取代了、右键菜单却还在」那个危险组合的来源。
        let w = find
            .as_ref()
            .and_then(|f| f.walk.as_ref())
            .expect("showing_hits 为真就是 walk 有值");
        let root = w.root().clone();
        let hits: Vec<_> = w.hits().to_vec();
        // 复核 Critical:漏 `generation` 会撞成同一个持久化 `Id` ——
        // `id` 全仓库只有 `"远端"`/`"本地"` 两个字面值(见 `scroll_id_salt`
        // 那段长注释),同一 `egui::Context` 内两个都开着搜索的远端标签会
        // 共享滚动偏移;分屏(F30/F31)下两个同为远端栏的搜索结果甚至会
        // 在同一帧里撞成完全相同的 `Id`。复用既有的 `scroll_id_salt`,不
        // 另起一套 salt 规则。
        egui::ScrollArea::vertical()
            .id_salt(scroll_id_salt(id, generation))
            .auto_shrink([false, false])
            .show_rows(ui, ROW_H, hits.len(), |ui, range| {
                for i in range {
                    let h = &hits[i];
                    let rel = crate::files::find::relative(&root, &h.path);
                    let resp = ui.add(
                        egui::Label::new(
                            egui::RichText::new(&rel).color(theme::c32(if h.is_dir {
                                t.accent
                            } else {
                                t.fg_mid
                            })),
                        )
                        .truncate()
                        .sense(egui::Sense::click()),
                    );
                    // 单击也算 —— 结果列表里没有「展开」这种二段动作,
                    // 双击才跳的话用户会以为点不动。双击同样接住:
                    // 习惯了文件列表的人会下意识双击。
                    if resp.clicked() || resp.double_clicked() {
                        action = Some(FileAction::FindPick {
                            path: h.path.clone(),
                            is_dir: h.is_dir,
                        });
                    }
                    resp.on_hover_text(h.path.display());
                }
            });
        annotate::mark(ui.ctx(), format!("文件面板/{id}/搜索结果"), ui.max_rect());
        return action;
    }

    // F136:先占住一条横带留给列头(在 `ScrollArea` 之前分配,行体才会从
    // 它下面开始排),实际的绘制挪到滚动区**之后**做,好让列头在 z 序上
    // 压在行体上面(与原设计一致)。真正决定列头位置的偏移量另外算——
    // 见下方 `header_offset_x` 那条长注释,**不是**从这里的滚动区输出里
    // 现取(那份值下一帧才轮到行体去用,读它会让列头比行体多抢一步)。
    // F150:栏底状态行要占一行,先从可用高度里扣掉,喂给下面 `ScrollArea` 的
    // `.max_height(..)`。**必须在 ScrollArea 之前算**。`max(ROW_H)` 兜住面板
    // 被拖到极窄时的负数。
    //
    // 这个约束管的是**`ScrollArea` 自己占多高**,不是状态行会不会被挤没
    // (状态行真正的位置兜底见下面画状态行那段注释,靠的是「画在 `header_at`
    // 的 `scope_builder` 之前」,不是这里)。没有这一行,`ScrollArea` 开着
    // `auto_shrink([false, false])` 会把可用高度全部吃满——即使目录只有两三
    // 条,底下也会拖出一大片仍然可滚动、可交互的空白区域,吞掉本该落到别处
    // 的点击与滚轮;插桩实测还发现更直接的后果:`ScrollArea` 结束时把 `ui`
    // 的布局光标推到一个离谱的 y 坐标,紧跟着画的状态行会整个从渲染输出里
    // 消失(不是「位置偏了」,是「这个部件没了」)。
    // 守护:`tests::the_status_row_only_renders_when_the_scroll_area_height_is_capped`。
    let body_h = (ui.available_height() - ROW_H * 2.0).max(ROW_H);

    let (header_band, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), ROW_H),
        egui::Sense::hover(),
    );

    // F200:改名缓冲**先挪出来**。闭包里 `state` 只借得到不可变(要调
    // `enter_target`),而输入框要 `&mut String`。收尾时按 `rename_done`
    // 决定放回去还是丢掉。
    let mut renaming = state.rename_edit.take();
    // `None` = 还在编辑;`Some(None)` = 放弃;`Some(Some(name))` = 提交。
    let mut rename_done: Option<Option<String>> = None;
    // F219:新建缓冲同理先挪出来 —— 与改名互斥,同一帧最多一个是 `Some`。
    let mut newing = state.new_edit.take();
    let mut new_done: Option<Option<String>> = None;
    // 幽灵行占不占第 0 行。**行数与索引偏移共用这一个值** —— 两处各写一遍
    // 必然有一处漏改,而漏改的症状是点某一行打到另一个文件上。
    let new_row = usize::from(newing.is_some());
    // F218:待滚动的那一条。**必须在 `state.rows()` 之前 `take`** —— `rows`
    // 借着 `&state.entries` 不放,之后再动 `&mut state` 借用检查就过不了。
    let scroll_to = state.scroll_to.take();
    let rows = state.rows();
    // F219:本地判重用。**按 `entries` 而不是 `rows`** —— 隐藏文件也占名字,
    // 关着隐藏开关时建一个 `.env` 照样会撞上服务端那条。
    //
    // 质量复核修复:**门在 `new_row == 1` 后面**,不新建态时压根不构建。
    // 只有下面 `ix == 0 && new_row == 1` 那一个分支用得到它——`show_rows`
    // 的虚拟滚动保护不了这一段:它跑在虚拟滚动**外面**,对
    // `state.entries` 全量扫描 + 每个名字堆分配一次,不看这一帧实际画了
    // 几行。用户 99% 的时间不在新建文件,不门住的话每一帧都要为一个用
    // 不上的集合付这份开销(本项目为空载 CPU/内存专门做过 N1/N5 几个
    // 切片,这类回归在意)。借 `&[u8]` 不 `.to_vec()`,顺手把复制也省掉。
    let taken: Option<std::collections::BTreeSet<&[u8]>> =
        (new_row == 1).then(|| state.entries.iter().map(|e| e.name.as_bytes()).collect());
    // F218:把待滚动的那一条换算成视口偏移。`show_rows` 是虚拟滚动,目标行
    // 多半根本没被画出来,拿不到 `Response` 去 `scroll_to_rect` —— 行高恒定,
    // 直接算偏移是这里唯一可行的办法。
    //
    // 减半屏是刻意的:贴着视口顶端的那一条看着像「列表就是从这儿开始的」,
    // 摆在中间才看得出上下文。`max(0)` 兜住短目录(算出来是负的)。
    //
    // F219:目标行前面可能多了一条幽灵行,行号要加上 `new_row` 才对得上
    // `show_rows` 实际画出来的位置。
    let scroll_offset = scroll_to.and_then(|name| {
        let ix = rows.iter().position(|e| e.name == name)?;
        // F319:行距是 `ROW_H + item_spacing.y`(`show_rows` 的实际步长),不是
        // `ROW_H`。按后者乘,每行少一个 spacing,第 150 行就差几百像素,
        // 目标落在视口之外。
        let pitch = ROW_H + ui.spacing().item_spacing.y;
        Some(((ix + new_row) as f32 * pitch - body_h / 2.0).max(0.0))
    });
    // `rows` 借着 `&state.entries` 不放(它是 `Vec<&Entry>`),闭包里不能再
    // 借一次 `&mut state`——新选中的那条先记局部变量,出了闭包再落回 `state`。
    let selected = state.selected.clone();
    // F142:属主名字表。跟 `rows` 一样是不可变借用,两者共存没问题;
    // **不 clone** —— 一份表可能有上百个条目,每帧复制一遍纯属浪费。
    let owners = &state.owners;
    // F220:剪切源要画淡的那批**末段名字**。抽成纯函数(见 `cut_names_for`
    // 的文档)——没有 egui 依赖,可以脱离渲染直接单测判据本身。
    let cut_names = cut_names_for(clip, column, &state.cwd);
    /// 点中的那一条 + 当时按着的修饰键(ctrl, shift)。F54 的多选语义在
    /// `PaneState::click_row` 里,这里只负责把「点了什么、按着什么」带出闭包。
    type Click = (mullion_ssh::sftp::RemotePath, bool, bool);
    let mut clicked: Option<Click> = None;
    let mut goto = None;
    let mut edit = false;
    // F58:起拖的那一条如果还没选中,要先让它成为唯一选中项(同右键那条约定)。
    // 借用规则同 `clicked` —— 闭包里改不了 `state`,出了闭包再落。
    let mut drag_start: Option<mullion_ssh::sftp::RemotePath> = None;
    let mut intent: Option<(crate::files::drag::DropKind, crate::files::drag::Landing)> = None;
    // F227:胶囊要报「落到哪」,得知道指针此刻压着哪个目录行。只在**栏内拖**
    // 时有意义(跨栏时源栏这边的指针根本不在本栏)。
    let mut hover_dir: Option<String> = None;
    let total_w = content_w(cols, column);
    // F136:列头要用的偏移是「这一帧的行体实际拿去排版的那份」,不是
    // 「这一帧滚动结束后要存给下一帧用的那份」——egui 的 `ScrollArea` 内部
    // 在 `begin()` 时就用 persisted 偏移把行体的屏幕坐标定死了,之后处理
    // 本帧滚轮事件才更新偏移、存回去给下一帧用(`ScrollAreaOutput` 里
    // 拿到的正是这个「已更新、留给下一帧」的值)。如果列头读的是
    // `show_rows()` 返回的 `state.offset.x`,在滚轮还没被(可能跨多帧)
    // 平滑消化完之前,列头会比行体本身多走一步——不是「滞后」,是「抢先」,
    // 肉眼同样是错位。这里在调用 `show_rows` 之前,用同一个持久化 id 把
    // 上一帧存的偏移原样读出来,和行体这一帧实际用的值保证逐帧位元对位。
    let header_offset_x = egui::scroll_area::State::load(
        ui.ctx(),
        ui.make_persistent_id(egui::Id::new(scroll_id_salt(id, generation))),
    )
    .unwrap_or_default()
    .offset
    .x;
    let mut area = egui::ScrollArea::both()
        .id_salt(scroll_id_salt(id, generation))
        .max_height(body_h);
    // F218:只在**有待办的那一帧**钉偏移。无条件钉的话滚轮就废了 ——
    // 每帧都被拽回同一个位置。
    if let Some(y) = scroll_offset {
        area = area.vertical_scroll_offset(y);
    }
    // F219:输入行在第一行 —— 用户此刻多半滚在目录中段,不钉的话他看不见
    // 自己刚打开的那个框。**只在进新建态那一帧钉**(`focus_pending` 恰好
    // 就是那一帧的标记),无条件钉的话新建态期间滚轮就废了。放在 F218 那条
    // 之后:两者都命中时(理论上不会同时发生,`new_edit`/`reveal_pick` 没有
    // 共同触发点),新建态优先。
    if newing.as_ref().is_some_and(|n| n.focus_pending) {
        area = area.vertical_scroll_offset(0.0);
    }
    area
        // F58:**必须关掉**。`drag_to_scroll` 默认开着,它在视口上注册一个
        // 吃 drag 的部件,把按在行上的那一下抢去当滚动手势 —— 行的
        // `drag_started()` 永远为假,拖拽整个功能安静地不存在。桌面端本来
        // 也没人用鼠标拖内容滚动(滚轮 + 滚动条都在),关掉不损失什么。
        .drag_to_scroll(false)
        .auto_shrink([false, false])
        .show_rows(ui, ROW_H, rows.len() + new_row, |ui, range| {
            // F136:**必须显式要这个宽度**。egui 0.30 的 `show_rows` 只
            // `set_height`,宽度全看内容自己撑 —— 空目录(range 为空)时一行
            // 都不画,`content_size.x` 恒等于视口宽,水平滚动条不出现,
            // 右边那几列的列头就永远滚不到。
            ui.set_min_width(total_w);
            for ix in range {
                // F219:第 0 行是幽灵行(仅当 `new_row == 1`)—— 画新建输入框,
                // 不接任何别的交互,也不去 `rows` 里取(它压根不对应任何条目)。
                // 下面每一条真实行的下标都要减去 `new_row` 才对得上 ——
                // 漏改的症状是点第二行选中第一个文件,而删除不可逆。
                if ix == 0 && new_row == 1 {
                    let n = newing.as_mut().expect("new_row == 1 时 newing 必为 Some");
                    // F226:kind 要在借 `&mut n.buf` 之前取出来 —— 同时可变借
                    // 用 `n` 编不过。`NewKind` 是 Copy,取一份不花什么。
                    let new_kind = n.kind;
                    let trimmed = n.buf.trim().as_bytes();
                    let taken_ref = taken
                        .as_ref()
                        .expect("new_row == 1 时 taken 必为 Some(同上 newing)");
                    let extra_err = (!trimmed.is_empty() && taken_ref.contains(trimmed))
                        .then_some("已经有同名的文件/目录了");
                    if let Some(done) = name_edit_row(
                        ui,
                        t,
                        new_edit_id(id),
                        cols,
                        column,
                        &mut n.buf,
                        &mut n.focus_pending,
                        false,
                        extra_err,
                        (new_kind == crate::files::state::NewKind::Dir)
                            .then_some(crate::ui::file_icon::IconKind::Dir),
                    ) {
                        new_done = Some(done);
                    }
                    continue;
                }
                let e = rows[ix - new_row];
                // F200:这一行正在改名 —— 画输入框,别的交互一概不接
                // (拖拽/双击/右键落在输入框上没有意义)。
                if renaming.as_ref().is_some_and(|r| r.from == e.name) {
                    let r = renaming.as_mut().expect("上一行刚判过是 Some");
                    if let Some(done) = rename_row(ui, t, id, cols, column, r) {
                        rename_done = Some(done);
                    }
                    continue;
                }
                let dimmed = cut_names.contains(e.name.as_bytes());
                let resp = row(
                    ui,
                    t,
                    e,
                    column,
                    selected.contains(&e.name),
                    cols,
                    owners,
                    dimmed,
                );
                // F58:行既是拖源也是落点。
                if resp.drag_started() {
                    // 拖一条**没选中**的行:先让它成为唯一选中项。不这么做的话
                    // 用户拖的是这一条、传走的却是别处那批选中项 —— 与右键菜单
                    // 那条已知陷阱同源(见上面 `secondary_clicked` 的说明)。
                    if !selected.contains(&e.name) {
                        drag_start = Some(e.name.clone());
                    }
                    resp.dnd_set_drag_payload(crate::files::drag::DragFrom(column));
                }
                if incoming && resp.contains_pointer() && e.kind == EntryKind::Dir {
                    // 悬停在目录行上:高亮这一行,预告「松手会传进这个目录」。
                    ui.painter().rect_stroke(
                        resp.rect,
                        egui::Rounding::same(2.0),
                        egui::Stroke::new(1.0, theme::c32(t.accent)),
                    );
                }
                // F227:记下指针此刻压着的目录行,给胶囊报目标用。**必须排在
                // `dnd_release_payload` 之前** —— 那一句会把载荷取走,`outgoing`
                // 随之变假,这一行就再也记不上了。
                if outgoing && resp.contains_pointer() && e.kind == EntryKind::Dir {
                    hover_dir = Some(e.name.display().into_owned());
                }
                if let Some(from) = resp.dnd_release_payload::<crate::files::drag::DragFrom>() {
                    // 目录行 → 传进那个子目录;文件行 → 落到当前目录(不解释成
                    // 「覆盖那个文件」,理由见 `drag::drop_intent`)。名字送不上线
                    // 的目录当没这一行 —— 拼出来的路径请求发不出去。
                    let over = (e.kind == EntryKind::Dir && e.name.is_operable())
                        .then(|| e.name.as_bytes().to_vec());
                    // Ctrl 只在**松手那一刻**读一次 —— 拖动途中按下又松开不该
                    // 改变已经决定的语义。
                    let ctrl = ui.input(|i| i.modifiers.ctrl);
                    intent = crate::files::drag::drop_intent(from.0, column, over, ctrl);
                }
                if resp.clicked() {
                    // `command` 而不是 `ctrl`:egui 已经把 macOS 的 ⌘ 归一化
                    // 到这一位上,写 `ctrl` 会让 macOS 用户点不出多选。
                    let m = ui.input(|i| i.modifiers);
                    clicked = Some((e.name.clone(), m.command, m.shift));
                }
                if resp.secondary_clicked() && !selected.contains(&e.name) {
                    // 右键点到一条**没选中**的行:先让它成为唯一选中项。
                    // 不这么做的话,菜单里的「删除…」删的是别处那批选中项,
                    // 而用户以为删的是他右键的这一条 —— 而删除不可逆。
                    clicked = Some((e.name.clone(), false, false));
                }
                // 行自己也挂一份菜单:行是后注册的,压在背景那份上面,
                // 右键落在行上时背景那份收不到(见函数开头的 z 序说明)。
                // 目标直接取被右键的这一行 —— 不走 `state.cursor`,那个要等
                // 出了闭包才更新,这一帧里还是上一条。
                let tg = menu_target(e);
                resp.context_menu(|ui| {
                    menu_body(
                        ui,
                        id,
                        column,
                        Some(tg),
                        clip_ready,
                        rel_ready,
                        &mut menu_hit,
                    )
                });
                if resp.double_clicked() {
                    match state.enter_target(e) {
                        Some(target) => goto = Some(target),
                        // F53:双击**文件**不该是「什么都不发生」。远端栏交给
                        // 默认程序编辑;本地栏什么也不做(D5:本地文件管理外包
                        // 给资源管理器,双击本地文件应由用户在资源管理器里做)。
                        None if column == PanelColumn::Remote && tg.is_file => {
                            // 先把光标挪到被双击的这一行 —— 动作本身不带路径,
                            // app 侧按光标行解析目标。
                            clicked = Some((e.name.clone(), false, false));
                            edit = true;
                        }
                        None => {}
                    }
                }
            }
        });
    // F219:新建的收尾。放在改名收尾与 `click_row` 之前 —— 两个输入框互斥,
    // 同一帧最多一个有结果;提交那一下同时也是「点了别处」,先把动作定下来
    // 再让点击去改选中态。
    match new_done {
        // 还在编辑:原样放回去。
        None => state.new_edit = newing,
        // 放弃:什么都不发,新建态就此消失。
        Some(None) => {}
        Some(Some(name)) => {
            // **路径在这里拼**,用的是这一帧的 `state.cwd`。
            let path = state.cwd.join(name.as_bytes());
            // F226:发哪一种由**当时那个编辑态的 kind** 决定 —— `newing` 是这
            // 一帧开头 take 出来的那份,提交这一刻它还在手上(这条分支没有把
            // 它 move 掉)。不看 `state.new_edit`:那里已经是 `None` 了。
            action = Some(match newing.as_ref().map(|n| n.kind) {
                Some(crate::files::state::NewKind::Dir) => FileAction::NewDir(path),
                _ => FileAction::NewFile(path),
            });
        }
    }
    // F200:改名的收尾。放在 `click_row` 之前 —— 提交那一下同时也是
    // 「点了别处」,先把动作定下来再让点击去改选中态。
    match rename_done {
        // 还在编辑:原样放回去。
        None => state.rename_edit = renaming,
        // 放弃:什么都不发,编辑态就此消失(`renaming` 出作用域即丢)。
        Some(None) => {}
        Some(Some(name)) => {
            let from = renaming.expect("提交必然来自一个存在的编辑态").from;
            // **两条路径在这里一起拼**,用的是同一个 `state.cwd` ——
            // 见 `FileAction::Rename` 的文档。
            action = Some(FileAction::Rename {
                from: state.cwd.join(from.as_bytes()),
                to: state.cwd.join(name.as_bytes()),
            });
        }
    }
    if let Some(name) = drag_start {
        state.select_only(&name);
    }
    if let Some((name, ctrl, shift)) = clicked {
        state.click_row(&name, ctrl, shift);
    }
    // F150:栏底状态行。**必须画在 `click_row` 之后、`header_at` 的
    // `scope_builder` 之前**:
    // - 画在 `click_row` 之后 —— 点击的效果要在同一帧就反映到这行字上,
    //   否则用户点一下看到的还是上一帧的数,像是没生效。
    // - 必须画在 `header_at` 之前 —— `header_at` 用
    //   `ui.scope_builder(UiBuilder::new().max_rect(header_band), ..)` 补画
    //   列头,`scope_builder` 收尾会调 `advance_cursor_after_rect`,把 `ui`
    //   的布局光标**硬重置**到列头那个子 ui 的 `min_rect`(而 `header_at`
    //   内部全是 `ui.interact`/`ui.painter()` 直接画,没有一次真正的部件分
    //   配,子 ui 的 `min_rect` 因此停在列头带顶部那个零尺寸的种子点)。
    //   于是排在 `header_at` 之后的部件,光标已经被拽回列头顶部附近,画出
    //   来的东西会贴着列头、盖在它上面,而不是接在 `ScrollArea` 内容之后
    //   ——这一点插桩实测过,状态行排在 `header_at` 之后时,不管
    //   `ScrollArea` 实际占多高,状态行的 y 坐标恒定卡在列头正下方几像素。
    //   排在这里、`ScrollArea` 刚结束、`header_at` 还没跑的位置,才用得上
    //   `ScrollArea` 自己推进的光标(见上面 `body_h` 那条注释)。
    //   守护:`tests::the_status_row_is_drawn_below_the_last_row_not_under_the_header`。
    ui.add_space(crate::ui::metrics::SP_XS);
    ui.colored_label(theme::c32(t.fg_dim), state.status_text());
    // F136:把列头补画在上面占住的横带里,用的是调用 `show_rows` 之前
    // 读到的 `header_offset_x`(见上方长注释)。**必须排在状态行之后**——
    // 见上面状态行注释,这个 `scope_builder` 会把 `ui` 的布局光标重置到列
    // 头附近,排在它之前的部件才吃得到 `ScrollArea` 真实占用的高度。
    ui.scope_builder(egui::UiBuilder::new().max_rect(header_band), |ui| {
        // **必须显式裁剪**:子 ui 的 clip_rect 默认原样继承父 painter,
        // 不裁的话列宽之和超过视口时,右边几列的标题会画到隔壁栏
        // (同 `content()` 里两栏那两处 `set_clip_rect`)。
        ui.set_clip_rect(header_band);
        header_at(ui, t, id, column, state, cols, header_band, header_offset_x);
    });
    // F227:**必须排在行循环之后** —— `hover_dir` 只有跑完行循环才有值,画在
    // 原来那个位置(ScrollArea 之前)读到的永远是 `None`,胶囊照旧显示「拖动
    // 3 项」,而这看起来跟「我没悬在目录上」一模一样,静默。
    if outgoing {
        if let Some(p) = ui.ctx().pointer_latest_pos() {
            let first = state
                .selected_paths()
                .first()
                .map(|n| n.display().into_owned())
                .unwrap_or_default();
            // F227:栏内拖时把「移动/复制 + 目标目录」写在胶囊上 —— 栏内拖
            // 不弹二次确认框,这句话是松手之前唯一的提示。
            let ctrl = ui.input(|i| i.modifiers.ctrl);
            let mode = if ctrl {
                crate::files::clip::ClipMode::Copy
            } else {
                crate::files::clip::ClipMode::Cut
            };
            let into = hover_dir.as_deref().map(|d| (d, mode));
            let label = crate::files::drag::preview_label(state.selected.len(), &first, into);
            let painter = ui.ctx().layer_painter(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::new(("files-drag-preview", id)),
            ));
            let font = egui::FontId::proportional(12.0);
            let galley = painter.layout_no_wrap(label, font, theme::c32(t.accent_fg));
            // 偏移一点,别让胶囊压在指针尖底下(挡住落点行的高亮)。
            let at = p + egui::vec2(crate::ui::metrics::SP_M, crate::ui::metrics::SP_M);
            let pad = egui::vec2(crate::ui::metrics::SP_S, crate::ui::metrics::SP_XS);
            let bg = egui::Rect::from_min_size(at, galley.size() + pad * 2.0);
            painter.rect_filled(bg, 4.0, theme::c32(t.accent));
            painter.galley(at + pad, galley, theme::c32(t.accent_fg));
        }
    }
    // F58:落在空白处(行与行之间、列头下方的空白)。**必须排在行之后** ——
    // `dnd_release_payload` 会把载荷取走,背景先问的话落在目录行上的那一下
    // 会被背景吃掉,「传进子目录」永远走不到。
    if intent.is_none() {
        if let Some(from) = bg.dnd_release_payload::<crate::files::drag::DragFrom>() {
            let ctrl = ui.input(|i| i.modifiers.ctrl);
            intent = crate::files::drag::drop_intent(from.0, column, None, ctrl);
        }
    }
    match intent {
        Some((crate::files::drag::DropKind::Transfer, l)) => action = Some(FileAction::Drop(l)),
        // 栏内拖只可能落在目录行上(`drop_intent` 已经挡掉了其余情况),
        // `Landing::Cwd` 走到这里说明那道闸被改坏了 —— 不静默吞。
        Some((crate::files::drag::DropKind::Within(mode), l)) => {
            if let Some(into) = l.sub() {
                action = Some(FileAction::DropWithin { into, mode });
            } else {
                log::warn!("栏内拖放落到了当前目录,已忽略(F227:只接目录行)");
            }
        }
        None => {}
    }
    if let Some(g) = goto {
        action = Some(FileAction::Goto(g));
    }
    if edit {
        action = Some(FileAction::EditExternal);
    }
    if let Some(item) = menu_hit {
        action = Some(item.into_action());
    }
    action
}

/// 把列头画在 `band` 里,整体左移 `offset_x`。
///
/// `offset_x` 是横向滚动偏移(F136,`show()` 传来的 `header_offset_x`——
/// 调 `show_rows` **之前**从持久化 `ScrollArea` 状态里读到的那份,和行体
/// 这一帧实际排版用的是同一个值,见 `show()` 里那条长注释)。拆出这个
/// 函数是因为**列头必须在占位横带确定之后才画得出正确的位置**(见设计
/// §③),而占位又必须在 `ScrollArea` 之前 —— 占位与绘制天然要分成两处。
#[allow(clippy::too_many_arguments)] // 同 `show`:一帧要画的东西天然多
fn header_at(
    ui: &mut Ui,
    t: &Theme,
    id: &str,
    column: PanelColumn,
    state: &mut PaneState,
    cols: &mut ColWidths,
    band: egui::Rect,
    offset_x: f32,
) {
    annotate::mark(ui.ctx(), format!("文件面板/{id}/列头"), band);
    // F135:列宽拖拽热区。**必须先于列体注册**:egui 同层内先注册的部件
    // 拿到命中权,挂在后面的话边界那 6pt 上的按下会被排序点击吃掉。
    //
    // 热区认的是**每一列的右边界**(i = 0..5),拖动只改第 i 列的宽度,
    // 右边的列整体平移(不做此消彼长的「借宽度」—— 总宽有横向滚动兜着,
    // 没有守恒的必要)。
    // 换位用的纯拖动部件,垫在列宽热区与列头单元**下面**(名称列恒在最左,
    // 不参与,但仍占位保持下标对齐)。egui 的拖动归最上层的拖动部件、点击归
    // 最上层的点击部件:边界处拖动归列宽热区、其余处归它,点击仍归列头单元
    // (排序)。若把列头单元自己改成 click_and_drag,它在热区之上会吃掉列宽拖动。
    let lay0 = col_lefts(cols, column);
    let reorder: Vec<egui::Response> = lay0
        .iter()
        .enumerate()
        .map(|(i, &(_, key, left, w))| {
            let rect = egui::Rect::from_min_size(
                egui::pos2(band.left() + left - offset_x, band.top()),
                egui::vec2(w, ROW_H),
            );
            ui.interact(
                rect,
                ui.id().with(("files-col-reorder", id, i)),
                if key == SortKey::Name {
                    egui::Sense::hover()
                } else {
                    egui::Sense::drag()
                },
            )
        })
        .collect();
    const HANDLE_W: f32 = 6.0;
    for (i, (_, key, left, w)) in col_lefts(cols, column).into_iter().enumerate() {
        let ci = canon_index(key);
        let x = band.left() + left + w - offset_x;
        let handle = egui::Rect::from_min_max(
            egui::pos2(x - HANDLE_W * 0.5, band.top()),
            egui::pos2(x + HANDLE_W * 0.5, band.bottom()),
        );
        let resp = ui
            .interact(
                handle,
                ui.id().with(("files-col-resize", id, i)),
                egui::Sense::drag(),
            )
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        if resp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            let target = col_w_mut(cols, ci);
            *target = (*target + resp.drag_delta().x).clamp(col_min(ci), COL_MAX);
        }
        if resp.hovered() || resp.dragged() {
            // 抓住的是哪条线,要看得见。
            ui.painter().with_clip_rect(band).vline(
                x,
                band.y_range(),
                egui::Stroke::new(1.0, theme::c32(t.accent)),
            );
        }
    }
    let mut hit = None;
    let mut moved = None;
    let lay = lay0;
    for (i, (label, key, left, w)) in lay.clone().into_iter().enumerate() {
        let rect = egui::Rect::from_min_size(
            egui::pos2(band.left() + left - offset_x, band.top()),
            egui::vec2(w, ROW_H),
        );
        // 逐列登记:整行那一处标不了「往名称列点」这种精确目标
        // (F100 标注模式与点击测试都靠它)。
        //
        // 登记前先跟 `band` 求交,**不能直接登记未裁剪的 `rect`**:横滚之后
        // 列会整个或部分移出可视区(`rect.left()` 甚至可能是负数),原样登记
        // 的话 F100 标注模式会报出一个屏幕上已经看不见、点不到的「候选」。
        // 完全滚出去的列交出来是非正矩形,`annotate::mark` 自己会因为
        // `is_positive()` 为假而不登记 —— 不用在这里另写一次判断。
        annotate::mark(
            ui.ctx(),
            format!("文件面板/{id}/列头/{label}"),
            rect.intersect(band),
        );
        // id 必须显式给:不再走 `allocate_exact_size` 的自动分配,而两栏
        // 的列头在同一个 `Context` 里同名,不掺 `id`(远端/本地)和列序号
        // 会撞成同一个部件。
        let resp = ui.interact(
            rect,
            ui.id().with(("files-col-head", id, i)),
            egui::Sense::click(),
        );
        let rr = &reorder[i];
        if key != SortKey::Name && (rr.dragged() || rr.drag_stopped()) {
            let to = rr
                .interact_pointer_pos()
                .or_else(|| ui.input(|i| i.pointer.latest_pos()))
                .and_then(|p| drop_target(&lay, p.x - band.left() + offset_x));
            if rr.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                // 落点列的左缘画一条强调线,看得见会插到哪。
                if let Some((_, _, tl, _)) = to.and_then(|t| lay.iter().find(|c| c.1 == t)) {
                    ui.painter().with_clip_rect(band).vline(
                        band.left() + tl - offset_x,
                        band.y_range(),
                        egui::Stroke::new(2.0, theme::c32(t.accent)),
                    );
                }
            } else if let Some(to) = to {
                moved = Some((key, to));
            }
        }
        let mark = if state.sort_key == key {
            match state.sort_dir {
                crate::files::SortDir::Asc => "▲",
                crate::files::SortDir::Desc => "▼",
            }
        } else {
            ""
        };
        // 裁到横带内:列宽之和超过视口时,右边那几列的标题不能画到
        // 隔壁栏去(同 `content()` 里两栏各自 `set_clip_rect` 的理由)。
        let font = egui::FontId::proportional(11.0);
        let painter = ui.painter().with_clip_rect(band);
        let measure = |s: &str| {
            painter
                .layout_no_wrap(s.to_owned(), font.clone(), egui::Color32::WHITE)
                .size()
                .x
        };
        // F147:排序标识画在**列尾**,不是跟在标题屁股后面。
        //
        // 跟在后面那一版有个必然的坏结果:标题与标识拼成一串一起送去截断,
        // 列一窄先被 `Elide::End` 吃掉的就是末尾的标识 —— 而列窄恰恰是最
        // 需要看见「按哪列排的」的时候。这里反过来:**先给标识留出预算**,
        // 标题在剩下的宽度里截断。标识永远画得出来,标题该截就截。
        let pad = crate::ui::metrics::SP_XS;
        let mark_w = if mark.is_empty() {
            0.0
        } else {
            measure(mark) + pad
        };
        painter.text(
            rect.left_center() + egui::vec2(pad, 0.0),
            egui::Align2::LEFT_CENTER,
            elide(label, w - pad * 2.0 - mark_w, Elide::End, measure),
            font.clone(),
            theme::c32(t.fg_muted),
        );
        if !mark.is_empty() {
            painter.text(
                rect.right_center() - egui::vec2(pad, 0.0),
                egui::Align2::RIGHT_CENTER,
                mark,
                font.clone(),
                theme::c32(t.fg_muted),
            );
        }
        if resp.clicked() {
            hit = Some(key);
        }
    }
    if let Some(k) = hit {
        state.click_header(k);
    }
    if let Some((from, to)) = moved {
        move_column(&mut cols.order, from, to);
    }
}

/// F200/F219:就地编辑一行的名字 —— 名称列换成一个输入框,其余列不画
/// (右边那几列会被输入框挤走大半,画出来只是干扰)。
///
/// 改名(`rename_row`)与新建(F219 幽灵行)共用这一份实现,而不是各写
/// 一遍:「焦点一次性消费」「高度必须正好 `ROW_H`」这两条前提两边都要,
/// 各写一遍必然漂移(改对了改名那边,新建那边悄悄漏改)。
///
/// `preselect_stem`:改名要预选中主干、留下扩展名(见 `rename_stem_len`);
/// `false` 时选中的是**整个缓冲**(`buf.chars().count()`),不是「不选」——
/// 这是全选,只是**当前唯一调用方**(`begin_new_file` 传入 `buf: String::new()`)
/// 恰好在进编辑态那一刻缓冲是空的,全选一个空串等价于空选区。这条前提由
/// 调用方保证,不是这个参数的通用语义:将来要是有第三个调用方带着非空
/// 初始值传 `preselect_stem: false`,实际会选中那段已有文字,不是「原样
/// 不动」。
///
/// `extra_err`:调用方自己那道额外校验(新建那条路上是「目录里已经有同名
/// 的」)。与 `validate_name` 的错**一样处理**:画红框、悬停说原因、回车
/// 不提交也不退出编辑态。
///
/// 返回这一帧的去向:`None` = 还在编辑;`Some(None)` = 放弃;
/// `Some(Some(name))` = 提交这个名字(**已经过 `validate_name` 与 `extra_err`**)。
#[allow(clippy::too_many_arguments)] // 两个调用方各自的校验/预选策略不同,拆不掉
fn name_edit_row(
    ui: &mut Ui,
    t: &Theme,
    edit_id: egui::Id,
    cols: &ColWidths,
    column: PanelColumn,
    buf: &mut String,
    focus_pending: &mut bool,
    preselect_stem: bool,
    extra_err: Option<&'static str>,
    icon: Option<crate::ui::file_icon::IconKind>,
) -> Option<Option<String>> {
    // 行宽与 `row()` 同源(见那里的说明:总宽与视口宽取大者)。
    let w = content_w(cols, column).max(ui.available_width());
    let (row_rect, _) = ui.allocate_exact_size(egui::vec2(w, ROW_H), egui::Sense::hover());
    // 整行铺一层选中底:输入框只占名称列,右边那截空着的行也得看得出
    // 「改的是这一行」。
    ui.painter()
        .rect_filled(row_rect, 2.0, theme::selection_fill(t));
    let err = crate::ui::files_dialog::validate_name(buf)
        .err()
        .or(extra_err);
    // 输入框对齐名称列 —— 用户眼里那个名字**原地**变成可编辑的,视线不用挪。
    //
    // **高度必须正好是 `ROW_H`**:`Ui::put` 收尾会按子 ui 的 `min_rect`
    // 推进布局光标(`centered_and_justified` 让 `TextEdit` 填满给它的矩形,
    // 所以那就是 `name_rect`)。矮一点点,下面每一行就整体上移一点点 ——
    // 而 `show_rows` 的虚拟滚动只管起始偏移,不检查行与行之间怎么排,
    // 编译/测试/日志全不吭声。
    let name_rect = egui::Rect::from_min_size(
        row_rect.min + egui::vec2(name_start_x_offset(), 0.0),
        egui::vec2((cols.name - name_start_x_offset()).max(60.0), ROW_H),
    );
    // F226:新建**文件夹**的幽灵行画一个文件夹图标 —— 输入框里还什么都没有,
    // 图标是用户判断"我在建文件还是建文件夹"的唯一线索。改名行不画(那一行
    // 的图标本来就由 `row()` 画着),新建文件也不画(维持 F219 的样子)。
    //
    // 必须排在 `ui.put` **之前**:`put` 会推进布局光标,之后再画就叠到下一行
    // 的位置上去了(而编译/测试全不吭声,只有人眼看得见)。
    if let Some(kind) = icon {
        crate::ui::file_icon::paint(
            ui.painter(),
            icon_rect(row_rect),
            kind,
            theme::c32(crate::ui::file_icon::color_for(kind, true, false, t)),
        );
    }
    let resp = ui.put(
        name_rect,
        egui::TextEdit::singleline(buf)
            .id(edit_id)
            .margin(egui::Margin::symmetric(2.0, 0.0)),
    );
    if *focus_pending {
        *focus_pending = false;
        // 预选中主干、留下扩展名(改名);`preselect_stem == false` 选的是
        // **整个缓冲**——新建态的调用方保证这一刻 `buf` 是空串,全选一个
        // 空串才等价于「什么都没选」,不是这个分支本身在做「原样不选」
        // (通用语义见函数文档 `preselect_stem` 那条)。只在**进编辑态那
        // 一刻**调一次 —— 每帧调的话用户拖出来的选区会被反复覆盖(同
        // `select_all` 的文档)。
        let sel_len = if preselect_stem {
            rename_stem_len(buf)
        } else {
            buf.chars().count()
        };
        select_all(ui.ctx(), edit_id, sel_len);
        resp.request_focus();
    }
    if let Some(why) = err {
        // 非法名字画红框 + 悬停说原因。**不置灰不消失** —— 用户敲到一半
        // 名字暂时非法是常态,把框收走等于把他敲的字扔了。
        ui.painter().rect_stroke(
            name_rect,
            egui::Rounding::same(2.0),
            egui::Stroke::new(1.0, theme::c32(t.danger)),
        );
        resp.clone().on_hover_text(why);
    }
    // 收口条件与路径条同源(见 `finish_path_edit` 调用处的说明):
    // 光凭 `lost_focus()` 覆盖不了「点了别处」。
    if resp.lost_focus() || resp.clicked_elsewhere() {
        if !ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            // Esc / 点别处 / 焦点被抢:**默认丢弃**。失焦最常见的原因是
            // 用户去点了别处,那不是「确认」。
            return Some(None);
        }
        if err.is_some() {
            // 回车但名字非法:不提交、也不退出 —— 但焦点已经被 `TextEdit`
            // 交出去了,得抢回来,否则用户接着敲字一个都进不去(而框还在,
            // 看上去像是键盘坏了)。
            resp.request_focus();
            return None;
        }
        return Some(Some(buf.trim().to_string()));
    }
    None
}

/// F200:改名态下的那一行 —— 转发给共用实现 `name_edit_row`。见那里的
/// 文档注释。
fn rename_row(
    ui: &mut Ui,
    t: &Theme,
    id: &str,
    cols: &ColWidths,
    column: PanelColumn,
    r: &mut crate::files::state::RenameEdit,
) -> Option<Option<String>> {
    name_edit_row(
        ui,
        t,
        rename_edit_id(id),
        cols,
        column,
        &mut r.buf,
        &mut r.focus_pending,
        true,
        None,
        // F226:改名行不画图标 —— 那一行的图标本来就由 `row()` 画着,
        // 再画一个会叠在上面。
        None,
    )
}

#[allow(clippy::too_many_arguments)] // 同 `show`:一帧要画的东西天然多
fn row(
    ui: &mut Ui,
    t: &Theme,
    e: &mullion_ssh::sftp::Entry,
    column: PanelColumn,
    selected: bool,
    cols: &ColWidths,
    owners: &crate::files::owners::OwnerNames,
    // F220:这一行是不是「已经剪切、等着落到别处」的源。只降前景色一档
    // (`t.fg_muted`),不新造色值(UI 视觉规格已冻结)。
    dimmed: bool,
) -> egui::Response {
    // `click_and_drag` 而不是 `click`(F58):行要能起拖。`clicked()` /
    // `double_clicked()` 在这个 Sense 下照旧 —— egui 只有在指针真的移出
    // 拖拽阈值之后才把这一下判成拖,原地按松仍然是点击。
    //
    // 行宽取「内容总宽」与「视口宽」的**较大者**:
    // - 总宽 > 视口 → 行要撑满内容宽,否则右边几列画在行的交互 rect 之外;
    // - 总宽 < 视口 → 行要铺满视口,否则选中高亮只有半行长,右边那片空白
    //   点不中行、也接不住 drop(`a_row_in_the_tab_host_can_actually_be_clicked`
    //   与 `dropping_on_the_blank_part_of_a_column_targets_its_current_directory`
    //   两条现有测试守着这两件事)。
    let w = content_w(cols, column).max(ui.available_width());
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, ROW_H), egui::Sense::click_and_drag());
    if selected {
        // F150:accent 半透明铺满整行 + 行首一条实色。原来画 `sunken_bg`,
        // 比 `panel_bg` 还暗 6 个亮度单位,肉眼分辨不出来 —— 用户因此以为
        // 文件面板根本没有多选(`click_row` 的 Ctrl/Shift 语义一直都在)。
        // 色条不是装饰:底色再淡也可能被行内容夺走注意力,一条实色边给出
        // 「这一段是选中的」的轮廓,连选多行时一眼能看出范围。
        theme::paint_selected_row(ui.painter(), rect, t);
    }
    let p = ui.painter();
    let font = egui::FontId::proportional(12.0);
    // F137:测宽用**真实字体**。`Painter::layout_no_wrap` 内部带按帧滑动窗口
    // 的 `LayoutJob` 缓存(`epaint-0.30.0` `text/fonts.rs` `begin_pass` 里
    // `flush_cache` 只保留「上一帧用过」的条目,不是整段清空)——**稳态下**
    // (列宽帧间不变)命中率高、很便宜;但 `truncate_to_width` 的二分查找
    // 每一步测的是不同长度的前缀,是不同的缓存 key,**列宽逐帧变化时**
    // (Task 6 拖拽进行中、或窗口连续 resize)这批中间前缀逐帧不同、命中不了,
    // 最坏情况(窄列 + 长名字全触发截断)一屏能摸到千级 `layout_no_wrap`/帧。
    // 颜色传 `Color32::WHITE` 占位、只取尺寸不画——但缓存 key 是整个
    // `LayoutJob`(含颜色),这个占位色和真正画字用的颜色各自产生一份独立
    // 缓存条目,是预期开销,不是 bug。
    let measure = |s: &str| {
        p.layout_no_wrap(s.to_owned(), font.clone(), egui::Color32::WHITE)
            .size()
            .x
    };
    // 非可操作名字画成 dim + 后缀说明:用户要能一眼看出「这个动不了」
    // 而不是点下去才发现(D16 修订)。判据是 `is_operable`,不是 `is_utf8`——
    // 后者对「线上 lossy 过的 `U+FFFD` 串」恒为真,拿它当判据会让这条
    // 说明永远画不出来(见 `mullion_ssh::sftp::RemotePath` 文档)。
    let usable = e.name.is_operable();
    let fg = if !usable {
        theme::c32(t.fg_dimmer)
    } else if dimmed {
        theme::c32(t.fg_muted)
    } else if e.kind == EntryKind::Dir {
        theme::c32(t.fg_strong)
    } else {
        theme::c32(t.fg)
    };
    // D1/F127:类型图标。判类看 `EntryKind` + 扩展名 + x 位,颜色跟
    // 可操作性、剪切降色都同源(不可操作/已剪切 → 与文字一样是 dim),
    // 不另算一套 —— 否则会出现「文字灰了图标还亮着」这种自相矛盾的行
    // (F220 代码质量复核挖出:图标原来没跟着 `dimmed` 走)。排在名称文字
    // 之前画,视觉上图标在名字左边。
    let icon_kind = crate::ui::file_icon::classify(e.kind, e.name.display().as_ref(), e.mode);
    crate::ui::file_icon::paint(
        p,
        icon_rect(rect),
        icon_kind,
        theme::c32(crate::ui::file_icon::color_for(
            icon_kind, usable, dimmed, t,
        )),
    );

    let mut label = e.name.display().to_string();
    if let (EntryKind::Symlink, Some(tgt)) = (e.kind, &e.link_target) {
        label = format!("{label} → {}", tgt.display());
    }
    if !usable {
        label = format!("{label}(名称非 UTF-8,本版无法操作)");
    }
    // 名称列的可用宽度:让出图标格子 + 间隙,右边再留一个 `SP_XS` 的
    // 呼吸位,否则截断后的省略号会紧贴着「大小」列的数字。
    let name_budget = cols.name - name_start_x_offset() - crate::ui::metrics::SP_XS;
    p.text(
        rect.left_center() + egui::vec2(name_start_x_offset(), 0.0),
        egui::Align2::LEFT_CENTER,
        // **拼完整串再截**:符号链接的 `→ target` 和「名称非 UTF-8」那句
        // 后缀都得参与预算,先截名字再拼后缀的话后缀照样溢出。
        elide(&label, name_budget, Elide::Middle, measure),
        font.clone(),
        fg,
    );
    // 名称列的可用宽度让出图标格子 + 间隙,否则长文件名会顶到大小列上——
    // 下面四列的坐标从 `col_lefts()` 取,与 `header_at()` 同源(见其文档
    // 注释),不许在这里另起一份累加。
    let lay = col_lefts(cols, column);
    // 大小(右对齐)
    let at = |k: SortKey| lay.iter().find(|c| c.1 == k).map(|&(_, _, l, w)| (l, w));
    let (size_left, size_w) = at(SortKey::Size).expect("大小列恒在");
    let size_text = if e.kind == EntryKind::Dir {
        String::new()
    } else {
        human_size(e.size)
    };
    p.text(
        egui::pos2(
            rect.left() + size_left + size_w - crate::ui::metrics::SP_XS,
            rect.center().y,
        ),
        egui::Align2::RIGHT_CENTER,
        elide(
            &size_text,
            size_w - crate::ui::metrics::SP_XS,
            Elide::End,
            measure,
        ),
        font.clone(),
        theme::c32(t.fg_mid),
    );
    // 修改时间(左对齐)
    let (mtime_left, mtime_w) = at(SortKey::Mtime).expect("修改时间列恒在");
    p.text(
        egui::pos2(
            rect.left() + mtime_left + crate::ui::metrics::SP_S,
            rect.center().y,
        ),
        egui::Align2::LEFT_CENTER,
        elide(
            &mtime_text(e.mtime),
            mtime_w - crate::ui::metrics::SP_S,
            Elide::End,
            measure,
        ),
        font.clone(),
        theme::c32(t.fg_mid),
    );
    // 权限(右对齐,不再把 uid:gid 拼在后面 —— 属主拆成了独立列)。
    let (perm_left, perm_w) = at(SortKey::Perm).expect("权限列恒在");
    p.text(
        egui::pos2(
            rect.left() + perm_left + perm_w - crate::ui::metrics::SP_XS,
            rect.center().y,
        ),
        egui::Align2::RIGHT_CENTER,
        elide(
            &perm_string(e.mode),
            perm_w - crate::ui::metrics::SP_XS,
            Elide::End,
            measure,
        ),
        font.clone(),
        theme::c32(t.fg_dim),
    );
    // 属主(右对齐)。F146:本地栏没有这一列 —— `col_lefts` 已经不返回它,
    // 这里跟着按「下标存不存在」判,不再各写一份栏别判断。
    if let Some((owner_left, owner_w)) = at(SortKey::Owner) {
        p.text(
            egui::pos2(
                rect.left() + owner_left + owner_w - crate::ui::metrics::SP_XS,
                rect.center().y,
            ),
            egui::Align2::RIGHT_CENTER,
            elide(
                &owner_text(column, e.uid, e.gid, owners),
                owner_w - crate::ui::metrics::SP_XS,
                Elide::End,
                measure,
            ),
            font,
            theme::c32(t.fg_dim),
        );
    }
    resp
}

/// 属主列文案。**本地栏恒画 `—`**,判据是 `column == PanelColumn::Local`
/// 而不是 `uid == 0` —— 远端真的有 root 拥有的文件,拿 0 当「没有属主
/// 信息」的哨兵会让那些文件的属主列也变成 `—`。
///
/// F142:远端栏优先画 `用户名:组名`,名字**还没查到或查不到**时那一段
/// 回退成数字(`deploy:10001`)。缓存与查询逻辑在 `files::owners`。
fn owner_text(
    column: PanelColumn,
    uid: u32,
    gid: u32,
    owners: &crate::files::owners::OwnerNames,
) -> String {
    if column == PanelColumn::Local {
        "—".to_string()
    } else {
        owners.text(uid, gid)
    }
}

/// F137:截断方式。
#[derive(Clone, Copy, Debug, PartialEq)]
enum Elide {
    /// 尾部省略:`2026-08-19 10:3…`。给数值/时间/权限/属主与列头标题用。
    End,
    /// 中间省略、保留扩展名:`a-very-long-fil….tar.gz`。只给名称列用 ——
    /// 一列同前缀的备份文件尾部省略之后全长一样,信息量清零。
    Middle,
}

const ELLIPSIS: &str = "…";

/// 把 `text` 截到 `max_w` 以内,截掉的地方放一个 `…`。
///
/// `measure`:测一段文字的宽度。生产侧传 `|s| painter.layout_no_wrap(...)`
/// ——**必须用真实字体测**,CJK 一个字顶两个 ASCII,按字符数估算会在中文
/// 目录里全错。测试侧传桩,于是这个函数本身不需要 egui 上下文就能测。
///
/// **前提:`measure` 对前缀单调不减**(前缀越长越宽)。二分查找依赖这一点;
/// 对正常字体成立(字形宽度非负)。
fn elide(text: &str, max_w: f32, mode: Elide, measure: impl Fn(&str) -> f32) -> String {
    if measure(text) <= max_w {
        return text.to_string();
    }
    let ellipsis_w = measure(ELLIPSIS);
    if mode == Elide::Middle {
        if let Some(tail) = ext_tail(text) {
            let tail_w = measure(tail);
            // 尾段 + 省略号吃掉超过一半预算 → 退化成尾部省略。留一个前面
            // 什么都放不下的尾巴,不如老老实实从后面截。
            if tail_w + ellipsis_w <= max_w * 0.5 {
                let head_src = &text[..text.len() - tail.len()];
                let head = truncate_to_width(head_src, max_w - tail_w - ellipsis_w, &measure);
                return format!("{head}{ELLIPSIS}{tail}");
            }
        }
    }
    // 尾部省略(也是 `Middle` 的退化路径)。
    if ellipsis_w > max_w {
        // 连一个省略号都放不下:什么都不画。画半个字符更像渲染坏了。
        return String::new();
    }
    let head = truncate_to_width(text, max_w - ellipsis_w, &measure);
    format!("{head}{ELLIPSIS}")
}

/// F200:进就地改名时该预选中前几个字符 —— **主干,不含扩展名**。
///
/// 整条全选的话用户敲第一个字连 `.tar.gz` 一起没了,而丢掉扩展名在远端
/// 只能靠他自己发现。判据复用 `ext_tail`,与列表里「截断也要留住扩展名」
/// 同一套规则,不另起一份。
fn rename_stem_len(name: &str) -> usize {
    let ext = ext_tail(name).map_or(0, |e| e.chars().count());
    name.chars().count() - ext
}

/// 从右往左取至多 **2 段**扩展名,总长(字符数)不超过 10。
///
/// `a.tar.gz` → `.tar.gz`;`a.txt` → `.txt`;`x.20260819.backup` → `.backup`
/// (两段共 16 > 10);`.bashrc` → `None`(点在开头,那是名字不是扩展名);
/// `no-ext` → `None`。
fn ext_tail(name: &str) -> Option<&str> {
    let mut best = None;
    let mut rest = name;
    for _ in 0..2 {
        let Some((head, _)) = rest.rsplit_once('.') else {
            break;
        };
        if head.is_empty() {
            break;
        }
        // `head` 是 `rest` 的前缀,而 `rest` 是 `name` 的前缀 ——
        // `head.len()` 因此也是 `name` 里的字节偏移。
        let cand = &name[head.len()..];
        if cand.chars().count() > 10 {
            break;
        }
        best = Some(cand);
        rest = head;
    }
    best
}

/// `s` 里能放进 `budget` 的最长**前缀**(切在 `char` 边界上)。
///
/// 二分而不是逐字符递减:一屏有几十行 × 五列,长名字逐字符退让会把
/// `layout_no_wrap` 调用次数推到每帧上万次。
fn truncate_to_width<'a>(s: &'a str, budget: f32, measure: &impl Fn(&str) -> f32) -> &'a str {
    if measure(s) <= budget {
        return s;
    }
    let bounds: Vec<usize> = s
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(s.len()))
        .collect();
    // 找最大的 `lo` 使 `s[..bounds[lo]]` 放得下。`lo = 0`(空串)恒满足。
    let (mut lo, mut hi) = (0usize, bounds.len() - 1);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if measure(&s[..bounds[mid]]) <= budget {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    &s[..bounds[lo]]
}

/// F300:按**像素**把 `s` 中段省略到 `max_w` 以内。放得下原样返回。
///
/// 省略本身交给 `reveal::elide_middle`(按字符预算,保头、尾留约 2/3 ——
/// 路径的尾部是认路径的关键);这里只二分出「多少个字符恰好放得下」。
/// 度量由调用方给(`measure`),纯函数、可脱离 egui 单测。
pub(crate) fn fit_middle(s: &str, max_w: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(s) <= max_w {
        return s.to_owned();
    }
    let n = s.chars().count();
    let (mut lo, mut hi) = (1usize, n);
    let mut best = crate::files::reveal::elide_middle(s, 1);
    while lo <= hi {
        let mid = (lo + hi) / 2;
        let cand = crate::files::reveal::elide_middle(s, mid);
        if measure(&cand) <= max_w {
            best = cand;
            lo = mid + 1;
        } else {
            hi = mid - 1;
        }
    }
    best
}

/// 两栏之一。定义搬去了 `crate::files`(纯逻辑层,`drag.rs` 的落点判据要
/// 拿它当参数),这里重导出让老的引用路径继续可用。
pub use crate::files::PanelColumn;

/// F278:一次递归搜索的界面状态。
#[derive(Default)]
pub struct Find {
    /// 搜索框缓冲。
    pub buf: String,
    /// 刚打开搜索条、**还没把键盘焦点要过来**。渲染那侧要一次就清掉。
    ///
    /// 用一次性标志而不是「每帧发现没焦点就抢回来」:无条件每帧
    /// `request_focus()` 会让两个输入框互抢,先进去的那个永远
    /// `lost_focus()` 不了、退不出来。
    pub focus_pending: bool,
    /// 正在跑(或刚跑完)的那次遍历。`None` = 搜索条开着、还没按过 Enter。
    pub walk: Option<crate::files::find::Walk>,
    /// `walk` 那一次的序号,对齐 `PanelFrame::find_seq`。
    pub seq: u64,
}

/// 一帧要画的两栏 + 列选项(F50)。
pub struct PanelFrame {
    pub remote: PaneState,
    pub local: PaneState,
    /// F120:该会话配置的远端书签,原样转给远端栏画书签条。纯数据,空
    /// `Vec` 是安全默认——符合 `Default` impl 文档下面那条「加字段前先想
    /// 清楚」的约束。
    pub bookmarks: Vec<mullion_store::Bookmark>,
    /// F154:该会话配置的**本地**书签,转给本地栏。与 `bookmarks` 分两份的
    /// 理由见 `mullion_store::SftpPrefs::local_bookmarks`。
    pub local_bookmarks: Vec<mullion_store::Bookmark>,
    /// F139:这个标签绑着会话记录没有(`Tab::session_id.is_some()`)。没绑就
    /// 没地方存书签,☆ 按钮置灰。默认 `false` —— 与这个结构体
    /// 「新标签初值 / 借用过桥占位」的双重语境约定一致(见 `Default` 的说明):
    /// 不知道的时候按"不能写"处理,最坏结果是少一个功能,不是静默丢数据。
    pub session_bound: bool,
    /// F6/Tab 换焦点(设计 D23):面板内键盘动作(进目录/上级/刷新/切隐藏/
    /// 移动选中)作用在哪一栏。纯 UI 状态,安全默认值(`Remote`),同样符合
    /// 上面那条「加字段前先想清楚」的约束。
    pub active_column: PanelColumn,
    /// F220:这个标签的远端剪贴板。`None` = 空。
    ///
    /// **per-tab**(设计 B4):里面装的是绝对路径,只对当前这条连接有意义。
    /// 挂在这里而不是 `App` 上,语义就零歧义 —— 切到别的标签自然是空的。
    ///
    /// 默认 `None` 是安全值,符合这个结构体 `Default` 那条「加字段前先想
    /// 清楚」的约束(它同时当新标签初值和借用过桥的占位):过桥期间被
    /// `mem::take` 换成 `None` 又原样放回,窗口极短、期间没人读它。
    pub clip: Option<RemoteClip>,
    /// F278:这一栏此刻开着的递归搜索。`None` = 没开(默认)。
    ///
    /// **是纯数据,符合 `impl Default for PanelFrame` 上方那条警告** ——
    /// `None` 是真实可用的初值,不是编出来的假值。搜索任务的句柄**不在这里**,
    /// 走 `track_sftp_task` 进 `TerminalTab::sftp_tasks`(那条警告点名禁止的
    /// 正是「后台任务句柄进 PanelFrame」)。
    ///
    /// 只有远端栏用得上(本切片范围),所以挂在 `PanelFrame` 上而不是
    /// `PaneState` 上 —— 挂进 `PaneState` 的话本地栏也会平白多出一个
    /// 永远是 `None` 的字段。
    pub find: Option<Find>,
    /// F278:起搜计数器。每起一次搜索 +1,发出去的 `list_dir` 带着它,回来
    /// 对不上就丢 —— 取消/换目录/换机器一律靠递增它作废在途的结果,
    /// **绝不 abort**(`sftp_tasks` 是混合池,见 `reopen_sftp_on_focused_host`
    /// 上方那段长注释)。
    pub find_seq: u64,
}

impl Default for PanelFrame {
    /// **是每个终端标签的初始状态,也是 `app.rs` 里临时"挪出/放回"这个
    /// 结构体时 `std::mem::take` 要求的占位值**(见 `App::window_event` 里
    /// `Present` 分支的说明:侧栏渲染要 `&mut PanelFrame`,而同一帧里
    /// `UiFrame::automation` 借的是同一个标签的另一个字段,`self.tabs` 借不出
    /// 一份可变一份不可变,只能把 `PanelFrame` 整体挪成不再借用 `self.tabs`
    /// 的本地值)。两个用途凑巧用的是同一份初值,不是巧合之外的耦合——占位
    /// 窗口极短,期间没有任何代码会读到它。
    ///
    /// **给这个结构体加字段前先想清楚**:同一份初值要同时当「新标签的起始
    /// 状态」和「借用过桥期间的临时占位」。今天两栏都是纯数据,怎么填都无害;
    /// 哪天加进来一个「没有安全默认值」的字段(sftp handle、后台任务句柄),
    /// 这里就会被迫编一个假的出来,而编译器对这种双重语境一声不吭 ——
    /// 那种字段该挂到 `TerminalTab` 上,不该进 `PanelFrame`。
    fn default() -> Self {
        Self {
            remote: PaneState::new(mullion_ssh::sftp::RemotePath::from_bytes(b"/".to_vec())),
            local: PaneState::new(crate::files::local::default_local(None, None)),
            bookmarks: Vec::new(),
            local_bookmarks: Vec::new(),
            session_bound: false,
            active_column: PanelColumn::default(),
            clip: None,
            find: None,
            find_seq: 0,
        }
    }
}

impl PanelFrame {
    /// 用会话配置的默认本地目录 + 书签开一个新标签。`default_local` 直接转给
    /// `files::local::default_local`(`None` = 用户主目录);远端目录不在这里
    /// 决定 —— 连接尚未建立时根本没有远端可拿,拿真实登录目录/配置值是
    /// `app.rs::spawn_sftp_open` 建立连接后才做的事。
    ///
    /// `session_bound`:F139 —— 这个标签有没有 `SessionId`。**显式参数而不是
    /// 事后赋值**:加参数的话编译器会逼每个调用点表态,漏一个就编译不过;
    /// 而 `frame.session_bound = ...` 那种写法漏了没人提醒,表现是某种标签
    /// 里的 ☆ 永远置灰,而用户只会觉得"这功能坏了"。
    ///
    /// `show_hidden`:F253 —— `Settings::show_hidden_files` 那个**初始值**。
    /// 同 `session_bound` 的理由做成显式参数:漏一处的表现是「某种标签里
    /// `.claude/` 就是不出现」,而那正是这一条要修的病。
    pub fn new(
        default_local: Option<&str>,
        bookmarks: Vec<mullion_store::Bookmark>,
        local_bookmarks: Vec<mullion_store::Bookmark>,
        session_bound: bool,
        show_hidden: bool,
    ) -> Self {
        let mut out = Self {
            // F231:会话没配默认本地目录时,开在本地收藏的第一条。收藏顺序即
            // 数组顺序(F121 的既有约定),所以"第一条"就是 `first()`。
            //
            // 这一行必须排在 `local_bookmarks` **之前**:字段初始化顺序就是
            // 求值顺序,写反了 `local_bookmarks` 已经被移动进结构体,借不到。
            local: PaneState::new(crate::files::local::default_local(
                default_local,
                local_bookmarks.first().map(|b| b.path.as_str()),
            )),
            bookmarks,
            local_bookmarks,
            session_bound,
            ..Self::default()
        };
        out.reseed_hidden(show_hidden);
        out
    }

    /// F253:把「显示 `.` 开头的项」刷进**两栏**。
    ///
    /// 两个调用点:新开面板(`new`,种初始值)与设置弹窗点「确定」
    /// (`App::take_settings_draft`,刷已经开着的面板)。抽成一份是因为
    /// 「刷两栏」这个判据在两处一模一样,各写一遍就会漂。
    ///
    /// **不碰 `PaneState` 的其它字段**:选中集、滚动位置、加载态都跟这个
    /// 开关无关 —— 顺手重置的话,用户在设置里勾一下,面板的选中就没了。
    pub fn reseed_hidden(&mut self, on: bool) {
        self.remote.show_hidden = on;
        self.local.show_hidden = on;
    }

    /// 键盘焦点当前落在哪一栏,连同它的状态一起给(设计 D23:F6/Tab 换焦点)。
    pub fn active_state(&self) -> (PanelColumn, &PaneState) {
        match self.active_column {
            PanelColumn::Remote => (PanelColumn::Remote, &self.remote),
            PanelColumn::Local => (PanelColumn::Local, &self.local),
        }
    }

    /// 同 [`Self::active_state`],可变版本 —— `↑`/`↓` 移动选中项要直接改
    /// `PaneState::selected`,不经过 `apply_*_file_action` 那条异步链路
    /// (选中项是纯 UI 状态,不触发网络请求)。
    pub fn active_state_mut(&mut self) -> &mut PaneState {
        match self.active_column {
            PanelColumn::Remote => &mut self.remote,
            PanelColumn::Local => &mut self.local,
        }
    }

    /// F278:无条件作废在途搜索。换机器/主动关闭这类「身份变了」的场合用。
    ///
    /// **两头都要动**:只清 `find` 而不递增 `find_seq`,在途的 `FindListed`
    /// 回来时序号仍然对得上,会被**下一次**搜索当成自己的结果收下。
    pub fn drop_find(&mut self) {
        self.find_seq += 1;
        self.find = None;
    }

    /// F278:远端栏要换到 `dir` 了 —— **根变了才**作废在途搜索。
    ///
    /// **判据是「目标目录 ≠ 当前 cwd」,不是「这个动作叫什么」。**
    /// 按动作名列举的那一版漏掉了同机重连(`accept_sftp_opened` 压根不经过
    /// `apply_remote_file_action`),而「列举式门控在加档时必然漏」是本项目
    /// 反复踩中的形状。换成内容判据之后,凡是会换根的路径都只能从
    /// `begin_load` 前面过,一处也漏不掉。
    ///
    /// 这个判据同时天然放过 `Refresh`:它的目标就是当前 cwd,搜索中按 F5
    /// 结果不该消失。
    ///
    /// **换机器不能用这个**,要用 `drop_find`:新机器上的路径字符串完全可能
    /// 与旧机器相同,那时"根没变"而列表里全是另一台机器上的文件。
    pub fn drop_find_on_reroot(&mut self, dir: &mullion_ssh::sftp::RemotePath) {
        if self.find.is_some() && *dir != self.remote.cwd {
            self.drop_find();
        }
    }
}

/// 默认侧栏宽度(point)。见 `UiState::files_sidebar_w` 的文档注释 ——
/// 该字段用 `0.0` 当「还没拖过」的哨兵,真正的默认值代入在这里。
const DEFAULT_SIDEBAR_W: f32 = 360.0;

/// F262:侧栏的远端栏此刻**是从哪块分屏起来的**。
///
/// 用户实报:分屏多的时候,`Ctrl+Shift+B` 调出来的侧栏看不出归属 —— 它跟着
/// 哪块 pane 的目录、上传下载又会落到谁那儿,屏幕上一个字都没写。
pub struct OwnerTag<'a> {
    /// 分屏序号,从 1 起。**跟标题条同源**(`TitleView::index`)—— 各算一遍
    /// 的话,标题条写「分屏 2」、侧栏写「分屏 3」,用户两边对不上。
    pub index: usize,
    /// F62 语义色。`None` = 这条会话没设色(或没有会话记录),那就只写字、
    /// 不画竖条 —— 编一个默认色等于凭空多一种颜色,而色是 F61/F62 的信道。
    pub color: Option<egui::Color32>,
    /// F265:节点名(会话名,或没有会话记录时的 `user@host`)。`None` = 这块
    /// pane 还没连上。用户实报:序号答不出「这一栏通向哪台机器」,而那才是
    /// 上传下载会落到谁那儿的判据。
    ///
    /// **借用而不是 `String`**:每帧都要建一次 `OwnerTag`,拷一个名字是白拷。
    pub name: Option<&'a str>,
    /// F265:图标。走 `pane_title::icon_of` 这同一个出口(属于项目就用项目的
    /// 图标)—— 各挑各的话,侧栏画会话图标、标题条画项目图标,同一块 pane 在
    /// 两处长得不一样。`None` = 没配图标,那就只空着,不编一个默认图形。
    ///
    /// **借用**:`IconSpec.value` 装的是 .ico 正文的 base64,每帧 clone 一份
    /// 是几十 KB 的无谓拷贝(T3)。
    pub icon: Option<&'a mullion_store::IconSpec>,
}

/// F262:从**这一帧的标题条真值**里认出侧栏的归属分屏。
///
/// `pane` 是 `app.rs` 在侧栏「关→开」那一帧记下的焦点 pane(远端栏正是在那
/// 一帧被同步到它的目录上的,见 `App::sync_files_to_focused_pane`)。
///
/// 三种情况明确**不写**,因为都不是「唯一归属」:
/// - 只有一块分屏(`titles.len() < 2`):没有别的 pane 可混淆,写出来是噪音;
/// - 没记下(`pane == None`):标签宿主(SFTP 节点标签压根没有 pane)、
///   或侧栏是上一个版本留下来就开着的;
/// - 记下的那块 pane 已经不在这一帧的标题里(用户把它关了/换了标签)。
///
/// **拿 `titles` 当真值而不是自己存一份 `pane → 序号/颜色`**:那种映射表在
/// 用户关掉 pane、换节点之后没人清(F160~F163 踩过的「意图表换节点没人清」
/// 同一形状)。这里每帧现查,查不到就不写,天然自愈。
pub fn owner_tag<'a>(
    titles: &[crate::ui::pane_title::TitleView<'a>],
    pane: Option<mullion_core::layout::PaneId>,
) -> Option<OwnerTag<'a>> {
    if titles.len() < 2 {
        return None;
    }
    let pane = pane?;
    let v = titles.iter().find(|v| v.geom.id == pane)?;
    Some(OwnerTag {
        index: v.index,
        // 取 `PaneTitle` 这个落点:侧栏写的就是「那块 pane」,跟标题条是同一
        // 条信道。用户在会话里没勾 `PaneTitle` 就说明他不想让这块色出现在
        // 「pane 的身份」上,侧栏不该绕过这个意思。
        color: v
            .appearance
            .and_then(|a| crate::ui::badge::should_paint(a, mullion_store::ColorTarget::PaneTitle)),
        name: v.host.filter(|s| !s.trim().is_empty()),
        icon: crate::ui::pane_title::icon_of(v.appearance, v.project_icon),
    })
}

/// F262/F265:栏头那句话。抽成纯函数是为了让守护钉在文本本身上。
///
/// 有节点名就只写节点名 —— 那才是用户要的那条信息(「这一栏通向哪台机器」)。
/// **拿不到名字才退回「远端 · 分屏 N」**:还没连上的 pane 没有名字,这时候
/// 一个字都不写的话栏头会空掉,反而比原来更糟。
pub fn owner_header_text(name: Option<&str>, index: usize) -> String {
    match name {
        Some(n) => n.to_string(),
        None => format!("远端 · 分屏 {index}"),
    }
}

/// F262/F265:画栏头(一条 F62 语义色竖条 + 图标 + 节点名)。
///
/// **画在宿主里、`show()` 之前**,不进 `show()`:这是「这一栏属于谁」的外部
/// 事实,`show()` 只认自己那份 `PaneState`。画在这里还顺带把布局光标往下推
/// 一行,`show()` 里 `body_h` 用的是 `available_height()`,自己就让开了。
fn owner_header(ui: &mut egui::Ui, t: &Theme, tag: &OwnerTag) {
    ui.horizontal(|ui| {
        if let Some(c) = tag.color {
            // 竖条跟 pane 标题条、会话列表行用同一个出口(`badge`),不自己
            // 画一个宽度/圆角都对不上的。
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(crate::ui::badge::EDGE_BAR_W, ROW_H),
                egui::Sense::hover(),
            );
            crate::ui::badge::paint_edge_bar(ui.painter(), rect, crate::ui::badge::Side::Left, c);
        }
        // F265:图标。**底色用 `tag.color` 这同一个值**,不再算一遍 —— 标题条
        // 那边垫的就是 `should_paint(a, PaneTitle)`,两处各求一次必然漂。
        if let Some(icon) = tag.icon {
            let side = crate::ui::pane_title::icon_side(ROW_H);
            let (r, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
            crate::ui::badge::paint_icon(ui.painter(), r, icon, tag.color);
        }
        // `fg_dim`:这是个身份标记,不是内容。跟栏底状态行同一档。
        ui.colored_label(theme::c32(t.fg_dim), owner_header_text(tag.name, tag.index));
    });
}

/// 侧栏宿主(设计 D1 的宿主之一)。**上下堆叠**:侧栏典型宽 320~450px,
/// 左右并排后每栏只剩 160~220px,四列排不下;而把侧栏加宽到 560px 会
/// 压扁终端列数,让远端 TUI 重排得很难看(设计 D4)。
///
/// **这是 T4 的真实注入点**:`SidePanel` 参与 egui 的 Panel 空间分配,
/// `ui/mod.rs::build_ui` 末尾 `ctx.available_rect()` 拿到的中央区因此变窄,
/// 下一帧 `App::compute_geoms` 用它重算列数,`apply_geometry` 发一次
/// `window_change`(T4)。**若把这里换成 `egui::Area`**——Area 不参与 Panel
/// 的空间分配,中央区不会变窄,这条链会在源头断掉(`ui::mod::tests::
/// opening_the_files_sidebar_shrinks_the_central_area` 守着这一点)。
///
/// `generation`:侧栏属主标签的世代号,原样转给 `show()` 拼 `ScrollArea`
/// 持久化 id——同一个根 `ui.id`(`SidePanel::right("files")` 恒定)跨标签
/// 复用,不掺这个号,标签 A 侧栏滚过的偏移量会被标签 B 的侧栏继承
/// (代码复核挖出的真 bug,见 `scroll_id_salt` 的文档)。
///
/// `panel_focused`:F6(设计 D23)——键盘焦点此刻是不是在这个面板上(不区分
/// 远端/本地,那是 `frame.active_column` 的事)。传下去给 `show()` 各自跟
/// `active_column` 相与,决定画不画焦点边框。
///
/// `drop_in`:F52 —— 此刻从资源管理器拖着几个文件悬在窗口上,只转给远端栏
/// (理由见 `show` 的同名参数)。
/// F144 的内缩量。跟 `content()` 里那个 `pad` 是同一档 —— 抽出来是为了
/// 「两个宿主必须一致」这件事有个单一出处,而不是靠两处各写一遍 `SP_XS`。
fn column_pad() -> egui::Vec2 {
    egui::vec2(crate::ui::metrics::SP_XS, crate::ui::metrics::SP_XS)
}

/// F199:这一帧有没有在 `rect` 里按下鼠标。
///
/// 用 `ui.rect_contains_pointer` 而不是 `rect.contains(pos)`:前者还要求这一层
/// **没被别的东西盖住** —— 删除确认框正好浮在面板上,拿裸矩形判的话点确认框
/// 也会被算成「点了面板」。
///
/// `any_pressed` 不区分左右键:右键弹菜单同样是在跟这一栏打交道,焦点该跟过来。
fn pressed_inside(ui: &egui::Ui, rect: egui::Rect) -> bool {
    ui.input(|i| i.pointer.any_pressed()) && ui.rect_contains_pointer(rect)
}

/// F387:侧栏 `×` 的固定 id,测试靠它 `read_response` 取回矩形去点。
fn sidebar_close_id() -> egui::Id {
    egui::Id::new("files_sidebar_close")
}

#[allow(clippy::too_many_arguments)] // 同 `show`/`content`:一帧要画的东西天然多
pub fn sidebar(
    ctx: &egui::Context,
    t: &Theme,
    ui_state: &mut crate::ui::UiState,
    generation: u64,
    panel_focused: bool,
    frame: &mut PanelFrame,
    drop_in: usize,
    focus_click: &mut bool,
    rel_base: Option<&[u8]>,
    // F301:远端栏的登录目录,原样转给远端栏的 `BookmarkView::home`。
    remote_home: Option<&[u8]>,
    owner: Option<&OwnerTag>,
) -> (Option<FileAction>, Option<FileAction>) {
    let mut out = (None, None);
    let mut hit: Option<PanelColumn> = None;
    let mut close = false;
    let default_w = if ui_state.files_sidebar_w > 0.0 {
        ui_state.files_sidebar_w
    } else {
        DEFAULT_SIDEBAR_W
    };
    let resp = egui::SidePanel::right("files")
        .resizable(true)
        .default_width(default_w)
        .width_range(280.0..=640.0)
        .frame(
            egui::Frame::none()
                .fill(theme::c32(t.panel_bg))
                .stroke(theme::stroke(t))
                // F138:内容不贴边。左右比上下宽 —— 横向是「内容 vs 边框」的
                // 关系,纵向相邻的是别的面板,那边本就有分隔线垫着。取值只从
                // `metrics` 的间距五档里选,不写裸数字。
                .inner_margin(egui::Margin::symmetric(
                    crate::ui::metrics::SP_S,
                    crate::ui::metrics::SP_XS,
                )),
        )
        .show(ctx, |ui| {
            annotate::mark(ui.ctx(), "文件侧栏", ui.max_rect());
            // F387:侧栏顶部一条窄头,右端放与分屏标题条同款的 `×`。从前关侧栏只有
            // 快捷键和菜单两个入口。先画头、再取 `available_height`,上下两栏的
            // 4:6 比例按扣掉头之后的高度算。
            // 必须 `allocate_ui_with_layout` 限高:裸 `with_layout` 会吃掉整个可用矩形,
            // 下面两栏就没有高度了。
            let head = egui::vec2(ui.available_width(), ROW_H);
            ui.allocate_ui_with_layout(
                head,
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    let r = crate::ui::pane_title::close_button(ui, sidebar_close_id(), t)
                        .on_hover_text("关闭文件面板");
                    annotate::mark(ui.ctx(), "文件侧栏/关闭按钮", r.rect);
                    close = r.clicked();
                },
            );
            let h = ui.available_height();
            // A3:比例**跟着远端走,不跟着位置走** —— 侧栏是「终端为主 +
            // 文件为辅」的场景,辅助视图里远端才是主体。所以上面(本地)0.4、
            // 下面(远端)0.6。
            ui.allocate_ui(egui::vec2(ui.available_width(), h * 0.4), |ui| {
                // 裁到本栏之内,理由同 `content()` 里两栏各自那句 `set_clip_rect`。
                ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                // F144:裁剪区照旧,布局预算内缩一档。理由同 `content()` ——
                // 见那里那段长注释;两处必须一起改,否则同一个控件在标签
                // 宿主里不缺角、在侧栏里缺角。
                let inner = ui.max_rect().shrink2(column_pad());
                // F199:判在 `show()` **之前** —— 面板内的控件会消费掉这次按下,
                // 之后再问 `any_pressed` 就问不出来了。
                if pressed_inside(ui, inner) {
                    hit = Some(PanelColumn::Local);
                }
                ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                    out.1 = show(
                        ui,
                        t,
                        "本地",
                        generation,
                        PanelColumn::Local,
                        &mut frame.local,
                        panel_focused && frame.active_column == PanelColumn::Local,
                        BookmarkView {
                            list: &frame.local_bookmarks,
                            // F187:同 `content()` 里本地栏那处 —— 全局收藏夹,
                            // 没有 `SessionId` 也能收。两处必须一起改。
                            can_edit: true,
                            // 本地栏的主目录走 `local::home_dir_cached()`,
                            // 不经 `BookmarkView::home`(那个字段专给远端栏)。
                            home: None,
                        },
                        0,
                        &mut ui_state.files_cols,
                        frame.clip.as_ref(),
                        // F250:本地栏不给相对路径 —— 基准是远端分屏报的目录(L1)。
                        None,
                        // F278:本地栏没有搜索(本切片范围)。
                        None,
                    );
                });
            });
            ui.separator();
            // **必须跟本地栏一样包一层把矩形限死**。直接 `show(ui, ..)` 的话
            // `ui.max_rect()` 是**整条侧栏**(egui 的 `max_rect` 是 ui 建出来
            // 那一刻的预算,不随 cursor 往下走而缩),于是 `show()` 开头那个
            // 覆盖整栏的右键菜单宿主(`ui.interact(ui.max_rect(), ..)`)会连
            // 上面的本地栏一起罩住 —— 它注册在本地栏所有控件之后,同层后注册者
            // 压在上面,本地栏的 ↑/⟳/☆/▾ 和路径条**一个都点不中**(v0.1.55
            // 用户实测)。守护:`tests::the_sidebar_local_column_still_receives_
            // clicks_under_the_remote_column`。
            ui.allocate_ui(ui.available_size(), |ui| {
                ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                // F144:同本地栏,见上面。
                let inner = ui.max_rect().shrink2(column_pad());
                // F199:同本地栏,判在 `show()` 之前。
                if pressed_inside(ui, inner) {
                    hit = Some(PanelColumn::Remote);
                }
                ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                    // F262:栏头只给远端栏 —— 本地栏是**本机**的目录,跟哪块
                    // 分屏没有关系,给它写「分屏 N」是假的。
                    if let Some(tag) = owner {
                        owner_header(ui, t, tag);
                    }
                    out.0 = show(
                        ui,
                        t,
                        "远端",
                        generation,
                        PanelColumn::Remote,
                        &mut frame.remote,
                        panel_focused && frame.active_column == PanelColumn::Remote,
                        BookmarkView {
                            list: &frame.bookmarks,
                            can_edit: frame.session_bound,
                            home: remote_home,
                        },
                        drop_in,
                        &mut ui_state.files_cols,
                        frame.clip.as_ref(),
                        rel_base,
                        Some(&mut frame.find),
                    );
                });
            });
        });
    // 把这一帧的实际宽度读回来。**注意它只是个镜像,驱动不了任何东西**:
    // egui 0.30 的 `SidePanel::show_inside_dyn` 先取 `default_width`,紧接着
    // 只要 `PanelState::load` 在 memory 里找得到这个 id 的存档就整个覆盖掉
    // (`egui-0.30.0/src/containers/panel.rs`)。也就是说除了**第一帧**,上面那个
    // `default_w` 都不生效,宽度由 egui 自己的持久化状态说了算。
    // 以后要做「宽度按会话记住」,光把值存进这个字段不够 —— 得连带清掉
    // egui memory 里对应的 `PanelState`,否则改了也看不见。
    ui_state.files_sidebar_w = resp.response.rect.width();
    // F387:点 `×` = 关侧栏,与菜单里「文件面板」开关走同一个字段。
    if close {
        ui_state.files_sidebar_open = false;
    }
    // F59:把外框矩形留给下一帧的拖出交接判据(见 `UiState::files_panel_rect`)。
    ui_state.files_panel_rect = Some(resp.response.rect);
    // F199:点了哪一栏就切到哪一栏,并告诉 `app.rs` 键盘焦点该跟到面板上。
    if let Some(c) = hit {
        frame.active_column = c;
        *focus_click = true;
    }
    out
}

/// 标签宿主(设计 D1/D4 的另一个宿主)。**左右并排**,占满整个内容区 ——
/// 这种标签没有终端要跟它抢宽度,四列都排得下(跟 `sidebar` 的上下堆叠
/// 正好相反,D4 的取舍点就在这:侧栏窄、标签宿主宽)。
///
/// 用 `egui::CentralPanel`——按 egui 的 Panel 空间分配规则,它会贪婪吃掉
/// 调用时刻还剩的全部区域,所以 `ui/mod.rs::build_ui` 里必须把它排在本帧
/// **最后一个** panel 类部件之后调用,否则排在它之后 show 的
/// `TopBottomPanel`/`SidePanel` 会被顶掉。
///
/// 这种标签没有 `Workspace`——`App::compute_geoms` 对它恒短路为空
/// (`active_ws()` 返回 `None`),T4(reflow 发 `window_change`)在这条路径上
/// 无从谈起:没有 PTY,没有列数这个概念,`central_px` 缩到多小都不会喂进
/// GPU 那条画终端的路径(它只在 `panes` 非空时才跑,见 `render_frame`)。
///
/// `generation`:标签宿主自身的世代号,原样转给 `show()` 拼 `ScrollArea`
/// 持久化 id——`CentralPanel` 的根 `ui.id` 恒为 `(viewport_id, "central_panel")`
/// 跨标签复用,不掺这个号,标签 A 滚过的偏移量会被标签 B 继承
/// (代码复核挖出的真 bug,见 `scroll_id_salt` 的文档)。
///
/// `panel_focused`:同 `sidebar` 的同名参数。标签宿主按 `effective_focus`
/// 的第三条规则理论上恒为 `true`(活动标签是 Files → 焦点恒在面板上),但
/// 判据只留在 `effective_focus_of` 一处——这里原样转发调用方算好的值,不在
/// `files_panel.rs` 里重新假设一遍。
///
/// `drop_in`:同 `sidebar` 的同名参数。
///
/// `panel_rect`:F59 —— 把本帧的外框矩形写回去,给下一帧的拖出交接判据用。
/// 独立出参而不是收整个 `UiState`:标签宿主刻意不认识 `UiState`(上面
/// `cols` 那段同理),多收一个可变引用会把这条边界打掉。
#[allow(clippy::too_many_arguments)] // 同 `show`:一帧要画的东西天然多
pub fn content(
    ctx: &egui::Context,
    t: &Theme,
    generation: u64,
    panel_focused: bool,
    frame: &mut PanelFrame,
    drop_in: usize,
    cols: &mut ColWidths,
    panel_rect: &mut Option<egui::Rect>,
    focus_click: &mut bool,
    rel_base: Option<&[u8]>,
    // F301:同 `sidebar` 的同名参数。
    remote_home: Option<&[u8]>,
) -> (Option<FileAction>, Option<FileAction>) {
    let mut out = (None, None);
    let mut hit: Option<PanelColumn> = None;
    egui::CentralPanel::default()
        .frame(
            egui::Frame::none()
                .fill(theme::c32(t.panel_bg))
                .stroke(theme::stroke(t))
                // F138:同 `sidebar`,见那里的注释。
                .inner_margin(egui::Margin::symmetric(
                    crate::ui::metrics::SP_S,
                    crate::ui::metrics::SP_XS,
                )),
        )
        .show(ctx, |ui| {
            annotate::mark(ui.ctx(), "文件标签", ui.max_rect());
            // F59:见本函数 `panel_rect` 参数的说明。
            *panel_rect = Some(ui.max_rect());
            // **两栏的矩形自己切,不走 `ui.horizontal` + `allocate_ui`**:
            // 在 `horizontal` 布局里 `ui.available_height()` 给的是**当前这一行**
            // 的高度(这里是 18pt),不是整块内容区。照它分配的话两栏各只有一行
            // 高,`ScrollArea` 视口被压扁、行的交互 rect 宽度塌成 0 ——
            // 画面上文字照旧(`painter` 直接按坐标画),但整个标签宿主里
            // **一行都点不中**。这是 D4a 做拖拽时才暴露出来的既存 bug。
            let full = ui.max_rect();
            let gap = crate::ui::metrics::SP_S;
            let half = ((full.width() - gap) * 0.5).max(0.0);
            // F144:**裁剪区照旧,布局预算内缩一档**。两者必须错开,一起缩
            // 等于没缩 —— 控件是从 `max_rect.min` 起画的,`clip_rect` 跟着
            // 缩到同一个位置,描边照样贴边被切(实现时真踩过一次)。
            //
            // 裁剪区维持原样是 B1 定的(见下面 `set_clip_rect` 那段);内缩
            // 布局预算是为了让控件从裁剪边往里让出 SP_XS,圆角描边的外半
            // 像素有地方落。不让的话用户看到的是「↑ 按钮左边缺 1/4 圆弧」
            // 「路径条控件没有上边框」(v0.1.56 实测报的两条)。
            //
            // 外框那一档留白是 `CentralPanel` 的 `inner_margin` 给的(F138),
            // 管不到这里 —— 两栏是在它之内再切一刀,那一刀上本来一点余量
            // 都没有。守护:`tests::panel_content_does_not_touch_the_clip_edge`。
            let pad = column_pad();
            let left = egui::Rect::from_min_size(full.min, egui::vec2(half, full.height()));
            let right =
                egui::Rect::from_min_max(egui::pos2(full.max.x - half, full.min.y), full.max);
            // F199:两栏的命中判在 `show()` 之前一次判完 —— 面板里的控件会
            // 消费掉这次按下,之后再问 `any_pressed` 就问不出来了。判据用两栏
            // 各自的**裁剪矩形**(`left`/`right`),不用内缩后的布局预算:
            // 点在那一圈 SP_XS 留白上,用户的意思也是「我在点这一栏」。
            if pressed_inside(ui, left) {
                hit = Some(PanelColumn::Local);
            } else if pressed_inside(ui, right) {
                hit = Some(PanelColumn::Remote);
            }
            ui.scope_builder(egui::UiBuilder::new().max_rect(left.shrink2(pad)), |ui| {
                // B1:**必须显式裁剪**。`max_rect` 只是布局预算,子 ui 的
                // `clip_rect` 默认原样继承父 painter(`egui-0.30.0`
                // `ui.rs::new_child` 直接 `clone()` 父 `painter`,不看
                // `max_rect`)——`CentralPanel` 的裁剪范围横跨整个内容区、
                // 两栏共用,不裁的话本栏画出界的东西(滚动条、超宽内容)
                // 会一路画进右栏(实测证实,见
                // `tests::the_two_columns_get_independent_non_overlapping_scroll_areas`)。
                ui.set_clip_rect(left);
                out.1 = show(
                    ui,
                    t,
                    "本地",
                    generation,
                    PanelColumn::Local,
                    &mut frame.local,
                    panel_focused && frame.active_column == PanelColumn::Local,
                    BookmarkView {
                        list: &frame.local_bookmarks,
                        // F187:本地收藏夹是**全局**的(存 settings.toml),
                        // 不挂会话 —— 所以没有 `SessionId` 也照样能收。
                        // 快速连接开的标签、SFTP 独立标签都该能用 ☆。
                        can_edit: true,
                        home: None,
                    },
                    0,
                    cols,
                    frame.clip.as_ref(),
                    // F250:本地栏不给相对路径 —— 基准是远端分屏报的目录(L1)。
                    None,
                    // F278:本地栏没有搜索(本切片范围)。
                    None,
                );
            });
            ui.painter()
                .vline(full.center().x, full.y_range(), theme::stroke(t));
            ui.scope_builder(egui::UiBuilder::new().max_rect(right.shrink2(pad)), |ui| {
                // B1:同左栏,见上面的注释。
                ui.set_clip_rect(right);
                out.0 = show(
                    ui,
                    t,
                    "远端",
                    generation,
                    PanelColumn::Remote,
                    &mut frame.remote,
                    panel_focused && frame.active_column == PanelColumn::Remote,
                    BookmarkView {
                        list: &frame.bookmarks,
                        can_edit: frame.session_bound,
                        home: remote_home,
                    },
                    drop_in,
                    cols,
                    frame.clip.as_ref(),
                    rel_base,
                    Some(&mut frame.find),
                );
            });
        });
    // F199:同 `sidebar()`,见那里的注释。
    if let Some(c) = hit {
        frame.active_column = c;
        *focus_click = true;
    }
    out
}

/// SFTP v3 的 mtime 是 Unix 秒,按**本机时区**画(F186)。
///
/// 偏移取自 `localtime::offset()`(进程启动时取的那一次),换算与格式化在
/// `localtime::format_unix` 里 —— 那边是纯函数,时区相关的判据在开发机上
/// 才测得着。
pub(crate) fn mtime_text(secs: u32) -> String {
    crate::localtime::format_unix(secs, crate::localtime::offset())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mullion_ssh::sftp::{Entry, RemotePath};

    /// F253:设置弹窗点「确定」后要刷已经开着的面板 —— 刷的是**两栏**。
    ///
    /// 只刷一栏不报错、也不难看,就是「本地栏怎么还是老样子」,而用户没有
    /// 任何办法分辨这是 bug 还是"本地栏本来就这样"。
    ///
    /// 两个方向都测:只测 `true` 的话,「函数体写死 `= true`」这种错法照样绿。
    ///
    /// 自证会变红:把 `reseed_hidden` 里那两句赋值的任意一句删掉。
    #[test]
    fn reseeding_the_hidden_switch_moves_both_columns() {
        let mut f = PanelFrame::new(None, Vec::new(), Vec::new(), false, false);
        f.reseed_hidden(true);
        assert!(f.remote.show_hidden && f.local.show_hidden, "开没刷到两栏");
        f.reseed_hidden(false);
        assert!(
            !f.remote.show_hidden && !f.local.show_hidden,
            "关没刷到两栏"
        );
    }

    /// F253:`PanelFrame::new` 必须把隐藏项的初始值喂给**两栏**。
    ///
    /// 为什么断言两栏而不是一栏:F226 记下的那个恒绿模式 ——「纯函数测得扎实、
    /// 接线没人看着」。`files::visible()` 的过滤规则自己有测试,`Settings` 的
    /// 默认值也有测试,可**中间那一段赋值只喂了 remote 栏**的话,两头的测试
    /// 全绿,而用户在本地栏里就是看不见 `.claude/` —— 而且他没有任何办法
    /// 分辨这是 bug 还是"本地栏本来就这样"。
    ///
    /// 用 `false` 当被测值(而不是默认的 `true`):喂 `true` 的话,漏赋值的那栏
    /// 因为 `PaneState::new` 本身就起于 `true`,断言照样通过 —— 那是这条测试
    /// 唯一逃得掉的写法。
    ///
    /// 和上一条**都要**:`new` 内部复用 `reseed_hidden`,把 `new` 里那一句调用
    /// 删掉的话上一条照样绿(它自己直接调 `reseed_hidden`)。
    ///
    /// 自证会变红:把 `PanelFrame::new` 结尾那句 `reseed_hidden(..)` 删掉。
    #[test]
    fn the_new_panel_seeds_both_columns_with_the_hidden_switch() {
        let off = PanelFrame::new(None, Vec::new(), Vec::new(), false, false);
        assert!(!off.remote.show_hidden, "远端栏没拿到种子");
        assert!(!off.local.show_hidden, "本地栏没拿到种子");

        let on = PanelFrame::new(None, Vec::new(), Vec::new(), false, true);
        assert!(on.remote.show_hidden && on.local.show_hidden);
    }

    /// F231:`PanelFrame::new` 必须真的把收藏首条喂给 `default_local`。纯函数
    /// 那几条测试守的是"优先级对",守不住"根本没接上" —— 而没接上的表现是
    /// 面板照旧开在主目录,画面上完全看不出是 bug 还是"我没设收藏"。
    ///
    /// 判据只在 `PanelFrame::new` 那一段切片里查,**不拿整份文件做 contains**:
    /// 本测试自己也在这份文件里,断言里的判据串会命中它自己,恒绿(本仓库已经
    /// 踩过这类源码切片自命中)。
    ///
    /// 自证会变红:把 `PanelFrame::new` 里第二个实参改回 `None`。
    #[test]
    fn the_new_panel_feeds_the_first_local_bookmark_into_default_local() {
        let src = include_str!("files_panel.rs");
        let at = src.find("pub fn new(").expect("找不到 PanelFrame::new");
        let seg = &src[at..(at + 900).min(src.len())];
        let call = seg
            .find("default_local(")
            .expect("PanelFrame::new 必须调 default_local");
        assert!(
            seg[call..].contains("local_bookmarks.first()"),
            "PanelFrame::new 必须把本地收藏首条喂给 default_local(F231)"
        );
    }

    /// 在渲染结果的形状树里找**第一处**含 `needle` 的文字中心点,用来给点击
    /// 事件定位。抄自 `session_manager` 几处同名测试辅助(那边是私有的,没有
    /// 跨文件复用的路子,按项目既有做法各自留一份)。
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

    /// 同 `find_text_pos`,但取的是画这段文字用的**颜色**。`row()` 每一列
    /// 各自一次 `Painter::text(...)` 调用,产生的 `LayoutJob` 只有一个
    /// section、整段文字同一个颜色 —— 取第一个 section 的 `format.color`
    /// 就是那次调用传的 `fg`。F220 剪切降色的判据顺序守护在用。
    fn find_text_color(
        shapes: &[egui::epaint::ClippedShape],
        needle: &str,
    ) -> Option<egui::Color32> {
        fn walk(shape: &egui::Shape, needle: &str) -> Option<egui::Color32> {
            match shape {
                egui::Shape::Vec(v) => v.iter().find_map(|s| walk(s, needle)),
                egui::Shape::Text(ts) if ts.galley.text().contains(needle) => {
                    ts.galley.job.sections.first().map(|sec| sec.format.color)
                }
                _ => None,
            }
        }
        shapes.iter().find_map(|cs| walk(&cs.shape, needle))
    }

    /// 同 `find_text_pos`,但给的是整块文字的**矩形**。判「贴着某条边」
    /// 这类事得用边界:拿中心点判要先猜字宽,猜出来的阈值不算判据。
    fn find_text_rect(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, needle: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Vec(v) => v.iter().find_map(|s| walk(s, needle)),
                egui::Shape::Text(ts) if ts.galley.text().contains(needle) => {
                    Some(egui::Rect::from_min_size(ts.pos, ts.galley.size()))
                }
                _ => None,
            }
        }
        shapes.iter().find_map(|cs| walk(&cs.shape, needle))
    }

    /// 光标停在一个「普通、不大」的文件上 —— 菜单测试的默认目标。
    fn a_file() -> MenuTarget {
        MenuTarget {
            is_file: true,
            size: 1024,
        }
    }

    fn entry(name: &[u8], kind: EntryKind) -> Entry {
        Entry {
            name: RemotePath::from_bytes(name.to_vec()),
            kind,
            size: 1024,
            mtime: 1_700_000_000,
            mode: 0o644,
            uid: 1000,
            gid: 1000,
            link_target: None,
        }
    }

    /// F278:测试专用的 `RemotePath` 构造,同 `find.rs` 那份 `rp`。
    fn rp(s: &str) -> RemotePath {
        RemotePath::from_bytes(s.as_bytes().to_vec())
    }

    /// 测宽桩:ASCII 7pt / 非 ASCII 14pt(CJK 一个字顶两个 ASCII,省略号
    /// 也是非 ASCII)。用桩而不是真字体,这几条测试才能脱离 egui 上下文跑。
    fn stub_measure(s: &str) -> f32 {
        s.chars()
            .map(|c| if c.is_ascii() { 7.0 } else { 14.0 })
            .sum()
    }

    /// F137:名称列中间省略,**扩展名必须留住** —— 一列同前缀的
    /// `backup-2026-08-19.tar.gz` / `.log` / `.sql`,尾部省略之后全长一样,
    /// 等于把这一列的信息量清零。
    ///
    /// 自证会变红:把 `ext_tail()` 的两段扩展名循环改成只取一段
    /// (`.tar.gz` 会退化成 `.gz`),或者把 `Middle` 直接转发给 `End`。
    #[test]
    fn eliding_a_name_in_the_middle_keeps_its_extension() {
        let out = elide(
            "a-very-long-filename.tar.gz",
            140.0,
            Elide::Middle,
            stub_measure,
        );
        assert!(
            out.ends_with(".tar.gz"),
            "两段扩展名没留住,实际截成了 {out:?}"
        );
        assert!(out.contains('…'), "中间没有省略号,实际 {out:?}");
        assert!(
            stub_measure(&out) <= 140.0,
            "截完还是超宽({}),实际 {out:?}",
            stub_measure(&out)
        );

        let cjk = elide(
            "很长的中文文件名很长的中文文件名.txt",
            100.0,
            Elide::Middle,
            stub_measure,
        );
        assert!(cjk.ends_with(".txt"), "单段扩展名没留住,实际 {cjk:?}");
        assert!(
            stub_measure(&cjk) <= 100.0,
            "CJK 名字截完超宽({}),实际 {cjk:?}",
            stub_measure(&cjk)
        );
    }

    /// `ext_tail()` 直接单测,文档注释承诺的五个行为 + `.gitignore` 各断言
    /// 一遍。**开头的点不是扩展名** —— `.bashrc` / `.gitignore` 这类
    /// dotfile 必须返回 `None`,否则会被 `elide(Middle)` 截成
    /// `….gitignore` 这种「省略号 + 全名」的垃圾(省略号什么都没省掉)。
    ///
    /// 自证会变红:去掉 `ext_tail()` 里 `head.is_empty()` 那条守卫 ——
    /// 见下方实测。
    #[test]
    fn ext_tail_treats_a_leading_dot_as_part_of_the_name() {
        assert_eq!(ext_tail("a.tar.gz"), Some(".tar.gz"));
        assert_eq!(ext_tail("a.txt"), Some(".txt"));
        assert_eq!(ext_tail("x.20260819.backup"), Some(".backup"));
        assert_eq!(ext_tail(".bashrc"), None);
        assert_eq!(ext_tail("no-ext"), None);
        assert_eq!(ext_tail(".gitignore"), None);
    }

    /// 边界:放得下就原样返回;没有扩展名 / 扩展名自己就吃掉半个预算 /
    /// 预算窄到连省略号都放不下 —— 都不许 panic,也不许超宽。
    ///
    /// 自证会变红:去掉 `elide()` 里「省略号都放不下就返回空串」那条 ——
    /// 实测 `elide("abc.txt", 10.0, Elide::End, stub_measure)` 会截成
    /// `"…"`(宽 14),超过预算 10,断言在 `"abc.txt" 在预算 10 下截成了
    /// "…",宽 14` 报错。
    #[test]
    fn eliding_never_exceeds_the_budget_and_never_panics() {
        // 放得下 → 原样。
        assert_eq!(elide("a.txt", 999.0, Elide::Middle, stub_measure), "a.txt");
        for (text, budget) in [
            ("no-extension-but-really-long-indeed", 60.0),
            ("x.20260819.backup", 60.0),
            (".bashrc", 30.0),
            ("很长很长很长很长的中文名", 40.0),
            ("abc.txt", 10.0),
            ("abc.txt", 0.0),
            ("", 50.0),
        ] {
            for mode in [Elide::End, Elide::Middle] {
                let out = elide(text, budget, mode, stub_measure);
                assert!(
                    stub_measure(&out) <= budget + 0.01,
                    "{text:?} 在预算 {budget} 下截成了 {out:?},宽 {}",
                    stub_measure(&out)
                );
            }
        }
    }

    /// `Elide::End` 必须**真的截**,不能靠退化成空串蒙混过关 —— 空串宽度
    /// 恒为 0,能不劳而获地通过任何「不超预算」的上界断言。这条锁的是
    /// 正面结果:一个放不下的无扩展名串走 `End`,必须产出「原串前缀 + 省略
    /// 号」的非空结果,而不是随便什么宽度合规的东西。
    ///
    /// 自证会变红:把 `elide()` 里 `End` 路径(`ellipsis_w > max_w` 判断
    /// 之后那一段)整段改成恒 `return String::new();` —— 见下方实测。
    #[test]
    fn eliding_end_mode_actually_truncates_instead_of_degrading_to_empty() {
        let text = "no-extension-but-really-long-indeed";
        let out = elide(text, 60.0, Elide::End, stub_measure);
        assert!(out.ends_with('…'), "结果没有以省略号结尾,实际 {out:?}");
        let head = out.strip_suffix('…').expect("上面已断言以省略号结尾");
        assert!(!head.is_empty(), "省略号前面是空的,退化成了纯省略号");
        assert!(
            text.starts_with(head),
            "省略号前面的部分 {head:?} 不是原串 {text:?} 的前缀"
        );
        assert!(
            stub_measure(&out) <= 60.0 + 0.01,
            "截完还是超宽({}),实际 {out:?}",
            stub_measure(&out)
        );
    }

    /// `truncate_to_width()` 没有 `budget <= 0.0` 早退也不会 panic ——
    /// 二分本身对非正预算是良构的:`s = ""` 时 `bounds = [0]`,`hi = 0`,
    /// 循环不进,直接返回 `""`;`s` 非空且 `budget <= 0` 时,`measure` 非负
    /// 保证 `measure(&s[..bounds[mid]]) <= budget` 恒为 false,`hi` 一路收到
    /// `lo`(初值 0),同样返回 `""`,过程中 `mid - 1` 因为 `mid = (lo+hi)
    /// .div_ceil(2)` 在 `hi > lo` 时恒 `>= 1` 而不下溢。
    ///
    /// 自证会变红(两处均实测过):
    /// - 把 `lo` 初值从 `0` 改成 `1` → `"abc"` 那条炸,截成 `"a"` 而不是
    ///   `""`(`assertion left == right failed / left: "a" / right: ""`)。
    /// - 把 `if measure(&s[..bounds[mid]]) <= budget { lo = mid }` 的判断
    ///   短路成恒假(`lo` 永远停在初值不再前进)→ 正常情形那条炸,预算
    ///   14 放得下两个字符却截成 `""`(`left: "" / right: "ab"`)。
    #[test]
    fn truncate_to_width_returns_an_empty_prefix_for_a_non_positive_budget() {
        assert_eq!(truncate_to_width("", 0.0, &stub_measure), "");
        assert_eq!(truncate_to_width("abc", 0.0, &stub_measure), "");
        assert_eq!(truncate_to_width("很长的中文", -5.0, &stub_measure), "");
        // 不是只测退化路径:预算刚好放得下两个 ASCII 字符时,返回两字符前缀。
        assert_eq!(truncate_to_width("abcdef", 14.0, &stub_measure), "ab");
    }

    /// F137 的验收判据:长名字**画不到**「大小」列上。
    ///
    /// 纯函数那两条只守 `elide()` 自己算得对不对 —— 生产代码完全可以
    /// 算完了不用(或者预算传错),这条从真实渲染结果里取两个 galley
    /// 的横向区间来比,才守得住「接上了」。
    ///
    /// 自证会变红:把 `row()` 里名称那处的 `elide(...)` 换回原来的
    /// `label` 直画。
    #[test]
    fn a_long_name_is_elided_so_it_cannot_reach_the_size_column() {
        /// 找到含 `needle` 的文字,返回它的**横向区间**(左, 右)。
        fn text_span(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<(f32, f32)> {
            fn walk(shape: &egui::Shape, needle: &str) -> Option<(f32, f32)> {
                match shape {
                    egui::Shape::Vec(v) => v.iter().find_map(|s| walk(s, needle)),
                    egui::Shape::Text(ts) if ts.galley.text().contains(needle) => {
                        Some((ts.pos.x, ts.pos.x + ts.galley.size().x))
                    }
                    _ => None,
                }
            }
            shapes.iter().find_map(|cs| walk(&cs.shape, needle))
        }

        let t = crate::theme::MULLION_DARK;
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        // 长到无论如何都放不进 220pt 名称列的名字。
        state.entries = vec![entry(
            b"aaaaaaaaaa-bbbbbbbbbb-cccccccccc-dddddddddd-eeeeeeeeee.tar.gz",
            EntryKind::File,
        )];
        state.load = Load::Ready;

        let mut cols = ColWidths::default();
        let ctx = egui::Context::default();
        let mut out = None;
        for _ in 0..2 {
            out = Some(ctx.run(raw(None), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        &mut state,
                        false,
                        BookmarkView::none(),
                        0,
                        &mut cols,
                        None,
                        None,
                        None,
                    );
                });
            }));
        }
        let out = out.expect("跑了两帧");
        // 名称的 galley:截断后一定含 `…`,而且尾巴留着 `.tar.gz`。
        let name = text_span(&out.shapes, "…").expect("长名字应该被截断并带上省略号");
        let value = text_span(&out.shapes, "1.0 KB").expect("行里该画出大小数值");
        assert!(
            name.1 <= value.0 + 0.01,
            "名字右边界 {} 越过了大小数值左边界 {} —— 两串文字重叠在一起了",
            name.1,
            value.0
        );
    }

    /// F200:进就地改名时**预选中主干、留下扩展名**。
    ///
    /// 整条全选的话,用户敲第一个字连 `.tar.gz` 一起没了 —— 改名十有八九
    /// 是改主干,而丢掉扩展名在远端是要靠他自己发现的(界面上那一行只是
    /// 图标变了)。
    ///
    /// 自证会变红:把 `rename_stem_len` 改成返回整串长度(退化成全选)。
    #[test]
    fn the_rename_editor_preselects_the_stem_and_keeps_the_extension() {
        assert_eq!(rename_stem_len("notes.txt"), 5, "notes");
        assert_eq!(rename_stem_len("a.tar.gz"), 1, "两段扩展名也要整段留住");
        // 点在开头的不是扩展名,是名字本身(与 `ext_tail` 同源)。
        assert_eq!(rename_stem_len(".bashrc"), 7);
        assert_eq!(rename_stem_len("no-ext"), 6);
        // 长度按**字符**,不是字节 —— 按字节算出来的选区末端会落到某个
        // 中文字的中间。
        assert_eq!(rename_stem_len("备份文件.tar.gz"), 4);
    }

    /// F200 的驱动脚手架:远端栏摆一个目录、进改名编辑态、跑若干帧。
    /// 返回 `(ctx, frame, run)` —— `run` 收一批事件、跑一帧、给回远端栏动作。
    #[allow(clippy::type_complexity)]
    fn rename_harness() -> (
        egui::Context,
        PanelFrame,
        impl FnMut(&egui::Context, &mut PanelFrame, Vec<egui::Event>) -> Option<FileAction>,
    ) {
        let t = crate::theme::MULLION_DARK;
        let mut frame = PanelFrame {
            remote: PaneState::new(RemotePath::from_bytes(b"/var/log".to_vec())),
            local: PaneState::new(RemotePath::from_bytes(b"/home/u".to_vec())),
            bookmarks: Vec::new(),
            local_bookmarks: Vec::new(),
            session_bound: false,
            active_column: PanelColumn::Remote,
            clip: None,
            find: None,
            find_seq: 0,
        };
        let seq = frame.remote.request_seq;
        frame.remote.accept(
            seq,
            Ok(vec![
                entry(b"notes.txt", EntryKind::File),
                entry(b"other.txt", EntryKind::File),
            ]),
        );
        frame.local.load = Load::Ready;
        frame.remote.cursor = Some(RemotePath::from_bytes(b"notes.txt".to_vec()));

        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let mut cols = ColWidths::default();
        let mut clock = 0.0_f64;
        let run = move |ctx: &egui::Context, frame: &mut PanelFrame, events: Vec<egui::Event>| {
            clock += 1.0;
            let mut out = None;
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(clock),
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 600.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    out = content(
                        ctx, &t, 1, true, frame, 0, &mut cols, &mut None, &mut false, None, None,
                    )
                    .0;
                },
            );
            out
        };
        (ctx, frame, run)
    }

    /// F318:搜索框里敲完词按回车必须起搜。
    ///
    /// 单行输入框按回车会交出焦点,而「谁都没焦点就把焦点要回来」的自愈
    /// 分支排在 `lost_focus()` 判据**之前**:回车那一帧先被抢回焦点,egui 的
    /// `lost_focus()` 是实时查询,于是随后的 `lost_focus() && Enter` 恒不成立
    /// (点「搜索」按钮不走这条判据,所以一直是好的)。
    ///
    /// 自证会变红:把 `submitted` 的求值挪到自愈分支之后。
    #[test]
    fn enter_in_the_find_box_starts_the_search_despite_the_focus_self_heal() {
        let (ctx, mut frame, mut run) = rename_harness();
        frame.find = Some(Find {
            focus_pending: true,
            buf: "abc".into(),
            ..Default::default()
        });
        for _ in 0..3 {
            assert_eq!(run(&ctx, &mut frame, vec![]), None, "光渲染不该发动作");
        }
        let act = run(
            &ctx,
            &mut frame,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }],
        );
        assert_eq!(
            act,
            Some(FileAction::FindStart("abc".into())),
            "回车没起搜 —— 自愈抢回焦点后 lost_focus() 判据落空"
        );
    }

    /// F319:点中搜索结果后,目标行必须被滚进可视区。
    ///
    /// 根因:偏移按 `ix * ROW_H` 算,而 `show_rows` 的行距是
    /// `ROW_H + item_spacing.y`,每行少一个 spacing,靠后的行落在视口之外
    /// (300 项的目录里第 150 行差约 450px)。顺序:结果列表先滚深,再点命中
    /// → 关搜索条 → 文件列表把 `scroll_to` 那一条摆进视口。
    ///
    /// 自证会变红:把 `pitch` 改回 `ROW_H`。
    #[test]
    fn picking_a_hit_after_scrolling_the_hit_list_deep_scrolls_the_target_into_view() {
        let t = crate::theme::MULLION_DARK;
        let mut frame = PanelFrame {
            remote: PaneState::new(RemotePath::from_bytes(b"/r".to_vec())),
            local: PaneState::new(RemotePath::from_bytes(b"/home/u".to_vec())),
            bookmarks: Vec::new(),
            local_bookmarks: Vec::new(),
            session_bound: false,
            active_column: PanelColumn::Remote,
            clip: None,
            find: None,
            find_seq: 0,
        };
        let names: Vec<String> = (0..300).map(|i| format!("file{i:03}.txt")).collect();
        let seq = frame.remote.request_seq;
        frame.remote.accept(
            seq,
            Ok(names
                .iter()
                .map(|n| entry(n.as_bytes(), EntryKind::File))
                .collect()),
        );
        frame.local.load = Load::Ready;

        let mut w = crate::files::find::Walk::new(
            RemotePath::from_bytes(b"/r".to_vec()),
            "file".into(),
            false,
        );
        let b0 = w.take_runnable();
        w.accept(
            &b0[0],
            Ok(names
                .iter()
                .map(|n| entry(n.as_bytes(), EntryKind::File))
                .collect()),
        );
        frame.find = Some(Find {
            buf: "file".into(),
            walk: Some(w),
            ..Default::default()
        });

        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let mut cols = ColWidths::default();
        let mut clock = 0.0_f64;
        let mut run = |frame: &mut PanelFrame, events: Vec<egui::Event>| {
            clock += 1.0;
            ctx.run(
                egui::RawInput {
                    time: Some(clock),
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 600.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    let _ = content(
                        ctx, &t, 1, true, frame, 0, &mut cols, &mut None, &mut false, None, None,
                    );
                },
            )
        };
        run(
            &mut frame,
            vec![egui::Event::PointerMoved(egui::pos2(300.0, 300.0))],
        );
        for _ in 0..8 {
            run(
                &mut frame,
                vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -2000.0),
                    modifiers: egui::Modifiers::default(),
                }],
            );
        }
        // 点中 file150:关搜索条,面板里挂上待滚动。
        frame.find = None;
        frame.remote.scroll_to = Some(RemotePath::from_bytes(b"file150.txt".to_vec()));
        let mut out = None;
        for _ in 0..4 {
            out = Some(run(&mut frame, vec![]));
        }
        let out = out.unwrap();
        let pos = find_text_pos(&out.shapes, "file150.txt");
        assert!(
            pos.is_some_and(|p| p.y > 0.0 && p.y < 600.0),
            "file150.txt 没被滚进可视区:{pos:?}"
        );
    }

    /// F200:F2 就地改名 —— 那一行画的是**输入框**,回车发出的是一对
    /// **绝对路径**(原路径 → 新路径),两条都在同一个目录里拼。
    ///
    /// 「就在列表里改」是这条需求的全部内容:弹一个只有一个输入框的对话框,
    /// 用户还得把视线从那一行挪到屏幕中间去。
    ///
    /// 自证会变红:把 `rename_row` 里那个 `TextEdit` 换回静态文字
    /// (读不到响应),或把回车那一支不发动作。
    #[test]
    fn f2_renames_in_place_and_enter_sends_both_absolute_paths() {
        let (ctx, mut frame, mut run) = rename_harness();
        assert!(frame.remote.begin_rename(), "前提:该进得了编辑态");
        for _ in 0..2 {
            assert_eq!(run(&ctx, &mut frame, vec![]), None, "光渲染不该发动作");
        }
        assert!(
            ctx.read_response(rename_edit_id("远端")).is_some(),
            "那一行没画出输入框 —— 改名还是得去别处敲"
        );
        frame.remote.rename_edit.as_mut().unwrap().buf = "renamed.txt".into();
        let act = run(
            &ctx,
            &mut frame,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }],
        );
        assert_eq!(
            act,
            Some(FileAction::Rename {
                from: RemotePath::from_bytes(b"/var/log/notes.txt".to_vec()),
                to: RemotePath::from_bytes(b"/var/log/renamed.txt".to_vec()),
            }),
            "回车没发出改名"
        );
        assert!(frame.remote.rename_edit.is_none(), "提交后还留在编辑态");
    }

    /// Esc 放弃:**什么都不发**,而且要退出编辑态。
    ///
    /// 自证会变红:把 Esc 那一支也当成提交。
    #[test]
    fn escape_abandons_the_rename_without_sending_anything() {
        let (ctx, mut frame, mut run) = rename_harness();
        assert!(frame.remote.begin_rename());
        for _ in 0..2 {
            run(&ctx, &mut frame, vec![]);
        }
        frame.remote.rename_edit.as_mut().unwrap().buf = "renamed.txt".into();
        let act = run(
            &ctx,
            &mut frame,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }],
        );
        assert_eq!(act, None, "Esc 竟然把改名发出去了");
        assert!(frame.remote.rename_edit.is_none(), "Esc 之后没退出编辑态");
    }

    /// 名字非法(含 `/`)时回车**不提交、也不退出编辑态**。
    ///
    /// 退出的话用户敲了半天的名字直接没了,而他还不知道为什么 —— 而放行
    /// 的后果更重:`RemotePath::join` 不做归一化,`../../etc/passwd` 会真的
    /// 打到 `/etc` 上去(与 `files_dialog::validate_name` 同一条判据)。
    ///
    /// 自证会变红:去掉 `rename_row` 里的 `validate_name` 判断(动作被发出),
    /// 或在校验失败时也 `take()` 掉编辑态(编辑框消失)。
    #[test]
    fn an_invalid_name_neither_commits_nor_throws_away_what_was_typed() {
        let (ctx, mut frame, mut run) = rename_harness();
        assert!(frame.remote.begin_rename());
        for _ in 0..2 {
            run(&ctx, &mut frame, vec![]);
        }
        frame.remote.rename_edit.as_mut().unwrap().buf = "../etc/passwd".into();
        let act = run(
            &ctx,
            &mut frame,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }],
        );
        assert_eq!(act, None, "含 / 的名字被放行了 —— 会打到另一个目录去");
        assert_eq!(
            frame.remote.rename_edit.as_ref().map(|r| r.buf.as_str()),
            Some("../etc/passwd"),
            "校验失败却把编辑态和用户敲的字一起丢了"
        );
    }

    /// 改名那一行**不能把它下面的行挤上来**。
    ///
    /// `Ui::put` 按子 ui 的 `min_rect` 推进布局光标,而那就是给 `TextEdit`
    /// 的 `name_rect` —— 它的高度不等于 `ROW_H` 的话,下面每一行都跟着错位。
    /// 症状全在画面上:点哪一行都差一点,而**编译、测试、日志一声不吭**
    /// (`show_rows` 只管起始偏移,不检查行与行怎么排)。
    ///
    /// 判据落在「点得中下一行」上,不是像素:点不中才是用户真正会遇到的。
    /// 代价是分辨率只有半行 —— 一两个点的错位这条测试看不出来,所以
    /// `name_rect` 那里写死 `ROW_H` 并配了注释,别改成「差不多」的值。
    ///
    /// 自证会变红:把 `name_rect` 的高度从 `ROW_H` 改成 `ROW_H * 2.0`。
    #[test]
    fn the_row_being_renamed_does_not_swallow_the_row_below_it() {
        let (ctx, mut frame, mut run) = rename_harness();
        assert!(frame.remote.begin_rename(), "前提:改的是第一行 notes.txt");
        for _ in 0..2 {
            run(&ctx, &mut frame, vec![]);
        }
        let box_rect = ctx
            .read_response(rename_edit_id("远端"))
            .expect("没画出改名输入框")
            .rect;
        // 输入框比整行内缩 1pt(见 `rename_row`),下一行的中心因此是
        // 「框顶 - 1 + 一行高 + 半行高」。
        let next_row_y = box_rect.top() - 1.0 + ROW_H * 1.5;
        let pos = egui::pos2(box_rect.center().x, next_row_y);
        let m = egui::Modifiers::default();
        run(
            &ctx,
            &mut frame,
            vec![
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
        );
        assert_eq!(
            frame
                .remote
                .cursor
                .as_ref()
                .map(|p| p.display().to_string()),
            Some("other.txt".to_string()),
            "第二行没画在它该在的位置上 —— 被改名那一行盖住了"
        );
    }

    /// F219:新建态下列表**第一行**是输入框 —— 看不见的输入框等于没有。
    ///
    /// 直接调 `show()`(同 `a_long_name_is_elided_so_it_cannot_reach_the_size_column`
    /// 的驱动方式,不经 `content()`)才能拿到渲染出的 `FullOutput::shapes`
    /// 去找文字 —— `rename_harness` 的 `run` 只把 `Option<FileAction>` 带出来。
    ///
    /// 只查输入框存在还不够(那样测不出「占的是第一行」):还要求
    /// `notes.txt`/`other.txt` 两条真实行都还画得出来,且都排在幽灵行**下面**。
    ///
    /// 自证会变红:把 `show_rows` 的行数从 `rows.len() + new_row` 改回
    /// `rows.len()`——幽灵行会占用本该属于 `other.txt` 的那个槽位,
    /// `other.txt` 从渲染结果里彻底消失。
    #[test]
    fn the_new_file_editor_occupies_the_first_row_of_the_list() {
        let t = crate::theme::MULLION_DARK;
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![
            entry(b"notes.txt", EntryKind::File),
            entry(b"other.txt", EntryKind::File),
        ];
        state.load = Load::Ready;
        assert!(state.begin_new_file(), "前提:该进得了新建态");

        let mut cols = ColWidths::default();
        let ctx = egui::Context::default();
        let mut out = None;
        for _ in 0..2 {
            out = Some(ctx.run(raw(None), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        &mut state,
                        false,
                        BookmarkView::none(),
                        0,
                        &mut cols,
                        None,
                        None,
                        None,
                    );
                });
            }));
        }
        let out = out.expect("跑了两帧");
        let ghost_rect = ctx
            .read_response(new_edit_id("远端"))
            .expect("第一行没画出新建输入框 —— 看不见的输入框等于没有")
            .rect;
        let notes_pos =
            find_text_pos(&out.shapes, "notes.txt").expect("notes.txt 该被画出来(没被幽灵行顶掉)");
        let other_pos =
            find_text_pos(&out.shapes, "other.txt").expect("other.txt 该被画出来(没被幽灵行顶掉)");
        assert!(
            notes_pos.y > ghost_rect.top(),
            "notes.txt 没有被排在幽灵行下面"
        );
        assert!(other_pos.y > notes_pos.y, "other.txt 该排在 notes.txt 下面");
    }

    /// 按谓词找文字的**左上角** `ts.pos`(不是 `find_text_pos` 给的中心点)。
    /// 跟 `painted_row_names` 内部用的是同一套坐标——找锚点和判断分属两把
    /// 不同的尺子,量出来的 x 会永远差半个字宽,过滤阈值怎么调都不对。
    fn find_text_pos_raw(
        shapes: &[egui::epaint::ClippedShape],
        pred: impl Fn(&str) -> bool,
    ) -> Option<egui::Pos2> {
        fn walk(shape: &egui::Shape, pred: &dyn Fn(&str) -> bool) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Vec(v) => v.iter().find_map(|s| walk(s, pred)),
                egui::Shape::Text(ts) if pred(ts.galley.text()) => Some(ts.pos),
                _ => None,
            }
        }
        shapes.iter().find_map(|cs| walk(&cs.shape, &pred))
    }

    /// F219 复核修复:把这一帧**自上而下画出来的名字序列**摊平出来,判据
    /// 独立于 `row()` 内部那个可能算错下标的 `e` —— 不经过 `resp.clicked()`,
    /// 直接读渲染输出里的 `Shape::Text`。
    ///
    /// 只保留 x 落在名称列(`name_x` 左右 1pt 内)的文字:列头「名称」、
    /// 路径条上的当前目录、按钮提示这些不相关的文字画在别的 x 上,筛掉
    /// 它们才不会在序列最前面混进几条不属于任何一行的干扰项。
    ///
    /// 幽灵行的 `TextEdit` 缓冲是空的:egui 对空字符串可能干脆不产生
    /// `Shape::Text`,也可能产生一个空串,且 `TextEdit` 的内边距会让它的
    /// x 比 `row()` 画的名称列多出 2pt、天然落在筛选阈值之外 —— 两种情况
    /// 都不会混进结果里,不用去赌 egui 内部选了哪种。
    fn painted_row_names(shapes: &[egui::epaint::ClippedShape], name_x: f32) -> Vec<String> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(f32, f32, String)>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(ts) => {
                    out.push((ts.pos.y, ts.pos.x, ts.galley.text().to_string()))
                }
                _ => {}
            }
        }
        let mut texts = Vec::new();
        shapes.iter().for_each(|cs| walk(&cs.shape, &mut texts));
        texts.retain(|(_, x, s)| (x - name_x).abs() < 1.0 && !s.is_empty());
        texts.sort_by(|a, b| a.0.partial_cmp(&b.0).expect("y 坐标不会是 NaN"));
        texts.into_iter().map(|(_, _, s)| s).collect()
    }

    /// F219 最容易静默错行的一处:幽灵行占了第 0 行之后,**下面每一行的
    /// 索引都要 -1**。错了就是点第二行选中第一个文件 —— 而删除不可逆。
    ///
    /// 判据是「屏幕上第 k 行画的是哪个 entry」,不是「点哪一行、光标落到谁
    /// 身上」:后一种写法里,画这一行用的 `e` 和 `resp.clicked()` 记录的
    /// `e` 是 `files_panel.rs:931` 起同一次循环里的**同一个变量**——`ix`
    /// 无论怎么错位,「画在哪」与「点中谁」永远互相自洽,这个判据在设计上
    /// 就杜绝了发现索引错位的可能(复核意见)。也不是「画了几行」——那更
    /// 弱,索引错位时行数不变,照样绿。
    ///
    /// 样本 60 条:`show_rows` 只画得下一屏(复核实测阈值 25~30 条),条数
    /// 不够大的话,`rows[ix - new_row]` 误改回 `rows[ix]` 会在还没画到越界
    /// 的那一行之前就整屏画完——虚拟滚动压根碰不到越界那一下,变异反而绿
    /// (复核拿 2 条样本的旧版重放过,遇到的就是这个)。60 条留出足够余量,
    /// 逼错误的偏移在**可见范围内**就露出来:画出来的是「错了一格」的名字,
    /// 不是一次崩溃。
    #[test]
    fn rows_below_the_ghost_row_still_map_to_the_right_entry() {
        let t = crate::theme::MULLION_DARK;
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = (0..60)
            .map(|i| entry(format!("f{i:02}.txt").as_bytes(), EntryKind::File))
            .collect();
        state.load = Load::Ready;
        assert!(state.begin_new_file(), "前提:该进得了新建态");

        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut render = |input: egui::RawInput, state: &mut PaneState| {
            let mut action = None;
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        state,
                        false,
                        BookmarkView::none(),
                        0,
                        &mut cols,
                        None,
                        None,
                        None,
                    );
                });
            });
            (action, out)
        };
        // 两帧稳定布局(egui Panel 首帧 fade_in 只记 Shape::Noop)。
        let _ = render(raw(None), &mut state);
        let (_, out) = render(raw(None), &mut state);

        // 名称列的 x:借**任意**一条 `.txt` 结尾的真实行反查,不猜图标格
        // 宽度/间隙这些几何常量(那些已经在别处测过)。故意不钉死具体是
        // 哪一条(比如 `f00.txt`)——索引偏移错了的话第一条真实行画的
        // 根本不是 `f00.txt` 而是 `f01.txt`,钉死名字反查会先在这里
        // `.expect()` 炸掉,把本该由下面 `assert_eq!` 给出的「序列错位」
        // 挡在半路,报出一个报不出具体错在哪的 panic。所有行用的是同一个
        // 名称列 x,认哪一条不重要,只要认得出「这是名称列」。
        let name_x = find_text_pos_raw(&out.shapes, |s| s.ends_with(".txt"))
            .expect("目录里一条 .txt 名字都没画出来(幽灵行下面该有真实行)")
            .x;

        let painted = painted_row_names(&out.shapes, name_x);
        let expected: Vec<String> = state
            .rows()
            .iter()
            .map(|e| e.name.display().into_owned())
            .collect();

        // 样本必须大到「一屏画不完」——否则下面的比对测不出复核提到的
        // 那种「小样本靠越界 panic 蹭红,样本一大变异反而存活」。
        assert!(
            painted.len() < state.entries.len(),
            "画出来的行数(:{})跟样本条数(:{})一样多,说明这一屏装得下全部 \
             entry——样本不够大,测不出「靠越界蹭红」这条路是不是已经堵死",
            painted.len(),
            state.entries.len()
        );
        assert!(
            painted.len() >= 20,
            "画出来的行太少,样本或视口不对,测不出偏移:{painted:?}"
        );

        // 虚拟滚动只画得下一屏,画出来的是期望序列的**前缀**——按实际画出
        // 的条数截取期望序列再比;但截取只发生在这一步,比较本身是把
        // 「画出来的每一条」跟「期望序列同位置那一条」逐条 `assert_eq!`,
        // 不允许退化成「至少前几条对上就行」这种弱判据。
        assert_eq!(
            painted.as_slice(),
            &expected[..painted.len()],
            "幽灵行下面第 k 行画的名字,跟 state.rows() 里第 k 条对不上 —— \
             索引偏移算错了"
        );
    }

    /// F219:名字非法(空 / 含 `/` / `.` / `..`)时**不提交**,输入框留着。
    ///
    /// 自证会变红:去掉 `name_edit_row` 里的 `validate_name` 判断(动作被
    /// 发出),或校验失败时也 `take()` 掉新建态(输入框和用户敲的字一起消失)。
    #[test]
    fn an_invalid_new_name_is_not_submitted() {
        let (ctx, mut frame, mut run) = rename_harness();
        assert!(frame.remote.begin_new_file(), "前提:该进得了新建态");
        for _ in 0..2 {
            run(&ctx, &mut frame, vec![]);
        }
        frame.remote.new_edit.as_mut().unwrap().buf = "../etc/passwd".into();
        let act = run(
            &ctx,
            &mut frame,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }],
        );
        assert_eq!(act, None, "含 / 的名字被放行了 —— 会打到另一个目录去");
        assert_eq!(
            frame.remote.new_edit.as_ref().map(|n| n.buf.as_str()),
            Some("../etc/passwd"),
            "校验失败却把新建态和用户敲的字一起丢了"
        );
    }

    /// F219:目录里已经有同名的 → 也不提交。这件事本地就知道,不必往返
    /// 一趟等服务端回 Failure(A1 的 `create_file` 带 `EXCLUDE`,撞名会失败,
    /// 但让用户敲完字才发现,不如客户端直接挡)。
    ///
    /// 自证会变红:去掉传给幽灵行的 `taken` 判重(`extra_err` 恒 `None`)。
    #[test]
    fn a_new_name_that_collides_with_an_existing_entry_is_not_submitted() {
        let (ctx, mut frame, mut run) = rename_harness();
        assert!(frame.remote.begin_new_file(), "前提:该进得了新建态");
        for _ in 0..2 {
            run(&ctx, &mut frame, vec![]);
        }
        // 前提:`notes.txt` 已经在 `rename_harness` 建好的目录里。
        frame.remote.new_edit.as_mut().unwrap().buf = "notes.txt".into();
        let act = run(
            &ctx,
            &mut frame,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }],
        );
        assert_eq!(act, None, "撞名的新建被放行了");
        assert_eq!(
            frame.remote.new_edit.as_ref().map(|n| n.buf.as_str()),
            Some("notes.txt"),
            "撞名判定却把新建态和用户敲的字一起丢了"
        );
    }

    /// F219:合法名字回车 → 发出 `NewFile`,路径是**当前 cwd 拼出来的绝对
    /// 路径**(同 `Rename` 的理由:从开始输入到敲回车之间用户可能换过目录)。
    #[test]
    fn submitting_a_new_name_dispatches_new_file_with_an_absolute_path() {
        let (ctx, mut frame, mut run) = rename_harness();
        assert!(frame.remote.begin_new_file(), "前提:该进得了新建态");
        for _ in 0..2 {
            run(&ctx, &mut frame, vec![]);
        }
        frame.remote.new_edit.as_mut().unwrap().buf = "fresh.txt".into();
        let act = run(
            &ctx,
            &mut frame,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }],
        );
        assert_eq!(
            act,
            Some(FileAction::NewFile(RemotePath::from_bytes(
                b"/var/log/fresh.txt".to_vec()
            ))),
            "回车没发出新建"
        );
        assert!(frame.remote.new_edit.is_none(), "提交后还留在新建态");
    }

    /// F137 的验收判据(列头):`row()` 那条只守行体,列头没有对应守护——
    /// 补的这一条。把「修改时间」列拖到窄于标题本身的宽度,标题必须被
    /// 截断到不超列宽,不能横穿到隔壁列头上面。
    ///
    /// 自证会变红:把 `header_at()` 里的 `elide(...)` 换回
    /// `format!("{label}{mark}")` 直画(已实测:47 条既有测试原样全绿,
    /// 说明没有任何既有测试守着列头这一处,必须补)。
    #[test]
    fn a_narrow_column_header_is_elided_so_it_does_not_overflow_the_column() {
        /// 找到「文字是 `full` 的前缀(可能带一个尾随 `…`)」的那个 galley,
        /// 返回它的宽度。不按精确字符串找 —— 截断结果具体截多少字符是
        /// `elide()` 的实现细节,这里只关心「有没有截、宽度对不对」。
        fn prefix_galley_width(shapes: &[egui::epaint::ClippedShape], full: &str) -> Option<f32> {
            fn walk(shape: &egui::Shape, full: &str) -> Option<f32> {
                match shape {
                    egui::Shape::Vec(v) => v.iter().find_map(|s| walk(s, full)),
                    egui::Shape::Text(ts) => {
                        let text = ts.galley.text();
                        let head = text.strip_suffix('…').unwrap_or(text);
                        (!head.is_empty() && full.starts_with(head)).then(|| ts.galley.size().x)
                    }
                    _ => None,
                }
            }
            shapes.iter().find_map(|cs| walk(&cs.shape, full))
        }

        let t = crate::theme::MULLION_DARK;
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![entry(b"a.txt", EntryKind::File)];
        state.load = Load::Ready;

        // 「修改时间」四个 CJK 字在 11pt 下实测宽 44 —— 30pt 一定放不下、
        // 会被截断,又没窄到连省略号都放不下(那样会画出空字符串,反而
        // 测不了「有没有截断」)。
        let mut cols = ColWidths {
            mtime: 30.0,
            ..ColWidths::default()
        };
        let ctx = egui::Context::default();
        let mut out = None;
        for _ in 0..2 {
            out = Some(ctx.run(raw(None), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        &mut state,
                        false,
                        BookmarkView::none(),
                        0,
                        &mut cols,
                        None,
                        None,
                        None,
                    );
                });
            }));
        }
        let out = out.expect("跑了两帧");
        let w = prefix_galley_width(&out.shapes, "修改时间")
            .expect("「修改时间」列头该画出一个是全名前缀的 galley");
        assert!(
            w <= cols.mtime + 0.01,
            "列头宽 {w} 超过了列宽 {}(mtime 列),标题横穿到隔壁列头去了",
            cols.mtime
        );
    }

    /// D1:名称文字的起点必须落在图标格子**右侧**,不能重叠 —— 否则长文件名
    /// 一开头就会压在图标上面。判据是几何关系而不是照抄实现算式(照抄的话
    /// 改错了两处、算式仍然自洽就测不出来)。
    ///
    /// **图标格子调 `icon_rect()` 而不是自己重建**——复核挖出的坑:曾经这里
    /// 独立拼过一份 `icon_rect`,生产代码里的 `ICON_LEFT_PAD` 改错了、测试
    /// 拿的还是自己那份「正确」矩形,照样测不出来。共用同一份生产逻辑,
    /// 两处才是同一个判据。
    ///
    /// 自证会变红:把 `name_start_x_offset` 里的 `ICON_GAP` 换成 `-ICON_GAP`,
    /// 或者把整个函数体改回 `4.0`(相当于没让位);也可以把 `icon_rect()`
    /// 里的 `ICON_LEFT_PAD` 换成更大的值(如 `12.0`)而不动
    /// `name_start_x_offset()`——两处一旦失步,这里也会红。
    #[test]
    fn name_start_clears_the_icon_cell() {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, ROW_H));
        let icon = icon_rect(rect);
        let name_x = rect.left() + name_start_x_offset();
        assert!(
            name_x >= icon.right(),
            "名称起点 {name_x} 落在图标格子 {icon:?} 里面,名字会压到图标上"
        );
    }

    /// 两万项的目录里,一帧只该画可见那几十行 —— `show_rows` 没接对
    /// 的症状是帧时间被打穿(陷阱 T3 的同类),而它在小目录下完全看不出来。
    ///
    /// 这是**结构守护**,不是行为守护:egui 0.30 的 `show_rows` 不把
    /// 实际画出的 range 交给调用方(它内部算完直接喂进 `add_contents`,
    /// 外部拿不到),没法从渲染结果反推「到底画了几行」。改成断言源码里
    /// 用的是 `show_rows` 而不是 `show`——只要这一行还在,虚拟滚动就还在。
    /// F52:两栏各有一个传输入口,方向由栏决定。同时守住 D5 —— 本地栏
    /// 永远不出现远端写操作(加入口时最容易顺手把整套菜单抄过去)。
    #[test]
    fn both_columns_offer_a_transfer_entry_but_only_the_remote_one_can_write() {
        let remote = menu_items_for(PanelColumn::Remote, Some(a_file()), false, false);
        let local = menu_items_for(PanelColumn::Local, Some(a_file()), false, false);
        assert!(
            remote.iter().any(|e| e.label == "下载到本地"),
            "远端栏该有下载:{remote:?}"
        );
        assert!(
            local.iter().any(|e| e.label == "上传到远端"),
            "本地栏该有上传:{local:?}"
        );
        assert!(
            !local.iter().any(|e| matches!(e.item, MenuItem::Ask(_))),
            "本地栏冒出了远端写操作(D5):{local:?}"
        );
    }

    /// F250:两栏都能复制**绝对**路径,但**相对**只在远端栏 —— 基准是远端
    /// 分屏 OSC 7 报的目录,本机文件相对它没有意义(L1)。
    ///
    /// 自证会变红:把本地栏那句 `复制绝对路径` 删掉(第二条),或者把远端
    /// 那条 `CopyRelPath` 也 push 进本地栏那一支(第三条)。
    #[test]
    fn both_columns_can_copy_an_absolute_path_but_only_the_remote_one_a_relative_one() {
        let tg = Some(a_file());
        let remote = menu_items_for(PanelColumn::Remote, tg, false, true);
        let local = menu_items_for(PanelColumn::Local, tg, false, true);
        assert!(
            remote.iter().any(|e| e.item == MenuItem::CopyAbsPath)
                && remote.iter().any(|e| e.item == MenuItem::CopyRelPath),
            "远端栏该有绝对 + 相对两项:{remote:?}"
        );
        assert!(
            local.iter().any(|e| e.item == MenuItem::CopyAbsPath),
            "本地栏该有「复制绝对路径」—— 抄一个本机路径跟改远端毫无关系:{local:?}"
        );
        assert!(
            !local.iter().any(|e| e.item == MenuItem::CopyRelPath),
            "本地栏冒出了「复制相对路径」,而它的基准是远端分屏的目录:{local:?}"
        );
    }

    /// F250:基准不明(或这一栏不在基准之下)时,「复制相对路径」**置灰并
    /// 说出理由**,不是消失 —— 同 F220「粘贴」那条口径(D3-2)。
    ///
    /// 悄悄少一项的症状最难查:用户记得昨天有这一项,今天没了,而程序
    /// 一声不吭。
    ///
    /// 自证会变红:把 `disabled` 那一支改成 `None`(第二条断言),或者
    /// 改成「`rel_ready` 为假就不 push」(第一条 `expect` 直接炸)。
    #[test]
    fn copying_a_relative_path_is_greyed_out_with_a_reason_rather_than_vanishing() {
        let tg = Some(a_file());
        let items = menu_items_for(PanelColumn::Remote, tg, false, false);
        let rel = items
            .iter()
            .find(|e| e.item == MenuItem::CopyRelPath)
            .expect("基准不明时「复制相对路径」不该消失,该置灰");
        assert!(
            rel.disabled.is_some(),
            "基准不明时「复制相对路径」没置灰 —— 点下去只会得到一条吐司"
        );
        // 反过来:基准有了就不许还灰着。
        let ok = menu_items_for(PanelColumn::Remote, tg, false, true);
        let rel = ok
            .iter()
            .find(|e| e.item == MenuItem::CopyRelPath)
            .expect("这一项不该消失");
        assert!(rel.disabled.is_none(), "基准明明有,这一项还灰着");
    }

    /// F250:「复制路径」跟 F220 的「复制」是**两回事**,不能共用一个动作
    /// —— 那个放的是待粘贴的文件(粘一下会真的搬字节),这个放的只是一行字。
    ///
    /// 自证会变红:把 `MenuItem::CopyAbsPath` 的 `into_action` 改成
    /// `FileAction::ClipCopy`。
    #[test]
    fn copying_a_path_is_a_different_action_from_copying_the_file_itself() {
        assert_eq!(
            MenuItem::CopyAbsPath.into_action(),
            FileAction::CopyPath { relative: false }
        );
        assert_eq!(
            MenuItem::CopyRelPath.into_action(),
            FileAction::CopyPath { relative: true }
        );
        assert_ne!(MenuItem::CopyAbsPath.into_action(), FileAction::ClipCopy);
    }

    /// F251:同一档功能必须是**一整段**,而且四档的先后是固定的。
    ///
    /// 分隔线是从「相邻两项的档位变了没」算出来的,所以「档位交错」直接等价
    /// 于「同一类功能被一条横线劈成两半」——「复制」在上面、「复制绝对路径」
    /// 被推到下一段去,正是这次要治的杂乱。这种错法**编译得过、跑得过、
    /// 只有人眼看得出来**,只能靠这条守护。
    ///
    /// 自证会变红:把远端栏的 `刷新` 那一 push 挪到 `粘贴` 前面(Make 档
    /// 出现两段),或者把 `新建文件` 改标成 `MenuGroup::Clip`。
    #[test]
    fn every_group_is_one_contiguous_run_and_the_four_always_come_in_the_same_order() {
        const ORDER: [MenuGroup; 4] = [
            MenuGroup::Fetch,
            MenuGroup::Clip,
            MenuGroup::Modify,
            MenuGroup::Make,
        ];
        let dir = MenuTarget {
            is_file: false,
            size: 0,
        };
        for column in [PanelColumn::Remote, PanelColumn::Local] {
            for target in [Some(a_file()), Some(dir), None] {
                for clip in [false, true] {
                    for rel in [false, true] {
                        let items = menu_items_for(column, target, clip, rel);
                        // 档位第一次出现的先后。同一档再次出现 = 被劈成两段。
                        let mut runs: Vec<MenuGroup> = Vec::new();
                        for e in &items {
                            if runs.last() == Some(&e.group) {
                                continue;
                            }
                            assert!(
                                !runs.contains(&e.group),
                                "{:?} 这一档在 {column:?} 栏出现了两段,中间会横插一条分隔线:{items:?}",
                                e.group
                            );
                            runs.push(e.group);
                        }
                        let expect: Vec<MenuGroup> =
                            ORDER.iter().copied().filter(|g| runs.contains(g)).collect();
                        assert_eq!(
                            runs, expect,
                            "{column:?} 栏的档位顺序跟约定的四档不一致:{items:?}"
                        );
                    }
                }
            }
        }
    }

    /// F251:分隔线**只**出现在两档之间 —— 不领头、不收尾、不会两条挨着。
    ///
    /// 这三种畸形都是「显式存一条分隔线项」那种写法的经典产物(首尾没折叠、
    /// 连续没合并)。这里改成从档位算,畸形本身构造不出来 —— 这条测试守的
    /// 就是「算法还是算出来的,没被人改回去手插」。
    ///
    /// 自证会变红:把 `separator_before` 的判据改成 `i == 0 || …`(领头线,
    /// 第二条断言),或者把 `!=` 改成 `==`(循环里那条)。
    ///
    /// 注意 `i > 0 &&` 换成 `items[i.saturating_sub(1)]` 是**等价变异** ——
    /// 首项那次比的是它自己,照样是 `false`。杀不掉它不代表守护有缺口。
    #[test]
    fn a_separator_never_leads_the_menu_and_only_ever_sits_between_two_groups() {
        let items = menu_items_for(PanelColumn::Remote, Some(a_file()), true, true);
        let sep = separator_before(&items);
        assert_eq!(sep.len(), items.len(), "分隔线表跟菜单项对不上号");
        assert!(!sep[0], "菜单开头画了一条横线:{items:?}");
        for i in 1..items.len() {
            assert_eq!(
                sep[i],
                items[i].group != items[i - 1].group,
                "第 {i} 项「{}」前的分隔线跟档位对不上:{items:?}",
                items[i].label
            );
        }
        assert!(
            sep.iter().any(|&s| s),
            "整份菜单一条分隔线都没有 —— F251 等于没做:{items:?}"
        );
        // 空菜单不许 panic(理论上到不了,但 `sep[0]` 这种写法很容易顺手抄进
        // 生产代码里)。
        assert!(separator_before(&[]).is_empty());
    }

    /// F251:传输那一项的箭头**朝字节流走的方向**。
    ///
    /// 两栏共用 `MenuItem::Transfer`,方向由栏决定 —— 图标写在同一个
    /// `push` 里就必然搞反一个。而「↑ 画成了 ↓」不编译错、不 panic,
    /// 只会让人点错(`ui::icon` 模块开篇写的正是这一类)。
    ///
    /// 自证会变红:把两栏的 `ArrowDown`/`ArrowUp` 对调。
    #[test]
    fn the_transfer_arrow_points_the_way_the_bytes_go_in_that_column() {
        use crate::ui::icon::Glyph;
        let remote = menu_items_for(PanelColumn::Remote, Some(a_file()), false, false);
        let local = menu_items_for(PanelColumn::Local, Some(a_file()), false, false);
        let icon_of = |items: &[MenuEntry], it: MenuItem| {
            items
                .iter()
                .find(|e| e.item == it)
                .unwrap_or_else(|| panic!("{it:?} 不在菜单里"))
                .icon
        };
        assert_eq!(
            icon_of(&remote, MenuItem::Transfer),
            Some(Glyph::ArrowDown),
            "远端栏是「下载到本地」,字节往下走"
        );
        assert_eq!(
            icon_of(&local, MenuItem::Transfer),
            Some(Glyph::ArrowUp),
            "本地栏是「上传到远端」,字节往上走"
        );
        assert_eq!(
            icon_of(&remote, MenuItem::Ask(FileAsk::Delete)),
            Some(Glyph::Cross)
        );
        assert_eq!(icon_of(&remote, MenuItem::Refresh), Some(Glyph::Refresh));
        assert_eq!(icon_of(&remote, MenuItem::NewDir), Some(Glyph::Project));
    }

    /// F251:图标画在按钮左内边距里,而那个内边距是**先量后撑** ——
    /// 量到的原值决定图标画在哪,撑开的新值把文字推到图标右边。
    ///
    /// 顺序反过来(先撑再量)不会编译错、不会 panic:量到的是加宽后的值,
    /// 图标于是往右挪整整一格,**正好压在文字上**。这是渲染层,人眼之外
    /// 没有第二个判据,只能守源码里这两句的先后。
    ///
    /// 同 `a_huge_directory_is_rendered_with_show_rows_not_a_full_scan` 的
    /// 切片手法:只看 `#[cfg(test)]` 之前的生产段,再切出 `menu_body` 一个
    /// 函数的函数体 —— 不切函数的话,`button_padding` 在别处出现一次就够把
    /// 判据搅浑。
    ///
    /// 自证会变红:把量 `pad` 那一行挪到撑宽那一行之后。
    #[test]
    fn the_menu_icon_sits_in_the_padding_we_measured_before_widening_it() {
        let src = include_str!("files_panel.rs");
        let (production, _) = src
            .split_once("#[cfg(test)]")
            .expect("找不到 #[cfg(test)] 边界");
        let body = production
            .split("fn menu_body")
            .nth(1)
            .expect("找不到 menu_body");
        let body = &body[..body.find("\n}\n").expect("找不到 menu_body 的结尾")];
        assert!(
            body.contains("wrap_mode = Some(egui::TextWrapMode::Extend)"),
            "菜单没有关掉折行(F342):窄侧栏里长标签会偶发折成两行"
        );
        let measured = body
            .find("let pad = ui.spacing().button_padding;")
            .expect("menu_body 里没有量原始内边距 —— 图标不知道该画在哪");
        let widened = body
            .find("button_padding.x =")
            .expect("menu_body 里没有撑宽内边距 —— 图标会压在文字上");
        assert!(
            measured < widened,
            "量内边距排在撑宽之后了:量到的是加宽后的值,图标会往右挪一格、正好盖住文字"
        );
        assert!(
            body.contains("separator_before(&items)"),
            "分隔线必须从档位算(F251),不许在渲染里手插 —— 手插必然出现\
             领头/收尾/连成两条的畸形"
        );
        // 置灰项的图标必须**跟着灰**:图标照常亮着,那一行看上去像半启用。
        //
        // 眼下没有一项**既有图标又会置灰**(有图标的五项都不置灰),所以这
        // 一支现在走不到 —— 守它正是因为走不到:哪天给「粘贴」或「在 Mullion
        // 里编辑」补个图标,禁用态的颜色不会有任何东西提醒你。
        assert!(
            body.contains("weak_text_color()"),
            "置灰项的图标没有跟着变灰 —— 那一行会看上去像半启用"
        );
    }

    /// 没有光标行时不给传输入口 —— 点了没反应的菜单项比没有更让人困惑
    /// (与 `新建文件夹…`/`删除…` 同一条口径)。
    #[test]
    fn no_cursor_means_no_transfer_entry_at_all() {
        for column in [PanelColumn::Remote, PanelColumn::Local] {
            let items = menu_items_for(column, None, false, false);
            assert!(
                !items.iter().any(|e| e.item == MenuItem::Transfer),
                "{column:?} 栏在没有光标行时给出了传输入口:{items:?}"
            );
        }
    }

    /// F220:复制/剪切/粘贴只在远端栏出现(D5:只在远端)。
    #[test]
    fn the_clipboard_items_are_remote_only() {
        let tg = Some(MenuTarget {
            is_file: true,
            size: 10,
        });
        let remote: Vec<&str> = menu_items_for(PanelColumn::Remote, tg, true, false)
            .iter()
            .map(|e| e.label)
            .collect();
        for want in ["复制", "剪切", "粘贴"] {
            assert!(remote.contains(&want), "远端栏少了「{want}」");
        }
        let local: Vec<&str> = menu_items_for(PanelColumn::Local, tg, true, false)
            .iter()
            .map(|e| e.label)
            .collect();
        for never in ["复制", "剪切", "粘贴"] {
            assert!(!local.contains(&never), "本地栏出现了「{never}」(只在远端)");
        }
    }

    /// F220:剪贴板空的时候「粘贴」**置灰并说出理由**,不是消失 ——
    /// 悄悄少一项,用户只会以为程序坏了(D3-2)。
    ///
    /// 自证会变红:把那一项改成「剪贴板空就不 push」。
    #[test]
    fn paste_is_greyed_out_with_a_reason_when_the_clipboard_is_empty() {
        let items = menu_items_for(PanelColumn::Remote, None, false, false);
        let paste = items
            .iter()
            .find(|e| e.label == "粘贴")
            .expect("剪贴板空时「粘贴」不该消失,该置灰");
        assert!(paste.disabled.is_some(), "剪贴板空时「粘贴」没置灰");
    }

    /// F220 质量复核挖出的缺口:剪切源行画淡这件事(`row()` 里的
    /// `dimmed` 分支)之前完全没有守护——删掉那个分支 `cargo test
    /// --workspace` 全绿。这条守住算「哪些名字要淡」的那一半
    /// (`cut_names_for`,纯函数,见其文档);下面
    /// `cut_dimming_yields_to_unusable_but_beats_dir_color` 守另一半
    /// (`row()` 里颜色判据本身的分支顺序)。
    ///
    /// 自证会变红:把 `cut_names_for` 里 `.filter(|c| c.mode == ClipMode::Cut)`
    /// 删掉(复制的源行也跟着变淡)。
    #[test]
    fn cut_names_for_is_empty_for_copy_and_for_the_local_column() {
        let a = RemotePath::from_bytes(b"/a".to_vec());
        let cut = RemoteClip {
            mode: ClipMode::Cut,
            items: vec![(RemotePath::from_bytes(b"/a/b.txt".to_vec()), false)],
        };
        let copy = RemoteClip {
            mode: ClipMode::Copy,
            items: vec![(RemotePath::from_bytes(b"/a/b.txt".to_vec()), false)],
        };

        let names = cut_names_for(Some(&cut), PanelColumn::Remote, &a);
        assert_eq!(
            names,
            [b"b.txt".to_vec()].into_iter().collect(),
            "Cut 模式下该拿到那批条目的末段名字"
        );

        assert!(
            cut_names_for(Some(&copy), PanelColumn::Remote, &a).is_empty(),
            "Copy 模式不该有任何名字变淡——源文件还在原地,不是「已挪走待落地」"
        );
        assert!(
            cut_names_for(Some(&cut), PanelColumn::Local, &a).is_empty(),
            "本地栏恒空集(D5:剪贴板只在远端出现),不然会被同名文件误伤"
        );
        assert!(
            cut_names_for(None, PanelColumn::Remote, &a).is_empty(),
            "没有剪贴板时自然是空集"
        );
    }

    /// F220 代码质量复核挖出的真缺口:`cut_names_for` 原来只按末段名字
    /// 判,全程没比较 `cwd` —— 在 `/a` 剪切 `foo` 后切到 `/b`,`/b` 里那个
    /// 从没被剪切过的 `foo` 会被一起画淡,谎报「已剪走待落地」。
    ///
    /// **逐条比较**(不是整批信一个目录):剪贴板里混着 `/a/foo`(当前目录
    /// 之外)和 `/b/bar`(当前目录之内)时,只有 `bar` 该出现在集合里。
    ///
    /// 自证会变红:把 `.filter(|(p, _)| &p.parent() == cwd)` 删掉。
    #[test]
    fn cut_names_for_only_dims_entries_whose_parent_is_the_current_cwd() {
        let cut = RemoteClip {
            mode: ClipMode::Cut,
            items: vec![
                (RemotePath::from_bytes(b"/a/foo".to_vec()), false),
                (RemotePath::from_bytes(b"/b/bar".to_vec()), false),
            ],
        };
        let cwd = RemotePath::from_bytes(b"/b".to_vec());

        let names = cut_names_for(Some(&cut), PanelColumn::Remote, &cwd);
        assert!(
            !names.contains(b"foo".as_slice()),
            "foo 是 /a 底下剪的,切到 /b 之后不该跟着变淡——/b 里同名的 foo\
             (如果有)从没被剪切过"
        );
        assert!(
            names.contains(b"bar".as_slice()),
            "bar 就在当前目录 /b 底下,该出现在集合里"
        );
    }

    /// F220 质量复核挖出的缺口(另一半):`row()` 里 `fg` 颜色判据的分支
    /// 顺序是 `!usable → dimmed → EntryKind::Dir → 普通文件`,谁排前面
    /// 谁赢。只测「`dimmed=true` 单独一种输入」测不出顺序被打乱——把
    /// `dimmed` 分支挪到 `!usable` 前面、或挪到 `Dir` 后面,那种测法照样
    /// 全绿。这里用两组「相邻分支都满足」的输入分别钉住两条边界。
    ///
    /// 自证会变红:
    /// - 删掉 `row()` 里整个 `dimmed` 分支 → 两个断言都红。
    /// - 把 `dimmed` 分支挪到 `!usable` 判断之前 → 「不可操作」那组断言红
    ///   (不可操作的名字会显示成 `fg_muted` 而不是更暗的 `fg_dimmer`)。
    #[test]
    fn cut_dimming_yields_to_unusable_but_beats_dir_color() {
        fn text_color(entries: &[Entry], dimmed: bool, needle: &str) -> egui::Color32 {
            let t = crate::theme::MULLION_DARK;
            let e = entries[0].clone();
            let cols = ColWidths::default();
            let width = content_w(&cols, PanelColumn::Remote);
            let ctx = egui::Context::default();
            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::none())
                    .show(ctx, |ui| {
                        let rect =
                            egui::Rect::from_min_size(ui.max_rect().min, egui::vec2(width, ROW_H));
                        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                            row(
                                ui,
                                &t,
                                &e,
                                PanelColumn::Remote,
                                false,
                                &cols,
                                &crate::files::owners::OwnerNames::default(),
                                dimmed,
                            );
                        });
                    });
            });
            find_text_color(&out.shapes, needle)
                .unwrap_or_else(|| panic!("没画出「{needle}」对应的文字"))
        }

        let t = crate::theme::MULLION_DARK;

        // 边界 1:`!usable` 必须赢过 `dimmed`——两者都满足时,颜色该是
        // `fg_dimmer`,不是 `fg_muted`(否则「这名字动不了」这条既有信号
        // 会被剪切降色悄悄盖掉)。
        let unusable = vec![entry(
            &[0xd6, 0xd0, b'.', b't', b'x', b't'],
            EntryKind::File,
        )];
        assert_eq!(
            text_color(&unusable, true, "\u{fffd}"),
            theme::c32(t.fg_dimmer),
            "不可操作 + 已剪切:颜色该是 fg_dimmer(不可操作优先),而不是 fg_muted"
        );

        // 边界 2:`dimmed` 必须赢过 `EntryKind::Dir`——两者都满足时,颜色
        // 该是 `fg_muted`,不是目录专属的 `fg_strong`。
        let cut_dir = vec![entry(b"d", EntryKind::Dir)];
        assert_eq!(
            text_color(&cut_dir, true, "d"),
            theme::c32(t.fg_muted),
            "目录 + 已剪切:颜色该是 fg_muted(剪切降色优先于目录高亮)"
        );
        assert_eq!(
            text_color(&cut_dir, false, "d"),
            theme::c32(t.fg_strong),
            "前提对照:同一个目录不剪切时该是 fg_strong,证明上一条真的是\
             因为 dimmed 才变的色,不是这个目录本来就该是 fg_muted"
        );
    }

    #[test]
    fn a_huge_directory_is_rendered_with_show_rows_not_a_full_scan() {
        // `include_str!` 把这份测试代码自身也读了进来 —— 断言字符串若直接
        // 写死要找的那句代码,会在源码里连自己这行都算命中,变成一条自证
        // 自伪的假测试。用 `#[cfg(test)]` 之前的部分(纯生产代码,不含本
        // 测试模块)来匹配,避免这个自我引用陷阱。
        let src = include_str!("files_panel.rs");
        // 用 `split_once`:`split().next()` 在找不到分隔符时返回的是**整份源码**
        // 的 `Some`,那句 `.expect("找不到边界")` 永远走不到 —— 一条自称在兜底、
        // 实际是死代码的断言。`split_once` 找不到就是 `None`,兜底才真的存在。
        let (production, _) = src
            .split_once("#[cfg(test)]")
            .expect("找不到 #[cfg(test)] 边界");
        assert!(
            // F219:幽灵行占位之后行数变成 `rows.len() + new_row`,不再是
            // 裸的 `rows.len()`——更新这条守护匹配的字面串,理由与判据本身
            // (走 `show_rows` 而不是全量扫描)不变。
            production.contains(".show_rows(ui, ROW_H, rows.len() + new_row,"),
            "渲染必须走 show_rows 虚拟滚动,否则两万项目录会把帧时间打穿"
        );
    }

    /// 质量复核修复(F219):`taken`(新建态判重集合)必须建在 `new_row == 1`
    /// 门控**里面**——它只在 `ix == 0 && new_row == 1` 那一个分支里用得到
    /// (见 `taken_ref.contains` 那一行),`show_rows` 的虚拟滚动保护不了它:
    /// 它跑在虚拟滚动**外面**,对 `state.entries` 全量扫描 + 每个名字借一次
    /// 引用建树,不看这一帧实际画了几行。用户 99% 的时间不在新建文件,不
    /// 门住的话每一帧都要白付这份开销(N1/N5 那几个切片专门为空载
    /// CPU/内存立的规矩,这类回归在意)。
    ///
    /// 判据不是「这段构建代码存在」(那种判据在把它整段搬到门控外面之后
    /// 照样绿——字面串原样还在,只是挪了位置);是「它跟门控写成**同一条
    /// 表达式**」:`(new_row == 1)` 后面紧跟 `.then(`,这个相邻关系本身就是
    /// 门控——把构建挪到门控外面(改回无条件收集),这一整串连续字面文本
    /// 会跟着门控一起从源码里消失,不是「还在只是搬了家」。同一份源码切片
    /// 手法照抄 `a_huge_directory_is_rendered_with_show_rows_not_a_full_scan`:
    /// 用 `#[cfg(test)]` 之前的部分匹配,避免匹配到测试自身这句字面串。
    ///
    /// 自证会变红:把 `(new_row == 1).then(|| state.entries.iter()....collect())`
    /// 改回无条件的 `state.entries.iter()....collect()`。
    #[test]
    fn the_dedup_set_for_new_file_naming_is_built_only_inside_the_ghost_row_gate() {
        let src = include_str!("files_panel.rs");
        let (production, _) = src
            .split_once("#[cfg(test)]")
            .expect("找不到 #[cfg(test)] 边界");
        assert!(
            production.contains(
                "(new_row == 1).then(|| state.entries.iter().map(|e| e.name.as_bytes()).collect());"
            ),
            "taken 判重集合的构建必须跟 `new_row == 1` 门控写成同一条表达式 \
             —— 不然不新建态时(用户 99% 的时间)每帧都要为一个用不上的集合 \
             付一次整目录遍历 + 堆分配"
        );
    }

    /// 把一栏画两帧,收集画出来的全部文本。
    ///
    /// 两帧不是保险起见:egui 的 `Panel`/`Area` 首帧带 fade_in,记的是
    /// `Shape::Noop`,只画一帧一个字都读不到。
    ///
    /// `cols`:调用方传列宽 —— 非 UTF-8 那两条测试要用远宽于默认值的名称列
    /// (见其调用处注释:默认 220pt 下这两条只是踩着 1pt 余量幸存,字体度量/
    /// DPI/字体版本任何一点漂移都会让它们翻红)。
    fn rendered_texts(state: &mut PaneState, cols: &mut ColWidths) -> Vec<String> {
        let t = crate::theme::MULLION_DARK;
        let ctx = egui::Context::default();
        let mut texts = Vec::new();
        for _ in 0..2 {
            texts.clear();
            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        state,
                        false,
                        BookmarkView::none(),
                        0,
                        cols,
                        None,
                        None,
                        None,
                    );
                });
            });
            for shape in out.shapes.iter() {
                if let egui::epaint::Shape::Text(ts) = &shape.shape {
                    texts.push(ts.galley.text().to_owned());
                }
            }
        }
        texts
    }

    /// 非 UTF-8 的名字必须**看得见**(用户要知道那儿有东西)且**标注不可操作**。
    ///
    /// 用远宽于默认值的名称列(900pt)跑 —— 这条守的是「提示存在」,不是
    /// 「窄列下也完整可见」;实测默认 220pt 名称列下,拼完整串
    /// `中.txt(名称非 UTF-8,本版无法操作)` 宽 193.0pt,预算
    /// `220 - 24(图标+间隙) - 4(SP_XS) = 192.0pt`,只差 1pt 就会把
    /// 「名称非 UTF-8」这句自己截掉 —— 字体度量/DPI/字体版本任何一点漂移
    /// 都会让它翻红,不该悬在这种边界上。
    #[test]
    fn a_non_utf8_name_is_shown_with_an_explicit_note() {
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![entry(
            &[0xd6, 0xd0, b'.', b't', b'x', b't'],
            EntryKind::File,
        )];
        state.load = Load::Ready;

        let mut cols = ColWidths {
            name: 900.0,
            ..ColWidths::default()
        };
        let texts = rendered_texts(&mut state, &mut cols);
        assert!(
            texts.iter().any(|s| s.contains("名称非 UTF-8")),
            "非 UTF-8 条目要带明确说明,实际画出来的文本: {texts:?}"
        );
        assert!(
            texts.iter().any(|s| s.contains('\u{fffd}')),
            "同时还要能看见那个名字本身"
        );
    }

    /// 线上 lossy 过的名字(**本身是合法 UTF-8**,只是含 `U+FFFD`)同样要
    /// 标注不可操作。
    ///
    /// 这条和上一条**不能互相替代**:上一条的 fixture 是裸的非法 UTF-8 字节,
    /// `is_utf8()` 与 `is_operable()` 在它身上答案一致,于是把 `row()` 的判据
    /// 从 `is_operable()` 改回 `is_utf8()` 它照样绿。而 `russh-sftp 2.4.0` 收包
    /// 时就把非 UTF-8 字节 lossy 成了这种串 —— 真实链路上到手的**只有**这一类,
    /// 上一条守不住的恰恰是唯一会发生的那种。
    ///
    /// 同上一条,用 900pt 名称列跑 —— 理由同见其文档注释。
    #[test]
    fn a_lossy_name_that_is_valid_utf8_is_still_marked_unusable() {
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![entry("\u{fffd}\u{fffd}.txt".as_bytes(), EntryKind::File)];
        state.load = Load::Ready;
        assert!(
            state.entries[0].name.is_utf8(),
            "前提:这串本身是合法 UTF-8,这正是不能拿 is_utf8() 当判据的原因"
        );

        let mut cols = ColWidths {
            name: 900.0,
            ..ColWidths::default()
        };
        let texts = rendered_texts(&mut state, &mut cols);
        assert!(
            texts.iter().any(|s| s.contains("名称非 UTF-8")),
            "lossy 名字也要标注不可操作,实际画出来的文本: {texts:?}"
        );
    }

    /// D1/D4:标签宿主两栏必须**都**画出来,且各自读的是自己那份状态 ——
    /// 远端 fixture 的名字不该出现在本地栏,反之亦然。用与 `rendered_texts`
    /// 相同的两帧手法(egui `Panel`/`Area` 首帧 sizing pass 的坑,见其文档)。
    ///
    /// 破坏性验证:把 `content` 里第二个 `show(ui, t, "本地", &mut frame.local, ...)`
    /// 误写成再画一次 `&mut frame.remote`(复制粘贴错一个字段名的那类真实
    /// 失误)——`local-only.txt` 必须消失,断言 2 变红。
    #[test]
    fn content_renders_both_panels_with_their_own_state() {
        let t = crate::theme::MULLION_DARK;
        let mut frame = PanelFrame {
            remote: PaneState::new(RemotePath::from_bytes(b"/".to_vec())),
            local: PaneState::new(RemotePath::from_bytes(b"/".to_vec())),
            bookmarks: Vec::new(),
            local_bookmarks: Vec::new(),
            session_bound: false,
            active_column: PanelColumn::default(),
            clip: None,
            find: None,
            find_seq: 0,
        };
        frame.remote.entries = vec![entry(b"remote-only.txt", EntryKind::File)];
        frame.remote.load = Load::Ready;
        frame.local.entries = vec![entry(b"local-only.txt", EntryKind::File)];
        frame.local.load = Load::Ready;

        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut texts = Vec::new();
        for _ in 0..2 {
            texts.clear();
            let out = ctx.run(egui::RawInput::default(), |ctx| {
                content(
                    ctx, &t, 1, false, &mut frame, 0, &mut cols, &mut None, &mut false, None, None,
                );
            });
            for shape in out.shapes.iter() {
                if let egui::epaint::Shape::Text(ts) = &shape.shape {
                    texts.push(ts.galley.text().to_owned());
                }
            }
        }
        assert!(
            texts.iter().any(|s| s.contains("remote-only.txt")),
            "远端栏没画出来,实际画出来的文本: {texts:?}"
        );
        assert!(
            texts.iter().any(|s| s.contains("local-only.txt")),
            "本地栏没画出来,实际画出来的文本: {texts:?}"
        );
    }

    /// 在渲染结果的形状树里数「描边颜色是 `color`、宽度 > 0」的矩形个数 ——
    /// 焦点边框就是这么画的(`show` 里 `ui.painter().rect_stroke(...,
    /// theme::focus_ring(t))`,F206 起线宽/圆角走 theme 一个出口)。跟
    /// `find_text_pos` 一样
    /// 要递归 `Shape::Vec`,egui 把子控件的形状树套在里面一层。
    fn count_stroked_rects(shapes: &[egui::epaint::ClippedShape], color: egui::Color32) -> usize {
        fn walk(shape: &egui::Shape, color: egui::Color32, n: &mut usize) {
            match shape {
                egui::Shape::Vec(v) => {
                    for s in v {
                        walk(s, color, n);
                    }
                }
                egui::Shape::Rect(r) if r.stroke.color == color && r.stroke.width > 0.0 => {
                    *n += 1;
                }
                _ => {}
            }
        }
        let mut n = 0;
        for cs in shapes {
            walk(&cs.shape, color, &mut n);
        }
        n
    }

    /// 同上,但把矩形本身收出来 —— 判「画了几个」不够时(F206 要判线宽和
    /// 圆角)拿这个。
    fn collect_stroked_rects(
        shapes: &[egui::epaint::ClippedShape],
        color: egui::Color32,
    ) -> Vec<egui::epaint::RectShape> {
        fn walk(shape: &egui::Shape, color: egui::Color32, out: &mut Vec<egui::epaint::RectShape>) {
            match shape {
                egui::Shape::Vec(v) => {
                    for s in v {
                        walk(s, color, out);
                    }
                }
                egui::Shape::Rect(r) if r.stroke.color == color && r.stroke.width > 0.0 => {
                    out.push(*r);
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for cs in shapes {
            walk(&cs.shape, color, &mut out);
        }
        out
    }

    /// 数一数有多少个指定填充色的矩形。`w_range` 用来把宽窄不同的两种矩形
    /// 分开(整行底色 vs 2pt 的左侧色条)——只判颜色的话,色条和底色都算
    /// 进去,「色条没画」这种退化验不出来。
    fn count_filled_rects(
        shapes: &[egui::epaint::ClippedShape],
        color: egui::Color32,
        w_range: std::ops::RangeInclusive<f32>,
    ) -> usize {
        shapes
            .iter()
            .filter(|s| match &s.shape {
                egui::epaint::Shape::Rect(r) => {
                    r.fill == color && w_range.contains(&r.rect.width())
                }
                _ => false,
            })
            .count()
    }

    /// F150:选中行必须画成 accent 半透明 + 左侧 2pt 实色色条。
    ///
    /// 原来画的是 `sunken_bg`(#0e1018),比 `panel_bg`(#14161f)还暗 —— 用户
    /// 报「按 Ctrl 点,屏幕上完全没变化」,根因就在这儿。这条测试拿颜色本身
    /// 当判据,换回任何一个比背景暗的 token 都会红。
    #[test]
    fn a_selected_row_is_painted_with_the_accent_fill_not_the_sunken_bg() {
        let t = crate::theme::MULLION_DARK;
        let mut frame = two_columns();
        frame
            .remote
            .selected
            .insert(RemotePath::from_bytes(b"b.txt".to_vec()));
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut render = |frame: &mut PanelFrame| {
            let mut out = None;
            let o = ctx.run(raw(None), |ctx| {
                out = Some(content(
                    ctx, &t, 1, true, frame, 0, &mut cols, &mut None, &mut false, None, None,
                ));
            });
            let _ = out;
            o
        };
        let _ = render(&mut frame);
        let out = render(&mut frame);

        assert_eq!(
            count_filled_rects(
                &out.shapes,
                crate::theme::selection_fill(&t),
                20.0..=f32::MAX
            ),
            1,
            "选中的那一行该有一块 accent 半透明的整行底色"
        );
        assert_eq!(
            count_filled_rects(&out.shapes, crate::theme::c32(t.accent), 1.0..=3.0),
            1,
            "选中的那一行该有一条 2pt 宽的 accent 实色左侧色条"
        );
        assert_eq!(
            count_filled_rects(&out.shapes, crate::theme::c32(t.sunken_bg), 20.0..=f32::MAX),
            0,
            "不该再用 sunken_bg 画选中行 —— 它比 panel_bg 还暗,等于没画"
        );
    }

    /// 复核 #2(代码质量复核挖出的可达性缺口):F6/Tab 把键盘焦点切到文件
    /// 面板时,必须画一条能看见的边框——不然 F6/Tab 是否生效在真实使用和
    /// Task 13 的人工验收里都无从判断。未聚焦(`focused == false`)时**不能
    /// 画任何东西**,常亮的指示器等于没有信息量。颜色复用既有语义色
    /// `t.accent`(选中态同款),不新造色值(UI 视觉规格已冻结,spec §4.6)。
    ///
    /// 变异点:把 `show` 里的 `if focused { ... }` 改成恒为 `true`(或者
    /// 干脆删掉 `if focused` 只留边框绘制)——`focused == false` 分支的
    /// 断言(数量为 0)必须变红。反过来把边框绘制整段删掉,`focused ==
    /// true` 分支的断言(数量为 1)也必须变红。
    #[test]
    fn a_focus_border_is_drawn_only_when_the_panel_has_keyboard_focus() {
        let t = crate::theme::MULLION_DARK;
        let accent = theme::c32(t.accent);

        let render = |focused: bool| -> usize {
            let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
            state.entries = vec![entry(b"a.txt", EntryKind::File)];
            state.load = Load::Ready;
            let ctx = egui::Context::default();
            let mut cols = ColWidths::default();
            let mut n = 0;
            for _ in 0..2 {
                let out = ctx.run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        show(
                            ui,
                            &t,
                            "远端",
                            1,
                            PanelColumn::Remote,
                            &mut state,
                            focused,
                            BookmarkView::none(),
                            0,
                            &mut cols,
                            None,
                            None,
                            None,
                        );
                    });
                });
                n = count_stroked_rects(&out.shapes, accent);
            }
            n
        };

        assert_eq!(
            render(false),
            0,
            "面板没有键盘焦点时不该画任何焦点边框(常亮 = 没有信息量)"
        );
        assert_eq!(render(true), 1, "面板持有键盘焦点时必须画出焦点边框");
    }

    /// F206:文件面板的焦点框跟 pane 的焦点线**长得一样** —— 细线、直角。
    ///
    /// 用户实报:同一个语义(「键盘现在归我」)在屏幕上有两种长相。走查前
    /// 这里是 2 点、圆角 4,pane 那边是 1 点、直角。判据钉在 `theme` 的常量
    /// 上而不是抄一遍数字:换了那个常量,三处该一起变。
    ///
    /// 自证会变红:把 `show` 里的 `theme::focus_ring(t)` 换回
    /// `egui::Stroke::new(2.0, theme::c32(t.accent))`,或者把
    /// `theme::FOCUS_RING_ROUNDING` 换回 `egui::Rounding::same(4.0)`。
    #[test]
    fn the_files_panel_focus_ring_is_the_same_thin_square_line_as_a_pane_edge() {
        let t = crate::theme::MULLION_DARK;
        let accent = theme::c32(t.accent);
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![entry(b"a.txt", EntryKind::File)];
        state.load = Load::Ready;
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut rings = Vec::new();
        for _ in 0..2 {
            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        &mut state,
                        true,
                        BookmarkView::none(),
                        0,
                        &mut cols,
                        None,
                        None,
                        None,
                    );
                });
            });
            rings = collect_stroked_rects(&out.shapes, accent);
        }
        assert_eq!(rings.len(), 1, "焦点框没画出来 —— 下面两条断言会空过");
        assert_eq!(
            rings[0].stroke.width,
            crate::theme::FOCUS_RING_W,
            "焦点框的线宽跟 pane 的焦点线不一致"
        );
        assert_eq!(
            rings[0].rounding,
            crate::theme::FOCUS_RING_ROUNDING,
            "焦点框是圆角的 —— pane 那条是直角,同一个语义两种长相"
        );
    }

    /// F261:焦点框跟内容之间要有一圈空隙,而且**这圈空隙必须还在本栏之内**。
    ///
    /// 用户实报「太紧逼了」。修法是往外扩(`ui.max_rect().expand(GAP)`),不是
    /// 把内容往里推 —— 内容位置和列宽预算因此一点不动。但往外扩有个天花板:
    /// 两个宿主都是「裁剪区按原样、布局预算 `shrink2(column_pad())`」,能借的
    /// 留白只有 `column_pad` 那一档(`SP_XS` = 4)。扩过头就顶到裁剪边被切掉
    /// 半条线 —— 而**被裁掉这件事在 shape 里看不出来**(`rect_stroke` 照样记一
    /// 个完整矩形,裁剪是 tessellate 之后的事),所以这条判据只能拿「框有没有
    /// 跑出裁剪矩形」来钉,不能等着数形状。
    ///
    /// 脚手架照抄真实宿主的两层:外面是裁剪矩形,里面 `shrink2(column_pad())`
    /// 才是 `show()` 拿到的 `max_rect`。直接在 `CentralPanel` 上跑测不出来 ——
    /// 那里裁剪区和布局预算是同一个矩形,扩多少都"出界"。
    ///
    /// 自证会变红(三条各自):
    /// 1. 把 `expand(theme::FOCUS_RING_GAP)` 去掉 → 空隙断言红;
    /// 2. 把 `FOCUS_RING_GAP` 改成 0 → 空隙断言红;
    /// 3. 把 `FOCUS_RING_GAP` 改成 6(> `column_pad`) → 出界断言红。
    #[test]
    fn the_focus_ring_stands_off_the_content_without_leaving_the_column() {
        let t = crate::theme::MULLION_DARK;
        let accent = theme::c32(t.accent);
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![entry(b"a.txt", EntryKind::File)];
        state.load = Load::Ready;
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        // 这一栏的裁剪矩形(宿主给的),和 `show()` 实际拿到的布局预算。
        let outer = egui::Rect::from_min_size(egui::pos2(20.0, 30.0), egui::vec2(400.0, 500.0));
        let inner = outer.shrink2(column_pad());
        let mut rings = Vec::new();
        for _ in 0..2 {
            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                        ui.set_clip_rect(outer);
                        show(
                            ui,
                            &t,
                            "远端",
                            1,
                            PanelColumn::Remote,
                            &mut state,
                            true,
                            BookmarkView::none(),
                            0,
                            &mut cols,
                            None,
                            None,
                            None,
                        );
                    });
                });
            });
            rings = collect_stroked_rects(&out.shapes, accent);
        }
        assert_eq!(rings.len(), 1, "焦点框没画出来 —— 下面两条断言会空过");
        let ring = rings[0].rect;
        assert!(
            ring.min.x <= inner.min.x - 1.0
                && ring.min.y <= inner.min.y - 1.0
                && ring.max.x >= inner.max.x + 1.0
                && ring.max.y >= inner.max.y + 1.0,
            "焦点框贴着内容画(框 {ring:?} vs 内容预算 {inner:?})—— 用户报的\
             正是这个「太紧逼」"
        );
        assert!(
            outer.contains_rect(ring),
            "焦点框扩出了本栏的裁剪矩形(框 {ring:?} vs 裁剪 {outer:?})—— \
             线会被切掉,屏幕上是个缺边的框。要再宽只能动 `column_pad`,\
             而那会把内容一起往里推"
        );
    }

    /// F262 的脚手架:造一块只有 `id` 有意义的 `PaneGeom`。
    fn pane_geom(id: u32) -> crate::shell::workspace::PaneGeom {
        use crate::shell::workspace::PxRect;
        let px = PxRect {
            x: 0,
            y: 0,
            w: 800,
            h: 600,
        };
        crate::shell::workspace::PaneGeom {
            id: mullion_core::layout::PaneId(id),
            px,
            title_px: px,
            term_px: px,
            grid: (80, 24),
        }
    }

    /// F262 的脚手架:一块分屏的标题条视图,只填这条测试在乎的三样。
    fn title_of(
        id: u32,
        index: usize,
        appearance: Option<&crate::ui::badge::Appearance>,
    ) -> crate::ui::pane_title::TitleView<'_> {
        crate::ui::pane_title::TitleView {
            geom: pane_geom(id),
            index,
            host: None,
            status: crate::shell::workspace::PaneStatus::Live,
            focused: false,
            appearance,
            cwd_leaf: None,
            tmux: None,
            project: None,
            project_icon: None,
            notice: None,
            drawer: false,
            stats: Vec::new(),
            ports: None,
            attention: false,
            win_menu: crate::win_link::WinMenu::Hidden,
            phone: crate::phone_link::PhoneMenu::Hidden,
        }
    }

    /// F262:归属分屏认得出来 —— 而且**三种「算不出唯一归属」的情况一律不写**。
    ///
    /// 宁可不写也不能写错:这行字的全部用途就是让用户把侧栏和某一块 pane
    /// 对上,指错了比没有更糟(他会照着那块 pane 去理解上传下载落在哪儿)。
    ///
    /// 自证会变红(逐条):
    /// - 去掉 `titles.len() < 2` 那道门 —— 「只有一块分屏」那条红;
    /// - 把 `find(..)?` 换成 `titles.first()` —— 「pane 已经不在了」那条红;
    /// - 把 `ColorTarget::PaneTitle` 换成别的落点 —— 颜色那条红。
    #[test]
    fn the_sidebar_only_names_its_owner_pane_when_that_owner_is_unambiguous() {
        use mullion_core::layout::PaneId;
        let a = crate::ui::badge::Appearance {
            color: Some(mullion_store::ColorSpec {
                hex: "#3b82f6".into(),
                apply_to: vec![mullion_store::ColorTarget::PaneTitle],
            }),
            ..Default::default()
        };

        let two = [title_of(1, 1, None), title_of(2, 2, Some(&a))];
        let tag = owner_tag(&two, Some(PaneId(2))).expect("两块分屏、归属在册,该认出来");
        assert_eq!(tag.index, 2, "分屏号跟标题条对不上 —— 用户没法把两处连起来");
        assert_eq!(
            tag.color,
            Some(egui::Color32::from_rgb(0x3b, 0x82, 0xf6)),
            "没取到这块 pane 的 F62 语义色"
        );

        assert!(
            owner_tag(&[title_of(1, 1, None)], Some(PaneId(1))).is_none(),
            "只有一块分屏时还写「分屏 1」—— 没有别的 pane 可混淆,是纯噪音"
        );
        assert!(
            owner_tag(&two, Some(PaneId(9))).is_none(),
            "归属的那块 pane 已经不在这一帧的标题里(被关掉/换了标签),\
             却照样写了 —— 序号会指到另一块 pane 上"
        );
        assert!(owner_tag(&two, None).is_none(), "压根没记下归属却写了字");

        // 会话没把色勾到 `PaneTitle` 这个落点上 → 只写字、不画竖条。
        let b = crate::ui::badge::Appearance {
            color: Some(mullion_store::ColorSpec {
                hex: "#3b82f6".into(),
                apply_to: vec![mullion_store::ColorTarget::Tab],
            }),
            ..Default::default()
        };
        let other = [title_of(1, 1, None), title_of(2, 2, Some(&b))];
        assert_eq!(
            owner_tag(&other, Some(PaneId(2)))
                .expect("归属仍然认得出")
                .color,
            None,
            "用户没把色勾到「pane 的身份」这个落点上,侧栏不该绕过这个意思"
        );
    }

    /// F262:栏头那句话真的画在**远端栏**里,而且归属算不出来时一个字都不画。
    ///
    /// 判据是「文字落在**远端栏自己那块矩形**里」,不是「在屏幕下半部」——
    /// 侧栏两栏是 0.4 / 0.6 上下堆叠,远端栏的顶边在屏幕中线**上方**,拿中线
    /// 当分界会把画对了的那一版判红(第一版就是这么错的)。两栏的矩形从
    /// F100 的插桩点(`文件面板/本地`、`文件面板/远端`)拿,跟真实布局同源。
    ///
    /// 写在本地栏是个真实的错法 —— 本地栏是**本机**的目录,跟哪块分屏没关系。
    ///
    /// 自证会变红:
    /// - 把 `owner_header` 的调用挪到本地栏那个 `scope_builder` 里 —— 归属栏判据红;
    /// - 把 `if let Some(tag) = owner` 去掉(无条件画)—— 「不该有」那条红。
    #[test]
    fn the_owner_line_is_drawn_in_the_remote_column_and_only_when_there_is_an_owner() {
        let t = crate::theme::MULLION_DARK;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
        let tag = OwnerTag {
            index: 2,
            color: Some(egui::Color32::from_rgb(0x3b, 0x82, 0xf6)),
            name: None,
            icon: None,
        };
        let render = |owner: Option<&OwnerTag>| {
            let ctx = egui::Context::default();
            annotate::toggle(&ctx);
            let mut ui_state = crate::ui::UiState::default();
            let mut frame = two_columns();
            let mut shapes = Vec::new();
            for _ in 0..2 {
                shapes = ctx
                    .run(
                        egui::RawInput {
                            screen_rect: Some(screen),
                            ..Default::default()
                        },
                        |ctx| {
                            sidebar(
                                ctx,
                                &t,
                                &mut ui_state,
                                7,
                                true,
                                &mut frame,
                                0,
                                &mut false,
                                None,
                                None,
                                owner,
                            );
                        },
                    )
                    .shapes;
            }
            let local = annotate::spot_rect(&ctx, "文件面板/本地").expect("本地栏没画");
            let remote = annotate::spot_rect(&ctx, "文件面板/远端").expect("远端栏没画");
            (shapes, local, remote)
        };

        let needle = owner_header_text(None, 2);
        let (with, local, remote) = render(Some(&tag));
        let pos = find_text_pos(&with, &needle)
            .unwrap_or_else(|| panic!("侧栏里没找到「{needle}」—— 栏头压根没画"));
        assert!(
            remote.contains(pos) && !local.contains(pos),
            "「{needle}」没画在远端栏里(pos={pos:?} 远端={remote:?} 本地={local:?})\
             —— 本地栏是本机目录,跟哪块分屏无关"
        );

        let (without, _, _) = render(None);
        assert!(
            find_text_pos(&without, "分屏").is_none(),
            "算不出归属时还是写了「分屏 …」—— 指错比没有更糟"
        );
    }

    /// F265:连上了就写**节点名**,没连上才退回「远端 · 分屏 N」。
    ///
    /// 用户实报:序号答不出「这一栏通向哪台机器」,而那正是上传下载会落到
    /// 谁那儿的判据。
    ///
    /// **反面那条(没名字才退回序号)不能省**:只断言「有名字时写名字」的话,
    /// 一个「两样都写」的实现照样过,而那与用户要的「把序号换成名字」不是
    /// 一回事;只断言「没名字时写序号」的话,`owner_header_text` 原封不动
    /// 也能过。
    ///
    /// 自证会变红:把 `owner_header_text` 的 `Some(n) => n.to_string()` 分支
    /// 删掉(恒返回「远端 · 分屏 N」)。
    #[test]
    fn the_owner_line_names_the_node_and_falls_back_to_the_index_only_when_unnamed() {
        assert_eq!(owner_header_text(Some("内网跳板机"), 2), "内网跳板机");
        assert!(
            !owner_header_text(Some("内网跳板机"), 2).contains("分屏"),
            "有节点名时还挂着序号 —— 要的是把序号换掉,不是两样都写"
        );
        assert_eq!(owner_header_text(None, 2), "远端 · 分屏 2");
    }

    /// F265:节点名和图标是从**这一帧的标题条真值**里取的,不是另找一条路。
    ///
    /// 图标走 `pane_title::icon_of` 这同一个出口 —— 各挑各的话,侧栏画会话
    /// 图标、标题条画项目图标,同一块 pane 在两处长得不一样(F238 定的
    /// 「属于项目就用项目的图标」在侧栏会失效)。
    ///
    /// 自证会变红:
    /// - 把 `name: v.host.filter(..)` 换成 `None` —— 名字那条红;
    /// - 把 `icon:` 那行换成 `appearance.and_then(|a| a.icon.as_ref())`
    ///   (绕开 `icon_of`)—— 项目图标那条红。
    #[test]
    fn the_owner_tag_takes_its_name_and_icon_from_the_title_bar() {
        use mullion_core::layout::PaneId;
        let sess_icon = mullion_store::IconSpec {
            kind: mullion_store::IconKind::Ico,
            value: "会话的".into(),
            bg: None,
        };
        let proj_icon = mullion_store::IconSpec {
            kind: mullion_store::IconKind::Ico,
            value: "项目的".into(),
            bg: None,
        };
        let a = crate::ui::badge::Appearance {
            icon: Some(sess_icon.clone()),
            ..Default::default()
        };
        let mut two = [title_of(1, 1, None), title_of(2, 2, Some(&a))];
        two[1].host = Some("内网跳板机");

        let tag = owner_tag(&two, Some(PaneId(2))).expect("归属认得出");
        assert_eq!(tag.name, Some("内网跳板机"), "没把节点名取出来");
        assert_eq!(
            tag.icon.map(|i| i.value.as_str()),
            Some("会话的"),
            "不属于任何项目时该用会话图标"
        );

        // 属于项目 → 用项目的那张(F238「属于项目就用项目的」)。
        two[1].project_icon = Some(&proj_icon);
        assert_eq!(
            owner_tag(&two, Some(PaneId(2)))
                .expect("归属认得出")
                .icon
                .map(|i| i.value.as_str()),
            Some("项目的"),
            "属于项目却画会话图标 —— 与标题条画的不是同一张"
        );

        // 还没连上(`host == None`)→ 名字留空,由 `owner_header_text` 退回序号。
        assert_eq!(
            owner_tag(
                &[title_of(1, 1, None), title_of(2, 2, None)],
                Some(PaneId(2))
            )
            .expect("归属认得出")
            .name,
            None,
            "还没连上却编出了一个名字"
        );
    }

    /// 代码复核挖出的真 bug:`ScrollArea` 的持久化 id 若只拼 `id`
    /// (`"远端"`/`"本地"`),跟哪个标签无关——`egui::Context` 整窗口只建
    /// 一次、跨标签复用,两个 SFTP 标签的同一栏会撞出同一个 `Id`,标签 A
    /// 滚过的偏移量被标签 B 直接继承(症状:开两个 SFTP 节点标签,在 A 的
    /// 远端栏滚动过,切到 B、明明是完全不同的目录,滚动条却停在 A 滚到的
    /// 位置)。掺进 `generation`(S1 路由键,单调递增、标签一多就必然不同)
    /// 是唯一的修法——同一个 `id`、不同 `generation` 必须算出不同的 salt。
    ///
    /// 破坏性验证:把 `scroll_id_salt` 里的 `generation` 从格式串里删掉
    /// (退回 `format!("files-{id}")`)——这条断言必须变红。
    #[test]
    fn scroll_id_salt_differs_by_generation() {
        assert_ne!(
            scroll_id_salt("远端", 1),
            scroll_id_salt("远端", 2),
            "同一栏(远端)、不同标签(generation 1 vs 2)算出了相同的 \
             ScrollArea 持久化 id —— 两个标签会共享同一份滚动偏移"
        );
        // 顺带钉一下反面:同一个标签内部,远端栏和本地栏本来就不该撞 id
        // (这条不是本次 bug 的成因,但既然抽出了纯函数,顺手一并钉死更省心)。
        assert_ne!(
            scroll_id_salt("远端", 1),
            scroll_id_salt("本地", 1),
            "同一标签内远端栏和本地栏的 ScrollArea id 撞了"
        );
    }

    /// F136:内容比视口宽时,横着滚 —— 而且**列头要跟着一起滚**。
    /// 列头不跟的话,滚过去之后标题和数据完全对不上,比不能滚更糟。
    ///
    /// 判据是「位移量相同」而不是「x 相等」:列头标题左对齐、行内数值
    /// 右对齐,静态 x 本来就不相等。
    ///
    /// 自证会变红(两条各自):
    /// 1. 把 `header_at()` 里的 `- offset_x` 去掉(列头不跟随);
    /// 2. 把 `ScrollArea::both()` 改回 `vertical()`(根本滚不动,前置断言先红)。
    #[test]
    fn horizontal_scroll_moves_the_header_and_the_rows_by_the_same_amount() {
        let t = crate::theme::MULLION_DARK;
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![entry(b"a.txt", EntryKind::File)];
        state.load = Load::Ready;
        // 视口给得比内容总宽窄一大截,逼出横向滚动。
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 400.0));
        let mut cols = ColWidths::default();
        let ctx = egui::Context::default();
        let render = |input: egui::RawInput, state: &mut PaneState, cols: &mut ColWidths| {
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        state,
                        false,
                        BookmarkView::none(),
                        0,
                        cols,
                        None,
                        None,
                        None,
                    );
                });
            })
        };
        let base = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let _ = render(base.clone(), &mut state, &mut cols);
        let before = render(base.clone(), &mut state, &mut cols);
        let head_before = find_text_pos(&before.shapes, "大小")
            .expect("该画出列头「大小」")
            .x;
        let value_before = find_text_pos(&before.shapes, "1.0 KB")
            .expect("该画出大小数值")
            .x;

        // 灌一股**水平**滚轮(Shift 不需要:MouseWheel 的 delta.x 就是横向)。
        let scroll = egui::RawInput {
            screen_rect: Some(screen),
            events: vec![
                egui::Event::PointerMoved(egui::pos2(150.0, 200.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(-120.0, 0.0),
                    modifiers: egui::Modifiers::default(),
                },
            ],
            ..Default::default()
        };
        let _ = render(scroll, &mut state, &mut cols);
        // 平滑滚动有插值,多跑两帧让偏移稳定。
        let _ = render(base.clone(), &mut state, &mut cols);
        let after = render(base, &mut state, &mut cols);
        let head_after = find_text_pos(&after.shapes, "大小")
            .expect("滚动后该仍画出列头「大小」")
            .x;
        let value_after = find_text_pos(&after.shapes, "1.0 KB")
            .expect("滚动后该仍画出大小数值")
            .x;

        let d_value = value_after - value_before;
        assert!(
            d_value < -1.0,
            "灌了水平滚轮,行内数值却没左移(位移 {d_value})—— 横向滚动没生效,测试前提不成立"
        );
        let d_head = head_after - head_before;
        assert!(
            (d_head - d_value).abs() < 1.0,
            "列头位移 {d_head} 与行体位移 {d_value} 对不上 —— 列头没跟着横向滚动走"
        );
    }

    /// F100/F136:横滚之后,某一列整个移出可视区,它就**不该**再出现在标注
    /// 模式的候选表里——登记一个屏幕上已经看不见、点不到的矩形,F100 会给
    /// 用户报出一个假目标。判据放宽成「但凡登记了,矩形必须落在 `header_band`
    /// 内」而不是死抠「名称」这一列会不会消失:后者跟视口宽/列宽的具体数字
    /// 绑得太死,改一下默认列宽这条就会莫名其妙红。
    ///
    /// 直接把 `ScrollArea` 的持久化偏移量写死到一个「名称列整个滚出去了」的
    /// 值,不真的去灌一串滚轮——F136 那条已经证过滚轮驱动的动画要跨很多
    /// 真实帧才收敛,这里只关心「偏移量很大时标注还对不对」,没必要跟着
    /// 陪绑那份收敛时机。
    ///
    /// 自证会变红:把 `header_at()` 里 `annotate::mark(..., rect.intersect(band))`
    /// 改回 `annotate::mark(..., rect)`(不求交,直接登记未裁剪矩形)。
    #[test]
    fn a_column_scrolled_out_of_view_is_not_registered_with_an_off_screen_rect() {
        let t = crate::theme::MULLION_DARK;
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![entry(b"a.txt", EntryKind::File)];
        state.load = Load::Ready;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 400.0));
        let mut cols = ColWidths::default();
        let ctx = egui::Context::default();
        let base = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };

        // 先跑一帧拿到 `show()` 内部用来拼 `ScrollArea` 持久化 id 的那个
        // 父 `Ui` id——跟生产代码里 `header_offset_x` 用的是同一份计算
        // (`ui.make_persistent_id(egui::Id::new(scroll_id_salt(...)))`)。
        let mut parent_id = None;
        let _ = ctx.run(base.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                parent_id = Some(ui.id());
                show(
                    ui,
                    &t,
                    "远端",
                    1,
                    PanelColumn::Remote,
                    &mut state,
                    false,
                    BookmarkView::none(),
                    0,
                    &mut cols,
                    None,
                    None,
                    None,
                );
            });
        });
        let scroll_id = parent_id
            .expect("该拿到 Ui id")
            .with(egui::Id::new(scroll_id_salt("远端", 1)));

        // 直接把持久化偏移写死成「名称列(宽 220)整个滚出去」的量,不用等
        // 滚轮动画收敛。
        let mut seeded = egui::scroll_area::State::default();
        seeded.offset.x = ColWidths::default().name + 30.0;
        seeded.store(&ctx, scroll_id);

        annotate::toggle(&ctx);
        // egui 的 `Panel`/`Area` 首帧有 fade-in,多跑一帧让矩形稳定
        // (同文件其它标注测试的既有做法)。
        let _ = ctx.run(base.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show(
                    ui,
                    &t,
                    "远端",
                    1,
                    PanelColumn::Remote,
                    &mut state,
                    false,
                    BookmarkView::none(),
                    0,
                    &mut cols,
                    None,
                    None,
                    None,
                );
            });
        });
        let _ = ctx.run(base, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show(
                    ui,
                    &t,
                    "远端",
                    1,
                    PanelColumn::Remote,
                    &mut state,
                    false,
                    BookmarkView::none(),
                    0,
                    &mut cols,
                    None,
                    None,
                    None,
                );
            });
        });

        let band = annotate::spot_rect(&ctx, "文件面板/远端/列头").expect("列头横带该登记");
        let paths = annotate::spot_paths(&ctx);
        let col_paths: Vec<&String> = paths
            .iter()
            .filter(|p| p.starts_with("文件面板/远端/列头/"))
            .collect();
        assert!(
            !col_paths.is_empty(),
            "至少该有几列还留在可视区内,候选表却是空的:{paths:?}"
        );
        for p in col_paths {
            let r = annotate::spot_rect(&ctx, p).unwrap_or_else(|| panic!("{p} 该找得到矩形"));
            assert!(
                band.contains_rect(r),
                "{p} 登记的矩形 {r:?} 超出了列头横带 {band:?} —— 横向滚动后 \
                 F100 报出了一个屏幕上已经看不见的候选"
            );
        }
    }

    /// F6/Tab 换焦点(设计 D23):`PanelColumn::flipped` 必须真的换到另一栏,
    /// 不是恒返回同一个值。
    #[test]
    fn panel_column_flipped_swaps_remote_and_local() {
        assert_eq!(PanelColumn::Remote.flipped(), PanelColumn::Local);
        assert_eq!(PanelColumn::Local.flipped(), PanelColumn::Remote);
    }

    /// `PanelFrame::active_state`/`active_state_mut` 必须按 `active_column`
    /// 取到**对应那一栏**的状态,不能不管焦点在哪恒返回某一栏——`handle_panel_key`
    /// 的 Enter/Backspace/F5/↑/↓ 全靠这两个访问器分流到正确的一栏,选错了会让
    /// 用户在远端栏按 Enter 却进了本地目录(反之亦然)。
    #[test]
    fn active_state_follows_active_column_not_a_fixed_side() {
        let mut frame = PanelFrame {
            remote: PaneState::new(RemotePath::from_bytes(b"/remote".to_vec())),
            local: PaneState::new(RemotePath::from_bytes(b"/local".to_vec())),
            bookmarks: Vec::new(),
            local_bookmarks: Vec::new(),
            session_bound: false,
            active_column: PanelColumn::Remote,
            clip: None,
            find: None,
            find_seq: 0,
        };
        assert_eq!(frame.active_state().0, PanelColumn::Remote);
        assert_eq!(
            frame.active_state().1.cwd,
            RemotePath::from_bytes(b"/remote".to_vec())
        );
        assert_eq!(
            frame.active_state_mut().cwd,
            RemotePath::from_bytes(b"/remote".to_vec())
        );

        frame.active_column = PanelColumn::Local;
        assert_eq!(frame.active_state().0, PanelColumn::Local);
        assert_eq!(
            frame.active_state().1.cwd,
            RemotePath::from_bytes(b"/local".to_vec())
        );
        assert_eq!(
            frame.active_state_mut().cwd,
            RemotePath::from_bytes(b"/local".to_vec())
        );
    }

    /// 跑一帧远端栏,把书签视图喂进去,拿回动作和这一帧的形状树。
    ///
    /// 书签相关的守护全要「先跑一帧稳定布局,再拿坐标点下去」(egui Panel
    /// 首帧是 sizing pass),所以统一在这里收口。
    fn run_remote(
        ctx: &egui::Context,
        state: &mut PaneState,
        cols: &mut ColWidths,
        bookmarks: &[mullion_store::Bookmark],
        can_edit: bool,
        input: egui::RawInput,
    ) -> (Option<FileAction>, Vec<egui::epaint::ClippedShape>) {
        let t = crate::theme::MULLION_DARK;
        let mut action = None;
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                action = show(
                    ui,
                    &t,
                    "远端",
                    1,
                    PanelColumn::Remote,
                    state,
                    false,
                    BookmarkView {
                        list: bookmarks,
                        can_edit,
                        home: None,
                    },
                    0,
                    cols,
                    None,
                    None,
                    None,
                );
            });
        });
        (action, out.shapes)
    }

    /// 跑一帧远端栏,带 `home` 真值。与 `run_remote` 的唯一差别就是这个 ——
    /// F301 的 ★ 判定/收藏/点击解析都要靠它,`run_remote` 恒传 `None` 测不出来。
    fn run_remote_home(
        ctx: &egui::Context,
        state: &mut PaneState,
        cols: &mut ColWidths,
        bookmarks: &[mullion_store::Bookmark],
        home: Option<&[u8]>,
        input: egui::RawInput,
    ) -> (Option<FileAction>, Vec<egui::epaint::ClippedShape>) {
        let t = crate::theme::MULLION_DARK;
        let mut action = None;
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                action = show(
                    ui,
                    &t,
                    "远端",
                    1,
                    PanelColumn::Remote,
                    state,
                    false,
                    BookmarkView {
                        list: bookmarks,
                        can_edit: true,
                        home,
                    },
                    0,
                    cols,
                    None,
                    None,
                    None,
                );
            });
        });
        (action, out.shapes)
    }

    /// 跑一帧**本地**栏。与 `run_remote` 对称,只差栏别和标题。
    fn run_local(
        ctx: &egui::Context,
        state: &mut PaneState,
        cols: &mut ColWidths,
        bookmarks: &[mullion_store::Bookmark],
        can_edit: bool,
        input: egui::RawInput,
    ) -> (Option<FileAction>, Vec<egui::epaint::ClippedShape>) {
        let t = crate::theme::MULLION_DARK;
        let mut action = None;
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                action = show(
                    ui,
                    &t,
                    "本地",
                    1,
                    PanelColumn::Local,
                    state,
                    false,
                    BookmarkView {
                        list: bookmarks,
                        can_edit,
                        home: None,
                    },
                    0,
                    cols,
                    None,
                    None,
                    None,
                );
            });
        });
        (action, out.shapes)
    }

    /// 书签下拉按钮的位置。F143 之后它是自绘三角、没有任何文字,
    /// `find_text_pos` 找不到它了 —— 只能靠 annotate 记下的矩形。
    ///
    /// 调用前 `ctx` 必须已 `annotate::toggle`(否则 `mark` 直接 return),
    /// 且至少跑过一帧。
    fn bookmark_arrow(ctx: &egui::Context) -> egui::Pos2 {
        annotate::spot_rect(ctx, "文件面板/远端/路径/书签")
            .expect("有书签时该画下拉按钮")
            .center()
    }

    /// 打开书签下拉,在随后几帧里找 `needle` 这段文字,返回它的位置。
    ///
    /// 三条书签测试共用。菜单要到**下一帧**才画得出来,而具体是第几帧
    /// 取决于 egui 的 Area 布局,所以这里最多试三帧。
    ///
    /// 会自己开标注模式 —— 下拉按钮 F143 之后是自绘三角、没有文字,
    /// 只能靠 annotate 记下的矩形定位,而 `mark` 只在模式开着时才登记。
    fn open_bookmark_menu_and_find(
        ctx: &egui::Context,
        state: &mut PaneState,
        cols: &mut ColWidths,
        marks: &[mullion_store::Bookmark],
        needle: &str,
    ) -> Option<egui::Pos2> {
        if !annotate::is_on(ctx) {
            annotate::toggle(ctx);
        }
        run_remote(ctx, state, cols, marks, true, egui::RawInput::default());
        let arrow = bookmark_arrow(ctx);
        run_remote(ctx, state, cols, marks, true, click_at(arrow));
        for _ in 0..3 {
            let (_, shapes) = run_remote(ctx, state, cols, marks, true, egui::RawInput::default());
            if let Some(p) = find_text_pos(&shapes, needle) {
                return Some(p);
            }
        }
        None
    }

    /// 侧栏形态跑一帧远端栏:2560×1365 屏,远端栏装在 `SidePanel` 里 ——
    /// 与用户实报的现场同一个宿主。`CentralPanel` 上首帧预算是整块屏宽,
    /// 棘轮复现不出来。
    fn run_remote_sidebar(
        ctx: &egui::Context,
        state: &mut PaneState,
        cols: &mut ColWidths,
        bookmarks: &[mullion_store::Bookmark],
        mut input: egui::RawInput,
    ) -> Vec<egui::epaint::ClippedShape> {
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(2560.0, 1365.0),
        ));
        let t = crate::theme::MULLION_DARK;
        ctx.run(input, |ctx| {
            egui::SidePanel::right("f300_side")
                .exact_width(420.0)
                .show(ctx, |ui| {
                    show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        state,
                        false,
                        BookmarkView {
                            list: bookmarks,
                            can_edit: true,
                            home: None,
                        },
                        0,
                        cols,
                        None,
                        None,
                        None,
                    );
                });
        })
        .shapes
    }

    fn galley_of(
        shapes: &[egui::epaint::ClippedShape],
        needle: &str,
    ) -> Option<std::sync::Arc<egui::Galley>> {
        fn walk(s: &egui::Shape, needle: &str) -> Option<std::sync::Arc<egui::Galley>> {
            match s {
                egui::Shape::Vec(v) => v.iter().find_map(|s| walk(s, needle)),
                egui::Shape::Text(ts) if ts.galley.text().contains(needle) => {
                    Some(ts.galley.clone())
                }
                _ => None,
            }
        }
        shapes.iter().find_map(|cs| walk(&cs.shape, needle))
    }

    fn bm(path: &str) -> mullion_store::Bookmark {
        mullion_store::Bookmark {
            name: String::new(),
            path: path.into(),
        }
    }

    /// F300:书签下拉的每一项**一行**画完。
    ///
    /// 根因是 egui `Area` 的尺寸棘轮(F259/F263 同形):菜单记住上一帧内容宽,
    /// 上一帧只有一条 `/` 时,下一帧换成长路径,按钮被压成 11 点宽、19 行的
    /// 竖条(v0.1.118 无头复现)。所以判据**必须**是「先短后长」:单画一条长的,
    /// 首帧预算够宽,永远是绿的。
    ///
    /// 自证会变红:删掉菜单闭包里的 `ui.set_max_width(..)`。
    #[test]
    fn a_long_bookmark_after_a_short_one_still_fits_on_one_line() {
        let ctx = egui::Context::default();
        annotate::toggle(&ctx);
        let mut state = ready_at(b"/");
        let mut cols = ColWidths::default();
        let short = vec![bm("/")];
        let long_path = "/home/brain/.claude/projects/-data-Mullion";
        let long = vec![bm(long_path)];
        run_remote_sidebar(
            &ctx,
            &mut state,
            &mut cols,
            &short,
            egui::RawInput::default(),
        );
        let arrow = annotate::spot_rect(&ctx, "文件面板/远端/路径/书签")
            .expect("有书签时该画下拉按钮")
            .center();
        run_remote_sidebar(&ctx, &mut state, &mut cols, &short, click_at(arrow));
        // 菜单开着、画了一帧短的,棘轮记下了窄宽度。
        run_remote_sidebar(
            &ctx,
            &mut state,
            &mut cols,
            &short,
            egui::RawInput::default(),
        );
        let mut g = None;
        for _ in 0..3 {
            let shapes = run_remote_sidebar(
                &ctx,
                &mut state,
                &mut cols,
                &long,
                egui::RawInput::default(),
            );
            if let Some(found) = galley_of(&shapes, long_path) {
                g = Some(found);
            }
        }
        let g = g.expect("长书签没画出来(菜单关了?)");
        assert_eq!(g.rows.len(), 1, "长路径被折成 {} 行", g.rows.len());
    }

    /// F303:菜单宽度跟着**最长那一条**走,不铺满 60% 屏宽上限。
    ///
    /// 根因:egui 菜单是 `top_down_justified` 布局,按钮撑满 `set_max_width`
    /// 给的预算 —— 预算直接取上限,两条短书签也拉出 1100+ 像素的空白条
    /// (v0.1.119 实报截图)。判据必须是「先开过一次长的、再换短的」:Area
    /// 记着上一次的尺寸,从没宽过的菜单首帧 sizing pass 就收窄了,恒绿。
    ///
    /// 自证会变红:把 `set_max_width` 的参数改回 `cap`。
    #[test]
    fn a_menu_of_short_bookmarks_is_only_as_wide_as_the_longest_one() {
        let ctx = egui::Context::default();
        annotate::toggle(&ctx);
        let mut state = ready_at(b"/");
        let mut cols = ColWidths::default();
        let longest = "/home/brain/.claude";
        let list = vec![bm("/tmp"), bm(longest)];
        let wide = vec![bm(&format!("/wide/{}", "abcdefghij".repeat(20)))];
        run_remote_sidebar(
            &ctx,
            &mut state,
            &mut cols,
            &wide,
            egui::RawInput::default(),
        );
        let arrow = annotate::spot_rect(&ctx, "文件面板/远端/路径/书签")
            .unwrap()
            .center();
        // 先开着一条很长的画几帧 —— Area 记住宽尺寸。
        run_remote_sidebar(&ctx, &mut state, &mut cols, &wide, click_at(arrow));
        for _ in 0..2 {
            run_remote_sidebar(
                &ctx,
                &mut state,
                &mut cols,
                &wide,
                egui::RawInput::default(),
            );
        }
        let mut g = None;
        for _ in 0..3 {
            let shapes = run_remote_sidebar(
                &ctx,
                &mut state,
                &mut cols,
                &list,
                egui::RawInput::default(),
            );
            if let Some(found) = galley_of(&shapes, longest) {
                g = Some(found);
            }
        }
        let text_w = g.expect("菜单没画出来").rect.width();
        // 测试里没跑覆盖层那一趟,`spots` 不逐帧清 —— 关开一次清掉旧帧,
        // 再画一帧,读到的才是当帧的菜单矩形。
        annotate::toggle(&ctx);
        annotate::toggle(&ctx);
        run_remote_sidebar(
            &ctx,
            &mut state,
            &mut cols,
            &list,
            egui::RawInput::default(),
        );
        let menu = annotate::spot_rect(&ctx, "文件面板/远端/路径/书签/菜单")
            .expect("菜单内容区该登记为候选");
        // 余量 = 按钮左右内边距 + 取整,远小于上限 2560×0.6 = 1536。
        assert!(
            menu.width() <= text_w + 40.0,
            "菜单宽 {} 远超最长一条的文字宽 {text_w}",
            menu.width()
        );
        assert!(
            menu.width() >= text_w,
            "菜单比最长一条还窄:{}",
            menu.width()
        );
    }

    /// F300:比 60% 屏宽还长的路径**中段省略**且仍是一行,而不是被硬裁或折行。
    ///
    /// 自证会变红:把 `fit_middle` 的调用换成原样 `b.path.as_str()`
    /// (galley 里出现完整路径、宽度超过上限)。
    #[test]
    fn a_path_longer_than_the_cap_is_middle_elided_on_one_line() {
        let ctx = egui::Context::default();
        annotate::toggle(&ctx);
        let mut state = ready_at(b"/");
        let mut cols = ColWidths::default();
        let seg = "abcdefghij".repeat(40); // 400 字符,远超 2560×0.6
        let huge = format!("/head/{seg}/tail.txt");
        let list = vec![bm(&huge)];
        run_remote_sidebar(
            &ctx,
            &mut state,
            &mut cols,
            &list,
            egui::RawInput::default(),
        );
        let arrow = annotate::spot_rect(&ctx, "文件面板/远端/路径/书签")
            .unwrap()
            .center();
        run_remote_sidebar(&ctx, &mut state, &mut cols, &list, click_at(arrow));
        let mut g = None;
        for _ in 0..3 {
            let shapes = run_remote_sidebar(
                &ctx,
                &mut state,
                &mut cols,
                &list,
                egui::RawInput::default(),
            );
            if let Some(found) = galley_of(&shapes, "/head/") {
                g = Some(found);
            }
        }
        let g = g.expect("超长书签没画出来");
        assert_eq!(g.rows.len(), 1, "超长路径折行了");
        assert!(g.text().contains('…'), "超长路径没省略:{}", g.text());
        assert!(
            g.text().ends_with("tail.txt"),
            "省略把尾部吃掉了:{}",
            g.text()
        );
        assert!(
            g.size().x <= 2560.0 * 0.6,
            "宽度 {} 超过 60% 屏宽",
            g.size().x
        );
    }

    /// F300:`fit_middle` 放得下就原样,放不下就中段省略且不超预算。
    ///
    /// 自证会变红:让 `fit_middle` 恒返回原串。
    #[test]
    fn fit_middle_keeps_short_text_and_elides_long_text_within_budget() {
        let w = |s: &str| s.chars().count() as f32 * 7.0; // 等宽假度量
        assert_eq!(fit_middle("/srv/api", 100.0, w), "/srv/api");
        let long = "/home/brain/projects/very/deep/tree/file.rs";
        let out = fit_middle(long, 140.0, w);
        assert!(out.contains('…'), "{out}");
        assert!(w(&out) <= 140.0, "{out} 超预算");
        assert!(out.starts_with("/home"), "{out}");
        assert!(out.ends_with("file.rs"), "{out}");
    }

    /// 一次完整的左键点击(按下 + 抬起)。`PointerMoved` 不能省:egui 的
    /// 交互靠指针位置,只发按钮事件时 hover 判定拿不到坐标。
    fn click_at(pos: egui::Pos2) -> egui::RawInput {
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::PointerMoved(pos));
        for pressed in [true, false] {
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
        input
    }

    fn ready_at(path: &[u8]) -> PaneState {
        let mut state = PaneState::new(RemotePath::from_bytes(path.to_vec()));
        state.load = Load::Ready;
        state
    }

    /// F301:书签路径 `~` 在主目录下亮实心 ★ —— 判定先解析再比。
    ///
    /// 自证会变红:把 ★ 判定改回 `b.path == path` 字面比较。
    #[test]
    fn a_tilde_bookmark_lights_the_star_when_we_are_at_home() {
        let ctx = egui::Context::default();
        let mut state = ready_at(b"/home/brain");
        let marks = vec![bm("~")];
        let (_, shapes) = run_remote_home(
            &ctx,
            &mut state,
            &mut ColWidths::default(),
            &marks,
            Some(b"/home/brain"),
            egui::RawInput::default(),
        );
        assert!(
            find_text_pos(&shapes, "★").is_some(),
            "在主目录下 `~` 书签没点亮 ★"
        );
        // 反例:不在主目录时不亮 —— 否则「恒亮」也是绿的。
        let mut elsewhere = ready_at(b"/var/log");
        let (_, shapes) = run_remote_home(
            &ctx,
            &mut elsewhere,
            &mut ColWidths::default(),
            &marks,
            Some(b"/home/brain"),
            egui::RawInput::default(),
        );
        assert!(find_text_pos(&shapes, "☆").is_some(), "不在主目录也亮了 ★");
    }

    /// 主目录折叠:只按分量边界匹配,主目录外原样。
    #[test]
    fn tilde_form_collapses_only_at_component_boundaries() {
        let h = Some("/home/a");
        assert_eq!(tilde_form("/home/a", h), "~");
        assert_eq!(tilde_form("/home/a/", h), "~/");
        assert_eq!(tilde_form("/home/a/.claude", h), "~/.claude");
        assert_eq!(tilde_form("/home/ab", h), "/home/ab");
        assert_eq!(tilde_form("/etc", h), "/etc");
        assert_eq!(tilde_form("/home/a", None), "/home/a");
        assert_eq!(tilde_form("/x", Some("/")), "/x");
    }

    /// F301:在主目录点 ☆ 存成 `~`,主目录内子目录存 `~/子路径`,主目录外存绝对路径。
    ///
    /// 自证会变红:把 `saved` 换回 `path.clone()`。
    #[test]
    fn starring_home_saves_a_tilde_and_a_subdirectory_saves_a_tilde_path() {
        for (cwd, want) in [
            (&b"/home/brain"[..], "~"),
            (&b"/home/brain/src"[..], "~/src"),
            (&b"/etc"[..], "/etc"),
        ] {
            let ctx = egui::Context::default();
            let mut state = ready_at(cwd);
            let (_, shapes) = run_remote_home(
                &ctx,
                &mut state,
                &mut ColWidths::default(),
                &[],
                Some(b"/home/brain"),
                egui::RawInput::default(),
            );
            let star = find_text_pos(&shapes, "☆").expect("该画 ☆");
            let (a, _) = run_remote_home(
                &ctx,
                &mut state,
                &mut ColWidths::default(),
                &[],
                Some(b"/home/brain"),
                click_at(star),
            );
            match a {
                Some(FileAction::BookmarkAdd { path, .. }) => assert_eq!(path, want),
                other => panic!("点 ☆ 没发 BookmarkAdd:{other:?}"),
            }
        }
    }

    /// F301:取消收藏时传**那条书签的原始路径** `~`,不是解析后的绝对路径 ——
    /// 否则 store 里按路径找不到,★ 永远取消不掉。
    ///
    /// 自证会变红:`BookmarkRemove { path: path.clone() }`(传 cwd)。
    #[test]
    fn unstarring_a_tilde_bookmark_removes_it_by_its_raw_path() {
        let ctx = egui::Context::default();
        let mut state = ready_at(b"/home/brain");
        let marks = vec![bm("~")];
        let mut cols = ColWidths::default();
        let (_, shapes) = run_remote_home(
            &ctx,
            &mut state,
            &mut cols,
            &marks,
            Some(b"/home/brain"),
            egui::RawInput::default(),
        );
        let star = find_text_pos(&shapes, "★").expect("该画 ★");
        let (a, _) = run_remote_home(
            &ctx,
            &mut state,
            &mut cols,
            &marks,
            Some(b"/home/brain"),
            click_at(star),
        );
        assert_eq!(a, Some(FileAction::BookmarkRemove { path: "~".into() }));
    }

    /// F301:点下拉里的 `~` 书签发 `GotoInput("~")`,交给 App 侧按这一栏
    /// 的主目录解析(两栏各一条既有通路);发 `Goto("~")` 的话会去列一个
    /// 名叫 `~` 的相对目录。
    ///
    /// 自证会变红:把书签点击改回无条件 `FileAction::Goto(..)`。
    #[test]
    fn clicking_a_tilde_bookmark_goes_through_the_input_resolver() {
        let ctx = egui::Context::default();
        let mut state = ready_at(b"/var");
        let mut cols = ColWidths::default();
        let marks = vec![bm("~/src")];
        let pos = open_bookmark_menu_and_find(&ctx, &mut state, &mut cols, &marks, "~/src")
            .expect("下拉里该有 ~/src");
        let (a, _) = run_remote(&ctx, &mut state, &mut cols, &marks, true, click_at(pos));
        assert_eq!(a, Some(FileAction::GotoInput("~/src".into())));
    }

    /// F301:上面四条全走远端栏 —— 本地栏的 `~` 走另一条通路
    /// (`bookmark_target`/`column_home` 的 `PanelColumn::Local` 分支问
    /// `local::home_dir_cached()`,不经 `BookmarkView::home`,`run_local`
    /// 恒传 `home: None` 也不影响它),需要单独覆盖。
    ///
    /// 用进程里**真实**的本地 home,取不到就跳过并注明(无头容器里
    /// `dirs`/`BaseDirs::new()` 有可能拿不到 `$HOME`)。
    ///
    /// 自证会变红:把 `bookmark_target`/`column_home` 里 `PanelColumn::Local`
    /// 分支的 `crate::files::local::home_dir_cached()` 换成 `None`。
    #[test]
    fn a_tilde_bookmark_on_the_local_column_lights_the_star_and_saves_as_tilde() {
        let Some(home) = crate::files::local::home_dir_cached() else {
            eprintln!(
                "跳过 a_tilde_bookmark_on_the_local_column_lights_the_star_and_saves_as_tilde:\
                 当前环境取不到本地 home"
            );
            return;
        };
        let home_bytes = home.as_bytes().to_vec();
        let ctx = egui::Context::default();
        let mut state = ready_at(&home_bytes);
        let mut cols = ColWidths::default();
        let marks = vec![bm("~")];

        let (_, shapes) = run_local(
            &ctx,
            &mut state,
            &mut cols,
            &marks,
            true,
            egui::RawInput::default(),
        );
        assert!(
            find_text_pos(&shapes, "★").is_some(),
            "本地 home 目录下 `~` 书签没点亮 ★"
        );

        let (_, shapes) = run_local(
            &ctx,
            &mut state,
            &mut cols,
            &[],
            true,
            egui::RawInput::default(),
        );
        let hollow = find_text_pos(&shapes, "☆").expect("没收藏时该画空心星");
        let (a, _) = run_local(&ctx, &mut state, &mut cols, &[], true, click_at(hollow));
        match a {
            Some(FileAction::BookmarkAdd { path, .. }) => assert_eq!(path, "~"),
            other => panic!("本地栏在 home 目录点 ☆ 没存成 `~`:{other:?}"),
        }
    }

    /// F139:当前目录没被收藏时路径条给的是空心 ☆,点它发出 `BookmarkAdd`,
    /// 默认名取路径末段(不是整条路径 —— 下拉里一长串没法认)。
    #[test]
    fn clicking_the_hollow_star_bookmarks_the_current_directory() {
        let ctx = egui::Context::default();
        let mut state = ready_at(b"/var/log");
        let mut cols = ColWidths::default();
        let (_, shapes) = run_remote(
            &ctx,
            &mut state,
            &mut cols,
            &[],
            true,
            egui::RawInput::default(),
        );
        let pos = find_text_pos(&shapes, "☆").expect("没收藏时该画空心星");
        let (action, _) = run_remote(&ctx, &mut state, &mut cols, &[], true, click_at(pos));
        assert_eq!(
            action,
            Some(FileAction::BookmarkAdd {
                name: "log".into(),
                path: "/var/log".into(),
            }),
            "点空心星该收藏当前目录,默认名取末段"
        );
    }

    /// F154:本地栏的 ☆ 不再是死按钮 —— 点它发 `BookmarkAdd`,路径取本地 cwd。
    ///
    /// 自证会变红:把 `sidebar`/`content` 里本地栏那两个调用点改回
    /// `BookmarkView::none()`(那时 `can_edit=false`,按钮点不动)。
    #[test]
    fn clicking_the_local_hollow_star_bookmarks_the_current_local_directory() {
        let ctx = egui::Context::default();
        let mut state = ready_at(b"/home/me/proj");
        let mut cols = ColWidths::default();
        let (_, shapes) = run_local(
            &ctx,
            &mut state,
            &mut cols,
            &[],
            true,
            egui::RawInput::default(),
        );
        let pos = find_text_pos(&shapes, "☆").expect("没收藏时该画空心星");
        let (action, _) = run_local(&ctx, &mut state, &mut cols, &[], true, click_at(pos));
        match action {
            Some(FileAction::BookmarkAdd { path, .. }) => {
                assert_eq!(path, "/home/me/proj", "收藏的不是本地栏当前目录");
            }
            other => panic!("本地栏点 ☆ 没有发出 BookmarkAdd:{other:?}"),
        }
    }

    /// F154 接线守护:本地栏读的是**本地**那份列表。传成远端那份的话,
    /// 收藏了本地目录也不会变实心 —— 而 store 里其实存着(静默不一致)。
    ///
    /// 自证会变红:把 `content` 里本地栏的 `list: &frame.local_bookmarks`
    /// 改成 `list: &frame.bookmarks`。
    #[test]
    fn the_local_column_reads_the_local_bookmark_list_not_the_remote_one() {
        let t = crate::theme::MULLION_DARK;
        let mut frame = PanelFrame {
            remote: PaneState::new(RemotePath::from_bytes(b"/srv".to_vec())),
            local: PaneState::new(RemotePath::from_bytes(b"/home/me".to_vec())),
            bookmarks: Vec::new(),
            local_bookmarks: vec![mullion_store::Bookmark {
                name: "家".into(),
                path: "/home/me".into(),
            }],
            session_bound: true,
            active_column: PanelColumn::default(),
            clip: None,
            find: None,
            find_seq: 0,
        };
        frame.remote.load = Load::Ready;
        frame.local.load = Load::Ready;
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut shapes = Vec::new();
        // 两帧:`CentralPanel` 首帧是 sizing pass(同本文件其余跑帧测试)。
        for _ in 0..2 {
            shapes = ctx
                .run(egui::RawInput::default(), |ctx| {
                    content(
                        ctx, &t, 1, false, &mut frame, 0, &mut cols, &mut None, &mut false, None,
                        None,
                    );
                })
                .shapes;
        }
        let star = find_text_pos(&shapes, "★").expect("本地目录已收藏,本地栏该画实心星");
        let mid = ctx.screen_rect().center().x;
        assert!(
            star.x < mid,
            "实心星画在了右半边(远端栏)—— 本地栏读的不是本地那份列表"
        );
    }

    /// F187:**本地栏的 ☆ 不看 `session_bound`。** 本地收藏夹是全局的
    /// (存 `settings.toml`),没有 `SessionId` 也有地方存 —— 快速连接开的
    /// 标签、SFTP 独立标签都该能收藏本机目录。
    ///
    /// 远端栏相反:`/srv/app` 只能挂在那条会话记录下,没有记录就没地方存,
    /// ☆ 仍要置灰。**一条测试同时钉两栏** —— 分两条写的话,把
    /// `can_edit: true` 一路刷到远端栏也只红一条,而那是另一个方向的 bug。
    ///
    /// 自证会变红:把本地栏的 `can_edit: true` 改回 `frame.session_bound`。
    #[test]
    fn the_local_star_works_without_a_session_while_the_remote_one_stays_greyed() {
        let t = crate::theme::MULLION_DARK;
        let mut frame = PanelFrame {
            remote: PaneState::new(RemotePath::from_bytes(b"/srv".to_vec())),
            local: PaneState::new(RemotePath::from_bytes(b"/home/me".to_vec())),
            bookmarks: Vec::new(),
            local_bookmarks: Vec::new(),
            // 关键前提:这个标签**没绑会话记录**(快速连接)。
            session_bound: false,
            active_column: PanelColumn::default(),
            clip: None,
            find: None,
            find_seq: 0,
        };
        frame.remote.load = Load::Ready;
        frame.local.load = Load::Ready;
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut shapes = Vec::new();
        for _ in 0..2 {
            shapes = ctx
                .run(egui::RawInput::default(), |ctx| {
                    content(
                        ctx, &t, 1, false, &mut frame, 0, &mut cols, &mut None, &mut false, None,
                        None,
                    );
                })
                .shapes;
        }
        let star = find_text_pos(&shapes, "☆").expect("两栏都该画出空心星");
        let mid = ctx.screen_rect().center().x;
        assert!(
            star.x < mid,
            "找到的第一颗星不在左半边(本地栏)—— 断言会打偏"
        );

        // 点本地栏的 ☆:`can_edit` 为假的话 egui 会把按钮禁用,点了没动作。
        let mut out = (None, None);
        let _ = ctx.run(click_at(star), |ctx| {
            out = content(
                ctx, &t, 1, false, &mut frame, 0, &mut cols, &mut None, &mut false, None, None,
            );
        });
        let (_remote_out, local_out) = out;
        assert!(
            matches!(local_out, Some(FileAction::BookmarkAdd { .. })),
            "没绑会话时本地栏的 ☆ 点不动 —— 而本地收藏夹是全局的,有地方存;\
             实际收到:{local_out:?}"
        );
    }

    /// F139:已收藏时是实心 ★,再点 = 取消收藏(设计定的切换语义)。
    /// ★/☆ 靠「cwd 在不在列表里」现算,这条同时守住那个判定没写反。
    #[test]
    fn clicking_the_filled_star_removes_that_bookmark() {
        let ctx = egui::Context::default();
        let mut state = ready_at(b"/var/log");
        let mut cols = ColWidths::default();
        let marks = vec![mullion_store::Bookmark {
            name: "日志".into(),
            path: "/var/log".into(),
        }];
        let (_, shapes) = run_remote(
            &ctx,
            &mut state,
            &mut cols,
            &marks,
            true,
            egui::RawInput::default(),
        );
        let pos = find_text_pos(&shapes, "★").expect("已收藏的目录该画实心星");
        let (action, _) = run_remote(&ctx, &mut state, &mut cols, &marks, true, click_at(pos));
        assert_eq!(
            action,
            Some(FileAction::BookmarkRemove {
                path: "/var/log".into()
            }),
            "点实心星该取消收藏"
        );
    }

    /// F139:标签不是从已保存的会话开出来的(CLI 直连)时没地方存书签,
    /// ☆ 必须置灰 —— 能点但存不下去是最糟的一种:用户以为收藏成功了。
    #[test]
    fn the_star_is_disabled_when_the_tab_is_not_bound_to_a_session() {
        let ctx = egui::Context::default();
        let mut state = ready_at(b"/var/log");
        let mut cols = ColWidths::default();
        let (_, shapes) = run_remote(
            &ctx,
            &mut state,
            &mut cols,
            &[],
            false,
            egui::RawInput::default(),
        );
        let pos = find_text_pos(&shapes, "☆").expect("置灰也要画出来,不是藏起来");
        let (action, _) = run_remote(&ctx, &mut state, &mut cols, &[], false, click_at(pos));
        assert_eq!(action, None, "没有会话记录时点星不该发出任何书签动作");
    }

    /// F139:书签全走下拉(横排书签栏已删)。点开再点其中一条,
    /// 要发出指向它 `path` 的 `Goto`。
    #[test]
    fn picking_a_bookmark_from_the_dropdown_emits_goto() {
        let ctx = egui::Context::default();
        let mut state = ready_at(b"/");
        let mut cols = ColWidths::default();
        let marks = vec![mullion_store::Bookmark {
            name: "日志".into(),
            path: "/var/log".into(),
        }];
        // F145 之后菜单项的主文本是路径,不是名字 —— 按路径找。
        let item = open_bookmark_menu_and_find(&ctx, &mut state, &mut cols, &marks, "/var/log")
            .expect("下拉里该有这一条");
        let (action, _) = run_remote(&ctx, &mut state, &mut cols, &marks, true, click_at(item));
        assert_eq!(
            action,
            Some(FileAction::Goto(RemotePath::from_bytes(
                b"/var/log".to_vec()
            ))),
            "点下拉里的书签该发出指向它 path 的 Goto"
        );
    }

    /// 空名字是 store 明确允许的合法状态(`Bookmark::name` 文档),下拉里
    /// 不能画一条没有任何文字、根本点不中的项。
    ///
    /// F145 之后主文本恒是路径,这条自然成立 —— 留着是因为它守的是
    /// 「空名不产生空项」,那跟主文本取什么无关,换回名字优先时还得靠它。
    #[test]
    fn a_bookmark_with_an_empty_name_falls_back_to_showing_its_path() {
        let ctx = egui::Context::default();
        let mut state = ready_at(b"/");
        let mut cols = ColWidths::default();
        let marks = vec![mullion_store::Bookmark {
            name: String::new(),
            path: "/srv/app".into(),
        }];
        let found =
            open_bookmark_menu_and_find(&ctx, &mut state, &mut cols, &marks, "/srv/app").is_some();
        assert!(found, "空名字的书签要回退显示路径");
    }

    /// F146:本地栏不画「属主」列。`files/local.rs` 构造 `Entry` 时
    /// `uid`/`gid` **恒填 0**,本地栏的属主在数据源头上就不存在 ——
    /// `owner_text` 因此对本地栏恒返回破折号,画出来是一整列破折号,
    /// 白占 120pt 又什么都不说。
    ///
    /// 判据按**栏**静态,不按数据:「本栏所有条目 uid==0」这种动态判据会
    /// 让远端一个全 root 的目录(`/etc` 之类很常见)莫名其妙少一列,
    /// 切个目录又冒出来,列宽还跟着跳。
    ///
    /// 自证会变红:把 `col_lefts` 的 `column` 入参忽略掉,恒返回五列。
    #[test]
    fn the_local_column_has_no_owner_column_but_the_remote_one_does() {
        let local = col_lefts(&ColWidths::default(), PanelColumn::Local);
        let remote = col_lefts(&ColWidths::default(), PanelColumn::Remote);
        assert!(
            !local.iter().any(|(label, ..)| *label == "属主"),
            "本地栏画了属主列,实得:{:?}",
            local.iter().map(|(l, ..)| *l).collect::<Vec<_>>()
        );
        assert!(
            remote.iter().any(|(label, ..)| *label == "属主"),
            "远端栏丢了属主列"
        );
        assert_eq!(local.len(), 4);
        assert_eq!(remote.len(), 5);
    }

    /// 内容总宽必须跟着少一列 —— 不跟的话本地栏会多出 120pt 的空白可滚
    /// 区域,横向滚动条比内容长。
    ///
    /// 自证会变红:把 `content_w` 里的 `column` 入参忽略掉。
    #[test]
    fn the_local_content_width_drops_the_owner_column_too() {
        let c = ColWidths::default();
        assert_eq!(
            content_w(&c, PanelColumn::Remote) - content_w(&c, PanelColumn::Local),
            c.owner,
            "两栏总宽之差应当正好是属主列宽"
        );
    }

    /// F145:书签下拉里每一条显示的是**完整绝对路径**,不是文件夹名。
    /// 用户点开下拉是为了确认「这条书签到底指哪儿」—— 只给个 `nginx`
    /// 等于没回答这个问题(同名目录在不同机器、不同层级下遍地都是)。
    ///
    /// 自证会变红:把 `show()` 里那个 `let label = b.path.as_str();`
    /// 改回按 `b.name` 优先。
    #[test]
    fn the_bookmark_menu_shows_the_full_path_not_just_the_folder_name() {
        let ctx = egui::Context::default();
        let mut state = ready_at(b"/");
        let mut cols = ColWidths::default();
        let marks = vec![mullion_store::Bookmark {
            name: "日志".into(),
            path: "/var/log/nginx".into(),
        }];
        assert!(
            open_bookmark_menu_and_find(&ctx, &mut state, &mut cols, &marks, "/var/log/nginx")
                .is_some(),
            "书签菜单里没有完整路径"
        );
    }

    /// F226:「新建文件夹」改成就地编辑,所以**不带省略号** —— 省略号在这套
    /// 界面里专指「会弹个框」(「删除…」「属性(权限)…」还带着)。带着它
    /// 而实际不弹框,用户会以为点错了。
    ///
    /// 自证会变红:把标签改回带省略号的写法。
    #[test]
    fn new_dir_is_an_inline_edit_so_it_carries_no_ellipsis() {
        let remote = menu_items_for(PanelColumn::Remote, None, false, false);
        let e = remote
            .iter()
            .find(|e| e.item == MenuItem::NewDir)
            .expect("远端栏没有「新建文件夹」");
        assert_eq!(e.label, "新建文件夹");
        assert!(
            !e.label.contains('…'),
            "「新建文件夹」带了省略号 —— 那是弹框的记号"
        );
        assert_eq!(
            MenuItem::NewDir.into_action(),
            FileAction::BeginNewDir,
            "菜单项必须发就地新建,不能再发弹框那条路"
        );

        // D5:本地栏一概没有写操作。
        let local = menu_items_for(PanelColumn::Local, None, false, false);
        assert!(!local.iter().any(|e| e.item == MenuItem::NewDir));
    }

    /// F226:弹框那条路必须**真的删掉**,不能只是没人调。留着的话下一个人
    /// 照着旧代码又接一个入口回去,两套交互再次并存。
    ///
    /// 针要拼出来:整串直接写在这个文件里的话,`include_str!` 会扫到断言
    /// 自己,测试恒红。
    ///
    /// 自证会变红:把那个变体加回 `FileAsk` 枚举。
    #[test]
    fn the_new_dir_modal_is_gone_not_merely_unreachable() {
        let src = include_str!("files_dialog.rs");
        assert!(
            !src.contains("NewDir {"),
            "files_dialog.rs 里还留着新建文件夹的模态(F226 已改成就地编辑)"
        );
        let needle = concat!("FileAsk", "::NewDir");
        let panel = include_str!("files_panel.rs");
        assert!(
            !panel.contains(needle),
            "还有人在发弹框式的新建文件夹 —— 那个变体已经删了(F226)"
        );
    }

    /// D5:**本地栏没有写操作入口**。菜单项的存在与否是纯结构的事,
    /// 用 `menu_items_for` 这个纯函数验,不必真去点开右键菜单
    /// (egui 的 `context_menu` 要一次右键 + 一帧才展开,测起来又脆又慢)。
    #[test]
    fn the_local_column_never_offers_a_write_operation() {
        let remote = menu_items_for(PanelColumn::Remote, Some(a_file()), false, false);
        let local = menu_items_for(PanelColumn::Local, Some(a_file()), false, false);
        for ask in [FileAsk::Rename, FileAsk::Delete, FileAsk::Chmod] {
            assert!(
                remote.iter().any(|e| e.item == MenuItem::Ask(ask)),
                "远端栏该有 {ask:?}"
            );
            assert!(
                !local.iter().any(|e| e.item == MenuItem::Ask(ask)),
                "本地栏不该出现 {ask:?}(D5:本地文件管理外包给资源管理器)"
            );
        }
        // F226:新建文件夹已经不是 `Ask`(不弹框了),单独验一遍两栏。
        assert!(
            remote.iter().any(|e| e.item == MenuItem::NewDir),
            "远端栏该有「新建文件夹」"
        );
        assert!(
            !local.iter().any(|e| e.item == MenuItem::NewDir),
            "本地栏不该出现「新建文件夹」(D5)"
        );
        assert!(
            local.iter().any(|e| e.item == MenuItem::OpenInExplorer),
            "本地栏该有「在资源管理器中打开」"
        );
    }

    /// F219:「新建文件」只在远端栏出现(D5),且**不带省略号** ——
    /// 省略号在这套界面里的意思是「会弹框」(F200 定的),而它是就地编辑。
    #[test]
    fn the_new_file_item_is_remote_only_and_carries_no_ellipsis() {
        // 按 `MenuItem::NewFile` 这个枚举身份定位那一条 entry,而不是按
        // 标签字符串找 —— 这样「存在性」和「格式(不带省略号)」两件事
        // 才能各自独立变红,不会被字符串精确匹配捆在一起。
        let remote = menu_items_for(PanelColumn::Remote, None, false, false);
        let entry = remote
            .iter()
            .find(|e| e.item == MenuItem::NewFile)
            .expect("远端栏没有「新建文件」");
        assert!(
            !entry.label.ends_with('…'),
            "「新建文件」带了省略号 —— 那是弹框的记号"
        );
        let local = menu_items_for(PanelColumn::Local, None, false, false);
        assert!(
            !local.iter().any(|e| e.item == MenuItem::NewFile),
            "本地栏出现了写操作(D5:本地文件管理外包给资源管理器)"
        );
    }

    /// 没有光标行时,单目标操作(重命名 / 改权限 / 删除)必须不可用 ——
    /// 给一个「点了没反应」的菜单项比不给更让人困惑。
    #[test]
    fn single_target_operations_are_absent_without_a_cursor_row() {
        let items = menu_items_for(PanelColumn::Remote, None, false, false);
        for ask in [FileAsk::Rename, FileAsk::Chmod, FileAsk::Delete] {
            assert!(
                !items.iter().any(|e| e.item == MenuItem::Ask(ask)),
                "没有光标行时不该出现 {ask:?}"
            );
        }
        // 「新建文件夹」不需要选中任何东西 —— 空目录里也得能建。
        assert!(items.iter().any(|e| e.item == MenuItem::NewDir));
    }

    /// 摆一份「远端有个 logs 目录 + 一个 b.txt,本地有个 a.txt」的两栏。
    /// F138:面板内容不能贴着外框画。判据取**真值** —— 「↑」按钮实际画出来
    /// 的位置,与面板外框的左缘相比,至少留出 `SP_S`。
    ///
    /// 不拿常量断言常量(那是重言式、恒绿):把两个宿主的 `inner_margin`
    /// 删掉之后,按钮会紧贴面板左缘,这条必红。
    #[test]
    fn the_panel_does_not_draw_its_contents_flush_against_its_own_edge() {
        let t = crate::theme::MULLION_DARK;
        let mut frame = two_columns();
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        // 三帧:egui 的 Panel 首帧是 sizing pass,rect 还没稳定。面板外框和
        // 「↑」的位置**必须取自同一帧**,否则比的是两套布局。
        let mut out = ctx.run(raw(None), |ctx| {
            content(
                ctx, &t, 1, false, &mut frame, 0, &mut cols, &mut None, &mut false, None, None,
            );
        });
        for _ in 0..2 {
            out = ctx.run(raw(None), |ctx| {
                content(
                    ctx, &t, 1, false, &mut frame, 0, &mut cols, &mut None, &mut false, None, None,
                );
            });
        }
        let mut lefts: Vec<f32> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::epaint::Shape::Rect(r) => Some(r.rect.left()),
                _ => None,
            })
            .collect();
        lefts.sort_by(|a, b| a.partial_cmp(b).expect("坐标不该是 NaN"));
        // 最靠左的矩形 = 面板外框(`CentralPanel` 的 `Frame` 背景);
        // 第一个**比它靠右**的矩形 = 最靠左的内容(路径条那几个按钮的底)。
        let panel_left = *lefts
            .first()
            .expect("一个矩形都没画出来 —— 脚手架本身有问题");
        let content_left = lefts
            .iter()
            .copied()
            .find(|x| *x > panel_left)
            .expect("除了外框什么都没画");
        assert!(
            content_left >= panel_left + crate::ui::metrics::SP_S,
            "内容贴着面板边缘画(最左内容={content_left}, 面板左缘={panel_left}),\
             F138 要求至少留 {} 点内边距",
            crate::ui::metrics::SP_S
        );
        // 「↑」是路径条的第一个控件,它必须落在内容区里 —— 上面那条只保证
        // 「有个东西没贴边」,这条把它钉到具体控件上。
        let arrow = find_text_pos(&out.shapes, "↑").expect("路径条的「↑」没画出来");
        assert!(
            arrow.x >= content_left,
            "「↑」画到了内容区左缘之外(x={}, 内容左缘={content_left})",
            arrow.x
        );
    }

    /// F144:控件不许贴着**裁剪边**画。贴着画的话圆角描边的外半像素会被
    /// `clip_rect` 切掉,用户看到的是「↑ 按钮左边缺了 1/4 圆弧」「路径条
    /// 控件没有上边框」(v0.1.56 实测报的两条)。
    ///
    /// 跟 `the_panel_does_not_draw_its_contents_flush_against_its_own_edge`
    /// 不是一回事:那条比的是「内容 vs 面板**外框**」,F138 的 `inner_margin`
    /// 已经解决;这条比的是「内容 vs 本栏**裁剪区**」—— 两栏是在 margin
    /// 之内再切一刀的,那一刀上没有任何留白。
    ///
    /// 判据取**真值**:拿「↑」按钮这一帧实际画出来的矩形,和这一帧实际
    /// 作用在它身上的 `clip_rect`(`ClippedShape` 自带)比。向外扩 1pt
    /// 覆盖描边宽度。不比 margin 常量 —— 那是拿常量断言常量。
    ///
    /// 自证会变红:把 `content()` 里 `left`/`right` 两个 rect 的
    /// `.shrink2(..)` 去掉。
    #[test]
    fn panel_content_does_not_touch_the_clip_edge() {
        let t = crate::theme::MULLION_DARK;
        let mut frame = two_columns();
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        // 三帧,理由同上面那条:首帧是 sizing pass。
        let mut out = ctx.run(raw(None), |ctx| {
            content(
                ctx, &t, 1, false, &mut frame, 0, &mut cols, &mut None, &mut false, None, None,
            );
        });
        for _ in 0..2 {
            out = ctx.run(raw(None), |ctx| {
                content(
                    ctx, &t, 1, false, &mut frame, 0, &mut cols, &mut None, &mut false, None, None,
                );
            });
        }
        let up = find_text_pos(&out.shapes, "↑").expect("路径条的「↑」没画出来");
        // 框住这个「↑」的最小矩形 = 按钮底色。取最小的那个,不然会选中
        // 面板外框(它也包含这个点)。
        let (btn, clip) = out
            .shapes
            .iter()
            .filter_map(|cs| match &cs.shape {
                egui::epaint::Shape::Rect(r) if r.rect.contains(up) => Some((r.rect, cs.clip_rect)),
                _ => None,
            })
            .min_by(|a, b| (a.0.area()).total_cmp(&b.0.area()))
            .expect("「↑」没有按钮底 —— 脚手架本身有问题");
        assert!(
            clip.contains_rect(btn.expand(1.0)),
            "「↑」按钮 {btn:?} 贴着裁剪边 {clip:?} —— 圆角描边的外半像素会被切掉"
        );
    }

    fn two_columns() -> PanelFrame {
        let mut frame = PanelFrame::default();
        frame.remote.cwd = RemotePath::from_bytes(b"/srv".to_vec());
        frame.remote.entries = vec![
            entry(b"logs", EntryKind::Dir),
            entry(b"b.txt", EntryKind::File),
        ];
        frame.remote.load = Load::Ready;
        frame.local.entries = vec![entry(b"a.txt", EntryKind::File)];
        frame.local.load = Load::Ready;
        frame
    }

    /// 拖拽测试统一用一块 1200x800 的「窗口」。**必须显式给 `screen_rect`**:
    /// `RawInput::default()` 不给的话 egui 退回到一块上万像素的默认区域,
    /// 两栏各占五千多,`find_text_pos` 算出来的坐标落在那块区域之外,指针
    /// 命中不了任何一行 —— 拖拽测试会安静地什么都测不到。
    fn raw(time: Option<f64>) -> egui::RawInput {
        egui::RawInput {
            time,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    fn press(pos: egui::Pos2, time: f64, pressed: bool) -> egui::RawInput {
        let mut input = raw(Some(time));
        input.events.push(egui::Event::PointerMoved(pos));
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        input
    }

    fn moved(pos: egui::Pos2, time: f64) -> egui::RawInput {
        let mut input = raw(Some(time));
        input.events.push(egui::Event::PointerMoved(pos));
        input
    }

    /// 带修饰键的点击。**修饰键必须写进 `RawInput::modifiers`**,不是只写进
    /// 事件里的那份 —— `files_panel` 读的是 `ui.input(|i| i.modifiers)`,
    /// 即全局状态。只设事件里那份的话,Ctrl 位根本传不到 `click_row`,
    /// 多选静默失效而所有断言照样绿。
    fn press_mod(
        pos: egui::Pos2,
        time: f64,
        pressed: bool,
        modifiers: egui::Modifiers,
    ) -> egui::RawInput {
        let mut input = raw(Some(time));
        input.modifiers = modifiers;
        input.events.push(egui::Event::PointerMoved(pos));
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers,
        });
        input
    }

    /// Windows/Linux 上 egui 把 Ctrl 归一化到 `command` 位,`files_panel`
    /// 读的正是 `command`(写 `ctrl` 会让 macOS 用户点不出多选)。两位都置上,
    /// 与真实平台一致。
    fn ctrl() -> egui::Modifiers {
        egui::Modifiers {
            command: true,
            ctrl: true,
            ..Default::default()
        }
    }

    /// F150:**这是「Ctrl 多选」唯一的端到端守护。**
    ///
    /// `click_row` 的 Ctrl 语义在 `files::state` 里有单测,但从来没有一条
    /// 测试证明「点击真的把 ctrl 位带进去了」—— 中间隔着
    /// `ui.input(|i| i.modifiers)` 这一步,读错来源(比如读事件里那份而不是
    /// 全局状态)会让多选整个不成立,而 `files::state` 那些单测全绿。
    ///
    /// 断言打在**状态行文字**上:那是用户唯一看得见的选中证据。
    #[test]
    fn ctrl_clicking_a_second_row_adds_it_to_the_selection() {
        let t = crate::theme::MULLION_DARK;
        let mut frame = two_columns();
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut render = |input: egui::RawInput, frame: &mut PanelFrame| {
            ctx.run(input, |ctx| {
                content(
                    ctx, &t, 1, true, frame, 0, &mut cols, &mut None, &mut false, None, None,
                );
            })
        };
        let _ = render(raw(None), &mut frame);
        let out = render(raw(None), &mut frame);
        let b = find_text_pos(&out.shapes, "b.txt").expect("远端栏该画出 b.txt");
        let logs = find_text_pos(&out.shapes, "logs").expect("远端栏该画出 logs");

        // 平点 b.txt。
        let _ = render(press(b, 1.0, true), &mut frame);
        let _ = render(press(b, 1.1, false), &mut frame);
        // Ctrl 点 logs —— 该是「再加一条」,不是「换成这一条」。
        let _ = render(press_mod(logs, 1.2, true, ctrl()), &mut frame);
        let _ = render(press_mod(logs, 1.3, false, ctrl()), &mut frame);

        let out = render(raw(None), &mut frame);
        let texts: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::epaint::Shape::Text(ts) => Some(ts.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|s| s == "已选 2 项 · 1.0 KB"),
            "Ctrl 点第二行该把它加进选择集,状态行该显示选中态文案;\
             实际画出来的是 {texts:?}"
        );
    }

    /// F150:`.max_height(body_h)` 的守护。**判据是状态行画不画得出来,不是
    /// 它画在哪**——`content_renders_both_panels_with_their_own_state` 那类
    /// 测试用的窗口是 1200×800,一个高窗口 + 只有两三行数据的栏,`auto_shrink
    /// ([false, false])` 会让 `ScrollArea` 在没有 `max_height` 时把可用高度
    /// 全部吃满(远超实际内容需要的高度)。这时 `ScrollArea` 结束后 `ui` 的
    /// 布局光标被推到一个离谱的 y 坐标,紧跟着画的状态行 `colored_label`
    /// 整个从渲染输出里消失(插桩实测过:`find_text_pos` 找不到「N 项」这个
    /// 词,不是「位置偏了」,是「根本没有这个部件」)。
    ///
    /// 自证会变红(两种坏法都试过,见 Task 5 复核记录):
    /// 1. 把 `.max_height(body_h)` 换成 `.max_height(f32::INFINITY)`。
    /// 2. 把这一行整个删掉(`body_h` 变成未使用变量,加 `let _ = body_h;`
    ///    绕开 clippy 以免混淆信号)。
    #[test]
    fn the_status_row_only_renders_when_the_scroll_area_height_is_capped() {
        let t = crate::theme::MULLION_DARK;
        let mut frame = two_columns();
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut render = |input: egui::RawInput, frame: &mut PanelFrame| {
            ctx.run(input, |ctx| {
                content(
                    ctx, &t, 1, true, frame, 0, &mut cols, &mut None, &mut false, None, None,
                );
            })
        };
        let _ = render(raw(None), &mut frame);
        let out = render(raw(None), &mut frame);
        assert!(
            find_text_pos(&out.shapes, "2 项").is_some(),
            "远端栏两条都没选中,状态行该显示「2 项」;`ScrollArea` 没有
             `max_height` 兜底时,这个部件会从渲染输出里整个消失"
        );
    }

    /// F150:钉住「状态行必须画在 `header_at` 补画列头之前」这条不变量
    /// (`show()` 里那段长注释)。此前这条只写在注释里,没有任何断言 ——
    /// 把状态行那两行挪到 `header_at(...)` 之后,既有 70 条测试全绿。
    ///
    /// 判据是**相对位置**,不是绝对像素:
    /// - `status.y > last_row.y`:状态行必须落在最后一行内容**下方**。
    /// - `status.y > header.y + ROW_H`:状态行与列头之间至少隔开一整行高。
    ///   两条一起判是因为单看「低于列头」不够狠 —— `header_at` 出 bug 时
    ///   状态行会被拽到贴着列头的位置,`status.y` 仍然略大于 `header.y`
    ///   (只差几像素),只判「大于」测不出这种「贴着但没真的排到栏底」的坏法,
    ///   必须再加一条「差距要有一整行那么大」。
    ///
    ///   不用绝对阈值(比如「`status.y` 必须 > 300」):窗口尺寸、行数、
    ///   `raw()` 给的 1200×800 只要改一个,阈值就得跟着重算,而相对关系
    ///   (「状态行在列头下方一整行开外」「状态行在最后一行内容下方」)
    ///   在任何窗口尺寸下都成立。
    ///
    /// 三个锚点都取远端栏独有的文字,避免撞到本地栏同名的列头/计数:
    /// - `"属主"`:F146 本地栏没有这一列,只有远端栏画得出来。
    /// - `"b.txt"`:只在远端栏的测试数据里。
    /// - `"2 项"`:远端栏两条、本地栏一条,计数不会撞。
    #[test]
    fn the_status_row_is_drawn_below_the_last_row_not_under_the_header() {
        let t = crate::theme::MULLION_DARK;
        let mut frame = two_columns();
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut render = |input: egui::RawInput, frame: &mut PanelFrame| {
            ctx.run(input, |ctx| {
                content(
                    ctx, &t, 1, true, frame, 0, &mut cols, &mut None, &mut false, None, None,
                );
            })
        };
        // 两帧稳定布局(egui Panel 首帧 fade_in 只记 Shape::Noop,同本文件
        // 其余测试的既定做法)。
        let _ = render(raw(None), &mut frame);
        let out = render(raw(None), &mut frame);

        let header = find_text_pos(&out.shapes, "属主").expect("远端栏该有「属主」列头");
        let last_row = find_text_pos(&out.shapes, "b.txt").expect("远端栏该画出 b.txt 这一行");
        let status = find_text_pos(&out.shapes, "2 项").expect("远端栏状态行该显示「2 项」");

        assert!(
            status.y > last_row.y,
            "状态行 y={} 应落在最后一行内容 y={} 下方 —— 状态行被画到了
             行体上面或与之重叠,像是排到了栏中间而不是栏底",
            status.y,
            last_row.y
        );
        assert!(
            status.y > header.y + ROW_H,
            "状态行 y={} 应比列头 y={} 至少低一个 ROW_H —— 差距不够说明状态行
             被 `header_at` 的 `scope_builder` 拽回了列头附近(收尾时
             `advance_cursor_after_rect` 对 TopDown 是硬赋值),而不是排在
             `ScrollArea` 内容之后",
            status.y,
            header.y
        );
    }

    /// F58:栏间拖拽。**这是拖拽唯一的无头守护** —— `drag.rs` 那几条纯函数
    /// 可以全绿而 payload 根本没挂上去 / 落点根本没读回来。
    #[test]
    fn dragging_from_the_local_column_onto_a_remote_directory_row_drops_into_that_directory() {
        let t = crate::theme::MULLION_DARK;
        let mut frame = two_columns();
        frame
            .local
            .selected
            .insert(RemotePath::from_bytes(b"a.txt".to_vec()));
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut render = |input: egui::RawInput, frame: &mut PanelFrame| {
            let mut acts = (None, None);
            let out = ctx.run(input, |ctx| {
                acts = content(
                    ctx, &t, 1, true, frame, 0, &mut cols, &mut None, &mut false, None, None,
                );
            });
            (acts, out)
        };
        // 两帧稳定布局(egui Panel 首帧 fade_in 只记 Shape::Noop)。
        let _ = render(raw(None), &mut frame);
        let (_, out) = render(raw(None), &mut frame);
        let src = find_text_pos(&out.shapes, "a.txt").expect("本地栏该画出 a.txt");
        let dst = find_text_pos(&out.shapes, "logs").expect("远端栏该画出 logs");

        // 按下 →(移开超过点击阈值,egui 才判成拖)→ 在目标行松手。
        let _ = render(press(src, 1.0, true), &mut frame);
        let _ = render(moved(dst, 1.1), &mut frame);
        let (acts, _) = render(press(dst, 1.2, false), &mut frame);

        assert_eq!(
            acts.0,
            Some(FileAction::Drop(crate::files::drag::Landing::Sub(
                b"logs".to_vec()
            ))),
            "落在远端的 logs 目录行上,该发出「传进 logs」"
        );
        assert_eq!(acts.1, None, "本地栏不该同时也收到一份");
    }

    /// 落在行与行之间的空白上 → 传到当前目录,而不是「什么也没发生」。
    #[test]
    fn dropping_on_the_blank_part_of_a_column_targets_its_current_directory() {
        let t = crate::theme::MULLION_DARK;
        let mut frame = two_columns();
        frame
            .local
            .selected
            .insert(RemotePath::from_bytes(b"a.txt".to_vec()));
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut render = |input: egui::RawInput, frame: &mut PanelFrame| {
            let mut acts = (None, None);
            let out = ctx.run(input, |ctx| {
                acts = content(
                    ctx, &t, 1, true, frame, 0, &mut cols, &mut None, &mut false, None, None,
                );
            });
            (acts, out)
        };
        let _ = render(raw(None), &mut frame);
        let (_, out) = render(raw(None), &mut frame);
        let src = find_text_pos(&out.shapes, "a.txt").expect("本地栏该画出 a.txt");
        let logs = find_text_pos(&out.shapes, "logs").expect("远端栏该画出 logs");
        // 远端栏里、所有行下面很远的空白处。
        let blank = egui::pos2(logs.x, logs.y + 400.0);

        let _ = render(press(src, 1.0, true), &mut frame);
        let _ = render(moved(blank, 1.1), &mut frame);
        let (acts, _) = render(press(blank, 1.2, false), &mut frame);

        assert_eq!(
            acts.0,
            Some(FileAction::Drop(crate::files::drag::Landing::Cwd)),
            "落在空白处该传到远端栏当前目录"
        );
    }

    /// 拖一条**没选中**的行:先让它成为唯一选中项。不这么做的话用户拖的是
    /// 这一条、传走的却是别处那批选中项 —— 与右键菜单那条陷阱同源。
    #[test]
    fn dragging_an_unselected_row_makes_it_the_only_selection_so_it_is_what_gets_transferred() {
        let t = crate::theme::MULLION_DARK;
        let mut frame = two_columns();
        // 远端栏里选中的是 b.txt,而用户去拖 logs。
        frame.remote.entries.push(entry(b"c.txt", EntryKind::File));
        frame
            .remote
            .selected
            .insert(RemotePath::from_bytes(b"b.txt".to_vec()));
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut render = |input: egui::RawInput, frame: &mut PanelFrame| {
            let mut acts = (None, None);
            let out = ctx.run(input, |ctx| {
                acts = content(
                    ctx, &t, 1, true, frame, 0, &mut cols, &mut None, &mut false, None, None,
                );
            });
            (acts, out)
        };
        let _ = render(raw(None), &mut frame);
        let (_, out) = render(raw(None), &mut frame);
        let src = find_text_pos(&out.shapes, "c.txt").expect("远端栏该画出 c.txt");
        let dst = find_text_pos(&out.shapes, "a.txt").expect("本地栏该画出 a.txt");

        let _ = render(press(src, 1.0, true), &mut frame);
        let _ = render(moved(dst, 1.1), &mut frame);
        let _ = render(press(dst, 1.2, false), &mut frame);

        let only: Vec<String> = frame
            .remote
            .selected
            .iter()
            .map(|p| p.display().into_owned())
            .collect();
        assert_eq!(
            only,
            vec!["c.txt".to_string()],
            "拖了 c.txt,选中集却还是别的 —— 传走的会是用户没拖的那条"
        );
    }

    /// F227:远端栏内把一条拖到目录行上 = **移动**,而且必须发 `DropWithin`
    /// (走粘贴流水线)、**不能**发 `Drop`(那是传输通路 —— 「把远端文件上传
    /// 给它自己」,`open_write` 截断在读之前,文件直接清零)。
    ///
    /// 判据卡在具体变体上,不是「发了点什么」:两者在界面上都表现为「东西
    /// 动了」,但一条是安全的,另一条会清零文件。
    ///
    /// 自证会变红:把 `content()` 里 `DropKind::Within` 那臂改成发
    /// `FileAction::Drop(l)`。
    #[test]
    fn dragging_onto_a_directory_inside_the_remote_column_moves_it_through_the_paste_path() {
        let t = crate::theme::MULLION_DARK;
        let mut frame = two_columns();
        frame
            .remote
            .selected
            .insert(RemotePath::from_bytes(b"b.txt".to_vec()));
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut render = |input: egui::RawInput, frame: &mut PanelFrame| {
            let mut acts = (None, None);
            let out = ctx.run(input, |ctx| {
                acts = content(
                    ctx, &t, 1, true, frame, 0, &mut cols, &mut None, &mut false, None, None,
                );
            });
            (acts, out)
        };
        let _ = render(raw(None), &mut frame);
        let (_, out) = render(raw(None), &mut frame);
        let src = find_text_pos(&out.shapes, "b.txt").expect("远端栏该画出 b.txt");
        let dst = find_text_pos(&out.shapes, "logs").expect("远端栏该画出 logs");

        let _ = render(press(src, 1.0, true), &mut frame);
        let _ = render(moved(dst, 1.1), &mut frame);
        // 先自证「这一拖真的发生了」—— 少了这句,哪天拖拽整个不工作了,
        // 下面的断言照样全绿。
        assert!(
            egui::DragAndDrop::has_any_payload(&ctx),
            "拖都没拖起来,下面的断言就什么也证明不了"
        );
        let (acts, _) = render(press(dst, 1.2, false), &mut frame);

        assert_eq!(acts.1, None, "本地栏不该收到任何东西");
        assert_eq!(
            acts.0,
            Some(FileAction::DropWithin {
                into: b"logs".to_vec(),
                mode: crate::files::clip::ClipMode::Cut,
            }),
            "远端栏内拖到目录行该发 DropWithin(移动),而不是走传输通路"
        );
    }

    /// F227:远端栏内落在**文件行**上仍然什么都不发 —— 目标会退化成当前
    /// 目录,那等于原地移动,一个无操作。发出去的话用户会以为自己干了点
    /// 什么(而且会收到一句莫名其妙的「源和目标是同一个目录」)。
    ///
    /// 自证会变红:把 `drop_intent` 里的 `let name = over_dir?;` 改成
    /// `unwrap_or_default()`。
    #[test]
    fn dragging_onto_a_file_row_inside_the_remote_column_still_dispatches_nothing() {
        let t = crate::theme::MULLION_DARK;
        let mut frame = two_columns();
        frame.remote.entries.push(entry(b"c.txt", EntryKind::File));
        frame
            .remote
            .selected
            .insert(RemotePath::from_bytes(b"b.txt".to_vec()));
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut render = |input: egui::RawInput, frame: &mut PanelFrame| {
            let mut acts = (None, None);
            let out = ctx.run(input, |ctx| {
                acts = content(
                    ctx, &t, 1, true, frame, 0, &mut cols, &mut None, &mut false, None, None,
                );
            });
            (acts, out)
        };
        let _ = render(raw(None), &mut frame);
        let (_, out) = render(raw(None), &mut frame);
        let src = find_text_pos(&out.shapes, "b.txt").expect("远端栏该画出 b.txt");
        let dst = find_text_pos(&out.shapes, "c.txt").expect("远端栏该画出 c.txt");

        let _ = render(press(src, 1.0, true), &mut frame);
        let _ = render(moved(dst, 1.1), &mut frame);
        assert!(
            egui::DragAndDrop::has_any_payload(&ctx),
            "拖都没拖起来,下面的断言就什么也证明不了"
        );
        let (acts, _) = render(press(dst, 1.2, false), &mut frame);

        assert_eq!(acts.0, None);
        assert_eq!(acts.1, None, "落在文件行上是无操作");
    }

    /// F151:多选拖拽途中,指针旁边该跟着画出「拖动 N 项」。
    ///
    /// `preview_label` 本身有纯函数测试,但接线在 `content()` 里 —— 判据
    /// 取反了(比如画成 `incoming` 而不是 `outgoing`)、层选错了(画在
    /// 当前 `ui` 的 painter 上被另一栏背景盖掉)都不会被那条纯函数测试逮到。
    #[test]
    fn a_multi_item_drag_paints_a_running_count_next_to_the_pointer() {
        let t = crate::theme::MULLION_DARK;
        let mut frame = two_columns();
        frame
            .remote
            .selected
            .insert(RemotePath::from_bytes(b"logs".to_vec()));
        frame
            .remote
            .selected
            .insert(RemotePath::from_bytes(b"b.txt".to_vec()));
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut render = |input: egui::RawInput, frame: &mut PanelFrame| {
            ctx.run(input, |ctx| {
                content(
                    ctx, &t, 1, true, frame, 0, &mut cols, &mut None, &mut false, None, None,
                );
            })
        };
        let _ = render(raw(None), &mut frame);
        let out = render(raw(None), &mut frame);
        let src = find_text_pos(&out.shapes, "b.txt").expect("远端栏该画出 b.txt");
        let dst = find_text_pos(&out.shapes, "a.txt").expect("本地栏该画出 a.txt");

        // 按下已选中的 b.txt(不改变选中集,仍是 {logs, b.txt} 两项)→ 移开。
        // `outgoing` 判据读的是 `DragAndDrop::payload`,而 `dnd_set_drag_payload`
        // 要到本帧行循环里才写入 —— 同一帧内前者读到的还是上一帧的值,所以
        // 起拖要多渲染一帧,预览才追得上。
        let _ = render(press(src, 1.0, true), &mut frame);
        let _ = render(moved(dst, 1.1), &mut frame);
        let out = render(moved(dst, 1.2), &mut frame);

        assert!(
            find_text_pos(&out.shapes, "拖动 2 项").is_some(),
            "两条一起拖,指针旁该显示「拖动 2 项」,而不是空手拖"
        );
    }

    /// 标签宿主里两栏各占**整块**高度。曾经用 `ui.horizontal` +
    /// `allocate_ui(vec2(half, ui.available_height()))` 分配 —— 在 horizontal
    /// 布局里那个高度是「当前这一行」的 18pt,于是两栏被压成一行高,
    /// `ScrollArea` 视口塌了、行的交互 rect 宽度变成 0:文字照画(painter
    /// 按坐标画,不看 rect),但**一行都点不中**。D4a 做拖拽时才暴露出来。
    #[test]
    fn a_row_in_the_tab_host_can_actually_be_clicked() {
        let t = crate::theme::MULLION_DARK;
        let mut frame = two_columns();
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut render = |input: egui::RawInput, frame: &mut PanelFrame| {
            let mut acts = (None, None);
            let out = ctx.run(input, |ctx| {
                acts = content(
                    ctx, &t, 1, true, frame, 0, &mut cols, &mut None, &mut false, None, None,
                );
            });
            (acts, out)
        };
        let _ = render(raw(None), &mut frame);
        let (_, out) = render(raw(None), &mut frame);
        let pos = find_text_pos(&out.shapes, "b.txt").expect("远端栏该画出 b.txt");

        let _ = render(press(pos, 1.0, true), &mut frame);
        let _ = render(press(pos, 1.05, false), &mut frame);

        assert_eq!(
            frame
                .remote
                .cursor
                .as_ref()
                .map(|p| p.display().into_owned()),
            Some("b.txt".to_string()),
            "在标签宿主里点一行,光标该落到那一行 —— 落不上说明行根本没被点中"
        );
    }

    /// 右键菜单要真的挂上去、真的能发出动作 —— `menu_items_for` 全对但
    /// 渲染里没接线,上面两条纯函数测试照样全绿。
    #[test]
    fn right_clicking_the_remote_column_opens_a_menu_that_can_dispatch_an_ask() {
        let t = crate::theme::MULLION_DARK;
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![entry(b"a.txt", EntryKind::File)];
        state.load = Load::Ready;
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut render = |input: egui::RawInput, state: &mut PaneState| {
            let mut action = None;
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        state,
                        false,
                        BookmarkView::none(),
                        0,
                        &mut cols,
                        None,
                        None,
                        None,
                    );
                });
            });
            (action, out)
        };
        // 两帧稳定布局(egui Panel 首帧 fade_in 只记 Shape::Noop)。
        let _ = render(egui::RawInput::default(), &mut state);
        let _ = render(egui::RawInput::default(), &mut state);

        // 在面板中部右键 → 菜单展开。
        let pos = egui::pos2(200.0, 200.0);
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed: true,
            modifiers: Default::default(),
        });
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed: false,
            modifiers: Default::default(),
        });
        let _ = render(input, &mut state);
        let (_, out) = render(egui::RawInput::default(), &mut state);
        let target =
            find_text_pos(&out.shapes, "新建文件夹").expect("右键之后菜单里该有「新建文件夹」");

        // F226:点它 → 发出 BeginNewDir(就地编辑),不再是弹框的 Ask。
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::PointerButton {
            pos: target,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        input.events.push(egui::Event::PointerButton {
            pos: target,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        let (action, _) = render(input, &mut state);
        assert_eq!(
            action,
            Some(FileAction::BeginNewDir),
            "点菜单里的「新建文件夹」该发出 BeginNewDir(F226:就地编辑,不弹框)"
        );
    }

    /// F53/D5:编辑的是**远端**文件。本地栏双击/右键都不该冒出这两项 ——
    /// 本地文件本来就该在资源管理器里双击。
    #[test]
    fn the_local_column_never_offers_a_remote_edit_entry() {
        let local = menu_items_for(PanelColumn::Local, Some(a_file()), false, false);
        assert!(
            !local
                .iter()
                .any(|e| matches!(e.item, MenuItem::EditExternal | MenuItem::EditInline)),
            "本地栏冒出了远端编辑入口:{local:?}"
        );
        // 反面:远端栏必须有,否则上一条断言在「谁都没有」时也是绿的。
        let remote = menu_items_for(PanelColumn::Remote, Some(a_file()), false, false);
        assert!(
            remote
                .iter()
                .any(|e| matches!(e.item, MenuItem::EditExternal | MenuItem::EditInline)),
            "远端栏该有编辑入口:{remote:?}"
        );
    }

    /// 目录 / 链接上给一个「编辑」纯属误导 —— 点下去只能报错。
    #[test]
    fn only_a_plain_file_offers_editing() {
        let dir = MenuTarget {
            is_file: false,
            size: 4096,
        };
        let items = menu_items_for(PanelColumn::Remote, Some(dir), false, false);
        assert!(
            !items
                .iter()
                .any(|e| matches!(e.item, MenuItem::EditExternal | MenuItem::EditInline)),
            "目录上不该出现编辑项:{items:?}"
        );
        // 但目录仍然可以下载 / 重命名 —— 别把整段菜单一起砍掉了。
        assert!(items.iter().any(|e| e.item == MenuItem::Transfer));
    }

    /// 太大的文件:菜单项**留着并置灰、带理由**,不是悄悄消失。
    /// 少一项用户只会以为程序坏了(D3-2)。
    #[test]
    fn an_oversize_file_keeps_a_greyed_entry_that_says_why() {
        let big = MenuTarget {
            is_file: true,
            size: crate::edit::INLINE_LIMIT + 1,
        };
        let items = menu_items_for(PanelColumn::Remote, Some(big), false, false);
        let inline = items
            .iter()
            .find(|e| e.item == MenuItem::EditInline)
            .expect("超限也该看得见这一项");
        assert!(
            inline.disabled.is_some_and(|w| w.contains("1 MB")),
            "该说清为什么点不了:{inline:?}"
        );
        // 只超内置那一档时,外部编辑还得能点。
        let ext = items
            .iter()
            .find(|e| e.item == MenuItem::EditExternal)
            .expect("该有外部编辑");
        assert!(ext.disabled.is_none(), "1 MB 出头不该拦住外部编辑:{ext:?}");

        let huge = MenuTarget {
            is_file: true,
            size: crate::edit::EXTERNAL_LIMIT + 1,
        };
        let items = menu_items_for(PanelColumn::Remote, Some(huge), false, false);
        assert!(
            items
                .iter()
                .find(|e| e.item == MenuItem::EditExternal)
                .expect("该有外部编辑")
                .disabled
                .is_some(),
            "超过外部上限该置灰:{items:?}"
        );
    }

    /// D20:双击一个**文件**在 D1/D2 里是「什么都不发生」——最容易被当成
    /// 程序卡了。F53 之后它该直接开外部编辑器。
    #[test]
    fn double_clicking_a_plain_file_opens_the_external_editor_instead_of_doing_nothing() {
        let t = crate::theme::MULLION_DARK;
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![
            entry(b"a.txt", EntryKind::File),
            entry(b"sub", EntryKind::Dir),
        ];
        state.load = Load::Ready;
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut render = |input: egui::RawInput, state: &mut PaneState| {
            let mut action = None;
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        state,
                        false,
                        BookmarkView::none(),
                        0,
                        &mut cols,
                        None,
                        None,
                        None,
                    );
                });
            });
            (action, out)
        };
        let _ = render(egui::RawInput::default(), &mut state);
        let (_, out) = render(egui::RawInput::default(), &mut state);

        // `at` 是这一帧的时间戳。**必须显式给、而且两次双击要隔开** ——
        // egui 0.30 的连击计数**只看时间不看位置**(`input_state/mod.rs`
        // 的 `triple_click`),紧挨着的第二次双击会被算成三连击,
        // `double_clicked()` 只认 count == 2,于是一声不响地不触发。
        let double = |pos: egui::Pos2, at: f64| {
            let mut input = egui::RawInput {
                time: Some(at),
                ..Default::default()
            };
            input.events.push(egui::Event::PointerMoved(pos));
            for _ in 0..2 {
                for pressed in [true, false] {
                    input.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    });
                }
            }
            input
        };

        let file_pos = find_text_pos(&out.shapes, "a.txt").expect("列表里该有 a.txt");
        let (action, _) = render(double(file_pos, 1.0), &mut state);
        assert_eq!(
            action,
            Some(FileAction::EditExternal),
            "双击文件该开外部编辑器"
        );
        // 而且光标要落在被双击的那一行 —— 动作不带路径,靠光标定目标。
        assert_eq!(
            state.cursor.as_ref().map(|c| c.as_bytes().to_vec()),
            Some(b"a.txt".to_vec()),
            "双击没把光标挪过去,app 侧会去编辑别的文件"
        );

        // 反面:同一份数据挂在**本地栏**上,双击文件什么也不该发生
        // (D5:本地文件在资源管理器里双击就行)。菜单那条口径已经有
        // `the_local_column_never_offers_a_remote_edit_entry` 守着,
        // 双击是另一条独立的入口,漏了它照样能把本地文件送去编辑远端。
        {
            let ctx = egui::Context::default();
            let mut cols = ColWidths::default();
            let mut local = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
            local.entries = vec![entry(b"a.txt", EntryKind::File)];
            local.load = Load::Ready;
            let mut render_local = |input: egui::RawInput, state: &mut PaneState| {
                let mut action = None;
                let out = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        action = show(
                            ui,
                            &t,
                            "本地",
                            1,
                            PanelColumn::Local,
                            state,
                            false,
                            BookmarkView::none(),
                            0,
                            &mut cols,
                            None,
                            None,
                            None,
                        );
                    });
                });
                (action, out)
            };
            let _ = render_local(egui::RawInput::default(), &mut local);
            let (_, out) = render_local(egui::RawInput::default(), &mut local);
            let pos = find_text_pos(&out.shapes, "a.txt").expect("本地栏里该有 a.txt");
            let (action, _) = render_local(double(pos, 1.0), &mut local);
            assert_eq!(action, None, "本地栏双击文件不该发出任何远端动作");
        }

        // 反面:双击**目录**仍然是进目录,不能被编辑这条路抢走。
        // 先空跑一帧让 egui 的点击计数归零 —— 紧挨着上一次双击再点,
        // 它会当成一串连击而不是新的一次双击。
        let (_, out) = render(egui::RawInput::default(), &mut state);
        let dir_pos = find_text_pos(&out.shapes, "sub").expect("列表里该有 sub");
        let (action, _) = render(double(dir_pos, 10.0), &mut state);
        assert!(
            matches!(action, Some(FileAction::Goto(_))),
            "双击目录该进目录,实际 {action:?}"
        );
    }

    /// B2:点列头必须真的能排序。功能本身早就在(`click_header`),
    /// 坏的是**点击落不到列头上** —— 整栏背景挂了一个覆盖 `max_rect` 的
    /// `interact`(右键菜单宿主),它把列头的命中吃掉了。
    ///
    /// **必须预热若干帧再点**:egui 的部件矩形要上一帧的布局结果才存在,
    /// 第一帧注入点击必然打空(这是本项目 egui 测试的既有坑,见切片 G
    /// 「预热帧数不足的两种静默症状」)。
    ///
    /// 自证会变红:把 `header()` 里 `if resp.clicked() { hit = Some(key) }`
    /// 改成 `if false { .. }`。
    #[test]
    fn clicking_the_name_header_actually_flips_the_sort_direction() {
        let t = crate::theme::MULLION_DARK;
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![
            entry(b"b.txt", EntryKind::File),
            entry(b"a.txt", EntryKind::File),
        ];
        state.load = Load::Ready;
        assert_eq!(state.sort_key, SortKey::Name);
        assert_eq!(state.sort_dir, crate::files::SortDir::Asc);

        let ctx = egui::Context::default();
        // 取矩形的前提:标注模式必须开着,否则 `mark` 直接 return(Task 0)。
        annotate::toggle(&ctx);
        // **真实窗口宽度**,不能用 egui 测试默认的无穷大画布:侧栏典型宽
        // 320~450px(见 `DEFAULT_SIDEBAR_W`),不设边界的话「名称」列会占掉
        // 几乎全部宽度,点哪儿都落在它身上,测试测不出真实场景下四列挤在
        // 一起时点击会不会打偏。
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 700.0));
        let mut cols = ColWidths::default();
        let mut header_rect = None;
        for frame in 0..4 {
            let mut input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            if frame == 3 {
                if let Some(r) = header_rect {
                    let pos: egui::Pos2 = r;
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
                }
            }
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        &mut state,
                        false,
                        BookmarkView::none(),
                        0,
                        &mut cols,
                        None,
                        None,
                        None,
                    );
                });
            });
            header_rect = annotate::spot_rect(&ctx, "文件面板/远端/列头/名称")
                .map(|r: egui::Rect| r.center());
        }
        assert_eq!(
            state.sort_dir,
            crate::files::SortDir::Desc,
            "点了「名称」列头,排序方向没翻 —— 点击没落到列头上"
        );
    }

    /// F199:点哪一栏,键盘焦点就跟到面板、活动栏就换成那一栏。
    ///
    /// 在这之前 `App::focus` 只有 F6 改得动、`active_column` 只有 Tab 改得动。
    /// 用户开着侧栏、点了一个远端文件、按 F5 —— 那个 F5 一路发给了远端的
    /// Claude Code(用户实报)。F5/F2/Del 的代码从 D1 起就在,只是这一整片
    /// 键永远轮不到面板。
    ///
    /// **本地栏那半条尤其要紧**:Del/F2「只在远端栏生效」的判据就是
    /// `active_column`。点了本地栏却没把它切过去的话,用户看着本地栏按
    /// Delete、删掉的是远端文件 —— 这一片能造成的最坏后果。
    ///
    /// 自证会变红:把 `content()` 里两处 `pressed_inside` 的结果丢掉不用。
    #[test]
    fn clicking_a_column_focuses_the_panel_and_makes_that_column_active() {
        let ctx = egui::Context::default();
        annotate::toggle(&ctx);
        let t = crate::theme::MULLION_DARK;
        let mut frame = PanelFrame::default();
        let mut cols = ColWidths::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0));
        let click_at =
            |pos: Option<egui::Pos2>, frame: &mut PanelFrame, cols: &mut ColWidths| -> bool {
                let mut input = egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                };
                if let Some(p) = pos {
                    for pressed in [true, false] {
                        input.events.push(egui::Event::PointerButton {
                            pos: p,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        });
                    }
                }
                let mut took = false;
                let _ = ctx.run(input, |ctx| {
                    content(
                        ctx, &t, 7, true, frame, 0, cols, &mut None, &mut took, None, None,
                    );
                });
                took
            };

        // 先跑几帧让几何落定,顺便确认「没点」时什么都不发生。
        for _ in 0..3 {
            assert!(
                !click_at(None, &mut frame, &mut cols),
                "一帧都没点就报了焦点点击"
            );
        }
        let local = annotate::spot_rect(&ctx, "文件面板/本地").expect("本地栏没画");
        let remote = annotate::spot_rect(&ctx, "文件面板/远端").expect("远端栏没画");

        assert!(
            click_at(Some(remote.center()), &mut frame, &mut cols),
            "点了远端栏,没报「面板拿走了焦点」"
        );
        assert_eq!(frame.active_column, PanelColumn::Remote);

        assert!(
            click_at(Some(local.center()), &mut frame, &mut cols),
            "点了本地栏,没报「面板拿走了焦点」"
        );
        assert_eq!(
            frame.active_column,
            PanelColumn::Local,
            "点了本地栏,活动栏没跟过去 —— 此刻按 Delete 删的是远端文件"
        );

        // 点在面板之外(屏幕右下角空地)不该抢焦点,也不该动活动栏。
        let outside = egui::pos2(screen.max.x - 1.0, screen.max.y - 1.0);
        assert!(
            !click_at(Some(outside), &mut frame, &mut cols),
            "点在两栏之外也抢焦点了"
        );
        assert_eq!(frame.active_column, PanelColumn::Local, "活动栏被无端改了");
    }

    /// F199 的侧栏那一半。侧栏是用户实报的那个场景(终端标签 + 右侧文件栏),
    /// 两个宿主各写一遍布局,所以各测一遍 —— 只测标签宿主的话,侧栏漏接
    /// 完全无人知晓。
    #[test]
    fn clicking_a_sidebar_column_focuses_the_panel_too() {
        let ctx = egui::Context::default();
        annotate::toggle(&ctx);
        let t = crate::theme::MULLION_DARK;
        let mut ui_state = crate::ui::UiState::default();
        let mut frame = PanelFrame::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 700.0));
        let click_at = |pos: Option<egui::Pos2>,
                        ui_state: &mut crate::ui::UiState,
                        frame: &mut PanelFrame|
         -> bool {
            let mut input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            if let Some(p) = pos {
                for pressed in [true, false] {
                    input.events.push(egui::Event::PointerButton {
                        pos: p,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    });
                }
            }
            let mut took = false;
            let _ = ctx.run(input, |ctx| {
                sidebar(
                    ctx, &t, ui_state, 7, true, frame, 0, &mut took, None, None, None,
                );
            });
            took
        };

        for _ in 0..3 {
            assert!(!click_at(None, &mut ui_state, &mut frame));
        }
        let local = annotate::spot_rect(&ctx, "文件面板/本地").expect("本地栏没画");
        let remote = annotate::spot_rect(&ctx, "文件面板/远端").expect("远端栏没画");
        // 上下堆叠时两栏的 `max_rect` 是**重叠**的:本地栏拿的是四成高的
        // 布局预算,但 `allocate_ui` 只按内容实际高度推进游标,远端栏于是
        // 从本地栏内容的下沿开始 —— 目录为空时它一路盖到本地栏预算的
        // 中间。所以取点要取「用户眼里确实属于那一栏」的位置:本地取顶部
        // (路径条那一行),远端取底部。重叠处判给远端,与 egui 自己的命中
        // 顺序一致(后注册者在上)。
        let top_of_local = egui::pos2(local.center().x, local.min.y + 4.0);
        let bottom_of_remote = egui::pos2(remote.center().x, remote.max.y - 4.0);
        assert!(
            click_at(Some(top_of_local), &mut ui_state, &mut frame),
            "侧栏点了本地栏,没报「面板拿走了焦点」"
        );
        assert_eq!(frame.active_column, PanelColumn::Local);

        assert!(click_at(Some(bottom_of_remote), &mut ui_state, &mut frame));
        assert_eq!(frame.active_column, PanelColumn::Remote);
    }

    /// A 组:两栏方位是「本地在前、远端在后」—— 标签宿主左本地右远端,
    /// 侧栏上本地下远端。两个宿主用**同一条**规则。
    ///
    /// 判据用 annotate 记下的矩形,不看调用顺序 —— 调用顺序是实现细节,
    /// 位置才是用户看见的东西。
    ///
    /// 自证会变红:把 `content()` 里两次 `show()` 的 left/right 换回去。
    #[test]
    fn the_local_column_comes_first_in_both_hosts() {
        let ctx = egui::Context::default();
        // 取矩形的前提:标注模式必须开着,否则 `mark` 直接 return。
        annotate::toggle(&ctx);
        let t = crate::theme::MULLION_DARK;
        let mut frame = PanelFrame::default();

        // 标签宿主用宽窗口,否则无边界画布会让左右两栏的几何断言失真。
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0));
        let mut cols = ColWidths::default();
        for _ in 0..3 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    content(
                        ctx, &t, 7, true, &mut frame, 0, &mut cols, &mut None, &mut false, None,
                        None,
                    );
                },
            );
        }
        let local = annotate::spot_rect(&ctx, "文件面板/本地").expect("本地栏没画");
        let remote = annotate::spot_rect(&ctx, "文件面板/远端").expect("远端栏没画");
        assert!(
            local.center().x < remote.center().x,
            "标签宿主:本地栏必须在左边(本地 x={} 远端 x={})",
            local.center().x,
            remote.center().x
        );

        let ctx2 = egui::Context::default();
        annotate::toggle(&ctx2);
        let mut ui_state = crate::ui::UiState::default();
        let mut frame2 = PanelFrame::default();
        // 侧栏用真实窗口尺寸(见 `clicking_the_name_header_...` 的同款注释)。
        let screen2 = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 700.0));
        for _ in 0..3 {
            let _ = ctx2.run(
                egui::RawInput {
                    screen_rect: Some(screen2),
                    ..Default::default()
                },
                |ctx| {
                    sidebar(
                        ctx,
                        &t,
                        &mut ui_state,
                        7,
                        true,
                        &mut frame2,
                        0,
                        &mut false,
                        None,
                        None,
                        None,
                    );
                },
            );
        }
        let local2 = annotate::spot_rect(&ctx2, "文件面板/本地").expect("本地栏没画");
        let remote2 = annotate::spot_rect(&ctx2, "文件面板/远端").expect("远端栏没画");
        assert!(
            local2.center().y < remote2.center().y,
            "侧栏:本地栏必须在上面(本地 y={} 远端 y={})",
            local2.center().y,
            remote2.center().y
        );
        // 分母是侧栏**总高**,历史原因:「远端」那次 `show()` 曾经没包
        // `allocate_ui`,它内部 `annotate::mark` 记的是整条侧栏未裁剪的
        // `ui.max_rect()`(恒等于侧栏总高)——拿它跟本地栏比,无论 `sidebar()`
        // 里的比例改成几比几,这条断言都恒真(复核实测把 `h * 0.4` 改成
        // `h * 0.9` 照样绿)。那个几何事实后来被认定为真 bug(它让远端栏的
        // 交互层罩住本地栏,见 `the_sidebar_local_column_still_receives_clicks_
        // under_the_remote_column`)并已修掉,但分母仍留在总高上:参照系少一层
        // 依赖更稳。守住
        // 0.4:0.6 这个刻意取舍(辅助视图里远端才是主体),留一点余量给
        // `ui.separator()` 那几像素。
        let total = annotate::spot_rect(&ctx2, "文件侧栏").expect("侧栏没画");
        assert!(
            local2.height() > total.height() * 0.25 && local2.height() < total.height() * 0.5,
            "侧栏:本地栏该占约四成高度(0.4:0.6 里的 0.4),实际本地 {} / 总高 {}",
            local2.height(),
            total.height()
        );
    }

    /// F387:点侧栏头上的 `×` 把 `files_sidebar_open` 置 false,且不顺带触发任何文件动作。
    ///
    /// 自证会变红:删掉 `sidebar()` 末尾 `if close { .. }` 那段。
    #[test]
    fn clicking_the_sidebar_close_button_closes_the_sidebar() {
        let t = crate::theme::MULLION_DARK;
        let ctx = egui::Context::default();
        let mut ui_state = crate::ui::UiState {
            files_sidebar_open: true,
            ..Default::default()
        };
        let mut frame = PanelFrame::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 700.0));
        let base = || egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let run =
            |input: egui::RawInput, frame: &mut PanelFrame, ui_state: &mut crate::ui::UiState| {
                let mut acts = (None, None);
                let _ = ctx.run(input, |ctx| {
                    acts = sidebar(
                        ctx, &t, ui_state, 7, true, frame, 0, &mut false, None, None, None,
                    );
                });
                acts
            };
        for _ in 0..3 {
            run(base(), &mut frame, &mut ui_state);
        }
        assert!(ui_state.files_sidebar_open, "前提:默认是开着的");
        let pos = ctx
            .read_response(sidebar_close_id())
            .expect("侧栏头上该有 × 按钮")
            .rect
            .center();
        let mut input = base();
        input.events.push(egui::Event::PointerMoved(pos));
        for pressed in [true, false] {
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            });
        }
        let acts = run(input, &mut frame, &mut ui_state);
        assert!(!ui_state.files_sidebar_open, "点 × 没关侧栏");
        assert!(
            acts.0.is_none() && acts.1.is_none(),
            "点 × 不该触发文件动作"
        );
    }

    /// 侧栏宿主里,本地栏的按钮与路径条必须真的点得中。
    ///
    /// v0.1.55 用户实测的真 bug:`sidebar()` 里本地栏包在 `allocate_ui` 里、
    /// 矩形被限死,**远端栏那次 `show()` 却直接拿外层 `ui`** —— 它的
    /// `ui.max_rect()` 恒等于**整条侧栏**(上面那条测试的注释早就记下了这个
    /// 几何事实,只是当时只当成「断言参照系不能用它」)。于是 `show()` 开头
    /// 那个覆盖整栏的右键菜单宿主(`ui.interact(ui.max_rect(), ..)`)罩住了
    /// 本地栏;它注册在本地栏所有控件**之后**,同层后注册者压在上面,本地栏的
    /// ↑/⟳/☆/▾ 与路径条全部收不到点击。`show()` 自己那条注释("挂到栏尾会把
    /// 整栏罩住,书签按钮和行的左键点击全被它吃掉")说的正是这个失效模式,
    /// 只是没料到它会从**隔壁栏**罩过来。
    ///
    /// 标签宿主 `content()` 没这个问题:两栏各自 `scope_builder` 限死矩形。
    ///
    /// 自证会变红:把 `sidebar()` 里远端栏那次 `show()` 的 `allocate_ui`
    /// 包装去掉、改回直接 `show(ui, ..)`。
    #[test]
    fn the_sidebar_local_column_still_receives_clicks_under_the_remote_column() {
        let t = crate::theme::MULLION_DARK;
        let ctx = egui::Context::default();
        annotate::toggle(&ctx);
        let mut ui_state = crate::ui::UiState::default();
        let mut frame = PanelFrame::default();
        frame.local.entries = vec![entry(b"local-a.txt", EntryKind::File)];
        frame.local.load = Load::Ready;
        frame.remote.entries = vec![entry(b"remote-a.txt", EntryKind::File)];
        frame.remote.load = Load::Ready;
        // 侧栏用真实窗口尺寸(见 `clicking_the_name_header_...` 的同款注释)。
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 700.0));
        let base = || egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let click_at = |pos: egui::Pos2| {
            let mut input = base();
            input.events.push(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::default(),
                });
            }
            input
        };
        let run =
            |input: egui::RawInput, frame: &mut PanelFrame, ui_state: &mut crate::ui::UiState| {
                let mut acts = (None, None);
                let out = ctx.run(input, |ctx| {
                    acts = sidebar(
                        ctx, &t, ui_state, 7, true, frame, 0, &mut false, None, None, None,
                    );
                });
                (acts, out)
            };

        // 部件矩形要上一帧的布局结果才存在,先预热(切片 G 的坑)。
        let mut shapes = Vec::new();
        for _ in 0..3 {
            let (_, out) = run(base(), &mut frame, &mut ui_state);
            shapes = out.shapes;
        }

        // 侧栏里本地栏在上、先画,所以第一个 ↑ 就是本地那个。
        let up = find_text_pos(&shapes, "↑").expect("路径条上该有 ↑ 按钮");
        assert!(
            up.y < screen.center().y,
            "取到的 ↑ 不在侧栏上半部(本地栏),测试选错了目标: y={}",
            up.y
        );
        let ((_, local_act), _) = run(click_at(up), &mut frame, &mut ui_state);
        assert_eq!(
            local_act,
            Some(FileAction::Up),
            "点本地栏的 ↑ 没反应 —— 多半是被远端栏那个覆盖整条侧栏的交互层吃掉了"
        );

        // 路径条同理:它是 F131 唯一的入口,点不中等于这个功能不存在。
        // 取行首往下一点、行尾往左一点 —— 那片是路径标签的命中区(按钮都在左边)。
        let row = annotate::spot_rect(&ctx, "文件面板/本地/路径").expect("本地栏路径条没画");
        let pos = egui::pos2(row.max.x - 8.0, row.min.y + 6.0);
        assert!(frame.local.path_edit.is_none(), "前提:此刻不该在编辑态");
        let _ = run(click_at(pos), &mut frame, &mut ui_state);
        assert!(
            frame.local.path_edit.is_some(),
            "点本地栏路径条没进编辑态 —— 同上,交互被隔壁栏罩住了"
        );
    }

    /// F154 接线守护(**侧栏那一份**)。`sidebar()` 和 `content()` 是两个各自
    /// 独立的调用点,只守住一个的话另一个退化了没人知道 —— 症状是「标签宿主
    /// 里能收藏,侧栏里 ☆ 恒置灰」,而两处代码看起来一模一样。
    ///
    /// 自证会变红(实测过):把 `sidebar()` 里本地栏的
    /// `list: &frame.local_bookmarks` 改成 `list: &frame.bookmarks`。
    #[test]
    fn the_sidebar_local_column_also_reads_the_local_bookmark_list() {
        let t = crate::theme::MULLION_DARK;
        let ctx = egui::Context::default();
        let mut ui_state = crate::ui::UiState::default();
        let mut frame = PanelFrame {
            remote: PaneState::new(RemotePath::from_bytes(b"/srv".to_vec())),
            local: PaneState::new(RemotePath::from_bytes(b"/home/me".to_vec())),
            bookmarks: Vec::new(),
            local_bookmarks: vec![mullion_store::Bookmark {
                name: "家".into(),
                path: "/home/me".into(),
            }],
            session_bound: true,
            active_column: PanelColumn::default(),
            clip: None,
            find: None,
            find_seq: 0,
        };
        frame.remote.load = Load::Ready;
        frame.local.load = Load::Ready;
        // 侧栏用真实窗口尺寸(同上一条测试)。
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 700.0));
        let mut shapes = Vec::new();
        for _ in 0..3 {
            shapes = ctx
                .run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| {
                        sidebar(
                            ctx,
                            &t,
                            &mut ui_state,
                            7,
                            true,
                            &mut frame,
                            0,
                            &mut false,
                            None,
                            None,
                            None,
                        );
                    },
                )
                .shapes;
        }
        let star = find_text_pos(&shapes, "★").expect("本地目录已收藏,侧栏本地栏该画实心星");
        assert!(
            star.y < screen.center().y,
            "实心星画在了侧栏下半部(远端栏)—— 侧栏本地栏读的不是本地那份列表:y={}",
            star.y
        );
    }

    /// 递归找 `Shape::Vec` 里描边颜色匹配的矩形,返回**它所在那个顶层
    /// `ClippedShape` 的 `clip_rect`**(不是矩形自己的几何)—— 这才是决定
    /// 它实际会不会画出边界的东西:`max_rect` 只是布局预算,`clip_rect`
    /// 才是画的时候真正生效的裁剪范围(`egui-0.30.0` `painter.rs::add`,
    /// 每笔画都记着当时 `self.clip_rect`)。
    fn find_stroke_clip(
        shapes: &[egui::epaint::ClippedShape],
        color: egui::Color32,
    ) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, clip: egui::Rect, color: egui::Color32) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Vec(v) => v.iter().find_map(|s| walk(s, clip, color)),
                egui::Shape::Rect(r) if r.stroke.color == color && r.stroke.width > 0.0 => {
                    Some(clip)
                }
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|cs| walk(&cs.shape, cs.clip_rect, color))
    }

    /// B1:两栏的 `ScrollArea` 必须是两个独立的滚动状态,且各自的视口不越界。
    ///
    /// **嫌疑 1(几何)查证结论:成立**。`content()` 用 `ui.scope_builder(
    /// UiBuilder::new().max_rect(left))` 摆内容,但 egui-0.30 的
    /// `Ui::new_child`(`ui.rs:263`)只是把父 ui 的 `painter`(带着它的
    /// `clip_rect`)原样 `clone()` 过去,`max_rect` 不影响 `clip_rect` 分毫。
    /// 实测(临时探针,已删除)证实:两栏内部任何一笔画记下的 `ClippedShape::
    /// clip_rect` 都是整个 `CentralPanel` 的裁剪范围(跨两栏共享),不是本栏
    /// 矩形。断言借用 `show()` 里已有的聚焦边框(`focused` 时画的
    /// `rect_stroke(ui.max_rect(), ...)`)—— 它的**几何**矩形本来就等于本栏
    /// 矩形(所以拿它当参照不会像 sidebar 那次一样恒真),但它的
    /// `clip_rect` 在没有显式裁剪时会横跨两栏。
    ///
    /// **嫌疑 2(id 撞车)查证结论:不成立(未复现)**。`scroll_id_salt` 的
    /// 最终 id 是 `ui.id().with(salt)`;两个 `scope_builder` 子 ui 的 `ui.id()`
    /// 因为都没显式给 `UiBuilder::id_salt`,退化成同一个 `Id::from("child")`
    /// 常量、算出同一个 `stable_id`(`ui.rs:265,289`,实测证实)——但
    /// `scroll_id_salt(id, generation)` 自己已经把 `"远端"`/`"本地"` 拼进了
    /// salt 字符串,`Id::new(不同字符串)` 本来就不同,`ui.id().with(不同salt)`
    /// 因此依然不同。两栏当前**没有**共享滚动状态。保留这条判据当回归
    /// 守护:它在这次查证里没红,但改回 `scroll_id_salt` 忽略 `id` 的那次
    /// 变异验证里会红(两个 `scope_builder` 的 `ui.id()` 本来就相同,盐再一样
    /// 就真的会撞)。
    ///
    /// 自证会变红(两条各自):
    /// 1. 删掉下面 `content()` 里新增的 `ui.set_clip_rect(...)` —— 裁剪矩形
    ///    断言变红;
    /// 2. `scroll_id_salt` 改成 `format!("files-{generation}")`(忽略 `id`)——
    ///    滚动独立性断言变红。
    #[test]
    fn the_two_columns_get_independent_non_overlapping_scroll_areas() {
        let t = crate::theme::MULLION_DARK;
        let accent = theme::c32(t.accent);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0));

        // --- 嫌疑 1:裁剪矩形不能伸进隔壁栏。 -------------------------
        //
        // 判据比的是**隔壁栏的边界**,不是本栏自己的:F144 之后本栏的
        // `max_rect` 比裁剪区窄 `SP_XS`(内容内缩、裁剪区照旧),拿本栏自己
        // 的几何当上界会把那 4pt 判成越界 —— 而那 4pt 落在两栏之间的 gap
        // 里,一个像素也到不了隔壁栏。这条守的是「串画」,gap 不算串画。
        let clip_within_own_bounds = |active: PanelColumn| -> (egui::Rect, egui::Rect, egui::Rect) {
            let ctx = egui::Context::default();
            annotate::toggle(&ctx);
            let mut frame = PanelFrame {
                remote: PaneState::new(RemotePath::from_bytes(b"/".to_vec())),
                local: PaneState::new(RemotePath::from_bytes(b"/".to_vec())),
                bookmarks: Vec::new(),
                local_bookmarks: Vec::new(),
                session_bound: false,
                active_column: active,
                clip: None,
                find: None,
                find_seq: 0,
            };
            frame.local.entries = vec![entry(b"local-a.txt", EntryKind::File)];
            frame.local.load = Load::Ready;
            frame.remote.entries = vec![entry(b"remote-a.txt", EntryKind::File)];
            frame.remote.load = Load::Ready;
            let mut cols = ColWidths::default();

            let mut out = None;
            for _ in 0..3 {
                out = Some(ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| {
                        content(
                            ctx, &t, 7, true, &mut frame, 0, &mut cols, &mut None, &mut false,
                            None, None,
                        );
                    },
                ));
            }
            let out = out.unwrap();
            let geo = |p: &str| annotate::spot_rect(&ctx, p).expect("这一栏没画");
            // 裁剪区来自**当前聚焦那一栏**的边框(下面 `active` 决定聚焦谁)。
            let clip =
                find_stroke_clip(&out.shapes, accent).expect("聚焦边框没画出来(focused 没生效)");
            (geo("文件面板/本地"), geo("文件面板/远端"), clip)
        };

        let (_, remote_geo, local_clip) = clip_within_own_bounds(PanelColumn::Local);
        assert!(
            local_clip.max.x <= remote_geo.min.x + 0.5,
            "本地栏的裁剪矩形伸进了远端栏,内容会画进右栏: \
             clip.max.x={} 远端栏 min.x={}",
            local_clip.max.x,
            remote_geo.min.x
        );

        let (local_geo, _, remote_clip) = clip_within_own_bounds(PanelColumn::Remote);
        assert!(
            remote_clip.min.x >= local_geo.max.x - 0.5,
            "远端栏的裁剪矩形伸进了本地栏,内容会画进左栏: \
             clip.min.x={} 本地栏 max.x={}",
            remote_clip.min.x,
            local_geo.max.x
        );

        // --- 嫌疑 2:往左栏灌一次滚轮,右栏的行位置不该跟着挪。 --------
        let ctx = egui::Context::default();
        let mut frame = PanelFrame {
            remote: PaneState::new(RemotePath::from_bytes(b"/".to_vec())),
            local: PaneState::new(RemotePath::from_bytes(b"/".to_vec())),
            bookmarks: Vec::new(),
            local_bookmarks: Vec::new(),
            session_bound: false,
            active_column: PanelColumn::Local,
            clip: None,
            find: None,
            find_seq: 0,
        };
        frame.local.entries = (0..200)
            .map(|i| entry(format!("local-{i}.txt").as_bytes(), EntryKind::File))
            .collect();
        frame.local.load = Load::Ready;
        frame.remote.entries = (0..200)
            .map(|i| entry(format!("remote-{i}.txt").as_bytes(), EntryKind::File))
            .collect();
        frame.remote.load = Load::Ready;
        let mut cols = ColWidths::default();

        let text_y = |shapes: &[egui::epaint::ClippedShape], needle: &str| -> f32 {
            find_text_pos(shapes, needle)
                .unwrap_or_else(|| panic!("没找到 {needle}"))
                .y
        };

        // 预热三帧,拿滚动前的基线位置。
        let mut out = None;
        for _ in 0..3 {
            out = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    content(
                        ctx, &t, 7, true, &mut frame, 0, &mut cols, &mut None, &mut false, None,
                        None,
                    );
                },
            ));
        }
        let before = out.unwrap();
        let local_y_before = text_y(&before.shapes, "local-3.txt");
        let remote_y_before = text_y(&before.shapes, "remote-3.txt");

        // 指针悬在本地栏(左半边)上,灌一大股滚轮。
        let scroll_input = egui::RawInput {
            screen_rect: Some(screen),
            events: vec![
                egui::Event::PointerMoved(egui::pos2(50.0, 300.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -600.0),
                    modifiers: egui::Modifiers::default(),
                },
            ],
            ..Default::default()
        };
        let mut out = Some(ctx.run(scroll_input, |ctx| {
            content(
                ctx, &t, 7, true, &mut frame, 0, &mut cols, &mut None, &mut false, None, None,
            );
        }));
        // 再跑两帧,让滚动状态稳定下来(smooth scroll 有插值)。
        for _ in 0..2 {
            out = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    content(
                        ctx, &t, 7, true, &mut frame, 0, &mut cols, &mut None, &mut false, None,
                        None,
                    );
                },
            ));
        }
        let after = out.unwrap();

        assert_ne!(
            find_text_pos(&after.shapes, "local-3.txt").map(|p| p.y),
            Some(local_y_before),
            "本地栏灌了滚轮,`local-3.txt` 的位置却没变 —— 滚动没生效,测试前提不成立"
        );
        let remote_y_after = text_y(&after.shapes, "remote-3.txt");
        assert!(
            (remote_y_after - remote_y_before).abs() < 0.5,
            "只往本地栏灌了滚轮,远端栏的 `remote-3.txt` 却跟着挪了位置 \
             (滚动前 y={remote_y_before} 滚动后 y={remote_y_after})—— \
             两栏共用了同一份滚动状态"
        );
    }

    /// F136/D1:**远端栏**五列恒定存在,不再随宽度收起。窄栏下放不下是靠
    /// 横向滚动条解决的,不是靠把列藏起来 —— 藏起来的那一版会让「属主」
    /// 这类信息在默认侧栏宽下永远看不到。
    ///
    /// (本地栏少一列属主,判据按栏静态,见
    /// `the_local_column_has_no_owner_column_but_the_remote_one_does`。)
    ///
    /// 自证会变红:在 `col_lefts()` 里按总宽过滤掉最后几列。
    #[test]
    fn all_five_columns_are_present_no_matter_how_narrow_the_panel_is() {
        let cols = ColWidths::default();
        let keys: Vec<SortKey> = col_lefts(&cols, PanelColumn::Remote)
            .iter()
            .map(|&(_, k, _, _)| k)
            .collect();
        assert_eq!(
            keys,
            vec![
                SortKey::Name,
                SortKey::Size,
                SortKey::Mtime,
                SortKey::Perm,
                SortKey::Owner
            ],
            "五列的顺序或数量变了 —— 列布局是唯一真值来源,顺序即收起顺序的时代已经结束"
        );
    }

    /// 列坐标必须是**首尾相接、无缝无叠**的累加,而且总宽等于各列之和 ——
    /// `content_w()` 与 `col_lefts()` 一旦对不上,横向滚动的可滚范围就会
    /// 比实际内容短一截,最右边那列永远滚不到。
    ///
    /// 自证会变红:把 `content_w()` 改成漏加 `owner`;或在 `col_lefts()`
    /// 的累加里插一个间距。
    #[test]
    fn column_lefts_are_contiguous_and_sum_to_the_content_width() {
        let cols = ColWidths {
            name: 111.0,
            size: 22.0,
            mtime: 33.0,
            perm: 44.0,
            owner: 55.0,
            order: DEFAULT_ORDER,
        };
        let lay = col_lefts(&cols, PanelColumn::Remote);
        assert_eq!(lay[0].2, 0.0, "第一列必须从 0 起算(相对行左边界)");
        for w in lay.windows(2) {
            let (label, _, left, width) = w[0];
            let (next_label, _, next_left, _) = w[1];
            assert!(
                (left + width - next_left).abs() < 0.01,
                "「{label}」右边界 {} 与「{next_label}」左边界 {next_left} 不相接",
                left + width
            );
        }
        let last = lay[4];
        assert!(
            (last.2 + last.3 - content_w(&cols, PanelColumn::Remote)).abs() < 0.01,
            "最后一列右边界 {} 与 content_w() {} 对不上",
            last.2 + last.3,
            content_w(&cols, PanelColumn::Remote)
        );
    }

    /// D3 的替代守护:列头与行体**画在同一组 x 上**。原来两边各自累加,
    /// 靠一条几何测试守住不许错位;现在坐标同源,几何断言会退化成重言式
    /// —— 所以改成从**真实渲染结果**里取两串文字来比:列头的「大小」标题
    /// 与行里的大小数值必须落在同一列里。
    ///
    /// **不能直接比两个文字中心的 x**:列头左对齐、数值右对齐,中心天生
    /// 不相等。改成比**中心差**——已知列头中心是「`C` 加 `size_left` 加
    /// `SP_XS` 再加 `hw` 的一半」,数值中心是「`C` 加 `size_left` 加
    /// `size_w` 减 `SP_XS` 再减 `vw` 的一半」(`C` 是面板内容区左边界,
    /// 列头与行体共用同一个 `ui`、同一个 `C`,减法里直接消掉,不需要求出
    /// 它的绝对值)。所以「期望差」只剩 `2*SP_XS + (hw+vw)/2 - size_w`,
    /// `hw`/`vw`(两串文字的实际像素宽)用 `ctx.fonts()` 现场量,不写死
    /// 数字——字体度量随平台/字体版本变,硬编码在别的机器上会假红。容差
    /// 1.0pt,只够盖浮点/像素取整的抖动。
    ///
    /// 这条测试的前一版容差是 `±size_w`(整列宽),20px 的错位量不到列宽
    /// 一半,盖不住——**已实测**:见下方两次记录。
    ///
    /// 自证(已实测,不是猜的):给 `header_at()` 的列 rect 临时加一个
    /// 20px 偏移(`egui::pos2(band.left() + left - offset_x + 20.0, ...)`)
    /// → 这条测试 FAIL(中心差偏出 1.0pt 容差,实测偏移量 ≈20pt);还原
    /// 偏移后 PASS。旧的「容差 ±size_w」写法在同样 20px 偏移下量不出来
    /// (复核挖出的问题,190px 左右才会触发旧判据)。
    #[test]
    fn the_size_header_and_the_size_value_land_in_the_same_column() {
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![entry(b"a.txt", EntryKind::File)];
        state.load = Load::Ready;

        let t = crate::theme::MULLION_DARK;
        let ctx = egui::Context::default();
        let mut cols = ColWidths::default();
        let mut out = None;
        for _ in 0..2 {
            out = Some(ctx.run(raw(None), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        &mut state,
                        false,
                        BookmarkView::none(),
                        0,
                        &mut cols,
                        None,
                        None,
                        None,
                    );
                });
            }));
        }
        let out = out.expect("跑了两帧");
        // `entry()` 的 size 是 1024 → `human_size` 印成 "1.0 KB"。
        let head = find_text_pos(&out.shapes, "大小").expect("列头该画出「大小」");
        let value = find_text_pos(&out.shapes, "1.0 KB").expect("行里该画出大小数值");

        // 现场量出两串文字各自的像素宽——字体/字号跟生产代码
        // (`header_at()`/`row()`)完全对应:列头用 11.0 号 `fg_muted`,
        // 数值用 12.0 号 `fg_mid`。
        let hw = ctx
            .fonts(|f| {
                f.layout_no_wrap(
                    "大小".to_string(),
                    egui::FontId::proportional(11.0),
                    theme::c32(t.fg_muted),
                )
            })
            .size()
            .x;
        let vw = ctx
            .fonts(|f| {
                f.layout_no_wrap(
                    "1.0 KB".to_string(),
                    egui::FontId::proportional(12.0),
                    theme::c32(t.fg_mid),
                )
            })
            .size()
            .x;

        let lay = col_lefts(&cols, PanelColumn::Remote);
        let (_, _, _size_left, size_w) = lay[1];
        let expected_diff = 2.0 * crate::ui::metrics::SP_XS + (hw + vw) / 2.0 - size_w;
        let actual_diff = head.x - value.x;
        assert!(
            (actual_diff - expected_diff).abs() < 1.0,
            "列头「大小」与行内数值的中心差 = {actual_diff},期望 {expected_diff}\
             (容差 1.0pt)—— 列头与行体的列坐标分家了"
        );
    }

    /// D2:本地栏的属主列画 `—`,不画 `0:0`。判据是栏别不是 uid ——
    /// 远端真的有 root(uid=0)拥有的文件。
    ///
    /// 自证会变红:把判据从 `column == PanelColumn::Local` 改成 `e.uid == 0`,
    /// 然后这条测试里那个远端 root 文件会画成 `—`。
    #[test]
    fn the_local_column_shows_a_dash_for_owner_but_remote_root_shows_zeros() {
        let none = crate::files::owners::OwnerNames::default();
        assert_eq!(owner_text(PanelColumn::Local, 0, 0, &none), "—");
        assert_eq!(owner_text(PanelColumn::Remote, 0, 0, &none), "0:0");
        assert_eq!(
            owner_text(PanelColumn::Remote, 1000, 1000, &none),
            "1000:1000"
        );
    }

    /// F142:名字查到了就画名字。**本地栏不受影响** —— 它恒画 `—`,哪怕
    /// 那份表里恰好有同号的 uid(本地栏那份表永远是空的,但判据不能依赖
    /// 这一点:靠「表是空的」来保证本地栏画 `—`,哪天两栏共用一份缓存就塌了)。
    ///
    /// 自证会变红:把 `owner_text` 远端分支的 `owners.text(uid, gid)` 换回
    /// `format!("{uid}:{gid}")`,第一条断言拿到 `1000:1000`。
    #[test]
    fn a_remote_owner_shows_its_name_once_getent_has_answered() {
        let mut o = crate::files::owners::OwnerNames::default();
        // 分隔符取生产常量,不抄字面量 —— 抄了的话改分隔符会让这条测试
        // 假红(它要守的是「名字画出来了」,不是分隔符长什么样)。
        let sep = crate::files::owners::SEP;
        o.merge(
            format!("deploy:x:1000:1000::/home/deploy:/bin/sh\n{sep}\ndocker:x:1000:\n").as_bytes(),
        );
        assert_eq!(
            owner_text(PanelColumn::Remote, 1000, 1000, &o),
            "deploy:docker"
        );
        assert_eq!(owner_text(PanelColumn::Local, 1000, 1000, &o), "—");
    }

    /// 质量复核实测:把 `row()` 里权限槽(`lay[3]`)与属主槽(`lay[4]`)
    /// 绘制的内容对调,`files_panel` 全部测试全绿——列坐标测试只比几何
    /// (label/key/left/width),完全不看「谁画在哪个槽位」。用户会在
    /// 「权限」标题下看到 `uid:gid`、在「属主」标题下看到 `rwxr-x---`,
    /// 测试网毫无反应。
    ///
    /// 这条测试直接读渲染出的 `Shape::Text`,断言每个槽位画出来的数据
    /// 文本落在**自己**那个槽位的 x 区间里。顺带把大小、修改时间两个槽位
    /// 也一并锁上——同一类判据,x 区间同样来自 `col_lefts()`,不算超范围。
    ///
    /// entry 特意挑了四个槽位互不相同、不会看混的值:大小 `777 B`、权限
    /// `rwxr-x---`、属主 `1000:33`,彼此没有子串重叠,`find_text_pos` 不会
    /// 找混。
    ///
    /// x 区间来自生产函数 `col_lefts(cols)`——`row()` 自己也调的那份计算,
    /// 测试不重抄坐标(同 `icon_rect()` 的教训)。
    ///
    /// 自证会变红:把 `row()` 里权限槽与属主槽两处绘制的内容对调
    /// (`perm_string(e.mode)` 画进属主槽的 `p.text(...)`、
    /// `owner_text(...)` 画进权限槽的 `p.text(...)`)。
    #[test]
    fn each_optional_column_paints_its_own_data_not_a_neighbors() {
        let t = crate::theme::MULLION_DARK;
        let e = Entry {
            size: 777,
            mode: 0o750,
            uid: 1000,
            gid: 33,
            ..entry(b"f.txt", EntryKind::File)
        };
        let cols = ColWidths::default();
        let width = content_w(&cols, PanelColumn::Remote);
        let ctx = egui::Context::default();
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |ui| {
                    // 显式给 `row()` 一块零边距、宽度已知的矩形——不然
                    // `row_rect` 的实际宽度取决于 egui 默认 `screen_rect` /
                    // `CentralPanel` 默认边距,测试里没法跟 `col_lefts()`
                    // 对上同一个数。手法同生产代码 `content()` 切两栏
                    // (`ui.scope_builder(UiBuilder::new().max_rect(..))`)。
                    let rect =
                        egui::Rect::from_min_size(ui.max_rect().min, egui::vec2(width, ROW_H));
                    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                        row(
                            ui,
                            &t,
                            &e,
                            PanelColumn::Remote,
                            false,
                            &cols,
                            &crate::files::owners::OwnerNames::default(),
                            false,
                        );
                    });
                });
        });

        let lay = col_lefts(&cols, PanelColumn::Remote);
        let expect = [
            (human_size(e.size), lay[1]),
            (mtime_text(e.mtime), lay[2]),
            (perm_string(e.mode), lay[3]),
            (
                owner_text(
                    PanelColumn::Remote,
                    e.uid,
                    e.gid,
                    &crate::files::owners::OwnerNames::default(),
                ),
                lay[4],
            ),
        ];
        for (text, (label, _key, left, w)) in expect {
            let pos = find_text_pos(&out.shapes, &text)
                .unwrap_or_else(|| panic!("没画出「{label}」列该有的文本 {text:?}"));
            assert!(
                pos.x >= left && pos.x <= left + w,
                "「{label}」列的文本 {text:?} 落在 x={},不在自己的区间 [{left},{}] 里\
                 ——画错槽位了",
                pos.x,
                left + w
            );
        }
    }

    /// F131:点一下路径条就该进入编辑态。进不去的话这个功能对用户完全
    /// 不存在(它没有别的入口 —— 没有按钮、没有菜单项)。
    ///
    /// 两帧预热是防御性的,不是必需的:实测过把预热砍到一帧这条测试照样
    /// 绿(这条路径没有 `Area`/`Panel` 首帧 fade_in 那个坑,`CentralPanel`
    /// 直接画)。留着两帧是跟其它同类测试(`clicking_a_bookmark_dispatches_
    /// goto_to_its_path` 等)保持同一手法,不是这里单独需要。
    ///
    /// 自证会变红:把 `show` 里路径条那层 `if hit.clicked()` 分支删掉
    /// (已用「注释掉该分支」实测验证过,见提交记录)。
    #[test]
    fn clicking_the_path_bar_starts_editing_it() {
        let mut state = PaneState::new(mullion_ssh::sftp::RemotePath::from_bytes(
            b"/var/log".to_vec(),
        ));
        state.load = Load::Ready;
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let base = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 500.0),
            )),
            ..Default::default()
        };
        let mut cols = ColWidths::default();
        let mut run = |input: egui::RawInput, state: &mut PaneState| {
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &crate::theme::MULLION_DARK,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        state,
                        true,
                        BookmarkView::none(),
                        0,
                        &mut cols,
                        None,
                        None,
                        None,
                    );
                });
            });
        };
        for t in [0.0_f64, 1.0] {
            run(
                egui::RawInput {
                    time: Some(t),
                    ..base()
                },
                &mut state,
            );
        }
        let rect = ctx
            .read_response(path_label_id("远端"))
            .expect("路径条没有可交互的响应 —— 它点不动")
            .rect;
        let pos = rect.center();
        let m = egui::Modifiers::default();
        run(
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
            &mut state,
        );
        assert_eq!(
            state.path_edit.as_deref(),
            Some("/var/log"),
            "点了路径条却没进入编辑态(或者没把当前目录填进去)"
        );
    }

    /// F201:一进路径编辑态,整条路径默认全选 —— 敲第一个字就把它整条换掉。
    ///
    /// 不全选的话光标停在末尾,用户想换个路径得先按住退格删掉三四十个字符
    /// (这个框的用途几乎全是「整条换掉」,而不是「在中间改一个字」)。
    ///
    /// 判据取**打进去之后缓冲区剩什么**,不是去读 egui 的选区结构:选区是
    /// 实现细节,「敲一个字会不会覆盖掉原文」才是用户看见的事。
    ///
    /// 自证会变红:删掉 `hit.clicked()` 分支里那句 `select_all(..)`。
    #[test]
    fn entering_the_path_editor_selects_the_whole_path_so_typing_replaces_it() {
        let mut state = PaneState::new(mullion_ssh::sftp::RemotePath::from_bytes(
            b"/var/log".to_vec(),
        ));
        state.load = Load::Ready;
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let base = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 500.0),
            )),
            ..Default::default()
        };
        let mut cols = ColWidths::default();
        let mut run = |input: egui::RawInput, state: &mut PaneState| {
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &crate::theme::MULLION_DARK,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        state,
                        true,
                        BookmarkView::none(),
                        0,
                        &mut cols,
                        None,
                        None,
                        None,
                    );
                });
            });
        };
        for t in [0.0_f64, 1.0] {
            run(
                egui::RawInput {
                    time: Some(t),
                    ..base()
                },
                &mut state,
            );
        }
        let pos = ctx
            .read_response(path_label_id("远端"))
            .expect("路径条没有可交互的响应 —— 它点不动")
            .rect
            .center();
        let m = egui::Modifiers::default();
        run(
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
            &mut state,
        );
        assert_eq!(
            state.path_edit.as_deref(),
            Some("/var/log"),
            "前提:得先进得去编辑态"
        );
        // 编辑框这一帧才第一次画出来并拿到焦点;下一帧才收得到键。
        run(
            egui::RawInput {
                time: Some(3.0),
                ..base()
            },
            &mut state,
        );
        run(
            egui::RawInput {
                time: Some(4.0),
                events: vec![egui::Event::Text("~".into())],
                ..base()
            },
            &mut state,
        );
        assert_eq!(
            state.path_edit.as_deref(),
            Some("~"),
            "敲第一个字没把原路径整条替掉 —— 进编辑态时没全选"
        );
    }

    /// F131:退出编辑态**不跳转**是默认;只有回车才跳。反过来的话
    /// (失焦即提交)用户点别处就会被莫名其妙带走。
    ///
    /// 这条只测状态机本身(`finish_path_edit`),不驱动 egui —— 回车/Esc
    /// 在 egui 里都表现为 `lost_focus`,区分靠的是当帧有没有 Enter 键事件。
    #[test]
    fn leaving_the_path_editor_without_enter_discards_the_input() {
        let mut state = PaneState::new(mullion_ssh::sftp::RemotePath::from_bytes(
            b"/var/log".to_vec(),
        ));
        state.path_edit = Some("/etc".into());
        assert_eq!(finish_path_edit(&mut state, false), None);
        assert!(state.path_edit.is_none(), "退出编辑态时缓冲没清");

        state.path_edit = Some("/etc".into());
        assert_eq!(
            finish_path_edit(&mut state, true),
            Some(FileAction::GotoInput("/etc".into()))
        );
        assert!(state.path_edit.is_none());
    }

    /// F131:质量复核实测出的真 bug ——如果渲染那侧每帧都无条件
    /// `request_focus()`,两栏各自发现自己没焦点就抢回去,先进编辑态的
    /// 那栏永远抢不到 `lost_focus()`,永久退不出编辑态。这条测出的是
    /// 「后进编辑态的一栏能把先进的那栏挤出去」——两栏互斥只应该靠
    /// 「egui 键盘焦点唯一」自然发生,不需要面板代码额外判断另一栏。
    ///
    /// 自证会变红:把 `show` 里编辑态分支**整段**还原成 Task 6 最初那版
    /// (`if !resp.has_focus() { resp.request_focus(); }` 每帧无条件抢焦点、
    /// 收口条件只有 `resp.lost_focus()`,没有 `clicked_elsewhere()`)——
    /// 已实测:两栏各自每帧抢焦点,而**后画的那栏(`content()` 里远端画在
    /// 本地之后)每帧都能把焦点抢回来**,`frame.remote.path_edit` 永远退不出
    /// `Some`,断言会红(实测报错:`实际却还留在: Some("/var/log")`)。
    ///
    /// **只单独还原 `request_focus()` 那一句、留着 `clicked_elsewhere()`
    /// 不动,验证不出这条 bug**——已实测确认:那种局部还原下测试仍然绿,
    /// 因为点本地栏路径条这一下本身也会让远端栏的 `clicked_elsewhere()`
    /// 判真,把它顶出编辑态,盖住了焦点互抢那条独立的坑。真正会暴露这条
    /// bug 的是「不点任何东西、纯靠重复渲染」的场景(两栏都已经在编辑态时,
    /// 每帧都无条件 `request_focus()` 会让双方永远抢不出胜负),但那种
    /// 构造方式脱离了用户真实操作路径,没有采用;这里改用「整段代码
    /// 还原回 Task 6 最初版本」作为变异验证,因为这正是质量复核实际测出、
    /// 也是这次要修的那个真实回归。
    #[test]
    fn entering_edit_mode_in_one_column_evicts_the_other_columns_editor() {
        let t = crate::theme::MULLION_DARK;
        let mut frame = PanelFrame {
            remote: PaneState::new(RemotePath::from_bytes(b"/var/log".to_vec())),
            local: PaneState::new(RemotePath::from_bytes(b"/home/u".to_vec())),
            bookmarks: Vec::new(),
            local_bookmarks: Vec::new(),
            session_bound: false,
            active_column: PanelColumn::default(),
            clip: None,
            find: None,
            find_seq: 0,
        };
        frame.remote.load = Load::Ready;
        frame.local.load = Load::Ready;

        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let base = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 600.0),
            )),
            ..Default::default()
        };
        let mut cols = ColWidths::default();
        let mut run = |input: egui::RawInput, frame: &mut PanelFrame| {
            let _ = ctx.run(input, |ctx| {
                content(
                    ctx, &t, 1, false, frame, 0, &mut cols, &mut None, &mut false, None, None,
                );
            });
        };
        let mut clock = 0.0_f64;
        let mut tick = || {
            clock += 1.0;
            clock
        };
        for _ in 0..2 {
            run(
                egui::RawInput {
                    time: Some(tick()),
                    ..base()
                },
                &mut frame,
            );
        }

        let m = egui::Modifiers::default();
        let click_at = |pos: egui::Pos2| {
            vec![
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
            ]
        };

        // 远端栏先点进编辑态。
        let remote_pos = ctx
            .read_response(path_label_id("远端"))
            .expect("远端路径条没有可交互的响应")
            .rect
            .center();
        run(
            egui::RawInput {
                time: Some(tick()),
                events: click_at(remote_pos),
                ..base()
            },
            &mut frame,
        );
        assert_eq!(
            frame.remote.path_edit.as_deref(),
            Some("/var/log"),
            "前提不成立:远端栏没能先进入编辑态"
        );

        // 再跑一帧,让远端栏的 `TextEdit` 真的拿到键盘焦点(焦点请求发生在
        // 点击那一帧,widget 要到下一帧渲染时才会体现 `has_focus()`)。
        run(
            egui::RawInput {
                time: Some(tick()),
                ..base()
            },
            &mut frame,
        );

        // 本地栏也点进编辑态。
        let local_pos = ctx
            .read_response(path_label_id("本地"))
            .expect("本地路径条没有可交互的响应")
            .rect
            .center();
        run(
            egui::RawInput {
                time: Some(tick()),
                events: click_at(local_pos),
                ..base()
            },
            &mut frame,
        );
        assert_eq!(
            frame.local.path_edit.as_deref(),
            Some("/home/u"),
            "前提不成立:本地栏没能也进入编辑态"
        );

        // 再多跑几帧,让远端栏因为焦点被本地栏抢走而 `lost_focus()`、
        // 自己退出编辑态 —— 不需要任何「另一栏进editing就清掉这栏」的
        // 显式判断,纯靠 egui 焦点唯一自然发生。
        for _ in 0..3 {
            run(
                egui::RawInput {
                    time: Some(tick()),
                    ..base()
                },
                &mut frame,
            );
        }

        assert_eq!(
            frame.remote.path_edit, None,
            "本地栏进了编辑态之后,远端栏该因为失去焦点自动退出编辑态,\
             实际却还留在: {:?}",
            frame.remote.path_edit
        );
    }

    /// F131:质量复核实测出的真 bug —— `Label` 的响应矩形按**文字实际
    /// 宽度**分配,`cwd == "/"` 时那个矩形只有几像素宽,路径条右侧一大片
    /// 看着像能点的空白其实点不动。而这是这个功能唯一的入口(没有按钮、
    /// 没有菜单项),命中区域小等于功能不存在。
    ///
    /// 自证会变红:把 `show` 里 `ui.interact(row_rect, ...)` 的 `row_rect`
    /// 换回 `label.rect`(Task 6 最初那版写法)。
    #[test]
    fn a_short_path_still_has_a_wide_clickable_area() {
        let mut state = PaneState::new(mullion_ssh::sftp::RemotePath::from_bytes(b"/".to_vec()));
        state.load = Load::Ready;
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let base = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 500.0),
            )),
            ..Default::default()
        };
        let mut cols = ColWidths::default();
        let mut run = |input: egui::RawInput, state: &mut PaneState| {
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &crate::theme::MULLION_DARK,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        state,
                        true,
                        BookmarkView::none(),
                        0,
                        &mut cols,
                        None,
                        None,
                        None,
                    );
                });
            });
        };
        for t in [0.0_f64, 1.0] {
            run(
                egui::RawInput {
                    time: Some(t),
                    ..base()
                },
                &mut state,
            );
        }
        let rect = ctx
            .read_response(path_label_id("远端"))
            .expect("路径条没有可交互的响应")
            .rect;
        // 点 rect 左边界往右 150px 处 —— 路径只有一个字符时,按文字宽度
        // 算的命中区域必然覆盖不到这里。
        let pos = egui::pos2(rect.left() + 150.0, rect.center().y);
        let m = egui::Modifiers::default();
        run(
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
            &mut state,
        );
        assert_eq!(
            state.path_edit.as_deref(),
            Some("/"),
            "点路径条右侧的空白处没能进入编辑态,命中区域太窄:{rect:?}"
        );
    }

    /// D2:列宽是**外部状态**,不是每帧现造的 —— 造在 `show()` 内部的话
    /// 拖出来的宽度下一帧就被冲掉,拖拽功能会以「拖得动、松手弹回」的形式
    /// 安静失效。判据:同一份 `ColWidths` 改了之后,画出来的列位置跟着变。
    ///
    /// 自证会变红:把 `show()` 里的 `cols` 参数忽略掉、改回内部
    /// `ColWidths::default()`。
    #[test]
    fn the_column_widths_come_from_the_caller_not_from_a_fresh_default() {
        let t = crate::theme::MULLION_DARK;
        let render = |cols: &mut ColWidths| {
            let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
            state.entries = vec![entry(b"a.txt", EntryKind::File)];
            state.load = Load::Ready;
            let ctx = egui::Context::default();
            let mut out = None;
            for _ in 0..2 {
                out = Some(ctx.run(raw(None), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        show(
                            ui,
                            &t,
                            "远端",
                            1,
                            PanelColumn::Remote,
                            &mut state,
                            false,
                            BookmarkView::none(),
                            0,
                            cols,
                            None,
                            None,
                            None,
                        );
                    });
                }));
            }
            find_text_pos(&out.expect("跑了两帧").shapes, "1.0 KB")
                .expect("行里该画出大小数值")
                .x
        };

        let mut narrow = ColWidths::default();
        let mut wide = ColWidths {
            name: ColWidths::default().name + 120.0,
            ..ColWidths::default()
        };
        let x_narrow = render(&mut narrow);
        let x_wide = render(&mut wide);
        assert!(
            (x_wide - x_narrow - 120.0).abs() < 1.0,
            "名称列加宽 120 之后,大小数值应该右移 120(实际 {x_narrow} → {x_wide})\
             —— 列宽没有从调用方读进来"
        );
    }

    /// 列头换位的纯逻辑:挪到目标列的位置,其余顺势让位;落点按横坐标判。
    #[test]
    fn move_column_inserts_at_the_target_and_drop_target_follows_x() {
        let mut o = DEFAULT_ORDER;
        move_column(&mut o, SortKey::Owner, SortKey::Size);
        assert_eq!(
            o,
            [SortKey::Owner, SortKey::Size, SortKey::Mtime, SortKey::Perm]
        );
        move_column(&mut o, SortKey::Owner, SortKey::Perm);
        assert_eq!(
            o,
            [SortKey::Size, SortKey::Mtime, SortKey::Perm, SortKey::Owner]
        );
        let cols = ColWidths::default();
        let lay = col_lefts(&cols, PanelColumn::Remote);
        assert_eq!(
            drop_target(&lay, 1.0),
            Some(SortKey::Size),
            "名称列上取首个可换位列"
        );
        assert_eq!(
            drop_target(&lay, 1e6),
            Some(SortKey::Owner),
            "超出最右取末列"
        );
        let mut c2 = cols;
        c2.order = [SortKey::Perm, SortKey::Size, SortKey::Mtime, SortKey::Owner];
        let keys: Vec<_> = col_lefts(&c2, PanelColumn::Remote)
            .iter()
            .map(|c| c.1)
            .collect();
        assert_eq!(
            keys,
            [
                SortKey::Name,
                SortKey::Perm,
                SortKey::Size,
                SortKey::Mtime,
                SortKey::Owner
            ]
        );
        let local: Vec<_> = col_lefts(&c2, PanelColumn::Local)
            .iter()
            .map(|c| c.1)
            .collect();
        assert!(!local.contains(&SortKey::Owner), "本地栏仍无属主列");
    }

    /// 按住列头不动拖到另一列上松手 → 两列换位;名称列拖不动。
    ///
    /// 自证会变红:去掉 `header_at` 末尾的 `move_column`,或把列头改回
    /// `Sense::click()`。
    #[test]
    fn dragging_a_header_onto_another_column_reorders_them() {
        let t = crate::theme::MULLION_DARK;
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![entry(b"a.txt", EntryKind::File)];
        state.load = Load::Ready;
        let mut cols = ColWidths::default();
        let ctx = egui::Context::default();
        let render = |input: egui::RawInput, state: &mut PaneState, cols: &mut ColWidths| {
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        state,
                        false,
                        BookmarkView::none(),
                        0,
                        cols,
                        None,
                        None,
                        None,
                    );
                });
            })
        };
        annotate::toggle(&ctx);
        let _ = render(raw(None), &mut state, &mut cols);
        let _ = render(raw(None), &mut state, &mut cols);
        let perm = annotate::spot_rect(&ctx, "文件面板/远端/列头/权限").expect("权限列头");
        let size = annotate::spot_rect(&ctx, "文件面板/远端/列头/大小").expect("大小列头");
        let y = perm.center().y;
        let from = perm.center();
        let to = egui::pos2(size.center().x, y);
        let _ = render(press(from, 1.0, true), &mut state, &mut cols);
        let _ = render(
            moved(egui::pos2((from.x + to.x) * 0.5, y), 1.1),
            &mut state,
            &mut cols,
        );
        let _ = render(moved(to, 1.2), &mut state, &mut cols);
        let _ = render(press(to, 1.3, false), &mut state, &mut cols);
        assert_eq!(
            cols.order,
            [SortKey::Perm, SortKey::Size, SortKey::Mtime, SortKey::Owner],
            "权限列头拖到大小列上,该换到大小前面"
        );
    }

    /// F135:拖列边界只改**被拖的那一列**,右边的列整体平移。
    /// 不做「向右借宽度」那种此消彼长的语义 —— 总宽本来就允许超出视口
    /// (有横向滚动兜着),没有守恒的必要,而守恒会让「我只想加宽名称列」
    /// 变成「顺手把修改时间列挤没了」。
    ///
    /// 自证会变红:把 `col_w_mut(cols, i)` 换成固定改 `cols.name`;
    /// 或者在改宽度时顺手把下一列减掉同样的量。
    ///
    /// **拖的是「大小」列的右边界,不是「名称」列的** —— 这不是随手选的:
    /// 如果拖名称列(下标 0)去验证「换成固定改 `cols.name`」这条自证,
    /// 硬编码目标(`cols.name`)和真实目标(下标 0 对应的也是 `cols.name`)
    /// 恰好重合,测试测不出任何区别(已实测:把 `col_w_mut` 硬编码成
    /// `cols.name` 后,若这条测试改拖名称列,`before.size == after.size`
    /// 与 `before.name < after.name` 两条断言照样全部通过,测试恒绿)。
    /// 换成拖中间的「大小」列(下标 1),硬编码就会显形:
    /// `cols.size` 不会变,`cols.name` 却会跟着动。
    #[test]
    fn dragging_a_column_edge_only_widens_that_column() {
        let t = crate::theme::MULLION_DARK;
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![entry(b"a.txt", EntryKind::File)];
        state.load = Load::Ready;
        let mut cols = ColWidths::default();
        let before = cols;
        let ctx = egui::Context::default();
        let render = |input: egui::RawInput, state: &mut PaneState, cols: &mut ColWidths| {
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        state,
                        false,
                        BookmarkView::none(),
                        0,
                        cols,
                        None,
                        None,
                        None,
                    );
                });
            })
        };
        // 标注模式开着才能读回 `annotate::mark` 登记的矩形(`spot_rect`
        // 文档里写明「前提:标注模式必须开着」)。这是拿列边界精确坐标
        // **唯一不靠猜字形宽度**的路子 —— 早先按「标题文字中心 - 半个
        // 猜测宽度」反推 edge_x 的写法在 CJK 字形下算出来的偏移和真实
        // 边界差了 9px,直接落在 6pt 热区外,测试假红了一版,现改用
        // `header_at()` 里为列头登记的同一份矩形。
        annotate::toggle(&ctx);
        // 两帧稳定布局。列头的登记矩形右边界就是「大小」列的右边界
        // (它跟「修改时间」列之间那道热区的中心)。
        let _ = render(raw(None), &mut state, &mut cols);
        let _ = render(raw(None), &mut state, &mut cols);
        let size_head = annotate::spot_rect(&ctx, "文件面板/远端/列头/大小")
            .expect("该登记出列头「大小」的矩形");
        let head_y = size_head.center().y;
        let edge_x = size_head.right();

        // 按下 → 拖到右边 +60 → 松手。egui 要指针移动超过阈值才判成拖,
        // 中间多灌一帧。
        let _ = render(
            press(egui::pos2(edge_x, head_y), 1.0, true),
            &mut state,
            &mut cols,
        );
        let _ = render(
            moved(egui::pos2(edge_x + 30.0, head_y), 1.1),
            &mut state,
            &mut cols,
        );
        let _ = render(
            moved(egui::pos2(edge_x + 60.0, head_y), 1.2),
            &mut state,
            &mut cols,
        );
        let _ = render(
            press(egui::pos2(edge_x + 60.0, head_y), 1.3, false),
            &mut state,
            &mut cols,
        );

        assert!(
            cols.size > before.size + 40.0,
            "拖了大小列右边界 +60,宽度却只从 {} 变成 {} —— 拖拽没接上",
            before.size,
            cols.size
        );
        assert_eq!(
            (cols.name, cols.mtime, cols.perm, cols.owner),
            (before.name, before.mtime, before.perm, before.owner),
            "拖大小列把别的列宽也改了"
        );
    }

    /// F135:再怎么往左拖也不能把列拖没 —— 宽度为 0 的列点不中、拖不回来,
    /// 用户会以为这一列被永久删掉了。
    ///
    /// 走跟上一条测试同样的真实拖拽路径(而不是直接调
    /// `.clamp(col_min(i), COL_MAX)` 再断言结果满足这个 clamp 本身的语义 ——
    /// 那测的是标准库 `f32::clamp`,不是生产代码,对生产代码里的 clamp
    /// 删不删都恒绿。这里把名称列右边界往左狠拖几千 px,断言真实拖拽路径
    /// 产出的宽度落在最小值以上。
    ///
    /// 自证(已实测):把 `header_at()` 里的
    /// `.clamp(col_min(i), COL_MAX)` 去掉 → 本条测试变红。**实情**:去掉
    /// clamp 时,先炸的是 egui 自己在 `ui.rs:908` 的
    /// `assertion failed: 0.0 <= width`(宽度被拖成负数,egui 内部对负宽度
    /// 有断言)——不是本测试下面那几条 `assert!` 先失败。红是真红,但红法
    /// 跟字面上看到的 panic 位置对不上,免得后人看见 egui 内部 panic 以为
    /// 是这条测试写坏了。
    #[test]
    fn a_column_cannot_be_dragged_below_its_minimum() {
        let t = crate::theme::MULLION_DARK;
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![entry(b"a.txt", EntryKind::File)];
        state.load = Load::Ready;
        let mut cols = ColWidths::default();
        let ctx = egui::Context::default();
        let render = |input: egui::RawInput, state: &mut PaneState, cols: &mut ColWidths| {
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        state,
                        false,
                        BookmarkView::none(),
                        0,
                        cols,
                        None,
                        None,
                        None,
                    );
                });
            })
        };
        annotate::toggle(&ctx);
        let _ = render(raw(None), &mut state, &mut cols);
        let _ = render(raw(None), &mut state, &mut cols);
        let name_head = annotate::spot_rect(&ctx, "文件面板/远端/列头/名称")
            .expect("该登记出列头「名称」的矩形");
        let head_y = name_head.center().y;
        let edge_x = name_head.right();

        // 按下 → 分两帧把指针拖到远超最小宽度的左边 → 松手。
        let _ = render(
            press(egui::pos2(edge_x, head_y), 1.0, true),
            &mut state,
            &mut cols,
        );
        let _ = render(
            moved(egui::pos2(edge_x - 500.0, head_y), 1.1),
            &mut state,
            &mut cols,
        );
        let _ = render(
            moved(egui::pos2(edge_x - 5000.0, head_y), 1.2),
            &mut state,
            &mut cols,
        );
        let _ = render(
            press(egui::pos2(edge_x - 5000.0, head_y), 1.3, false),
            &mut state,
            &mut cols,
        );

        assert!(
            cols.name >= col_min(0),
            "名称列被拖到了 {},低于最小宽度 {}(第 0 列)",
            cols.name,
            col_min(0)
        );
        assert!(
            cols.name > 0.0,
            "名称列宽度是 {},拖没了 —— 用户点不中也拖不回来",
            cols.name
        );
    }

    /// F135:再怎么往右拖也不能让列无限变宽 —— 拖到几千 px 会让横向滚动条
    /// 退化成一条几乎抓不住的细线(见 `COL_MAX` 定义处的注释),必须有上限。
    ///
    /// 跟 `a_column_cannot_be_dragged_below_its_minimum` 对称:走同一条真实
    /// 拖拽路径(而不是直接断言 `f32::clamp` 自身的语义),把名称列右边界
    /// 往右狠拖几千 px,断言真实拖拽路径产出的宽度落在 `COL_MAX` 以内。
    /// 这条测试目前是唯一守 `COL_MAX` 上界的测试 —— 在它加入之前,把
    /// `.clamp(col_min(i), COL_MAX)` 换成 `.max(col_min(i))`(只留下界,
    /// 丢掉上界)不会让当时已有的任何一条测试变红。
    ///
    /// 自证(已实测):把 `header_at()` 里的 `.clamp(col_min(i), COL_MAX)`
    /// 换成 `.max(col_min(i))` → 本条测试变红(`cols.name` 被拖到几千,
    /// 远超 `COL_MAX` 的 800.0),而 `a_column_cannot_be_dragged_below_its_minimum`
    /// 仍然绿 —— 因为 `.max(col_min(i))` 照样卡住下界,只是丢了上界。
    #[test]
    fn a_column_cannot_be_dragged_past_its_maximum() {
        let t = crate::theme::MULLION_DARK;
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![entry(b"a.txt", EntryKind::File)];
        state.load = Load::Ready;
        let mut cols = ColWidths::default();
        let before = cols;
        let ctx = egui::Context::default();
        let render = |input: egui::RawInput, state: &mut PaneState, cols: &mut ColWidths| {
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        state,
                        false,
                        BookmarkView::none(),
                        0,
                        cols,
                        None,
                        None,
                        None,
                    );
                });
            })
        };
        annotate::toggle(&ctx);
        let _ = render(raw(None), &mut state, &mut cols);
        let _ = render(raw(None), &mut state, &mut cols);
        let name_head = annotate::spot_rect(&ctx, "文件面板/远端/列头/名称")
            .expect("该登记出列头「名称」的矩形");
        let head_y = name_head.center().y;
        let edge_x = name_head.right();

        // 按下 → 分两帧把指针拖到远超上限宽度的右边 → 松手。
        let _ = render(
            press(egui::pos2(edge_x, head_y), 1.0, true),
            &mut state,
            &mut cols,
        );
        let _ = render(
            moved(egui::pos2(edge_x + 500.0, head_y), 1.1),
            &mut state,
            &mut cols,
        );
        let _ = render(
            moved(egui::pos2(edge_x + 5000.0, head_y), 1.2),
            &mut state,
            &mut cols,
        );
        let _ = render(
            press(egui::pos2(edge_x + 5000.0, head_y), 1.3, false),
            &mut state,
            &mut cols,
        );

        assert!(
            cols.name <= COL_MAX,
            "名称列被拖到了 {},超过上限 {}",
            cols.name,
            COL_MAX
        );
        assert!(
            cols.name > before.name,
            "名称列宽度是 {},跟拖之前的 {} 相比没有变化 —— 拖拽没接上",
            cols.name,
            before.name
        );
    }

    /// 拖拽热区不能把整列的排序点击吃掉 —— 点列头**中心**必须照旧改排序。
    ///
    /// **自证(已实测,不是「把 HANDLE_W 改成整列宽」这么简单)**:egui-0.30
    /// 的命中测试按 `Sense` 分组独立算(`hit_test.rs` `hit_test_on_close`:
    /// `hit_click` 只在 `sense.click` 的部件里找,`hit_drag` 只在
    /// `sense.drag` 的部件里找,互不竞争)。热区是纯 `Sense::drag()`,不带
    /// `click`,所以单纯把 `HANDLE_W` 从 6pt 改成整列宽 **测不出这条测试的
    /// 红**(已实测三种改法,`clicking_the_middle_of_a_header_still_sorts`
    /// 全绿;倒是会把 `dragging_a_column_edge_only_widens_that_column` 测
    /// 红 —— 拖满整列宽后相邻热区会在共享边界重叠,判归哪一列变得有歧义)。
    /// 真正会让本条变红的改法(已实测):热区的 `Sense::drag()` 换成
    /// `Sense::click_and_drag()`、宽度改成整列宽、**且**把这段热区循环挪到
    /// 列体循环**之后**注册(三处同时改,单独改任何一处都不够)。
    #[test]
    fn clicking_the_middle_of_a_header_still_sorts() {
        let t = crate::theme::MULLION_DARK;
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![entry(b"a.txt", EntryKind::File)];
        state.load = Load::Ready;
        let before = state.sort_key;
        let mut cols = ColWidths::default();
        let ctx = egui::Context::default();
        let render = |input: egui::RawInput, state: &mut PaneState, cols: &mut ColWidths| {
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        state,
                        false,
                        BookmarkView::none(),
                        0,
                        cols,
                        None,
                        None,
                        None,
                    );
                });
            })
        };
        let _ = render(raw(None), &mut state, &mut cols);
        let out = render(raw(None), &mut state, &mut cols);
        let pos = find_text_pos(&out.shapes, "修改时间").expect("该画出列头「修改时间」");
        let _ = render(press(pos, 1.0, true), &mut state, &mut cols);
        let _ = render(press(pos, 1.1, false), &mut state, &mut cols);
        assert_ne!(
            state.sort_key, before,
            "点了「修改时间」列头中心,排序键却没变 —— 拖拽热区把整列的点击吃掉了"
        );
        assert_eq!(state.sort_key, SortKey::Mtime);
    }

    /// F135:守的是**热区注册顺序**这条不变量。热区若挂在列体循环之后
    /// (跟 `header_at()` 开头那条「必须先于列体注册」的注释反过来),
    /// 边界那 6pt 上的按下会被列体的点击吃掉 —— 结果排序和缩放**两边都不
    /// 响应**:egui `hit_test.rs` 的 `hit_test_on_close` 对同一个点同时命中
    /// 一个纯 click 部件和一个纯 drag 部件时,谁在「上面」(在 `close` 列表
    /// 里排得靠后 = 更晚注册)谁赢;drag 在上且是纯 drag(不带 click)时,
    /// 直接把 click 结果吃成 `None`,不会退回给下面那个 click 部件
    /// (`hit_test.rs` `(Some(hit_click), Some(hit_drag))` 分支,
    /// `click_is_on_top_of_drag` 为假的那一路)。
    ///
    /// 落点必须**正好在边界 x 上**(不是边界 ±几 pt 的某个安全距离),
    /// 而且**原地按下—松开、不移动**——这样才会真正撞上「同一个点被两种
    /// sense 同时命中」的分支,跟 `clicking_the_middle_of_a_header_still_sorts`
    /// (落点在列中央,离任何热区都远)测的是两码事。
    ///
    /// 自证(已实测):把这段热区循环整体挪到列体循环**之后**
    /// (`header_at()` 里两个 `for` 循环互换顺序,其余都不动)→ 本条测试
    /// 变红,`assert_ne!(state.sort_key, before, ...)` 失败,
    /// `state.sort_key` 停在初始值 `Name` 不动(被挪到后面的列体循环没抢到
    /// 这次点击,`clicking_the_middle_of_a_header_still_sorts` 仍然
    /// 保持绿,因为它的落点在列中央,不落在这条不变量守的边界点上)。
    #[test]
    fn pressing_exactly_on_a_column_edge_still_sorts() {
        let t = crate::theme::MULLION_DARK;
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![entry(b"a.txt", EntryKind::File)];
        state.load = Load::Ready;
        let before = state.sort_key;
        let mut cols = ColWidths::default();
        let ctx = egui::Context::default();
        let render = |input: egui::RawInput, state: &mut PaneState, cols: &mut ColWidths| {
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        state,
                        false,
                        BookmarkView::none(),
                        0,
                        cols,
                        None,
                        None,
                        None,
                    );
                });
            })
        };
        annotate::toggle(&ctx);
        let _ = render(raw(None), &mut state, &mut cols);
        let _ = render(raw(None), &mut state, &mut cols);
        let size_head = annotate::spot_rect(&ctx, "文件面板/远端/列头/大小")
            .expect("该登记出列头「大小」的矩形");
        let head_y = size_head.center().y;
        // 边界 x 本身 —— 不留安全距离,故意踩在「大小」右边界 =
        // 「修改时间」左边界这条共享线上。
        let edge_x = size_head.right();

        // 原地按下—松开,不经过任何 `moved` 帧:egui 判定「没有越过拖拽
        // 阈值」,是货真价实的一次点击尝试,不是拖拽。
        let _ = render(
            press(egui::pos2(edge_x, head_y), 1.0, true),
            &mut state,
            &mut cols,
        );
        let _ = render(
            press(egui::pos2(edge_x, head_y), 1.1, false),
            &mut state,
            &mut cols,
        );

        assert_ne!(
            state.sort_key, before,
            "在「大小/修改时间」分界线上原地按下—松开,排序键却没变 —— \
             热区注册顺序反了,把这一下的点击吃掉了"
        );
        assert_eq!(state.sort_key, SortKey::Mtime);
    }

    /// F147:**每一列**都排得动,**两栏**都排得动。用户报「大小和修改时间
    /// 不能排序」,这条把整个矩阵一次锁死 —— 之前只有「修改时间」中心
    /// (`clicking_the_middle_of_a_header_still_sorts`)和「大小/修改时间」
    /// 分界线(`pressing_exactly_on_a_column_edge_still_sorts`)两个点被守着,
    /// 而且都只在远端栏。
    ///
    /// 列的清单**取自生产函数** `col_lefts()`,不在测试里另抄一份:以后再
    /// 加列会自动进入覆盖,本地栏少一列属主也自动对上(F146)。
    ///
    /// 每一列开测前先把 `sort_key` 拨到**别的**列上,于是判据统一成
    /// 「首点 → 该列 + 升序,再点 → 降序」,不用为「名称列初始就是当前列」
    /// 单开一条分支。
    ///
    /// 自证(已实测):把 `header_at()` 里 `if resp.clicked() { hit = Some(key) }`
    /// 改成 `if resp.clicked() && key == SortKey::Name`,本条变红,报
    /// 「远端栏点了列头「大小」,排序没切到这一列的升序」。
    #[test]
    fn every_column_header_sorts_in_both_panes() {
        let t = crate::theme::MULLION_DARK;
        for (id, column) in [("远端", PanelColumn::Remote), ("本地", PanelColumn::Local)] {
            for (label, key, _, _) in col_lefts(&ColWidths::default(), column) {
                let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
                state.entries = vec![entry(b"a.txt", EntryKind::File)];
                state.load = Load::Ready;
                // 拨到「别的列」:测名称列时用权限列打底,其余一律用名称列。
                state.sort_key = if key == SortKey::Name {
                    SortKey::Perm
                } else {
                    SortKey::Name
                };
                state.sort_dir = crate::files::SortDir::Asc;
                let mut cols = ColWidths::default();
                let ctx = egui::Context::default();
                let render = |input: egui::RawInput, state: &mut PaneState, c: &mut ColWidths| {
                    ctx.run(input, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            show(
                                ui,
                                &t,
                                id,
                                1,
                                column,
                                state,
                                false,
                                BookmarkView::none(),
                                0,
                                c,
                                None,
                                None,
                                None,
                            );
                        });
                    })
                };
                annotate::toggle(&ctx);
                // 两帧预热:列头矩形要等占位横带定下来之后才登记得出。
                let _ = render(raw(None), &mut state, &mut cols);
                let _ = render(raw(None), &mut state, &mut cols);
                let head = annotate::spot_rect(&ctx, &format!("文件面板/{id}/列头/{label}"))
                    .unwrap_or_else(|| panic!("{id}栏没登记出列头「{label}」的矩形"));
                let pos = head.center();

                let _ = render(press(pos, 1.0, true), &mut state, &mut cols);
                let _ = render(press(pos, 1.1, false), &mut state, &mut cols);
                assert_eq!(
                    (state.sort_key, state.sort_dir),
                    (key, crate::files::SortDir::Asc),
                    "{id}栏点了列头「{label}」,排序没切到这一列的升序"
                );

                let _ = render(press(pos, 2.0, true), &mut state, &mut cols);
                let _ = render(press(pos, 2.1, false), &mut state, &mut cols);
                assert_eq!(
                    (state.sort_key, state.sort_dir),
                    (key, crate::files::SortDir::Desc),
                    "{id}栏再点一次列头「{label}」,方向没翻成降序"
                );
            }
        }
    }

    /// 渲染一次远端栏的列头,返回这一帧的 shapes。排序状态由调用方给。
    fn header_shapes(
        cols: &ColWidths,
        key: SortKey,
        dir: crate::files::SortDir,
    ) -> Vec<egui::epaint::ClippedShape> {
        let t = crate::theme::MULLION_DARK;
        let mut state = PaneState::new(RemotePath::from_bytes(b"/x".to_vec()));
        state.entries = vec![entry(b"a.txt", EntryKind::File)];
        state.load = Load::Ready;
        state.sort_key = key;
        state.sort_dir = dir;
        let mut cols = *cols;
        let ctx = egui::Context::default();
        let mut render = || {
            ctx.run(raw(None), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        &mut state,
                        false,
                        BookmarkView::none(),
                        0,
                        &mut cols,
                        None,
                        None,
                        None,
                    );
                });
            })
        };
        // 两帧:列头要等占位横带定下来之后才画得出正确位置。
        let _ = render();
        render().shapes
    }

    /// F147:排序标识画在**列尾**,不是跟在标题后面。
    ///
    /// 判据是「标识**右边界**贴着列的右边界、只留一格 `SP_XS`」,不是
    /// 「标识 x > 标题 x」—— 后者在拼接版里也成立(标识本来就跟在标题
    /// 右边),那样的判据抓不住这次改动。用边界不用中心点:拿中心点判要
    /// 先猜字宽,猜出来的阈值不算判据。
    ///
    /// 列的 x 区间从**标题的左边界反推**(标题左 = 列左 + `SP_XS`),
    /// 不在测试里另算一份横带起点 —— 横带的绝对位置取决于 `CentralPanel`
    /// 的默认边距,那是测试算不准的东西。
    ///
    /// 自证会变红:把两处 `painter.text` 换回一处
    /// `elide(&format!("{label}{mark}"), ..)`,标识跟着标题回到列首。
    #[test]
    fn the_sort_marker_sits_at_the_far_end_of_the_column() {
        let cols = ColWidths::default();
        let shapes = header_shapes(&cols, SortKey::Size, crate::files::SortDir::Asc);
        let marker = find_text_rect(&shapes, "▲").expect("升序该画出「▲」");
        let title = find_text_rect(&shapes, "大小").expect("该画出列头「大小」");

        // 列宽取生产布局那一份,不抄常量。
        let pad = crate::ui::metrics::SP_XS;
        let (_, _, _, w) = col_lefts(&cols, PanelColumn::Remote)[1];
        let col_right = title.left() - pad + w;

        assert!(
            (col_right - marker.right() - pad).abs() < 1.0,
            "标识右边界 {} 没贴着列右边界 {col_right}(该留一格 {pad})—— 它没画在列尾",
            marker.right()
        );
        assert!(
            marker.left() > title.right(),
            "标识(从 {} 起)压在标题(到 {} 止)上或跑到了它左边",
            marker.left(),
            title.right()
        );
    }

    /// F147:列窄到放不下整个标题时,**先保标识**、截标题。
    ///
    /// 拼接版在这里必然丢标识:`Elide::End` 从尾部截,标识就在尾部。
    /// 而列窄恰恰是最需要看清「按哪列排的」的时候。
    ///
    /// 自证会变红:换回拼接版,`find_text_pos(.., "▼")` 拿到 `None`。
    #[test]
    fn a_narrow_column_truncates_its_title_but_keeps_the_sort_marker() {
        let cols = ColWidths {
            mtime: col_min(2),
            ..ColWidths::default()
        };
        let shapes = header_shapes(&cols, SortKey::Mtime, crate::files::SortDir::Desc);
        assert!(
            find_text_pos(&shapes, "▼").is_some(),
            "列窄到 {} 时降序标识被截没了 —— 标题吃掉了标识的预算",
            cols.mtime
        );
        assert!(
            find_text_pos(&shapes, "修改时间").is_none(),
            "列只有 {} 宽,整个标题却还画得下?这条测试没测到截断那一支",
            cols.mtime
        );
        assert!(
            find_text_pos(&shapes, ELLIPSIS).is_some(),
            "标题被截断了却没画省略号"
        );
    }

    /// F278:`drop_find` 必须**递增 `find_seq`**,不能只清 `find`。
    ///
    /// 不递增的话,在途的那次 `FindListed` 回来时序号仍然对得上 —— 会被
    /// **下一次**搜索(复用同一个旧序号)当成自己的结果收下,列表里混进
    /// 上一次搜索的残留。
    ///
    /// 自证会变红:把 `drop_find` 里的 `self.find_seq += 1;` 删掉。
    #[test]
    fn dropping_the_find_bumps_the_sequence_so_late_results_cannot_be_adopted() {
        let mut frame = PanelFrame {
            find: Some(Find {
                buf: "q".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let before = frame.find_seq;
        frame.drop_find();
        assert!(frame.find.is_none(), "没清 find");
        assert!(
            frame.find_seq > before,
            "没递增 find_seq({before} -> {}),在途结果会被下一次搜索收下",
            frame.find_seq
        );
    }

    /// F278:换到一个**不同**目录 = 根变了,在途搜索必须作废。
    ///
    /// 自证会变红:把 `drop_find_on_reroot` 的条件改成恒真/恒假。
    #[test]
    fn going_to_a_different_directory_throws_away_the_running_search() {
        let mut frame = PanelFrame {
            remote: PaneState::new(rp("/a")),
            find: Some(Find {
                buf: "q".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let before = frame.find_seq;
        frame.drop_find_on_reroot(&rp("/b"));
        assert!(frame.find.is_none(), "换了目录,搜索条却还开着");
        assert!(
            frame.find_seq > before,
            "换目录之后 find_seq 没变,没作废在途结果"
        );
    }

    /// F278:刷新(目标 == 当前 cwd)**不能**打断正在跑的搜索 —— 按 F5 的
    /// 用户没有换根的意图。
    ///
    /// 两头都断言:只看 `find` 还在的话,「白白递增 `find_seq`」这种会让
    /// 在途结果全部报废的错就溜过去了。
    ///
    /// 自证会变红:把 `drop_find_on_reroot` 的判据改成恒真(不比较 cwd)。
    #[test]
    fn refreshing_the_same_directory_keeps_the_running_search() {
        let mut frame = PanelFrame {
            remote: PaneState::new(rp("/a")),
            find: Some(Find {
                buf: "q".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let before_seq = frame.find_seq;
        frame.drop_find_on_reroot(&rp("/a"));
        assert!(frame.find.is_some(), "刷新当前目录把搜索条关掉了");
        assert_eq!(
            frame.find_seq, before_seq,
            "刷新当前目录不该动 find_seq —— 在途结果不该被作废"
        );
    }

    /// F278:没有搜索在跑的时候换根是纯粹的 no-op —— 不该平白递增 `find_seq`。
    #[test]
    fn a_reroot_with_no_search_running_is_a_no_op() {
        let mut frame = PanelFrame {
            remote: PaneState::new(rp("/a")),
            find: None,
            ..Default::default()
        };
        let before = frame.find_seq;
        frame.drop_find_on_reroot(&rp("/b"));
        assert!(frame.find.is_none());
        assert_eq!(frame.find_seq, before, "没有搜索在跑,不该动 find_seq");
    }

    /// F278:四种收场 + 「Exhausted 但有命中」共五档,各说各的话。**「翻完了,
    /// 没找到」和「翻了 2000 个目录还没翻完」对用户的含义相反** —— 混成一句
    /// 会让他以为文件不存在。
    ///
    /// 复核实测出的四个恒绿(见 `slice-f283` 系列复核记录):
    /// - 原测试从没构造过 `HitCap` 场景,把它并进 `DirCap` 全绿(两句都含
    ///   「不全」,靠 `assert_ne!` 也比不出来 —— 只比了 `s_cap` 与 `s_done`)。
    /// - 原测试查询串固定命中 0 个,从没构造过 `Exhausted` 且 `n>0` 的场景,
    ///   把它并进 `n==0` 分支全绿。
    /// - `skipped` 那段文案零覆盖,`w.skipped() > 0` 改成 `> 999` 全绿。
    ///
    /// 断言方式改成**五句话两两互不相同**(而不是零散 `assert_ne!` 挑几对
    /// 比):这样「把任意两臂并成一句」这类变异一律杀得掉。`HitCap` 与
    /// `DirCap` 都含「不全」,分不开的地方靠各自的上限数值
    /// (`MAX_HITS`=500 vs `MAX_DIRS`=2000,数值不同,这是唯一分得开的判据)。
    ///
    /// 自证会变红:
    /// - 把 `Some(Stop::HitCap)` 那一臂并进 `Some(Stop::DirCap)`。
    /// - 把 `Some(Stop::Exhausted)`(n>0)那一臂并进 `n == 0` 那一臂。
    /// - 把 `w.skipped() > 0` 改成 `w.skipped() > 999`。
    #[test]
    fn each_way_a_search_can_end_says_a_different_thing() {
        use crate::files::find::{Stop, Walk, MAX_DIRS, MAX_HITS};

        // 档一:Exhausted,n == 0——翻完了,什么都没找到。
        let mut done = Walk::new(rp("/r"), "zz".into(), false);
        let b = done.take_runnable();
        done.accept(&b[0], Ok(vec![]));
        assert_eq!(done.status(), Some(Stop::Exhausted));
        let s_done = find_progress_text(&done);
        assert!(s_done.contains("没有找到"), "{s_done}");

        // 档二:Exhausted,n > 0——翻完了,找到了几个。跟档一是同一个
        // `Stop` 变体,唯一的分支判据是 `n == 0` 那道门。
        let mut found = Walk::new(rp("/r"), "f".into(), false);
        let b = found.take_runnable();
        found.accept(
            &b[0],
            Ok(vec![
                entry(b"f1.txt", EntryKind::File),
                entry(b"f2.txt", EntryKind::File),
            ]),
        );
        assert_eq!(found.status(), Some(Stop::Exhausted));
        assert_eq!(found.hits().len(), 2);
        let s_found = find_progress_text(&found);
        assert!(
            s_found.contains("找到") && s_found.contains(&2.to_string()),
            "翻完且有命中,必须报出命中数:{s_found}"
        );

        // 档三:Canceled。
        let mut canceled = Walk::new(rp("/r"), "zz".into(), false);
        canceled.cancel();
        let s_cancel = find_progress_text(&canceled);
        assert!(s_cancel.contains("已取消"), "{s_cancel}");

        // 档四:HitCap——命中数封顶(树只有一层,不会牵连 DirCap)。
        let hit_names: Vec<Entry> = (0..MAX_HITS + 50)
            .map(|i| entry(format!("f{i}.txt").as_bytes(), EntryKind::File))
            .collect();
        let mut capped_hits = Walk::new(rp("/r"), "f".into(), false);
        let b = capped_hits.take_runnable();
        capped_hits.accept(&b[0], Ok(hit_names));
        assert_eq!(capped_hits.status(), Some(Stop::HitCap));
        let s_hitcap = find_progress_text(&capped_hits);
        assert!(
            s_hitcap.contains(&MAX_HITS.to_string()) && s_hitcap.contains("不全"),
            "命中封顶必须说「可能不全」并报出命中上限 {MAX_HITS}:{s_hitcap}"
        );

        // 档五:DirCap——目录数封顶(树永远生得出新目录,查询串命中 0 个,
        // 不牵连 HitCap)。
        let mut capped_dirs = Walk::new(rp("/r"), "zz".into(), false);
        for _ in 0..100_000 {
            let batch = capped_dirs.take_runnable();
            if batch.is_empty() {
                break;
            }
            for d in batch {
                capped_dirs.accept(&d, Ok(vec![entry(b"sub", EntryKind::Dir)]));
            }
        }
        assert_eq!(capped_dirs.status(), Some(Stop::DirCap));
        let s_dircap = find_progress_text(&capped_dirs);
        assert!(
            s_dircap.contains(&MAX_DIRS.to_string()) && s_dircap.contains("不全"),
            "目录封顶必须说「可能不全」并报出目录上限 {MAX_DIRS}:{s_dircap}"
        );

        // 五句话两两互不相同 —— 逐对比,撞车了直接把撞车的那两句打出来。
        let all = [
            ("Exhausted(n=0)", s_done.clone()),
            ("Exhausted(n>0)", s_found.clone()),
            ("Canceled", s_cancel.clone()),
            ("HitCap", s_hitcap.clone()),
            ("DirCap", s_dircap.clone()),
        ];
        for i in 0..all.len() {
            for j in (i + 1)..all.len() {
                assert_ne!(
                    all[i].1, all[j].1,
                    "{} 与 {} 说了同一句话:{}",
                    all[i].0, all[j].0, all[i].1
                );
            }
        }

        // `skipped` 独立于收场那四档:同一档里「有目录读失败」与「没有」
        // 必须两头都钉住,否则「恒定拼一段上去」也能全绿。
        let mut with_skip = Walk::new(rp("/r"), "apple".into(), false);
        let b = with_skip.take_runnable();
        // 根目录本身列不出来——直接借用 `run` 同款手法,喂一个 `Err`。
        with_skip.accept(&b[0], Err("没有权限".into()));
        assert_eq!(with_skip.skipped(), 1);
        let s_skip = find_progress_text(&with_skip);
        assert!(
            s_skip.contains(&format!("{} 个目录没权限读", with_skip.skipped())),
            "有目录读失败,文案里必须报出「没权限读」和精确计数:{s_skip}"
        );
        assert!(
            !s_done.contains("没权限读"),
            "没有目录读失败时不该出现「没权限读」:{s_done}"
        );
    }

    /// F278:还在跑的时候那句话里有「正在」,不能长得像结论,而且已找到数
    /// 与已翻目录数都要在那句话里——只查「正在搜索」四个字的话,砍掉两个
    /// 计数照样全绿。
    ///
    /// `n` 与 `d` 特意取不同的值:相等的话一个数字能同时喂饱两条断言,
    /// 分不清到底测的是哪一个。
    ///
    /// 自证会变红:
    /// - 把 `None =>` 那一臂的文案改成不含「正在搜索」的串。
    /// - 把文案里的 `已找到 {n} 个,已翻 {d} 个目录` 砍成只剩 `"正在搜索"`。
    #[test]
    fn a_running_search_does_not_read_like_a_conclusion() {
        use crate::files::find::Walk;
        let mut w = Walk::new(rp("/r"), "f".into(), false);
        // 第一批目录先列出几个命中(n = 2),再喂一个还生子目录的项让搜索
        // 继续跑(status() 仍是 None),使 d(已翻目录数)与 n 不相等。
        let b = w.take_runnable();
        w.accept(
            &b[0],
            Ok(vec![
                entry(b"f1.txt", EntryKind::File),
                entry(b"f2.txt", EntryKind::File),
                // 目录名故意不含 `f`——只用来让搜索继续跑,不该被当成命中。
                entry(b"sub", EntryKind::Dir),
            ]),
        );
        let b2 = w.take_runnable();
        assert_eq!(b2.len(), 1, "子目录该被继续入队");
        assert_eq!(w.status(), None, "发出去了还没回来,不算搜完");
        assert_eq!(w.hits().len(), 2);
        assert_eq!(w.visited(), 1);
        let s = find_progress_text(&w);
        assert!(s.contains("正在搜索"), "{s}");
        assert!(s.contains(&2.to_string()), "已找到数没进文案:{s}");
        assert!(s.contains(&1.to_string()), "已翻目录数没进文案:{s}");
    }

    /// F278:三处入口(回车 / 「搜索」按钮 / 「重新搜索」按钮)共用同一份
    /// 空串防抖判据。抽成纯函数单测,理由见 `find_query_to_start` 的文档:
    /// 三处各写一遍 `trim().is_empty()`,漏改一处编译照样过、其余两处的
    /// 测试照样绿。
    ///
    /// 自证会变红:把 `find_query_to_start` 里的 `if q.is_empty()` 改成
    /// `if false`(空串/纯空白也会被当成合法查询发出去)。
    #[test]
    fn an_empty_or_whitespace_query_does_not_start_a_search() {
        assert_eq!(find_query_to_start(""), None);
        assert_eq!(find_query_to_start("   "), None);
        assert_eq!(find_query_to_start("\t\n"), None);
    }

    /// 非空查询要发出去,而且**两侧空白被剥掉**——用户在框里敲之前/之后
    /// 顺手带出来的空格不该原样进 `FindStart`。
    ///
    /// 自证会变红:把 `buf.trim()` 改成 `buf.to_string()`(第二条断言红)。
    #[test]
    fn a_non_empty_query_is_trimmed_and_kept() {
        assert_eq!(find_query_to_start("app"), Some("app".to_string()));
        assert_eq!(
            find_query_to_start("  app.rs  "),
            Some("app.rs".to_string())
        );
    }

    /// 生产源码切片:`include_str!` 之后切掉 `#[cfg(test)] mod tests` 起
    /// 的部分。**必须切**——不切的话下面几条判据会命中测试自己文字里的
    /// 字面串,读出一个恒真的结果(本仓库记录在案的恒绿模式之一)。
    fn prod_src_panel() -> &'static str {
        let src = include_str!("files_panel.rs");
        let prod = src
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("测试模块分界变了,这条切片的锚点失效了");
        assert!(
            prod.len() < src.len(),
            "没能切掉测试模块 —— 下面的判据会考到测试自己"
        );
        prod
    }

    /// 剥掉行注释。抄自 `files_dialog.rs::tests::strip_comments`:源码切片
    /// 守护必须剥注释,否则判据会命中注释文字而不是代码(改注释就假红/
    /// 假绿 —— 本仓库登记过的既有欠账「源码切片守护不剥注释」)。
    fn strip_comments(s: &str) -> String {
        s.lines()
            .map(|l| l.split("//").next().unwrap_or(l))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// F278:**搜索结果展示期间不挂背景右键菜单。**
    ///
    /// 结果列表把文件列表整个取代掉(`show` 里那条 `return action;`),于是
    /// `rename_row`/`name_edit_row` 这一帧压根画不到;而 `begin_rename`/
    /// `begin_new_file`/`begin_new_dir` 只看 `PaneState` 自己的字段,对
    /// 「这一帧在展示搜索结果」一无所知,照样会把 `rename_edit`/`new_edit`
    /// 置上 —— `Modal::FilesRename`/`FilesNewName` 于是判成真,`modal_open()`
    /// 把整窗口键盘交给 egui,而 egui 里根本没有那个 `TextEdit` 部件。
    /// 键全部掉地上,连终端都收不到,屏幕上却什么都没变(T8 家族:无线索、
    /// 无自愈路径)。
    ///
    /// **两处必须共用同一个判据**(`showing_hits`):各判一次的话,改了一处
    /// 就会出现「列表已被取代、菜单却还挂着」这个组合,而它正是上面那条
    /// 路径的唯一入口。
    ///
    /// 自证会变红(逐条):
    /// - 删掉 `if !showing_hits {` 这道门 —— 第一条红;
    /// - 把结果列表那条早退改回自己重算 `find.as_ref().and_then(..)`
    ///   —— 第二条红。
    #[test]
    fn the_background_menu_is_gone_while_the_search_results_are_showing() {
        let src = strip_comments(prod_src_panel());
        let at = src.find("bg.context_menu(").expect("背景右键菜单不见了?");
        let last = src[..at]
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        assert_eq!(
            last.trim(),
            "if !showing_hits {",
            "背景右键菜单没被「正在展示搜索结果」这道门挡住 —— 用户能在结果\
             列表上右键进一个画不出来却吃着全窗口键盘的就地编辑态"
        );
        assert_eq!(
            src.matches("if showing_hits {").count(),
            1,
            "结果列表那条早退没跟菜单那道门共用同一个判据"
        );
    }

    /// F278:搜索框的 egui `Id` 必须掺 `generation`。
    ///
    /// `id` 全仓库只有 `"远端"`/`"本地"` 两个字面值(理由见 `scroll_id_salt`
    /// 的长注释),不掺世代号的话两个标签的搜索框共用同一个持久化 `Id`,
    /// egui 存在 `Id` 上的光标位置/选区会从上一个标签漏到下一个标签。
    /// 结果列表的 `ScrollArea` 已经因为同一个理由补过一次,搜索框当时漏了。
    ///
    /// 自证会变红:把 `generation` 从 `find_edit_id` 的键里去掉。
    #[test]
    fn the_find_box_id_is_salted_with_the_generation_like_every_other_per_tab_id() {
        let src = strip_comments(prod_src_panel());
        assert!(
            src.contains(r#"egui::Id::new(("files-find-edit", id, generation))"#),
            "搜索框的 Id 没掺 generation —— 两个标签的搜索框会共用 egui 的光标状态"
        );
    }

    /// F278:结果行显示的是**相对路径**,不是绝对路径 —— 绝对路径每行都顶着
    /// 同一段前缀,把唯一有信息量的后半截挤出可视区。
    ///
    /// 这条判据是纯字面串,承认它弱:改名导入、把调用搬进别的函数都绕得
    /// 过去。下面 `the_relative_call_is_not_hidden_behind_a_renamed_import`
    /// 堵改名那个口子;真正兜底的是
    /// `the_results_list_actually_renders_the_relative_path_not_the_absolute_one`,
    /// 它直接读渲染出来的画面,不管中间调用链长什么样。
    ///
    /// 自证会变红:把 `relative(&root, &h.path)` 换成 `h.path.display()`。
    #[test]
    fn the_results_list_shows_relative_paths() {
        let src = strip_comments(prod_src_panel());
        assert!(
            src.contains("crate::files::find::relative(&root, &h.path)"),
            "结果行没走 relative —— 会画成一整条绝对路径"
        );
    }

    /// 堵「改名导入绕过上一条」这个口子。`use ... relative as 别名` 之后
    /// 改调那个别名,上一条纯字面串判据看不见 `relative(&root, ..` 这串
    /// 字面文本,却照样在运行时正确调用 —— 判据必须钉住这条已知绕过手法。
    ///
    /// 自证会变红:加一行 `use crate::files::find::relative as rel_of;`,
    /// 把结果行改成调 `rel_of(&root, &h.path)`。
    #[test]
    fn the_relative_call_is_not_hidden_behind_a_renamed_import() {
        let src = prod_src_panel();
        assert!(
            !src.contains("relative as "),
            "找到改名导入 `relative as ...` —— 这是绕过上一条源码切片守护的已知手法"
        );
    }

    /// 真正兜底的那条:构造一次跨子目录的真实命中(根 `/home/u/proj`,
    /// 命中 `/home/u/proj/src/app.rs`),把结果栏渲染成真实的 egui 形状树,
    /// 断言画面上出现的是**相对路径 `src/app.rs`**、且**不出现**完整绝对
    /// 路径这整串文字。不管生产代码内部把调用链改名、内联到别的辅助函数、
    /// 还是原样保留,只要最终画出来的是相对路径,这条测试就该绿;只要
    /// 画错了(整段用绝对路径),或者结果列表根本没画出来,就该红 ——
    /// 钉的是「接线」这条事实,不是某一行源码长什么样。
    ///
    /// 自证会变红:
    /// - 把渲染那处换成 `h.path.display().to_string()`(第一条断言红,
    ///   因为不再出现 `src/app.rs`;第二条也红,因为绝对路径整串出现了)。
    /// - 把整个 `if let Some(w) = find.as_ref()...` 块删掉(结果列表连同
    ///   `src/app.rs` 一起从渲染输出里消失,第一条断言红)。
    #[test]
    fn the_results_list_actually_renders_the_relative_path_not_the_absolute_one() {
        let t = crate::theme::MULLION_DARK;
        let mut state = PaneState::new(rp("/home/u/proj"));
        state.load = Load::Ready;

        // 手工跑两轮 BFS 凑出一条跨子目录的命中,不直接往 `Walk` 私有字段
        // 塞 `Hit` —— 状态机自身的一致性只在 `find.rs` 那边的测试里守,
        // 这里只借它产出一条真实数据。
        let mut w = crate::files::find::Walk::new(rp("/home/u/proj"), "app".into(), false);
        let b0 = w.take_runnable();
        assert_eq!(b0.len(), 1);
        w.accept(&b0[0], Ok(vec![entry(b"src", EntryKind::Dir)]));
        let b1 = w.take_runnable();
        assert_eq!(b1.len(), 1);
        w.accept(&b1[0], Ok(vec![entry(b"app.rs", EntryKind::File)]));
        assert_eq!(w.hits().len(), 1, "应该命中 /home/u/proj/src/app.rs 一条");

        let mut find_state = Some(Find {
            buf: "app".to_string(),
            focus_pending: false,
            walk: Some(w),
            seq: 0,
        });

        let mut cols = ColWidths::default();
        let ctx = egui::Context::default();
        let mut out = None;
        for _ in 0..2 {
            out = Some(ctx.run(raw(None), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        &mut state,
                        false,
                        BookmarkView::none(),
                        0,
                        &mut cols,
                        None,
                        None,
                        Some(&mut find_state),
                    );
                });
            }));
        }
        let out = out.expect("跑了两帧");

        assert!(
            find_text_pos(&out.shapes, "src/app.rs").is_some(),
            "结果行里没找到相对路径 `src/app.rs`"
        );
        assert!(
            find_text_pos(&out.shapes, "/home/u/proj/src/app.rs").is_none(),
            "结果行画出了完整绝对路径,而不是相对路径"
        );
    }

    /// 复核 Critical:搜索结果 `ScrollArea` 的 `id_salt` 必须掺 `generation`,
    /// 不能只靠 `id`(`"远端"`/`"本地"` 两个字面值全仓库只有这两种,同一
    /// `egui::Context` 内跨标签、跨分屏都会撞)。源码切片守护:以
    /// `w.hits().to_vec()`(搜索结果这一块唯一、稳定的锚点字面串)定位,
    /// 往后找紧邻的 `id_salt` 调用,判据是里面出现 `generation`
    /// (或 `scroll_id_salt`)——照抄本文件里已有的
    /// `the_results_list_shows_relative_paths` 写法。
    ///
    /// 自证会变红:把 `.id_salt(scroll_id_salt(id, generation))` 改回
    /// `.id_salt(("files-find-results", id))`。
    #[test]
    fn the_find_results_scroll_area_salts_its_id_with_generation() {
        let src = strip_comments(prod_src_panel());
        let anchor = src
            .find("w.hits().to_vec()")
            .expect("没找到搜索结果块的锚点 w.hits().to_vec()");
        let block = &src[anchor..(anchor + 200).min(src.len())];
        assert!(
            block.contains("id_salt"),
            "锚点附近没找到 id_salt 调用,锚点可能挪动了:{block:?}"
        );
        assert!(
            block.contains("generation") || block.contains("scroll_id_salt"),
            "搜索结果 ScrollArea 的 id_salt 附近没出现 generation/scroll_id_salt —— \
             同一 egui::Context 内不同标签(甚至同屏分屏)的远端搜索结果会撞成同一个 \
             持久化 Id,互相吃掉滚动/交互状态。实际片段:{block:?}"
        );
    }

    /// 复核 Important:计划原文明写「单击也算」——结果列表没有「展开」这种
    /// 二段动作,只接双击的话用户会以为点不动。但既有 120 条测试里没有一条
    /// 真正模拟过鼠标点击(端到端那两条只断言渲染出的文字),把
    /// `resp.clicked() ||` 这半句删掉照样全绿。这里补一次真实的
    /// press+release 模拟,钉住单击这条路径。
    ///
    /// 自证会变红:把判据从 `resp.clicked() || resp.double_clicked()`
    /// 改成只剩 `resp.double_clicked()`。
    #[test]
    fn a_single_click_on_a_result_row_picks_it() {
        let t = crate::theme::MULLION_DARK;
        let mut state = PaneState::new(rp("/home/u/proj"));
        state.load = Load::Ready;

        // 命中直接摆在根目录下,免去跨子目录相对路径换算,坐标只认
        // "app.rs" 这一处文字即可。
        let mut w = crate::files::find::Walk::new(rp("/home/u/proj"), "app".into(), false);
        let b0 = w.take_runnable();
        assert_eq!(b0.len(), 1);
        w.accept(&b0[0], Ok(vec![entry(b"app.rs", EntryKind::File)]));
        assert_eq!(w.hits().len(), 1, "应该命中 /home/u/proj/app.rs 一条");

        let mut find_state = Some(Find {
            buf: "app".to_string(),
            focus_pending: false,
            walk: Some(w),
            seq: 0,
        });

        let mut cols = ColWidths::default();
        let ctx = egui::Context::default();

        let mut render = |input: egui::RawInput,
                          state: &mut PaneState,
                          find_state: &mut Option<Find>|
         -> (Option<FileAction>, Vec<egui::epaint::ClippedShape>) {
            let mut action = None;
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = show(
                        ui,
                        &t,
                        "远端",
                        1,
                        PanelColumn::Remote,
                        state,
                        false,
                        BookmarkView::none(),
                        0,
                        &mut cols,
                        None,
                        None,
                        Some(find_state),
                    );
                });
            });
            (action, out.shapes)
        };

        // 先跑两帧稳定布局(egui Panel 首帧是 sizing pass),拿命中行坐标。
        let _ = render(raw(None), &mut state, &mut find_state);
        let (_, shapes) = render(raw(None), &mut state, &mut find_state);
        let pos = find_text_pos(&shapes, "app.rs").expect("结果行该画出 app.rs");

        // 单击:press 与 release 落在同一位置、同一控件上。
        let _ = render(press(pos, 1.0, true), &mut state, &mut find_state);
        let (action, _) = render(press(pos, 1.1, false), &mut state, &mut find_state);

        match action {
            Some(FileAction::FindPick { path, is_dir }) => {
                assert_eq!(path, rp("/home/u/proj/app.rs"));
                assert!(!is_dir);
            }
            other => panic!("单击结果行该产出 FindPick,实际是 {other:?}"),
        }
    }
}
