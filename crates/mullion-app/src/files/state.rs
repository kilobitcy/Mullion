//! 一个文件栏的运行态。**零 egui**:导航语义(进目录/回上级/刷新)在这里
//! 写成纯状态机,于是「双击链接跟不跟随」「Backspace 会不会走出根」
//! 这类 bug 不需要窗口就能复现。

use mullion_ssh::sftp::{Entry, EntryKind, RemotePath};

use super::{SortDir, SortKey};

/// 这一栏当前在干什么。
#[derive(Debug, Clone, PartialEq)]
pub enum Load {
    /// 还没连上 / 还没发过第一次请求。
    Idle,
    Loading,
    Ready,
    /// 出错了,字符串是已经格式化好的可读原因。
    Failed(String),
    /// B3:连接/通道没了。跟 `Failed` 分开是因为**界面动作不同** ——
    /// 这个状态要给一个重连入口,而 `Failed` 只是报一句、停在原地。
    Disconnected,
}

/// F200:一次就地改名的编辑态。
#[derive(Debug, Clone, PartialEq)]
pub struct RenameEdit {
    /// 正在改的那一行的**原名**(不含目录)。
    ///
    /// 存名字而不是行下标:点一次列头 `entries` 就重排了,下标会让输入框
    /// 跳到另一个文件上 —— 与 `PaneState::selected` 存身份是同一条理由,
    /// 而改名同样是「对错文件下手」那一类不可逆操作。
    pub from: RemotePath,
    /// 输入框内容。
    pub buf: String,
    /// 刚进编辑态、**还没把键盘焦点要过来**。渲染那侧要一次就清掉。
    ///
    /// 用一次性标志而不是「每帧发现没焦点就抢回来」:F131 时实测过,
    /// 无条件每帧 `request_focus()` 会让两栏互抢,先进编辑态的那栏永远
    /// `lost_focus()` 不了、退不出来(见 `PaneState::path_edit` 的文档)。
    pub focus_pending: bool,
}

/// F219:一次就地**新建**的编辑态。
///
/// 与 `RenameEdit` 分开而不是加个 `kind` 字段:改名绑着一条**已存在的行**
/// (`from` 是它的原名,`accept` 里那一行没了就得清掉),新建谁都不绑 ——
/// 塞进同一个结构体的话,`from` 对新建就是个必须编出来的假值,而编译器
/// 对这种「一半字段没意义」的类型一声不吭。
#[derive(Debug, Clone, PartialEq)]
pub struct NewEdit {
    /// 输入框内容。进来时是空的。
    pub buf: String,
    /// 刚进新建态、**还没把键盘焦点要过来**。渲染那侧要一次就清掉
    /// (每帧无条件 `request_focus()` 会让两栏互抢,见 `RenameEdit` 的文档)。
    pub focus_pending: bool,
    /// F226:建的是文件还是目录。
    pub kind: NewKind,
}

/// F226:就地新建的是文件还是目录。
///
/// 放进 `NewEdit` 而不是另开一个 `new_dir_edit` 字段:两者的字段集合完全
/// 一样(一个缓冲 + 一个焦点一次性标记),交互也完全一样,唯一的差别是
/// 提交时发 `create_file` 还是 `create_dir`。另开字段的话「互斥」就变成三个
/// 字段两两互清,漏一处就是两个 `TextEdit` 互抢焦点、谁都退不出去。
///
/// (这与 `NewEdit` 文档里"不和 `RenameEdit` 合并"的理由不冲突:那条反对的是
/// 合并**字段集合不同**的两种编辑态 —— 改名多一个 `from`,对新建是假值。)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewKind {
    File,
    Dir,
}

pub struct PaneState {
    pub cwd: RemotePath,
    pub entries: Vec<Entry>,
    pub load: Load,
    pub sort_key: SortKey,
    pub sort_dir: SortDir,
    /// F253:这一栏此刻要不要显示 `.` 开头的项。
    ///
    /// **这是运行态,不是配置** —— 初始值由 `PanelFrame::new` 从
    /// `Settings::show_hidden_files` 喂进来,`Ctrl+H` 改这一份并写穿回配置。
    /// 而 F218 reveal / F252 到达那两处「替用户掀开」只改这一份、**不写盘**:
    /// 用户特意藏起来,一次 reveal 就把他的偏好翻回去,而且他不知道是谁翻的。
    pub show_hidden: bool,
    /// **选中集**(F54 多选)。存的是身份(`RemotePath`)不是下标。
    ///
    /// 存下标会错行:点一次列头 `entries` 就重排了,`show_hidden` 一切
    /// 过滤结果也变了,下标却纹丝不动 —— 高亮会跳到另一个文件上。D1 时
    /// 只是看着别扭,D2 起操作真的接到选中项上,错行就是**对错文件下手**,
    /// 而删除不可逆。存身份则天然自愈:那一条没了,匹配不上即为没选中。
    ///
    /// 用 `BTreeSet` 不是 `Vec`:去重是硬需求(Ctrl 点两次同一条),
    /// 而 `RemotePath` 的 `Ord` 是字节序、正好够当集合键。
    /// **集合里的顺序无意义** —— 要按可见行序拿,用 [`PaneState::selected_paths`]。
    pub selected: std::collections::BTreeSet<RemotePath>,
    /// 光标行:`↑`/`↓` 移动的那一条,也是**单目标**操作(重命名、改权限)
    /// 的对象。
    ///
    /// 与 `selected` 分开是必须的 —— 多选了 5 条时「重命名」该改哪一条
    /// 没有答案,界面上就得有一条明确的「当前行」。
    pub cursor: Option<RemotePath>,
    /// `Shift` 范围选择的起点。平点 / Ctrl 点会把它挪到点中那条;
    /// Shift 点**不挪**(否则连续 Shift 点会变成一段一段接龙)。
    pub anchor: Option<RemotePath>,
    /// 每发一次请求 +1。异步结果回来时对不上就丢弃 ——
    /// 用户点得比网络快时,后发先至的旧结果会把新目录顶掉。
    pub request_seq: u64,
    /// F131:路径条正在被编辑时的缓冲。`None` = 只读态(默认)。
    ///
    /// 放每栏一份而不是每面板一份:两栏各有自己的路径条。两栏互斥靠
    /// 「egui 键盘焦点唯一」——但这条**只在没人每帧无条件 `request_focus()`
    /// 时成立**:质量复核实测过,渲染那侧如果每帧都发现自己没焦点就抢
    /// 回去,两栏会互抢,先进编辑态的那栏永远抢不到失焦、退不出来。所以
    /// `ui/files_panel.rs` 只在「进入编辑态那一刻」请求一次焦点,不在每帧
    /// 重复请求——这个前提不成立的话,这里就不是「不需要额外互斥」,而是
    /// 「谁都退不出去」。
    pub path_edit: Option<String>,
    /// F200:就地改名的编辑缓冲。`None` = 没在改名(默认)。
    ///
    /// **只有远端栏用得上**(设计 D5:本地文件管理外包给资源管理器),
    /// 但字段放在 `PaneState` 上而不是 `PanelFrame` 上 —— 与 `path_edit`
    /// 一致,「哪一栏在编辑」这件事本来就是每栏各自的事。
    pub rename_edit: Option<RenameEdit>,
    /// F219:就地新建文件的输入缓冲。`None` = 没在新建(默认)。
    ///
    /// **与 `rename_edit` 互斥**:两个 `TextEdit` 同时活着会互抢键盘焦点,
    /// 先进编辑态那个永远退不出来(F131 实测过的同款事故)。互斥在
    /// `begin_new_file` / `begin_rename` 两个入口各清一次对方。
    pub new_edit: Option<NewEdit>,
    /// F142:这条连接上的 uid/gid → 名字缓存。**本地栏那份永远是空的**
    /// (本地栏属主列恒画 `—`,见 `ui::files_panel::owner_text`)。
    ///
    /// 挂在栏上而不是标签上:一栏对应一条连接,换连接时只需清这一份
    /// (`OwnerNames::clear`,调用点在 `app.rs` 拿到新 SFTP client 那一刻)。
    pub owners: super::owners::OwnerNames,
    /// F218:这次加载完之后要**选中并滚动到**的那一条(末段名字,不含目录)。
    ///
    /// 由 `app.rs` 在发出 `Goto(父目录)` **之后**写入 —— `begin_load` 会
    /// `clear_selection`,写在它之前的话选中会被自己清掉。
    ///
    /// 只在 `accept` 里消费一次,不留:留着的话下一次刷新会把用户手点的
    /// 选中再改回来。
    pub reveal_pick: Option<RemotePath>,
    /// F218:下一帧要把视口滚到哪一条上。由 [`PaneState::accept`] 消费
    /// `reveal_pick` 时置上,画面那侧 `take()` 掉。
    ///
    /// 存名字不存行号:行号要等 `rows()`(排序 + 隐藏过滤)算完才知道,
    /// 而那是画面那一侧的事。
    pub scroll_to: Option<RemotePath>,
    /// F220:每发起一次粘贴预检查 +1。**不是布尔"正在粘贴中"标记** ——
    /// `wind_down`/断线重连会直接 `abort()` 在途任务(T11),标记会永久卡住、
    /// 这一栏的粘贴从此彻底失效。序号法没有这个问题:卡住的旧值不挡任何
    /// 东西,下一次 Ctrl+V 自然把序号推进,`PasteChecked` 回来时对不上就丢。
    ///
    /// 与 `request_seq` 分开是两件不相干的事:一个管"这份目录列表是不是
    /// 最新的",一个管"这次粘贴请求是不是最新的" —— 混用会让换目录和
    /// 重复粘贴互相误伤对方的去重。
    pub paste_seq: u64,
    /// F249:每发起一次**路径类型探测**(路径条敲完回车,先问一句「这是不是
    /// 目录」)+1。同 `paste_seq`,与 `request_seq` 分开:那一个管「这份目录
    /// 列表是不是最新的」,混用的话敲一次路径条就会把在途的列目录结果判成
    /// 过期,整栏永远停在 `Loading`。
    ///
    /// 也是序号法而不是「正在探测中」的布尔:`wind_down`/断线会直接
    /// `abort()` 在途任务(T11),标记会永久卡住、这一栏的路径条从此失效。
    probe_seq: u64,
    /// F252:刚**传进这一栏**的那些东西 —— `(落进哪个目录, 叫什么名字)`。
    /// 上传落远端栏、下载落本地栏,两个方向同一套。
    ///
    /// 存的是「目录 + 名字」而不是一条绝对路径:比对时要回答的是「它是不是
    /// 落在我现在看的这个目录里」,拆开存的话那就是一次整串相等 —— 拼成绝对
    /// 路径再切回来的话,本地栏的分隔符是平台的(`C:\a\b`)、远端栏是 POSIX,
    /// 一套切法必然错一边,而错法是**静默不亮**。
    ///
    /// 跟 `reveal_pick` 并存、分工不同:那一个决定选中 + 光标 + 滚动,一次性;
    /// 这一份**只追加选中**,而且要一直留到队列跑完(用户传一个大目录的途中
    /// 完全可以切走再切回来)。清空的两个时机:队列里再没有指向这一栏的活
    /// (`app.rs` 每次收下目录列表时现算),以及 [`PaneState::invalidate`]。
    pub arrival_marks: std::collections::BTreeSet<(RemotePath, RemotePath)>,
    /// F292:按字母定位的上一键状态(前缀 + 时刻)。`None` = 没按过;超时判据
    /// 在 `type_ahead::next_index` 里比时间,这里不清。
    pub type_ahead: Option<super::type_ahead::TypeAhead>,
}

