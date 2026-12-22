//! 布局树与磁盘格式的互转、恢复时的丢弃规则、窗口几何夹紧、落盘节流
//! (F37,设计 E5~E8)。**纯函数,零 egui/winit/wgpu/tokio**,可纯单测。
//!
//! 这里是 `mullion-core` 的运行时树(`Node`)与 `mullion-store` 的磁盘格式
//! (`SavedNodeEntry` 扁平前序编码)之间那一层。**它存在的全部理由是让这两个
//! 类型不互相认识**(设计 E4):store 一旦依赖 core,布局树就只剩一个真源,
//! 此后 core 每改一次 `Node` 就同时改了磁盘格式。
//!
//! `app.rs` 只做接线 —— 遍历标签、读窗口尺寸、写盘那几步要 `EventLoopProxy`
//! 和真实 `TabContent`,在无头容器里造不出来,所以判据全部搬到这里。

use mullion_core::layout::{Dir, Node, PaneId};
use mullion_store::layout::{SavedDir, SavedLayout, SavedNodeEntry, SavedWindow};
use mullion_store::{ProjectId, SessionId};

// ---------------------------------------------------------------- 树互转(E5)

fn to_saved_dir(d: Dir) -> SavedDir {
    match d {
        Dir::Horizontal => SavedDir::Horizontal,
        Dir::Vertical => SavedDir::Vertical,
    }
}

fn from_saved_dir(d: SavedDir) -> Dir {
    match d {
        SavedDir::Horizontal => Dir::Horizontal,
        SavedDir::Vertical => Dir::Vertical,
    }
}

/// F160:一个叶子的**身份** —— 它连的是哪条会话、当初在哪个 tmux 会话里。
///
/// 两个字段的真值源不同,别混:`session_id` 来自 `HostConn`(拨号参数的出处),
/// `tmux` 来自 F123/F124 远端标题上报的实测值(D1:配置只在实测为空时回落)。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LeafIdentity {
    pub session_id: Option<SessionId>,
    pub tmux: Option<String>,
    /// F317:这块 pane 属于哪个项目。恢复时据此重新选节点。
    pub project: Option<ProjectId>,
}

/// 运行时树 → 磁盘格式(前序遍历)。**丢掉 `PaneId`**,只留结构、比例与身份(E5/F160)。
///
/// `identity` 回答「这个 pane 该往盘上写什么身份」。**传闭包而不是 `&Workspace`**:
/// 同 `usable` 的 `known` —— 判据要能脱离一个真实工作区单测,而且这一层不该知道
/// 「身份是量出来的还是从盘上读回来的」(那条优先级在 app 侧的 `leaf_identity_of`,
/// 见设计 5.2②)。
pub fn to_entries(root: &Node, identity: &dyn Fn(PaneId) -> LeafIdentity) -> Vec<SavedNodeEntry> {
    let mut out = Vec::new();
    push_entries(root, identity, &mut out);
    out
}

fn push_entries(
    node: &Node,
    identity: &dyn Fn(PaneId) -> LeafIdentity,
    out: &mut Vec<SavedNodeEntry>,
) {
    match node {
        Node::Leaf(id) => {
            let i = identity(*id);
            out.push(SavedNodeEntry::leaf_with(i.session_id, i.tmux).with_project(i.project));
        }
        Node::Split { dir, ratio, a, b } => {
            out.push(SavedNodeEntry::split(to_saved_dir(*dir), *ratio));
            push_entries(a, identity, out);
            push_entries(b, identity, out);
        }
    }
}

/// F160 读回:磁盘编码里每个叶子的身份,**按前序**。
///
/// 顺序与 [`from_entries`] 发号的顺序完全一致 —— 先用 [`leaf_count`] 验过结构,
/// 之后线性过滤出来的叶子序就是前序叶子序(`is_leaf` 刻意不看身份字段,
/// 见 `SavedNodeEntry::is_leaf`)。两处各写一遍遍历会让某块 pane 接回另一块的
/// tmux 会话,而那种错位肉眼看不出来。
///
/// `tab_session` = `SavedTab::session_id`。叶子自己没记 session 时回落到它 ——
/// 旧版 exe 写出来的记录整份都没有叶子字段,靠这条降级成今天的标签级行为(D9)。
/// **回落只补 session,不补 tmux**:旧记录里根本没有实测名,凭空补一个就是猜。
///
/// `None` = 编码损坏(判据同 [`leaf_count`])。
pub fn leaf_identities(
    entries: &[SavedNodeEntry],
    tab_session: SessionId,
) -> Option<Vec<LeafIdentity>> {
    leaf_count(entries)?;
    Some(
        entries
            .iter()
            .filter(|e| e.is_leaf())
            .map(|e| LeafIdentity {
                session_id: e.session_id.or(Some(tab_session)),
                tmux: e.tmux.clone(),
                project: e.project,
            })
            .collect(),
    )
}

