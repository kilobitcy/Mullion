//! config-dir 解析 + `SessionStore`:app 侧对 `mullion_store::Vault` 的薄封装,
//! 额外提供「取会话 → 解密 secret → 映射成 SshConfig」的一步到位方法(供双击连接用)。
//! 时间戳由调用方(A2b 用 `time` crate)注入,保持本层可确定性测试。

use std::path::PathBuf;

use mullion_ssh::config::SshConfig;
use mullion_store::{
    CredentialId, MasterKeySource, SessionDraft, SessionId, SessionRecord, StoreError, Vault,
};

use super::session_map::{to_dial_plan, DialPlan, MapError};
use crate::ui::session_manager::SecretPresence;

/// mullion 的配置目录(Windows `%APPDATA%\mullion\`、Linux `~/.config/mullion/`)。
/// 无法确定时返回 None(极少见,如无 HOME)。
pub fn config_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "mullion").map(|d| d.config_dir().to_path_buf())
}

/// F71:`<dir>/secrets.enc` 要不要主密码。
///
/// app 启动时**先问这个**再决定打不打开会话库(设计 D10):`mullion-store`
/// 零 UI,永远不会主动索要密码。探测失败(文件头读不懂)时**报错而不是
/// 当成「不用密码」**——那会拿钥匙串密钥去解一个主密码文件,报出来的是
/// 「密文损坏」,把真正的原因盖掉。
pub fn probe_needs_password(dir: &std::path::Path) -> Result<bool, StoreError> {
    Ok(Vault::probe_scheme(dir)?.has_password())
}

/// 打开会话保险库的错误。
#[derive(Debug)]
pub enum StoreOpenError {
    Store(StoreError),
    Map(MapError),
    NotFound(SessionId),
}

impl std::fmt::Display for StoreOpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreOpenError::Store(e) => write!(f, "{e}"),
            StoreOpenError::Map(e) => write!(f, "{e}"),
            StoreOpenError::NotFound(id) => write!(f, "会话不存在:{id:?}"),
        }
    }
}
impl std::error::Error for StoreOpenError {}
impl From<StoreError> for StoreOpenError {
    fn from(e: StoreError) -> Self {
        StoreOpenError::Store(e)
    }
}
impl From<MapError> for StoreOpenError {
    fn from(e: MapError) -> Self {
        StoreOpenError::Map(e)
    }
}

/// app 侧会话存储:薄封装 Vault,增加 `dial_routes_for`。
pub struct SessionStore {
    vault: Vault,
}

impl SessionStore {
    pub fn open(dir: PathBuf, key: &dyn MasterKeySource) -> Result<Self, StoreError> {
        Ok(Self {
            vault: Vault::open(dir, key)?,
        })
    }

    /// F71:用主密码打开。密码错时 `Vault` 报的是 `WrongPassword`
    /// (不是 `Crypto`),调用方据此决定「让解锁框留着重试」还是「收掉弹窗报错」。
    pub fn unlock(dir: PathBuf, password: &str) -> Result<Self, StoreError> {
        Ok(Self {
            vault: Vault::open_with(dir, mullion_store::Unlock::Password(password))?,
        })
    }

    /// F71:当前这个库是不是主密码方案(设置弹窗显示「已设定 / 未设定」)。
    pub fn has_master_password(&self) -> bool {
        self.vault.has_master_password()
    }

    /// F71:设定或修改主密码。内部会立刻重写 `secrets.enc`。
    pub fn set_master_password(&mut self, password: &str) -> Result<(), StoreError> {
        self.vault.set_master_password(password)
    }

    /// F71:撤销主密码,回到钥匙串方案。
    pub fn clear_master_password(&mut self) -> Result<(), StoreError> {
        self.vault
            .clear_master_password(&mullion_store::KeyringSource::new())
    }

    pub fn list(&self) -> &[SessionRecord] {
        self.vault.list()
    }

    /// F270:借出底下的 `Vault`,给云端备份封载荷用。
    ///
    /// **只读借用**(`&self`)。云备份那条路上要 vault 做两件纯 CPU 的事
    /// (封整包、解 SK),都不写盘;开成 `&mut` 的话调用点会需要一个可变
    /// 借用,而它跟同一帧里读 `store.list()` 的地方冲突。
    pub fn vault(&self) -> &mullion_store::Vault {
        &self.vault
    }

    pub fn add(&mut self, draft: SessionDraft, now_rfc3339: &str) -> SessionId {
        self.vault.add(draft, now_rfc3339)
    }

    pub fn update(
        &mut self,
        id: SessionId,
        draft: SessionDraft,
        now_rfc3339: &str,
    ) -> Result<(), StoreError> {
        self.vault.update(id, draft, now_rfc3339)
    }

    pub fn delete(&mut self, id: SessionId) -> Result<(), StoreError> {
        self.vault.delete(id)
    }

    /// F229:右键「克隆」。深拷贝连密文一起,见 `Vault::clone_session`。
    pub fn clone_session(
        &mut self,
        id: SessionId,
        now_rfc3339: &str,
    ) -> Result<SessionId, StoreError> {
        self.vault.clone_session(id, now_rfc3339)
    }

    /// 走查 3:右键「移动到分组」。只改 `group_id`,见 `Vault::set_group`。
    pub fn set_group(
        &mut self,
        id: SessionId,
        group: Option<mullion_store::GroupId>,
    ) -> Result<(), StoreError> {
        self.vault.set_group(id, group)
    }

    /// F139:文件面板路径条上的 ☆ 收藏。见 `Vault::add_bookmark`(按路径去重)。
    pub fn add_bookmark(
        &mut self,
        id: SessionId,
        mark: mullion_store::Bookmark,
    ) -> Result<(), StoreError> {
        self.vault.add_bookmark(id, mark)
    }

    /// F139:取消收藏。见 `Vault::remove_bookmark`。
    pub fn remove_bookmark(&mut self, id: SessionId, path: &str) -> Result<(), StoreError> {
        self.vault.remove_bookmark(id, path)
    }