impl PaneState {
    /// F253:`show_hidden` 起于 [`mullion_store::Settings::show_hidden_files`]
    /// 的默认值(**开**),而不是 `false`。
    ///
    /// **没有把它做成参数**是刻意的:这个构造器有 60 多个调用点、其中生产
    /// 路径只有 `PanelFrame::new`/`PanelFrame::default` 两处。真正需要「编译器
    /// 逼调用点表态」的是 `PanelFrame::new`(那里加了参数),在这一层再加一次
    /// 只会换来 60 处纯机械 diff。
    pub fn new(cwd: RemotePath) -> Self {
        Self {
            cwd,
            entries: Vec::new(),
            load: Load::Idle,
            sort_key: SortKey::Name,
            sort_dir: SortDir::Asc,
            show_hidden: true,
            selected: std::collections::BTreeSet::new(),
            cursor: None,
            anchor: None,
            request_seq: 0,
            path_edit: None,
            rename_edit: None,
            new_edit: None,
            owners: super::owners::OwnerNames::default(),
            reveal_pick: None,
            scroll_to: None,
            paste_seq: 0,
            probe_seq: 0,
            arrival_marks: std::collections::BTreeSet::new(),
            type_ahead: None,
        }
    }

    /// 开始一次加载,返回本次的序号。调用方把它随异步任务带走,
    /// 结果回来时用 `accept` 校验。
    pub fn begin_load(&mut self, cwd: RemotePath) -> u64 {
        self.cwd = cwd;
        self.load = Load::Loading;
        self.clear_selection();
        // F200:换目录了 —— 那个输入框会浮在另一个目录的某一行上,而回车
        // 拼出来的路径用的是新 cwd,改的是另一个文件。
        self.rename_edit = None;
        // F219:同上 —— 那个输入框回车拼出来的路径用的是**新** cwd,
        // 建出来的文件会落在用户根本没在看的目录里。
        self.new_edit = None;
        self.request_seq += 1;
        self.request_seq
    }

    /// F132:这一栏连的机器要换了 —— 把它作废,等新连接重新加载。
    ///
    /// 三件事一件都不能少:
    /// - `request_seq += 1`:在途的列目录结果是**另一台**机器上的内容,回来时
    ///   必须被 `accept` 的序号校验丢掉,否则新连接刚开好就被旧机器的目录覆盖。
    /// - `load` 退回 `Idle`:留在 `Loading` 的话,`App::trigger_sftp_open` 的
    ///   `already_loading` 早退会让新的 open 一个字节都发不出去,面板永久转圈
    ///   —— 而那之后 `has_client` 是 `false`,判定在第一行就短路,**没有任何
    ///   自愈路径**,只能重启。
    /// - 清选中:选的是另一台上的文件,留着只会让下一次操作打到不存在的路径。
    ///
    /// 跟 `begin_load` 分开是因为这里**没有**下一个 cwd 可填:去哪个目录要等
    /// 新连接 `canonicalize(".")` 回来才知道(F123)。
    pub fn invalidate(&mut self) {
        self.load = Load::Idle;
        self.clear_selection();
        // F200:同 `begin_load` —— 换的还是另一台机器,更不能留。
        self.rename_edit = None;
        // F219:同上 —— 换的还是另一台机器,更不能留。
        self.new_edit = None;
        // F218:同理 —— 那一条是**另一台**机器上的文件名。留着的话,新机器上
        // 恰好有个同名文件就会被莫名其妙地选中并滚到跟前。
        self.reveal_pick = None;
        self.scroll_to = None;
        // F252:同理,而且比 `reveal_pick` 更要紧 —— 那一个列一次就被消费掉,
        // 这一份是**留着的**(要撑到队列跑完),不清就会一直挂在新机器上,
        // 撞上同名文件就莫名其妙地亮着。
        self.arrival_marks.clear();
        self.request_seq += 1;
        // F220 复核(跨任务交叉面,F132 换节点静默剪到错误主机):这条连接
        // 要换机器了(或断线重连、连接被推倒重来),任何在这一刻**之前**
        // 冻结下来的 `paste_seq`(预检查在途 `list_dir` 往返 / `PasteConflict`
        // 冲突框开着等用户选)都必须变成过期 —— `decide_paste`/`dispatch_paste`
        // 两处都只认「跟 `PaneState::paste_seq` 此刻的值一致」,不推进这个
        // 序号的话,旧连接冻结的 `dst`/`clip` 会原样派发到新连接的 client
        // 上:B 上若恰好存在同名路径,`cp -a`/`mv` 会静默命中一个跟用户意图
        // 无关的文件,剪切模式下是不可逆误挪/误删。
        self.paste_seq += 1;
    }

    /// 收下一次加载结果。序号对不上返回 `false`(结果被丢弃)。
    pub fn accept(&mut self, seq: u64, result: Result<Vec<Entry>, String>) -> bool {
        if seq != self.request_seq {
            return false;
        }
        match result {
            Ok(mut v) => {
                super::sort(&mut v, self.sort_key, self.sort_dir);
                self.entries = v;
                self.load = Load::Ready;
                // 刷新后已经不存在的条目要从选择集里剔掉 —— 留着的话,
                // 删除确认框会列出远端已经没有的路径,用户点确认后收到
                // 一条 NoSuchFile,完全不知道自己删的是什么。
                self.prune_selection();
                // F200:改名途中那一行没了(别人删了 / 传输完自动刷新),
                // 编辑态跟着消失。留着的话回车会拿一个已经不存在的原名去拼
                // 请求,而那个输入框还浮在某一行上、指着的已经是别的文件。
                if self
                    .rename_edit
                    .as_ref()
                    .is_some_and(|r| !self.entries.iter().any(|e| e.name == r.from))
                {
                    self.rename_edit = None;
                }
                // F219:`new_edit` 故意不跟着上面那段一起判 —— 它不绑定任何
                // 一行(见 `NewEdit` 的文档),没有「那一行没了」这回事,清掉
                // 只会把用户正在打的字吞掉。
                self.take_reveal_pick();
                // F252:**排在 `take_reveal_pick` 之后** —— 那一个走的是
                // `select_only`(清掉别的),放它前面的话,凡是同一次刷新里
                // 既有跳转又有传输完成,刚传进来的那些会被静默清光。
                self.take_arrival_marks();
            }
            Err(msg) => {
                self.entries.clear();
                self.load = Load::Failed(msg);
            }
        }
        true
    }

    /// F220:开始一次粘贴预检查,返回本次的序号。调用方把它随
    /// `UserEvent::PasteChecked` 带走,结果回来时跟这里比对 ——
    /// 对不上就是过期结果(用户又按了一次 Ctrl+V,或换了目录/标签)。
    pub fn begin_paste(&mut self) -> u64 {
        self.paste_seq += 1;
        self.paste_seq
    }

    /// F249:开始一次路径类型探测,返回本次的序号。调用方把它随异步任务
    /// 带走,结果回来时用 [`PaneState::probe_is_current`] 校验。
    pub fn begin_probe(&mut self) -> u64 {
        self.probe_seq += 1;
        self.probe_seq
    }

    /// F249:这条探测结果还作数吗。`false` = 用户在等待期间又敲了一次
    /// (或换了目录/标签),这一条是后发先至的旧结果,丢掉。
    pub fn probe_is_current(&self, seq: u64) -> bool {
        seq == self.probe_seq
    }

    /// F218:目录刚列完 —— 把「要亮给用户看的那一条」落到选中 + 光标 +
    /// 待滚动上。没有待办、或那一条不在这批 entries 里就什么都不做。
    ///
    /// **隐藏文件要顺手打开开关**:`.gitignore`/`.env` 这类是常划的路径,
    /// 而 `rows()` 会把它们过滤掉 —— 不打开的话,选中和滚动都落在一条
    /// **画不出来**的行上,用户看到的是「按了没反应」。
    fn take_reveal_pick(&mut self) {
        let Some(pick) = self.reveal_pick.take() else {
            return;
        };
        if !self.entries.iter().any(|e| e.name == pick) {
            return;
        }
        if pick.as_bytes().starts_with(b".") {
            self.show_hidden = true;
        }
        self.select_only(&pick);
        self.scroll_to = Some(pick);
    }

    /// F252:目录刚列完 —— 把「刚传进这个目录的那些」**追加**进选中。
    ///
    /// 三处跟 `take_reveal_pick` 有意不同:
    /// - **不 `take`**:标记要撑到队列跑完(传一个大目录的途中用户可以切走
    ///   再切回来),消费掉的话第二次回来就不亮了。清空归 `app.rs`(队列空了)
    ///   和 `invalidate`(换机器)。
    /// - **只碰 `selected`**:光标和滚动归用户亲手要求跳转的那一条。
    /// - **比对目录**:标记记着自己落在哪儿,别的目录里的同名文件不跟着亮。
    ///
    /// 隐藏开关那一句照抄 `take_reveal_pick`:传上去的 `.env` 被 `rows()`
    /// 过滤掉的话,亮在一条画不出来的行上等于没亮。
    fn take_arrival_marks(&mut self) {
        let here: Vec<RemotePath> = self
            .arrival_marks
            .iter()
            .filter(|(dir, _)| *dir == self.cwd)
            .map(|(_, name)| name.clone())
            .collect();
        for name in here {
            if !self.entries.iter().any(|e| e.name == name) {
                continue;
            }
            if name.as_bytes().starts_with(b".") {
                self.show_hidden = true;
            }
            self.selected.insert(name);
        }
    }