/// 磁盘格式 → 运行时树,叶子按前序用 `ids` 依次发号。
///
/// `None` = **编码损坏**:空数组、半拉的分割节点(见 `SavedNodeEntry::is_leaf`)、
/// 子树缺失、或尾部有多余项。`ids` 数量与叶子数对不上也返回 `None` ——
/// 调用方必须先用 [`leaf_count`] 算出要几个 id 再来调。
///
/// **尾部多余项也算坏**:一份「前面能拼出完整的树、后面还挂着几项」的数据
/// 说明写它的人跟读它的人对格式的理解不一致,这时候按前缀凑合恢复出来的
/// 布局是猜的。
/// **不先调 [`leaf_count`] 去验一遍**:那样的话下面这些检查全都够不着,
/// 改坏了一条测试都不红 —— 看着像防线,实际是没人守的死代码(变异验收
/// 当场发现)。这里自己验,`leaf_count` 只负责回答调用方「要开几个 pane」。
pub fn from_entries(entries: &[SavedNodeEntry], ids: &[PaneId]) -> Option<Node> {
    let mut at = 0usize;
    let mut next_id = 0usize;
    let node = take_node(entries, &mut at, ids, &mut next_id)?;
    // 尾部有多余项 / id 数比叶子多:两边对格式的理解不一致,按前缀凑合
    // 恢复出来的布局是猜的。
    if at != entries.len() || next_id != ids.len() {
        return None;
    }
    Some(node)
}

fn take_node(
    entries: &[SavedNodeEntry],
    at: &mut usize,
    ids: &[PaneId],
    next_id: &mut usize,
) -> Option<Node> {
    let e = entries.get(*at)?;
    *at += 1;
    match (e.dir, e.ratio) {
        (None, None) => {
            let id = *ids.get(*next_id)?;
            *next_id += 1;
            Some(Node::Leaf(id))
        }
        (Some(dir), Some(ratio)) => {
            let a = take_node(entries, at, ids, next_id)?;
            let b = take_node(entries, at, ids, next_id)?;
            Some(Node::Split {
                dir: from_saved_dir(dir),
                // 落盘的比例可能被手改成 0 / 1 / NaN。夹到 `split_pane` 用的
                // 同一个开区间里 —— 0 或 1 会让一个 pane 收成 0 像素、NaN 会
                // 让 wgpu 拿到 NaN 尺寸(见 docs/gui-render-gotchas.md)。
                ratio: sane_ratio(ratio),
                a: Box::new(a),
                b: Box::new(b),
            })
        }
        // 半拉的分割节点:有 dir 没 ratio(或反过来)。不猜,判坏。
        _ => None,
    }
}

/// 比例夹进 `(0, 1)`。NaN 一律回落 0.5。
fn sane_ratio(r: f32) -> f32 {
    if r.is_nan() {
        return 0.5;
    }
    r.clamp(0.05, 0.95)
}

/// 焦点 pane 在**前序叶子序**里排第几(E5:磁盘上只存序号,不存 `PaneId`)。
///
/// 顺序必须与 [`to_entries`] 一致 —— 两处各写一遍遍历的话,焦点会在恢复时
/// 落到另一个 pane 上,而这种错位肉眼几乎看不出来(用户只会觉得"打字打到
/// 了另一格"),所以两者共用同一条前序约定,并配了一条对拍测试。
///
/// 焦点不在树上(理论上不会发生)时返回 0。
pub fn focus_leaf_index(root: &Node, focus: PaneId) -> usize {
    let mut seen = 0usize;
    find_leaf(root, focus, &mut seen).unwrap_or(0)
}

fn find_leaf(node: &Node, focus: PaneId, seen: &mut usize) -> Option<usize> {
    match node {
        Node::Leaf(id) => {
            if *id == focus {
                Some(*seen)
            } else {
                *seen += 1;
                None
            }
        }
        Node::Split { a, b, .. } => find_leaf(a, focus, seen).or_else(|| find_leaf(b, focus, seen)),
    }
}

/// 这份编码里有几个叶子。`None` = 编码损坏(判据同 [`from_entries`])。
pub fn leaf_count(entries: &[SavedNodeEntry]) -> Option<usize> {
    let mut at = 0usize;
    let mut leaves = 0usize;
    scan(entries, &mut at, &mut leaves)?;
    if at != entries.len() || leaves == 0 {
        return None;
    }
    Some(leaves)
}

fn scan(entries: &[SavedNodeEntry], at: &mut usize, leaves: &mut usize) -> Option<()> {
    let e = entries.get(*at)?;
    *at += 1;
    match (e.dir, e.ratio) {
        (None, None) => {
            *leaves += 1;
            Some(())
        }
        (Some(_), Some(_)) => {
            scan(entries, at, leaves)?;
            scan(entries, at, leaves)
        }
        _ => None,
    }
}

// ------------------------------------------------------------ 丢弃规则(E6)