    // F187:本地栏的 ☆ 不再走会话库 —— 它是全局的,存 `settings.toml`
    // (见 `mullion_store::Settings::local_bookmarks`)。原先这里的
    // `add_local_bookmark` / `remove_local_bookmark` 一并删掉:留着的话,
    // 谁顺手调一次就往一份**再也没人读**的列表里写,而且不报错。

    /// F121:左栏拖拽排序。见 `Vault::move_session`。
    pub fn move_session(
        &mut self,
        id: SessionId,
        group: Option<mullion_store::GroupId>,
        before: Option<SessionId>,
    ) -> Result<(), StoreError> {
        self.vault.move_session(id, group, before)
    }

    /// F189:落盘。顺带把 `Vault` 重读时攒下的说明写进日志 —— 那件事必须
    /// 留痕:用户看到的现象是「我明明收藏过」,没有这行日志就没法把它和
    /// 「另一个实例覆盖了」对上。
    ///
    /// 排水口选在这里而不是各个 mutator 边上:mutator 有十几个,漏一个就
    /// 少一类痕迹,而 `save` 是它们**共同**的下一步。
    pub fn save(&mut self) -> Result<(), StoreError> {
        for note in self.vault.take_reload_notes() {
            log::warn!(target: "mullion", "会话库:{note}");
        }
        self.vault.save()
    }

    /// F244:**读**路径的重读入口。见 `Vault::refresh_from_disk`。
    ///
    /// F189 只在**写**之前重读,所以另一个实例新建的项目/会话在这个实例里
    /// 永远看不见 —— 除非它自己碰巧也写了一次。排水口与 `save` 同姿态:
    /// 重读攒下的说明也得进日志,否则「我这边的改动没了」没有任何痕迹。
    /// F46-a:`secrets.enc` 的明文载荷,给整机迁移包重新封装用。
    pub fn secrets_plaintext(&self) -> Result<String, StoreError> {
        self.vault.secrets_plaintext()
    }

    pub fn refresh_from_disk(&mut self) {
        self.vault.refresh_from_disk();
        for note in self.vault.take_reload_notes() {
            log::warn!(target: "mullion", "会话库:{note}");
        }
    }

    /// F414:合并预览。只读,不改库。
    pub fn preview_merge(
        &self,
        keep: SessionId,
        absorb: SessionId,
        fingerprint_of: &dyn Fn(&str, u16) -> Option<String>,
        now_rfc3339: &str,
    ) -> Result<mullion_store::MergePlan, mullion_store::MergeRefusal> {
        self.vault
            .preview_merge(keep, absorb, fingerprint_of, now_rfc3339)
    }

    /// F414:把 `absorb` 并进 `keep`。只改内存,落盘另调 [`Self::save`]。
    pub fn merge_sessions(
        &mut self,
        keep: SessionId,
        absorb: SessionId,
        fingerprint_of: &dyn Fn(&str, u16) -> Option<String>,
        now_rfc3339: &str,
    ) -> Result<mullion_store::MergePlan, mullion_store::MergeRefusal> {
        self.vault
            .merge_sessions(keep, absorb, fingerprint_of, now_rfc3339)
    }

    /// F414:丢弃内存里未落盘的改动并按盘上重读(合并中止/回滚后用)。
    /// 返回 `false` = 盘上读不出来,内存原样保留。
    pub fn discard_unsaved(&mut self) -> bool {
        let ok = self.vault.discard_unsaved();
        for note in self.vault.take_reload_notes() {
            log::warn!(target: "mullion", "会话库:{note}");
        }
        ok
    }

    /// F189:把会话编辑器里那张书签表整份写回去。见 `Vault::set_bookmarks`
    /// —— 只有用户**真的动过**那张表时才该调。
    pub fn set_bookmarks(
        &mut self,
        id: SessionId,
        marks: Vec<mullion_store::Bookmark>,
    ) -> Result<(), StoreError> {
        self.vault.set_bookmarks(id, marks)
    }

    /// F413-a:整份替换线路。校验(认证代理至多一个)在 vault 里,先校验后写。
    pub fn set_routes(
        &mut self,
        id: SessionId,
        routes: Vec<mullion_store::route::Route>,
        now: &str,
    ) -> Result<(), StoreError> {
        self.vault.set_routes(id, routes, now)
    }

    pub fn groups(&self) -> &[mullion_store::GroupRecord] {
        self.vault.groups()
    }

    pub fn add_group(&mut self, name: String) -> mullion_store::GroupId {
        self.vault.add_group(name)
    }

    /// F221 项目表。与凭据/隧道同姿态:写完由调用方 `save()` 落盘。
    pub fn projects(&self) -> &[mullion_store::ProjectRecord] {
        self.vault.projects()
    }

    pub fn add_project(
        &mut self,
        name: String,
        dir: String,
        now_rfc3339: &str,
    ) -> mullion_store::ProjectId {
        self.vault.add_project(name, dir, now_rfc3339)
    }

    pub fn update_project(
        &mut self,
        id: mullion_store::ProjectId,
        draft: mullion_store::ProjectRecord,
    ) -> Result<(), mullion_store::ProjectIssue> {
        self.vault.update_project(id, draft)
    }

    pub fn delete_project(&mut self, id: mullion_store::ProjectId) -> Result<(), StoreError> {
        self.vault.delete_project(id)
    }

    /// F224:记一笔访问时间。调用时机是**跃迁**,见 `App::drive_project_visits`。
    pub fn touch_project_accessed(&mut self, id: mullion_store::ProjectId, now_rfc3339: &str) {
        self.vault.touch_project_accessed(id, now_rfc3339);
    }

    /// F257:归档 / 取消归档。调用点见 `ProjectIntent::SetArchived` 的消费处。
    pub fn set_project_archived(
        &mut self,
        id: mullion_store::ProjectId,
        archived: bool,
        now_rfc3339: &str,
    ) {
        self.vault.set_project_archived(id, archived, now_rfc3339);
    }

    /// F367:备忘浮层的三个字段级写入。调用点见 `app::apply_memo_out`。
    pub fn add_project_memo(&mut self, id: mullion_store::ProjectId, text: String, now: &str) {
        self.vault.add_project_memo(id, text, now);
    }

