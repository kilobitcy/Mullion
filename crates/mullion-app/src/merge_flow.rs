//! F414:会话合并入口的纯逻辑 + 文件 IO(零 egui、不依赖 `App`)。
//!
//! store 层的合并(`mullion_store::merge`、`Vault::merge_sessions`,F410)只管
//! `sessions.toml` 与 `secrets.enc`;布局/历史文件、F402 授权标记、「有连接在用」
//! 的判断、备份与回滚都在这里(设计 §4、§6、R5)。
//!
//! **合并不可逆**,所以:占用判定宁拒勿漏;任何写盘之前先备份;写到一半失败就
//! 从备份整份拷回。

use std::collections::BTreeSet;

use mullion_store::layout::SavedLayout;
use mullion_store::{HistoryEntry, SessionId, SessionRecord};

/// 本实例此刻在用的东西(由 `App` 从标签/票据/隧道里采出来)。
#[derive(Debug, Default, Clone)]
pub struct LocalUse {
    /// 终端标签、`Restored` 标签、在途拨号票据、运行中隧道所挂的会话。
    pub sessions: BTreeSet<SessionId>,
    /// 文件标签只认 `(host, port)`(宁拒勿漏)。
    pub endpoints: BTreeSet<(String, u16)>,
}

/// `Restored` 占位标签所挂的全部会话:标签级 + 叶子级(分屏里各叶子可以连不同会话)。
/// 与 [`layout_mentions`] 同口径。
pub fn restored_tab_sessions(
    tab_session: SessionId,
    tree: &[mullion_store::SavedNodeEntry],
) -> Vec<Option<SessionId>> {
    std::iter::once(Some(tab_session))
        .chain(tree.iter().map(|n| n.session_id))
        .collect()
}

impl LocalUse {
    /// 把 `App` 里散落各处的占用来源收成一份。每路都是迭代器,不认识 `App`:
    /// 终端标签与 `Restored` 标签的会话 id、在途拨号票据的会话 id、运行中隧道
    /// (调用方已滤掉 `Stopped`)的会话 id、文件标签已连上的 `(host, port)`。
    pub fn collect(
        tab_sessions: impl IntoIterator<Item = Option<SessionId>>,
        restored_sessions: impl IntoIterator<Item = Option<SessionId>>,
        dial_sessions: impl IntoIterator<Item = Option<SessionId>>,
        running_tunnel_sessions: impl IntoIterator<Item = SessionId>,
        files_endpoints: impl IntoIterator<Item = (String, u16)>,
    ) -> Self {
        let mut u = LocalUse::default();
        u.sessions.extend(
            tab_sessions
                .into_iter()
                .chain(restored_sessions)
                .chain(dial_sessions)
                .flatten(),
        );
        u.sessions.extend(running_tunnel_sessions);
        u.endpoints.extend(files_endpoints);
        u
    }
}

fn layout_mentions(layout: &SavedLayout, id: SessionId) -> bool {
    layout
        .tabs
        .iter()
        .any(|t| t.session_id == id || t.tree.iter().any(|n| n.session_id == Some(id)))
}

/// `absorb` 是否在用;`Some(原因)` = 在用,应拒绝合并。
///
/// 本实例命中 → 「有连接在用」;他实例命中 → 「另一个窗口正打开着它」。
/// 保留方(keep)不要求空闲,这里只看被并入方。
pub fn in_use(
    absorb: &SessionRecord,
    local: &LocalUse,
    others: &[HistoryEntry],
    other_running_tunnel_sessions: &BTreeSet<SessionId>,
) -> Option<&'static str> {
    let id = absorb.id;
    // 两侧都按 ASCII 小写比:文件标签记的是连上时的写法,线路里可能是另一种大小写。
    let hit_endpoint = absorb.all_routes().iter().any(|r| {
        local
            .endpoints
            .iter()
            .any(|(h, p)| *p == r.port && h.eq_ignore_ascii_case(&r.host))
    });
    if local.sessions.contains(&id) || hit_endpoint {
        return Some("有连接在用");
    }
    // 只认活着的他实例:死实例留下的记录不挡路(它们的布局在执行时会被改写)。
    if others
        .iter()
        .any(|e| e.alive && layout_mentions(&e.layout, id))
        || other_running_tunnel_sessions.contains(&id)
    {
        return Some("另一个窗口正打开着它");
    }
    None
}

/// 把布局里的 `absorb` 全改成 `keep`(标签级与叶子级)。改了返回 `true`。
/// 不去重、不动结构。
pub fn rewrite_layout(layout: &mut SavedLayout, absorb: SessionId, keep: SessionId) -> bool {
    let mut changed = false;
    for t in &mut layout.tabs {
        if t.session_id == absorb {
            t.session_id = keep;
            changed = true;
        }
        for n in &mut t.tree {
            if n.session_id == Some(absorb) {
                n.session_id = Some(keep);
                changed = true;
            }
        }
    }
    changed
}

/// F402 授权标记:任一方有过授权,保留方的新节点键就继承;只增不删,不凭空造。
pub fn consent_tags_to_add(
    had_absorb: bool,
    had_keep: bool,
    new_keep_tag: String,
) -> Option<String> {
    (had_absorb || had_keep).then_some(new_keep_tag)
}

/// 「合并到…」菜单里的一项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub id: SessionId,
    pub name: String,
    /// `Some` = 不能合并,界面灰显并把它当悬停说明。
    pub refusal: Option<String>,
}

/// 列出 `source`(将被并入)可并入的目标:协议相同,且「同一凭据引用」或
/// 「任一线路指纹相同」。每个候选再过一次 `admit`(调用方组合 `preview_merge` +
/// [`in_use`])。按名称排序。
pub fn candidates(
    source: SessionId,
    sessions: &[SessionRecord],
    fp: &dyn Fn(&str, u16) -> Option<String>,
    admit: &dyn Fn(SessionId) -> Result<(), String>,
) -> Vec<Candidate> {
    use mullion_store::Auth;
    let Some(src) = sessions.iter().find(|s| s.id == source) else {
        return Vec::new();
    };
    let src_fps: BTreeSet<String> = src
        .all_routes()
        .iter()
        .filter_map(|r| fp(&r.host, r.port))
        .collect();
    let mut out: Vec<Candidate> = sessions
        .iter()
        .filter(|s| s.id != source && s.connection.protocol == src.connection.protocol)
        .filter(|s| {
            let same_cred = matches!((&s.auth, &src.auth), (Auth::Ref(a), Auth::Ref(b)) if a == b);
            same_cred
                || s.all_routes()
                    .iter()
                    .filter_map(|r| fp(&r.host, r.port))
                    .any(|f| src_fps.contains(&f))
        })
        .map(|s| Candidate {
            id: s.id,
            name: s.identity.name.clone(),
            refusal: admit(s.id).err(),
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.0.cmp(&b.id.0)));
    out
}

// ---------------------------------------------------------------------------
// 备份 / 回滚 / 摘要 / 执行
// ---------------------------------------------------------------------------

use std::io;
use std::path::{Path, PathBuf};

use mullion_store::{DroppedField, GroupRecord, MergePlan, TunnelKind, TunnelRecord};

use crate::shell::store::SessionStore;

/// 备份要带走的单文件(相对配置目录)。`layouts/*.toml` 另行枚举。
const BACKUP_FILES: [&str; 4] = [
    "sessions.toml",
    "secrets.enc",
    "layout.toml",
    "win-link-consent",
];

/// `<config>/backup/merge-<stamp>/`。
pub fn backup_dir(config: &Path, stamp: &str) -> PathBuf {
    config.join("backup").join(format!("merge-{stamp}"))
}