    /// 点列头:同一列再点一次翻方向,换列则回到升序。
    pub fn click_header(&mut self, key: SortKey) {
        if self.sort_key == key {
            self.sort_dir = self.sort_dir.flipped();
        } else {
            self.sort_key = key;
            self.sort_dir = SortDir::Asc;
        }
        super::sort(&mut self.entries, self.sort_key, self.sort_dir);
    }

    /// 这一帧要画的行(过滤 + 已排序)。
    pub fn rows(&self) -> Vec<&Entry> {
        super::visible(&self.entries, self.show_hidden)
    }

    /// 「进去」的目标。目录 → 它自己;**指向目录的链接 → 跟随**
    /// (设计 D21:双击跟随,删除才不跟随);普通文件 → `None`。
    ///
    /// 名字**发不出去** wire 请求的一律 `None`(判据是 `is_operable`,不是
    /// `is_utf8`——`russh-sftp 2.4.0` 收包时就把非 UTF-8 字节 lossy 成了
    /// 合法 UTF-8 + `U+FFFD`,`is_utf8()` 对这类条目恒为真,拿它当判据会
    /// 让「标注不可操作」整条路径变成死代码,见 `mullion_ssh::sftp::RemotePath`
    /// 文档)。与其发一个必然失败的请求,不如在这里就不动。
    pub fn enter_target(&self, e: &Entry) -> Option<RemotePath> {
        if !e.name.is_operable() {
            return None;
        }
        match e.kind {
            EntryKind::Dir => Some(self.cwd.join(e.name.as_bytes())),
            // 链接目标可能是绝对路径,也可能是相对的。绝对的直接用,
            // 相对的按当前目录拼 —— 这是 POSIX 的语义。
            EntryKind::Symlink => e.link_target.as_ref().map(|t| {
                if t.as_bytes().starts_with(b"/") {
                    t.clone()
                } else {
                    self.cwd.join(t.as_bytes())
                }
            }),
            _ => None,
        }
    }

    /// 清空选择集、光标与锚点。换目录时必须**整套**清 —— 只清一部分的话,
    /// 新目录里同名的文件会凭空带着上一个目录的选中态,而删除不可逆。
    pub fn clear_selection(&mut self) {
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;
    }

    /// 把已经不在 `entries` 里的选中项 / 光标 / 锚点剔掉。
    fn prune_selection(&mut self) {
        let alive: std::collections::BTreeSet<&RemotePath> =
            self.entries.iter().map(|e| &e.name).collect();
        self.selected.retain(|p| alive.contains(p));
        if self.cursor.as_ref().is_some_and(|p| !alive.contains(p)) {
            self.cursor = None;
        }
        if self.anchor.as_ref().is_some_and(|p| !alive.contains(p)) {
            self.anchor = None;
        }
    }

    /// 某一行是不是选中的。渲染每行都要问一次,所以是集合查找不是线性扫。
    pub fn is_selected(&self, name: &RemotePath) -> bool {
        self.selected.contains(name)
    }

    /// 选中项,**按当前可见行序**给出。
    ///
    /// 删除确认框列路径、将来的批量下载排队都用它 —— 用户看到的顺序和
    /// 我们处理的顺序一致,对账才对得上。
    pub fn selected_paths(&self) -> Vec<RemotePath> {
        self.rows()
            .into_iter()
            .filter(|e| self.selected.contains(&e.name))
            .map(|e| e.name.clone())
            .collect()
    }

    /// 操作目标:**选中集非空就是选中集,否则退化成光标那一条**(都按可见
    /// 行序)。F52 的传输入口用它。
    ///
    /// 这条「没选中就当选了光标行」的退化语义与 `FileAsk::Delete` 一致
    /// (见 `App::open_files_dialog`)——用户右键一条没选中的行、或者用键盘
    /// 移到某行直接发起操作时,想要的就是那一条;弹一个「没有选中任何条目」
    /// 只会让人以为程序坏了。
    ///
    /// 返回的是 `Entry` 而不是路径:传输要的不只是名字,还要 `kind`(目录得
    /// 递归展开)和 `size`(进度条的分母)。
    pub fn picked_entries(&self) -> Vec<&Entry> {
        let picked: Vec<RemotePath> = if self.selected.is_empty() {
            self.cursor.iter().cloned().collect()
        } else {
            self.selected_paths()
        };
        self.rows()
            .into_iter()
            .filter(|e| picked.contains(&e.name))
            .collect()
    }

    /// F200:开始就地改名**光标那一行**。返回是否真的进了编辑态。
    ///
    /// 单目标(认光标行而不是选择集)与 `FileAsk::Chmod` 同一条既有约定 ——
    /// 多选了 5 条时「改哪一条的名字」没有答案。
    ///
    /// 名字发不出去(`is_operable` 为假)的行直接不让开始:`rename` 请求打
    /// 不中那个文件,让用户敲半天再报一句 `NoSuchFile` 只是把失败推后。
    pub fn begin_rename(&mut self) -> bool {
        // F219:两个就地输入框互斥,见 `PaneState::new_edit` 的文档。
        self.new_edit = None;
        let Some(cur) = self.cursor.clone() else {
            return false;
        };
        if !cur.is_operable() || !self.entries.iter().any(|e| e.name == cur) {
            return false;
        }
        self.rename_edit = Some(RenameEdit {
            buf: cur.display().to_string(),
            from: cur,
            focus_pending: true,
        });
        true
    }

    /// F219:开始在**当前目录**里就地新建一个文件。返回是否真的进了新建态。
    ///
    /// 不像 `begin_rename` 那样需要光标行 —— 新建不针对任何一条已有的行,
    /// 空目录里同样成立(那正是用户最需要它的时候)。
    pub fn begin_new_file(&mut self) -> bool {
        self.begin_new(NewKind::File)
    }

    /// F226:同 [`Self::begin_new_file`],建的是目录。菜单/快捷键都走这里,
    /// 不许各自拼一个 `NewEdit` —— 互斥那两行漏一处就是两个输入框互抢焦点。
    pub fn begin_new_dir(&mut self) -> bool {
        self.begin_new(NewKind::Dir)
    }

    fn begin_new(&mut self, kind: NewKind) -> bool {
        // 互斥,见 `new_edit` 的文档。
        self.rename_edit = None;
        self.new_edit = Some(NewEdit {
            buf: String::new(),
            focus_pending: true,
            kind,
        });
        true
    }

    /// F202:这一栏按下 Delete 要删的东西 —— 绝对路径配一个「是不是目录」。
    ///
    /// 抽成一个函数是因为它有**两个调用方、判据必须逐字一致**:确认框
    /// (裸 Delete)和免确认的 Shift+Del。各算一遍的话,免确认那条路上没有
    /// 任何东西会让用户发现两边算得不一样 —— 而这一片不可逆。
    ///
    /// 发不出去的名字(收包时已被 lossy 成 `U+FFFD`,见 `RemotePath::as_wire`)
    /// 直接剔掉:请求打不中那个文件,留着只会让计数多出一条。
    pub fn delete_targets(&self) -> Vec<(RemotePath, bool)> {
        self.picked_entries()
            .into_iter()
            .filter(|e| e.name.is_operable())
            .map(|e| (self.cwd.join(e.name.as_bytes()), e.kind == EntryKind::Dir))
            .collect()
    }

    /// F250:这一栏此刻要「复制路径」的那些绝对路径。
    ///
    /// 挑选判据跟 [`PaneState::delete_targets`] 逐字同源 —— 选中集优先、
    /// 没选中退回光标行、名字发不出 wire 请求的剔掉。**不在这儿另起一份**:
    /// 两处各写一遍,改对一处漏改另一处就会静默分叉(那条自己的文档里
    /// 说的正是这件事)。
    ///
    /// 差别只有一处:**怎么拼绝对路径**。远端按 POSIX(`/`),本地按平台
    /// 分隔符 —— `C:\work/sub` 虽然打得开,粘进 PowerShell 就很难看,而
    /// 「粘到别处去」正是这个功能的全部用途。
    pub fn copy_targets(&self, column: super::PanelColumn) -> Vec<RemotePath> {
        self.picked_entries()
            .into_iter()
            .filter(|e| e.name.is_operable())
            .map(|e| match column {
                super::PanelColumn::Remote => self.cwd.join(e.name.as_bytes()),
                super::PanelColumn::Local => super::local::join_local(&self.cwd, e.name.as_bytes()),
            })
            .collect()
    }

    /// 点了一行。`ctrl` = 切换单条,`shift` = 从锚点到这里的闭区间,
    /// 都不按 = 只选这一条。
    ///
    /// **范围按可见行序算**(`rows()`),不是 `entries` 的存储序:点过列头
    /// 重排、或关着隐藏文件时,用户说的「从这儿到那儿」指的是他眼里看到
    /// 的那一段。按存储序算会把一条他从没见过的 `.env` 选进删除列表。
    pub fn click_row(&mut self, name: &RemotePath, ctrl: bool, shift: bool) {
        if shift {
            let Some(anchor) = self.anchor.clone() else {
                self.select_only(name);
                return;
            };
            let order: Vec<RemotePath> = self.rows().into_iter().map(|e| e.name.clone()).collect();
            let (Some(a), Some(b)) = (
                order.iter().position(|p| *p == anchor),
                order.iter().position(|p| p == name),
            ) else {
                // 锚点已经不在可见行里(被过滤掉 / 刷新后没了)——
                // 退化成平点,不猜用户想选哪一段。
                self.select_only(name);
                return;
            };
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            self.selected = order[lo..=hi].iter().cloned().collect();
            self.cursor = Some(name.clone());
            // 锚点**不动** —— 动了的话连续 Shift 点会变成一段接一段。
            return;
        }
        if ctrl {
            if !self.selected.remove(name) {
                self.selected.insert(name.clone());
            }
            self.cursor = Some(name.clone());
            self.anchor = Some(name.clone());
            return;
        }
        self.select_only(name);
    }

