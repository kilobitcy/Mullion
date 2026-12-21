//! F410:把两条会话合并成一台设备(纯函数,零 IO)。
//!
//! 设计 §4。**合并不可逆**,所以准入从严(D7:两边都连过且指纹相同)。
//! 这里只管 `sessions.toml` + `secrets.enc` 里的东西;布局/历史文件、F402
//! 隐藏隧道、备份、「有连接在用」的判断都在 app 侧(R5)。
//!
//! 已知未处理:被并入方的隧道若与保留方某条隧道**侦听端口相同但类型/目标不同**,
//! 不算重复,照样改挂保留方,合并后两条隧道抢同一个端口 —— `plan` 不拒也不报,
//! 留给 F414 的确认页提示。

use crate::credential::Auth;
use crate::group::GroupRecord;
use crate::model::{GroupId, SecretEntry, SessionId, SessionRecord};
use crate::network::{NetworkPrefs, ProxyChoice};
use crate::project::{ProjectId, ProjectRecord};
use crate::route::{auth_proxy_endpoints, effective_network, is_plain, validate_routes, Route};
use crate::tunnel::{TunnelId, TunnelRecord};

/// 合并要读的几张表。
#[derive(Clone, Copy)]
pub struct Tables<'a> {
    pub sessions: &'a [SessionRecord],
    pub groups: &'a [GroupRecord],
    pub tunnels: &'a [TunnelRecord],
    pub projects: &'a [ProjectRecord],
}

/// 不让合并的原因。界面直接显示 `Display`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeRefusal {
    SameSession,
    NotFound(SessionId),
    ProtocolDiffers,
    /// 凭据不同:引用的不是同一份,或内联凭据(含密文)不一致。
    CredentialDiffers,
    /// 这条会话从没被用户主动连上过(`last_connected_at` 为空)。
    /// known_hosts 按 `(host, port)` 记、不分路径,光查到指纹不足以说明连上过。
    NeverConnected(SessionId),
    /// 这条线路还没连过,拿不到主机指纹。
    NotVerified {
        host: String,
        port: u16,
    },
    /// 指纹不同 —— 不是同一台机器。
    DifferentMachine,
    /// 合并后认证代理端点不止一个(设计 D9)。
    TooManyAuthProxies,
    /// 合并后跳板链成环(例如一方经另一方跳转)。
    JumpCycle,
}

impl std::fmt::Display for MergeRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MergeRefusal::SameSession => write!(f, "不能与自己合并"),
            MergeRefusal::NotFound(id) => write!(f, "会话不存在:{id:?}"),
            MergeRefusal::ProtocolDiffers => write!(f, "协议不同"),
            MergeRefusal::CredentialDiffers => write!(f, "凭据不同"),
            MergeRefusal::NeverConnected(id) => write!(
                f,
                "会话 {id:?} 还没成功连过,无法确认是同一台机器 —— 先连一次"
            ),
            MergeRefusal::NotVerified { host, port } => {
                write!(
                    f,
                    "{host}:{port} 还没连过,无法确认是同一台机器 —— 先各连一次"
                )
            }
            MergeRefusal::DifferentMachine => write!(f, "主机指纹不同,不是同一台机器"),
            MergeRefusal::TooManyAuthProxies => {
                write!(f, "合并后会有两个带用户名的代理,而代理口令只存一份")
            }
            MergeRefusal::JumpCycle => write!(f, "合并后跳板链会成环"),
        }
    }
}

fn find(t: &Tables<'_>, id: SessionId) -> Result<SessionRecord, MergeRefusal> {
    t.sessions
        .iter()
        .find(|s| s.id == id)
        .cloned()
        .ok_or(MergeRefusal::NotFound(id))
}

/// 两条会话能不能合并。**任一不满足即拒绝**,不做「部分合并」。
///
/// - `secret_of`:取一条会话的密文(内联凭据要连密文比)。
/// - `fingerprint_of`:按 `(host, port)` 查主机指纹;`None` = 没连过。
///   拼 `known_hosts` 键的函数在 `mullion-ssh`,store 不能依赖它,所以由调用方
///   包成闭包传进来(同 `project::can_join` 的理由)。
///
/// 判定次序:同一条 → 存在 → 协议 → 凭据 → 两边都主动连上过 → 每条线路指纹一致。
///
/// 「主动连上过」看 `last_connected_at`(只在用户发起的拨号连上之后才写,见
/// `Vault::touch_session_connected`)。光查 known_hosts 不够:它按 `(host, port)`
/// 记、不分路径,经跳板 X 与经跳板 Y 到达的 `10.0.0.5:22` 会查到同一条记录,
/// 而其中一条可能从没连上过(TOFU 一直在拒)。
///
/// **剩余风险**:两条会话都连上过、指纹也一致时,同一个 `host:port` 经不同路径
/// 到达的是不是同一台机器(例如两个内网里各有一台 `10.0.0.5`,且恰好共用一把
/// 主机密钥),store 层判断不了 —— 交给 F414 确认页把各线路路径摆出来让用户确认。
///
/// 认证代理与跳板成环两项要看合并**结果**,在 [`plan`] 里判。
pub fn check_admission(
    keep: SessionId,
    absorb: SessionId,
    t: &Tables<'_>,
    secret_of: &dyn Fn(SessionId) -> Option<SecretEntry>,
    fingerprint_of: &dyn Fn(&str, u16) -> Option<String>,
) -> Result<(), MergeRefusal> {
    if keep == absorb {
        return Err(MergeRefusal::SameSession);
    }
    let k = find(t, keep)?;
    let a = find(t, absorb)?;
    if k.connection.protocol != a.connection.protocol {
        return Err(MergeRefusal::ProtocolDiffers);
    }
    match (&k.auth, &a.auth) {
        (Auth::Ref(x), Auth::Ref(y)) if x == y => {}
        (Auth::Inline(x), Auth::Inline(y)) if x == y => {
            let sk = secret_of(keep).unwrap_or_default();
            let sa = secret_of(absorb).unwrap_or_default();
            if sk.password != sa.password
                || sk.passphrase != sa.passphrase
                || sk.private_key != sa.private_key
            {
                return Err(MergeRefusal::CredentialDiffers);
            }
        }
        _ => return Err(MergeRefusal::CredentialDiffers),
    }
    for rec in [&k, &a] {
        if rec.last_connected_at.is_none() {
            return Err(MergeRefusal::NeverConnected(rec.id));
        }
    }
    let mut seen: Option<String> = None;
    for r in k.all_routes().into_iter().chain(a.all_routes()) {
        let Some(fp) = fingerprint_of(&r.host, r.port) else {
            return Err(MergeRefusal::NotVerified {
                host: r.host,
                port: r.port,
            });
        };
        match &seen {
            None => seen = Some(fp),
            Some(first) if *first != fp => return Err(MergeRefusal::DifferentMachine),
            Some(_) => {}
        }
    }
    Ok(())
}

/// 两边不一样、又只能留一份的字段。值本身在 `MergePlan::absorbed` 里,
/// 确认页自己取 —— 这里不拼字符串(自动化命令里可能有不该进日志的东西)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DroppedField {
    Name,
    Note,
    Group,
    Tags,
    Color,
    Icon,
    Terminal,
    Automation,
    SftpDefaults,
}