/// 备份:把存在的 `sessions.toml`/`secrets.enc`/`layout.toml`/`layouts/*.toml`/
/// `win-link-consent` 按相对路径复制进备份目录。任何一步失败都返回错误
/// (调用方据此**不动任何东西**)。
pub fn backup(config: &Path, stamp: &str) -> io::Result<PathBuf> {
    let dst = backup_dir(config, stamp);
    if dst.exists() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("备份目录已存在:{}", dst.display()),
        ));
    }
    std::fs::create_dir_all(&dst)?;
    match copy_into(config, &dst) {
        Ok(()) => Ok(dst),
        Err(e) => {
            // 只删刚建的这个 merge-<stamp> 目录(上面查过它原本不存在),不留半成品。
            let _ = std::fs::remove_dir_all(&dst);
            Err(e)
        }
    }
}

fn copy_into(config: &Path, dst: &Path) -> io::Result<()> {
    let mut rels: Vec<PathBuf> = BACKUP_FILES.iter().map(PathBuf::from).collect();
    let layouts = mullion_store::history_dir(config);
    if let Ok(rd) = std::fs::read_dir(&layouts) {
        for ent in rd.flatten() {
            let p = ent.path();
            // 只 .toml(记录),不带 .alive 心跳与 .tmp 残骸。
            if p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("toml") {
                if let Some(name) = p.file_name() {
                    rels.push(Path::new(mullion_store::HISTORY_DIR).join(name));
                }
            }
        }
    }
    for rel in rels {
        let from = config.join(&rel);
        if !from.is_file() {
            continue;
        }
        let to = dst.join(&rel);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&from, &to)?;
    }
    Ok(())
}

/// 只处理 `paths`(相对配置目录)里的文件:备份里有 → 拷回;备份时不存在
/// (执行中新建的)→ 删除。没写过的文件(例如存活他实例的记录)绝不碰。
pub fn restore_paths(config: &Path, backup_dir: &Path, paths: &[PathBuf]) -> io::Result<()> {
    let mut first_err: Option<io::Error> = None;
    for rel in paths {
        let src = backup_dir.join(rel);
        let dst = config.join(rel);
        let r = if src.is_file() {
            std::fs::copy(&src, &dst).map(|_| ())
        } else {
            match std::fs::remove_file(&dst) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                other => other,
            }
        };
        if let Err(e) = r {
            first_err.get_or_insert(e);
        }
    }
    first_err.map_or(Ok(()), Err)
}

/// 确认页的一行属于哪一块。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Verified,
    Route,
    Tunnels,
    /// 渲染成红字。
    PortClash,
    Bookmarks,
    Dropped(DroppedField),
    Rewrites,
    Backup,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummaryLine {
    pub kind: LineKind,
    pub text: String,
    /// `Dropped` 且按值显示的字段:`(保留方的值, 被并入方的值)`。
    /// 自动化/终端/SFTP 默认值/图标**不带值**(可能含 token 或大段 base64)。
    pub values: Option<(String, String)>,
}

/// 确认页内容。纯数据,界面逐行渲染。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Summary {
    pub lines: Vec<SummaryLine>,
}