    /// F415:Ctrl+A 全选。返回有没有选中任何东西(空目录 `false`)。
    ///
    /// 取 `rows()` 不取 `entries`,理由同 `click_row` 的范围选择:关着隐藏
    /// 文件时,全选后按 Delete 不该删到一条用户从没见过的 `.env`。
    /// 光标已在可见行上就不动(用户正看着它);否则落到第一行,锚点跟光标走。
    pub fn select_all(&mut self) -> bool {
        let names: Vec<RemotePath> = self.rows().into_iter().map(|e| e.name.clone()).collect();
        let Some(first) = names.first().cloned() else {
            return false;
        };
        if !self.cursor.as_ref().is_some_and(|c| names.contains(c)) {
            self.cursor = Some(first);
        }
        self.anchor = self.cursor.clone();
        self.selected = names.into_iter().collect();
        true
    }

    /// 只选这一条,光标与锚点都落到它上面。
    pub fn select_only(&mut self, name: &RemotePath) {
        self.selected.clear();
        self.selected.insert(name.clone());
        self.cursor = Some(name.clone());
        self.anchor = Some(name.clone());
    }

    /// F292:按下一个可打印字符。返回有没有跳到某一行。
    ///
    /// 走 `rows()` 不走 `entries`:隐藏项过滤和排序都在那一层,遍历原始
    /// `entries` 会跳到一条**画不出来**的行上。命中后与 F218 同款:单选 +
    /// `scroll_to`(虚拟滚动下不置这个,跨大距离跳转用户看不见)。
    pub fn type_ahead(&mut self, ch: char, now: std::time::Instant) -> bool {
        let rows = self.rows();
        let (hit, st) = super::type_ahead::next_index(
            &rows,
            self.cursor.as_ref(),
            self.type_ahead.as_ref(),
            now,
            ch,
        );
        let name = hit.map(|ix| rows[ix].name.clone());
        drop(rows);
        self.type_ahead = Some(st);
        let Some(name) = name else {
            return false;
        };
        self.select_only(&name);
        self.scroll_to = Some(name);
        true
    }