/// 一次合并的完整结果。[`apply`] 照它改表;确认页照它显示。
///
/// Debug 是手写打码的:`merged`/`absorbed` 里有自动化命令与环境变量(可能含
/// token),`merged_secret` 是密文明文 —— 一条 `{:?}` 日志就会把它们写进日志文件。
#[derive(Clone)]
pub struct MergePlan {
    pub keep: SessionId,
    pub absorb: SessionId,
    /// 合并后的保留方记录(线路已排好)。
    pub merged: SessionRecord,
    /// 合并后保留方的密文;`None` = 没有任何密文。
    pub merged_secret: Option<SecretEntry>,
    /// 被并入方合并前的原样,供确认页显示 `dropped` 各项的值。
    pub absorbed: SessionRecord,
    /// 改挂到保留方的隧道。
    pub tunnels_moved: Vec<TunnelId>,
    /// 与保留方已有隧道完全相同、被删掉的隧道。
    pub tunnels_deduped: Vec<TunnelId>,
    /// 因为吃掉了一条开着自动启动的重复隧道,而要打开自动启动的保留方隧道。
    pub tunnels_autostart_on: Vec<TunnelId>,
    /// 从被并入方新增进来的书签数(远端 + 本地)。
    pub bookmarks_added: usize,
    pub dropped: Vec<DroppedField>,
    /// 节点列表或首选节点被改写的项目。
    pub projects_touched: Vec<ProjectId>,
    /// 把被并入方当跳板(第 1 条线路或任意 `routes[]`)、合并后改指保留方的
    /// 会话。不含保留方与被并入方本身。确认页提示「这些会话的拨号路径会变」。
    pub jumps_rewritten_sessions: Vec<SessionId>,
    /// 同上,挂在分组上的跳板。
    pub jumps_rewritten_groups: Vec<GroupId>,
}

impl std::fmt::Debug for MergePlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MergePlan")
            .field("keep", &self.keep)
            .field("absorb", &self.absorb)
            .field("merged_secret", &self.merged_secret.is_some())
            .field("tunnels_moved", &self.tunnels_moved)
            .field("tunnels_deduped", &self.tunnels_deduped)
            .field("tunnels_autostart_on", &self.tunnels_autostart_on)
            .field("bookmarks_added", &self.bookmarks_added)
            .field("dropped", &self.dropped)
            .field("projects_touched", &self.projects_touched)
            .field("jumps_rewritten_sessions", &self.jumps_rewritten_sessions)
            .field("jumps_rewritten_groups", &self.jumps_rewritten_groups)
            .finish_non_exhaustive()
    }
}

fn group_of<'a>(t: &Tables<'a>, s: &SessionRecord) -> Option<&'a GroupRecord> {
    s.identity
        .group_id
        .and_then(|gid| t.groups.iter().find(|g| g.id == gid))
}

/// 两个 RFC3339 时间取较新者。解析不出来时退回字典序(只可能来自手改文件)。
fn newer(a: Option<String>, b: Option<String>) -> Option<String> {
    use time::format_description::well_known::Rfc3339;
    use time::OffsetDateTime;
    match (a, b) {
        (Some(x), Some(y)) => {
            let later = match (
                OffsetDateTime::parse(&x, &Rfc3339),
                OffsetDateTime::parse(&y, &Rfc3339),
            ) {
                (Ok(tx), Ok(ty)) => ty > tx,
                _ => y > x,
            };
            Some(if later { y } else { x })
        }
        (x, y) => x.or(y),
    }
}

/// 算出合并结果。**不改任何东西**;准入不过或结果不合法时拒绝。
pub fn plan(
    keep: SessionId,
    absorb: SessionId,
    t: &Tables<'_>,
    secret_of: &dyn Fn(SessionId) -> Option<SecretEntry>,
    fingerprint_of: &dyn Fn(&str, u16) -> Option<String>,
    now_rfc3339: &str,
) -> Result<MergePlan, MergeRefusal> {
    check_admission(keep, absorb, t, secret_of, fingerprint_of)?;
    let k = find(t, keep)?;
    let a = find(t, absorb)?;
    let (kg, ag) = (group_of(t, &k), group_of(t, &a));

    // ---- 线路 ----
    let mut routes = k.all_routes();
    let keep_has_auth_proxy = !auth_proxy_endpoints(&routes, kg).is_empty();
    let absorb_has_auth_proxy = !auth_proxy_endpoints(&a.all_routes(), ag).is_empty();
    for mut r in a.all_routes() {
        if k.identity.group_id != a.identity.group_id {
            // 换组之后继承来源变了:把原来生效的值写死,行为才不变。
            let (proxy, jump) = effective_network(&r, ag);
            r.network = NetworkPrefs {
                proxy: Some(proxy.unwrap_or(ProxyChoice::Direct)),
                jump: Some(jump),
            };
        }
        let same = |x: &&mut Route| {
            x.host == r.host
                && x.port == r.port
                && effective_network(x, kg) == effective_network(&r, kg)
        };
        match routes.iter_mut().find(same) {
            // 折成一条:保留方没起名就沿用被并入方的名字,否则名字静默丢失。
            Some(twin) => {
                if twin.label.is_none() {
                    twin.label = r.label;
                }
            }
            None => routes.push(r),
        }
    }
    // 稳定排序:直连在前;同类内保持「保留方在前」的原次序(设计 D5)。
    routes.sort_by_key(|r| !is_plain(r, kg));
    validate_routes(&routes, kg).map_err(|_| MergeRefusal::TooManyAuthProxies)?;

    // ---- 记录 ----
    let mut merged = k.clone();
    merged
        .set_routes(routes)
        .map_err(|_| MergeRefusal::TooManyAuthProxies)?;
    merged.modified_at = now_rfc3339.to_string();
    merged.last_connected_at = newer(k.last_connected_at.clone(), a.last_connected_at.clone());
    let mut bookmarks_added = 0;
    for b in &a.sftp.bookmarks {
        let before = merged.sftp.bookmarks.len();
        crate::vault::push_deduped(&mut merged.sftp.bookmarks, b.clone());
        bookmarks_added += merged.sftp.bookmarks.len() - before;
    }
    for b in &a.sftp.local_bookmarks {
        let before = merged.sftp.local_bookmarks.len();
        crate::vault::push_deduped(&mut merged.sftp.local_bookmarks, b.clone());
        bookmarks_added += merged.sftp.local_bookmarks.len() - before;
    }

    // ---- 丢弃项 ----
    let mut dropped = Vec::new();
    let mut note = |differs: bool, f: DroppedField| {
        if differs {
            dropped.push(f);
        }
    };
    note(k.identity.name != a.identity.name, DroppedField::Name);
    note(k.identity.note != a.identity.note, DroppedField::Note);
    note(
        k.identity.group_id != a.identity.group_id,
        DroppedField::Group,
    );
    note(k.identity.tags != a.identity.tags, DroppedField::Tags);
    note(
        k.appearance.color != a.appearance.color,
        DroppedField::Color,
    );
    note(k.appearance.icon != a.appearance.icon, DroppedField::Icon);
    note(k.terminal != a.terminal, DroppedField::Terminal);
    note(k.automation != a.automation, DroppedField::Automation);
    note(
        k.sftp.default_remote != a.sftp.default_remote
            || k.sftp.default_local != a.sftp.default_local
            || k.sftp.screenshot_dir != a.sftp.screenshot_dir,
        DroppedField::SftpDefaults,
    );

    // ---- 密文 ----
    // 代理口令只跟着**拥有认证代理**的一方走。两边都有时(准入已保证端点相同)
    // 才互为后备;只有一方有时,另一方存着的代理口令是残留,属于别的(或已不在
    // 的)代理,绝不能顶上去 —— 那等于把它发给一个陌生端点。
    let sk = secret_of(keep).unwrap_or_default();
    let sa = secret_of(absorb).unwrap_or_default();
    let proxy_password = match (keep_has_auth_proxy, absorb_has_auth_proxy) {
        (true, true) => sk.proxy_password.clone().or(sa.proxy_password.clone()),
        (true, false) => sk.proxy_password.clone(),
        (false, true) => sa.proxy_password.clone(),
        (false, false) => sk.proxy_password.clone(),
    };
    let secret = SecretEntry {
        proxy_password,
        ..sk
    };
    let merged_secret = (secret != SecretEntry::default()).then_some(secret);

    // ---- 隧道 ----
    let mut tunnels_moved = Vec::new();
    let mut tunnels_deduped = Vec::new();
    let mut tunnels_autostart_on = Vec::new();
    for at in t.tunnels.iter().filter(|x| x.session_id == absorb) {
        let twin = t.tunnels.iter().find(|kt| {
            kt.session_id == keep && kt.listen_port == at.listen_port && kt.kind == at.kind
        });
        match twin {
            Some(kt) => {
                tunnels_deduped.push(at.id);
                if at.autostart && !kt.autostart && !tunnels_autostart_on.contains(&kt.id) {
                    tunnels_autostart_on.push(kt.id);
                }
            }
            None => tunnels_moved.push(at.id),
        }
    }

    // ---- 项目 ----
    let projects_touched = t
        .projects
        .iter()
        .filter(|p| p.nodes.contains(&absorb) || p.preferred == Some(absorb))
        .map(|p| p.id)
        .collect();

    // ---- 被改跳板的会话/分组 ----
    let jumps_via_absorb = |n: &NetworkPrefs| {
        n.jump
            .as_ref()
            .is_some_and(|c| c.iter().any(|hop| hop.0 == absorb))
    };
    let jumps_rewritten_sessions = t
        .sessions
        .iter()
        .filter(|s| s.id != keep && s.id != absorb)
        .filter(|s| {
            jumps_via_absorb(&s.network) || s.routes.iter().any(|r| jumps_via_absorb(&r.network))
        })
        .map(|s| s.id)
        .collect();
    let jumps_rewritten_groups = t
        .groups
        .iter()
        .filter(|g| jumps_via_absorb(&g.network))
        .map(|g| g.id)
        .collect();

    let plan = MergePlan {
        keep,
        absorb,
        merged,
        merged_secret,
        absorbed: a,
        tunnels_moved,
        tunnels_deduped,
        tunnels_autostart_on,
        bookmarks_added,
        dropped,
        projects_touched,
        jumps_rewritten_sessions,
        jumps_rewritten_groups,
    };
    // 在副本上落一遍再查环:环可能只在引用改写之后才出现。
    let mut sessions = t.sessions.to_vec();
    let mut groups = t.groups.to_vec();
    let mut tunnels = t.tunnels.to_vec();
    let mut projects = t.projects.to_vec();
    apply(
        &plan,
        &mut sessions,
        &mut groups,
        &mut tunnels,
        &mut projects,
    );
    // 只拒**这次合并新造出来**的环:库里原本就成环的会话不归咎于合并
    // (否则一处无关的坏配置会让所有合并都被拒,且理由指错)。合并前被并入方
    // 身上的环,合并后由保留方继承,也不算新环。
    let before: std::collections::BTreeSet<SessionId> = cyclic_sessions(t.sessions, t.groups)
        .into_iter()
        .map(|id| if id == absorb { keep } else { id })
        .collect();
    if cyclic_sessions(&sessions, &groups)
        .iter()
        .any(|id| !before.contains(id))
    {
        return Err(MergeRefusal::JumpCycle);
    }
    Ok(plan)
}