/// 过滤掉恢复不出来的标签,并把 `active_tab` 夹回合法范围。
///
/// `known` 回答「这个会话 id 现在还在库里吗」。传闭包而不是 `&SessionStore`:
/// store 打不开时(keyring 不可用)照样要能跑这段判据,而且这样才测得动。
///
/// 三条丢弃规则(设计 E6),每条都配了测试:
/// 1. 会话已被删 → 丢这个标签(留着只会给出一个点了必然失败的「重连」)。
/// 2. 树编码损坏 → 丢这个标签(见 [`leaf_count`])。
/// 3. 上面两条丢完之后 `active_tab` 越界 → 夹到 0。
///
/// **绝不因为一个坏标签就丢整份布局**:四个标签里有一个的会话被删了,
/// 用户要的是另外三个照常回来。
pub fn usable(mut layout: SavedLayout, known: &dyn Fn(SessionId) -> bool) -> SavedLayout {
    layout
        .tabs
        .retain(|t| known(t.session_id) && leaf_count(&t.tree).is_some());
    if layout.active_tab >= layout.tabs.len() {
        layout.active_tab = 0;
    }
    layout
}

/// F417:一个窗口只有一个标签 —— 现场只取存盘时的**活动**标签,其余丢掉。
///
/// 旧版本(标签栏已隐藏但仍会开新标签)写出的多标签记录里,非活动标签是用户
/// 看不见的那些;恢复它们只会再造出看不见的标签。先于 [`usable`] 调:后者
/// 丢标签时不修正 `active_tab`,先筛会让下标指到别的标签上。
/// `active_tab` 越界(手改过)时取第一个。
pub fn active_only(mut layout: SavedLayout) -> SavedLayout {
    let ix = if layout.active_tab < layout.tabs.len() {
        layout.active_tab
    } else {
        0
    };
    layout.tabs = layout.tabs.into_iter().nth(ix).into_iter().collect();
    layout.active_tab = 0;
    layout
}

/// 焦点叶子序号夹回合法范围。越界 = 树被改小了,焦点落回第一个叶子。
pub fn sane_focus_leaf(focus_leaf: usize, leaves: usize) -> usize {
    if leaves == 0 || focus_leaf >= leaves {
        0
    } else {
        focus_leaf
    }
}

// -------------------------------------------------------- 窗口几何夹紧(E8)

/// 一块显示器的工作区(逻辑点)。
///
/// **winit 的 `MonitorHandle` 不进这一层** —— 它在无头容器里构造不出来,
/// 让它进来就等于把「窗口会不会恢复到看不见的地方」这条判据变成只能靠人眼验。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl MonitorRect {
    fn intersects(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        x < self.x + self.width && x + w > self.x && y < self.y + self.height && y + h > self.y
    }
}

/// 窗口尺寸下界(逻辑点)。
///
/// 存到一个 0×0 会发生:Windows 最小化时会送 `Resized(0,0)`
/// (见 `window_state.rs`),若快照恰好在那一帧拍下,恢复出来就是个抓不住的
/// 窗口。下界比「能看见菜单栏和一行终端」再宽裕一点。
pub const MIN_W: f32 = 480.0;
pub const MIN_H: f32 = 320.0;

/// 恢复窗口时真正要用的几何。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RestoredWindow {
    pub width: f32,
    pub height: f32,
    /// `None` = **不设位置**,交给窗口管理器摆(见 [`clamp_to_monitors`])。
    pub pos: Option<(f32, f32)>,
    pub maximized: bool,
}

/// 把保存下来的窗口几何夹回「这次开机看得见的地方」(E8)。
///
/// 位置只有两种结果:**原样用**或**整个丢掉**。不做「夹到最近的边」——
/// 夹出来的位置多半压在任务栏底下或死贴屏幕边缘,比让窗口管理器自己摆更差,
/// 而且用户会以为是程序把窗口挪走了。
///
/// `monitors` 为空(拿不到显示器列表)时保守处理:**丢掉位置**。宁可让 WM
/// 摆一次,也不要把窗口恢复到一个可能不存在的坐标上——那是「双击了图标,
/// 任务栏有它,屏幕上找不到」这类最难自查的故障。
pub fn clamp_to_monitors(saved: SavedWindow, monitors: &[MonitorRect]) -> RestoredWindow {
    let width = sane_side(saved.width, MIN_W);
    let height = sane_side(saved.height, MIN_H);
    let pos = match (saved.x, saved.y) {
        (Some(x), Some(y))
            if x.is_finite()
                && y.is_finite()
                && monitors.iter().any(|m| m.intersects(x, y, width, height)) =>
        {
            Some((x, y))
        }
        _ => None,
    };
    RestoredWindow {
        width,
        height,
        pos,
        maximized: saved.maximized,
    }
}

fn sane_side(v: f32, min: f32) -> f32 {
    if v.is_finite() && v > min {
        v
    } else {
        min
    }
}

// ------------------------------------------------------------ 落盘节流(E7)

/// 两次落盘之间至少隔这么久。
///
/// 拖分隔条是**每帧**都在变的动作,而落盘是「写临时文件 + rename」的原子写。
/// 不节流就是拖一秒往磁盘扔上百个文件。代价写在设计 E7:进程被杀时最后
/// 这段时间内的布局变化会丢,恢复出来的分屏比例是两秒前的。
pub const FLUSH_INTERVAL_MS: u64 = 2000;

/// 这一刻该不该把布局写盘。
///
/// **不脏就一定不写** —— 没有这一条,空闲时每 2 秒也会写一次盘,笔记本上
/// 就是硬盘永远睡不下去。
pub fn should_flush(dirty: bool, since_last_ms: u64) -> bool {
    dirty && since_last_ms >= FLUSH_INTERVAL_MS
}