impl Summary {
    /// 全部行拼成一段文本(测试与日志用;不含任何密文)。
    pub fn text(&self) -> String {
        self.lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn listens_on_node(kind: &TunnelKind) -> bool {
    matches!(kind, TunnelKind::Remote { .. } | TunnelKind::Adb)
}

/// 预览里第一条线路的主机指纹(确认页「已验证同一台机器」那行用)。
pub fn plan_fingerprint(
    plan: &MergePlan,
    fp: &dyn Fn(&str, u16) -> Option<String>,
) -> Option<String> {
    plan.merged
        .all_routes()
        .first()
        .and_then(|r| fp(&r.host, r.port))
}

/// 确认页摘要。全部取自 `MergePlan`,不另行计算。
///
/// `sessions` 只用来给「经〈跳板名〉」的线路标签查名字。
pub fn summary(
    plan: &MergePlan,
    sessions: &[mullion_store::SessionRecord],
    groups: &[GroupRecord],
    tunnels: &[TunnelRecord],
    fingerprint: &str,
    backup_hint: &Path,
) -> Summary {
    let mut lines = Vec::new();
    let mut push = |kind, text: String, values| {
        lines.push(SummaryLine { kind, text, values });
    };
    let short: String = fingerprint.chars().take(16).collect();
    push(
        LineKind::Verified,
        format!("已验证同一台机器:指纹 {short}…(前 16 字符)"),
        None,
    );

    let group_of =
        |gid: Option<mullion_store::GroupId>| gid.and_then(|g| groups.iter().find(|x| x.id == g));
    let merged_group = group_of(plan.merged.identity.group_id);
    let name_of = |id: SessionId| {
        sessions
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.identity.name.clone())
    };
    for r in plan.merged.all_routes() {
        let (proxy, chain) = mullion_store::route::effective_network(&r, merged_group);
        let label = mullion_store::route::display_label(&r, &chain, proxy.as_ref(), name_of);
        push(
            LineKind::Route,
            format!("{label} · {}:{}", r.host, r.port),
            None,
        );
    }

    if !plan.tunnels_moved.is_empty() || !plan.tunnels_deduped.is_empty() {
        push(
            LineKind::Tunnels,
            format!(
                "隧道:改挂 {} 条,去重删除 {} 条",
                plan.tunnels_moved.len(),
                plan.tunnels_deduped.len()
            ),
            None,
        );
    }
    // 自启动是「下次启动 Mullion 就会自己连」的隐性后果,单列出来(>0 才显示):
    // 一是保留方里被打开自动启动的那几条(吃掉了开着自启的重复项),
    // 二是改挂过来、自带自动启动的那几条。
    if !plan.tunnels_autostart_on.is_empty() {
        push(
            LineKind::Tunnels,
            format!(
                "将开启自动启动的隧道:{} 条",
                plan.tunnels_autostart_on.len()
            ),
            None,
        );
    }
    let moved_autostart = tunnels
        .iter()
        .filter(|t| plan.tunnels_moved.contains(&t.id) && t.autostart)
        .count();
    if moved_autostart > 0 {
        push(
            LineKind::Tunnels,
            format!("改挂过来的隧道里开着自动启动的:{moved_autostart} 条"),
            None,
        );
    }
    // 端口冲突:改挂过来的隧道与保留方某条隧道侦听同一个端口(同一侧),
    // 却不是同一条(同类型同目标的已被去重)。
    for moved in tunnels
        .iter()
        .filter(|t| plan.tunnels_moved.contains(&t.id))
    {
        let clash = tunnels.iter().any(|k| {
            k.session_id == plan.keep
                && k.listen_port == moved.listen_port
                && listens_on_node(&k.kind) == listens_on_node(&moved.kind)
                && k.kind != moved.kind
        });
        if clash {
            push(
                LineKind::PortClash,
                format!(
                    "端口冲突:改挂过来的隧道与保留方的隧道都要侦听 {},类型或目标不同,合并后两条会抢同一个端口",
                    moved.listen_port
                ),
                None,
            );
        }
    }
    if plan.bookmarks_added > 0 {
        push(
            LineKind::Bookmarks,
            format!("书签:新增 {} 个", plan.bookmarks_added),
            None,
        );
    }

    let (k, a) = (&plan.merged, &plan.absorbed);
    let group_name = |gid| {
        group_of(gid)
            .map(|g| g.name.clone())
            .unwrap_or_else(|| "未分组".to_string())
    };
    for f in &plan.dropped {
        let (text, values): (String, Option<(String, String)>) = match f {
            DroppedField::Name => {
                by_value("名称", k.identity.name.clone(), a.identity.name.clone())
            }
            DroppedField::Note => {
                by_value("备注", k.identity.note.clone(), a.identity.note.clone())
            }
            DroppedField::Group => by_value(
                "分组",
                group_name(k.identity.group_id),
                group_name(a.identity.group_id),
            ),
            DroppedField::Tags => {
                by_value("标签", k.identity.tags.join(","), a.identity.tags.join(","))
            }
            DroppedField::Color => by_value(
                "颜色",
                k.appearance
                    .color
                    .as_ref()
                    .map_or("无".into(), |c| c.hex.clone()),
                a.appearance
                    .color
                    .as_ref()
                    .map_or("无".into(), |c| c.hex.clone()),
            ),
            DroppedField::Icon => ("图标:保留保留方的图标,丢弃被并入方的图标".into(), None),
            DroppedField::Terminal => ("终端设置:将丢弃被并入方的终端设置".into(), None),
            DroppedField::Automation => ("自动化:将丢弃被并入方的自动化设置".into(), None),
            DroppedField::SftpDefaults => ("SFTP 默认目录:将丢弃被并入方的设置".into(), None),
        };
        push(LineKind::Dropped(*f), text, values);
    }

    let mut rewrites = Vec::new();
    if !plan.projects_touched.is_empty() {
        rewrites.push(format!("项目 {} 个", plan.projects_touched.len()));
    }
    if !plan.jumps_rewritten_sessions.is_empty() {
        rewrites.push(format!(
            "经它跳板的会话 {} 条",
            plan.jumps_rewritten_sessions.len()
        ));
    }
    if !plan.jumps_rewritten_groups.is_empty() {
        rewrites.push(format!("分组 {} 个", plan.jumps_rewritten_groups.len()));
    }
    if !rewrites.is_empty() {
        push(
            LineKind::Rewrites,
            format!("将改写引用:{}", rewrites.join(",")),
            None,
        );
    }
    push(
        LineKind::Backup,
        format!("合并前会先备份到:{}", backup_hint.display()),
        None,
    );
    Summary { lines }
}

fn by_value(label: &str, keep: String, absorb: String) -> (String, Option<(String, String)>) {
    (
        format!("{label}:保留〈{keep}〉,丢弃〈{absorb}〉"),
        Some((keep, absorb)),
    )
}

/// 预览与实际执行的计划是否一致(丢弃项、线路、隧道改挂/去重/自启、书签、
/// 被改写的项目与跳板引用)。
pub fn same_outcome(previewed: &MergePlan, executed: &MergePlan) -> bool {
    previewed.dropped == executed.dropped
        && previewed.merged.all_routes() == executed.merged.all_routes()
        && previewed.tunnels_moved == executed.tunnels_moved
        && previewed.tunnels_deduped == executed.tunnels_deduped
        && previewed.tunnels_autostart_on == executed.tunnels_autostart_on
        && previewed.bookmarks_added == executed.bookmarks_added
        && previewed.projects_touched == executed.projects_touched
        && previewed.jumps_rewritten_sessions == executed.jumps_rewritten_sessions
        && previewed.jumps_rewritten_groups == executed.jumps_rewritten_groups
}

/// 两份摘要是否一致。**备份路径那行不比**:它带时间戳,预览与执行不是同一秒。
pub fn same_summary(a: &Summary, b: &Summary) -> bool {
    let strip = |s: &Summary| -> Vec<SummaryLine> {
        s.lines
            .iter()
            .filter(|l| l.kind != LineKind::Backup)
            .cloned()
            .collect()
    };
    strip(a) == strip(b)
}

/// F402 授权标记用的节点键:与终端侧同一拼法(用户 + 第 1 条线路的地址),
/// 用户取会话解析后的用户名(凭据引用已解析)。取不到用户名返回 `None`。
pub fn node_key_of(store: &SessionStore, rec: &mullion_store::SessionRecord) -> Option<String> {
    let user = store.vault().resolve_auth(rec).ok()?.user;
    Some(crate::win_link::node_key(
        &user,
        &rec.connection.host,
        rec.connection.port,
    ))
}

/// 把布局文件里的 `absorb` 改成 `keep`:`layout.toml`、本实例与**非存活**实例的历史记录。
/// 存活的他实例不动(准入已保证它们不含 absorb)。每个**即将写**的路径先记进
/// `written`,失败时回滚只处理这些。
fn rewrite_layout_files(
    config: &Path,
    absorb: SessionId,
    keep: SessionId,
    self_instance: &str,
    written: &mut Vec<PathBuf>,
) -> Result<bool, String> {
    let mut layout_skipped = false;
    let loaded = mullion_store::layout::load(config);
    match loaded.note {
        None => {
            let mut l = loaded.layout;
            if rewrite_layout(&mut l, absorb, keep) {
                written.push(PathBuf::from(mullion_store::layout::LAYOUT_FILE));
                mullion_store::layout::save(config, &l)
                    .map_err(|e| format!("改写 layout.toml:{e}"))?;
            }
        }
        Some(_) => {
            layout_skipped = true;
            log::warn!(target: "mullion", "合并:layout.toml 读不懂,未改写其中的会话引用");
        }
    }
    for e in mullion_store::list_records(config, mullion_store::now_secs()) {
        if e.alive && e.id != self_instance {
            continue;
        }
        let mut l = e.layout;
        if rewrite_layout(&mut l, absorb, keep) {
            written.push(Path::new(mullion_store::HISTORY_DIR).join(format!("{}.toml", e.id)));
            mullion_store::save_record(config, &e.id, &l)
                .map_err(|err| format!("改写历史记录 {}:{err}", e.id))?;
        }
    }
    Ok(layout_skipped)
}

/// 合并成功的结果。
#[derive(Debug, Clone)]
pub struct Done {
    pub backup: PathBuf,
    /// `layout.toml` 读不懂,没改写其中的会话引用(界面要告诉用户)。
    pub layout_skipped: bool,
}

/// 丢弃内存里未落盘的改动。读不回盘(返回 `false`)时给调用方一句要追加的话:
/// 此时内存可能与磁盘不一致,再保存会把不一致写进盘。
fn discard_note(store: &mut SessionStore) -> &'static str {
    if store.discard_unsaved() {
        ""
    } else {
        log::warn!(target: "mullion", "合并:放弃内存改动时盘上的会话库读不出来,内存可能与磁盘不一致");
        "。内存状态可能与磁盘不一致,请重启 Mullion,不要再保存"
    }
}

fn rollback(
    config: &Path,
    dir: &Path,
    store: &mut SessionStore,
    written: &[PathBuf],
    why: &str,
) -> String {
    let restored = restore_paths(config, dir, written);
    let note = discard_note(store);
    match restored {
        Ok(()) => format!("合并失败,已从备份恢复:{why}{note}"),
        Err(e) => format!(
            "合并失败,且从备份恢复也失败了({e}),请手动把 {} 里的文件拷回 {}:{why}{note}",
            dir.display(),
            config.display()
        ),
    }
}