    pub fn remove_project_memo(
        &mut self,
        id: mullion_store::ProjectId,
        memo: &mullion_store::Memo,
    ) {
        self.vault.remove_project_memo(id, memo);
    }

    /// F384:见 `Vault::edit_project_memo`。`false` = 原条已不在。
    pub fn edit_project_memo(
        &mut self,
        id: mullion_store::ProjectId,
        old: &mullion_store::Memo,
        text: String,
    ) -> bool {
        self.vault.edit_project_memo(id, old, text)
    }

    pub fn set_project_note(&mut self, id: mullion_store::ProjectId, note: String) {
        self.vault.set_project_note(id, note);
    }

    /// F258:记一笔「这条会话连上了」。调用点见 `app::accept_connect_ok`。
    pub fn touch_session_connected(&mut self, id: mullion_store::SessionId, now_rfc3339: &str) {
        self.vault.touch_session_connected(id, now_rfc3339);
    }

    /// 共享凭据表(F74)。UI 拿它显示「有效用户名」与凭据档列表。
    pub fn credentials(&self) -> &[mullion_store::CredentialRecord] {
        self.vault.credentials()
    }

    /// F74 凭据 CRUD。与会话侧一样,写完由调用方 `save()` 落盘。
    pub fn add_credential(&mut self, draft: mullion_store::CredentialDraft) -> CredentialId {
        self.vault.add_credential(draft)
    }

    /// F325:重读后查重再新增,见 `Vault::add_credential_dedup`。写完由调用方
    /// `save()` 落盘(复用时没写任何东西)。
    pub fn add_credential_dedup(
        &mut self,
        draft: mullion_store::CredentialDraft,
    ) -> (CredentialId, bool) {
        self.vault.add_credential_dedup(draft)
    }

    pub fn update_credential(
        &mut self,
        id: CredentialId,
        draft: mullion_store::CredentialDraft,
    ) -> Result<(), StoreError> {
        self.vault.update_credential(id, draft)
    }

    /// 删凭据。**被会话引用时拒绝**并回报引用者(设计 D7)——
    /// 静默删掉会让那些会话下次连接时整条报错。
    pub fn delete_credential(&mut self, id: CredentialId) -> Result<(), StoreError> {
        self.vault.delete_credential(id)
    }

    /// 哪些会话正引用这份凭据。删除确认框要照实列出来。
    pub fn sessions_using_credential(&self, id: CredentialId) -> Vec<SessionId> {
        self.vault.sessions_using(id)
    }

    pub fn tunnels(&self) -> &[mullion_store::TunnelRecord] {
        self.vault.tunnels()
    }

    /// F110 隧道 CRUD。与会话侧一样,写完由调用方 `save()` 落盘 ——
    /// 不在这里自动存,否则一次编辑会话的多步修改要写好几遍磁盘。
    pub fn add_tunnel(&mut self, draft: mullion_store::TunnelDraft) -> mullion_store::TunnelId {
        self.vault.add_tunnel(draft)
    }

    pub fn update_tunnel(
        &mut self,
        id: mullion_store::TunnelId,
        draft: mullion_store::TunnelDraft,
    ) -> Result<(), StoreError> {
        self.vault.update_tunnel(id, draft)
    }

    /// F268:右键「克隆」。整条带过去,见 `Vault::clone_tunnel`。
    pub fn clone_tunnel(
        &mut self,
        id: mullion_store::TunnelId,
    ) -> Result<mullion_store::TunnelId, StoreError> {
        self.vault.clone_tunnel(id)
    }

    pub fn delete_tunnel(&mut self, id: mullion_store::TunnelId) -> Result<(), StoreError> {
        self.vault.delete_tunnel(id)
    }

    pub fn rename_group(&mut self, id: mullion_store::GroupId, name: String) -> bool {
        match self.vault.group_mut(id) {
            Some(g) => {
                g.name = name;
                true
            }
            None => false,
        }
    }

    /// 设置分组代理(F4)。分组只持有可继承字段,代理正是其中之一。
    pub fn set_group_proxy(
        &mut self,
        id: mullion_store::GroupId,
        proxy: Option<mullion_store::ProxyChoice>,
    ) {
        if let Some(g) = self.vault.group_mut(id) {
            g.network.proxy = proxy;
        }
    }

    pub fn delete_group(&mut self, id: mullion_store::GroupId) -> Result<(), StoreError> {
        self.vault.delete_group(id)
    }

    /// 解析后的配置(含继承来的代理/跳板)。
    pub fn resolved(&self, id: SessionId) -> Result<mullion_store::ResolvedConfig, StoreError> {
        self.vault.resolve_for(id)
    }

    /// 读一条会话的已存凭据。**返回明文**,只给保存路径的三态合成用
    /// (`app::apply_save`)——不要把它塞进 `UiFrame`,UI 层只该知道
    /// 「有没有设置」,那是 `secret_presence` 的职责。
    pub fn secret(&self, id: SessionId) -> Option<&mullion_store::model::SecretEntry> {
        self.vault.secret(id)
    }

    /// 只报告三个凭据槽位「有没有值」,不泄漏任何明文。UI 靠它决定密码框
    /// 显示「6 位黑点」还是「未设置」。
    pub fn secret_presence(&self, id: SessionId) -> SecretPresence {
        match self.vault.secret(id) {
            None => SecretPresence::default(),
            Some(s) => SecretPresence {
                password: s.password.is_some(),
                passphrase: s.passphrase.is_some(),
                proxy_password: s.proxy_password.is_some(),
                private_key: s.private_key.is_some(),
            },
        }
    }

    /// 读一份凭据的已存密文。**返回明文**,理由同上面的 `secret`:只给保存
    /// 路径的三态合成用(`app::apply_credential_save`)。
    pub fn credential_secret(
        &self,
        id: CredentialId,
    ) -> Option<&mullion_store::model::SecretEntry> {
        self.vault.credential_secret(id)
    }