#[cfg(test)]
mod tests {
    use super::*;
    use mullion_store::layout::{SavedTab, SavedTabKind};

    fn ids(n: u32) -> Vec<PaneId> {
        (1..=n).map(PaneId).collect()
    }

    /// H(1, V(2, 3)) —— 一棵不对称、两种方向、两个不同 ratio 的树。
    /// 对称的树测不出「a/b 搞反了」。
    fn sample_tree() -> Node {
        Node::Split {
            dir: Dir::Horizontal,
            ratio: 0.25,
            a: Box::new(Node::Leaf(PaneId(1))),
            b: Box::new(Node::Split {
                dir: Dir::Vertical,
                ratio: 0.75,
                a: Box::new(Node::Leaf(PaneId(2))),
                b: Box::new(Node::Leaf(PaneId(3))),
            }),
        }
    }

    /// E5 的核心:结构与比例逐字段回来,`PaneId` 按传入的新号重发。
    ///
    /// 自证会变红:`push_entries` 里把 a/b 的顺序对调、或 `to_saved_dir`
    /// 把两个方向映反。
    #[test]
    fn a_tree_round_trips_through_the_flat_encoding() {
        let before = sample_tree();
        let entries = to_entries(&before, &|_| LeafIdentity::default());
        let after = from_entries(&entries, &ids(3)).expect("三个叶子三个 id,该拼得出来");
        assert_eq!(after, before, "编码:{entries:?}");
    }

    /// `focus_leaf_index` 与 `to_entries` 必须走同一条前序。**对拍**:
    /// 逐个叶子问一遍「你排第几」,答案必须正好是 0..n 且顺序与
    /// `from_entries` 发号的顺序一致 —— 后者是恢复时真正决定「第 k 个叶子
    /// 拿到哪个 `PaneId`」的那段代码。
    ///
    /// 两处各写一遍遍历时的现象是「恢复后光标在另一格里」,肉眼几乎看不出来,
    /// 所以必须机械对拍,不能靠读代码确认。
    ///
    /// 自证会变红:`find_leaf` 里把 `a`/`b` 的先后对调。
    #[test]
    fn the_focus_index_counts_leaves_in_the_same_order_the_encoder_writes_them() {
        let tree = sample_tree();
        let entries = to_entries(&tree, &|_| LeafIdentity::default());
        let rebuilt = from_entries(&entries, &ids(3)).expect("三个叶子三个 id");
        // `from_entries` 按前序把 ids(3) = [1,2,3] 发下去,所以「叶子 k 的
        // PaneId」就是 `ids(3)[k]`;拿它反问 `focus_leaf_index`,必须得回 k。
        for (k, id) in ids(3).into_iter().enumerate() {
            assert_eq!(
                focus_leaf_index(&rebuilt, id),
                k,
                "第 {k} 个叶子({id:?})的前序序号对不上 —— 存焦点和恢复焦点\
                 用的不是同一条遍历,恢复后光标会落到别的 pane 上"
            );
        }
    }

    /// 焦点不在树上(理论上不会发生)时落回 0,不 panic —— 快照是每两秒跑
    /// 一次的后台动作,为它崩掉整个进程不成比例。
    #[test]
    fn an_unknown_focus_falls_back_to_the_first_leaf() {
        assert_eq!(focus_leaf_index(&sample_tree(), PaneId(99)), 0);
    }

    /// 恢复用的是**新发的号**,不是保存时的号 —— `PaneId` 跨重启没有意义(E5)。
    #[test]
    fn leaves_are_renumbered_in_preorder_with_the_ids_given() {
        let entries = to_entries(&sample_tree(), &|_| LeafIdentity::default());
        let fresh = vec![PaneId(40), PaneId(41), PaneId(42)];
        let tree = from_entries(&entries, &fresh).unwrap();
        assert_eq!(
            mullion_core::layout::leaves(&tree),
            fresh,
            "叶子必须按前序拿到 ids 的顺序 —— 顺序错了,焦点叶子序号就指错 pane"
        );
    }

    /// F160:每个叶子写进盘里的身份,是**它自己那块 pane** 的,不是标签默认的。
    ///
    /// 用户「换节点」把第二块 pane 搬到别的机器上之后,`ws.hosts` 里有两台,
    /// 而磁盘上只记得第一台 —— 恢复时所有 pane 一起拨向那一个会话
    /// (spec §1.1 症状②)。
    ///
    /// 自证会变红:把 `to_entries` 传给 `identity` 的 `PaneId` 换成恒定的
    /// 第一个叶子 id。
    #[test]
    fn a_leaf_carries_the_host_it_was_actually_on_not_the_tab_default() {
        let tree = sample_tree(); // 叶子按前序是 PaneId(1), PaneId(2), PaneId(3)
        let entries = to_entries(&tree, &|id: PaneId| LeafIdentity {
            session_id: Some(SessionId(u64::from(id.0) * 10)),
            tmux: Some(format!("s{}", id.0)),
            project: None,
        });
        let leaves: Vec<&SavedNodeEntry> = entries.iter().filter(|e| e.is_leaf()).collect();
        assert_eq!(leaves.len(), 3);
        assert_eq!(leaves[0].session_id, Some(SessionId(10)));
        assert_eq!(leaves[1].session_id, Some(SessionId(20)));
        assert_eq!(leaves[2].session_id, Some(SessionId(30)));
        assert_eq!(leaves[2].tmux.as_deref(), Some("s3"));
    }