/// 把一处 `network` 里指向 `from` 的跳板改指 `to`,并折掉因此相邻重复的项。
fn rewrite_jumps(n: &mut NetworkPrefs, from: SessionId, to: SessionId) {
    let Some(chain) = n.jump.as_mut() else {
        return;
    };
    for hop in chain.iter_mut() {
        if hop.0 == from {
            hop.0 = to;
        }
    }
    chain.dedup();
}

/// 照 `plan` 改表。**调用方保证 `plan` 是对着这几张表算出来的**
/// (`Vault::merge_sessions` 在同一次调用里先算后改)。
///
/// 凡是存会话 id 的位置都要在这里改到 —— 清单由
/// `the_list_of_fields_holding_a_session_id_has_not_grown_unnoticed` 钉着。
pub fn apply(
    plan: &MergePlan,
    sessions: &mut Vec<SessionRecord>,
    groups: &mut [GroupRecord],
    tunnels: &mut Vec<TunnelRecord>,
    projects: &mut [ProjectRecord],
) {
    let (keep, absorb) = (plan.keep, plan.absorb);

    sessions.retain(|s| s.id != absorb);
    if let Some(slot) = sessions.iter_mut().find(|s| s.id == keep) {
        *slot = plan.merged.clone();
    }
    for s in sessions.iter_mut() {
        rewrite_jumps(&mut s.network, absorb, keep);
        for r in &mut s.routes {
            rewrite_jumps(&mut r.network, absorb, keep);
        }
    }
    for g in groups.iter_mut() {
        rewrite_jumps(&mut g.network, absorb, keep);
    }

    tunnels.retain(|t| !plan.tunnels_deduped.contains(&t.id));
    for t in tunnels.iter_mut() {
        if t.session_id == absorb {
            t.session_id = keep;
        }
        if plan.tunnels_autostart_on.contains(&t.id) {
            t.autostart = true;
        }
    }

    for p in projects.iter_mut() {
        let mut nodes: Vec<SessionId> = Vec::with_capacity(p.nodes.len());
        for n in &p.nodes {
            let n = if *n == absorb { keep } else { *n };
            if !nodes.contains(&n) {
                nodes.push(n);
            }
        }
        p.nodes = nodes;
        if p.preferred == Some(absorb) {
            p.preferred = Some(keep);
        }
    }
}