/// 执行合并。返回备份目录。
///
/// 次序:备份 → `merge_sessions` → 与预览比对 → `save` → 改写布局 → 并入授权标记。
/// 备份失败:什么都没动。比对不一致:丢弃内存改动、不写盘。落盘之后任何一步失败:
/// 从备份整份拷回并重读。
///
/// `node_key_of` 由调用方注入(取会话解析后的用户名,见 [`node_key_of`]);它拿到的
/// `store` 是执行**当时**那份 —— 被并入方的旧节点键必须在合并前取。
#[allow(clippy::too_many_arguments)]
pub fn execute(
    config: &Path,
    store: &mut SessionStore,
    previewed: &MergePlan,
    previewed_summary: &Summary,
    fp: &dyn Fn(&str, u16) -> Option<String>,
    now_rfc3339: &str,
    stamp: &str,
    self_instance: &str,
    node_key_of: &dyn Fn(&SessionStore, &mullion_store::SessionRecord) -> Option<String>,
) -> Result<Done, String> {
    let (keep, absorb) = (previewed.keep, previewed.absorb);
    let dir = backup(config, stamp).map_err(|e| format!("备份失败,未做任何改动:{e}"))?;

    // 先重读一次再取快照:`merge_sessions` 内部也会重读,两边同一口径。
    store.refresh_from_disk();
    let (sess0, groups0, tunnels0) = (
        store.list().to_vec(),
        store.vault().groups().to_vec(),
        store.tunnels().to_vec(),
    );
    // 旧节点键要在合并前取:合并会删掉被并入方的记录与密文。
    let old_keys = (
        sess0
            .iter()
            .find(|s| s.id == absorb)
            .and_then(|r| node_key_of(store, r)),
        sess0
            .iter()
            .find(|s| s.id == keep)
            .and_then(|r| node_key_of(store, r)),
    );

    let executed = store
        .merge_sessions(keep, absorb, fp, now_rfc3339)
        .map_err(|e| format!("合并被拒绝:{e}"))?;
    // 用执行后的计划(配合合并前的表)重算摘要,与用户确认过的那份整体比对 ——
    // 光比几个字段会漏掉「值变了、种类没变」。
    let fingerprint = plan_fingerprint(&executed, fp).unwrap_or_default();
    let now_summary = summary(&executed, &sess0, &groups0, &tunnels0, &fingerprint, &dir);
    if !same_outcome(previewed, &executed) || !same_summary(previewed_summary, &now_summary) {
        let note = discard_note(store);
        return Err(format!("数据已变化,请重新打开合并{note}"));
    }

    // 本次实际写过的路径:回滚只处理这些。vault 的两个文件写之前就算已写。
    let mut written: Vec<PathBuf> = vec!["sessions.toml".into(), "secrets.enc".into()];
    if let Err(e) = store.save() {
        return Err(rollback(
            config,
            &dir,
            store,
            &written,
            &format!("写会话库:{e}"),
        ));
    }
    let layout_skipped =
        match rewrite_layout_files(config, absorb, keep, self_instance, &mut written) {
            Ok(skipped) => skipped,
            Err(e) => return Err(rollback(config, &dir, store, &written, &e)),
        };

    let consent = |key: &Option<String>| {
        key.as_deref()
            .is_some_and(|k| crate::win_consent::has(config, &crate::win_link::node_tag(k)))
    };
    let new_key = store
        .list()
        .iter()
        .find(|s| s.id == keep)
        .and_then(|r| node_key_of(store, r));
    match new_key {
        Some(new_key) => {
            if let Some(tag) = consent_tags_to_add(
                consent(&old_keys.0),
                consent(&old_keys.1),
                crate::win_link::node_tag(&new_key),
            ) {
                written.push(crate::win_consent::FILE.into());
                if let Err(e) = crate::win_consent::give(config, &tag) {
                    return Err(rollback(
                        config,
                        &dir,
                        store,
                        &written,
                        &format!("写授权标记:{e}"),
                    ));
                }
            }
        }
        None => log::warn!(target: "mullion", "合并:取不到保留方的新节点键,授权标记未并入"),
    }
    Ok(Done {
        backup: dir,
        layout_skipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mullion_store::layout::{SavedNodeEntry, SavedTab, SavedTabKind};
    use mullion_store::model::{AppearancePrefs, Connection, Identity, Protocol, TerminalPrefs};
    use mullion_store::{Auth, CredentialId, NetworkPrefs, SessionDraft};

    fn rec(id: u64, name: &str, host: &str, port: u16, auth: Auth) -> SessionRecord {
        let dir = tempfile::tempdir().unwrap();
        let mut v = mullion_store::Vault::open(
            dir.path().to_path_buf(),
            &mullion_store::InMemoryKey([1u8; 32]),
        )
        .unwrap();
        let sid = v.add(
            SessionDraft {
                identity: Identity {
                    name: name.into(),
                    note: String::new(),
                    group_id: None,
                    tags: Vec::new(),
                },
                connection: Connection {
                    host: host.into(),
                    port,
                    protocol: Protocol::Ssh,
                },
                auth,
                terminal: TerminalPrefs::default(),
                appearance: AppearancePrefs::default(),
                network: NetworkPrefs::default(),
                automation: Default::default(),
                sftp: Default::default(),
                secret: None,
            },
            "t",
        );
        let mut r = v.get(sid).unwrap().clone();
        r.id = SessionId(id);
        r
    }

    fn cred(n: u64) -> Auth {
        Auth::Ref(CredentialId(n))
    }

    fn tab(sid: u64, leaves: &[Option<u64>]) -> SavedTab {
        SavedTab {
            kind: SavedTabKind::Terminal,
            session_id: SessionId(sid),
            title: "t".into(),
            focus_leaf: 0,
            tree: leaves
                .iter()
                .map(|l| SavedNodeEntry::leaf_with(l.map(SessionId), None))
                .collect(),
        }
    }

    fn layout(tabs: Vec<SavedTab>) -> SavedLayout {
        SavedLayout {
            tabs,
            ..Default::default()
        }
    }

    fn entry(id: &str, alive: bool, l: SavedLayout) -> HistoryEntry {
        HistoryEntry {
            id: id.into(),
            layout: l,
            alive,
        }
    }

    #[test]
    fn a_session_open_in_this_instance_is_in_use_even_when_disconnected() {
        let a = rec(7, "a", "192.0.2.10", 22, cred(1));
        let mut local = LocalUse::default();
        assert_eq!(in_use(&a, &local, &[], &BTreeSet::new()), None);
        local.sessions.insert(SessionId(7));
        assert_eq!(
            in_use(&a, &local, &[], &BTreeSet::new()),
            Some("有连接在用")
        );
    }

    #[test]
    fn a_files_tab_on_any_route_endpoint_counts_as_in_use() {
        let a = rec(7, "a", "192.0.2.10", 22, cred(1));
        let mut local = LocalUse::default();
        local.endpoints.insert(("192.0.2.10".into(), 22));
        assert_eq!(
            in_use(&a, &local, &[], &BTreeSet::new()),
            Some("有连接在用")
        );
        let mut other_port = LocalUse::default();
        other_port.endpoints.insert(("192.0.2.10".into(), 2222));
        assert_eq!(in_use(&a, &other_port, &[], &BTreeSet::new()), None);
    }

    /// 文件标签记的端点与线路里的主机只差大小写(两个方向),也算在用。
    ///
    /// 自证会变红:把 `eq_ignore_ascii_case` 换回 `==`。
    #[test]
    fn endpoint_match_ignores_ascii_case_on_both_sides() {
        let upper = rec(7, "a", "Node.Example.TEST", 22, cred(1));
        let mut local = LocalUse::default();
        local.endpoints.insert(("node.example.test".into(), 22));
        assert_eq!(
            in_use(&upper, &local, &[], &BTreeSet::new()),
            Some("有连接在用")
        );
        let lower = rec(8, "b", "node.example.test", 22, cred(1));
        let mut local = LocalUse::default();
        local.endpoints.insert(("NODE.example.TEST".into(), 22));
        assert_eq!(
            in_use(&lower, &local, &[], &BTreeSet::new()),
            Some("有连接在用")
        );
    }

    #[test]
    fn a_session_in_a_live_other_instance_layout_is_refused() {
        let a = rec(7, "a", "192.0.2.10", 22, cred(1));
        let local = LocalUse::default();
        // 标签级
        let tab_level = entry("x", true, layout(vec![tab(7, &[None])]));
        assert_eq!(
            in_use(&a, &local, &[tab_level], &BTreeSet::new()),
            Some("另一个窗口正打开着它")
        );
        // 叶子级(标签属于别的会话,只有一个叶子换了节点)
        let leaf_level = entry("y", true, layout(vec![tab(3, &[Some(3), Some(7)])]));
        assert_eq!(
            in_use(&a, &local, &[leaf_level], &BTreeSet::new()),
            Some("另一个窗口正打开着它")
        );
    }

    #[test]
    fn a_dead_instance_record_does_not_block() {
        let a = rec(7, "a", "192.0.2.10", 22, cred(1));
        let dead = entry("x", false, layout(vec![tab(7, &[Some(7)])]));
        assert_eq!(
            in_use(&a, &LocalUse::default(), &[dead], &BTreeSet::new()),
            None
        );
    }

    #[test]
    fn a_running_tunnel_in_another_instance_blocks() {
        let a = rec(7, "a", "192.0.2.10", 22, cred(1));
        let running: BTreeSet<SessionId> = [SessionId(7)].into();
        assert_eq!(
            in_use(&a, &LocalUse::default(), &[], &running),
            Some("另一个窗口正打开着它")
        );
    }

    #[test]
    fn rewrite_layout_rewrites_tab_and_leaf_ids_and_nothing_else() {
        let mut l = layout(vec![tab(7, &[Some(7), Some(3), None]), tab(3, &[Some(3)])]);
        let before_other = l.tabs[1].clone();
        assert!(rewrite_layout(&mut l, SessionId(7), SessionId(9)));
        assert_eq!(l.tabs[0].session_id, SessionId(9));
        assert_eq!(
            l.tabs[0]
                .tree
                .iter()
                .map(|n| n.session_id)
                .collect::<Vec<_>>(),
            vec![Some(SessionId(9)), Some(SessionId(3)), None]
        );
        assert_eq!(l.tabs[1], before_other, "无关标签不许动");
        assert!(
            !rewrite_layout(&mut l, SessionId(7), SessionId(9)),
            "已无可改"
        );
    }

    #[test]
    fn consent_carries_over_when_either_side_had_it() {
        assert_eq!(
            consent_tags_to_add(true, false, "aaaa1111".into()),
            Some("aaaa1111".into())
        );
        assert_eq!(
            consent_tags_to_add(false, true, "aaaa1111".into()),
            Some("aaaa1111".into())
        );
    }

    #[test]
    fn no_consent_is_invented() {
        assert_eq!(consent_tags_to_add(false, false, "aaaa1111".into()), None);
    }

    fn fp_table(rows: &[(&str, u16, &str)]) -> impl Fn(&str, u16) -> Option<String> {
        let rows: Vec<(String, u16, String)> = rows
            .iter()
            .map(|(h, p, f)| (h.to_string(), *p, f.to_string()))
            .collect();
        move |h, p| {
            rows.iter()
                .find(|(rh, rp, _)| rh == h && *rp == p)
                .map(|(_, _, f)| f.clone())
        }
    }

    #[test]
    fn candidates_list_same_credential_or_same_fingerprint_only() {
        let src = rec(1, "源", "192.0.2.10", 22, cred(1));
        let same_cred = rec(2, "b同凭据", "198.51.100.5", 22, cred(1));
        let same_fp = rec(3, "c同指纹", "198.51.100.6", 22, cred(2));
        let unrelated = rec(4, "d无关", "198.51.100.7", 22, cred(2));
        let mut other_proto = rec(5, "e协议不同", "198.51.100.8", 22, cred(1));
        other_proto.connection.protocol = Protocol::Sftp;
        let all = vec![src, same_cred, same_fp, unrelated, other_proto];
        let fp = fp_table(&[
            ("192.0.2.10", 22, "SHA256:AAA"),
            ("198.51.100.6", 22, "SHA256:AAA"),
            ("198.51.100.7", 22, "SHA256:BBB"),
        ]);
        let got = candidates(SessionId(1), &all, &fp, &|_| Ok(()));
        let ids: Vec<u64> = got.iter().map(|c| c.id.0).collect();
        assert_eq!(ids, vec![2, 3], "无关/协议不同/自身都不该出现:{got:?}");
    }

    #[test]
    fn refused_candidates_carry_the_reason() {
        let src = rec(1, "源", "192.0.2.10", 22, cred(1));
        let b = rec(2, "b", "198.51.100.5", 22, cred(1));
        let c = rec(3, "c", "198.51.100.6", 22, cred(1));
        let all = vec![src, b, c];
        let admit = |id: SessionId| {
            if id.0 == 3 {
                Err("主机指纹不同".to_string())
            } else {
                Ok(())
            }
        };
        let got = candidates(SessionId(1), &all, &|_, _| None, &admit);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].refusal, None);
        assert_eq!(got[1].refusal.as_deref(), Some("主机指纹不同"));
    }
}