    /// F150:栏底状态行的文案。
    ///
    /// 这一行同时是**用户唯一能看见的选中证据** —— 用户报过「按 Ctrl 点,
    /// 屏幕上完全没变化」,当时高亮画得比背景还暗,除了这行字之外没有任何
    /// 途径能分辨「没选上」和「选上了但看不见」。
    ///
    /// 两条口径:
    /// - 计数按**可见行**(`rows()`),不是 `entries.len()` —— 关着隐藏文件时
    ///   两者不一样,报存储数跟用户眼睛看到的对不上。
    /// - 体积只算文件。目录的 `size` 在 SFTP 里是元数据大小(常见 4096),
    ///   加进去给出的是个没有意义的数;而全选目录时干脆不拼体积,拼出来
    ///   「· 0 B」是在撒谎。
    pub fn status_text(&self) -> String {
        let rows = self.rows();
        let picked: Vec<&Entry> = rows
            .iter()
            .copied()
            .filter(|e| self.selected.contains(&e.name))
            .collect();
        if picked.is_empty() {
            return format!("{} 项", rows.len());
        }
        let bytes: u64 = picked
            .iter()
            .filter(|e| e.kind != EntryKind::Dir)
            .map(|e| e.size)
            .sum();
        let has_file = picked.iter().any(|e| e.kind != EntryKind::Dir);
        if has_file {
            format!("已选 {} 项 · {}", picked.len(), super::human_size(bytes))
        } else {
            format!("已选 {} 项", picked.len())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(name: &str, kind: EntryKind) -> Entry {
        Entry {
            name: RemotePath::from_bytes(name.as_bytes().to_vec()),
            kind,
            size: 0,
            mtime: 0,
            mode: 0o644,
            uid: 0,
            gid: 0,
            link_target: None,
        }
    }

    fn state() -> PaneState {
        PaneState::new(RemotePath::from_bytes(b"/home/u".to_vec()))
    }

    /// F218:目录列完之后,待亮的那一条要成为**唯一选中项 + 光标**,并留下
    /// 待滚动标记。
    ///
    /// 自证会变红:把 `accept` 里的 `self.take_reveal_pick()` 删掉。
    #[test]
    fn a_revealed_file_becomes_the_only_selection_and_asks_to_be_scrolled_to() {
        let mut s = state();
        s.reveal_pick = Some(RemotePath::from_bytes(b"b.txt".to_vec()));
        s.accept(
            s.request_seq,
            Ok(vec![
                e("a.txt", EntryKind::File),
                e("b.txt", EntryKind::File),
            ]),
        );
        assert_eq!(s.selected_paths().len(), 1, "该只选中一条:{:?}", s.selected);
        assert!(s.is_selected(&RemotePath::from_bytes(b"b.txt".to_vec())));
        assert_eq!(
            s.cursor.as_ref().map(|c| c.display().to_string()),
            Some("b.txt".into())
        );
        assert_eq!(
            s.scroll_to.as_ref().map(|c| c.display().to_string()),
            Some("b.txt".into()),
            "没留下待滚动标记 —— 大目录里那一条会被选中在视口外,用户看不见"
        );
        assert!(
            s.reveal_pick.is_none(),
            "待办该被消费掉,留着下次刷新会再改一次选中"
        );
    }

    /// F218:待亮的是隐藏文件时,**顺手打开隐藏文件开关** —— `rows()` 会把
    /// 它过滤掉,选中和滚动都落在一条画不出来的行上,用户看到的是「按了没反应」。
    ///
    /// F253 起 `show_hidden` **默认为真**,所以这条测试必须**先手工关掉它** ——
    /// 不关的话断言恒真,这条守护就废了(它守的恰恰是「用户特意藏起来之后,
    /// reveal 仍然掀得开」)。
    ///
    /// 自证会变红:把 `take_reveal_pick` 里那句 `self.show_hidden = true` 删掉。
    #[test]
    fn revealing_a_dotfile_turns_the_hidden_switch_on_so_it_is_actually_visible() {
        let mut s = state();
        s.show_hidden = false;
        assert!(!s.show_hidden, "前提:用户特意把隐藏项藏起来了");
        s.reveal_pick = Some(RemotePath::from_bytes(b".gitignore".to_vec()));
        s.accept(
            s.request_seq,
            Ok(vec![
                e(".gitignore", EntryKind::File),
                e("a.txt", EntryKind::File),
            ]),
        );
        assert!(s.show_hidden);
        assert!(
            s.rows().iter().any(|r| r.name.display() == ".gitignore"),
            "那一条仍然被过滤在可见行之外"
        );
    }

    /// F218:待亮的那一条这批里没有(被别人删了 / 传输途中刷新)——
    /// 什么都不动,不去乱选一条。
    #[test]
    fn a_reveal_target_that_is_not_in_the_listing_changes_nothing() {
        let mut s = state();
        s.reveal_pick = Some(RemotePath::from_bytes(b"gone.txt".to_vec()));
        s.accept(s.request_seq, Ok(vec![e("a.txt", EntryKind::File)]));
        assert!(s.selected.is_empty());
        assert!(s.scroll_to.is_none());
    }

    /// F52:没选中任何东西时,操作目标退化成光标那一条 —— 右键一条没选中的
    /// 行就发起传输是最常见的用法,这里空手而归的话菜单点了等于没点。
    #[test]
    fn nothing_selected_means_the_cursor_row_is_the_target() {
        let mut s = state();
        s.accept(
            s.request_seq,
            Ok(vec![
                e("a.txt", EntryKind::File),
                e("b.txt", EntryKind::File),
            ]),
        );
        s.cursor = Some(RemotePath::from_bytes(b"b.txt".to_vec()));
        let picked = s.picked_entries();
        assert_eq!(picked.len(), 1, "该退化成光标那一条:{picked:?}");
        assert_eq!(picked[0].name.display(), "b.txt");
    }

    /// F200:F2 就地改名 —— 进编辑态时缓冲要**预填当前名字**。
    /// 空着的话用户得从零打一遍,而改名十有八九只改末尾几个字。
    ///
    /// 自证会变红:把 `buf` 初值改成 `String::new()`。
    #[test]
    fn f2_starts_renaming_the_cursor_row_seeded_with_its_current_name() {
        let mut s = state();
        s.accept(s.request_seq, Ok(vec![e("notes.txt", EntryKind::File)]));
        s.cursor = Some(RemotePath::from_bytes(b"notes.txt".to_vec()));
        assert!(s.begin_rename(), "光标行在,该进得了编辑态");
        let r = s.rename_edit.as_ref().expect("没进编辑态");
        assert_eq!(r.from.display(), "notes.txt");
        assert_eq!(r.buf, "notes.txt", "缓冲没预填原名");
    }

    /// 发不出去的名字改不了名:`rename` 请求打不中那个文件,让用户进编辑态
    /// 敲半天再报一句 `NoSuchFile`,不如一开始就不让开始(与 `row()` 把这类
    /// 行画成 dim 是同一条判据)。
    ///
    /// 自证会变红:去掉 `begin_rename` 里的 `is_operable` 判断。
    #[test]
    fn a_name_we_cannot_send_cannot_be_renamed_in_place() {
        let mut s = state();
        let bad = Entry {
            name: RemotePath::from_bytes(vec![0xff, 0xfe]),
            ..e("x", EntryKind::File)
        };
        let name = bad.name.clone();
        s.accept(s.request_seq, Ok(vec![bad]));
        s.cursor = Some(name);
        assert!(!s.begin_rename(), "发不出去的名字不该能进编辑态");
        assert!(s.rename_edit.is_none());
    }

    /// 改名途中目录刷新、那一行没了(别人删了 / 传输完自动刷新)——
    /// 编辑态必须自己消失。留着的话回车会拿一个**已经不存在的原名**去
    /// 拼请求,而界面上那个输入框还浮在某一行上,指着的已经是另一个文件。
    /// 与 `selected`/`anchor` 存身份而不是下标是同一套自愈思路。
    ///
    /// 自证会变红:把 `accept` 里清 `rename_edit` 那一句删掉。
    #[test]
    fn a_refresh_that_loses_the_row_drops_the_rename_so_it_cannot_hit_another_file() {
        let mut s = state();
        s.accept(s.request_seq, Ok(vec![e("a.txt", EntryKind::File)]));
        s.cursor = Some(RemotePath::from_bytes(b"a.txt".to_vec()));
        assert!(s.begin_rename());
        s.accept(s.request_seq, Ok(vec![e("b.txt", EntryKind::File)]));
        assert!(s.rename_edit.is_none(), "那一行没了,编辑态还赖着");
    }

    /// 换目录 / 换机器时改名编辑态也要没。`begin_load` 之后列表是**另一个
    /// 目录**的,那个输入框会浮在一条毫不相干的行上,而回车拼出来的路径
    /// 用的是新 cwd —— 改的是另一台机器上的另一个文件。
    ///
    /// 自证会变红:把 `begin_load`/`invalidate` 里清 `rename_edit` 的那句删掉。
    #[test]
    fn leaving_the_directory_drops_the_rename_edit() {
        for nav in [0, 1] {
            let mut s = state();
            s.accept(s.request_seq, Ok(vec![e("a.txt", EntryKind::File)]));
            s.cursor = Some(RemotePath::from_bytes(b"a.txt".to_vec()));
            assert!(s.begin_rename());
            if nav == 0 {
                s.begin_load(RemotePath::from_bytes(b"/tmp".to_vec()));
            } else {
                s.invalidate();
            }
            assert!(s.rename_edit.is_none(), "换目录/换机器后编辑态还赖着");
        }
    }

    /// F219:进新建态之后,缓冲是空的、焦点待办是真。
    #[test]
    fn beginning_a_new_file_opens_an_empty_buffer_asking_for_focus() {
        let mut s = state();
        assert!(s.begin_new_file(), "该进得了新建态");
        let n = s.new_edit.as_ref().expect("没进新建态");
        assert_eq!(n.buf, "", "新建的输入框该是空的");
        assert!(n.focus_pending, "没要焦点 —— 用户得先拿鼠标点一下才能打字");
    }

    /// F219:两个就地输入框**不能同时活着** —— egui 里两个 `TextEdit` 会互抢
    /// 键盘焦点,先进编辑态那个永远 `lost_focus()` 不了、退不出来(F131 实测)。
    ///
    /// 自证会变红:把 `begin_new_file` 里清 `rename_edit` 的那句删掉。
    #[test]
    fn starting_a_new_file_cancels_an_in_flight_rename_and_the_other_way_round() {
        let mut s = state();
        s.accept(s.request_seq, Ok(vec![e("a.txt", EntryKind::File)]));
        s.cursor = Some(RemotePath::from_bytes(b"a.txt".to_vec()));
        assert!(s.begin_rename(), "前提:进得了改名态");
        assert!(s.begin_new_file());
        assert!(
            s.rename_edit.is_none(),
            "改名态还赖着 —— 两个输入框会互抢焦点"
        );

        let mut s = state();
        s.accept(s.request_seq, Ok(vec![e("a.txt", EntryKind::File)]));
        s.cursor = Some(RemotePath::from_bytes(b"a.txt".to_vec()));
        assert!(s.begin_new_file());
        assert!(s.begin_rename(), "前提:进得了改名态");
        assert!(s.new_edit.is_none(), "新建态还赖着 —— 同上");
    }

    /// F219:换目录 / 换机器之后,那个输入框回车拼出来的是**另一个目录**里的
    /// 路径 —— 必须清掉。
    ///
    /// 自证会变红:把 `begin_load`/`invalidate` 里清 `new_edit` 的那句删掉。
    #[test]
    fn leaving_the_directory_drops_the_new_file_edit() {
        for leave in [0u8, 1] {
            let mut s = state();
            assert!(s.begin_new_file());
            if leave == 0 {
                s.begin_load(RemotePath::from_bytes(b"/tmp".to_vec()));
            } else {
                s.invalidate();
            }
            assert!(s.new_edit.is_none(), "换目录/换机器后新建态还赖着");
        }
    }

    /// F220 复核(跨任务交叉面,F132 换节点静默剪到错误主机):`invalidate()`
    /// 必须推进 `paste_seq`,不能只碰 `request_seq`。这一栏要换机器了
    /// (或断线重连)—— 任何在这一刻**之前**冻结下来的 `paste_seq`(`Ctrl+V`
    /// 预检查的 `list_dir` 还在飞、或 `PasteConflict` 冲突框正开着等用户
    /// 选)都必须变成过期,否则 `decide_paste`/`dispatch_paste` 会认为它还
    /// 是最新的,把旧连接冻结的 `dst`/`clip` 派发到新连接的 client 上。
    ///
    /// 自证会变红:把 `invalidate()` 里新加的 `self.paste_seq += 1;` 删掉。
    #[test]
    fn switching_hosts_invalidates_any_in_flight_paste_sequence() {
        let mut s = state();
        let seq = s.begin_paste();
        s.invalidate();
        assert_ne!(
            s.paste_seq, seq,
            "invalidate() 之后 paste_seq 跟换机器之前冻结的那个值还一样 —— \
             换节点/断线重连不会让在途的粘贴预检查或还开着的冲突框变成过期"
        );
    }

    /// F219:`begin_rename` 清 `new_edit` 那句在**函数体第一句**,在
    /// 「有没有光标行」那道闸门之前 —— 空目录里打了一半新文件名,误按
    /// 或连按 F2(此时没有光标行,`begin_rename` 会返回 `false`),新建框
    /// 也该跟着让位,不能因为改名没进得去就赖着不走。
    ///
    /// 自证会变红:把 `begin_rename` 里 `self.new_edit = None;` 挪到
    /// `let Some(cur) = self.cursor.clone() else { return false; }` 之后。
    #[test]
    fn begin_rename_clears_the_new_file_edit_even_when_it_fails_to_start() {
        let mut s = state();
        assert!(s.begin_new_file(), "前提:进得了新建态");
        assert!(
            !s.begin_rename(),
            "前提:没有光标行,改名该失败 —— 否则这条测的是成功路径,缺口原样存在"
        );
        assert!(s.new_edit.is_none(), "改名失败也不该让新建框继续赖着");
    }

    /// F226:新建文件夹与新建文件共用同一个槽 —— 它们是**同一种交互的两个
    /// kind**,不是两套状态。共用槽让「互斥」成为类型上的事实,而不是两个
    /// 字段互相记得清对方(F219 已经为 rename/new 各写了一次清对方,再来
    /// 一个字段就是三处两两互清,漏一处就是两个 TextEdit 互抢焦点、
    /// 谁都退不出去)。
    ///
    /// 自证会变红:让 `begin_new_dir` 也传 `NewKind::File`。
    #[test]
    fn new_file_and_new_dir_share_one_slot_and_carry_their_kind() {
        let mut s = state();

        assert!(s.begin_new_file());
        assert_eq!(s.new_edit.as_ref().map(|n| n.kind), Some(NewKind::File));

        assert!(s.begin_new_dir());
        assert_eq!(
            s.new_edit.as_ref().map(|n| n.kind),
            Some(NewKind::Dir),
            "新建文件夹必须顶掉新建文件,而不是并存"
        );
        assert_eq!(s.new_edit.as_ref().map(|n| n.buf.as_str()), Some(""));
    }

    /// F226:新建文件夹同样与改名互斥,两个方向都要成立。
    ///
    /// 自证会变红:把 `begin_new` 里 `self.rename_edit = None;` 删掉(第一段红);
    /// 把 `begin_rename` 里 `self.new_edit = None;` 删掉(第二段红)。
    #[test]
    fn new_dir_and_rename_are_mutually_exclusive_both_ways() {
        let mut s = state();
        s.entries = vec![e("a.txt", EntryKind::File)];
        s.cursor = Some(RemotePath::from_bytes(b"a.txt".to_vec()));

        assert!(s.begin_rename(), "前提:进得了改名态");
        assert!(s.begin_new_dir());
        assert!(
            s.rename_edit.is_none(),
            "改名态还赖着 —— 两个输入框会互抢焦点"
        );

        assert!(s.begin_new_dir());
        assert!(s.begin_rename(), "前提:进得了改名态");
        assert!(s.new_edit.is_none(), "新建文件夹态还赖着 —— 同上");
    }

    /// F219:**刷新不清新建态** —— 它不绑任何已有行,清掉会把用户正在打的字
    /// 吞掉(与 `rename_edit` 的处置故意不同:那个绑着一条具体的行)。
    ///
    /// 自证会变红:在 `accept` 里加一句 `self.new_edit = None;`。
    #[test]
    fn a_refresh_keeps_the_new_file_edit_because_it_is_not_tied_to_any_row() {
        let mut s = state();
        assert!(s.begin_new_file());
        s.new_edit.as_mut().unwrap().buf = "half-typed".into();
        let seq = s.request_seq;
        assert!(s.accept(seq, Ok(vec![e("a.txt", EntryKind::File)])));
        assert_eq!(
            s.new_edit.as_ref().map(|n| n.buf.as_str()),
            Some("half-typed"),
            "刷新把用户正在打的字吞了"
        );
    }

    /// F202:删除目标是**绝对路径 + 是不是目录**。抽成一个函数是因为它有
    /// 两个调用方(确认框走的裸 Delete、免确认的 Shift+Del),两边算得
    /// 不一样的话,免确认那条路上没有任何东西会让用户发现 —— 而删除不可逆。
    ///
    /// 自证会变红:把 `cwd.join` 换成只给名字(路径就打到当前工作目录去了),
    /// 或者把 `EntryKind::Dir` 那个判断写反(递归删会落到普通文件上)。
    #[test]
    fn delete_targets_are_absolute_paths_paired_with_dir_flags() {
        let mut s = state();
        s.accept(
            s.request_seq,
            Ok(vec![e("a.txt", EntryKind::File), e("d", EntryKind::Dir)]),
        );
        s.selected = ["a.txt", "d"]
            .iter()
            .map(|n| RemotePath::from_bytes(n.as_bytes().to_vec()))
            .collect();
        let got: Vec<(String, bool)> = s
            .delete_targets()
            .into_iter()
            .map(|(p, d)| (p.display().to_string(), d))
            .collect();
        assert_eq!(
            got,
            // 顺序 = 可见行序(目录排在文件前),与确认框上逐条列出的
            // 顺序同源 —— 对账要对得上。
            vec![
                ("/home/u/d".to_string(), true),
                ("/home/u/a.txt".to_string(), false),
            ],
            "删除目标算错了"
        );
    }

    /// F250:「复制路径」的挑选判据跟删除逐字同源 —— 选中集优先、名字发不
    /// 出去的剔掉、顺序按可见行序。两处各写一遍就会静默分叉。
    ///
    /// 自证会变红:把 `copy_targets` 里的 `picked_entries()` 换成
    /// `rows()`(不看选中集,整目录全给),或者去掉 `is_operable` 那道过滤。
    #[test]
    fn copy_targets_pick_the_same_rows_delete_would() {
        let mut s = state();
        let bad = Entry {
            name: RemotePath::from_bytes(vec![0xff, 0xfe, b'.', b't', b'x', b't']),
            ..e("x", EntryKind::File)
        };
        s.accept(
            s.request_seq,
            Ok(vec![
                e("a.txt", EntryKind::File),
                e("d", EntryKind::Dir),
                bad,
            ]),
        );
        // **只选一条**:全选的话「看选中集」和「整目录全给」算出来一样,
        // 那条变异就杀不掉了(第一次写这条测试时正是这么恒绿的)。
        s.selected = ["a.txt"]
            .iter()
            .map(|n| RemotePath::from_bytes(n.as_bytes().to_vec()))
            .collect();
        let copied: Vec<String> = s
            .copy_targets(super::super::PanelColumn::Remote)
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        let deleted: Vec<String> = s
            .delete_targets()
            .iter()
            .map(|(p, _)| p.display().to_string())
            .collect();
        assert_eq!(copied, deleted, "两处挑的行不一样了");
        assert_eq!(
            copied,
            vec!["/home/u/a.txt"],
            "没按选中集挑 —— 用户选了一条,复制出来的却是整个目录"
        );
    }

    /// F250:本地栏拼绝对路径必须走 `join_local`(平台分隔符),不是远端
    /// 那份 POSIX 的 `cwd.join`。
    ///
    /// **在 Linux 上按值断言是恒绿的** —— 两者结果一模一样,只有 Windows
    /// 上才分得开(`C:\work/sub` vs `C:\work\sub`)。而这个功能的全部用途
    /// 就是「粘到别处去」,粘进 PowerShell 的那条斜杠混排没人想看。所以
    /// 这里扎的是源码结构:开发机上跑不出差别的判据,只能这么钉。
    ///
    /// 自证会变红:把 `Local` 那一支改成 `self.cwd.join(e.name.as_bytes())`。
    #[test]
    fn the_local_column_joins_with_the_platform_separator_not_a_posix_slash() {
        let src = include_str!("state.rs");
        let (production, _) = src
            .split_once("#[cfg(test)]")
            .expect("找不到 #[cfg(test)] 边界");
        let after = production
            .split("pub fn copy_targets")
            .nth(1)
            .expect("缺 copy_targets");
        let body = &after[..after.find("\n    }\n").expect("找不到函数结尾")];
        let local_at = body
            .find("PanelColumn::Local")
            .expect("copy_targets 不分栏了?");
        assert!(
            body[local_at..].contains("join_local"),
            "本地栏用了 POSIX 的 join —— Linux 上跑不出差别,Windows 上会拼出\
             `C:\\work/sub` 这种斜杠混排的路径"
        );
    }

    /// 发不出去的名字(收包时已被 lossy,`as_wire` 挡下)不许进删除列表:
    /// 请求打不中那个文件,留着只会让确认框上的计数多一条 —— 用户以为
    /// 删了 2 个,实际 1 个。
    ///
    /// 自证会变红:去掉 `is_operable` 那道过滤。
    #[test]
    fn a_name_we_cannot_send_never_becomes_a_delete_target() {
        let mut s = state();
        let bad = Entry {
            name: RemotePath::from_bytes(vec![0xff, 0xfe, b'.', b't', b'x', b't']),
            ..e("x", EntryKind::File)
        };
        assert!(!bad.name.is_operable(), "这个名字本该是发不出去的");
        s.accept(s.request_seq, Ok(vec![e("ok.txt", EntryKind::File), bad]));
        s.selected = s.entries.iter().map(|e| e.name.clone()).collect();
        let got = s.delete_targets();
        assert_eq!(got.len(), 1, "发不出去的名字混进来了:{got:?}");
        assert_eq!(got[0].0.display(), "/home/u/ok.txt");
    }

    /// 有选中集时**光标不额外算一条** —— 否则用户选了 3 个、光标停在第 4 个
    /// 上,会莫名其妙传 4 个文件。
    #[test]
    fn a_selection_wins_over_the_cursor_so_nothing_extra_is_transferred() {
        let mut s = state();
        s.accept(
            s.request_seq,
            Ok(vec![
                e("a.txt", EntryKind::File),
                e("b.txt", EntryKind::File),
                e("c.txt", EntryKind::File),
            ]),
        );
        s.selected = [RemotePath::from_bytes(b"a.txt".to_vec())]
            .into_iter()
            .collect();
        s.cursor = Some(RemotePath::from_bytes(b"c.txt".to_vec()));
        let names: Vec<String> = s
            .picked_entries()
            .iter()
            .map(|e| e.name.display().into_owned())
            .collect();
        assert_eq!(names, vec!["a.txt".to_string()], "光标那条被多算了进来");
    }

    /// 用户点得比网络快时,**后发先至的旧结果必须被丢掉** ——
    /// 否则界面会莫名其妙跳回上一个目录的内容。
    #[test]
    fn a_stale_listing_that_arrives_late_is_discarded() {
        let mut s = state();
        let first = s.begin_load(RemotePath::from_bytes(b"/a".to_vec()));
        let second = s.begin_load(RemotePath::from_bytes(b"/b".to_vec()));
        assert!(
            !s.accept(first, Ok(vec![e("stale", EntryKind::File)])),
            "旧结果该被丢弃"
        );
        assert!(s.entries.is_empty());
        assert!(s.accept(second, Ok(vec![e("fresh", EntryKind::File)])));
        assert_eq!(s.entries.len(), 1);
        assert_eq!(s.entries[0].name.display(), "fresh");
    }

    #[test]
    fn clicking_the_same_header_twice_flips_the_direction() {
        let mut s = state();
        assert_eq!((s.sort_key, s.sort_dir), (SortKey::Name, SortDir::Asc));
        s.click_header(SortKey::Name);
        assert_eq!(s.sort_dir, SortDir::Desc);
        s.click_header(SortKey::Size);
        assert_eq!(
            (s.sort_key, s.sort_dir),
            (SortKey::Size, SortDir::Asc),
            "换列回升序"
        );
    }

    /// D21:双击指向目录的链接**跟随进入**。
    #[test]
    fn a_symlink_to_a_directory_is_followed_on_enter() {
        let s = state();
        let mut link = e("l", EntryKind::Symlink);
        link.link_target = Some(RemotePath::from_bytes(b"/etc/nginx".to_vec()));
        assert_eq!(s.enter_target(&link).unwrap().as_bytes(), b"/etc/nginx");

        let mut rel = e("r", EntryKind::Symlink);
        rel.link_target = Some(RemotePath::from_bytes(b"sub".to_vec()));
        assert_eq!(s.enter_target(&rel).unwrap().as_bytes(), b"/home/u/sub");
    }

    /// D16 修订:名字发不出去 wire 请求的条目**连「进去」都不试** ——
    /// 发一个必然失败的请求只会给用户一条看不懂的错误。
    #[test]
    fn a_non_operable_entry_cannot_be_entered() {
        let s = state();
        let mut bad = e("x", EntryKind::Dir);
        bad.name = RemotePath::from_bytes(vec![0xff, 0xfe]);
        assert!(s.enter_target(&bad).is_none());
    }

    /// 实施期补丁的核心场景:名字是 `is_utf8() == true`(线上 lossy 过的
    /// `U+FFFD` 串),但 `is_operable() == false` —— 判据必须是后者,否则
    /// 这条会被当成好路径去「进入」,换回一条用户看不懂的 `NoSuchFile`。
    #[test]
    fn a_lossy_utf8_entry_with_replacement_chars_cannot_be_entered() {
        let s = state();
        let mut bad = e("x", EntryKind::Dir);
        bad.name = RemotePath::from_bytes("\u{fffd}\u{fffd}".as_bytes().to_vec());
        assert!(bad.name.is_utf8(), "前提:这一步的串本身是合法 UTF-8");
        assert!(s.enter_target(&bad).is_none());
    }

    #[test]
    fn a_plain_file_is_not_an_enter_target() {
        let s = state();
        assert!(s.enter_target(&e("a.txt", EntryKind::File)).is_none());
    }

    /// 点列头重排之后,选中的还得是**同一个文件**。
    ///
    /// 这条守的是 `selected` 存的是身份(`RemotePath`)而不是下标:存下标
    /// 的话重排后同一个下标指向的是另一条,高亮凭空跳走。本切片只是看着
    /// 别扭,等删除/改名接到选中项上,就是**对错文件下手**。
    #[test]
    fn re_sorting_keeps_the_selection_on_the_same_file() {
        let mut s = state();
        s.entries = vec![e("a.txt", EntryKind::File), e("z.txt", EntryKind::File)];
        s.load = Load::Ready;
        let picked = s.entries[0].name.clone(); // a.txt,此刻在第 0 行
        s.select_only(&picked);
        assert_eq!(s.rows()[0].name, picked);

        s.click_header(SortKey::Name); // 同一列再点 → 翻成降序

        assert_eq!(
            s.rows()[1].name,
            picked,
            "前提:重排确实把它挪到了另一行,否则这条测试什么也没守到"
        );
        assert!(s.is_selected(&picked), "选中跟着文件走,不跟着行号走");
    }

    fn ready(names: &[&str]) -> PaneState {
        let mut s = state();
        s.entries = names.iter().map(|n| e(n, EntryKind::File)).collect();
        s.load = Load::Ready;
        s
    }

    fn rp(name: &str) -> RemotePath {
        RemotePath::from_bytes(name.as_bytes().to_vec())
    }

    /// 平点一行:清空原有选择,只留这一条,光标与锚点都落到它上面。
    #[test]
    fn a_plain_click_selects_exactly_one_row() {
        let mut s = ready(&["a", "b", "c"]);
        s.click_row(&rp("a"), false, false);
        s.click_row(&rp("c"), false, false);
        assert_eq!(s.selected_paths(), vec![rp("c")], "平点该只剩最后点的那条");
        assert_eq!(s.cursor.as_ref(), Some(&rp("c")));
        assert_eq!(s.anchor.as_ref(), Some(&rp("c")));
    }

    /// Ctrl 点:切换那一条的选中态,其余不动。
    #[test]
    fn a_ctrl_click_toggles_one_row_without_clearing_the_rest() {
        let mut s = ready(&["a", "b", "c"]);
        s.click_row(&rp("a"), false, false);
        s.click_row(&rp("c"), true, false);
        assert_eq!(s.selected_paths(), vec![rp("a"), rp("c")]);
        // 再 Ctrl 点一次 c 应当取消它
        s.click_row(&rp("c"), true, false);
        assert_eq!(s.selected_paths(), vec![rp("a")]);
    }

    /// Shift 点:从锚点到这一条**闭区间**全选,按当前**可见行序**算 ——
    /// 不是按 `entries` 的存储顺序,也不是按字节序。
    #[test]
    fn a_shift_click_selects_the_inclusive_visible_range() {
        let mut s = ready(&["a", "b", "c", "d"]);
        s.click_row(&rp("b"), false, false); // 锚点 = b
        s.click_row(&rp("d"), false, true);
        assert_eq!(s.selected_paths(), vec![rp("b"), rp("c"), rp("d")]);
        assert_eq!(s.anchor.as_ref(), Some(&rp("b")), "Shift 不该挪动锚点");
        assert_eq!(s.cursor.as_ref(), Some(&rp("d")), "光标跟着走");
    }

    /// 反向 Shift(从下往上点)同样是闭区间。
    #[test]
    fn a_backwards_shift_click_selects_the_same_range() {
        let mut s = ready(&["a", "b", "c", "d"]);
        s.click_row(&rp("d"), false, false);
        s.click_row(&rp("b"), false, true);
        assert_eq!(s.selected_paths(), vec![rp("b"), rp("c"), rp("d")]);
    }

    /// 隐藏文件被过滤掉时,Shift 范围**不该把看不见的那条也选上** ——
    /// 用户选的是他看得见的那一段,删除确认框里冒出一条他从没见过的
    /// `.env` 是最坏的一种意外。
    #[test]
    fn a_shift_range_never_picks_up_rows_that_are_filtered_out() {
        let mut s = state();
        // 存储序里 `.secret` 夹在 a 与 c 中间 —— 按存储序算范围就会选中它。
        s.entries = vec![
            e("a", EntryKind::File),
            e(".secret", EntryKind::File),
            e("c", EntryKind::File),
        ];
        s.load = Load::Ready;
        s.show_hidden = false;
        assert_eq!(s.rows().len(), 2, "前提:隐藏项确实被过滤掉了");

        s.click_row(&rp("a"), false, false);
        s.click_row(&rp("c"), false, true);
        // 断言打在**原始选择集**上,不是 `selected_paths()` —— 后者自己又按
        // `rows()` 过滤了一遍,会把偷偷选进来的隐藏项遮住,断言就恒绿了。
        assert!(
            !s.is_selected(&rp(".secret")),
            "被过滤掉的隐藏项不该混进范围选择: {:?}",
            s.selected
        );
        assert_eq!(s.selected_paths(), vec![rp("a"), rp("c")]);
    }

    /// 换目录必须把选择集、光标、锚点一起清干净 —— 留着的话,新目录里
    /// 恰好同名的文件会凭空「已选中」,而删除是不可逆的。
    #[test]
    fn navigating_away_clears_the_whole_selection() {
        let mut s = ready(&["a", "b"]);
        s.click_row(&rp("a"), false, false);
        s.click_row(&rp("b"), true, false);
        s.begin_load(rp("/elsewhere"));
        assert!(s.selected.is_empty(), "换目录该清空选择集");
        assert!(s.cursor.is_none());
        assert!(s.anchor.is_none());
    }

    /// 刷新之后,**已经不在列表里的选中项要被丢掉**。留着的话,删除确认框
    /// 会列出一个远端已经没有的路径,用户点确认后收到一条 NoSuchFile,
    /// 完全不知道自己删的是什么。
    #[test]
    fn a_refresh_drops_selections_that_no_longer_exist() {
        let mut s = ready(&["a", "b"]);
        let seq = s.begin_load(rp("/home/u"));
        // `begin_load` 已经清了,这里手工放回去 —— 模拟「刷新当前目录时
        // 选中态还在」这个真实场景(刷新走的是同一条 accept 路径)。
        s.selected.insert(rp("a"));
        s.selected.insert(rp("b"));
        s.cursor = Some(rp("b"));
        s.anchor = Some(rp("b"));

        assert!(s.accept(seq, Ok(vec![e("a", EntryKind::File)])));

        assert_eq!(s.selected_paths(), vec![rp("a")], "没了的那条该被丢掉");
        assert!(s.cursor.is_none(), "光标指着的那条没了,光标也该清掉");
        assert!(s.anchor.is_none(), "锚点同理");
    }

    /// F132:换机器前作废这一栏 —— 三件事各自都能单独出事,逐条钉。
    ///
    /// 尤其**递增序号**那条:少了它,在途的那次列目录(内容来自**上一台**
    /// 机器)回来时序号照样对得上,会被当成新连接的结果收下,用户于是在
    /// B 机的面板里看着 A 机的目录 —— 而这正是 F132 要修的那类错位。
    ///
    /// 自证会变红:把 `invalidate` 里的 `request_seq += 1` / `load = Idle` /
    /// `clear_selection()` 分别删掉,对应断言各红一条。
    #[test]
    fn invalidating_a_pane_makes_the_in_flight_listing_of_the_old_host_stale() {
        let mut s = state();
        let stale = s.begin_load(rp("/srv"));
        s.selected.insert(rp("a"));
        s.cursor = Some(rp("a"));

        s.invalidate();

        assert!(
            !s.accept(stale, Ok(vec![e("from-old-host", EntryKind::File)])),
            "旧机器那次列目录还能被收下 —— 面板会显示另一台上的内容"
        );
        assert_eq!(
            s.load,
            Load::Idle,
            "留在 Loading 的话 trigger_sftp_open 会撞 already_loading 早退,面板永久转圈"
        );
        assert!(
            s.selected_paths().is_empty() && s.cursor.is_none(),
            "选中/光标指的是另一台上的文件,留着会让下一次操作打到不存在的路径"
        );
    }

    /// F218:换机器时那条「待亮的文件」也要作废 —— 它是**另一台**上的文件名。
    ///
    /// `invalidate` 递增了序号,所以旧那次列目录进不来;但新连接的**下一次**
    /// 列目录序号是对的,待办留着就会在新机器上找同名文件,恰好有一个就被
    /// 莫名其妙地选中并滚到跟前,而用户压根没在这台机器上按过那个键。
    ///
    /// 自证会变红:把 `invalidate` 里的 `self.reveal_pick = None;` 删掉。
    #[test]
    fn a_reveal_pick_does_not_survive_a_host_switch() {
        let mut s = state();
        s.reveal_pick = Some(rp("same-name.txt"));

        s.invalidate();
        let seq = s.begin_load(rp("/srv"));
        assert!(s.accept(seq, Ok(vec![e("same-name.txt", EntryKind::File)])));

        assert!(
            s.selected_paths().is_empty() && s.scroll_to.is_none(),
            "新机器上的同名文件被当成上一台的跳转目标亮起来了"
        );
    }

    /// F252:刚传进来的那些东西,在**它们落进的那个目录**里被选中。
    ///
    /// 传完会自动刷一次目录(`TransferDone` 那一支),而 `begin_load` 会
    /// `clear_selection` —— 高亮只能在刷新结果落地那一刻补上,不能提前写进
    /// `selected`(会被自己清掉)。
    ///
    /// 自证会变红:把 `accept` 里的 `self.take_arrival_marks()` 删掉。
    #[test]
    fn things_that_just_arrived_are_highlighted_once_the_directory_comes_back() {
        let mut s = state();
        s.arrival_marks.insert((rp("/home/u"), rp("new.bin")));
        let seq = s.begin_load(rp("/home/u"));
        assert!(s.accept(
            seq,
            Ok(vec![
                e("old.txt", EntryKind::File),
                e("new.bin", EntryKind::File)
            ])
        ));
        assert_eq!(
            s.selected_paths()
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>(),
            vec!["new.bin".to_string()],
            "刚传进来的那一条没亮"
        );
    }

    /// F252:标记记着**它落进的是哪个目录**。用户传完就切走了,别的目录里
    /// 恰好有个同名文件不该跟着亮起来。
    ///
    /// 这跟 `reveal_pick` 只存末段名字不同 —— 那一个是「这次列完就消费掉」
    /// 的一次性待办,而标记要在队列跑完之前一直留着(用户可以切走再切回来),
    /// 留着就必须认得出自己是谁家的。
    ///
    /// 自证会变红:把 `take_arrival_marks` 里比对目录那一句去掉。
    #[test]
    fn a_mark_only_lights_up_in_the_directory_it_landed_in() {
        let mut s = state();
        s.arrival_marks.insert((rp("/home/u"), rp("new.bin")));
        let seq = s.begin_load(rp("/srv/elsewhere"));
        assert!(s.accept(seq, Ok(vec![e("new.bin", EntryKind::File)])));
        assert!(
            s.selected_paths().is_empty(),
            "另一个目录里的同名文件被点亮了:{:?}",
            s.selected
        );
    }

    /// F252:标记是**追加**选中,不抢光标、不抢滚动 —— 那两样归 F218 的
    /// `reveal_pick`(用户亲手要求跳过去的那一条)。
    ///
    /// 顺序是硬的:`take_reveal_pick` 走的是 `select_only`(**清掉别的**),
    /// 标记必须在它之后追加。反过来写的话,凡是同一次刷新里既有跳转又有
    /// 传输完成,传进来的那些会被静默清光 —— 而这正是「粘贴完顺便跳过去」
    /// 的日常路径。
    ///
    /// 自证会变红:把 `accept` 里的 `take_arrival_marks()` 挪到
    /// `take_reveal_pick()` 前面。
    #[test]
    fn a_mark_is_added_to_the_selection_rather_than_replacing_the_revealed_row() {
        let mut s = state();
        s.arrival_marks.insert((rp("/home/u"), rp("new.bin")));
        s.reveal_pick = Some(rp("old.txt"));
        let seq = s.begin_load(rp("/home/u"));
        assert!(s.accept(
            seq,
            Ok(vec![
                e("old.txt", EntryKind::File),
                e("new.bin", EntryKind::File)
            ])
        ));
        assert_eq!(
            s.selected_paths()
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>(),
            vec!["new.bin".to_string(), "old.txt".to_string()],
            "两条该都亮着:跳转那条 + 刚传进来那条"
        );
        assert_eq!(
            s.cursor.as_ref().map(|c| c.display().to_string()),
            Some("old.txt".into()),
            "光标被标记抢走了 —— 它归用户亲手要求跳转的那一条"
        );
        assert_eq!(
            s.scroll_to.as_ref().map(|c| c.display().to_string()),
            Some("old.txt".into()),
            "待滚动标记被抢走了"
        );
    }

    /// F252:传进来的是隐藏文件(`.env` 这类)时顺手打开隐藏开关 ——
    /// 同 `revealing_a_dotfile_turns_the_hidden_switch_on…` 的理由:
    /// `rows()` 会把它过滤掉,亮在一条画不出来的行上等于没亮。
    ///
    /// F253 起 `show_hidden` **默认为真**,所以这条测试必须**先手工关掉它**。
    /// 不关的话下面那句 `assert!(s.show_hidden)` 恒真 —— 删掉
    /// `take_arrival_marks` 里的赋值它照样绿,这条守护就成了摆设。
    ///
    /// 自证会变红:把 `take_arrival_marks` 里那句 `self.show_hidden = true` 删掉。
    #[test]
    fn an_arrived_dotfile_turns_the_hidden_switch_on_so_it_is_actually_visible() {
        let mut s = state();
        s.show_hidden = false;
        s.arrival_marks.insert((rp("/home/u"), rp(".env")));
        let seq = s.begin_load(rp("/home/u"));
        assert!(s.accept(seq, Ok(vec![e(".env", EntryKind::File)])));
        assert!(s.show_hidden, "隐藏开关没打开,那一条根本画不出来");
        assert_eq!(s.selected_paths().len(), 1, "隐藏文件没亮:{:?}", s.selected);
    }

    /// F252:换机器时标记要作废 —— 同 `a_reveal_pick_does_not_survive_a_host_switch`
    /// 的理由,那些路径说的是**另一台**上的东西。
    ///
    /// 标记比 `reveal_pick` 更需要这一条:它是**留着的**(要撑到队列跑完),
    /// 不像 `reveal_pick` 列一次就被消费掉。
    ///
    /// 自证会变红:把 `invalidate` 里的 `self.arrival_marks.clear();` 删掉。
    #[test]
    fn arrival_marks_do_not_survive_a_host_switch() {
        let mut s = state();
        s.arrival_marks.insert((rp("/home/u"), rp("same-name.txt")));

        s.invalidate();
        let seq = s.begin_load(rp("/home/u"));
        assert!(s.accept(seq, Ok(vec![e("same-name.txt", EntryKind::File)])));

        assert!(
            s.selected_paths().is_empty(),
            "新机器上的同名文件被当成刚传进来的亮起来了"
        );
    }

    #[test]
    fn a_failed_load_clears_the_rows_and_keeps_the_reason() {
        let mut s = state();
        let seq = s.begin_load(RemotePath::from_bytes(b"/nope".to_vec()));
        assert!(s.accept(seq, Err("没有那个文件".into())));
        assert!(s.entries.is_empty());
        assert_eq!(s.load, Load::Failed("没有那个文件".into()));
    }

    /// 没选中时状态行报的是**可见行数**,不是 `entries.len()` ——
    /// 关着隐藏文件时两者不一样,报存储数就跟用户眼睛看到的对不上。
    ///
    /// F253 起默认显示隐藏项,所以要**先手工关掉**才制造得出「两者不一样」
    /// 那个局面 —— 不关的话可见行数恒等于 `entries.len()`,这条守护测不动
    /// 它要守的那件事。
    #[test]
    fn the_status_line_counts_visible_rows_when_nothing_is_selected() {
        let mut s = PaneState::new(rp("/"));
        s.show_hidden = false;
        s.entries = vec![
            e("a", EntryKind::File),
            e("b", EntryKind::File),
            e(".hidden", EntryKind::File),
        ];
        s.load = Load::Ready;
        assert_eq!(s.status_text(), "2 项", "隐藏文件不该计进去");
        s.show_hidden = true;
        assert_eq!(s.status_text(), "3 项");
    }

    /// 选中时报条数 + 体积。体积只算文件 —— 目录的 `size` 在 SFTP 里是元数据
    /// 大小(常见 4096),加进去给出的是一个没有意义的数。
    #[test]
    fn the_status_line_reports_the_selection_size_counting_files_only() {
        let mut s = PaneState::new(rp("/"));
        let mut big = e("big.bin", EntryKind::File);
        big.size = 2048;
        let mut small = e("small.txt", EntryKind::File);
        small.size = 1024;
        let mut dir = e("logs", EntryKind::Dir);
        dir.size = 4096;
        s.entries = vec![big, small, dir];
        s.load = Load::Ready;
        s.selected.insert(rp("big.bin"));
        s.selected.insert(rp("small.txt"));
        s.selected.insert(rp("logs"));
        assert_eq!(
            s.status_text(),
            "已选 3 项 · 3.0 KB",
            "3 条(含一个目录),体积只算两个文件的 2048+1024"
        );
    }

    /// 只选了目录 → **不拼体积**。拼出来是「已选 1 项 · 0 B」,而目录当然
    /// 不是 0 字节,那行字是在撒谎。
    #[test]
    fn a_directory_only_selection_omits_the_size_instead_of_claiming_zero_bytes() {
        let mut s = PaneState::new(rp("/"));
        let mut dir = e("logs", EntryKind::Dir);
        dir.size = 4096;
        s.entries = vec![dir];
        s.load = Load::Ready;
        s.selected.insert(rp("logs"));
        assert_eq!(s.status_text(), "已选 1 项");
    }

    /// F249:用户敲得比网络快 —— 后发先至的旧探测结果不能把新的顶掉。
    ///
    /// 自证会变红:把 `begin_probe` 里的 `self.probe_seq += 1;` 删掉。
    #[test]
    fn a_stale_path_probe_is_dropped() {
        let mut s = PaneState::new(rp("/"));
        let first = s.begin_probe();
        let second = s.begin_probe();
        assert!(!s.probe_is_current(first), "第一次的结果已经过期");
        assert!(s.probe_is_current(second), "最后一次的结果该收下");
    }

    /// F249:路径探测的序号与**列目录**的序号是两件事。混用一个的话,
    /// 「敲一次路径条」会把在途的列目录结果judge成过期、整栏卡在
    /// `Loading`(同 `paste_seq` 与 `request_seq` 分开的理由)。
    ///
    /// 自证会变红:把 `begin_probe` 改成 `self.request_seq += 1; self.request_seq`。
    #[test]
    fn probing_a_path_does_not_disturb_the_directory_request_sequence() {
        let mut s = PaneState::new(rp("/"));
        let list = s.begin_load(rp("/a"));
        s.begin_probe();
        assert!(
            s.accept(list, Ok(Vec::new())),
            "探测序号动了列目录那一条的序号 —— 这一份目录列表被当成过期丢掉了"
        );
    }

    /// F292:`type_ahead` 命中 → 单选到那一条 + 置 `scroll_to`(F218 同款,
    /// 渲染侧下一帧居中);状态记下来给下一键累积。没命中 → 选中不动,但
    /// 状态照记。
    ///
    /// 自证会变红:删掉 `self.scroll_to = Some(..)`(选中了却滚不到,虚拟
    /// 滚动下用户看不见);或删掉 `self.type_ahead = Some(st)`(第二键
    /// 永远累积不起来)。
    #[test]
    fn type_ahead_selects_the_hit_and_asks_the_view_to_scroll_there() {
        let mut st = PaneState::new(rp("/"));
        st.entries = vec![
            e("apple", EntryKind::File),
            e("banana", EntryKind::File),
            e("bean", EntryKind::File),
        ];
        st.load = Load::Ready;
        let t0 = std::time::Instant::now();
        assert!(st.type_ahead('b', t0));
        assert_eq!(
            st.cursor.as_ref().map(|c| c.as_bytes()),
            Some(&b"banana"[..])
        );
        assert_eq!(
            st.scroll_to.as_ref().map(|c| c.as_bytes()),
            Some(&b"banana"[..])
        );
        assert_eq!(st.selected.len(), 1);
        assert!(st.type_ahead('e', t0 + std::time::Duration::from_millis(200)));
        assert_eq!(
            st.cursor.as_ref().map(|c| c.as_bytes()),
            Some(&b"bean"[..]),
            "`be` 累积"
        );
        assert!(!st.type_ahead('z', t0 + std::time::Duration::from_millis(400)));
        assert_eq!(
            st.cursor.as_ref().map(|c| c.as_bytes()),
            Some(&b"bean"[..]),
            "没命中不动"
        );
    }

    /// 隐藏项关着时,`.` 开头的条目不参与定位(它们根本没画出来)。
    ///
    /// 自证会变红:把 `type_ahead` 里的 `self.rows()` 换成遍历 `self.entries`。
    #[test]
    fn type_ahead_only_walks_the_rows_that_are_actually_shown() {
        let mut st = PaneState::new(rp("/"));
        st.show_hidden = false;
        st.entries = vec![e(".bashrc", EntryKind::File), e("bin", EntryKind::File)];
        st.load = Load::Ready;
        let t0 = std::time::Instant::now();
        assert!(!st.type_ahead('.', t0));
        // 超过累积窗口,不然第二键会接在「.」后面变成找 `.b` 开头。
        assert!(st.type_ahead('b', t0 + std::time::Duration::from_millis(2000)));
        assert_eq!(st.cursor.as_ref().map(|c| c.as_bytes()), Some(&b"bin"[..]));
    }

    /// F415:Ctrl+A 全选**画得出来的行** —— 隐藏项关着时 `.env` 不进选中集,
    /// 否则全选后按 Delete 会删掉用户从没见过的文件。光标已在某行就不动,
    /// 没有光标落到第一行(F2/Enter 等单目标操作要有个对象)。
    ///
    /// 自证会变红:把 `select_all` 里的 `self.rows()` 换成 `self.entries`。
    #[test]
    fn select_all_takes_only_the_rows_that_are_shown() {
        let mut st = PaneState::new(rp("/"));
        st.show_hidden = false;
        st.entries = vec![
            e(".env", EntryKind::File),
            e("a", EntryKind::File),
            e("b", EntryKind::Dir),
        ];
        st.load = Load::Ready;
        assert!(st.select_all());
        assert_eq!(st.selected_paths(), vec![rp("a"), rp("b")]);
        assert!(!st.is_selected(&rp(".env")), "隐藏项被全选进去了");
        assert_eq!(st.cursor, Some(rp("a")), "没有光标时落到第一行");

        st.cursor = Some(rp("b"));
        assert!(st.select_all());
        assert_eq!(st.cursor, Some(rp("b")), "已有光标不该被挪走");

        st.entries.clear();
        st.clear_selection();
        assert!(!st.select_all(), "空目录没什么可选");
    }
}