    /// 凭据自己的密文存在情况(F74)。与 `secret_presence` 各自独立:
    /// 凭据没有代理口令那一格(设计 D4),那一位恒 false。
    pub fn credential_secret_presence(&self, id: CredentialId) -> SecretPresence {
        match self.vault.credential_secret(id) {
            None => SecretPresence::default(),
            Some(s) => SecretPresence {
                password: s.password.is_some(),
                passphrase: s.passphrase.is_some(),
                proxy_password: false,
                private_key: s.private_key.is_some(),
            },
        }
    }

    /// F411:设备每条线路的拨号候选,按用户顺序(选路在拨号任务里做,见
    /// `mullion_ssh::route_pick`)。身份/认证在设备级解析一次(D2),任何一条线路的
    /// 跳板解析失败只坏那一条(跳板悬空/成环硬失败,绝不静默直连,设计 §6)。
    /// 同时带回 `wants_sftp`(D24/F50:SFTP 节点连上后开 sftp subsystem 而不是 PTY)。
    ///
    /// 整台设备不可拨(会话不在、凭据悬空、缺密文)才整体 `Err`。
    pub fn dial_routes_for(
        &self,
        id: SessionId,
    ) -> Result<(Vec<mullion_ssh::route_pick::RouteCand<SshConfig>>, bool), StoreOpenError> {
        let rec = self.vault.get(id).ok_or(StoreOpenError::NotFound(id))?;
        let secret = self.vault.secret(id);
        // F74:先解析身份(引用的凭据可能悬空 → 在这里 `?` 出去),再物化。
        let auth = self.vault.resolve_auth(rec)?;
        let DialPlan {
            cfg: base,
            wants_sftp,
        } = to_dial_plan(rec, &auth)?;
        let routes = self
            .vault
            .route_paths(id)?
            .into_iter()
            .map(|p| {
                // label/key 的唯一来源:与列表副标题(`route_views_for`)共用。
                let (label, key) = self.route_head(&p);
                let plan = p
                    .jumps
                    .map_err(StoreOpenError::from)
                    .and_then(|jumps| {
                        let hops = self.resolve_jumps(&jumps)?;
                        let mut cfg = base.clone();
                        cfg.host = p.host.clone();
                        cfg.port = p.port;
                        cfg.hops = super::dial_plan::build_hops_with_proxy_secret(
                            p.proxy.as_ref(),
                            &hops,
                            // 代理口令始终取**目标会话**的侧车,不跟着凭据走(设计 D4/D9)。
                            secret,
                        );
                        Ok(cfg)
                    })
                    .map_err(|e| e.to_string());
                mullion_ssh::route_pick::RouteCand { label, key, plan }
            })
            .collect();
        Ok((routes, wants_sftp))
    }

    /// 一条线路的 `(label, 首跳键)`,**只看地址,不碰认证/密文**。拨号候选
    /// (`dial_routes_for`)与列表副标题(`route_views_for`)共用这一个来源。
    ///
    /// 键为空 = 这条线路参数坏(跳板悬空/成环,或某个跳板引用的凭据悬空 ——
    /// 后者与 `resolve_jumps` 里 `resolve_auth` 的失败条件一致,不物化密文只查存在性)。
    /// 首跳键仍由 `first_hop_key` 算,这里只拼出一份仅含地址的 hop 列表。
    fn route_head(&self, p: &mullion_store::RoutePath) -> (String, String) {
        use mullion_ssh::config::AuthMethod;
        use mullion_ssh::hop::Hop;
        let key = match &p.jumps {
            Err(_) => String::new(),
            Ok(jumps)
                if jumps.iter().any(|j| match &j.auth {
                    mullion_store::Auth::Ref(c) => self.vault.credential(*c).is_none(),
                    mullion_store::Auth::Inline(_) => false,
                }) =>
            {
                String::new()
            }
            Ok(jumps) => {
                let mut hops = Vec::new();
                match p.proxy.as_ref() {
                    Some(mullion_store::ProxyChoice::Socks5(ep)) => hops.push(Hop::Socks5 {
                        host: ep.host.clone(),
                        port: ep.port,
                        auth: None,
                    }),
                    Some(mullion_store::ProxyChoice::HttpConnect(ep)) => {
                        hops.push(Hop::HttpConnect {
                            host: ep.host.clone(),
                            port: ep.port,
                            auth: None,
                        })
                    }
                    Some(mullion_store::ProxyChoice::Direct) | None => {}
                }
                for j in jumps {
                    hops.push(Hop::SshJump {
                        host: j.connection.host.clone(),
                        port: j.connection.port,
                        user: String::new(),
                        auth: AuthMethod::Agent,
                    });
                }
                mullion_ssh::route_pick::first_hop_key(&hops, &p.host, p.port)
            }
        };
        (p.label.clone(), key)
    }

    /// F413:列表副标题用的线路视图 `(label, 首跳键, host)`。
    ///
    /// 只调 `route_paths` + `route_head`,**不解析身份、不读密文**(不物化口令/私钥),
    /// 所以缺密码的设备照样有视图。label/key 与 `dial_routes_for` 同一个来源。
    /// 会话不存在返回 `None`。只在会话库变动时调用,不要每帧调。
    pub fn route_views_for(&self, id: SessionId) -> Option<Vec<(String, String, String)>> {
        let paths = self.vault.route_paths(id).ok()?;
        Some(
            paths
                .iter()
                .map(|p| {
                    let (label, key) = self.route_head(p);
                    (label, key, p.host.clone())
                })
                .collect(),
        )
    }