#[cfg(test)]
mod flow_tests {
    //! 备份/执行/回滚/摘要:临时目录 + 真 Vault(造库手法同 `f410_merge_real_shape`)。
    use super::*;
    use mullion_store::layout::{SavedNodeEntry, SavedTab, SavedTabKind};
    use mullion_store::model::{
        AppearancePrefs, AuthKind, Connection, Identity, Protocol, SecretEntry, TerminalPrefs,
    };
    use mullion_store::{
        Auth, ColorSpec, CredentialDraft, IconKind, IconSpec, InMemoryKey, NetworkPrefs,
        SessionDraft, TunnelDraft, Vault,
    };

    const SAME_FP: &str = "SHA256:SAMEFINGERPRINT0123456789";
    const TOKEN: &str = "token=SECRET123";
    const ICON_B64: &str = "QUJDREVGR0hJSktMTU5PUA==ICONPAYLOAD";

    fn key() -> InMemoryKey {
        InMemoryKey([7u8; 32])
    }

    struct World {
        dir: tempfile::TempDir,
        keep: SessionId,
        absorb: SessionId,
    }

    fn fp(host: &str, _port: u16) -> Option<String> {
        matches!(host, "192.0.2.10" | "198.51.100.7").then(|| SAME_FP.to_string())
    }

    fn draft(
        name: &str,
        host: &str,
        port: u16,
        auth: Auth,
        note: &str,
        tags: &[&str],
        color: &str,
    ) -> SessionDraft {
        SessionDraft {
            identity: Identity {
                name: name.into(),
                note: note.into(),
                group_id: None,
                tags: tags.iter().map(|t| t.to_string()).collect(),
            },
            connection: Connection {
                host: host.into(),
                port,
                protocol: Protocol::Ssh,
            },
            auth,
            terminal: TerminalPrefs::default(),
            appearance: AppearancePrefs {
                icon: None,
                color: Some(ColorSpec {
                    hex: color.into(),
                    apply_to: Vec::new(),
                }),
            },
            network: NetworkPrefs::default(),
            automation: Default::default(),
            sftp: Default::default(),
            secret: None,
        }
    }

    fn world() -> World {
        world_opts(false)
    }