    /// F160:分割节点上**恒无身份**。有的话文件里会出现一个语义不明的
    /// 「有 dir 又有 session_id」的项,下一版读它的人无从判断该信哪个。
    #[test]
    fn a_split_node_never_carries_an_identity() {
        let entries = to_entries(&sample_tree(), &|_| LeafIdentity {
            session_id: Some(SessionId(9)),
            tmux: Some("x".into()),
            project: Some(ProjectId(5)),
        });
        for e in entries.iter().filter(|e| !e.is_leaf()) {
            assert_eq!(e.session_id, None, "分割节点带上了身份:{e:?}");
            assert_eq!(e.tmux, None, "分割节点带上了身份:{e:?}");
            assert_eq!(e.project, None, "分割节点带上了项目:{e:?}");
        }
    }

    /// F160 读回:身份按**前序**给出来,顺序与 `from_entries` 发号的顺序一致。
    ///
    /// 错位的现象是「某块 pane 接回了另一块的 tmux 会话」,肉眼看不出来,
    /// 所以必须机械对拍。
    #[test]
    fn identities_come_back_in_the_same_preorder_the_ids_are_handed_out() {
        let entries = to_entries(&sample_tree(), &|id: PaneId| LeafIdentity {
            session_id: Some(SessionId(u64::from(id.0))),
            tmux: Some(format!("s{}", id.0)),
            project: Some(ProjectId(u64::from(id.0) + 100)),
        });
        let got = leaf_identities(&entries, SessionId(99)).expect("结构完整");
        assert_eq!(
            got.iter().map(|i| i.tmux.clone()).collect::<Vec<_>>(),
            vec![
                Some("s1".to_string()),
                Some("s2".to_string()),
                Some("s3".to_string())
            ]
        );
        // F317:项目 id 随叶子走、同样按前序读回(写进去再读回,不变形)。
        assert_eq!(
            got.iter().map(|i| i.project).collect::<Vec<_>>(),
            vec![
                Some(ProjectId(101)),
                Some(ProjectId(102)),
                Some(ProjectId(103))
            ],
            "F317:项目 id 没有跟着叶子经 to_entries/leaf_identities 一个来回"
        );
    }

    /// D9 降级:旧版 exe 写的记录(叶子没有身份字段)回落到 `SavedTab::session_id`
    /// —— 也就是今天的标签级行为。没有这条,升级后第一次启动会把所有叶子都
    /// 判成「没有身份」。
    ///
    /// 自证会变红:把 `leaf_identities` 里的 `.or(Some(tab_session))` 去掉。
    #[test]
    fn an_old_record_without_leaf_fields_falls_back_to_the_tab_session() {
        let old = vec![
            SavedNodeEntry::split(SavedDir::Horizontal, 0.5),
            SavedNodeEntry::leaf(),
            SavedNodeEntry::leaf(),
        ];
        let got = leaf_identities(&old, SessionId(42)).expect("结构完整");
        assert_eq!(got.len(), 2);
        assert!(got.iter().all(|i| i.session_id == Some(SessionId(42))));
        assert!(
            got.iter().all(|i| i.tmux.is_none()),
            "旧记录里没有实测 tmux 名,不许凭空补一个"
        );
    }

    /// 回落**只填 session,不填 tmux**;而叶子自己记了 session 时不许被标签的
    /// 那个盖掉。两条分支各喂一种输入 —— 只喂一种的话,两道防御会互相掩护
    /// (`subagent-driven-review-lessons` 记的恒绿模式)。
    #[test]
    fn a_leaf_that_recorded_its_own_session_is_not_overwritten_by_the_tab_default() {
        let mixed = vec![
            SavedNodeEntry::split(SavedDir::Horizontal, 0.5),
            SavedNodeEntry::leaf_with(Some(SessionId(7)), Some("web01".into())),
            SavedNodeEntry::leaf(),
        ];
        let got = leaf_identities(&mixed, SessionId(3)).expect("结构完整");
        assert_eq!(got[0].session_id, Some(SessionId(7)), "被标签默认盖掉了");
        assert_eq!(got[0].tmux.as_deref(), Some("web01"));
        assert_eq!(got[1].session_id, Some(SessionId(3)), "该回落的没回落");
        assert_eq!(got[1].tmux, None);
    }

    /// 坏编码给 `None`,判据与 `leaf_count` 同源 —— 两处各写一遍的话,会出现
    /// 「树拼不出来但身份表拼出来了」这种谁也想不到的中间状态。
    #[test]
    fn a_corrupt_encoding_has_no_identities_either() {
        assert_eq!(leaf_identities(&[], SessionId(1)), None);
        assert_eq!(
            leaf_identities(
                &[SavedNodeEntry::split(SavedDir::Vertical, 0.5)],
                SessionId(1)
            ),
            None
        );
    }