/// 哪些会话的跳板链(任一条线路)展开后成环。
///
/// `jump::expand_chain` 只看第 1 条线路(设计 D8);第 2 条起的线路各自的链用
/// `expand_chain_of` 展开,而它不知道发起方是谁 —— 所以再补一句「链里不许出现
/// 发起方自己」。
fn cyclic_sessions(
    sessions: &[SessionRecord],
    groups: &[GroupRecord],
) -> std::collections::BTreeSet<SessionId> {
    use std::collections::BTreeMap;
    let s_idx: BTreeMap<SessionId, SessionRecord> =
        sessions.iter().map(|s| (s.id, s.clone())).collect();
    let g_idx: BTreeMap<crate::model::GroupId, GroupRecord> =
        groups.iter().map(|g| (g.id, g.clone())).collect();
    let is_cycle = |e: &crate::StoreError| matches!(e, crate::StoreError::JumpCycle(_));
    let mut out = std::collections::BTreeSet::new();
    for s in sessions {
        if let Err(e) = crate::jump::expand_chain(s.id, &s_idx, &g_idx) {
            if is_cycle(&e) {
                out.insert(s.id);
            }
        }
        let group = s.identity.group_id.and_then(|gid| g_idx.get(&gid));
        for r in &s.routes {
            let chain = effective_network(r, group).1;
            match crate::jump::expand_chain_of(&chain, &s_idx, &g_idx) {
                Ok(ids) if ids.contains(&s.id) => {
                    out.insert(s.id);
                }
                Err(e) if is_cycle(&e) => {
                    out.insert(s.id);
                }
                _ => {}
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credential::CredentialId;
    use crate::model::{AuthKind, Connection, Identity, Protocol};

    pub(super) fn rec(id: u64, name: &str, host: &str, port: u16) -> SessionRecord {
        SessionRecord {
            id: SessionId(id),
            modified_at: "t".into(),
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
            auth: Auth::Ref(CredentialId(2)),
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

    pub(super) fn tables<'a>(sessions: &'a [SessionRecord]) -> Tables<'a> {
        Tables {
            sessions,
            groups: &[],
            tunnels: &[],
            projects: &[],
        }
    }

    pub(super) fn no_secret(_: SessionId) -> Option<SecretEntry> {
        None
    }

    pub(super) fn same_fp(_: &str, _: u16) -> Option<String> {
        Some("SHA256:SAME".into())
    }

    fn admit(
        sessions: &[SessionRecord],
        secret_of: &dyn Fn(SessionId) -> Option<SecretEntry>,
        fp: &dyn Fn(&str, u16) -> Option<String>,
    ) -> Result<(), MergeRefusal> {
        check_admission(SessionId(1), SessionId(8), &tables(sessions), secret_of, fp)
    }

    /// 一个「用户主动连上过」的会话(准入要求两边都是)。
    pub(super) fn connected(mut r: SessionRecord) -> SessionRecord {
        r.last_connected_at = Some("2026-12-01T00:00:00Z".into());
        r
    }

    fn pair() -> Vec<SessionRecord> {
        vec![
            connected(rec(1, "A", "10.0.0.5", 22)),
            connected(rec(8, "AR", "127.0.0.1", 47317)),
        ]
    }

    /// **known_hosts 不分路径**(复核):A 与 B 都是 10.0.0.5:22,一个经跳板 5、
    /// 一个经跳板 6 —— 可能是两台不同的机器,却查得到同一条指纹;B 甚至可能
    /// 一直被 TOFU 拒着、从没连上过。所以「两边都主动连上过」是硬前提,
    /// 指纹表给了值也不行。
    ///
    /// 自证会变红:删掉 `check_admission` 里查 `last_connected_at` 那一段。
    #[test]
    fn a_session_that_never_connected_is_refused_even_if_known_hosts_matches() {
        let mut s = pair();
        s[1].connection.host = "10.0.0.5".into();
        s[1].connection.port = 22;
        s[0].network.jump = Some(vec![crate::network::JumpRef(SessionId(5))]);
        s[1].network.jump = Some(vec![crate::network::JumpRef(SessionId(6))]);
        s[1].last_connected_at = None;
        s.push(connected(rec(5, "X", "x.example", 22)));
        s.push(connected(rec(6, "Y", "y.example", 22)));
        assert_eq!(
            admit(&s, &no_secret, &same_fp),
            Err(MergeRefusal::NeverConnected(SessionId(8)))
        );
        // 保留方没连过同样拒绝。
        let mut s = pair();
        s[0].last_connected_at = None;
        assert_eq!(
            admit(&s, &no_secret, &same_fp),
            Err(MergeRefusal::NeverConnected(SessionId(1)))
        );
    }

    /// 判定次序:凭据 → 是否连过 → 指纹。
    #[test]
    fn never_connected_is_judged_after_credentials_and_before_fingerprints() {
        let mut s = pair();
        s[1].last_connected_at = None;
        let no_fp = |_: &str, _: u16| None;
        assert_eq!(
            admit(&s, &no_secret, &no_fp),
            Err(MergeRefusal::NeverConnected(SessionId(8)))
        );
        s[1].auth = Auth::Ref(CredentialId(3));
        assert_eq!(
            admit(&s, &no_secret, &no_fp),
            Err(MergeRefusal::CredentialDiffers)
        );
    }

    #[test]
    fn a_verified_pair_with_the_same_credential_is_admitted() {
        assert_eq!(admit(&pair(), &no_secret, &same_fp), Ok(()));
    }

    #[test]
    fn merging_a_session_with_itself_or_a_missing_one_is_refused() {
        let s = pair();
        assert_eq!(
            check_admission(
                SessionId(1),
                SessionId(1),
                &tables(&s),
                &no_secret,
                &same_fp
            ),
            Err(MergeRefusal::SameSession)
        );
        assert_eq!(
            check_admission(
                SessionId(1),
                SessionId(99),
                &tables(&s),
                &no_secret,
                &same_fp
            ),
            Err(MergeRefusal::NotFound(SessionId(99)))
        );
    }

    #[test]
    fn different_protocols_are_refused() {
        let mut s = pair();
        s[1].connection.protocol = Protocol::Sftp;
        assert_eq!(
            admit(&s, &no_secret, &same_fp),
            Err(MergeRefusal::ProtocolDiffers)
        );
    }

    #[test]
    fn different_credential_references_are_refused() {
        let mut s = pair();
        s[1].auth = Auth::Ref(CredentialId(3));
        assert_eq!(
            admit(&s, &no_secret, &same_fp),
            Err(MergeRefusal::CredentialDiffers)
        );
        // 一边引用、一边内联:即使用户名相同也拒绝。
        s[1].auth = Auth::inline("u", AuthKind::Password);
        assert_eq!(
            admit(&s, &no_secret, &same_fp),
            Err(MergeRefusal::CredentialDiffers)
        );
    }

    /// **只比明文字段会把两把不同的私钥判成相同**(复核 R-5):内联凭据必须
    /// 连密文一起比。
    ///
    /// 自证会变红:删掉 `check_admission` 里比 `private_key` 的那一项。
    #[test]
    fn inline_credentials_that_differ_only_in_ciphertext_are_refused() {
        let mut s = pair();
        let kind = AuthKind::PublicKey {
            has_passphrase: false,
        };
        s[0].auth = Auth::inline("u", kind.clone());
        s[1].auth = Auth::inline("u", kind);
        let secret_of = |id: SessionId| {
            Some(SecretEntry {
                private_key: Some(format!("KEY-OF-{}", id.0)),
                ..Default::default()
            })
        };
        assert_eq!(
            admit(&s, &secret_of, &same_fp),
            Err(MergeRefusal::CredentialDiffers)
        );
        let same_key = |_: SessionId| {
            Some(SecretEntry {
                private_key: Some("KEY".into()),
                ..Default::default()
            })
        };
        assert_eq!(admit(&s, &same_key, &same_fp), Ok(()));
    }

    /// 代理口令不属于凭据,不参与「凭据相同」的判断。
    #[test]
    fn a_differing_proxy_password_does_not_make_credentials_differ() {
        let mut s = pair();
        s[0].auth = Auth::inline("u", AuthKind::Password);
        s[1].auth = Auth::inline("u", AuthKind::Password);
        let secret_of = |id: SessionId| {
            Some(SecretEntry {
                password: Some("pw".into()),
                proxy_password: (id.0 == 8).then(|| "proxy".to_string()),
                ..Default::default()
            })
        };
        assert_eq!(admit(&s, &secret_of, &same_fp), Ok(()));
    }

    /// D7:有一条线路没连过就拒绝,并指出是哪条。
    ///
    /// 自证会变红:把「没有指纹」改成 `continue`。
    #[test]
    fn a_route_that_was_never_connected_blocks_the_merge() {
        let fp = |host: &str, _: u16| (host != "127.0.0.1").then(|| "SHA256:X".to_string());
        assert_eq!(
            admit(&pair(), &no_secret, &fp),
            Err(MergeRefusal::NotVerified {
                host: "127.0.0.1".into(),
                port: 47317
            })
        );
    }

    #[test]
    fn different_fingerprints_are_refused() {
        let fp = |host: &str, _: u16| Some(format!("SHA256:{host}"));
        assert_eq!(
            admit(&pair(), &no_secret, &fp),
            Err(MergeRefusal::DifferentMachine)
        );
    }

    /// 已经是多线路的会话再合并:它的**每一条**线路都要验证过。
    #[test]
    fn every_route_of_a_multi_route_session_must_be_verified() {
        let mut s = pair();
        s[0].routes.push(crate::route::Route {
            label: None,
            host: "never".into(),
            port: 22,
            network: Default::default(),
        });
        let fp = |host: &str, _: u16| (host != "never").then(|| "SHA256:X".to_string());
        assert_eq!(
            admit(&s, &no_secret, &fp),
            Err(MergeRefusal::NotVerified {
                host: "never".into(),
                port: 22
            })
        );
    }

    use crate::network::{JumpRef, NetworkPrefs, ProxyChoice, ProxyEndpoint};
    use crate::sftp::Bookmark;
    use crate::tunnel::TunnelKind;

    fn local_tunnel(id: u64, session: u64, port: u16, target: u16) -> TunnelRecord {
        TunnelRecord {
            id: TunnelId(id),
            session_id: SessionId(session),
            listen_port: port,
            name: String::new(),
            note: String::new(),
            autostart: false,
            kind: TunnelKind::Local {
                target_host: "127.0.0.1".into(),
                target_port: target,
                expose: false,
            },
        }
    }

    fn adb_tunnel(id: u64, session: u64) -> TunnelRecord {
        TunnelRecord {
            id: TunnelId(id),
            session_id: SessionId(session),
            listen_port: crate::tunnel::ADB_NODE_PORT,
            name: String::new(),
            note: String::new(),
            autostart: false,
            kind: TunnelKind::Adb,
        }
    }

    fn mark(path: &str) -> Bookmark {
        Bookmark {
            name: String::new(),
            path: path.into(),
        }
    }

    fn do_plan(t: &Tables<'_>) -> Result<MergePlan, MergeRefusal> {
        plan(SessionId(1), SessionId(8), t, &no_secret, &same_fp, "now")
    }

    /// 实例里的那对:8 经跳板 6,1 直连。**保留的是 8**时直连线路仍排前面(D5)。
    #[test]
    fn plain_routes_go_first_then_the_keeper_wins_ties() {
        let mut s = pair();
        s[1].network.jump = Some(vec![JumpRef(SessionId(6))]);
        s.push(rec(6, "J", "jump.example", 22));
        let p = plan(
            SessionId(8),
            SessionId(1),
            &tables(&s),
            &no_secret,
            &same_fp,
            "now",
        )
        .unwrap();
        let all = p.merged.all_routes();
        assert_eq!(
            all.iter().map(|r| r.port).collect::<Vec<_>>(),
            vec![22, 47317],
            "直连(22)在前,经跳板的在后"
        );
        assert_eq!(p.merged.id, SessionId(8));
        assert_eq!(p.merged.identity.name, "AR", "名称取保留方");
        assert_eq!(p.merged.modified_at, "now");
    }

    /// 同类之内保留方在前。
    #[test]
    fn among_equally_plain_routes_the_keepers_come_first() {
        let p = do_plan(&tables(&pair())).unwrap();
        assert_eq!(
            p.merged
                .all_routes()
                .iter()
                .map(|r| r.port)
                .collect::<Vec<_>>(),
            vec![22, 47317]
        );
    }

    /// 两条会话的线路完全相同(同主机同端口同网络)时只留一条。
    #[test]
    fn identical_routes_collapse_into_one() {
        let mut s = pair();
        s[1].connection.host = "10.0.0.5".into();
        s[1].connection.port = 22;
        let p = do_plan(&tables(&s)).unwrap();
        assert_eq!(p.merged.all_routes().len(), 1);
    }

    /// 两条线路折成一条时,保留方没起名而被并入方起过名 —— 名字不能丢;
    /// 两边都起过名时取保留方的。
    #[test]
    fn collapsing_identical_routes_keeps_the_absorbed_label_when_the_keeper_has_none() {
        let mut s = pair();
        s[1].connection.host = "10.0.0.5".into();
        s[1].connection.port = 22;
        s[1].route_label = Some("在家".into());
        let p = do_plan(&tables(&s)).unwrap();
        assert_eq!(p.merged.all_routes().len(), 1);
        assert_eq!(p.merged.route_label.as_deref(), Some("在家"));

        s[0].route_label = Some("公司".into());
        let p = do_plan(&tables(&s)).unwrap();
        assert_eq!(p.merged.route_label.as_deref(), Some("公司"));
    }

    /// **被并入方从分组继承来的跳板不能在换组后悄悄变掉**:两边分组不同时,
    /// 把被并入方线路的生效网络写死进线路。
    ///
    /// 自证会变红:删掉 `plan` 里物化那一段 —— 合并后那条线路变成直连,
    /// 流量不再经过跳板,而且零报错。
    #[test]
    fn inherited_network_of_the_absorbed_side_is_materialised() {
        let mut s = pair();
        s[1].identity.group_id = Some(crate::model::GroupId(5));
        s.push(rec(6, "J", "jump.example", 22));
        let groups = [GroupRecord {
            id: crate::model::GroupId(5),
            name: "在家".into(),
            tags: Vec::new(),
            terminal: Default::default(),
            appearance: Default::default(),
            network: NetworkPrefs {
                proxy: None,
                jump: Some(vec![JumpRef(SessionId(6))]),
            },
            automation: Default::default(),
        }];
        let t = Tables {
            sessions: &s,
            groups: &groups,
            tunnels: &[],
            projects: &[],
        };
        let p = do_plan(&t).unwrap();
        let moved = &p.merged.routes[0];
        assert_eq!(moved.port, 47317);
        assert_eq!(moved.network.jump, Some(vec![JumpRef(SessionId(6))]));
        assert_eq!(moved.network.proxy, Some(ProxyChoice::Direct));
    }

    /// 实例里 adb 隧道建了 4 份:同类型同端口同目标的只留保留方那份。
    /// 端口错开的(9222 / 9322)都留下,改挂保留方。
    #[test]
    fn duplicate_tunnels_are_dropped_and_the_rest_move_over() {
        let s = pair();
        let tunnels = [
            adb_tunnel(1, 1),
            adb_tunnel(2, 8),
            local_tunnel(3, 1, 9222, 9222),
            local_tunnel(4, 8, 9322, 9222),
        ];
        let t = Tables {
            sessions: &s,
            groups: &[],
            tunnels: &tunnels,
            projects: &[],
        };
        let p = do_plan(&t).unwrap();
        assert_eq!(p.tunnels_deduped, vec![TunnelId(2)]);
        assert_eq!(p.tunnels_moved, vec![TunnelId(4)]);
    }

    /// 去重判据是「类型 + 监听端口 + 目标」三者完全相同(设计 §4):同端口同类型但
    /// **目标不同**的不能删(删了就丢一条用户配的转发),要改挂过去,撞端口由 F414
    /// 摘要的 PortClash 行提示;目标相同才去重。
    ///
    /// 自证会变红:把 twin 判据里的 `kt.kind == at.kind` 换成只比 kind 的种类。
    #[test]
    fn same_port_same_kind_is_deduped_only_when_the_target_is_also_the_same() {
        let s = pair();
        // 保留方 1:本机 9222 -> 127.0.0.1:9222
        // 被并入方 8:本机 9222 -> 目标端口 9223(不同目标)与 9222(同目标)各一条,
        // 后者监听端口错开以免两条互相抢。
        let tunnels = [
            local_tunnel(1, 1, 9222, 9222),
            local_tunnel(2, 8, 9222, 9223),
        ];
        let t = Tables {
            sessions: &s,
            groups: &[],
            tunnels: &tunnels,
            projects: &[],
        };
        let p = do_plan(&t).unwrap();
        assert!(p.tunnels_deduped.is_empty(), "目标不同却被当成重复删掉了");
        assert_eq!(p.tunnels_moved, vec![TunnelId(2)]);

        let tunnels = [
            local_tunnel(1, 1, 9222, 9222),
            local_tunnel(2, 8, 9222, 9222),
        ];
        let t = Tables {
            sessions: &s,
            groups: &[],
            tunnels: &tunnels,
            projects: &[],
        };
        let p = do_plan(&t).unwrap();
        assert_eq!(p.tunnels_deduped, vec![TunnelId(2)]);
        assert!(p.tunnels_moved.is_empty());
    }

    /// 被去重掉的那份如果开着「自动启动」,保留下来的那份要接过来 ——
    /// 否则合并之后某条隧道不再自动起,而且没人告诉用户。
    #[test]
    fn a_dropped_duplicate_hands_its_autostart_to_the_survivor() {
        let s = pair();
        let mut dup = adb_tunnel(2, 8);
        dup.autostart = true;
        let tunnels = [adb_tunnel(1, 1), dup];
        let t = Tables {
            sessions: &s,
            groups: &[],
            tunnels: &tunnels,
            projects: &[],
        };
        assert_eq!(do_plan(&t).unwrap().tunnels_autostart_on, vec![TunnelId(1)]);
    }

    /// 书签并集,路径相同去重;保留方的顺序在前。
    #[test]
    fn bookmarks_are_unioned_by_path() {
        let mut s = pair();
        s[0].sftp.bookmarks = vec![mark("/a"), mark("/b")];
        s[1].sftp.bookmarks = vec![mark("/b"), mark("/c")];
        s[1].sftp.local_bookmarks = vec![mark("D:\\w")];
        let p = do_plan(&tables(&s)).unwrap();
        let paths: Vec<_> = p
            .merged
            .sftp
            .bookmarks
            .iter()
            .map(|b| b.path.as_str())
            .collect();
        assert_eq!(paths, vec!["/a", "/b", "/c"]);
        assert_eq!(p.merged.sftp.local_bookmarks, vec![mark("D:\\w")]);
        assert_eq!(p.bookmarks_added, 2);
    }

    /// 两边不一样、又只能留一份的字段,取保留方,并逐项报进 `dropped`。
    /// 一样的不报。
    #[test]
    fn conflicting_fields_keep_the_keepers_and_are_reported() {
        let mut s = pair();
        s[1].identity.note = "在家用".into();
        s[1].automation.work_dir = Some("/data/x".into());
        s[1].terminal.scrollback = Some(1);
        let p = do_plan(&tables(&s)).unwrap();
        assert_eq!(p.merged.identity.note, "");
        assert_eq!(
            p.dropped,
            vec![
                DroppedField::Name,
                DroppedField::Note,
                DroppedField::Terminal,
                DroppedField::Automation
            ]
        );
        assert_eq!(
            p.absorbed.identity.note, "在家用",
            "确认页要拿它显示被丢弃的值"
        );
    }

    #[test]
    fn the_newer_last_connected_time_wins() {
        let mut s = pair();
        s[0].last_connected_at = Some("2026-12-01T08:00:00+08:00".into());
        // 换成 UTC 是 03:00,晚于上面的 00:00Z —— 字典序比较会判反。
        s[1].last_connected_at = Some("2026-12-01T03:00:00Z".into());
        let p = do_plan(&tables(&s)).unwrap();
        assert_eq!(
            p.merged.last_connected_at.as_deref(),
            Some("2026-12-01T03:00:00Z")
        );
    }

    /// 代理口令跟着**带认证代理的那条线路**走:保留方没有认证代理时,
    /// 取被并入方的。
    #[test]
    fn the_proxy_password_follows_the_authenticated_proxy() {
        let mut s = pair();
        s[1].network.proxy = Some(ProxyChoice::Socks5(ProxyEndpoint {
            host: "p".into(),
            port: 1080,
            user: Some("u".into()),
        }));
        let secret_of = |id: SessionId| {
            Some(SecretEntry {
                proxy_password: Some(format!("proxy-pw-of-{}", id.0)),
                ..Default::default()
            })
        };
        let p = plan(
            SessionId(1),
            SessionId(8),
            &tables(&s),
            &secret_of,
            &same_fp,
            "now",
        )
        .unwrap();
        assert_eq!(
            p.merged_secret.unwrap().proxy_password.as_deref(),
            Some("proxy-pw-of-8")
        );
    }

    /// 带认证代理的一方没存代理口令时,**不许拿另一方残留的代理口令顶上** ——
    /// 那份口令属于另一个(或早已不存在的)代理,顶上去等于把它发给了陌生端点。
    /// 宁可留空,拨号时再问。
    #[test]
    fn a_stale_proxy_password_never_fills_in_for_a_foreign_proxy() {
        let mut s = pair();
        s[1].network.proxy = Some(ProxyChoice::Socks5(ProxyEndpoint {
            host: "p".into(),
            port: 1080,
            user: Some("u".into()),
        }));
        let secret_of = |id: SessionId| {
            (id.0 == 1).then(|| SecretEntry {
                proxy_password: Some("stale-of-1".into()),
                ..Default::default()
            })
        };
        let p = plan(
            SessionId(1),
            SessionId(8),
            &tables(&s),
            &secret_of,
            &same_fp,
            "now",
        )
        .unwrap();
        assert_eq!(p.merged_secret.and_then(|x| x.proxy_password), None);
    }

    #[test]
    fn two_authenticated_proxies_after_merging_are_refused() {
        let mut s = pair();
        let ep = |h: &str| {
            Some(ProxyChoice::Socks5(ProxyEndpoint {
                host: h.into(),
                port: 1080,
                user: Some("u".into()),
            }))
        };
        s[0].network.proxy = ep("p1");
        s[1].network.proxy = ep("p2");
        assert_eq!(
            do_plan(&tables(&s)).unwrap_err(),
            MergeRefusal::TooManyAuthProxies
        );
    }

    /// 全空的密文不该落一条空记录。
    #[test]
    fn no_secret_on_either_side_yields_no_secret() {
        assert!(do_plan(&tables(&pair())).unwrap().merged_secret.is_none());
    }

    fn project(id: u64, nodes: &[u64], preferred: Option<u64>) -> ProjectRecord {
        ProjectRecord {
            id: ProjectId(id),
            name: format!("p{id}"),
            note: String::new(),
            nodes: nodes.iter().map(|n| SessionId(*n)).collect(),
            preferred: preferred.map(SessionId),
            dir: "/srv".into(),
            tmux_name: None,
            created_at: "t".into(),
            last_accessed_at: None,
            archived_at: None,
            memos: Vec::new(),
            icon: None,
        }
    }

    /// 把一组表合并后的样子算出来(plan + apply)。
    fn merged_tables(
        mut sessions: Vec<SessionRecord>,
        mut groups: Vec<GroupRecord>,
        mut tunnels: Vec<TunnelRecord>,
        mut projects: Vec<ProjectRecord>,
    ) -> (
        Vec<SessionRecord>,
        Vec<GroupRecord>,
        Vec<TunnelRecord>,
        Vec<ProjectRecord>,
    ) {
        let p = {
            let t = Tables {
                sessions: &sessions,
                groups: &groups,
                tunnels: &tunnels,
                projects: &projects,
            };
            do_plan(&t).unwrap()
        };
        apply(&p, &mut sessions, &mut groups, &mut tunnels, &mut projects);
        (sessions, groups, tunnels, projects)
    }

    /// 实例里的形状:项目节点写的是 `[8, 1]`,首选 8。合并进 1 之后节点只剩
    /// 一个 1,首选跟着改。
    #[test]
    fn project_nodes_are_rewritten_and_deduplicated() {
        let (_, _, _, projects) = merged_tables(
            pair(),
            Vec::new(),
            Vec::new(),
            vec![
                project(1, &[8, 1], Some(8)),
                project(2, &[8], None),
                project(3, &[1], Some(1)),
            ],
        );
        assert_eq!(projects[0].nodes, vec![SessionId(1)]);
        assert_eq!(projects[0].preferred, Some(SessionId(1)));
        assert_eq!(projects[1].nodes, vec![SessionId(1)]);
        assert_eq!(projects[2].nodes, vec![SessionId(1)]);
    }

    #[test]
    fn tunnels_follow_the_plan() {
        let mut dup = adb_tunnel(2, 8);
        dup.autostart = true;
        let (_, _, tunnels, _) = merged_tables(
            pair(),
            Vec::new(),
            vec![adb_tunnel(1, 1), dup, local_tunnel(4, 8, 9322, 9222)],
            Vec::new(),
        );
        assert_eq!(
            tunnels.iter().map(|t| t.id.0).collect::<Vec<_>>(),
            vec![1, 4]
        );
        assert!(tunnels.iter().all(|t| t.session_id == SessionId(1)));
        assert!(tunnels[0].autostart, "被吃掉的那份开着自动启动");
    }

    /// 别的会话把被并入方当跳板 → 改指保留方;分组上挂的跳板同理;
    /// 别的会话**第 2 条线路**上挂的也要改。
    #[test]
    fn jump_references_everywhere_are_rewritten() {
        let mut s = pair();
        let mut third = rec(3, "C", "c.example", 22);
        third.network.jump = Some(vec![JumpRef(SessionId(8))]);
        third.routes.push(Route {
            label: None,
            host: "c2.example".into(),
            port: 22,
            network: NetworkPrefs {
                proxy: None,
                jump: Some(vec![JumpRef(SessionId(8)), JumpRef(SessionId(1))]),
            },
        });
        s.push(third);
        let groups = vec![GroupRecord {
            id: crate::model::GroupId(9),
            name: "g".into(),
            tags: Vec::new(),
            terminal: Default::default(),
            appearance: Default::default(),
            network: NetworkPrefs {
                proxy: None,
                jump: Some(vec![JumpRef(SessionId(8))]),
            },
            automation: Default::default(),
        }];
        let (sessions, groups, _, _) = merged_tables(s, groups, Vec::new(), Vec::new());
        assert!(
            sessions.iter().all(|x| x.id != SessionId(8)),
            "被并入方已删除"
        );
        let third = sessions.iter().find(|x| x.id == SessionId(3)).unwrap();
        assert_eq!(third.network.jump, Some(vec![JumpRef(SessionId(1))]));
        assert_eq!(
            third.routes[0].network.jump,
            Some(vec![JumpRef(SessionId(1))]),
            "改写后相邻重复的跳板折成一个"
        );
        assert_eq!(groups[0].network.jump, Some(vec![JumpRef(SessionId(1))]));
    }

    /// 一方经另一方跳转:合并后等于自己跳自己,必须拒绝而不是写出一个环。
    #[test]
    fn merging_a_session_with_its_own_jump_host_is_refused() {
        let mut s = pair();
        s[1].network.jump = Some(vec![JumpRef(SessionId(1))]);
        assert_eq!(do_plan(&tables(&s)).unwrap_err(), MergeRefusal::JumpCycle);
        // 反方向(保留方经被并入方)同样拒绝。
        let mut s = pair();
        s[0].network.jump = Some(vec![JumpRef(SessionId(8))]);
        assert_eq!(do_plan(&tables(&s)).unwrap_err(), MergeRefusal::JumpCycle);
    }

    /// 第三方把被并入方当跳板、而保留方又经那个第三方 —— 改写后成环。
    #[test]
    fn a_cycle_that_only_appears_after_rewriting_is_refused() {
        let mut s = pair();
        s[0].network.jump = Some(vec![JumpRef(SessionId(3))]);
        let mut third = rec(3, "C", "c.example", 22);
        third.network.jump = Some(vec![JumpRef(SessionId(8))]);
        s.push(third);
        assert_eq!(do_plan(&tables(&s)).unwrap_err(), MergeRefusal::JumpCycle);
    }

    /// **遍历式守护之一**:把被并入方的 id 塞进每一个能存会话 id 的位置,
    /// 合并后整份序列化里不许再出现它。
    ///
    /// 用一个不可能与端口/时间撞上的大数当 id。
    #[test]
    fn nothing_in_the_serialized_library_still_mentions_the_absorbed_id() {
        const GONE: u64 = 4_000_000_001;
        let mut keep = connected(rec(1, "A", "10.0.0.5", 22));
        let mut gone = connected(rec(GONE, "AR", "127.0.0.1", 47317));
        gone.sftp.bookmarks = vec![mark("/x")];
        keep.sftp.bookmarks = vec![mark("/y")];
        let mut third = rec(3, "C", "c.example", 22);
        third.network.jump = Some(vec![JumpRef(SessionId(GONE))]);
        third.routes.push(Route {
            label: None,
            host: "c2".into(),
            port: 22,
            network: NetworkPrefs {
                proxy: None,
                jump: Some(vec![JumpRef(SessionId(GONE))]),
            },
        });
        let sessions = vec![keep, gone, third];
        let groups = vec![GroupRecord {
            id: crate::model::GroupId(9),
            name: "g".into(),
            tags: Vec::new(),
            terminal: Default::default(),
            appearance: Default::default(),
            network: NetworkPrefs {
                proxy: None,
                jump: Some(vec![JumpRef(SessionId(GONE))]),
            },
            automation: Default::default(),
        }];
        let tunnels = vec![
            adb_tunnel(1, 1),
            adb_tunnel(2, GONE),
            local_tunnel(3, GONE, 9322, 9222),
        ];
        let projects = vec![project(1, &[GONE, 1], Some(GONE))];

        let (mut s, mut g, mut tn, mut pr) = (sessions, groups, tunnels, projects);
        let p = {
            let t = Tables {
                sessions: &s,
                groups: &g,
                tunnels: &tn,
                projects: &pr,
            };
            plan(
                SessionId(1),
                SessionId(GONE),
                &t,
                &no_secret,
                &same_fp,
                "now",
            )
            .unwrap()
        };
        apply(&p, &mut s, &mut g, &mut tn, &mut pr);
        let file = crate::model::SessionsFile {
            schema_version: crate::model::CURRENT_SCHEMA,
            group: g,
            session: s,
            tunnel: tn,
            credential: Vec::new(),
            project: pr,
        };
        let text = toml::to_string_pretty(&file).unwrap();
        assert!(
            !text.contains(&GONE.to_string()),
            "合并后库里还有指向被并入方的引用:\n{text}"
        );
    }

    /// 库里**原本就有**一个与本次合并无关的环(5 ↔ 6):不归咎于这次合并,照样放行。
    /// 只拒「合并前没有、合并后才有」的环。
    #[test]
    fn a_cycle_that_already_existed_does_not_block_an_unrelated_merge() {
        let mut s = pair();
        let mut five = rec(5, "E", "e.example", 22);
        five.network.jump = Some(vec![JumpRef(SessionId(6))]);
        let mut six = rec(6, "F", "f.example", 22);
        six.network.jump = Some(vec![JumpRef(SessionId(5))]);
        s.push(five);
        s.push(six);
        assert!(do_plan(&tables(&s)).is_ok());
        // 但旧环不能当掩护:同一个库里这次合并**新造**的环照样拒。
        s[1].network.jump = Some(vec![JumpRef(SessionId(1))]);
        assert_eq!(do_plan(&tables(&s)).unwrap_err(), MergeRefusal::JumpCycle);
    }

    /// 把被并入方当跳板(第 1 条线路或任意 `routes[]`)的会话与分组都列出来,
    /// 确认页要提示「这些会话的拨号路径会变」。只经保留方的、没挂跳板的不列。
    #[test]
    fn sessions_and_groups_whose_jumps_get_rewritten_are_listed() {
        let mut s = pair();
        let mut first = rec(3, "C", "c.example", 22);
        first.network.jump = Some(vec![JumpRef(SessionId(8))]);
        let mut second = rec(4, "D", "d.example", 22);
        second.routes.push(Route {
            label: None,
            host: "d2.example".into(),
            port: 22,
            network: NetworkPrefs {
                proxy: None,
                jump: Some(vec![JumpRef(SessionId(8))]),
            },
        });
        let mut via_keep = rec(5, "E", "e.example", 22);
        via_keep.network.jump = Some(vec![JumpRef(SessionId(1))]);
        s.extend([first, second, via_keep, rec(6, "F", "f.example", 22)]);
        let group = |id: u64, jump: Option<u64>| GroupRecord {
            id: crate::model::GroupId(id),
            name: format!("g{id}"),
            tags: Vec::new(),
            terminal: Default::default(),
            appearance: Default::default(),
            network: NetworkPrefs {
                proxy: None,
                jump: jump.map(|j| vec![JumpRef(SessionId(j))]),
            },
            automation: Default::default(),
        };
        let groups = [group(9, Some(8)), group(10, Some(1)), group(11, None)];
        let t = Tables {
            sessions: &s,
            groups: &groups,
            tunnels: &[],
            projects: &[],
        };
        let p = do_plan(&t).unwrap();
        assert_eq!(p.jumps_rewritten_sessions, vec![SessionId(3), SessionId(4)]);
        assert_eq!(p.jumps_rewritten_groups, vec![crate::model::GroupId(9)]);
    }

    /// `MergePlan` 的 Debug 不许带出记录内容:自动化命令/环境变量里可能有 token,
    /// 一条 `{:?}` 日志就把它写进明文日志文件。
    #[test]
    fn merge_plan_debug_does_not_print_record_contents() {
        let mut s = pair();
        s[0].automation.work_dir = Some("/srv/TOKEN-OF-KEEP".into());
        s[1].automation.env = Some(vec![crate::automation::EnvVar {
            key: "API_TOKEN".into(),
            value: "TOKEN-OF-ABSORBED".into(),
        }]);
        s[1].identity.note = "NOTE-OF-ABSORBED".into();
        s[0].auth = Auth::inline("u", AuthKind::Password);
        s[1].auth = Auth::inline("u", AuthKind::Password);
        let secret_of = |_: SessionId| {
            Some(SecretEntry {
                password: Some("PW-PLAINTEXT".into()),
                ..Default::default()
            })
        };
        let p = plan(
            SessionId(1),
            SessionId(8),
            &tables(&s),
            &secret_of,
            &same_fp,
            "now",
        )
        .unwrap();
        let text = format!("{p:?}");
        for leak in [
            "TOKEN-OF-KEEP",
            "TOKEN-OF-ABSORBED",
            "NOTE-OF-ABSORBED",
            "PW-PLAINTEXT",
            "10.0.0.5",
        ] {
            assert!(!text.contains(leak), "Debug 泄漏了 {leak}:{text}");
        }
        assert!(text.contains("keep"), "{text}");
        assert!(text.contains("dropped"), "{text}");
    }

    /// **遍历式守护之二**:上一条的夹具是手写的,新加一个存会话 id 的字段时
    /// 没人提醒你来补。这条把「库里哪些字段存着会话 id」钉成清单 —— 清单一变
    /// 就红,提示去改 `apply` 和上一条的夹具。
    ///
    /// 只扫落进 `sessions.toml` 的那几个文件的**非测试**部分;注释行跳过。
    /// `layout.rs`/`history.rs` 里的引用是另外的文件,由 R5(F414)负责。
    #[test]
    fn the_list_of_fields_holding_a_session_id_has_not_grown_unnoticed() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let mut found = Vec::new();
        for f in [
            "model.rs",
            "network.rs",
            "route.rs",
            "group.rs",
            "tunnel.rs",
            "project.rs",
            "sftp.rs",
            "automation.rs",
            "credential.rs",
        ] {
            let text = std::fs::read_to_string(format!("{dir}/{f}")).unwrap();
            let prod = text.split("#[cfg(test)]").next().unwrap();
            for line in prod.lines() {
                let l = line.trim();
                if l.starts_with("//")
                    || !["SessionId", "JumpRef", "NetworkPrefs"]
                        .iter()
                        .any(|k| l.contains(k))
                {
                    continue;
                }
                let is_field = l.starts_with("pub ") && l.contains(": ") && l.ends_with(',');
                let is_tuple = l.starts_with("pub struct ") && l.contains('(');
                if is_field || is_tuple {
                    found.push(format!("{f}: {l}"));
                }
            }
        }
        assert_eq!(
            found,
            vec![
                "model.rs: pub struct SessionId(pub u64);",
                "model.rs: pub id: SessionId,",
                "model.rs: pub network: crate::network::NetworkPrefs,",
                "network.rs: pub jump: Option<Vec<JumpRef>>,",
                "network.rs: pub struct JumpRef(pub SessionId);",
                "route.rs: pub network: NetworkPrefs,",
                "group.rs: pub network: crate::network::NetworkPrefs,",
                "tunnel.rs: pub session_id: SessionId,",
                "project.rs: pub nodes: Vec<crate::model::SessionId>,",
                "project.rs: pub preferred: Option<crate::model::SessionId>,",
            ],
            "存会话 id 的字段清单变了 —— 去 merge::apply 补改写,\
             再把新位置加进 nothing_in_the_serialized_library_still_mentions_the_absorbed_id 的夹具。\
             注意 JumpRef(跳板链)与 NetworkPrefs(它的 jump 存 JumpRef)是**间接**存会话 id 的:\
             新字段类型里带这两个之一,同样要在 apply 里改写"
        );
    }
}