    /// `keep_via_jump`:保留方经跳板到达,合并后直连的被并入方排到第 1 条,
    /// 保留方的节点键因此会变。
    fn world_opts(keep_via_jump: bool) -> World {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let cred = v.add_credential(CredentialDraft {
            name: "共用".into(),
            user: "dev".into(),
            kind: AuthKind::PublicKey {
                has_passphrase: false,
            },
            secret: Some(SecretEntry {
                private_key: Some("PLACEHOLDER-KEY".into()),
                ..Default::default()
            }),
        });
        let mut kd = draft(
            "keep-name",
            "192.0.2.10",
            22,
            Auth::Ref(cred),
            "keep note",
            &["k"],
            "#112233",
        );
        if keep_via_jump {
            let jump = v.add(
                draft(
                    "jump",
                    "203.0.113.9",
                    22,
                    Auth::Ref(cred),
                    "",
                    &[],
                    "#000000",
                ),
                "t",
            );
            kd.network.jump = Some(vec![mullion_store::JumpRef(jump)]);
        }
        let keep = v.add(kd, "t");
        let mut ad = draft(
            "absorb-name",
            "198.51.100.7",
            2222,
            Auth::Ref(cred),
            "absorb note",
            &["a"],
            "#445566",
        );
        ad.automation.env = Some(vec![mullion_store::automation::EnvVar {
            key: "K".into(),
            value: TOKEN.into(),
        }]);
        ad.appearance.icon = Some(IconSpec {
            kind: IconKind::Ico,
            value: ICON_B64.into(),
            bg: None,
        });
        let absorb = v.add(ad, "t");
        v.touch_session_connected(keep, "2026-12-01T00:00:00Z");
        v.touch_session_connected(absorb, "2026-12-01T00:00:00Z");
        v.save().unwrap();
        World { dir, keep, absorb }
    }

    fn open(w: &World) -> SessionStore {
        SessionStore::open(w.dir.path().to_path_buf(), &key()).unwrap()
    }

    fn read(w: &World, rel: &str) -> Vec<u8> {
        std::fs::read(w.dir.path().join(rel)).unwrap()
    }

    fn preview(w: &World, s: &SessionStore) -> MergePlan {
        s.preview_merge(w.keep, w.absorb, &fp, "now").unwrap()
    }

    fn run(w: &World, s: &mut SessionStore, p: &MergePlan) -> Result<PathBuf, String> {
        let sm = summ(w, s, p);
        run_with(w, s, p, &sm)
    }

    fn run_with(
        w: &World,
        s: &mut SessionStore,
        p: &MergePlan,
        sm: &Summary,
    ) -> Result<PathBuf, String> {
        run_done(w, s, p, sm).map(|d| d.backup)
    }

    fn run_done(
        w: &World,
        s: &mut SessionStore,
        p: &MergePlan,
        sm: &Summary,
    ) -> Result<Done, String> {
        execute(
            w.dir.path(),
            s,
            p,
            sm,
            &fp,
            "now",
            "20261221-100000",
            "me",
            &node_key_of,
        )
    }

    fn layout_with(sid: u64) -> mullion_store::SavedLayout {
        mullion_store::SavedLayout {
            tabs: vec![SavedTab {
                kind: SavedTabKind::Terminal,
                session_id: SessionId(sid),
                title: "t".into(),
                focus_leaf: 0,
                tree: vec![SavedNodeEntry::leaf_with(Some(SessionId(sid)), None)],
            }],
            ..Default::default()
        }
    }

    fn leaf_ids(w: &World, id: &str) -> (SessionId, Option<SessionId>) {
        let e = mullion_store::list_records(w.dir.path(), 0)
            .into_iter()
            .find(|e| e.id == id)
            .unwrap();
        (
            e.layout.tabs[0].session_id,
            e.layout.tabs[0].tree[0].session_id,
        )
    }

    #[test]
    fn backup_happens_before_any_write() {
        let w = world();
        let mut s = open(&w);
        let p = preview(&w, &s);
        let before = read(&w, "sessions.toml");
        let before_sec = read(&w, "secrets.enc");
        let dir = run(&w, &mut s, &p).unwrap();
        assert_eq!(dir, backup_dir(w.dir.path(), "20261221-100000"));
        assert_eq!(std::fs::read(dir.join("sessions.toml")).unwrap(), before);
        assert_eq!(std::fs::read(dir.join("secrets.enc")).unwrap(), before_sec);
        assert_ne!(read(&w, "sessions.toml"), before, "盘上应已合并");
        assert!(
            !w.dir.path().join(crate::win_consent::FILE).exists(),
            "没有授权就不许凭空造出授权文件"
        );
    }

    #[test]
    fn a_failure_after_the_vault_write_restores_everything_from_backup() {
        let w = world();
        let hist = mullion_store::history_dir(w.dir.path());
        std::fs::create_dir_all(&hist).unwrap();
        mullion_store::save_record(w.dir.path(), "dead", &layout_with(w.absorb.0)).unwrap();
        // 让改写 dead 记录时的原子写失败:临时文件的位置被一个目录占住。
        std::fs::create_dir(hist.join("dead.tmp")).unwrap();
        let mut s = open(&w);
        let p = preview(&w, &s);
        let (sess, sec) = (read(&w, "sessions.toml"), read(&w, "secrets.enc"));
        let err = run(&w, &mut s, &p).unwrap_err();
        assert!(err.contains("已从备份恢复"), "{err}");
        assert_eq!(read(&w, "sessions.toml"), sess);
        assert_eq!(read(&w, "secrets.enc"), sec);
        assert!(
            s.list().iter().any(|r| r.id == w.absorb),
            "内存里的库也要回到合并前"
        );
        assert_eq!(leaf_ids(&w, "dead").0, w.absorb, "布局回到原样");
    }