    #[test]
    fn a_single_leaf_tree_round_trips() {
        let one = Node::Leaf(PaneId(9));
        let entries = to_entries(&one, &|_| LeafIdentity::default());
        assert_eq!(entries.len(), 1);
        assert_eq!(leaf_count(&entries), Some(1));
        assert_eq!(
            from_entries(&entries, &[PaneId(5)]),
            Some(Node::Leaf(PaneId(5)))
        );
    }

    /// 损坏的编码一律 `None`,**不猜**。每一条都对应一种手改/半截写入。
    ///
    /// 自证会变红:把 `from_entries` 尾部那句 `at != entries.len()` 删掉,
    /// 或把 `take_node` 的 `_ => None` 改成当叶子处理。
    #[test]
    fn corrupt_encodings_are_rejected_rather_than_guessed_at() {
        let split = SavedNodeEntry::split(SavedDir::Horizontal, 0.5);
        let leaf = SavedNodeEntry::leaf();
        let half = SavedNodeEntry {
            dir: Some(SavedDir::Horizontal),
            ratio: None,
            ..Default::default()
        };

        assert_eq!(leaf_count(&[]), None, "空数组:没有树");
        assert_eq!(
            leaf_count(std::slice::from_ref(&split)),
            None,
            "分割节点缺了两棵子树"
        );
        assert_eq!(
            leaf_count(&[split.clone(), leaf.clone()]),
            None,
            "分割节点只有一棵子树"
        );
        assert_eq!(
            leaf_count(&[leaf.clone(), leaf.clone()]),
            None,
            "尾部有多余项"
        );
        assert_eq!(
            leaf_count(&[half.clone(), leaf.clone(), leaf.clone()]),
            None,
            "半拉的分割节点"
        );

        assert_eq!(from_entries(&[], &[]), None);
        assert_eq!(
            from_entries(&[leaf.clone(), leaf.clone()], &ids(2)),
            None,
            "尾部多余项"
        );
        assert_eq!(
            from_entries(&[split.clone(), leaf.clone(), leaf.clone()], &ids(3)),
            None,
            "id 数比叶子多:调用方算错了,不该悄悄用前两个"
        );
        assert_eq!(
            from_entries(&[split.clone(), leaf.clone(), leaf.clone()], &ids(1)),
            None,
            "id 数比叶子少"
        );
        // 半拉的分割节点**不许被当成叶子**。要用「零个 id」这种刁钻输入才
        // 分辨得出来:`from_entries` 尾部还有一道「id 数对不上」的检查,
        // 正常的 id 数会把这条差异掩盖掉(变异验收发现,`take_node` 的
        // `_ => None` 分支原本一条测试都够不着)。
        assert_eq!(
            from_entries(&[half], &[]),
            None,
            "半拉的分割节点被当成了叶子"
        );
    }

    /// 手改出来的极端比例会让一个 pane 收成 0 像素;NaN 会一路传到 wgpu
    /// 的表面尺寸(`docs/gui-render-gotchas.md` 记的坑)。落盘的数是**外部
    /// 输入**,进来就要夹。
    #[test]
    fn insane_ratios_from_a_hand_edited_file_are_clamped() {
        let leaf = SavedNodeEntry::leaf();
        for (given, expect) in [(0.0f32, 0.05f32), (1.0, 0.95), (-3.0, 0.05), (17.0, 0.95)] {
            let e = [
                SavedNodeEntry::split(SavedDir::Vertical, given),
                leaf.clone(),
                leaf.clone(),
            ];
            let Some(Node::Split { ratio, .. }) = from_entries(&e, &ids(2)) else {
                panic!("该拼得出来");
            };
            assert_eq!(ratio, expect, "ratio {given} 没夹住");
        }
        let e = [
            SavedNodeEntry::split(SavedDir::Vertical, f32::NAN),
            leaf.clone(),
            leaf,
        ];
        let Some(Node::Split { ratio, .. }) = from_entries(&e, &ids(2)) else {
            panic!("该拼得出来");
        };
        assert_eq!(ratio, 0.5, "NaN 必须回落到 0.5,不能传下去");
    }

    fn tab(id: u64, tree: Vec<SavedNodeEntry>) -> SavedTab {
        SavedTab {
            kind: SavedTabKind::Terminal,
            session_id: SessionId(id),
            title: format!("s{id}"),
            focus_leaf: 0,
            tree,
        }
    }

    fn one_leaf() -> Vec<SavedNodeEntry> {
        vec![SavedNodeEntry::leaf()]
    }