    /// 每一跳都解析成「跳板记录 + 它自己的身份」。任何一跳引用的凭据悬空,
    /// 整条链就地失败 —— 与跳板悬空同一处置(设计 D6)。
    fn resolve_jumps<'a>(
        &self,
        jumps: &'a [SessionRecord],
    ) -> Result<Vec<super::dial_plan::Jump<'a>>, StoreError> {
        jumps
            .iter()
            .map(|rec| {
                Ok(super::dial_plan::Jump {
                    rec,
                    auth: self.vault.resolve_auth(rec)?,
                })
            })
            .collect()
    }

    /// 按**草稿**(含未保存改动)组 SshConfig。「测试连接」(F92)用。
    ///
    /// 与 `dial_routes_for` 走同一套解析内核(`resolve_layer` /
    /// `expand_jump_chain_of`),只是入口从「库里的 id」换成「手上的草稿」。
    /// 不是第二条解析路径 —— 否则「测试通过、保存后连不上」这种最伤
    /// 信任的 bug 迟早出现。
    ///
    /// 跳板悬空/成环同样**硬失败**:拨测的价值就在于提前把这些问题炸出来。
    pub fn ssh_config_for_draft(&self, draft: &SessionDraft) -> Result<SshConfig, StoreOpenError> {
        let rec = draft_to_record(draft);
        let secret = draft.secret.as_ref();
        // 草稿没有 id,查不到「自己的」密文,所以走参数化内核:手上的这份
        // `auth` + 手上的这份 secret(F74 设计 D5)。
        let auth = self.vault.resolve_auth_of(&draft.auth, secret)?;
        // 同上:`wants_sftp` 先丢弃,Task 10 才真正接线。
        let DialPlan { mut cfg, .. } = to_dial_plan(&rec, &auth)?;

        let resolved = self.vault.resolve_layer(draft, draft.identity.group_id);
        let jumps = self.vault.expand_jump_chain_of(&resolved.jump)?;
        let hops = self.resolve_jumps(&jumps)?;
        cfg.hops =
            super::dial_plan::build_hops_with_proxy_secret(resolved.proxy.as_ref(), &hops, secret);
        Ok(cfg)
    }
}