    #[test]
    fn a_changed_store_between_preview_and_execute_aborts_without_writing() {
        let w = world();
        let mut s = open(&w);
        let p = preview(&w, &s);
        // 另一个实例把被并入方的备注改成与保留方相同 -> 备注不再是丢弃项。
        let path = w.dir.path().join("sessions.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        let changed = text.replace("absorb note", "keep note");
        assert_ne!(text, changed, "测试前提:盘上要真的变");
        std::fs::write(&path, &changed).unwrap();
        let err = run(&w, &mut s, &p).unwrap_err();
        assert!(err.contains("数据已变化"), "{err}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            changed,
            "中止时不许写盘"
        );
        assert!(s.list().iter().any(|r| r.id == w.absorb));
    }

    #[test]
    fn dead_and_own_history_records_are_rewritten_live_others_are_untouched() {
        let w = world();
        let c = w.dir.path();
        mullion_store::save_record(c, "dead", &layout_with(w.absorb.0)).unwrap();
        mullion_store::save_record(c, "me", &layout_with(w.absorb.0)).unwrap();
        mullion_store::save_record(c, "live", &layout_with(w.absorb.0)).unwrap();
        mullion_store::touch_alive(c, "live", mullion_store::now_secs()).unwrap();
        mullion_store::layout::save(c, &layout_with(w.absorb.0)).unwrap();
        let mut s = open(&w);
        let p = preview(&w, &s);
        run(&w, &mut s, &p).unwrap();
        let k = (w.keep, Some(w.keep));
        assert_eq!(leaf_ids(&w, "dead"), k);
        assert_eq!(leaf_ids(&w, "me"), k);
        assert_eq!(
            leaf_ids(&w, "live"),
            (w.absorb, Some(w.absorb)),
            "存活他实例不动"
        );
        let l = mullion_store::layout::load(c).layout;
        assert_eq!(l.tabs[0].session_id, w.keep);
        // 备份里是改写前的布局。
        let bak = backup_dir(c, "20261221-100000");
        assert!(bak.join("layouts/dead.toml").is_file());
        assert!(bak.join("layout.toml").is_file());
        assert!(!bak.join("layouts/live.alive").exists(), "心跳不进备份");
    }

    #[test]
    fn consent_is_carried_to_the_keepers_new_node_key() {
        let w = world();
        let mut s = open(&w);
        let p = preview(&w, &s);
        let old_absorb =
            node_key_of(&s, s.list().iter().find(|r| r.id == w.absorb).unwrap()).unwrap();
        crate::win_consent::give(w.dir.path(), &crate::win_link::node_tag(&old_absorb)).unwrap();
        run(&w, &mut s, &p).unwrap();
        let new_keep = node_key_of(&s, s.list().iter().find(|r| r.id == w.keep).unwrap()).unwrap();
        assert!(crate::win_consent::has(
            w.dir.path(),
            &crate::win_link::node_tag(&new_keep)
        ));
        // 只增不删:旧标记还在。
        assert!(crate::win_consent::has(
            w.dir.path(),
            &crate::win_link::node_tag(&old_absorb)
        ));
    }

    fn summ(w: &World, s: &SessionStore, p: &MergePlan) -> Summary {
        summary(
            p,
            s.list(),
            s.vault().groups(),
            s.tunnels(),
            SAME_FP,
            &backup_dir(w.dir.path(), "x"),
        )
    }

    #[test]
    fn summary_dropped_lines_match_the_executed_record() {
        let w = world();
        let mut s = open(&w);
        let p = preview(&w, &s);
        let sm = summ(&w, &s, &p);
        let (k0, a0) = (
            s.list().iter().find(|r| r.id == w.keep).unwrap().clone(),
            s.list().iter().find(|r| r.id == w.absorb).unwrap().clone(),
        );
        run(&w, &mut s, &p).unwrap();
        let after = Vault::open(w.dir.path().to_path_buf(), &key()).unwrap();
        let k1 = after.get(w.keep).unwrap();
        let mut seen = 0;
        for l in &sm.lines {
            let LineKind::Dropped(f) = l.kind else {
                continue;
            };
            // 保留方这一项没变。
            let (kv, av, now) = match f {
                DroppedField::Name => (
                    k0.identity.name.clone(),
                    a0.identity.name.clone(),
                    k1.identity.name.clone(),
                ),
                DroppedField::Note => (
                    k0.identity.note.clone(),
                    a0.identity.note.clone(),
                    k1.identity.note.clone(),
                ),
                DroppedField::Tags => (
                    k0.identity.tags.join(","),
                    a0.identity.tags.join(","),
                    k1.identity.tags.join(","),
                ),
                DroppedField::Color => (
                    k0.appearance.color.clone().unwrap().hex,
                    a0.appearance.color.clone().unwrap().hex,
                    k1.appearance.color.clone().unwrap().hex,
                ),
                // 无值的项:只验保留方没变。
                DroppedField::Icon => {
                    assert_eq!(k1.appearance.icon, k0.appearance.icon);
                    assert!(l.values.is_none());
                    seen += 1;
                    continue;
                }
                DroppedField::Automation => {
                    assert_eq!(k1.automation, k0.automation);
                    assert!(l.values.is_none());
                    seen += 1;
                    continue;
                }
                other => panic!("测试数据没覆盖 {other:?}"),
            };
            assert_eq!(now, kv, "{f:?}:执行后保留方的值");
            assert_eq!(l.values, Some((kv, av)), "{f:?}:摘要写的丢弃值");
            seen += 1;
        }
        assert_eq!(seen, p.dropped.len(), "摘要要把每个丢弃项都列出来");
        assert!(seen >= 6);
    }

    #[test]
    fn summary_never_prints_automation_or_icon_payloads() {
        let w = world();
        let s = open(&w);
        let p = preview(&w, &s);
        assert!(p.dropped.contains(&DroppedField::Automation));
        assert!(p.dropped.contains(&DroppedField::Icon));
        let sm = summ(&w, &s, &p);
        let all = format!("{}\n{:?}", sm.text(), sm);
        assert!(!all.contains("SECRET123"), "自动化内容漏进了摘要");
        assert!(
            !all.contains("ICONPAYLOAD") && !all.contains("QUJDREVG"),
            "图标漏进了摘要"
        );
        assert!(!all.contains("PLACEHOLDER-KEY"), "密文漏进了摘要");
        assert!(sm.text().contains("已验证同一台机器"));
        assert!(sm.text().contains("192.0.2.10:22"));
        assert!(sm.text().contains("198.51.100.7:2222"));
    }

    #[test]
    fn summary_flags_a_listen_port_clash() {
        let w = world();
        let mut v = Vault::open(w.dir.path().to_path_buf(), &key()).unwrap();
        let t = |sid, target: &str| TunnelDraft {
            session_id: sid,
            listen_port: 9222,
            name: String::new(),
            note: String::new(),
            autostart: false,
            kind: mullion_store::TunnelKind::Local {
                target_host: target.into(),
                target_port: 80,
                expose: false,
            },
        };
        v.add_tunnel(t(w.keep, "203.0.113.1"));
        v.add_tunnel(t(w.absorb, "203.0.113.2"));
        v.save().unwrap();
        let s = open(&w);
        let p = preview(&w, &s);
        let sm = summ(&w, &s, &p);
        assert_eq!(
            sm.lines
                .iter()
                .filter(|l| l.kind == LineKind::PortClash)
                .count(),
            1,
            "{}",
            sm.text()
        );
        // 对照:目标相同 -> 去重,不算冲突。
        let mut v = Vault::open(w.dir.path().to_path_buf(), &key()).unwrap();
        let moved = v
            .tunnels()
            .iter()
            .find(|x| x.session_id == w.absorb)
            .unwrap()
            .id;
        let mut d = t(w.absorb, "203.0.113.1");
        d.listen_port = 9222;
        v.update_tunnel(moved, d).unwrap();
        v.save().unwrap();
        let s = open(&w);
        let p = preview(&w, &s);
        assert!(summ(&w, &s, &p)
            .lines
            .iter()
            .all(|l| l.kind != LineKind::PortClash));
    }

    /// 预览之后盘上变了,摘要里的值与实际不符 -> 必须中止(丢弃项种类不变也一样)。
    fn abort_after_disk_edit(edit: impl FnOnce(&World)) {
        let w = world();
        let mut s = open(&w);
        let p = preview(&w, &s);
        let sm = summ(&w, &s, &p);
        let before = read(&w, "sessions.toml");
        edit(&w);
        let edited = read(&w, "sessions.toml");
        assert_ne!(before, edited, "测试前提:盘上要真的变");
        let err = run_with(&w, &mut s, &p, &sm).unwrap_err();
        assert!(err.contains("数据已变化"), "{err}");
        assert_eq!(read(&w, "sessions.toml"), edited, "中止时不许写盘");
    }

    #[test]
    fn a_renamed_absorbed_session_aborts_even_though_the_dropped_kinds_are_unchanged() {
        abort_after_disk_edit(|w| {
            let path = w.dir.path().join("sessions.toml");
            let t = std::fs::read_to_string(&path).unwrap();
            std::fs::write(&path, t.replace("absorb-name", "absorb-renamed")).unwrap();
        });
    }

    #[test]
    fn a_tunnel_added_to_the_absorbed_session_after_preview_aborts() {
        abort_after_disk_edit(|w| {
            let mut v = Vault::open(w.dir.path().to_path_buf(), &key()).unwrap();
            v.add_tunnel(TunnelDraft {
                session_id: w.absorb,
                listen_port: 9333,
                name: String::new(),
                note: String::new(),
                autostart: false,
                kind: mullion_store::TunnelKind::Dynamic,
            });
            v.save().unwrap();
        });
    }

    #[test]
    fn a_route_changed_on_the_absorbed_session_after_preview_aborts() {
        abort_after_disk_edit(|w| {
            let path = w.dir.path().join("sessions.toml");
            let t = std::fs::read_to_string(&path).unwrap();
            std::fs::write(&path, t.replace("port = 2222", "port = 2223")).unwrap();
        });
    }

    #[test]
    fn consent_the_keeper_already_had_follows_its_changed_node_key() {
        let w = world_opts(true);
        let mut s = open(&w);
        let p = preview(&w, &s);
        let rec = |s: &SessionStore, id| s.list().iter().find(|r| r.id == id).unwrap().clone();
        let old_keep = node_key_of(&s, &rec(&s, w.keep)).unwrap();
        crate::win_consent::give(w.dir.path(), &crate::win_link::node_tag(&old_keep)).unwrap();
        run(&w, &mut s, &p).unwrap();
        let new_keep = node_key_of(&s, &rec(&s, w.keep)).unwrap();
        assert_ne!(old_keep, new_keep, "测试前提:合并后保留方的节点键要变");
        assert!(crate::win_consent::has(
            w.dir.path(),
            &crate::win_link::node_tag(&new_keep)
        ));
    }

    #[test]
    fn a_rollback_removes_files_the_run_created_and_leaves_live_records_alone() {
        let w = world();
        let c = w.dir.path();
        let hist = mullion_store::history_dir(c);
        mullion_store::save_record(c, "dead", &layout_with(w.absorb.0)).unwrap();
        mullion_store::save_record(c, "live", &layout_with(w.absorb.0)).unwrap();
        mullion_store::touch_alive(c, "live", mullion_store::now_secs()).unwrap();
        // 备份时没有 secrets.enc:执行中的 save 会新建它。
        std::fs::remove_file(c.join("secrets.enc")).unwrap();
        std::fs::create_dir(hist.join("dead.tmp")).unwrap();
        let live_before = std::fs::read(hist.join("live.toml")).unwrap();
        let mut s = open(&w);
        let p = preview(&w, &s);
        let err = run(&w, &mut s, &p).unwrap_err();
        assert!(err.contains("已从备份恢复"), "{err}");
        assert!(!c.join("secrets.enc").exists(), "执行中新建的文件要删掉");
        assert_eq!(std::fs::read(hist.join("live.toml")).unwrap(), live_before);
    }

    fn tunnel_draft(sid: SessionId, port: u16, autostart: bool) -> mullion_store::TunnelDraft {
        mullion_store::TunnelDraft {
            session_id: sid,
            listen_port: port,
            name: String::new(),
            note: String::new(),
            autostart,
            kind: mullion_store::TunnelKind::Local {
                target_host: "203.0.113.1".into(),
                target_port: 80,
                expose: false,
            },
        }
    }

    /// 自动启动是隐性后果:吃掉开着自启的重复项 -> 保留方那条被打开;
    /// 改挂过来的自带自启 -> 另起一行。没有就不出现。
    ///
    /// 自证会变红:删掉 `summary` 里那两个 `push`。
    #[test]
    fn summary_lists_autostart_consequences_only_when_there_are_some() {
        let w = world();
        let s = open(&w);
        let p = preview(&w, &s);
        let none = summ(&w, &s, &p).text();
        assert!(!none.contains("自动启动"), "{none}");

        let mut v = Vault::open(w.dir.path().to_path_buf(), &key()).unwrap();
        v.add_tunnel(tunnel_draft(w.keep, 9222, false)); // 保留方 9222,未自启
        v.add_tunnel(tunnel_draft(w.absorb, 9222, true)); // 同目标重复,自启 -> 去重并打开保留方自启
        v.add_tunnel(tunnel_draft(w.absorb, 9333, true)); // 改挂,自带自启
        v.save().unwrap();
        let s = open(&w);
        let p = preview(&w, &s);
        let sm = summ(&w, &s, &p);
        let t = sm.text();
        assert!(t.contains("将开启自动启动的隧道:1 条"), "{t}");
        assert!(t.contains("改挂过来的隧道里开着自动启动的:1 条"), "{t}");
        // 两行都在 same_summary 的比较范围内(只有 Backup 行不比)。
        let mut other = sm.clone();
        other.lines.retain(|l| !l.text.contains("自动启动"));
        assert!(!same_summary(&sm, &other));
    }

    /// 放弃内存改动时盘上读不回来,错误要说明内存可能与磁盘不一致。
    #[test]
    fn a_failed_discard_tells_the_user_to_restart() {
        let w = world();
        let mut s = open(&w);
        assert_eq!(discard_note(&mut s), "", "正常时不追加任何话");
        // 先让库有未落盘的改动,再把盘上的密文弄坏并改动 sessions.toml,重读必败。
        s.merge_sessions(w.keep, w.absorb, &fp, "now").unwrap();
        std::fs::write(w.dir.path().join("secrets.enc"), b"not a secrets file").unwrap();
        let mut t = std::fs::read_to_string(w.dir.path().join("sessions.toml")).unwrap();
        t.push('\n');
        std::fs::write(w.dir.path().join("sessions.toml"), t).unwrap();
        let note = discard_note(&mut s);
        assert!(note.contains("请重启 Mullion,不要再保存"), "{note}");
    }

    /// `layout.toml` 读不懂时合并照做,但要把「没改写」交给界面说。
    #[test]
    fn an_unparsable_layout_file_is_reported_as_skipped() {
        let w = world();
        std::fs::write(
            w.dir.path().join(mullion_store::layout::LAYOUT_FILE),
            b"\x00 not toml [[[",
        )
        .unwrap();
        let mut s = open(&w);
        let p = preview(&w, &s);
        let sm = summ(&w, &s, &p);
        let done = run_done(&w, &mut s, &p, &sm).unwrap();
        assert!(done.layout_skipped);

        let w = world();
        let mut s = open(&w);
        let p = preview(&w, &s);
        let sm = summ(&w, &s, &p);
        assert!(!run_done(&w, &mut s, &p, &sm).unwrap().layout_skipped);
    }

    #[test]
    fn restore_paths_touches_only_the_paths_it_is_given() {
        let cfg = tempfile::tempdir().unwrap();
        let bak = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(cfg.path().join("layouts")).unwrap();
        std::fs::create_dir_all(bak.path().join("layouts")).unwrap();
        // 备份里有、配置里被别人改过的存活记录:不在写过的集合里,不许被旧字节覆盖。
        std::fs::write(bak.path().join("layouts/live.toml"), "old").unwrap();
        std::fs::write(cfg.path().join("layouts/live.toml"), "newer").unwrap();
        std::fs::write(bak.path().join("sessions.toml"), "orig").unwrap();
        std::fs::write(cfg.path().join("sessions.toml"), "merged").unwrap();
        std::fs::write(cfg.path().join("win-link-consent"), "x").unwrap();
        restore_paths(
            cfg.path(),
            bak.path(),
            &["sessions.toml".into(), "win-link-consent".into()],
        )
        .unwrap();
        let rd = |p: &str| std::fs::read_to_string(cfg.path().join(p)).unwrap();
        assert_eq!(rd("sessions.toml"), "orig");
        assert_eq!(rd("layouts/live.toml"), "newer");
        assert!(!cfg.path().join("win-link-consent").exists());
    }
}

#[cfg(test)]
mod local_use_tests {
    use super::*;

    /// 四路会话来源与文件端点都进了同一份占用表;`None` 的标签不产生条目。
    #[test]
    fn local_use_collects_tabs_restored_dials_tunnels_and_files_endpoints() {
        let id = |n| SessionId(n);
        let u = LocalUse::collect(
            [Some(id(1)), None],
            [Some(id(2))],
            [Some(id(3)), None],
            [id(4)],
            [("192.0.2.7".to_string(), 22)],
        );
        assert_eq!(u.sessions, BTreeSet::from([id(1), id(2), id(3), id(4)]));
        // Restored 标签:分屏里叶子级的会话也算在用(与布局准入同口径)。
        let tree = [
            mullion_store::SavedNodeEntry::leaf_with(Some(id(5)), None),
            mullion_store::SavedNodeEntry::leaf_with(None, None),
        ];
        let u2 = LocalUse::collect([], restored_tab_sessions(id(2), &tree), [], [], []);
        assert_eq!(u2.sessions, BTreeSet::from([id(2), id(5)]));
        assert!(u.endpoints.contains(&("192.0.2.7".to_string(), 22)));
        assert_eq!(u.endpoints.len(), 1);
    }
}