    /// F417 实报:「2 个标签 · 5 块分屏」的现场,屏幕上只有活动标签那 3 块,
    /// 另一个标签是看不见的。恢复只取活动标签。
    #[test]
    fn only_the_active_tab_of_a_multi_tab_record_comes_back_f417() {
        let three = vec![
            SavedNodeEntry::split(SavedDir::Horizontal, 0.33),
            SavedNodeEntry::leaf(),
            SavedNodeEntry::split(SavedDir::Horizontal, 0.5),
            SavedNodeEntry::leaf(),
            SavedNodeEntry::leaf(),
        ];
        let two = vec![
            SavedNodeEntry::split(SavedDir::Horizontal, 0.5),
            SavedNodeEntry::leaf(),
            SavedNodeEntry::leaf(),
        ];
        let layout = SavedLayout {
            schema_version: 1,
            active_tab: 1,
            updated_at: 0,
            window: None,
            tabs: vec![tab(9, two), tab(17, three)],
        };
        let got = active_only(layout);
        assert_eq!(got.tabs.len(), 1);
        assert_eq!(got.tabs[0].session_id, SessionId(17), "取的不是活动标签");
        assert_eq!(got.active_tab, 0);
        assert_eq!(leaf_count(&got.tabs[0].tree), Some(3));

        // 越界(手改过)取第一个;空表仍是空表。
        let odd = SavedLayout {
            schema_version: 1,
            active_tab: 7,
            updated_at: 0,
            window: None,
            tabs: vec![tab(1, one_leaf()), tab(2, one_leaf())],
        };
        assert_eq!(active_only(odd).tabs[0].session_id, SessionId(1));
        let empty = SavedLayout {
            tabs: vec![],
            ..active_only(SavedLayout::default())
        };
        assert!(active_only(empty).tabs.is_empty());
    }

    /// E6:会话被删了的标签丢掉,**其余照常恢复**。
    ///
    /// 自证会变红:把 `retain` 的 `known(...)` 条件去掉。
    #[test]
    fn a_tab_whose_session_was_deleted_is_dropped_but_the_others_survive() {
        let layout = SavedLayout {
            schema_version: 1,
            active_tab: 0,
            // F148 的时刻字段;这些测试只关心树与会话筛选,填 0 即可。
            updated_at: 0,
            window: None,
            tabs: vec![tab(1, one_leaf()), tab(2, one_leaf()), tab(3, one_leaf())],
        };
        let got = usable(layout, &|id| id != SessionId(2));
        assert_eq!(
            got.tabs.iter().map(|t| t.session_id.0).collect::<Vec<_>>(),
            vec![1, 3],
            "只该丢掉会话已删的那个"
        );
    }

    /// E6:树编码坏了的标签丢掉。留着它等于给用户一个点了必然出错的标签。
    #[test]
    fn a_tab_with_a_corrupt_tree_is_dropped() {
        let layout = SavedLayout {
            schema_version: 1,
            active_tab: 0,
            // F148 的时刻字段;这些测试只关心树与会话筛选,填 0 即可。
            updated_at: 0,
            window: None,
            tabs: vec![
                tab(1, vec![SavedNodeEntry::split(SavedDir::Horizontal, 0.5)]),
                tab(2, one_leaf()),
            ],
        };
        let got = usable(layout, &|_| true);
        assert_eq!(got.tabs.len(), 1);
        assert_eq!(got.tabs[0].session_id, SessionId(2));
    }

    /// E6:丢完标签之后 `active_tab` 可能指到空气上。
    ///
    /// 自证会变红:把夹紧那两行删掉 —— 然后 `tabs.switch_to_index(越界)`
    /// 会静默不动,活动标签停在第 0 个,现象是「恢复出来焦点老是错」,
    /// 而不是崩溃,所以特别难发现。
    #[test]
    fn an_out_of_range_active_tab_is_clamped_to_the_first_one() {
        let layout = SavedLayout {
            schema_version: 1,
            active_tab: 2,
            // F148 的时刻字段;这些测试只关心树与会话筛选,填 0 即可。
            updated_at: 0,
            window: None,
            tabs: vec![tab(1, one_leaf()), tab(2, one_leaf()), tab(3, one_leaf())],
        };
        // 丢掉两个之后只剩 1 个,active_tab = 2 越界。
        let got = usable(layout, &|id| id == SessionId(1));
        assert_eq!(got.tabs.len(), 1);
        assert_eq!(got.active_tab, 0);
    }

    #[test]
    fn dropping_every_tab_is_the_same_as_having_no_layout_at_all() {
        let layout = SavedLayout {
            schema_version: 1,
            active_tab: 1,
            // F148 的时刻字段;这些测试只关心树与会话筛选,填 0 即可。
            updated_at: 0,
            window: None,
            tabs: vec![tab(1, one_leaf()), tab(2, one_leaf())],
        };
        let got = usable(layout, &|_| false);
        assert!(got.tabs.is_empty());
        assert_eq!(got.active_tab, 0);
    }

    #[test]
    fn focus_leaf_out_of_range_falls_back_to_the_first_leaf() {
        assert_eq!(sane_focus_leaf(2, 4), 2);
        assert_eq!(sane_focus_leaf(4, 4), 0, "0-based,4 个叶子的合法上限是 3");
        assert_eq!(sane_focus_leaf(9, 1), 0);
        assert_eq!(sane_focus_leaf(0, 0), 0);
    }

    fn primary() -> MonitorRect {
        MonitorRect {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        }
    }