/// 草稿 → 临时 `SessionRecord`,只为喂给 `to_dial_plan`。
/// 它只读 `connection` / `auth`,`id` 与 `modified_at` 是占位,
/// 不入库、不外泄 —— 草稿本来就还没有 id。
fn draft_to_record(d: &SessionDraft) -> SessionRecord {
    SessionRecord {
        id: SessionId(0),
        modified_at: String::new(),
        identity: d.identity.clone(),
        connection: d.connection.clone(),
        auth: d.auth.clone(),
        terminal: d.terminal.clone(),
        appearance: d.appearance.clone(),
        network: d.network.clone(),
        automation: d.automation.clone(),
        sftp: Default::default(),
        last_connected_at: None,
        route_label: None,
        routes: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mullion_ssh::config::AuthMethod;
    use mullion_store::{
        Auth, AuthKind, Connection, Identity, InMemoryKey, Protocol, SecretEntry, SessionDraft,
    };

    /// 第 1 条线路的 cfg —— F411 之前 `ssh_config_for` 的语义。
    fn first_route_cfg(store: &SessionStore, id: SessionId) -> Result<SshConfig, String> {
        let (routes, _) = store.dial_routes_for(id).map_err(|e| e.to_string())?;
        routes
            .into_iter()
            .next()
            .ok_or_else(|| "无线路".to_string())?
            .plan
    }

    fn draft() -> SessionDraft {
        SessionDraft {
            identity: Identity {
                name: "dev".into(),
                note: String::new(),
                group_id: None,
                tags: Vec::new(),
            },
            connection: Connection {
                host: "192.0.2.10".into(),
                port: 22,
                protocol: Protocol::Ssh,
            },
            auth: Auth::inline("user", AuthKind::Password),
            terminal: Default::default(),
            appearance: Default::default(),
            network: Default::default(),
            automation: Default::default(),
            sftp: Default::default(),
            secret: Some(SecretEntry {
                password: Some("pw".into()),
                passphrase: None,
                proxy_password: None,
                private_key: None,
            }),
        }
    }

    #[test]
    fn open_add_then_first_route_cfg() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            SessionStore::open(dir.path().to_path_buf(), &InMemoryKey([1u8; 32])).unwrap();
        let id = store.add(draft(), "2026-07-26T00:00:00Z");
        store.save().unwrap();
        assert_eq!(store.list().len(), 1);
        // 组连接参数:解密 secret + 映射
        let cfg = first_route_cfg(&store, id).unwrap();
        assert_eq!(cfg.host, "192.0.2.10");
        assert!(matches!(cfg.auth, AuthMethod::Password(p) if p == "pw"));
    }

    #[test]
    fn first_route_cfg_missing_id_errors() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path().to_path_buf(), &InMemoryKey([1u8; 32])).unwrap();
        assert!(first_route_cfg(&store, mullion_store::SessionId(999)).is_err());
    }

    #[test]
    fn group_crud_is_reachable_from_app_layer() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            SessionStore::open(dir.path().to_path_buf(), &InMemoryKey([1u8; 32])).unwrap();
        let gid = store.add_group("生产".into());
        assert_eq!(store.groups().len(), 1);
        assert_eq!(store.groups()[0].name, "生产");
        store.delete_group(gid).unwrap();
        assert!(store.groups().is_empty());
    }

    /// 会话经分组继承来的代理,必须一路落到 `SshConfig.hops`。
    #[test]
    fn ssh_config_carries_hops_from_inherited_proxy() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            SessionStore::open(dir.path().to_path_buf(), &InMemoryKey([1u8; 32])).unwrap();
        let gid = store.add_group("生产".into());
        store.set_group_proxy(
            gid,
            Some(mullion_store::ProxyChoice::Socks5(
                mullion_store::ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 7891,
                    user: None,
                },
            )),
        );
        let mut d = draft();
        d.identity.group_id = Some(gid);
        let id = store.add(d, "2026-07-31T00:00:00Z");

        let cfg = first_route_cfg(&store, id).unwrap();
        assert_eq!(cfg.hops.len(), 1, "继承来的代理应成为一跳");
        assert!(matches!(cfg.hops[0], mullion_ssh::hop::Hop::Socks5 { .. }));
    }

    /// 配了跳板的会话,`dial_routes_for` 产出的拨号链必须真的带上跳板——这是本切片
    /// 最严重的事故模型(用户以为流量过了堡垒机,实际直连目标)的兜底。
    /// `ssh_config_carries_hops_from_inherited_proxy` 只覆盖了「代理继承」这条路径,
    /// 跳板走的是另一条(`expand_jump_chain` + `jump_auth`),两条路径都要被
    /// `dial_routes_for` 这个唯一生产入口正确覆盖,缺一不可。
    #[test]
    fn ssh_config_carries_hops_from_configured_jump_chain() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            SessionStore::open(dir.path().to_path_buf(), &InMemoryKey([1u8; 32])).unwrap();

        let mut bastion = draft();
        bastion.identity.name = "bastion".into();
        bastion.connection.host = "203.0.113.1".into();
        let bastion_id = store.add(bastion, "2026-07-31T00:00:00Z");

        let mut d = draft();
        d.network = mullion_store::NetworkPrefs {
            proxy: None,
            jump: Some(vec![mullion_store::JumpRef(bastion_id)]),
        };
        let id = store.add(d, "2026-07-31T00:00:00Z");

        let cfg = first_route_cfg(&store, id).unwrap();
        assert_eq!(
            cfg.hops.len(),
            1,
            "配置了跳板就必须体现在拨号链里,绝不能静默直连"
        );
        match &cfg.hops[0] {
            mullion_ssh::hop::Hop::SshJump { host, .. } => assert_eq!(host, "203.0.113.1"),
            other => panic!("跳板应物化成 SshJump,实际: {other:?}"),
        }
    }

    /// F411:多线路设备 → 每条线路一份完整 `SshConfig`(同一身份,各自的 host/port/hops)。
    #[test]
    fn every_route_becomes_its_own_dial_candidate_with_the_same_identity() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            SessionStore::open(dir.path().to_path_buf(), &InMemoryKey([1u8; 32])).unwrap();
        let mut bastion = draft();
        bastion.identity.name = "bastion".into();
        bastion.connection.host = "203.0.113.1".into();
        let bastion_id = store.add(bastion, "2026-07-31T00:00:00Z");
        let id = store.add(draft(), "2026-07-31T00:00:00Z");
        let mut routes = store.vault.get(id).unwrap().all_routes();
        routes.push(mullion_store::Route {
            label: None,
            host: "198.51.100.20".into(),
            port: 2222,
            network: mullion_store::NetworkPrefs {
                jump: Some(vec![mullion_store::JumpRef(bastion_id)]),
                ..Default::default()
            },
        });
        store
            .vault
            .set_routes(id, routes, "2026-07-31T00:00:00Z")
            .unwrap();
        let (cands, wants_sftp) = store.dial_routes_for(id).unwrap();
        assert!(!wants_sftp);
        assert_eq!(cands.len(), 2);
        let a = cands[0].plan.as_ref().unwrap();
        let b = cands[1].plan.as_ref().unwrap();
        assert!(a.hops.is_empty());
        assert_eq!((b.host.as_str(), b.port), ("198.51.100.20", 2222));
        assert_eq!(b.hops.len(), 1, "第 2 条经跳板");
        assert_eq!(a.user, b.user, "D2:凭据是设备级的");
        assert_eq!(
            cands[0].key,
            format!("{}:{}", a.host.to_ascii_lowercase(), a.port)
        );
        assert_eq!(
            cands[1].key,
            mullion_ssh::route_pick::first_hop_key(&b.hops, &b.host, b.port),
            "键与拨号器首跳同源"
        );
        assert_eq!(cands[0].label, "直连");
    }

    /// F413:列表副标题的线路视图与拨号候选逐条同源(label/key 相等,host 按线路顺序对齐)。
    /// 自证会变红:把 `route_views_for` 里的 key 换成 `String::new()` 或打乱 zip 顺序。
    #[test]
    fn route_views_match_dial_candidates_one_for_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            SessionStore::open(dir.path().to_path_buf(), &InMemoryKey([1u8; 32])).unwrap();
        let mut bastion = draft();
        bastion.identity.name = "bastion".into();
        bastion.connection.host = "203.0.113.1".into();
        let bastion_id = store.add(bastion, "2026-07-31T00:00:00Z");
        let id = store.add(draft(), "2026-07-31T00:00:00Z");
        let mut routes = store.vault.get(id).unwrap().all_routes();
        let net = |n: mullion_store::NetworkPrefs| mullion_store::Route {
            label: None,
            host: "198.51.100.20".into(),
            port: 2222,
            network: n,
        };
        // 经跳板
        routes.push(net(mullion_store::NetworkPrefs {
            jump: Some(vec![mullion_store::JumpRef(bastion_id)]),
            ..Default::default()
        }));
        // 经代理
        routes.push(net(mullion_store::NetworkPrefs {
            proxy: Some(mullion_store::ProxyChoice::Socks5(
                mullion_store::ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 1080,
                    user: None,
                },
            )),
            ..Default::default()
        }));
        // 坏参数(跳板悬空)
        routes.push(net(mullion_store::NetworkPrefs {
            jump: Some(vec![mullion_store::JumpRef(mullion_store::SessionId(999))]),
            ..Default::default()
        }));
        store
            .vault
            .set_routes(id, routes.clone(), "2026-07-31T00:00:00Z")
            .unwrap();
        let (cands, _) = store.dial_routes_for(id).unwrap();
        let views = store.route_views_for(id).unwrap();
        assert_eq!(views.len(), 4);
        assert_eq!(views.len(), cands.len());
        for ((c, v), r) in cands.iter().zip(&views).zip(&routes) {
            assert_eq!(c.label, v.0);
            assert_eq!(c.key, v.1);
            assert_eq!(r.host, v.2, "host 与线路顺序对齐");
        }
        assert!(views[3].1.is_empty(), "坏参数的线路键为空");
        assert_eq!(views[2].1, "127.0.0.1:1080", "经代理的首跳是代理");
        assert!(store.route_views_for(SessionId(12345)).is_none());
    }

    /// F413:跳板引用的凭据悬空 → 拨号侧 `resolve_jumps` 失败,键为空;视图侧
    /// (不解析身份,只查凭据存在性)必须给出同样的空键。
    /// 自证会变红:`route_head` 去掉悬空凭据那一支。
    #[test]
    fn a_jump_with_a_dangling_credential_has_an_empty_key_on_both_sides() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            SessionStore::open(dir.path().to_path_buf(), &InMemoryKey([1u8; 32])).unwrap();
        let mut bastion = draft();
        bastion.identity.name = "bastion".into();
        bastion.auth = Auth::Ref(mullion_store::CredentialId(999));
        let bastion_id = store.add(bastion, "2026-07-31T00:00:00Z");
        let mut d = draft();
        d.network = mullion_store::NetworkPrefs {
            jump: Some(vec![mullion_store::JumpRef(bastion_id)]),
            ..Default::default()
        };
        let id = store.add(d, "2026-07-31T00:00:00Z");
        let (cands, _) = store.dial_routes_for(id).unwrap();
        assert!(cands[0].plan.is_err());
        assert!(cands[0].key.is_empty());
        assert!(store.route_views_for(id).unwrap()[0].1.is_empty());
    }

    /// F413:缺密码的设备 `dial_routes_for` 整台 Err,但列表视图照样有;
    /// 补上密码后拨号候选的 label/key 与先前的视图逐条相等。跳板引用悬空凭据的线路键为空。
    /// 自证会变红:`route_views_for` 改回走 `dial_routes_for`;或 `route_head` 去掉悬空凭据判断。
    #[test]
    fn route_views_exist_without_a_password_and_agree_once_it_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            SessionStore::open(dir.path().to_path_buf(), &InMemoryKey([1u8; 32])).unwrap();
        let mut bastion = draft();
        bastion.identity.name = "bastion".into();
        bastion.connection.host = "203.0.113.1".into();
        let bastion_id = store.add(bastion, "2026-07-31T00:00:00Z");
        let mut d = draft();
        d.secret = None; // 缺密码
        let id = store.add(d, "2026-07-31T00:00:00Z");
        let mut routes = store.vault.get(id).unwrap().all_routes();
        routes.push(mullion_store::Route {
            label: None,
            host: "198.51.100.20".into(),
            port: 2222,
            network: mullion_store::NetworkPrefs {
                jump: Some(vec![mullion_store::JumpRef(bastion_id)]),
                ..Default::default()
            },
        });
        store
            .vault
            .set_routes(id, routes, "2026-07-31T00:00:00Z")
            .unwrap();
        assert!(store.dial_routes_for(id).is_err(), "前提:缺密码整台不可拨");
        let before = store.route_views_for(id).expect("缺密码也要有视图");
        assert_eq!(before.len(), 2);
        assert_eq!(before[1].1, "203.0.113.1:22", "经跳板的首跳是跳板");
        // 补上密码
        store.update(id, draft(), "2026-07-31T00:00:01Z").unwrap();
        let (cands, _) = store.dial_routes_for(id).unwrap();
        for (c, v) in cands.iter().zip(&before) {
            assert_eq!((&c.label, &c.key), (&v.0, &v.1));
        }
        assert_eq!(store.route_views_for(id).unwrap(), before);
    }

    #[test]
    fn a_broken_route_does_not_take_the_device_down() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            SessionStore::open(dir.path().to_path_buf(), &InMemoryKey([1u8; 32])).unwrap();
        let id = store.add(draft(), "2026-07-31T00:00:00Z");
        let mut routes = store.vault.get(id).unwrap().all_routes();
        routes.push(mullion_store::Route {
            label: None,
            host: "h".into(),
            port: 22,
            network: mullion_store::NetworkPrefs {
                jump: Some(vec![mullion_store::JumpRef(mullion_store::SessionId(999))]),
                ..Default::default()
            },
        });
        store
            .vault
            .set_routes(id, routes, "2026-07-31T00:00:00Z")
            .unwrap();
        let (cands, _) = store.dial_routes_for(id).unwrap();
        assert!(cands[0].plan.is_ok());
        assert!(cands[1].plan.is_err());
        assert!(cands[1].key.is_empty());
    }

    /// 跳板悬空必须硬失败,不许静默直连(安全属性,设计 §6)。
    #[test]
    fn dangling_jump_makes_connect_fail_instead_of_going_direct() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            SessionStore::open(dir.path().to_path_buf(), &InMemoryKey([1u8; 32])).unwrap();
        let mut d = draft();
        d.network = mullion_store::NetworkPrefs {
            proxy: None,
            jump: Some(vec![mullion_store::JumpRef(mullion_store::SessionId(999))]),
        };
        let id = store.add(d, "2026-07-31T00:00:00Z");
        assert!(
            first_route_cfg(&store, id).is_err(),
            "悬空跳板必须报错,绝不能悄悄直连"
        );
    }

    /// F92:拨测组的是**手上这份草稿**,不是库里存着的旧值。
    ///
    /// 场景:用户打开已存会话、把 host 改成新地址、还没点保存就点「测试连接」。
    /// 若实现退化成按 id 去库里查(`dial_routes_for`),测的就是老机器 ——
    /// 用户会得到一个与他眼前表单无关的结论。
    ///
    /// 自证变红的方式:把 `ssh_config_for_draft` 的函数体改成
    /// `self.dial_routes_for(SessionId(1))`(即按库里的记录组),
    /// 而不是改测试里传的 host。
    #[test]
    fn draft_config_uses_unsaved_edits_not_the_stored_record() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            SessionStore::open(dir.path().to_path_buf(), &InMemoryKey([1u8; 32])).unwrap();
        store.add(draft(), "2026-08-04T00:00:00Z");

        // 表单上把 host 改了,但没保存。
        let mut edited = draft();
        edited.connection.host = "198.51.100.7".into();

        let cfg = store.ssh_config_for_draft(&edited).unwrap();
        assert_eq!(cfg.host, "198.51.100.7", "拨测必须用草稿里的新 host");
        // 库里那条一点没动 —— 拨测是只读的。
        assert_eq!(store.list()[0].connection.host, "192.0.2.10");
    }

    /// F74:引用共享凭据的会话,拨号时用的是**凭据里的**用户名与密码,
    /// 不是会话自己身上那份(它压根没有)。
    ///
    /// 自证变红的方式:把 `dial_routes_for` 里的 `resolve_auth(rec)?` 换回
    /// 直接读会话记录 —— 引用型会话根本给不出 user/kind,那条路走不通,
    /// 而这正是本测试要钉住的事实。
    #[test]
    fn a_session_referencing_a_credential_dials_with_the_credentials_identity() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            SessionStore::open(dir.path().to_path_buf(), &InMemoryKey([1u8; 32])).unwrap();
        let cid = store.add_credential(mullion_store::CredentialDraft {
            name: "运维".into(),
            user: "ops".into(),
            kind: AuthKind::Password,
            secret: Some(SecretEntry {
                password: Some("shared-pw".into()),
                passphrase: None,
                proxy_password: None,
                private_key: None,
            }),
        });

        let mut d = draft();
        d.auth = Auth::Ref(cid);
        // 会话自己那份密文里放一个**不一样**的密码:被拿去用就说明串味了。
        d.secret = Some(SecretEntry {
            password: Some("session-pw".into()),
            passphrase: None,
            proxy_password: None,
            private_key: None,
        });
        let id = store.add(d, "2026-08-13T00:00:00Z");

        let cfg = first_route_cfg(&store, id).unwrap();
        assert_eq!(cfg.user, "ops", "用户名必须来自凭据");
        assert!(
            matches!(cfg.auth, AuthMethod::Password(p) if p == "shared-pw"),
            "密码必须来自凭据的侧车"
        );
    }

    /// 跳板引用共享凭据时,那一跳也得拿凭据的身份 —— 跳板的解析与目标会话
    /// 走的是同一个内核,不是只给目标会话接了线。
    #[test]
    fn a_jump_referencing_a_credential_carries_the_credentials_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            SessionStore::open(dir.path().to_path_buf(), &InMemoryKey([1u8; 32])).unwrap();
        let cid = store.add_credential(mullion_store::CredentialDraft {
            name: "堡垒机私钥".into(),
            user: "jump-ops".into(),
            kind: AuthKind::PublicKey {
                has_passphrase: false,
            },
            secret: Some(SecretEntry {
                password: None,
                passphrase: None,
                proxy_password: None,
                private_key: Some("KEYBODY".into()),
            }),
        });

        let mut bastion = draft();
        bastion.identity.name = "bastion".into();
        bastion.connection.host = "203.0.113.1".into();
        bastion.auth = Auth::Ref(cid);
        bastion.secret = None;
        let bastion_id = store.add(bastion, "2026-08-13T00:00:00Z");

        let mut d = draft();
        d.network = mullion_store::NetworkPrefs {
            proxy: None,
            jump: Some(vec![mullion_store::JumpRef(bastion_id)]),
        };
        let id = store.add(d, "2026-08-13T00:00:00Z");

        let cfg = first_route_cfg(&store, id).unwrap();
        match &cfg.hops[0] {
            mullion_ssh::hop::Hop::SshJump {
                user,
                auth: AuthMethod::PublicKey { key_data, .. },
                ..
            } => {
                assert_eq!(user, "jump-ops");
                assert_eq!(key_data, "KEYBODY");
            }
            other => panic!("跳板应带上凭据的私钥,实际: {other:?}"),
        }
    }

    /// 悬空的凭据引用必须让整条 `dial_routes_for` 报错,**绝不降级**。
    ///
    /// 与跳板悬空同样的道理:静默退回 agent / 空口令,用户看到的是一条
    /// 指不到原因的 AuthFailed,甚至可能以另一个身份连上去。
    ///
    /// 自证变红的方式:把 `Vault::resolve_auth_of` 里 `Auth::Ref` 那支的
    /// `ok_or(DanglingCredential)?` 换成「查不到就当成空 inline」。
    #[test]
    fn a_dangling_credential_reference_fails_the_whole_dial() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            SessionStore::open(dir.path().to_path_buf(), &InMemoryKey([1u8; 32])).unwrap();
        let mut d = draft();
        d.auth = Auth::Ref(mullion_store::CredentialId(999));
        let id = store.add(d, "2026-08-13T00:00:00Z");
        // 断言到**具体变体**,不是笼统的 `is_err()`:降级成「空身份」照样会
        // 因为缺密码而报 `MissingSecret`,笼统断言分辨不出这两种,变异跑不红
        // (第一次写成 `is_err()` 时正是这样漏过去的)。
        assert!(
            matches!(
                store.dial_routes_for(id),
                Err(StoreOpenError::Store(StoreError::DanglingCredential(c)))
                    if c == mullion_store::CredentialId(999)
            ),
            "悬空凭据必须报「凭据不存在」,不能降级成别的失败"
        );
        // 草稿路径(F92 拨测)同样不许降级 —— 两条路共用一个解析内核。
        let mut draft_ref = draft();
        draft_ref.auth = Auth::Ref(mullion_store::CredentialId(999));
        assert!(
            matches!(
                store.ssh_config_for_draft(&draft_ref),
                Err(StoreOpenError::Store(StoreError::DanglingCredential(_)))
            ),
            "拨测遇到悬空凭据也必须报同一个错"
        );
    }

    /// F92 + 安全:草稿里的跳板引用悬空时必须**硬失败**。
    ///
    /// 静默降级成直连是安全事故:用户配了堡垒机、拨测报「成功」,
    /// 他会以为流量过了堡垒机,实际是裸连到目标机。
    ///
    /// 自证变红的方式:把 `ssh_config_for_draft` 里 `expand_jump_chain_of(..)?`
    /// 的 `?` 换成 `.unwrap_or_default()`,而不是改测试里的 SessionId。
    #[test]
    fn draft_config_hard_fails_on_dangling_jump_instead_of_silently_going_direct() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(dir.path().to_path_buf(), &InMemoryKey([1u8; 32])).unwrap();

        let mut d = draft();
        d.network = mullion_store::NetworkPrefs {
            proxy: None,
            jump: Some(vec![mullion_store::JumpRef(mullion_store::SessionId(999))]),
        };

        let err = store.ssh_config_for_draft(&d).unwrap_err();
        assert!(
            matches!(
                err,
                StoreOpenError::Store(mullion_store::StoreError::JumpDangling(_))
            ),
            "悬空跳板必须硬失败,实际:{err:?}"
        );
    }
}