    /// 副屏在主屏左边(负坐标)。Windows 上这是最常见的多屏摆法,
    /// 也是「保存了负的 x,下次副屏不在了」的来源。
    fn left_secondary() -> MonitorRect {
        MonitorRect {
            x: -1920.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        }
    }

    fn saved_at(x: f32, y: f32) -> SavedWindow {
        SavedWindow {
            width: 1200.0,
            height: 800.0,
            x: Some(x),
            y: Some(y),
            maximized: false,
        }
    }

    #[test]
    fn a_window_on_a_still_present_monitor_is_restored_where_it_was() {
        let got = clamp_to_monitors(saved_at(-1800.0, 40.0), &[primary(), left_secondary()]);
        assert_eq!(got.pos, Some((-1800.0, 40.0)));
        assert_eq!((got.width, got.height), (1200.0, 800.0));
    }

    /// E8 的核心:副屏拔了之后,原来的位置整个丢掉,交给窗口管理器。
    ///
    /// 不夹到最近的边 —— 夹出来多半压在任务栏底下,而用户会以为是程序
    /// 把窗口挪走了。
    ///
    /// 自证会变红:把 `monitors.iter().any(..)` 改成恒真。
    #[test]
    fn a_window_on_a_monitor_that_is_gone_loses_its_position() {
        let got = clamp_to_monitors(saved_at(-1800.0, 40.0), &[primary()]);
        assert_eq!(got.pos, None, "副屏没了,位置该交给 WM");
        assert_eq!(
            (got.width, got.height),
            (1200.0, 800.0),
            "尺寸是用户调的,该留着"
        );
    }

    /// 只露出一角也算「看得见」——那是用户自己拖成那样的,别替他改。
    #[test]
    fn a_window_hanging_off_the_edge_is_left_alone_because_the_user_put_it_there() {
        let got = clamp_to_monitors(saved_at(1900.0, 1000.0), &[primary()]);
        assert_eq!(got.pos, Some((1900.0, 1000.0)));
    }

    /// 正好贴着右边缘外侧 = 无交集。这条钉的是 `intersects` 的 `<` 与 `<=`:
    /// 写成 `<=` 的话,一个 x 恰好等于屏幕宽度的窗口会被判成「看得见」。
    #[test]
    fn a_window_exactly_past_the_right_edge_does_not_count_as_visible() {
        let got = clamp_to_monitors(saved_at(1920.0, 0.0), &[primary()]);
        assert_eq!(got.pos, None);
    }

    /// 拿不到显示器列表时保守:丢位置。恢复到一个可能不存在的坐标上
    /// = 「任务栏里有它,屏幕上找不到」,是最难自查的一类故障。
    #[test]
    fn an_empty_monitor_list_is_treated_as_unknown_and_the_position_is_dropped() {
        let got = clamp_to_monitors(saved_at(100.0, 100.0), &[]);
        assert_eq!(got.pos, None);
    }

    /// 快照可能恰好拍在 Windows 最小化送的 `Resized(0,0)` 那一帧上
    /// (见 `window_state.rs`),恢复出来会是个抓不住的窗口。
    #[test]
    fn a_degenerate_size_is_raised_to_the_minimum() {
        let tiny = SavedWindow {
            width: 0.0,
            height: 0.0,
            x: Some(10.0),
            y: Some(10.0),
            maximized: false,
        };
        let got = clamp_to_monitors(tiny, &[primary()]);
        assert_eq!((got.width, got.height), (MIN_W, MIN_H));

        let nan = SavedWindow {
            width: f32::NAN,
            height: 700.0,
            x: Some(f32::NAN),
            y: Some(10.0),
            maximized: true,
        };
        let got = clamp_to_monitors(nan, &[primary()]);
        assert_eq!(got.width, MIN_W, "NaN 尺寸会一路传到 wgpu 的表面");
        assert_eq!(got.height, 700.0);
        assert_eq!(got.pos, None, "NaN 坐标同理");
        assert!(got.maximized, "最大化状态与位置无关,不该被一起丢掉");
    }

    /// E7:不脏就一定不写。没有这条,空闲时每 2 秒也要写一次盘,
    /// 笔记本的硬盘永远睡不下去。
    ///
    /// 自证会变红:把 `dirty &&` 去掉。
    #[test]
    fn a_clean_layout_is_never_written_no_matter_how_long_it_has_been() {
        assert!(!should_flush(false, 0));
        assert!(!should_flush(false, FLUSH_INTERVAL_MS));
        assert!(!should_flush(false, u64::MAX));
    }

    /// E7:脏了也要等到节流窗口。拖分隔条是每帧都在变的动作,
    /// 每帧一次原子写(写临时文件 + rename)等于一秒往磁盘扔上百个文件。
    ///
    /// 自证会变红:把 `since_last_ms >= FLUSH_INTERVAL_MS` 改成恒真。
    #[test]
    fn a_dirty_layout_waits_for_the_throttle_window() {
        assert!(!should_flush(true, 0));
        assert!(!should_flush(true, FLUSH_INTERVAL_MS - 1));
        assert!(should_flush(true, FLUSH_INTERVAL_MS));
        assert!(should_flush(true, FLUSH_INTERVAL_MS * 3));
    }
}
