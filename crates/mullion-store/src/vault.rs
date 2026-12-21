//! Vault:唯一碰文件系统的地方。sessions.toml(明文非敏感)+ secrets.enc(加密敏感)。
//! 两文件各自 tmp+rename 原子写;时间戳由调用方注入(store 不持时钟)。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::credential::{CredentialId, CredentialRecord};
use crate::crypto;
use crate::error::StoreError;
use crate::group::GroupRecord;
use crate::master_key::MasterKeySource;
use crate::migrate::{migrate_v1, SchemaProbe};
use crate::model::{
    AppearancePrefs, Auth, Connection, GroupId, Identity, SecretEntry, SessionId, SessionRecord,
    SessionsFile, TerminalPrefs, CURRENT_SCHEMA,
};
use crate::tunnel::{TunnelId, TunnelKind, TunnelRecord};

/// id.to_string() → 敏感条目。
type SecretMap = BTreeMap<String, SecretEntry>;

pub struct Vault {
    dir: PathBuf,
    groups: Vec<GroupRecord>,
    sessions: Vec<SessionRecord>,
    tunnels: Vec<TunnelRecord>,
    credentials: Vec<CredentialRecord>,
    projects: Vec<crate::project::ProjectRecord>,
    secrets: SecretMap,
    key: [u8; 32],
    /// `secrets.enc` 用的密钥方案(F71)。**`save()` 按它决定写不写文件头**,
    /// 与 `key` 永远同源同步 —— 两者不一致的后果是「用 A 的密钥写出声称 B 的
    /// 文件」,下次打开时所有凭据永久解不开。
    scheme: crate::secrets_file::Scheme,
    /// F189:上一次与盘同步时,`sessions.toml` 里**实际是什么字节**。
    ///
    /// 与 `synced_toml` 分两份存,不是一份:刚 `open` 完这两者完全可能不等
    /// (迁移、手改过的排版、`skip_serializing_if` 的取舍),合成一份的话
    /// 「我们有没有没落盘的改动」这个判据一开机就恒真,重读永远不会发生。
    disk_toml: String,
    /// F189:上一次与盘同步时,**我们自己**序列化出来是什么。
    ///
    /// 「手上有没有还没落盘的改动」= 现在序列化一遍跟它比。**结构式判据,
    /// 不是每个 mutator 各自举手的脏标记** —— 后者在加新 mutator 时必然漏
    /// (本项目「列举式门控」已经踩过三次),而漏掉的后果是重读把用户刚改的
    /// 东西静默丢掉。
    synced_toml: String,
    /// F189:重读时发生过什么,留给 app 记日志(store 零 UI,也不依赖 `log`)。
    reload_notes: Vec<String>,
}

/// 打开保险库时用什么开锁(F71,设计 D9/D10)。
///
/// `mullion-store` **永远不会主动索要密码**(零 UI 是架构不变量):是不是要密码,
/// 由 app 先 [`Vault::probe_scheme`] 探测、自己弹解锁框,再把密码传进来。
pub enum Unlock<'a> {
    /// 钥匙串方案(今天的默认)。
    Keyring(&'a dyn MasterKeySource),
    /// 主密码方案。
    Password(&'a str),
}

/// 新建/编辑会话的输入(不含 id/modified_at,由 vault 分配/注入)。
pub struct SessionDraft {
    pub identity: Identity,
    pub connection: Connection,
    pub auth: Auth,
    pub terminal: TerminalPrefs,
    pub appearance: AppearancePrefs,
    pub network: crate::network::NetworkPrefs,
    pub automation: crate::automation::AutomationPrefs,
    /// F120:SFTP 默认目录 + 书签(D15:纯会话字段,不参与分组继承)。
    pub sftp: crate::sftp::SftpPrefs,
    /// 敏感部分(密码/口令);无则 None。
    pub secret: Option<SecretEntry>,
}

/// 新建/编辑隧道的输入(不含 id,由 vault 分配)。
///
/// 与 `SessionDraft` 同构,理由也相同:id 由 vault 统一分配,调用方造不出
/// 一个「已经带 id」的草稿,也就不会撞号。**没有 `secret` 字段** —— 隧道是
/// 纯引用,凭据一律来自 `session_id` 指向的会话(设计 D2)。
pub struct TunnelDraft {
    pub session_id: SessionId,
    pub listen_port: u16,
    /// F268:用户自己起的名字。空串 = 没起名。
    pub name: String,
    pub note: String,
    pub autostart: bool,
    pub kind: TunnelKind,
}

/// 新建/编辑凭据的输入(不含 id,由 vault 分配)。与 `SessionDraft` 同构。
pub struct CredentialDraft {
    pub name: String,
    pub user: String,
    pub kind: crate::model::AuthKind,
    /// 密码 / 私钥正文 / 私钥口令;无则 None。
    /// **代理口令不在这里** —— 那是会话的东西(设计 D4)。
    pub secret: Option<SecretEntry>,
}

/// 解析后的认证:到底以谁的身份、用什么方式、拿哪份密文去登录。
///
/// owned 而非借用:跳板链本来就是 `Vec<SessionRecord>`(clone 过一遍),
/// 借用只会把调用点被生命周期绑死,收益为零(设计 D5)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAuth {
    pub user: String,
    pub kind: crate::model::AuthKind,
    pub secret: Option<SecretEntry>,
}

/// 凭据密文在 `secrets.enc` 里的键(设计 D3)。
///
/// 带 `cred:` 前缀而不是另开一张表:`secrets.enc` 是一个
/// `BTreeMap<String, SecretEntry>`,另开表要改文件格式(又一次不兼容);
/// 前缀是纯加法,旧文件天然没有这类键,且与 `SessionId` 的十进制表示
/// 不可能撞车(有测试钉着)。
pub(crate) fn cred_key(id: CredentialId) -> String {
    format!("cred:{}", id.0)
}

/// 换密钥**之前**从 `cloud.toml` 里取出来、换完再封回去的那几段。
///
/// 一个字段一个 `Option`:`None` = 没存过/解不开,那种情况下没东西要重封
/// (解不开的那份**不要清空** —— 用户重填一次就能恢复,清了就真没了)。
#[derive(Default)]
struct CarriedCloudSecrets {
    secret: Option<Vec<u8>>,
    passphrase: Option<Vec<u8>>,
}

impl Vault {
    fn sessions_path(&self) -> PathBuf {
        self.dir.join("sessions.toml")
    }
    fn secrets_path(&self) -> PathBuf {
        self.dir.join("secrets.enc")
    }

    /// `<dir>/secrets.enc` 声明的密钥方案。文件不存在 → `Keyring`(新库默认)。
    ///
    /// app 启动时先调这个,决定要不要在打开会话库之前先弹解锁框(设计 D10)。
    pub fn probe_scheme(dir: &Path) -> Result<crate::secrets_file::Scheme, StoreError> {
        let path = dir.join("secrets.enc");
        if !path.exists() {
            return Ok(crate::secrets_file::Scheme::Keyring);
        }
        let blob = fs::read(&path)?;
        Ok(crate::secrets_file::parse(&blob)?.0)
    }

    /// 打开(或初始化)`dir` 下的保险库。dir 由调用方(app)算好(directories)传入。
    ///
    /// 保留原签名(设计 D9):遇到主密码加密的文件时返回
    /// [`StoreError::PasswordRequired`],**而不是** `Crypto` —— 后者会让调用方
    /// 以为文件坏了。要开主密码库走 [`Vault::open_with`]。
    pub fn open(dir: PathBuf, key_source: &dyn MasterKeySource) -> Result<Self, StoreError> {
        Self::open_with(dir, Unlock::Keyring(key_source))
    }

    /// 打开保险库,由调用方指定开锁方式(F71)。
    pub fn open_with(dir: PathBuf, unlock: Unlock<'_>) -> Result<Self, StoreError> {
        fs::create_dir_all(&dir)?;

        let sessions_path = dir.join("sessions.toml");
        let Loaded {
            groups,
            sessions,
            tunnels,
            credentials,
            projects,
            migrated,
            legacy_key_paths,
        } = load_sessions(&sessions_path)?;

        let secrets_path = dir.join("secrets.enc");
        let raw = if secrets_path.exists() {
            Some(fs::read(&secrets_path)?)
        } else {
            None
        };
        // 方案由**文件自己**声明(设计 D1);文件不在就按调用方给的开锁方式定。
        let scheme = match &raw {
            Some(blob) => crate::secrets_file::parse(blob)?.0,
            None => match unlock {
                Unlock::Keyring(_) => crate::secrets_file::Scheme::Keyring,
                Unlock::Password(_) => crate::secrets_file::Scheme::Argon2id {
                    params: crate::kdf::KdfParams::default(),
                    salt: crate::kdf::random_salt(),
                },
            },
        };
        let key = derive_for(&scheme, &unlock)?;

        let mut secrets = match &raw {
            Some(blob) => {
                let payload = crate::secrets_file::parse(blob)?.1;
                // 主密码方案下,解不开**优先解释成密码错**(设计 D8):用户的下一步
                // 动作完全不同(重打一遍 vs 从备份恢复)。
                let plain = crypto::decrypt(&key, payload).map_err(|e| match scheme {
                    crate::secrets_file::Scheme::Argon2id { .. } => StoreError::WrongPassword,
                    crate::secrets_file::Scheme::Keyring => e,
                })?;
                let text = String::from_utf8(plain)?;
                toml::from_str::<SecretMap>(&text)?
            }
            None => SecretMap::new(),
        };

        // 裁剪孤儿密文:sessions.toml 可能被手改或在两文件写入之间崩溃残留旧 id
        // (spec §3.2「load 容忍 desync」)。不裁的话,后续 add() 用 max+1 复用旧 id
        // 会静默继承无关会话的密文。
        // F74:集合必须**同时**含凭据的键。少了它,凭据口令每次打开都被当成
        // 孤儿静默删掉 —— 用户看到的是「昨天还能连,今天要我重新输密码」。
        let live: std::collections::BTreeSet<String> = sessions
            .iter()
            .map(|s| s.id.0.to_string())
            .chain(credentials.iter().map(|c| cred_key(c.id)))
            .collect();
        secrets.retain(|k, _| live.contains(k));

        // v<5 迁移:旧文件里公钥会话只存了私钥**路径**,把路径指向的内容读进来
        // 存进加密侧车,路径本身就此丢弃。
        //
        // 读不到(文件被删/挪走/权限不足)时**跳过**,不报错:整个库因为一个私钥
        // 文件不在了就打不开,用户连进去改都改不了。降级后的表现是「该会话没有
        // 私钥」,UI 会红字提示重新导入(见 app 侧 `SecretPresence`)。
        for (id, path) in legacy_key_paths {
            let key = id.0.to_string();
            if !live.contains(&key) || secrets.get(&key).is_some_and(|s| s.private_key.is_some()) {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path) {
                secrets.entry(key).or_default().private_key = Some(text);
            }
        }

        let mut vault = Self {
            dir,
            groups,
            sessions,
            tunnels,
            credentials,
            projects,
            secrets,
            key,
            scheme,
            disk_toml: fs::read_to_string(&sessions_path).unwrap_or_default(),
            synced_toml: String::new(),
            reload_notes: Vec::new(),
        };
        vault.synced_toml = vault.sessions_toml()?;
        if migrated {
            // 立即写回 v2,避免下次打开重复迁移并覆盖掉备份。
            vault.save()?;
        }
        Ok(vault)
    }

    /// 现在这份内存状态序列化出来是什么 —— `save()` 写出去的正文,以及
    /// 「有没有还没落盘的改动」那个判据的左边。两处必须**同一个函数**算:
    /// 各算各的话,某天有人只改了其中一处,重读的判据就悄悄失准了。
    fn sessions_toml(&self) -> Result<String, StoreError> {
        let file = SessionsFile {
            schema_version: CURRENT_SCHEMA,
            group: self.groups.clone(),
            session: self.sessions.clone(),
            tunnel: self.tunnels.clone(),
            credential: self.credentials.clone(),
            project: self.projects.clone(),
        };
        Ok(toml::to_string_pretty(&file)?)
    }

    /// `secrets.enc` 的**明文载荷**:解开之后、加密之前的那份 TOML。
    ///
    /// F46-a(整机迁移包)要拿它用一次性口令重新封一遍 —— 原样拷贝密文的话,
    /// 解它的密钥留在源机的钥匙串里(见 `portable.rs` 的模块文档)。
    ///
    /// 与 `save()` 写出去的正文**同一个函数**算,理由与 `sessions_toml()` 那条
    /// 逐字相同:各算各的话,某天有人只改了其中一处,导出的包就悄悄与盘上那份
    /// 不是同一种编码了。
    pub fn secrets_plaintext(&self) -> Result<String, StoreError> {
        Ok(toml::to_string_pretty(&self.secrets)?)
    }

    /// 落盘:两文件各自原子写。
    pub fn save(&mut self) -> Result<(), StoreError> {
        let toml_text = self.sessions_toml()?;
        write_atomic(&self.sessions_path(), toml_text.as_bytes())?;

        let secret_text = self.secrets_plaintext()?;
        let payload = crypto::encrypt(&self.key, secret_text.as_bytes())?;
        // F71:`Keyring` 方案下 `encode` 是恒等,写出的字节与本片之前完全一致。
        let blob = crate::secrets_file::encode(&self.scheme, &payload);
        write_atomic(&self.secrets_path(), &blob)?;
        // 刚写出去的就是盘上那份,两个基准一起对齐 —— 漏了这一步,下一次
        // 改动会把**自己**刚写的内容当成「别的实例动过」再读一遍。
        self.disk_toml = toml_text.clone();
        self.synced_toml = toml_text;
        Ok(())
    }

    /// F189:动手改之前,先看看盘上那份是不是被**别的实例**写过了。
    ///
    /// 用户报的问题 1(升级后收藏夹全没了)的机制:多开是本项目的主场景,
    /// 而每个实例都在 `open` 那一刻把整个库读进内存,此后任何一次 `save()`
    /// 都是**整份覆盖**。A 实例开着不动,B 实例收藏了几个目录,A 这边随手
    /// 点一下保存 —— B 写进去的东西当场消失,全程没有任何报错。
    ///
    /// **有没落盘的改动时一律不读**:导入 ssh config(F2)那条路径是「连着
    /// `add` 十几条,最后统一 `save`」,中途读回来等于把前面几条静默丢掉。
    /// 判据是「现在序列化一遍 == 上次同步时序列化的那份」——**结构式**的,
    /// 新加 mutator 自动算进来,不靠每个 mutator 记得举手。
    ///
    /// 全程**不报错**:重读只是尽力而为,失败(文件被删/正被写/内容坏了)
    /// 就守着内存里这份继续用,和本片之前的行为完全一样。硬失败会把「点一下
    /// 收藏」变成「整个库打不开」,不成比例。
    ///
    /// `secrets.enc` 跟着一起重读:只读 sessions 的话,别的实例新建的会话
    /// 会指向一份我们手上没有的密文,表现是「明明存了密码却每次都问」。
    /// 解不开(别的实例设了主密码)时**保留内存里那份**并记一条 note ——
    /// 那种情况下两边的密钥已经分叉,这里做不了更多。
    fn sync_from_disk_if_untouched(&mut self) {
        let Ok(mine) = self.sessions_toml() else {
            return;
        };
        if mine != self.synced_toml {
            return;
        }
        let path = self.sessions_path();
        let Ok(text) = fs::read_to_string(&path) else {
            return;
        };
        if text == self.disk_toml {
            return;
        }
        let Ok(loaded) = load_sessions(&path) else {
            self.reload_notes.push(format!(
                "{} 被别的实例改成了读不懂的样子,继续用内存里那份",
                path.display()
            ));
            return;
        };
        self.groups = loaded.groups;
        self.sessions = loaded.sessions;
        self.tunnels = loaded.tunnels;
        self.credentials = loaded.credentials;
        // F244:**这一行原来漏了**。F189 写这段时项目表还不存在(F221 才加),
        // 加的时候只补了 `sessions_toml()` 的序列化那一侧、没补这里 —— 后果比
        // 「看不见」严重得多:重读把盘上的会话/分组换成了新的,`projects` 却
        // 停在旧快照上,紧接着的 `save()` 是整份覆盖 —— **别的实例新建的项目
        // 当场从盘上消失**,而且全程零报错。这正是本切片要修的那个现象最恶劣
        // 的一种形态。
        //
        // 教训与 F189 那条完全同形:「重读了哪几张表」是一张**列举式**清单,
        // 新加一张表时没人提醒你来这里补一笔。下面的
        // `every_table_on_disk_is_reloaded_not_just_some_of_them` 把它改成机械
        // 判据 —— 判的是「重读之后内存里那份序列化出来 == 盘上那份」,新加表
        // 自动算进来。
        self.projects = loaded.projects;
        match self.read_secrets() {
            Ok(Some(secrets)) => self.secrets = secrets,
            // 文件还不存在 = 新库,内存里那份(空的)就是对的。
            Ok(None) => {}
            Err(()) => self
                .reload_notes
                .push("secrets.enc 解不开(别的实例改过主密码?),密文继续用内存里那份".into()),
        }
        self.trim_orphan_secrets();
        self.disk_toml = text;
        self.synced_toml = self.sessions_toml().unwrap_or_default();
        self.reload_notes
            .push("sessions.toml 被别的实例改过,已重新读入再改".into());
    }

    /// 拿当前的 `key`/`scheme` 把 `secrets.enc` 读回来。`Ok(None)` = 文件还不在。
    ///
    /// **不重新派生密钥**:`open` 时派生的那把还在手上(主密码方案下重新派生
    /// 意味着再问用户要一次密码,而 store 是零 UI 的)。
    fn read_secrets(&self) -> Result<Option<SecretMap>, ()> {
        let path = self.secrets_path();
        if !path.exists() {
            return Ok(None);
        }
        let blob = fs::read(&path).map_err(|_| ())?;
        let payload = crate::secrets_file::parse(&blob).map_err(|_| ())?.1;
        let plain = crypto::decrypt(&self.key, payload).map_err(|_| ())?;
        let text = String::from_utf8(plain).map_err(|_| ())?;
        toml::from_str::<SecretMap>(&text).map(Some).map_err(|_| ())
    }

    /// 裁剪孤儿密文。判据与 `open_with` 里那段同源(见其注释:少了凭据那一支,
    /// 凭据口令会被当成孤儿静默删掉)。
    fn trim_orphan_secrets(&mut self) {
        let live: std::collections::BTreeSet<String> = self
            .sessions
            .iter()
            .map(|s| s.id.0.to_string())
            .chain(self.credentials.iter().map(|c| cred_key(c.id)))
            .collect();
        self.secrets.retain(|k, _| live.contains(k));
    }

    /// F244:**读路径**的重读入口。
    ///
    /// F189 把重读挂在了 34 个 mutator 上,那条链只覆盖「我们要动手写之前」;
    /// 画列表这条路一次都不重读 —— A 实例新建的项目,B 这边要等到自己下一次
    /// **写**才看得见。多开是本项目的主场景,而「切过去建个活、切回来找不到」
    /// 是零报错的。
    ///
    /// 行为与 mutator 那条链**完全同一份**(直接调它):判据、失败姿态、
    /// 留痕全都一样。另写一份「只读版」的话,两条路会在某天分叉,而分叉的
    /// 症状是「有时刷得出有时刷不出」。
    ///
    /// 手上有没落盘的改动时同样不读 —— 那一层判据在
    /// [`Vault::sync_from_disk_if_untouched`] 里,调用方不用重复。
    pub fn refresh_from_disk(&mut self) {
        self.sync_from_disk_if_untouched();
    }

    /// F414:丢弃内存里没落盘的改动,强制按盘上那份重读。
    ///
    /// `refresh_from_disk` 在手上有未落盘改动时一律不读(导入多条会话的保护);
    /// 合并预览后发现数据变了、或落盘后回滚了文件,都要「放弃手上这份」,
    /// 那条保护恰好挡路。返回 `false` = 盘上的会话或密文读不出来,内存整体原样保留(仍算有改动)。
    pub fn discard_unsaved(&mut self) -> bool {
        let Ok(mine) = self.sessions_toml() else {
            return false;
        };
        // 密文读不了就整体不动:重读会话却保留合并后的密文,下一次 save 会写出不一致的库。
        if self.read_secrets().is_err() {
            return false;
        }
        let (old_synced, old_disk) = (self.synced_toml.clone(), self.disk_toml.clone());
        // 把「手上有改动」的判据与「盘上变过」的判据都抹平,再走同一条重读路径。
        self.synced_toml = mine;
        self.disk_toml.clear();
        self.sync_from_disk_if_untouched();
        if self.disk_toml.is_empty() {
            self.synced_toml = old_synced;
            self.disk_toml = old_disk;
            return false;
        }
        true
    }

    /// F189:把重读期间攒下的说明取走(取完就清)。app 拿去写日志 ——
    /// 这类事件必须留痕:用户看到的现象是「我明明收藏过」,而没有这行日志
    /// 就没法把它和「另一个实例覆盖了」对上。
    pub fn take_reload_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.reload_notes)
    }

    /// 当前是不是主密码方案(UI 显示「已设定 / 未设定」)。
    pub fn has_master_password(&self) -> bool {
        self.scheme.has_password()
    }

    /// F270:用**当前库的密钥**封一段字节,产出带 `secrets_file` 文件头的 blob。
    ///
    /// 文件头里的盐与 KDF 参数是**另一台机器能解开它的全部前提**:对面只有
    /// 主密码,盐得从 blob 里读回来。
    ///
    /// **钥匙串方案一律拒绝**(设计 D6):那把密钥躺在本机钥匙串里,封出来的
    /// 东西换台机器一个字都解不开,而云备份的主场景正是「换新电脑」。
    pub fn seal_with_master(&self, plain: &[u8]) -> Result<Vec<u8>, StoreError> {
        if !self.scheme.has_password() {
            return Err(StoreError::NoMasterPassword);
        }
        let payload = crypto::encrypt(&self.key, plain)?;
        Ok(crate::secrets_file::encode(&self.scheme, &payload))
    }

    /// [`Self::seal_with_master`] 的逆。**只解本机自己封的那一份** ——
    /// 用别的盐封的(换过主密码之前那些)在这里会失败,由调用方去解释成
    /// 「需要旧主密码」而不是「文件坏了」(设计 D13)。
    pub fn open_with_master(&self, blob: &[u8]) -> Result<Vec<u8>, StoreError> {
        let (_, payload) = crate::secrets_file::parse(blob)?;
        crypto::decrypt(&self.key, payload)
    }

    /// F271:用本库当前的密钥封一段**本机文件**用的字节。
    ///
    /// 与 [`Self::seal_with_master`] 的区别只有一个:**不要求主密码方案**。
    ///
    /// **禁止把它的产出放进任何会离开这台机器的东西里**(迁移包、云端载荷、
    /// 导出文件)。钥匙串方案下封出来的密文只有这台机器解得开,换台机器一个
    /// 字都读不出来,而症状是「每条会话都要重新输密码」且零报错 —— F46-a 上
    /// 已经踩过一次。要跟着包走的一律用 [`Self::seal_with_master`],它会在
    /// 钥匙串方案下直接拒绝。
    ///
    /// 今天唯一的调用者是 `cloud.toml` 里的 AK/SK,而 `cloud.toml` 刻意不在
    /// [`crate::portable::TOP_LEVEL_FILES`] 里(有守护测试钉着)。
    pub fn seal_local(&self, plain: &[u8]) -> Result<Vec<u8>, StoreError> {
        let payload = crypto::encrypt(&self.key, plain)?;
        Ok(crate::secrets_file::encode(&self.scheme, &payload))
    }

    /// [`Self::seal_local`] 的逆。
    ///
    /// **解出来的 `Scheme` 是故意丢掉的**:能不能解开只取决于 `self.key`,
    /// 头里那个方案标记纯粹是让这段密文自描述(跟 `secrets.enc` 同形,
    /// 将来有人拿十六进制看见它时认得出是什么)。别把它「改进」成一道
    /// 一致性检查 —— 那会在钥匙串↔主密码切换的窗口里拒掉本来解得开的密文。
    pub fn open_local(&self, blob: &[u8]) -> Result<Vec<u8>, StoreError> {
        let (_, payload) = crate::secrets_file::parse(blob)?;
        crypto::decrypt(&self.key, payload)
    }

    /// F270:当前的密钥方案。云端备份要拿它的 salt 判断「这份是不是本机
    /// 当前主密码封的」(设计 D14 的清理判据)。
    pub fn scheme(&self) -> crate::secrets_file::Scheme {
        self.scheme
    }

    /// 设定或修改主密码(F71)。换新盐、重新派生、**立刻整文件重写**。
    ///
    /// 空密码不算密码:那会让「已设定」这个状态对应一个人人都能解开的库。
    ///
    /// **不动钥匙串条目**(设计 D6):删除是不可逆的,而它的存在完全无害
    /// (没有文件再引用它),留着还让「撤销主密码」有一条不必重新生成密钥的路。
    pub fn set_master_password(&mut self, password: &str) -> Result<(), StoreError> {
        self.sync_from_disk_if_untouched();
        if password.is_empty() {
            return Err(StoreError::Kdf("主密码不能为空".into()));
        }
        // **必须在换 key 之前解**:换完就再也解不开了。放在空密码检查之后,
        // 省掉一次注定作废的文件读。
        let carried = self.take_cloud_secret_plain();
        let params = crate::kdf::KdfParams::default();
        let salt = crate::kdf::random_salt();
        let key = crate::kdf::derive_key(password, &salt, params)?;
        self.key = key;
        self.scheme = crate::secrets_file::Scheme::Argon2id { params, salt };
        self.save()?;
        self.reseal_cloud_secrets(carried)
    }

    /// 撤销主密码,回到钥匙串方案(F71)。
    ///
    /// **先拿到钥匙串密钥再改自己的字段**(设计 D7):钥匙串不可用时报错并停在
    /// 主密码方案。反过来写的话,内存里的密钥换了、文件还是老的,下一次任何
    /// `save()` 都会用错的密钥重写整个 `secrets.enc` —— 所有凭据当场变成
    /// 永久解不开的字节。
    pub fn clear_master_password(
        &mut self,
        key_source: &dyn MasterKeySource,
    ) -> Result<(), StoreError> {
        self.sync_from_disk_if_untouched();
        // 同上:`key_source.load_or_create()` 失败时会带着 `?` 提前返回,
        // 那条路上 `carried` 直接被丢掉,本来也没东西要重封。
        let carried = self.take_cloud_secret_plain();
        let key = key_source.load_or_create()?;
        self.key = key;
        self.scheme = crate::secrets_file::Scheme::Keyring;
        self.save()?;
        self.reseal_cloud_secrets(carried)
    }

    /// F271/F283 / 设计 D12:密钥换了之后,把 `cloud.toml` 里的 SK 与备份口令
    /// 都用新密钥重封。
    ///
    /// **两个改密码的入口共用这一份。** 各写一遍的话 `clear_master_password`
    /// 那条迟早被漏掉,而漏掉的症状是:用户取消主密码之后云备份静默失效,
    /// 报错要等几十分钟后的一次定时上传才冒出来。
    ///
    /// 失败只报 `Err` **不回滚主密码**:主密码已经换好并落盘了,回滚意味着
    /// 再写一次文件,失败链条更长。云配置坏了是可修的(重填一次 AK/SK 或口令),
    /// 主密码写到一半不是。**错误一律包成 `CloudReseal`** —— 见那个变体上的
    /// 注释,调用方靠它把「密码没改成」和「密码改成了但云端密钥掉队」分开。
    fn reseal_cloud_secrets(&self, carried: CarriedCloudSecrets) -> Result<(), StoreError> {
        if carried.secret.is_none() && carried.passphrase.is_none() {
            return Ok(());
        }
        let mut cfg = crate::cloud::load(&self.dir);
        // **两条出口都要包成 `CloudReseal`**:到这一步主密码已经落盘了,
        // 往上抛一个裸的 `Io`/`CorruptSecrets` 会被调用方报成「主密码没能改成」,
        // 而那句话是错的 —— 密码改成了,掉队的是云端那把密钥。
        use base64::Engine as _;
        if let Some(plain) = carried.secret {
            let sealed = self
                .seal_local(&plain)
                .map_err(|e| StoreError::CloudReseal(e.to_string()))?;
            cfg.secret_sealed = base64::engine::general_purpose::STANDARD.encode(sealed);
        }
        if let Some(plain) = carried.passphrase {
            let sealed = self
                .seal_local(&plain)
                .map_err(|e| StoreError::CloudReseal(e.to_string()))?;
            cfg.passphrase_sealed = base64::engine::general_purpose::STANDARD.encode(sealed);
        }
        crate::cloud::save(&self.dir, &cfg).map_err(|e| StoreError::CloudReseal(e.to_string()))
    }

    /// 换密钥**之前**把 SK 与备份口令解出来。解不开(从没填过/文件坏了)
    /// 一律 `None` —— 那种情况下没有东西需要重封。
    fn take_cloud_secret_plain(&self) -> CarriedCloudSecrets {
        let cfg = crate::cloud::load(&self.dir);
        use base64::Engine as _;
        let secret = (!cfg.secret_sealed.is_empty())
            .then(|| {
                base64::engine::general_purpose::STANDARD
                    .decode(&cfg.secret_sealed)
                    .ok()
            })
            .flatten()
            .and_then(|blob| self.open_local(&blob).ok());
        let passphrase = (!cfg.passphrase_sealed.is_empty())
            .then(|| {
                base64::engine::general_purpose::STANDARD
                    .decode(&cfg.passphrase_sealed)
                    .ok()
            })
            .flatten()
            .and_then(|blob| self.open_local(&blob).ok());
        CarriedCloudSecrets { secret, passphrase }
    }

    pub fn list(&self) -> &[SessionRecord] {
        &self.sessions
    }

    pub fn get(&self, id: SessionId) -> Option<&SessionRecord> {
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn secret(&self, id: SessionId) -> Option<&SecretEntry> {
        self.secrets.get(&id.0.to_string())
    }

    /// 新增会话。id 取现有 max+1(空库从 1 起);modified_at 由调用方注入。
    pub fn add(&mut self, draft: SessionDraft, now_rfc3339: &str) -> SessionId {
        self.sync_from_disk_if_untouched();
        let id = SessionId(
            self.sessions
                .iter()
                .map(|s| s.id.0)
                .max()
                .map_or(1, |m| m + 1),
        );
        match draft.secret {
            Some(sec) => {
                self.secrets.insert(id.0.to_string(), sec);
            }
            None => {
                self.secrets.remove(&id.0.to_string());
            }
        }
        self.sessions.push(SessionRecord {
            id,
            modified_at: now_rfc3339.to_string(),
            identity: draft.identity,
            connection: draft.connection,
            auth: draft.auth,
            terminal: draft.terminal,
            appearance: draft.appearance,
            network: draft.network,
            automation: draft.automation,
            sftp: draft.sftp,
            last_connected_at: None,
            route_label: None,
            routes: Vec::new(),
        });
        id
    }

    /// 编辑现有会话:替换非敏感字段、重打时间戳、覆盖敏感部分。
    pub fn update(
        &mut self,
        id: SessionId,
        draft: SessionDraft,
        now_rfc3339: &str,
    ) -> Result<(), StoreError> {
        self.sync_from_disk_if_untouched();
        let rec = self
            .sessions
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or(StoreError::NotFound(id))?;
        rec.identity = draft.identity;
        rec.connection = draft.connection;
        rec.auth = draft.auth;
        rec.terminal = draft.terminal;
        rec.appearance = draft.appearance;
        rec.network = draft.network;
        rec.automation = draft.automation;
        // F189:**书签不跟着整份 draft 覆盖**。draft 里那份是「编辑器打开
        // 那一刻」的快照,而路径条上的 ☆(`add_bookmark`/`remove_bookmark`)
        // 是同一份数据的另一条写入口 —— 编辑器开着的时候收藏的目录,点一下
        // 「保存」就被那份旧快照顶掉了,而且没有任何提示。
        //
        // 编辑器里那张书签表要生效,走 `set_bookmarks`(只在用户真的动过
        // 它时才调,判据在 app 侧的 `is_dirty` 基线上)。
        let bookmarks = std::mem::take(&mut rec.sftp.bookmarks);
        let local_bookmarks = std::mem::take(&mut rec.sftp.local_bookmarks);
        rec.sftp = draft.sftp;
        rec.sftp.bookmarks = bookmarks;
        rec.sftp.local_bookmarks = local_bookmarks;
        rec.modified_at = now_rfc3339.to_string();
        match draft.secret {
            Some(sec) => {
                self.secrets.insert(id.0.to_string(), sec);
            }
            None => {
                self.secrets.remove(&id.0.to_string());
            }
        }
        Ok(())
    }

    /// F229:克隆一条会话。深拷贝**非敏感字段 + 密文**,落成一条新 id。
    ///
    /// 为什么必须在 store 层做:`EditorBuffer` 里的密码/口令/私钥恒为空
    /// (store 不回吐明文),UI 层「填一份草稿再保存」那条路走到
    /// `merge_secret(existing = None, ..)`,产出的是一份**没有凭据的会话**,
    /// 而且完全静默 —— 用户要等到点「连接」被要密码时才发现。
    ///
    /// `Auth::Ref(_)` 原样带过去:那是**引用**,复制凭据实体会让
    /// 「一份凭据多会话引用」(F74)当场失效。
    pub fn clone_session(
        &mut self,
        id: SessionId,
        now_rfc3339: &str,
    ) -> Result<SessionId, StoreError> {
        self.sync_from_disk_if_untouched();
        let src = self
            .sessions
            .iter()
            .find(|s| s.id == id)
            .ok_or(StoreError::NotFound(id))?;
        let mut rec = src.clone();
        let new_id = SessionId(
            self.sessions
                .iter()
                .map(|s| s.id.0)
                .max()
                .map_or(1, |m| m + 1),
        );
        let taken: Vec<&str> = self
            .sessions
            .iter()
            .map(|s| s.identity.name.as_str())
            .collect();
        rec.identity.name = clone_name(&rec.identity.name, &taken);
        rec.id = new_id;
        rec.modified_at = now_rfc3339.to_string();
        // F258:`last_connected_at` 是用量派生字段,记的是「这条身份最后连上
        // 的时刻」,不随身份一起复制 —— 否则一条从没连过的副本会凭空排进
        // 「最近连过」段。深拷贝(`src.clone()`)默认会把它带过来,必须显式清空。
        rec.last_connected_at = None;
        // 密文与非敏感部分**同进同出**。这里不 `{:?}` 打印它的任何一部分
        // (`SecretEntry` 连 Debug 都没 derive,正是为了防这个)。
        if let Some(sec) = self.secrets.get(&id.0.to_string()).cloned() {
            self.secrets.insert(new_id.0.to_string(), sec);
        }
        self.sessions.push(rec);
        Ok(new_id)
    }

    /// 删除会话,并**连带清除**其密文(守 id 完整性,见 spec §3.1)
    /// 与各项目里对它的引用(F221)。
    ///
    /// 摘引用但**不删项目**:哪怕节点摘空了,目录和 tmux 名也是用户手打的,
    /// 不能因为一次删会话就蒸发。空节点的项目在 UI 上是「无可用节点」态。
    pub fn delete(&mut self, id: SessionId) -> Result<(), StoreError> {
        self.sync_from_disk_if_untouched();
        let before = self.sessions.len();
        self.sessions.retain(|s| s.id != id);
        if self.sessions.len() == before {
            return Err(StoreError::NotFound(id));
        }
        self.secrets.remove(&id.0.to_string());
        for p in &mut self.projects {
            p.nodes.retain(|n| *n != id);
            if p.preferred == Some(id) {
                p.preferred = None;
            }
        }
        Ok(())
    }

    /// 只把会话挪到另一个分组(`None` = 未分组),别的字段一律不动。
    ///
    /// 不走 `update`:那个要一份完整 `SessionDraft`,而调用方(右键菜单)手上
    /// 只有一个 id。为改一个 `group_id` 去凭空重建 draft,漏填任何一个字段都是
    /// 静默把用户的配置改掉。
    ///
    /// **不重打 `modified_at`**:换分组是组织动作,不是内容变更;把它算成「修改」
    /// 会让按修改时间排序/审阅的人看到一堆没改过内容的会话浮到最前面。
    pub fn set_group(&mut self, id: SessionId, group: Option<GroupId>) -> Result<(), StoreError> {
        self.sync_from_disk_if_untouched();
        let rec = self
            .sessions
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or(StoreError::NotFound(id))?;
        rec.identity.group_id = group;
        Ok(())
    }

    /// F121:把一条会话挪到 `before` 之前(`None` = 末尾),顺带改组。
    ///
    /// 组内排序与跨组拖动**共用这一个入口** —— 拆成两个函数会让「跨组时位置
    /// 怎么算」有两份实现,而这两份必然分叉。
    ///
    /// `before` 指向的记录不存在时落到末尾而不是报错:UI 拿到 id 与松手之间
    /// 隔着若干帧,那条记录可能刚被删掉,这不是异常。
    ///
    /// **不重打 `modified_at`**:换位置是组织动作,不是内容变更(同 `set_group`)。
    pub fn move_session(
        &mut self,
        id: SessionId,
        group: Option<GroupId>,
        before: Option<SessionId>,
    ) -> Result<(), StoreError> {
        self.sync_from_disk_if_untouched();
        if before == Some(id) {
            return Ok(());
        }
        let from = self
            .sessions
            .iter()
            .position(|s| s.id == id)
            .ok_or(StoreError::NotFound(id))?;
        let mut rec = self.sessions.remove(from);
        rec.identity.group_id = group;
        // 下标必须在 `remove` **之后**再算:先算的话,目标在被拖走那条右边时
        // 会因为整体左移而差一位。
        let at = match before {
            Some(t) => self
                .sessions
                .iter()
                .position(|s| s.id == t)
                .unwrap_or(self.sessions.len()),
            None => self.sessions.len(),
        };
        self.sessions.insert(at, rec);
        Ok(())
    }

    /// F139:给一条会话加一个 SFTP 书签(文件面板路径条上的 ☆)。
    ///
    /// 不走 `update`:同 `set_group` 的理由 —— 调用方手上只有一个 id,为了改
    /// 一条书签去凭空重建整份 `SessionDraft`,漏填任何字段都是静默把用户的
    /// 配置改掉。
    ///
    /// **按 `path` 去重**:书签的身份就是路径(`remove_bookmark` 也按它匹配),
    /// 而路径条的 ★/☆ 靠「当前目录在不在列表里」现算 —— 存进两条同路径的
    /// 书签,用户点「取消收藏」会看起来点一次没反应。
    ///
    /// **不重打 `modified_at`**:收藏是浏览过程中的组织动作,不是配置内容变更。
    pub fn add_bookmark(
        &mut self,
        id: SessionId,
        mark: crate::sftp::Bookmark,
    ) -> Result<(), StoreError> {
        self.sync_from_disk_if_untouched();
        let rec = self
            .sessions
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or(StoreError::NotFound(id))?;
        push_deduped(&mut rec.sftp.bookmarks, mark);
        Ok(())
    }

    /// F139:取消收藏。按路径相等匹配 —— 书签的身份就是路径,名字可以重复
    /// 也可以为空。
    pub fn remove_bookmark(&mut self, id: SessionId, path: &str) -> Result<(), StoreError> {
        self.sync_from_disk_if_untouched();
        let rec = self
            .sessions
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or(StoreError::NotFound(id))?;
        rec.sftp.bookmarks.retain(|b| b.path != path);
        Ok(())
    }

    /// F189:把会话编辑器里那张书签表**整份**写回去。
    ///
    /// 与 `update` 分开,是因为两者的触发条件不同:`update` 是「点了保存」,
    /// 而这个是「点了保存**并且**真的动过书签表」。合在一起的话,任何一次
    /// 保存都会拿编辑器打开那一刻的快照覆盖掉路径条 ☆ 后来收藏的东西。
    ///
    /// **不重打 `modified_at`**:同 `add_bookmark`,收藏是组织动作。
    pub fn set_bookmarks(
        &mut self,
        id: SessionId,
        marks: Vec<crate::sftp::Bookmark>,
    ) -> Result<(), StoreError> {
        self.sync_from_disk_if_untouched();
        let rec = self
            .sessions
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or(StoreError::NotFound(id))?;
        rec.sftp.bookmarks = marks;
        Ok(())
    }

    /// F410:整份替换一条会话的线路列表(第 1 条写回 `connection`/`network`)。
    ///
    /// **校验先跑、通过了才写**。认证代理的约束按该会话所在分组的继承结果判。
    pub fn set_routes(
        &mut self,
        id: SessionId,
        routes: Vec<crate::route::Route>,
        now_rfc3339: &str,
    ) -> Result<(), StoreError> {
        self.sync_from_disk_if_untouched();
        let rec = self.get(id).ok_or(StoreError::NotFound(id))?;
        let group = rec
            .identity
            .group_id
            .and_then(|gid| self.groups.iter().find(|g| g.id == gid));
        crate::route::validate_routes(&routes, group).map_err(StoreError::Routes)?;
        let rec = self
            .sessions
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or(StoreError::NotFound(id))?;
        rec.set_routes(routes).map_err(StoreError::Routes)?;
        rec.modified_at = now_rfc3339.to_string();
        Ok(())
    }

    fn merge_tables(&self) -> crate::merge::Tables<'_> {
        crate::merge::Tables {
            sessions: &self.sessions,
            groups: &self.groups,
            tunnels: &self.tunnels,
            projects: &self.projects,
        }
    }

    /// F410:算出把 `absorb` 并进 `keep` 的结果,**不改库**。确认页用它。
    ///
    /// `fingerprint_of` 按 `(host, port)` 查主机指纹(调用方用
    /// `mullion_ssh::known_hosts::host_key_id` 拼键去查 `KnownHostsFile`)。
    pub fn preview_merge(
        &self,
        keep: SessionId,
        absorb: SessionId,
        fingerprint_of: &dyn Fn(&str, u16) -> Option<String>,
        now_rfc3339: &str,
    ) -> Result<crate::merge::MergePlan, crate::merge::MergeRefusal> {
        let secret_of = |id: SessionId| self.secret(id).cloned();
        crate::merge::plan(
            keep,
            absorb,
            &self.merge_tables(),
            &secret_of,
            fingerprint_of,
            now_rfc3339,
        )
    }

    /// F410:把 `absorb` 并进 `keep`。**不可逆**;只改内存,落盘仍由调用方 `save()`。
    ///
    /// 先重读盘上那份(F247)再**重新算一遍**,不复用预览时的结果 —— 预览到
    /// 确认之间别的实例可能改过库。返回实际执行的那份计划。
    ///
    /// 备份、「有连接在用」的判断、布局/历史文件里的引用,都是调用方(app,F414)
    /// 的事;这里只管 `sessions.toml` 与 `secrets.enc` 里的东西。
    pub fn merge_sessions(
        &mut self,
        keep: SessionId,
        absorb: SessionId,
        fingerprint_of: &dyn Fn(&str, u16) -> Option<String>,
        now_rfc3339: &str,
    ) -> Result<crate::merge::MergePlan, crate::merge::MergeRefusal> {
        self.sync_from_disk_if_untouched();
        let plan = self.preview_merge(keep, absorb, fingerprint_of, now_rfc3339)?;
        crate::merge::apply(
            &plan,
            &mut self.sessions,
            &mut self.groups,
            &mut self.tunnels,
            &mut self.projects,
        );
        // 密文:先删被并入方的键,再按合并结果覆盖保留方的键。
        self.secrets.remove(&absorb.0.to_string());
        match plan.merged_secret.clone() {
            Some(sec) => {
                self.secrets.insert(keep.0.to_string(), sec);
            }
            None => {
                self.secrets.remove(&keep.0.to_string());
            }
        }
        Ok(plan)
    }

    pub fn groups(&self) -> &[GroupRecord] {
        &self.groups
    }

    /// 取可变引用以编辑分组的非 id 字段(名称/标签/继承偏好)。
    ///
    /// **不要修改返回值的 `id` 字段**——那会产生重复 id,且让所有原本指向
    /// 旧 id 的会话 `group_id` 变成悬空引用(`resolve_for` 会静默按「无分组」
    /// 降级处理,不会报错提醒)。
    pub fn group_mut(&mut self, id: GroupId) -> Option<&mut GroupRecord> {
        self.sync_from_disk_if_untouched();
        self.groups.iter_mut().find(|g| g.id == id)
    }

    /// 新增分组。id 取现有 max+1(空库从 1 起)。
    ///
    /// **`GroupId` 会被复用,不是永不重现的稳定标识符**:分配基于*当前剩余*
    /// 记录的 max 计算,若删掉的恰好是当前最大 id,下一次分配会拿到刚删掉的
    /// 那个值(例如 `[1, 2]` 删 `2` 后再 `add_group` → 拿到 `2`;但 `[1, 2, 3]`
    /// 删中间的 `2` 后下一个是 `4`,不复用)。不要拿 `GroupId` 做撤销栈、
    /// 外部持久引用等需要「旧 id 永不重现」语义的用途。
    pub fn add_group(&mut self, name: String) -> GroupId {
        self.sync_from_disk_if_untouched();
        let id = GroupId(
            self.groups
                .iter()
                .map(|g| g.id.0)
                .max()
                .map_or(1, |m| m + 1),
        );
        self.groups.push(GroupRecord {
            id,
            name,
            tags: Vec::new(),
            terminal: TerminalPrefs::default(),
            appearance: AppearancePrefs::default(),
            network: crate::network::NetworkPrefs::default(),
            automation: crate::automation::AutomationPrefs::default(),
        });
        id
    }

    /// 删除分组。归属该组的会话**不删除**,只把 `group_id` 置 `None`
    /// ——分组是组织手段,不是会话的所有者。
    pub fn delete_group(&mut self, id: GroupId) -> Result<(), StoreError> {
        self.sync_from_disk_if_untouched();
        let before = self.groups.len();
        self.groups.retain(|g| g.id != id);
        if self.groups.len() == before {
            return Err(StoreError::GroupNotFound(id));
        }
        for s in &mut self.sessions {
            if s.identity.group_id == Some(id) {
                s.identity.group_id = None;
            }
        }
        Ok(())
    }

    // ---- F221 项目 ------------------------------------------------------

    pub fn projects(&self) -> &[crate::project::ProjectRecord] {
        &self.projects
    }

    /// 新建项目。id 取现有 max+1(空库从 1 起),与 `add_group` 同一姿态
    /// (含 id 会被复用那条告诫)。
    ///
    /// **不收节点**:刚建的项目还没挂路线,`nodes` 空、`preferred` 为 `None`
    /// 是合法的「无可用节点」态。挂路线走 [`Self::set_project_nodes`]。
    ///
    /// 名字撞车由调用方先过 [`crate::project::validate`] —— 这里不校验,
    /// 因为「新建」在 UI 上是先给一个默认名再让用户改,建的那一刻撞车很正常。
    pub fn add_project(
        &mut self,
        name: String,
        dir: String,
        now_rfc3339: &str,
    ) -> crate::project::ProjectId {
        self.sync_from_disk_if_untouched();
        let id = crate::project::ProjectId(
            self.projects
                .iter()
                .map(|p| p.id.0)
                .max()
                .map_or(1, |m| m + 1),
        );
        self.projects.push(crate::project::ProjectRecord {
            id,
            name,
            note: String::new(),
            nodes: Vec::new(),
            preferred: None,
            dir,
            tmux_name: None,
            created_at: now_rfc3339.to_string(),
            last_accessed_at: None,
            archived_at: None,
            memos: Vec::new(),
            icon: None,
        });
        id
    }

    /// 整份替换一个项目。**校验先跑、通过了才写** —— 半途改一半再报错的话,
    /// 用户看到「保存失败」而配置已经变了一部分。
    ///
    /// `draft.id` 被忽略,以参数 `id` 为准(否则改 id 会产生重复主键)。
    pub fn update_project(
        &mut self,
        id: crate::project::ProjectId,
        draft: crate::project::ProjectRecord,
    ) -> Result<(), crate::project::ProjectIssue> {
        self.sync_from_disk_if_untouched();
        let next = crate::project::ProjectRecord { id, ..draft };
        crate::project::validate(&next, &self.projects, &self.sessions)?;
        if let Some(slot) = self.projects.iter_mut().find(|p| p.id == id) {
            *slot = next;
        }
        Ok(())
    }

    /// 只改节点列表与首选节点,别的字段一律不动(同 `set_group` 的理由:
    /// 为改两个字段去凭空重建整份记录,漏填任何一个都是静默改掉用户的配置)。
    pub fn set_project_nodes(
        &mut self,
        id: crate::project::ProjectId,
        nodes: Vec<SessionId>,
        preferred: Option<SessionId>,
    ) -> Result<(), crate::project::ProjectIssue> {
        self.sync_from_disk_if_untouched();
        let Some(cur) = self.projects.iter().find(|p| p.id == id) else {
            return Ok(());
        };
        let next = crate::project::ProjectRecord {
            nodes,
            preferred,
            ..cur.clone()
        };
        crate::project::validate(&next, &self.projects, &self.sessions)?;
        if let Some(slot) = self.projects.iter_mut().find(|p| p.id == id) {
            *slot = next;
        }
        Ok(())
    }

    /// F224:记一笔访问时间。`now` 由调用方给(store 不持有时钟)。
    ///
    /// **只改这一个字段**,且不跑 `validate` —— 记一笔访问不该因为库里
    /// 别处有个撞名的老项目就失败;真要拦,拦在保存那一刻,不是这里。
    ///
    /// 调用时机见 `app::project::newly_entered`:**跃迁触发**。照字面
    /// 「命中就记」会变成每几秒往 `sessions.toml` 写一次盘。
    pub fn touch_project_accessed(&mut self, id: crate::project::ProjectId, now: &str) {
        self.sync_from_disk_if_untouched();
        if let Some(slot) = self.projects.iter_mut().find(|p| p.id == id) {
            slot.last_accessed_at = Some(now.to_string());
        }
    }

    /// F258:记一笔「这条会话连上了」。`now` 由调用方给(store 不持有时钟)。
    ///
    /// **只改这一个字段、不跑校验、不碰 `modified_at`** —— 碰了的话
    /// 「上次编辑」会被每次连接刷掉,而会话管理器右栏拿它当「这条改过没」的依据。
    ///
    /// 调用时机见 `app::accept_connect_ok`(Task 9):**只有 `DialTicket.user_initiated`
    /// 为真的那次拨号**才记。
    pub fn touch_session_connected(&mut self, id: SessionId, now: &str) {
        self.sync_from_disk_if_untouched();
        if let Some(slot) = self.sessions.iter_mut().find(|s| s.id == id) {
            slot.last_connected_at = Some(now.to_string());
        }
    }

    /// F257:归档 / 取消归档。`now` 由调用方给(store 不持有时钟)。
    ///
    /// **只改这一个字段,且不跑 `validate`** —— 同 `touch_project_accessed`:
    /// 收起一个项目不该因为库里别处有个撞名的老项目就失败。
    ///
    /// 取消归档传 `false`,把值置回 `None` 而不是写一个空串 —— 判据是
    /// `is_none()`,写成 `Some("")` 会被当成"还在归档"。字段上的
    /// `skip_serializing_if` 只是显式声明这份意图的保险,不是"不写空串"
    /// 这件事成立的原因。
    pub fn set_project_archived(
        &mut self,
        id: crate::project::ProjectId,
        archived: bool,
        now: &str,
    ) {
        self.sync_from_disk_if_untouched();
        if let Some(slot) = self.projects.iter_mut().find(|p| p.id == id) {
            slot.archived_at = archived.then(|| now.to_string());
        }
    }

    /// F367:追加一条备忘。字段级写入,同 `set_project_archived` 不过整份校验。
    pub fn add_project_memo(&mut self, id: crate::project::ProjectId, text: String, now: &str) {
        self.sync_from_disk_if_untouched();
        if let Some(slot) = self.projects.iter_mut().find(|p| p.id == id) {
            slot.memos.push(crate::project::Memo {
                text,
                created_at: now.to_string(),
            });
        }
    }

    /// F367:删一条备忘。按 `text + created_at` 全等匹配、只删第一条 —— 下标
    /// 靠不住(浮层拿的是快照,磁盘那份可能刚被另一个实例改过)。
    pub fn remove_project_memo(
        &mut self,
        id: crate::project::ProjectId,
        memo: &crate::project::Memo,
    ) {
        self.sync_from_disk_if_untouched();
        if let Some(slot) = self.projects.iter_mut().find(|p| p.id == id) {
            if let Some(i) = slot.memos.iter().position(|m| m == memo) {
                slot.memos.remove(i);
            }
        }
    }

    /// F384:改一条备忘的正文。匹配规则同 [`Self::remove_project_memo`]
    /// (`text + created_at` 全等、第一条);`created_at` 不动,排序随之不变。
    /// 找不到原条(别的实例刚删了 / 刚改了)返回 `false` 且什么都不写 ——
    /// 调用方报错,**不许**退化成新增一条把它复活。
    pub fn edit_project_memo(
        &mut self,
        id: crate::project::ProjectId,
        old: &crate::project::Memo,
        text: String,
    ) -> bool {
        self.sync_from_disk_if_untouched();
        let Some(slot) = self.projects.iter_mut().find(|p| p.id == id) else {
            return false;
        };
        match slot.memos.iter_mut().find(|m| *m == old) {
            Some(m) => {
                m.text = text;
                true
            }
            None => false,
        }
    }

    /// F367:整段替换项目备注(note)。
    pub fn set_project_note(&mut self, id: crate::project::ProjectId, note: String) {
        self.sync_from_disk_if_untouched();
        if let Some(slot) = self.projects.iter_mut().find(|p| p.id == id) {
            slot.note = note;
        }
    }

    pub fn delete_project(&mut self, id: crate::project::ProjectId) -> Result<(), StoreError> {
        self.sync_from_disk_if_untouched();
        self.projects.retain(|p| p.id != id);
        Ok(())
    }

    // ---- F74 凭据实体 --------------------------------------------------

    pub fn credentials(&self) -> &[CredentialRecord] {
        &self.credentials
    }

    pub fn credential(&self, id: CredentialId) -> Option<&CredentialRecord> {
        self.credentials.iter().find(|c| c.id == id)
    }

    /// 凭据自己的密文(密码 / 私钥正文 / 私钥口令)。
    ///
    /// **不含代理口令**:那是会话的东西,不是身份的东西(设计 D4)。
    pub fn credential_secret(&self, id: CredentialId) -> Option<&SecretEntry> {
        self.secrets.get(&cred_key(id))
    }

    /// 找一条与 (user, kind, secret) 全等的已有凭据,供「由会话生成凭据」去重(F325)。
    /// 比较 `password`/`passphrase`/`private_key` 三项,**不比 `proxy_password`**
    /// (它是会话的东西,不是身份的东西,设计 D4;`credential_secret` 的文档同一条)。
    /// 多条命中取 id 最小的,结果稳定。
    ///
    /// **不重读盘**(`&self`):扫的是内存里那份表,多开时可能是陈旧的。
    /// 要「查重后再新建」请用 [`Vault::add_credential_dedup`] —— 它在同一次
    /// 重读之后做查找与写入。
    pub fn find_credential_matching(
        &self,
        user: &str,
        kind: &crate::model::AuthKind,
        secret: &SecretEntry,
    ) -> Option<CredentialId> {
        let empty = SecretEntry::default();
        self.credentials
            .iter()
            .filter(|c| c.user == user && &c.kind == kind)
            .filter(|c| {
                let s = self.credential_secret(c.id).unwrap_or(&empty);
                s.password == secret.password
                    && s.passphrase == secret.passphrase
                    && s.private_key == secret.private_key
            })
            .map(|c| c.id)
            .min()
    }

    /// F325:查重后新增。返回 `(凭据 id, 是否复用了已有的)`。
    ///
    /// 先按 F189 的规矩重读盘,**再**按 `draft` 的用户名 + 认证方式 + 密文找
    /// 全等的已有凭据(同 [`Vault::find_credential_matching`]),命中就直接返回
    /// 它的 id、什么都不写;没命中才新增。查找必须跑在重读之后:多开时另一个
    /// 实例刚存下的同一份凭据只在盘上,对着内存里的陈旧表查会判「没有」,
    /// 随后 `add_credential` 内部重读再追加一条 —— 一模一样的两条。
    pub fn add_credential_dedup(&mut self, draft: CredentialDraft) -> (CredentialId, bool) {
        self.sync_from_disk_if_untouched();
        let empty = SecretEntry::default();
        let secret = draft.secret.as_ref().unwrap_or(&empty);
        if let Some(id) = self.find_credential_matching(&draft.user, &draft.kind, secret) {
            return (id, true);
        }
        (self.add_credential(draft), false)
    }

    /// 新增凭据。id 取现有 max+1(空库从 1 起),**与会话/隧道号池互不影响**。
    pub fn add_credential(&mut self, draft: CredentialDraft) -> CredentialId {
        self.sync_from_disk_if_untouched();
        let id = CredentialId(
            self.credentials
                .iter()
                .map(|c| c.id.0)
                .max()
                .map_or(1, |m| m + 1),
        );
        self.put_credential_secret(id, draft.secret);
        self.credentials.push(CredentialRecord {
            id,
            name: draft.name,
            user: draft.user,
            kind: draft.kind,
        });
        id
    }

    pub fn update_credential(
        &mut self,
        id: CredentialId,
        draft: CredentialDraft,
    ) -> Result<(), StoreError> {
        self.sync_from_disk_if_untouched();
        let rec = self
            .credentials
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or(StoreError::CredentialNotFound(id))?;
        rec.name = draft.name;
        rec.user = draft.user;
        rec.kind = draft.kind;
        self.put_credential_secret(id, draft.secret);
        Ok(())
    }

    /// 删除凭据。**被引用时硬失败并带上引用者**(设计 D7)。
    ///
    /// 不学分组的「删了就把引用置空」:分组是组织手段,丢了不影响能不能连;
    /// 凭据是身份,悄悄解绑等于把一堆会话变成连不上的废配置,而用户要到
    /// 下次连接时才发现。
    pub fn delete_credential(&mut self, id: CredentialId) -> Result<(), StoreError> {
        self.sync_from_disk_if_untouched();
        if self.credential(id).is_none() {
            return Err(StoreError::CredentialNotFound(id));
        }
        let users = self.sessions_using(id);
        if !users.is_empty() {
            return Err(StoreError::CredentialInUse(users));
        }
        self.credentials.retain(|c| c.id != id);
        self.secrets.remove(&cred_key(id));
        Ok(())
    }

    /// 引用了这份凭据的会话(按 id 升序,UI 直接拿去列「先解绑这几条」)。
    pub fn sessions_using(&self, id: CredentialId) -> Vec<SessionId> {
        let mut v: Vec<SessionId> = self
            .sessions
            .iter()
            .filter(|s| s.auth.credential_id() == Some(id))
            .map(|s| s.id)
            .collect();
        v.sort_unstable();
        v
    }

    fn put_credential_secret(&mut self, id: CredentialId, secret: Option<SecretEntry>) {
        match secret {
            Some(sec) => {
                self.secrets.insert(cred_key(id), sec);
            }
            None => {
                self.secrets.remove(&cred_key(id));
            }
        }
    }

    /// 解析一条会话的认证:本会话独有就用它自己的,引用共享凭据就查凭据表。
    pub fn resolve_auth(&self, rec: &SessionRecord) -> Result<ResolvedAuth, StoreError> {
        self.resolve_auth_of(&rec.auth, self.secret(rec.id))
    }

    /// `resolve_auth` 的参数化内核:直接吃一份 `Auth` + 「本会话独有」时该用的
    /// 密文,不要求它已经入库 —— F92「测试连接」解析的是**尚未保存的草稿**,
    /// 草稿没有 id,查不到自己的密文(与 `resolve_layer` /
    /// `expand_jump_chain_of` 同一个模式)。
    ///
    /// 两条路径共用这一个内核,否则迟早出现「拨测通过、保存后连不上」。
    ///
    /// 悬空引用**硬失败**(设计 D6):不回落到 agent、不回落到空口令、
    /// 不回落到任何别的身份。
    pub fn resolve_auth_of(
        &self,
        auth: &Auth,
        inline_secret: Option<&SecretEntry>,
    ) -> Result<ResolvedAuth, StoreError> {
        match auth {
            Auth::Inline(i) => Ok(ResolvedAuth {
                user: i.user.clone(),
                kind: i.kind.clone(),
                secret: inline_secret.cloned(),
            }),
            Auth::Ref(id) => {
                let c = self
                    .credential(*id)
                    .ok_or(StoreError::DanglingCredential(*id))?;
                Ok(ResolvedAuth {
                    user: c.user.clone(),
                    kind: c.kind.clone(),
                    secret: self.credential_secret(*id).cloned(),
                })
            }
        }
    }

    pub fn tunnels(&self) -> &[TunnelRecord] {
        &self.tunnels
    }

    pub fn tunnel(&self, id: TunnelId) -> Option<&TunnelRecord> {
        self.tunnels.iter().find(|t| t.id == id)
    }

    /// 新增隧道。id 取现有 max+1(空库从 1 起),**与会话号池互不影响**。
    ///
    /// 与 `add` 不同,这里不碰 `secrets`:隧道没有自己的凭据(设计 D2)。
    /// 也不注入 `modified_at` —— 隧道不进「按修改时间排序」的视图,
    /// 存一个没人读的时间戳只会让人以为它有语义。
    pub fn add_tunnel(&mut self, draft: TunnelDraft) -> TunnelId {
        self.sync_from_disk_if_untouched();
        let id = TunnelId(
            self.tunnels
                .iter()
                .map(|t| t.id.0)
                .max()
                .map_or(1, |m| m + 1),
        );
        self.tunnels.push(TunnelRecord {
            id,
            session_id: draft.session_id,
            listen_port: draft.listen_port,
            name: draft.name,
            note: draft.note,
            autostart: draft.autostart,
            kind: draft.kind,
        });
        id
    }

    pub fn update_tunnel(&mut self, id: TunnelId, draft: TunnelDraft) -> Result<(), StoreError> {
        self.sync_from_disk_if_untouched();
        let rec = self
            .tunnels
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or(StoreError::TunnelNotFound(id))?;
        rec.session_id = draft.session_id;
        rec.listen_port = draft.listen_port;
        rec.name = draft.name;
        rec.note = draft.note;
        rec.autostart = draft.autostart;
        rec.kind = draft.kind;
        Ok(())
    }

    /// F268:克隆一条隧道。整条深拷贝,只换 id 与名字,并关掉自动启动(F370)。
    ///
    /// **端口原样带过去**,不自动 +1:同端口只在两条都自动启动时才拦(F370),
    /// 而「克隆一条再改端口」恰恰是用户要走的路 ——
    /// 悄悄替他挑一个端口,他反而要先发现被改了才能改回来。
    ///
    /// 没起名的隧道,副本**也没名字**:给它塞一个「 的副本」既难看又凭空
    /// 造出一个用户没写过的名字,而列表行本来就会用转发串兜底。
    pub fn clone_tunnel(&mut self, id: TunnelId) -> Result<TunnelId, StoreError> {
        self.sync_from_disk_if_untouched();
        let src = self
            .tunnels
            .iter()
            .find(|t| t.id == id)
            .ok_or(StoreError::TunnelNotFound(id))?;
        let mut rec = src.clone();
        // F370:副本不自动启动 —— 否则两条自动启动同端口,开机查重被绕过。
        rec.autostart = false;
        rec.id = TunnelId(
            self.tunnels
                .iter()
                .map(|t| t.id.0)
                .max()
                .map_or(1, |m| m + 1),
        );
        if !rec.name.is_empty() {
            let taken: Vec<&str> = self.tunnels.iter().map(|t| t.name.as_str()).collect();
            rec.name = clone_name(&rec.name, &taken);
        }
        let new_id = rec.id;
        self.tunnels.push(rec);
        Ok(new_id)
    }

    pub fn delete_tunnel(&mut self, id: TunnelId) -> Result<(), StoreError> {
        self.sync_from_disk_if_untouched();
        let before = self.tunnels.len();
        self.tunnels.retain(|t| t.id != id);
        if self.tunnels.len() == before {
            return Err(StoreError::TunnelNotFound(id));
        }
        Ok(())
    }

    /// 沿 `[会话, 分组]` 层序解析出最终配置。
    ///
    /// 结果应由调用方缓存,**不要在渲染热路径 / 每帧里重新调用**(本项目陷阱 T3:
    /// 喂数据和重绘没解耦 → 每秒几千次重绘,GPU 空转、风扇起飞)。
    ///
    /// 若会话的 `group_id` 指向一个已不存在的分组(悬空引用,例如分组被删除
    /// 后会话记录未同步、或数据被手改),本函数**不报错、不 panic**,而是静默
    /// 按「无分组」处理,回落到内置默认值——分组数据的问题不该拖垮会话本身。
    /// 本 crate 不接 `log`,排查这类问题目前唯一的线索就是这段文档。
    pub fn resolve_for(&self, id: SessionId) -> Result<crate::inherit::ResolvedConfig, StoreError> {
        let s = self.get(id).ok_or(StoreError::NotFound(id))?;
        Ok(self.resolve_layer(s, s.identity.group_id))
    }

    /// `resolve_for` 的参数化内核:直接吃一层 prefs + 它所属的分组 id,
    /// 不要求该层已经入库 —— F92「测试连接」解析的是尚未保存的草稿。
    /// 悬空 `group_id` 的静默降级语义与 `resolve_for` 完全一致(见上)。
    pub fn resolve_layer(
        &self,
        layer: &dyn crate::inherit::PrefsLayer,
        group_id: Option<crate::model::GroupId>,
    ) -> crate::inherit::ResolvedConfig {
        match group_id.and_then(|gid| self.groups.iter().find(|g| g.id == gid)) {
            Some(g) => crate::inherit::resolve(&[layer, g]),
            None => crate::inherit::resolve(&[layer]),
        }
    }

    /// 展开一条会话的完整跳板链(F5)。返回按拨号顺序排列的**跳板会话记录**。
    ///
    /// 返回记录而非 id:调用方(app)接下来要拿每一跳的 host/user/认证去物化 `Hop`,
    /// 让它再查一遍索引没有意义。
    pub fn expand_jump_chain(&self, id: SessionId) -> Result<Vec<SessionRecord>, StoreError> {
        let (sessions, groups) = self.jump_index();
        if !sessions.contains_key(&id) {
            return Err(StoreError::NotFound(id));
        }
        let ids = crate::jump::expand_chain(id, &sessions, &groups)?;
        Ok(ids.into_iter().map(|i| sessions[&i].clone()).collect())
    }

    /// `expand_jump_chain` 的参数化内核:直接吃一条跳板链(通常来自
    /// `resolve_layer(..).jump`),发起方不必已入库 —— F92 拨的是草稿。
    pub fn expand_jump_chain_of(
        &self,
        chain: &[crate::network::JumpRef],
    ) -> Result<Vec<SessionRecord>, StoreError> {
        let (sessions, groups) = self.jump_index();
        let ids = crate::jump::expand_chain_of(chain, &sessions, &groups)?;
        Ok(ids.into_iter().map(|i| sessions[&i].clone()).collect())
    }

    /// F411:设备每条线路生效的代理与跳板链,按用户顺序。**跳板链逐条线路解析**:
    /// 一条线路的跳板悬空/成环只让那一条 `Err`,其余照常可拨。
    ///
    /// 第 1 条与 [`Self::resolve_for`] + [`Self::expand_jump_chain`] 的结果相同
    /// (守护 `the_first_route_path_matches_the_legacy_resolution`)。
    pub fn route_paths(&self, id: SessionId) -> Result<Vec<RoutePath>, StoreError> {
        let rec = self.get(id).ok_or(StoreError::NotFound(id))?;
        let group = rec
            .identity
            .group_id
            .and_then(|gid| self.groups.iter().find(|g| g.id == gid));
        let (sessions, groups) = self.jump_index();
        Ok(rec
            .all_routes()
            .into_iter()
            .map(|r| {
                let (proxy, chain) = crate::route::effective_network(&r, group);
                let jumps = crate::jump::expand_for_route(id, &chain, &sessions, &groups)
                    .map(|ids| ids.into_iter().map(|i| sessions[&i].clone()).collect());
                let label = crate::route::display_label(&r, &chain, proxy.as_ref(), |s| {
                    sessions.get(&s).map(|x| x.identity.name.clone())
                });
                RoutePath {
                    label,
                    host: r.host,
                    port: r.port,
                    proxy,
                    jumps,
                }
            })
            .collect())
    }

    /// 建两张全量索引。展开跳板要读每个跳板会话自身(含继承)的链,
    /// 只传目标那一条不够。
    fn jump_index(
        &self,
    ) -> (
        std::collections::BTreeMap<SessionId, SessionRecord>,
        std::collections::BTreeMap<crate::model::GroupId, crate::group::GroupRecord>,
    ) {
        (
            self.list().iter().map(|r| (r.id, r.clone())).collect(),
            self.groups().iter().map(|g| (g.id, g.clone())).collect(),
        )
    }

    #[cfg(test)]
    pub(crate) fn secrets_keys_for_test(&self) -> Vec<String> {
        self.secrets.keys().cloned().collect()
    }
}

/// F411:一条线路解析后的样子。app/ffi 拿它物化 `SshConfig`。
/// 不 derive `Clone`:`StoreError` 不是 `Clone`。
#[derive(Debug)]
pub struct RoutePath {
    pub label: String,
    pub host: String,
    pub port: u16,
    /// 生效的代理(线路自己的,否则分组的)。
    pub proxy: Option<crate::network::ProxyChoice>,
    /// 按拨号顺序的跳板记录。跳板用**它自己的第 1 条线路**(D8)。
    pub jumps: Result<Vec<SessionRecord>, StoreError>,
}

/// `load_sessions` 的产物。
struct Loaded {
    groups: Vec<GroupRecord>,
    sessions: Vec<SessionRecord>,
    tunnels: Vec<TunnelRecord>,
    credentials: Vec<CredentialRecord>,
    projects: Vec<crate::project::ProjectRecord>,
    /// 版本落后、已就地升级 → 必须立刻 `save()` 写回,否则下次打开重复迁移
    /// 并覆盖掉备份。
    migrated: bool,
    /// v<5 文件里的「会话 id → 私钥路径」。私钥内容的导入必须在
    /// `Vault::open` 里做 —— 那里才同时拿得到 `secrets`(本函数够不着)。
    legacy_key_paths: BTreeMap<SessionId, PathBuf>,
}

/// 读 `sessions.toml` 并按 schema 版本决定:直读 / 迁移 / 拒绝。
/// 文件不存在时返回空库、`migrated=false`。
fn load_sessions(sessions_path: &Path) -> Result<Loaded, StoreError> {
    if !sessions_path.exists() {
        return Ok(Loaded {
            groups: Vec::new(),
            sessions: Vec::new(),
            tunnels: Vec::new(),
            credentials: Vec::new(),
            projects: Vec::new(),
            migrated: false,
            legacy_key_paths: BTreeMap::new(),
        });
    }
    let text = fs::read_to_string(sessions_path)?;
    let probe: SchemaProbe = toml::from_str(&text)?;
    if probe.schema_version > CURRENT_SCHEMA {
        // 更新版客户端写的文件。宁可打不开,也不能按旧结构解析后
        // 用 save() 把新字段整体抹掉。
        return Err(StoreError::UnsupportedSchema(probe.schema_version));
    }
    if probe.schema_version < CURRENT_SCHEMA {
        // 升级前留备份:这是唯一会改写用户既有数据的地方。
        // 备份必须在解析/迁移之前做 —— 失败时用户手里还得有一份原始数据。
        // 会覆盖用户目录里可能已存在的旧 .bak(上次迁移失败重试留下的);
        // 刻意接受,因为两者同源于当前这份文件,覆盖是幂等的。
        fs::copy(sessions_path, sessions_path.with_extension("toml.bak"))?;
        // 私钥路径必须在**这里**从原始文本里挑出来:解析成 v5 的 `AuthKind`
        // 之后 `path` 已经被 serde 当未知字段丢掉了,再也捞不回来。
        let legacy_key_paths = crate::migrate::legacy_key_paths(&text);
        let file = if probe.schema_version <= 1 {
            // 真 v1:扁平结构,必须先经 migrate_v1 转成分节结构。
            // migrate_v1 已产出语义正确的 StoreError::Migration,直接 `?` 透传,
            // 不再在这里额外包一层 —— 避免文案被二次格式化后自相矛盾。
            migrate_v1(&text)?
        } else {
            // v2~v4:结构已经和当前一致(分节嵌套),只是版本号落后 ——
            // 新分节(如 network)全带 serde(default) 能直接补齐,
            // 绝不能走 migrate_v1(它只认 v1 的扁平结构,喂 v2 会解析失败)。
            toml::from_str::<SessionsFile>(&text)?
        };
        Ok(Loaded {
            groups: file.group,
            sessions: file.session,
            tunnels: file.tunnel,
            credentials: file.credential,
            projects: file.project,
            migrated: true,
            legacy_key_paths,
        })
    } else {
        let file: SessionsFile = toml::from_str(&text)?;
        Ok(Loaded {
            groups: file.group,
            sessions: file.session,
            tunnels: file.tunnel,
            credentials: file.credential,
            projects: file.project,
            migrated: false,
            legacy_key_paths: BTreeMap::new(),
        })
    }
}

/// 按文件声明的方案 + 调用方给的开锁方式,算出主密钥(F71)。
///
/// 两种**不匹配**各有专门的错误,不许混成一个「解密失败」:
/// - 文件要密码、调用方只给了钥匙串 → `PasswordRequired`(app 据此弹解锁框)
/// - 文件不要密码、调用方却给了密码 → `WrongPassword`(这是调用方搞错了对象,
///   拿密码去派生只会得到一把解不开这个文件的钥匙,提前说清楚)
fn derive_for(
    scheme: &crate::secrets_file::Scheme,
    unlock: &Unlock<'_>,
) -> Result<[u8; 32], StoreError> {
    match (scheme, unlock) {
        (crate::secrets_file::Scheme::Keyring, Unlock::Keyring(src)) => src.load_or_create(),
        (crate::secrets_file::Scheme::Keyring, Unlock::Password(_)) => {
            Err(StoreError::WrongPassword)
        }
        (crate::secrets_file::Scheme::Argon2id { .. }, Unlock::Keyring(_)) => {
            Err(StoreError::PasswordRequired)
        }
        (crate::secrets_file::Scheme::Argon2id { params, salt }, Unlock::Password(pw)) => {
            crate::kdf::derive_key(pw, salt, *params)
        }
    }
}

/// tmp + rename 原子写:防写到一半崩溃导致两文件 desync。
/// `known_hosts` 模块复用同一实现,故 `pub(crate)`。
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// F139/F154:书签入列表的去重。**按 `path`** —— 书签的身份就是路径,名字
/// 可以重复也可以为空。留先来的那条,不拿后来的覆盖。
///
/// 远端与本地两份列表共用这一条:分叉的话,一边改了去重判据另一边不改,
/// 症状是某一栏点「取消收藏」看起来没反应。
///
/// F187 之后 `settings.rs` 里那份全局本地书签也用它 —— 同上,判据只能有一条。
/// F229:给克隆出来的会话起名。撞名就往后编号 ——「prod 的副本」「prod 的副本 2」…
///
/// 纯函数:去重是这里唯一容易写错的地方,而它跟磁盘、时钟、加密都无关。
/// 连克隆两次撞出两行同名会话的话,用户在列表里没有任何办法分辨。
fn clone_name(base: &str, taken: &[&str]) -> String {
    let first = format!("{base} 的副本");
    if !taken.contains(&first.as_str()) {
        return first;
    }
    // 从 2 起编号。上限只是防呆:名字撞到 u32 上限说明调用方在死循环。
    for n in 2..u32::MAX {
        let candidate = format!("{base} 的副本 {n}");
        if !taken.contains(&candidate.as_str()) {
            return candidate;
        }
    }
    first
}

pub(crate) fn push_deduped(list: &mut Vec<crate::sftp::Bookmark>, mark: crate::sftp::Bookmark) {
    if !list.iter().any(|b| b.path == mark.path) {
        list.push(mark);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::master_key::InMemoryKey;
    use crate::model::{AuthKind, Protocol, SecretEntry, SessionId};

    fn key() -> InMemoryKey {
        InMemoryKey([5u8; 32])
    }

    /// 云端备份要把整包用**当前 vault 的密钥**封起来(设计 D5)。
    ///
    /// 封出来的字节必须带 `secrets_file` 的文件头(salt + KDF 参数),因为另一台
    /// 机器只有主密码,盐得从包里读回来 —— 盐不随包走的话,对面拿主密码派生出
    /// 的是另一把钥匙,症状是「主密码明明没错却解不开」。
    #[test]
    fn a_blob_sealed_with_the_master_key_carries_the_salt_so_another_machine_can_open_it() {
        let dir = tempfile::tempdir().expect("临时目录");
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).expect("开库");
        v.set_master_password("hunter2").expect("设主密码");

        let blob = v.seal_with_master(b"payload").expect("封装");
        let (scheme, _) = crate::secrets_file::parse(&blob).expect("解析头");
        assert!(
            scheme.has_password(),
            "封出来的东西没有口令头 —— 换台机器就解不开了"
        );

        // 「另一台机器」= 只有主密码,没有本机钥匙串。
        let crate::secrets_file::Scheme::Argon2id { params, salt } = scheme else {
            unreachable!()
        };
        let derived = crate::kdf::derive_key("hunter2", &salt, params).expect("派生");
        let payload = crate::secrets_file::parse(&blob).unwrap().1;
        assert_eq!(
            crate::crypto::decrypt(&derived, payload).expect("解密"),
            b"payload"
        );
    }

    /// 没设主密码时**拒绝封装**,不是照封(设计 D6)。
    ///
    /// 钥匙串方案下 `key` 来自本机钥匙串,封出来的东西换台机器一个字都解不开 ——
    /// 而云备份的主场景恰恰是「换新电脑」。照封的后果是用户以为自己有备份,
    /// 直到真的换机那天才发现,且那时候旧机器可能已经不在了。
    #[test]
    fn sealing_is_refused_without_a_master_password_because_the_keyring_key_cannot_travel() {
        let dir = tempfile::tempdir().expect("临时目录");
        let v = Vault::open(dir.path().to_path_buf(), &key()).expect("开库");
        assert!(
            matches!(v.seal_with_master(b"x"), Err(StoreError::NoMasterPassword)),
            "钥匙串方案下必须拒绝封装"
        );
    }

    #[test]
    fn a_blob_sealed_with_the_master_key_round_trips_locally() {
        let dir = tempfile::tempdir().expect("临时目录");
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).expect("开库");
        v.set_master_password("hunter2").expect("设主密码");
        let blob = v.seal_with_master(b"round trip").expect("封装");
        assert_eq!(v.open_with_master(&blob).expect("解开"), b"round trip");
    }

    /// `scheme()` 报的必须是**当前**的密钥方案(设计 D14 的清理判据靠它)。
    ///
    /// 上面三条都绕开了这个 getter、自己拿 `secrets_file::parse` 解文件头,
    /// 所以把它改成恒返回 `Keyring` 也照样全绿 —— 复核时实测过这条变异能活。
    ///
    /// 自证会变红:把 `scheme()` 的方法体换成任意写死的值。
    #[test]
    fn the_reported_scheme_follows_the_current_key_source() {
        let dir = tempfile::tempdir().expect("临时目录");
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).expect("开库");
        assert_eq!(
            v.scheme(),
            crate::secrets_file::Scheme::Keyring,
            "刚开的库不是钥匙串方案"
        );

        v.set_master_password("hunter2").expect("设主密码");
        assert!(
            v.scheme().has_password(),
            "设完主密码还报钥匙串方案 —— 清理逻辑会把自己刚传上去的那份当成别人的"
        );
    }

    /// 重设主密码之后,**旧 blob 解不开**且不 panic(设计 D13)。
    ///
    /// **故意用同一个密码重设**:这样唯一变的就是盐,判据才真的扎在「每次
    /// 都滚一把新盐」上。用不同密码写的话,密码不同本身就足以让 key 不同 ——
    /// 实测过「重设时复用旧盐」这条变异在那种写法下全绿活下来。
    ///
    /// 调用方要能把这个失败解释成「需要旧主密码」而不是「文件坏了」,前提是
    /// 它真的走错误分支回来,而不是在解密那层炸掉。
    ///
    /// 自证会变红:`set_master_password` 里把 `random_salt()` 换成沿用
    /// `self.scheme` 里的旧盐。
    #[test]
    fn a_blob_sealed_before_the_password_was_reset_no_longer_opens() {
        let dir = tempfile::tempdir().expect("临时目录");
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).expect("开库");
        v.set_master_password("hunter2").expect("设主密码");
        let old = v.seal_with_master(b"payload").expect("封装");

        v.set_master_password("hunter2").expect("重设同一个主密码");
        assert!(
            matches!(v.open_with_master(&old), Err(StoreError::Crypto)),
            "重设主密码后旧 blob 竟然还解得开 —— 盐没有轮换"
        );
    }

    /// F258:一个装了一条会话的库,给「记一笔连接」类测试复用。
    fn vault_with_one_session() -> (Vault, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        v.add(draft_pw("prod", "hunter2"), "2026-09-08T00:00:00Z");
        (v, dir)
    }

    fn draft_pw(name: &str, pw: &str) -> SessionDraft {
        SessionDraft {
            identity: Identity {
                name: name.into(),
                note: String::new(),
                group_id: None,
                tags: Vec::new(),
            },
            connection: Connection {
                host: "h".into(),
                port: 22,
                protocol: Protocol::Ssh,
            },
            auth: Auth::inline("u", AuthKind::Password),
            terminal: TerminalPrefs::default(),
            appearance: AppearancePrefs::default(),
            network: crate::network::NetworkPrefs::default(),
            automation: crate::automation::AutomationPrefs::default(),
            sftp: crate::sftp::SftpPrefs::default(),
            secret: Some(SecretEntry {
                password: Some(pw.into()),
                passphrase: None,
                proxy_password: None,
                private_key: None,
            }),
        }
    }

    /// F229:克隆必须**连密文一起**深拷贝。这是整个特性唯一真正危险的地方 ——
    /// UI 层那条「填草稿再保存」的捷径走不通:`EditorBuffer` 里的密码字段恒为空
    /// (store 不回吐明文),保存时靠 `merge_secret(existing, ..)` 挂回去,而新
    /// id 的 `existing` 是 `None`。结果是一份**没有凭据的会话**,而且完全静默 ——
    /// 用户要等到点「连接」被要密码时才发现。
    ///
    /// 自证会变红:把 `clone_session` 里复制 secret 那一段删掉。
    #[test]
    fn cloning_a_session_deep_copies_its_secret() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let src = v.add(draft_pw("prod", "hunter2"), "2026-09-08T00:00:00Z");

        let dst = v
            .clone_session(src, "2026-09-08T00:00:01Z")
            .expect("克隆该成功");

        assert_ne!(dst, src, "克隆必须是一条新会话");
        assert_eq!(
            v.secret(dst).and_then(|s| s.password.clone()),
            Some("hunter2".to_owned()),
            "克隆出来的会话没有凭据 —— 用户要到点「连接」时才会发现"
        );
        assert_eq!(
            v.secret(src).and_then(|s| s.password.clone()),
            Some("hunter2".to_owned()),
            "源会话的凭据不该被搬走"
        );
    }

    /// F258:克隆一条**已经连过**的会话,副本不该顶着源会话的「最近连过」——
    /// 副本从没被拨过号,`last_connected_at` 必须是 `None`。
    ///
    /// `clone_session` 是 `src.clone()` 深拷贝后逐字段覆盖(id/名字/修改时间),
    /// 新加的字段默认不在覆盖清单里,会原样跟着深拷贝走。
    ///
    /// 断言形状:构造一份「预期」——以 `before`(克隆前的源记录)为底,把
    /// 克隆本就该改的三个字段(id/身份/修改时间)换成 `after` 的实际值,
    /// `last_connected_at` 写死成 `None`,再拿它跟 `after` 整体比较。
    /// 这样既守住「目标字段被清空」(写死的 `None` 不是抄 `after` 的值,
    /// 抄漏了就会跟 `after` 的真实值对不上而变红),也守住「没有顺手动别的
    /// 字段」(其余字段全部继承自 `before`,少复制/多复制一个都会不等)。
    ///
    /// 自证会变红:把 `clone_session` 里新加的 `rec.last_connected_at = None;`
    /// 删掉。
    #[test]
    fn cloning_a_session_does_not_carry_over_when_it_last_connected() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let src = v.add(draft_pw("prod", "hunter2"), "2026-09-08T00:00:00Z");
        v.touch_session_connected(src, "2026-09-08T00:00:01Z");
        let before = v.list().iter().find(|s| s.id == src).unwrap().clone();
        assert_eq!(
            before.last_connected_at.as_deref(),
            Some("2026-09-08T00:00:01Z"),
            "测试前提:源会话得是「连过」的,否则测不出「带走」这件事"
        );

        let dst = v
            .clone_session(src, "2026-09-08T00:00:02Z")
            .expect("克隆该成功");
        let after = v.list().iter().find(|s| s.id == dst).unwrap().clone();

        let expected = SessionRecord {
            id: after.id,
            identity: after.identity.clone(),
            modified_at: after.modified_at.clone(),
            last_connected_at: None,
            route_label: None,
            routes: Vec::new(),
            ..before.clone()
        };
        assert_eq!(
            after, expected,
            "副本从没连过,last_connected_at 该是 None —— 且除了 id/身份/\
             修改时间外,其余字段不该跟着变"
        );
    }

    /// F229:名字要一眼看得出是副本,且**连克隆两次不撞名** —— 列表里两行
    /// 一模一样的名字,用户没有任何办法分辨哪条是哪条。
    ///
    /// 自证会变红:把 `clone_name` 里的去重循环删掉(恒返回「… 的副本」)。
    #[test]
    fn cloning_twice_yields_distinct_names() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let src = v.add(draft_pw("prod", "p"), "2026-09-08T00:00:00Z");

        let a = v.clone_session(src, "2026-09-08T00:00:01Z").unwrap();
        let b = v.clone_session(src, "2026-09-08T00:00:02Z").unwrap();

        let name = |v: &Vault, id| {
            v.list()
                .iter()
                .find(|r| r.id == id)
                .expect("刚建的会话找得到")
                .identity
                .name
                .clone()
        };
        assert_eq!(name(&v, a), "prod 的副本");
        assert_eq!(name(&v, b), "prod 的副本 2");
    }

    /// F229:克隆保留分组,并且**共享凭据仍然是引用**,不复制凭据实体 ——
    /// 复制一份的话,以后改那条凭据只会改到其中一份,而两条会话在界面上
    /// 长得一模一样(F74 的整个意义就是「一份凭据多会话引用」)。
    ///
    /// 自证会变红:把 `clone_session` 里 `rec` 的 `identity.group_id` 抹成
    /// `None`(第一条红);把 `auth` 改成重建一份 inline(第二条红)。
    #[test]
    fn cloning_keeps_the_group_and_still_references_the_shared_credential() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let g = v.add_group("生产".into());
        let cred = v.add_credential(cred_draft("共享", "u", Some("p")));
        let mut draft = draft_pw("prod", "p");
        draft.identity.group_id = Some(g);
        draft.auth = Auth::Ref(cred);
        let src = v.add(draft, "2026-09-08T00:00:00Z");

        let dst = v.clone_session(src, "2026-09-08T00:00:01Z").unwrap();
        let rec = v.list().iter().find(|r| r.id == dst).unwrap();
        assert_eq!(rec.identity.group_id, Some(g));
        assert_eq!(rec.auth, Auth::Ref(cred), "共享凭据必须仍是引用");
        assert_eq!(
            v.credentials().len(),
            1,
            "凭据实体被复制了一份 —— F74 的一份多引用被破坏"
        );
    }

    /// F229:克隆不存在的会话要报 `NotFound`,不能静默造一条空会话出来。
    #[test]
    fn cloning_a_missing_session_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        assert!(matches!(
            v.clone_session(SessionId(42), "2026-09-08T00:00:00Z"),
            Err(StoreError::NotFound(SessionId(42)))
        ));
    }

    fn tunnel_draft(session: SessionId, port: u16) -> TunnelDraft {
        TunnelDraft {
            session_id: session,
            listen_port: port,
            name: String::new(),
            note: String::new(),
            autostart: false,
            kind: crate::tunnel::TunnelKind::Local {
                target_host: "db.internal".into(),
                target_port: 3306,
                expose: false,
            },
        }
    }

    /// F370:克隆出来的副本**一律不自动启动**,源条不动。否则克隆一条自动启动的
    /// 隧道 = 两条自动启动同端口,开机查重拦截整个被绕过(F368 要防的静默错路)。
    #[test]
    fn clone_tunnel_never_carries_autostart() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let sid = vault.add(draft_pw("a", "p1"), "t");
        let src = vault.add_tunnel(TunnelDraft {
            autostart: true,
            ..tunnel_draft(sid, 3306)
        });
        let copy = vault.clone_tunnel(src).unwrap();
        assert!(!vault.tunnel(copy).unwrap().autostart, "副本带上了自动启动");
        assert!(vault.tunnel(src).unwrap().autostart, "源条被改了");
    }

    /// 隧道 id 与会话 id **各自独立编号**。挤在一个号池里会让「隧道 7」和
    /// 「会话 7」在日志/错误文案里长得一样,排查时误判成同一个对象。
    #[test]
    fn tunnel_ids_are_max_plus_one_and_independent_of_session_ids() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        // 先把会话 id 推到 7,证明隧道编号不受它影响。
        for i in 0..7 {
            vault.add(draft_pw(&format!("s{i}"), "p"), "t");
        }
        assert_eq!(vault.list().last().unwrap().id, SessionId(7));

        let t1 = vault.add_tunnel(tunnel_draft(SessionId(7), 3306));
        let t2 = vault.add_tunnel(tunnel_draft(SessionId(7), 5432));
        assert_eq!(t1, TunnelId(1));
        assert_eq!(t2, TunnelId(2));
    }

    #[test]
    fn tunnels_survive_save_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let id = {
            let mut vault = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            let sid = vault.add(draft_pw("a", "p1"), "t");
            let tid = vault.add_tunnel(tunnel_draft(sid, 3306));
            vault.save().unwrap();
            tid
        };
        let vault = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        assert_eq!(vault.tunnels().len(), 1);
        let t = vault.tunnel(id).expect("隧道应原样读回");
        assert_eq!(t.listen_port, 3306);
        assert_eq!(
            t.kind,
            crate::tunnel::TunnelKind::Local {
                target_host: "db.internal".into(),
                target_port: 3306,
                expose: false,
            }
        );
    }

    /// 守设计 D2「隧道无独立密文条目」。
    ///
    /// `Vault::open` 里的 `secrets.retain(|k, _| live.contains(k))` 是按
    /// **`SessionId`** 裁剪的。哪天有人给隧道加了密文条目又沿用这套 GC,
    /// 隧道的密文会在每次 open 时被当成孤儿静默删掉。这条钉住当前契约:
    /// 增删隧道一律不碰 secrets。
    #[test]
    fn deleting_a_tunnel_does_not_touch_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let sid = vault.add(draft_pw("a", "p1"), "t");
        let tid = vault.add_tunnel(tunnel_draft(sid, 3306));

        vault.delete_tunnel(tid).unwrap();
        assert!(vault.tunnel(tid).is_none());
        assert_eq!(
            vault.secret(sid).unwrap().password.as_deref(),
            Some("p1"),
            "删隧道不该动会话密文"
        );
        assert!(
            matches!(vault.delete_tunnel(tid), Err(StoreError::TunnelNotFound(_))),
            "删不存在的隧道要报错,不能静默成功"
        );
    }

    #[test]
    fn add_allocates_incrementing_ids_and_stamps_time() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id1 = vault.add(draft_pw("a", "p1"), "2026-07-25T00:00:00Z");
        let id2 = vault.add(draft_pw("b", "p2"), "2026-07-25T00:00:01Z");
        assert_eq!(id1, SessionId(1));
        assert_eq!(id2, SessionId(2));
        assert_eq!(vault.list().len(), 2);
        assert_eq!(vault.get(id1).unwrap().modified_at, "2026-07-25T00:00:00Z");
        assert_eq!(vault.secret(id1).unwrap().password.as_deref(), Some("p1"));
    }

    /// 换分组只动 `group_id`:密码、时间戳、其余字段都不许被顺手改掉
    /// (走查 3 的右键「移动到分组」用它)。
    #[test]
    fn set_group_moves_the_session_without_touching_anything_else() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = vault.add(draft_pw("a", "p1"), "2026-07-25T00:00:00Z");
        let gid = vault.add_group("生产".into());

        vault.set_group(id, Some(gid)).unwrap();
        assert_eq!(vault.get(id).unwrap().identity.group_id, Some(gid));
        assert_eq!(
            vault.get(id).unwrap().modified_at,
            "2026-07-25T00:00:00Z",
            "换分组是组织动作,不该重打修改时间"
        );
        assert_eq!(
            vault.secret(id).unwrap().password.as_deref(),
            Some("p1"),
            "换分组不该动密文"
        );
        assert_eq!(vault.get(id).unwrap().identity.name, "a");

        // 移回未分组。
        vault.set_group(id, None).unwrap();
        assert_eq!(vault.get(id).unwrap().identity.group_id, None);

        assert!(matches!(
            vault.set_group(SessionId(999), None),
            Err(StoreError::NotFound(_))
        ));
    }

    // ---- F74 凭据实体 --------------------------------------------------

    fn cred_draft(name: &str, user: &str, pw: Option<&str>) -> CredentialDraft {
        CredentialDraft {
            name: name.into(),
            user: user.into(),
            kind: AuthKind::Password,
            secret: pw.map(|p| SecretEntry {
                password: Some(p.into()),
                passphrase: None,
                proxy_password: None,
                private_key: None,
            }),
        }
    }

    fn secret(pw: Option<&str>, pass: Option<&str>, key: Option<&str>) -> SecretEntry {
        SecretEntry {
            password: pw.map(Into::into),
            passphrase: pass.map(Into::into),
            proxy_password: None,
            private_key: key.map(Into::into),
        }
    }

    fn key_draft(user: &str, s: SecretEntry, has_passphrase: bool) -> CredentialDraft {
        CredentialDraft {
            name: "k".into(),
            user: user.into(),
            kind: AuthKind::PublicKey { has_passphrase },
            secret: Some(s),
        }
    }

    /// F325:用户、类型、密文三者全等才算同一条凭据。
    ///
    /// 自证会变红:把 `find_credential_matching` 里 `user` 或 `kind` 的比较去掉,
    /// 对应的 None 断言立刻变 Some。
    #[test]
    fn a_credential_with_the_same_user_kind_and_secret_is_found() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = v.add_credential(cred_draft("a", "alice", Some("pw1")));
        let pw1 = secret(Some("pw1"), None, None);
        assert_eq!(
            v.find_credential_matching("alice", &AuthKind::Password, &pw1),
            Some(id)
        );
        assert_eq!(
            v.find_credential_matching("bob", &AuthKind::Password, &pw1),
            None
        );
        assert_eq!(
            v.find_credential_matching(
                "alice",
                &AuthKind::Password,
                &secret(Some("pw2"), None, None)
            ),
            None
        );
        assert_eq!(
            v.find_credential_matching(
                "alice",
                &AuthKind::PublicKey {
                    has_passphrase: false
                },
                &pw1
            ),
            None
        );
    }

    /// 自证会变红:去掉 `private_key` 或 `passphrase` 的比较,或把 `kind` 的 `==`
    /// 换成只比变体,对应断言变 Some。
    #[test]
    fn key_credentials_must_match_on_key_body_and_passphrase() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = v.add_credential(key_draft("u", secret(None, Some("pp"), Some("KEY")), true));
        let kind = AuthKind::PublicKey {
            has_passphrase: true,
        };
        assert_eq!(
            v.find_credential_matching("u", &kind, &secret(None, Some("pp"), Some("KEY"))),
            Some(id)
        );
        assert_eq!(
            v.find_credential_matching("u", &kind, &secret(None, Some("pp"), Some("OTHER"))),
            None,
            "私钥正文不同"
        );
        assert_eq!(
            v.find_credential_matching("u", &kind, &secret(None, Some("p2"), Some("KEY"))),
            None,
            "口令不同"
        );
        assert_eq!(
            v.find_credential_matching("u", &kind, &secret(None, None, Some("KEY"))),
            None,
            "一方有口令一方无"
        );
        assert_eq!(
            v.find_credential_matching(
                "u",
                &AuthKind::PublicKey {
                    has_passphrase: false
                },
                &secret(None, Some("pp"), Some("KEY"))
            ),
            None,
            "has_passphrase 不同"
        );
    }

    /// 代理口令是会话的东西,不参与身份比较(设计 D4)。
    ///
    /// 自证会变红:在比较里加上 `proxy_password` 一项(或直接比整个 `SecretEntry`)。
    #[test]
    fn proxy_password_is_ignored_when_matching() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = v.add_credential(cred_draft("a", "alice", Some("pw1")));
        let mut q = secret(Some("pw1"), None, None);
        q.proxy_password = Some("x".into());
        assert_eq!(
            v.find_credential_matching("alice", &AuthKind::Password, &q),
            Some(id)
        );
    }

    /// F325:多开时,另一个实例刚存下的全等凭据也要被认出来 —— 查重必须跑在
    /// 重读之后。
    ///
    /// 自证会变红:删掉 `add_credential_dedup` 里的 `sync_from_disk_if_untouched()`
    /// —— 查重对着陈旧表判「没有」,随后 `add_credential` 内部重读再追加一条。
    #[test]
    fn dedup_add_sees_a_credential_another_instance_just_saved() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let b_id = {
            let mut b = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            let id = b.add_credential(cred_draft("root@h", "root", Some("pw1")));
            b.save().unwrap();
            id
        };
        let (id, reused) = a.add_credential_dedup(cred_draft("root@h", "root", Some("pw1")));
        assert_eq!(id, b_id);
        assert!(reused, "盘上已有全等凭据,应复用");
        assert_eq!(a.credentials().len(), 1, "不该追加重复的一条");
    }

    /// 没有全等的才新增,并报 `reused = false`。
    #[test]
    fn dedup_add_creates_when_nothing_matches() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        v.add_credential(cred_draft("a", "root", Some("pw1")));
        let (id, reused) = v.add_credential_dedup(cred_draft("b", "root", Some("pw2")));
        assert!(!reused);
        assert_eq!(v.credentials().len(), 2);
        assert!(v.credentials().iter().any(|c| c.id == id && c.name == "b"));
    }

    /// 多条命中取 id 最小,结果稳定。
    ///
    /// 自证会变红:改成取最后一条命中(`.last()` / `max`)。
    #[test]
    fn the_lowest_id_wins_when_several_match() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let first = v.add_credential(cred_draft("a", "alice", Some("pw1")));
        let second = v.add_credential(cred_draft("b", "alice", Some("pw1")));
        assert!(first < second);
        assert_eq!(
            v.find_credential_matching(
                "alice",
                &AuthKind::Password,
                &secret(Some("pw1"), None, None)
            ),
            Some(first)
        );
    }

    /// 凭据号池独立于会话/隧道:挤在一个号池里会让「凭据 7」和「会话 7」
    /// 在日志/错误文案里长得一样,排查时误判成同一个对象。
    #[test]
    fn credential_ids_are_max_plus_one_and_independent() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        for i in 0..3 {
            v.add(draft_pw(&format!("s{i}"), "p"), "t");
        }
        assert_eq!(
            v.add_credential(cred_draft("运维", "ops", Some("p1"))),
            CredentialId(1)
        );
        assert_eq!(
            v.add_credential(cred_draft("只读", "ro", None)),
            CredentialId(2)
        );
    }

    /// 失效模式 1:`Vault::open` 的孤儿裁剪集合必须**同时**含凭据的键。
    ///
    /// 自证会变红:把 `open` 里 `live` 的 `.chain(credentials...)` 去掉,
    /// 这条立刻报「凭据口令被当成孤儿删掉了」。症状在真实使用里是
    /// 「昨天还能连,今天要我重新输密码」,而且没有任何报错。
    #[test]
    fn credential_secrets_survive_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let cid = {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            let cid = v.add_credential(cred_draft("运维", "ops", Some("shared-pw")));
            v.save().unwrap();
            cid
        };
        let v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        assert_eq!(v.credentials().len(), 1, "凭据本身不该丢");
        assert_eq!(
            v.credential_secret(cid).and_then(|s| s.password.as_deref()),
            Some("shared-pw"),
            "凭据口令被当成孤儿密文删掉了"
        );
    }

    /// 失效模式 8:`cred:` 前缀与 `SessionId` 的十进制表示不可能撞车。
    /// 撞了的后果是凭据密文覆盖掉会话密文(或反过来),两边都读到错的口令。
    #[test]
    fn credential_secret_keys_cannot_collide_with_session_ids() {
        let k = cred_key(CredentialId(1));
        assert!(k.starts_with("cred:"), "实际 {k}");
        assert!(
            k.parse::<u64>().is_err(),
            "凭据键必须不是纯十进制,否则会与 SessionId 的键撞车"
        );
        assert_ne!(k, SessionId(1).0.to_string());
    }

    /// 失效模式 3:被引用的凭据不可删,且错误要**带上引用者**——
    /// 只说「有人在用」而不说是谁,用户得挨条会话点开看。
    #[test]
    fn deleting_a_referenced_credential_is_refused_and_names_the_referents() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let cid = v.add_credential(cred_draft("运维", "ops", Some("p1")));
        let mut d = draft_pw("a", "ignored");
        d.auth = Auth::Ref(cid);
        d.secret = None;
        let sid = v.add(d, "t");

        match v.delete_credential(cid) {
            Err(StoreError::CredentialInUse(ids)) => assert_eq!(ids, vec![sid]),
            other => panic!("被引用的凭据必须拒绝删除并列出引用者,实际 {other:?}"),
        }
        assert!(v.credential(cid).is_some(), "拒绝之后凭据必须还在");

        // 解绑之后才能删,且连带清掉它的密文。
        let mut d2 = draft_pw("a", "own-pw");
        d2.auth = Auth::inline("u", AuthKind::Password);
        v.update(sid, d2, "t2").unwrap();
        v.delete_credential(cid).unwrap();
        assert!(v.credential_secret(cid).is_none(), "删凭据必须连带清密文");
        assert!(matches!(
            v.delete_credential(cid),
            Err(StoreError::CredentialNotFound(_))
        ));
    }

    /// 引用凭据的会话解析出的是**凭据的**用户名与密文。
    #[test]
    fn a_session_referencing_a_credential_resolves_to_the_credentials_identity() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let cid = v.add_credential(cred_draft("运维", "ops", Some("shared-pw")));
        let mut d = draft_pw("a", "own-pw");
        d.auth = Auth::Ref(cid);
        let sid = v.add(d, "t");

        let r = v.resolve_auth(v.get(sid).unwrap()).unwrap();
        assert_eq!(r.user, "ops");
        assert_eq!(r.secret.unwrap().password.as_deref(), Some("shared-pw"));

        // 反面:本会话独有时解析出的是它自己的。
        let sid2 = v.add(draft_pw("b", "b-pw"), "t");
        let r2 = v.resolve_auth(v.get(sid2).unwrap()).unwrap();
        assert_eq!(r2.user, "u");
        assert_eq!(r2.secret.unwrap().password.as_deref(), Some("b-pw"));
    }

    /// 失效模式 2:悬空引用**硬失败**,绝不降级。
    ///
    /// 降级的后果是「用一个别的身份登上了机器」—— 与 `JumpDangling` /
    /// `TunnelDangling` 同一条铁律。这里的悬空只能靠手改文件或旧版本残留
    /// 造出来(`delete_credential` 拦着正常路径),所以直接构造。
    #[test]
    fn a_dangling_credential_is_rejected_never_degraded() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let mut d = draft_pw("a", "own-pw");
        d.auth = Auth::Ref(CredentialId(99));
        let sid = v.add(d, "t");

        match v.resolve_auth(v.get(sid).unwrap()) {
            Err(StoreError::DanglingCredential(CredentialId(99))) => {}
            other => panic!("悬空凭据必须硬失败,实际 {other:?}"),
        }
    }

    /// 失效模式 4:代理口令**永远**来自会话自己的密文,不随凭据走。
    ///
    /// 代理是「怎么出网」,凭据是「以谁的身份」。两台机器共用一把私钥却各走
    /// 各的代理是完全正常的配置;让凭据接管代理口令,换一次共享凭据就会把
    /// 一串机器的代理口令换没了。
    #[test]
    fn the_proxy_password_always_comes_from_the_session_not_the_credential() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let cid = v.add_credential(cred_draft("运维", "ops", Some("shared-pw")));
        let mut d = draft_pw("a", "unused");
        d.auth = Auth::Ref(cid);
        d.secret = Some(SecretEntry {
            password: None,
            passphrase: None,
            proxy_password: Some("proxy-pw".into()),
            private_key: None,
        });
        let sid = v.add(d, "t");

        assert_eq!(
            v.secret(sid).and_then(|s| s.proxy_password.as_deref()),
            Some("proxy-pw"),
            "会话自己的代理口令不该因为引用了凭据就消失"
        );
        assert!(
            v.resolve_auth(v.get(sid).unwrap())
                .unwrap()
                .secret
                .unwrap()
                .proxy_password
                .is_none(),
            "凭据里不该带代理口令 —— 那是会话的东西"
        );
    }

    /// 草稿路径(F92 拨测)与入库路径共用同一个解析内核:草稿没有 id,
    /// 查不到自己的密文,必须能把手上那份直接喂进来。
    #[test]
    fn a_draft_resolves_through_the_same_kernel() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let cid = v.add_credential(cred_draft("运维", "ops", Some("shared-pw")));

        let own = SecretEntry {
            password: Some("draft-pw".into()),
            passphrase: None,
            proxy_password: None,
            private_key: None,
        };
        let inline = v
            .resolve_auth_of(&Auth::inline("me", AuthKind::Password), Some(&own))
            .unwrap();
        assert_eq!(inline.user, "me");
        assert_eq!(inline.secret.unwrap().password.as_deref(), Some("draft-pw"));

        // 草稿引用凭据时,手上那份 inline 密文一律**不参与** —— 严格二选一。
        let by_ref = v.resolve_auth_of(&Auth::Ref(cid), Some(&own)).unwrap();
        assert_eq!(by_ref.user, "ops");
        assert_eq!(
            by_ref.secret.unwrap().password.as_deref(),
            Some("shared-pw")
        );
    }

    /// 失效模式 7:v8 库升 v9 **零迁移代码**,且迁移**绝不静默合并**出凭据
    /// (那是 F75,只在用户点头后做)。
    #[test]
    fn migrating_v8_maps_every_session_to_inline_and_leaves_the_credential_table_empty() {
        const V8: &str = r#"
schema_version = 8

[[session]]
id = 1
modified_at = "2026-08-01T00:00:00Z"

[session.identity]
name = "机器 A"

[session.connection]
host = "10.0.0.1"
port = 22
protocol = "ssh"

[session.auth]
user = "ubuntu"
kind = "password"

[[session]]
id = 2
modified_at = "2026-08-01T00:00:00Z"

[session.identity]
name = "机器 B"

[session.connection]
host = "10.0.0.2"
port = 2222
protocol = "ssh"

[session.auth]
user = "ubuntu"
kind = "public_key"
has_passphrase = true
"#;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("sessions.toml"), V8).unwrap();
        let v = Vault::open(dir.path().to_path_buf(), &key()).expect("v8 文件必须能直接打开");

        assert_eq!(v.list().len(), 2);
        let a = v.get(SessionId(1)).unwrap();
        assert_eq!(a.identity.name, "机器 A");
        assert_eq!(a.connection.host, "10.0.0.1");
        assert_eq!(
            a.auth,
            Auth::inline("ubuntu", AuthKind::Password),
            "v8 的 auth 分节必须逐字段等价映射成 Inline"
        );
        let b = v.get(SessionId(2)).unwrap();
        assert_eq!(b.connection.port, 2222);
        assert_eq!(
            b.auth,
            Auth::inline(
                "ubuntu",
                AuthKind::PublicKey {
                    has_passphrase: true
                }
            )
        );
        assert!(
            v.credentials().is_empty(),
            "迁移不许自作主张把两条同名 ubuntu 合并成一份共享凭据 —— 那是 F75,要用户点头"
        );
        assert!(
            dir.path().join("sessions.toml.bak").exists(),
            "升级前必须留备份"
        );
        let now = std::fs::read_to_string(dir.path().join("sessions.toml")).unwrap();
        // 钉的是「迁移后写回的是**当前**版本」这个不变量,不是某个具体数字
        // ——版本号本身由 `migrate::tests::current_schema_is_eleven` 单独钉,
        // 两条各钉一件事,升版本时只需要改那一条。
        let want = format!("schema_version = {CURRENT_SCHEMA}");
        assert!(
            now.contains(&want),
            "磁盘上应已升到当前版本({want}),实得:{now}"
        );
    }

    /// 引用凭据的会话存盘再读回,引用关系不能丢(丢了就是悄悄变回自带认证,
    /// 而自带的那份是空的 → 连不上)。
    #[test]
    fn a_reference_survives_save_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let (cid, sid) = {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            let cid = v.add_credential(cred_draft("运维", "ops", Some("shared-pw")));
            let mut d = draft_pw("a", "x");
            d.auth = Auth::Ref(cid);
            d.secret = None;
            let sid = v.add(d, "t");
            v.save().unwrap();
            (cid, sid)
        };
        let v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        assert_eq!(v.get(sid).unwrap().auth, Auth::Ref(cid));
        assert_eq!(v.resolve_auth(v.get(sid).unwrap()).unwrap().user, "ops");
    }

    // ---- F71 主密码 ----------------------------------------------------

    /// 建一个装了一条密码的库,返回目录。
    fn vault_with_secret(dir: &std::path::Path) {
        let mut v = Vault::open(dir.to_path_buf(), &key()).unwrap();
        v.add(draft_pw("a", "p1"), "2026-08-13T00:00:00Z");
        v.save().unwrap();
    }

    /// spec F71 要的「未设主密码时与今日行为逐字节等价」的可测形式:
    /// 磁盘上的 `secrets.enc` 必须能被**本片之前那条路径**(钥匙串密钥直接
    /// `crypto::decrypt`)原样解开 —— 没有文件头、没有任何新前缀。
    #[test]
    fn without_a_master_password_the_file_stays_in_the_legacy_format() {
        let dir = tempfile::tempdir().unwrap();
        vault_with_secret(dir.path());
        let bytes = fs::read(dir.path().join("secrets.enc")).unwrap();
        let plain =
            crypto::decrypt(&[5u8; 32], &bytes).expect("不设主密码时,老路径必须能一字不改地解开");
        assert!(String::from_utf8(plain).unwrap().contains("p1"));
    }

    #[test]
    fn setting_a_master_password_rewrites_the_file_so_the_old_key_no_longer_opens_it() {
        let dir = tempfile::tempdir().unwrap();
        vault_with_secret(dir.path());
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            v.set_master_password("hunter2").unwrap();
        }
        let bytes = fs::read(dir.path().join("secrets.enc")).unwrap();
        assert!(
            crypto::decrypt(&[5u8; 32], &bytes).is_err(),
            "设了主密码之后,钥匙串那把旧密钥必须再也解不开这个文件"
        );
        assert!(
            Vault::probe_scheme(dir.path()).unwrap().has_password(),
            "文件必须自报是主密码方案"
        );
    }

    #[test]
    fn a_password_protected_vault_reopens_with_the_right_password() {
        let dir = tempfile::tempdir().unwrap();
        vault_with_secret(dir.path());
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            v.set_master_password("hunter2").unwrap();
        }
        let v = Vault::open_with(dir.path().to_path_buf(), Unlock::Password("hunter2")).unwrap();
        assert_eq!(
            v.secret(SessionId(1)).unwrap().password.as_deref(),
            Some("p1"),
            "换成主密码方案不得丢任何一条凭据"
        );
    }

    /// 设计 D8:密码错与文件损坏必须分开报 —— 用户的下一步动作完全不同。
    #[test]
    fn the_wrong_password_is_reported_as_wrong_password_not_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        vault_with_secret(dir.path());
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            v.set_master_password("hunter2").unwrap();
        }
        let r = Vault::open_with(dir.path().to_path_buf(), Unlock::Password("hunter3")).err();
        assert!(
            matches!(r, Some(StoreError::WrongPassword)),
            "密码错必须报 WrongPassword,报 Crypto 会把人引去查文件损坏,实际 {r:?}"
        );
    }

    /// 设计 D9:老签名遇到主密码文件要说「需要密码」,不是「密文损坏」。
    #[test]
    fn opening_a_password_protected_vault_the_old_way_asks_for_a_password() {
        let dir = tempfile::tempdir().unwrap();
        vault_with_secret(dir.path());
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            v.set_master_password("hunter2").unwrap();
        }
        let r = Vault::open(dir.path().to_path_buf(), &key()).err();
        assert!(
            matches!(r, Some(StoreError::PasswordRequired)),
            "实际 {r:?}"
        );
    }

    #[test]
    fn changing_the_master_password_invalidates_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        vault_with_secret(dir.path());
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            v.set_master_password("old").unwrap();
        }
        {
            let mut v =
                Vault::open_with(dir.path().to_path_buf(), Unlock::Password("old")).unwrap();
            v.set_master_password("new").unwrap();
        }
        assert!(matches!(
            Vault::open_with(dir.path().to_path_buf(), Unlock::Password("old")),
            Err(StoreError::WrongPassword)
        ));
        let v = Vault::open_with(dir.path().to_path_buf(), Unlock::Password("new")).unwrap();
        assert_eq!(
            v.secret(SessionId(1)).unwrap().password.as_deref(),
            Some("p1")
        );
    }

    #[test]
    fn clearing_the_master_password_returns_the_file_to_the_legacy_format() {
        let dir = tempfile::tempdir().unwrap();
        vault_with_secret(dir.path());
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            v.set_master_password("hunter2").unwrap();
        }
        {
            let mut v =
                Vault::open_with(dir.path().to_path_buf(), Unlock::Password("hunter2")).unwrap();
            v.clear_master_password(&key()).unwrap();
            assert!(!v.has_master_password());
        }
        assert!(!Vault::probe_scheme(dir.path()).unwrap().has_password());
        let bytes = fs::read(dir.path().join("secrets.enc")).unwrap();
        crypto::decrypt(&[5u8; 32], &bytes).expect("撤销之后必须回到钥匙串能开的老格式");
        let v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        assert_eq!(
            v.secret(SessionId(1)).unwrap().password.as_deref(),
            Some("p1"),
            "撤销主密码不得丢凭据"
        );
    }

    /// 空密码不算密码:允许它就等于让「已设定」这个状态对应一个人人都能开的库。
    #[test]
    fn an_empty_master_password_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        assert!(matches!(v.set_master_password(""), Err(StoreError::Kdf(_))));
        assert!(!v.has_master_password(), "被拒之后必须还停在钥匙串方案");
    }

    #[test]
    fn probe_scheme_on_a_missing_file_says_keyring() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!Vault::probe_scheme(dir.path()).unwrap().has_password());
    }

    /// 空库(还没 save 过)也能直接设主密码 —— 此时 `secrets.enc` 尚不存在,
    /// `set_master_password` 里的 `save()` 负责把它连同文件头一起造出来。
    #[test]
    fn a_brand_new_vault_can_be_given_a_master_password() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            v.set_master_password("hunter2").unwrap();
            v.add(draft_pw("a", "p1"), "2026-08-13T00:00:00Z");
            v.save().unwrap();
        }
        let v = Vault::open_with(dir.path().to_path_buf(), Unlock::Password("hunter2")).unwrap();
        assert_eq!(
            v.secret(SessionId(1)).unwrap().password.as_deref(),
            Some("p1")
        );
    }

    /// 拿密码去开一个钥匙串库 —— 报「密码不对」而不是拿密码派生出一把
    /// 解不开的钥匙再报「密文损坏」。
    #[test]
    fn a_password_against_a_keyring_vault_is_reported_not_silently_wrong() {
        let dir = tempfile::tempdir().unwrap();
        vault_with_secret(dir.path());
        assert!(matches!(
            Vault::open_with(dir.path().to_path_buf(), Unlock::Password("hunter2")),
            Err(StoreError::WrongPassword)
        ));
    }

    #[test]
    fn open_empty_dir_has_no_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        assert!(vault.list().is_empty());
    }

    #[test]
    fn save_writes_both_files_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        vault.save().unwrap();
        assert!(dir.path().join("sessions.toml").exists());
        assert!(dir.path().join("secrets.enc").exists());
        assert!(!dir.path().join("sessions.tmp").exists());
        assert!(!dir.path().join("secrets.tmp").exists());
    }

    /// 保存/删除后不变量:secrets 的 key 集合 ⊆ 会话 id 集合(无孤儿密文)。
    fn assert_no_orphan_secrets(vault: &Vault) {
        let ids: std::collections::BTreeSet<String> =
            vault.list().iter().map(|s| s.id.0.to_string()).collect();
        for k in vault.secrets_keys_for_test() {
            assert!(ids.contains(&k), "孤儿密文 id={k}");
        }
    }

    #[test]
    fn update_replaces_fields_and_restamps() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = vault.add(draft_pw("a", "p1"), "2026-07-25T00:00:00Z");
        let mut d = draft_pw("a-renamed", "p1-new");
        d.connection.host = "newhost".into();
        vault.update(id, d, "2026-07-25T09:00:00Z").unwrap();
        let rec = vault.get(id).unwrap();
        assert_eq!(rec.identity.name, "a-renamed");
        assert_eq!(rec.connection.host, "newhost");
        assert_eq!(rec.modified_at, "2026-07-25T09:00:00Z");
        assert_eq!(
            vault.secret(id).unwrap().password.as_deref(),
            Some("p1-new")
        );
    }

    #[test]
    fn update_missing_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let r = vault.update(SessionId(99), draft_pw("x", "p"), "t");
        assert!(matches!(r, Err(StoreError::NotFound(SessionId(99)))));
    }

    #[test]
    fn delete_removes_session_and_purges_secret() {
        let dir = tempfile::tempdir().unwrap();
        let mut vault = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = vault.add(draft_pw("a", "p1"), "t");
        vault.delete(id).unwrap();
        assert!(vault.get(id).is_none());
        assert!(vault.secret(id).is_none(), "删除必须连带清密文(id 完整性)");
        assert_no_orphan_secrets(&vault);
    }

    #[test]
    fn add_with_no_secret_never_inherits_orphan() {
        // 构造孤儿密文:先建带密码会话并 save,再手动清空 sessions.toml(模拟手改/崩溃残留)
        let dir = tempfile::tempdir().unwrap();
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            v.add(draft_pw("old", "old-secret"), "t");
            v.save().unwrap();
        }
        std::fs::write(dir.path().join("sessions.toml"), "").unwrap(); // 只留孤儿密文
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        // open 后孤儿密文应已被裁剪
        assert!(v.secrets_keys_for_test().is_empty(), "open 应裁掉孤儿密文");
        // 新建一个无密钥会话(会复用 id=1),绝不能继承旧密码
        let mut d = draft_pw("new", "x");
        d.auth = Auth::inline(
            "u",
            AuthKind::PublicKey {
                has_passphrase: false,
            },
        );
        d.secret = None;
        let id = v.add(d, "t");
        assert!(v.secret(id).is_none(), "无密钥新会话不得继承孤儿密文");
    }

    #[test]
    fn update_to_no_secret_removes_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = v.add(draft_pw("a", "p1"), "t");
        let mut d = draft_pw("a", "ignored");
        d.secret = None;
        v.update(id, d, "t2").unwrap();
        assert!(v.secret(id).is_none(), "update 传 None 应清掉密文");
    }

    #[test]
    fn save_then_reopen_preserves_everything() {
        let dir = tempfile::tempdir().unwrap();
        let id;
        {
            let mut vault = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            id = vault.add(draft_pw("a", "secretpw"), "2026-07-25T00:00:00Z");
            vault.save().unwrap();
        }
        let reopened = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        assert_eq!(reopened.list().len(), 1);
        assert_eq!(reopened.get(id).unwrap().identity.name, "a");
        assert_eq!(
            reopened.secret(id).unwrap().password.as_deref(),
            Some("secretpw")
        );
    }

    const V1_ON_DISK: &str = r#"
[[session]]
id = 1
name = "old"
host = "h"
port = 22
protocol = "ssh"
user = "u"
note = ""
modified_at = "2026-07-25T00:00:00Z"

[session.auth]
kind = "password"
"#;

    #[test]
    fn open_migrates_v1_file_and_writes_backup() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("sessions.toml"), V1_ON_DISK).unwrap();

        let vault = Vault::open(dir.path().to_path_buf(), &key()).unwrap();

        assert_eq!(vault.list().len(), 1, "迁移后会话应仍在");
        assert_eq!(vault.list()[0].identity.name, "old");
        assert!(
            dir.path().join("sessions.toml.bak").exists(),
            "迁移前必须留备份"
        );
        let bak = std::fs::read_to_string(dir.path().join("sessions.toml.bak")).unwrap();
        assert!(bak.contains("name = \"old\""), "备份应是原始 v1 内容");

        let now = std::fs::read_to_string(dir.path().join("sessions.toml")).unwrap();
        assert!(
            now.contains(&format!("schema_version = {CURRENT_SCHEMA}")),
            "磁盘上应已升到当前版本"
        );
    }

    /// 真实 v2(已是分节嵌套结构,非 v1 扁平结构)的 `sessions.toml`。
    /// `schema_version = 2` 但结构已经和当前一致,只是缺 `[session.network]`。
    const V2_ON_DISK: &str = r#"
schema_version = 2

[[session]]
id = 1
modified_at = "2026-07-25T00:00:00Z"

[session.identity]
name = "v2sess"

[session.connection]
host = "192.0.2.20"
port = 2222
protocol = "ssh"

[session.auth]
user = "u2"
kind = "password"
"#;

    /// v2 结构已经是嵌套分节,不是 v1 的扁平结构——不能走 `migrate_v1`
    /// (它只认扁平结构,喂给它会因缺 `name`/`host` 等顶层字段而解析失败)。
    /// 升级到 v3 后,`schema_version == 2` 的真实文件必须仍能被
    /// `Vault::open` 直接读出来,只是版本号被带到 CURRENT_SCHEMA。
    #[test]
    fn open_upgrades_real_v2_file_without_going_through_migrate_v1() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("sessions.toml"), V2_ON_DISK).unwrap();

        let vault = Vault::open(dir.path().to_path_buf(), &key())
            .expect("真实 v2 文件必须能被 Vault::open 直接读出来,不能报错");

        assert_eq!(vault.list().len(), 1, "v2 会话不能丢");
        let s = &vault.list()[0];
        assert_eq!(s.identity.name, "v2sess");
        assert_eq!(s.connection.host, "192.0.2.20");
        assert_eq!(s.connection.port, 2222);
        assert_eq!(s.auth.as_inline().unwrap().user, "u2");

        assert!(
            dir.path().join("sessions.toml.bak").exists(),
            "升级前必须留备份"
        );
        let bak = std::fs::read_to_string(dir.path().join("sessions.toml.bak")).unwrap();
        assert!(bak.contains("name = \"v2sess\""), "备份应是原始 v2 内容");
        assert!(
            bak.contains("schema_version = 2"),
            "备份应是升级前的原文,而非已升级的内容"
        );

        let now = std::fs::read_to_string(dir.path().join("sessions.toml")).unwrap();
        assert!(
            now.contains(&format!("schema_version = {CURRENT_SCHEMA}")),
            "磁盘上应已升到当前版本"
        );
    }

    /// 真实 v11 的 `sessions.toml`(F238 的 `icon` 已存在,F257 的 `archived_at`
    /// 还没有)。**都不含**新字段 —— 这正是判据:补出来的必须是 `None`,不是
    /// 解析失败,也不是丢掉整条记录。
    const V11_ON_DISK: &str = r#"
schema_version = 11

[[session]]
id = 1
modified_at = "2026-08-01T00:00:00Z"

[session.identity]
name = "web"

[session.connection]
host = "192.0.2.50"
port = 22
protocol = "ssh"

[session.auth]
user = "ops"
kind = "password"

[[project]]
id = 1
name = "Mullion"
dir = "/srv/app"
created_at = "2026-08-01T00:00:00Z"
"#;

    /// F257 补漏:`current_schema_is_twelve`(`migrate.rs`)一类的测试只断言
    /// `CURRENT_SCHEMA` 这个常量是 12,从没有真的喂一份 v11 文件走一遍
    /// 「读 → 存回去」。v9→v10→v11→v12 全程零迁移代码,靠 `#[serde(default)]`
    /// 补空 —— 机制上风险低,但这条链条本身从没被实测过。
    ///
    /// 最后一个断言(存回去后磁盘上是 12)尤其要紧:升号的全部意义在于
    /// **旧客户端下次打开时被拒绝**,而不是「这次打开时我们心里觉得它是 12」。
    /// 如果写盘那处忘了用 `CURRENT_SCHEMA`,文件会一直停在 11,拒绝机制永远
    /// 不会启动,归档态迟早被某个旧客户端悄悄丢掉 —— 只断言常量测不出这个。
    ///
    /// 自证会变红(两条都实跑过):
    /// 1. 单去掉 `archived_at` 的 `#[serde(default, ...)]` 里的 `default` 仍是
    ///    **恒绿**——serde 自己对 `Option<T>` 字段有内建规则:缺键无条件按
    ///    `None` 处理,跟有没有 `#[serde(default)]` 无关(`serde` 源码
    ///    `private::de::missing_field` 的文档原话)。真正压得到「读出来是不是
    ///    正确的 `None`」这个判据的,是把 `default` 换成一个返回 `Some("oops")`
    ///    的自定义函数(`#[serde(default = "...")]`)—— 这条会让本测试的
    ///    `archived_at, None` 断言变红。
    /// 2. 把 `sessions_toml()` 里的 `schema_version: CURRENT_SCHEMA` 硬写成
    ///    `11` → 存回去后的断言(磁盘上应是 12)变红。
    #[test]
    fn a_v11_file_reads_in_and_saves_forward_to_v12_without_losing_the_archived_flag() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("sessions.toml"), V11_ON_DISK).unwrap();

        let mut vault = Vault::open(dir.path().to_path_buf(), &key())
            .expect("真实 v11 文件必须能被 Vault::open 直接读出来,不能被 UnsupportedSchema 拒绝");

        assert_eq!(vault.list().len(), 1, "v11 会话不能丢");
        assert_eq!(
            vault.list()[0].last_connected_at,
            None,
            "v11 文件没有这个键,应补 None 而不是解析失败"
        );

        assert_eq!(vault.projects().len(), 1, "v11 项目不能丢");
        assert_eq!(
            vault.projects()[0].archived_at,
            None,
            "v11 文件没有 archived_at,应补 None(不是丢掉整条项目,也不是 Some(\"\"))"
        );

        // 判据 4:再存回去之后,磁盘上的 schema_version 必须是 12。
        vault.save().expect("存回去不该失败");
        let now = std::fs::read_to_string(dir.path().join("sessions.toml")).unwrap();
        assert!(
            now.contains(&format!("schema_version = {CURRENT_SCHEMA}")),
            "存回去之后磁盘上应是当前 schema(12),否则旧客户端下次打开这份文件\
             仍会当成 v11 静默丢字段,归档态的拒绝机制形同虚设: {now}"
        );
    }

    #[test]
    fn opening_v2_file_does_not_create_backup() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            v.add(draft_pw("a", "p"), "t");
            v.save().unwrap();
        }
        std::fs::remove_file(dir.path().join("sessions.toml.bak")).ok();
        let _v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        assert!(
            !dir.path().join("sessions.toml.bak").exists(),
            "已是 v2 不应重复备份"
        );
    }

    /// `opening_v2_file_does_not_create_backup` 是按当年 `CURRENT_SCHEMA == 2` 写的,
    /// 钉住「打开已是当前 schema 的文件」这条路径。文件由 `save()` 自己产出,
    /// 所以它天然就是当前版本 —— 版本号再升也不用改这条测试。
    ///
    /// 为什么这条重要:`.bak` 只有一份,如果 `Vault::open` 在文件已经是当前 schema
    /// 时仍然调用 `save()` 重写,就会用「刚打开时的内容」去覆盖 `.bak`,用户唯一的
    /// 升级前快照就没了。这里同时钉住「不产生/不覆盖 `.bak`」与「磁盘字节原样不变」
    /// 两件事,并顺带验证 `automation` 分节在打开过程中没有丢失。
    ///
    /// 构造文件的方式选了「Vault::add + save() → 读回磁盘字节」而不是像
    /// `V3_ON_DISK`/`V2_ON_DISK` 那样手写 TOML 常量:手写常量必须跟实际序列化格式
    /// (字段顺序、`skip_serializing_if` 产生的省略)保持同步,一旦 serde 输出格式变了
    /// 常量就可能悄悄失真;而这条测试关心的正是「打开前后字节要完全相等」,用
    /// 序列化器自己产出的内容做基准,才是最贴近真实用户文件的做法。
    #[test]
    fn opening_a_current_schema_file_does_not_rewrite_or_touch_backup() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            let mut d = draft();
            d.automation = crate::automation::AutomationPrefs {
                enabled: Some(true),
                tmux: Some(crate::automation::TmuxChoice::Attach {
                    session_name: Some("claude".into()),
                }),
                commands: Some(vec![crate::automation::AutomationCommand {
                    text: "echo 'hi'".into(),
                    delay_ms: Some(500),
                }]),
                work_dir: Some("/srv".into()),
                env: Some(vec![crate::automation::EnvVar {
                    key: "RUST_LOG".into(),
                    value: "debug".into(),
                }]),
                initial_delay_ms: Some(300),
                inter_delay_ms: None,
                ready_timeout_ms: None,
            };
            v.add(d, "2026-08-06T00:00:00Z");
            v.save().unwrap();
        }

        let sessions_path = dir.path().join("sessions.toml");
        let bak_path = dir.path().join("sessions.toml.bak");
        let before = std::fs::read(&sessions_path).unwrap();
        let before_text = String::from_utf8(before.clone()).unwrap();
        assert!(
            before_text.contains(&format!("schema_version = {CURRENT_SCHEMA}")),
            "前提条件:这份文件必须真的是当前版本,否则没测到点子上"
        );
        assert!(
            before_text.contains("[session.automation]"),
            "前提条件:必须含 automation 分节"
        );
        assert!(!bak_path.exists(), "首次 save 不该凭空产生 .bak");

        let vault = Vault::open(dir.path().to_path_buf(), &key())
            .expect("已是 CURRENT_SCHEMA 的文件必须能正常打开");

        assert!(
            !bak_path.exists(),
            ".bak 只有一份;打开已是当前版本的文件绝不该产生/覆盖备份"
        );
        let after = std::fs::read(&sessions_path).unwrap();
        assert_eq!(
            before, after,
            "打开已是当前版本的文件不该重写磁盘字节 —— 否则每次打开都会覆盖用户唯一的升级前快照"
        );

        let a = &vault.list()[0].automation;
        assert_eq!(
            a.tmux,
            Some(crate::automation::TmuxChoice::Attach {
                session_name: Some("claude".into())
            }),
            "automation 分节不能在打开过程中丢失"
        );
        assert_eq!(a.commands.as_ref().unwrap()[0].text, "echo 'hi'");
        assert_eq!(a.commands.as_ref().unwrap()[0].delay_ms, Some(500));
        assert_eq!(a.work_dir.as_deref(), Some("/srv"));
        assert_eq!(a.env.as_ref().unwrap()[0].key, "RUST_LOG");
        assert_eq!(a.env.as_ref().unwrap()[0].value, "debug");
        assert_eq!(a.initial_delay_ms, Some(300));
    }

    /// 真实 v3 文件:结构已含 `[session.network]`,但没有 `[session.automation]`。
    const V3_ON_DISK: &str = r#"
schema_version = 3

[[session]]
id = 1
modified_at = "2026-08-01T00:00:00Z"

[session.identity]
name = "v3sess"

[session.connection]
host = "192.0.2.30"
port = 22
protocol = "ssh"

[session.auth]
user = "u3"
kind = "password"

[session.network]

[session.network.proxy]
kind = "socks5"
host = "127.0.0.1"
port = 7891
"#;

    #[test]
    fn open_upgrades_v3_file_and_adds_empty_automation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("sessions.toml"), V3_ON_DISK).unwrap();

        let vault =
            Vault::open(dir.path().to_path_buf(), &key()).expect("真实 v3 文件必须能被直接读出来");

        assert_eq!(vault.list().len(), 1, "v3 会话不能丢");
        let s = &vault.list()[0];
        assert_eq!(s.identity.name, "v3sess");
        assert_eq!(s.connection.host, "192.0.2.30");
        assert!(
            matches!(
                s.network.proxy,
                Some(crate::network::ProxyChoice::Socks5(_))
            ),
            "v3 已有的代理配置不能在升级中丢掉"
        );
        assert_eq!(
            s.automation,
            crate::automation::AutomationPrefs::default(),
            "缺 automation 分节应落默认(全继承),迁移不得凭空写值"
        );

        assert!(
            dir.path().join("sessions.toml.bak").exists(),
            "升级前必须留备份"
        );
        let bak = std::fs::read_to_string(dir.path().join("sessions.toml.bak")).unwrap();
        assert!(bak.contains("schema_version = 3"), "备份应是升级前的原文");

        let now = std::fs::read_to_string(dir.path().join("sessions.toml")).unwrap();
        assert!(
            now.contains(&format!("schema_version = {CURRENT_SCHEMA}")),
            "磁盘上应已升到当前版本"
        );
    }

    #[test]
    fn opening_future_schema_is_rejected_not_silently_mangled() {
        // 用更新版客户端写出的文件被旧客户端打开:必须明确报错,
        // 绝不能当成 v1 去迁移(那会用旧结构覆盖掉新数据)。
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("sessions.toml"), "schema_version = 99\n").unwrap();

        let Err(err) = Vault::open(dir.path().to_path_buf(), &key()) else {
            panic!("更新版 schema 必须被拒绝,不能静默按旧结构解析");
        };
        assert!(
            matches!(err, StoreError::UnsupportedSchema(99)),
            "应报未支持的 schema 版本"
        );
        assert!(
            !dir.path().join("sessions.toml.bak").exists(),
            "拒绝打开时不应动用户文件"
        );
    }

    #[test]
    fn add_group_allocates_incrementing_ids() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let g1 = v.add_group("生产".into());
        let g2 = v.add_group("测试".into());
        assert_eq!(g1, GroupId(1));
        assert_eq!(g2, GroupId(2));
        assert_eq!(v.groups().len(), 2);
    }

    #[test]
    fn delete_group_detaches_sessions_but_keeps_them() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let g = v.add_group("生产".into());
        let mut d = draft_pw("a", "p");
        d.identity.group_id = Some(g);
        let sid = v.add(d, "t");

        v.delete_group(g).unwrap();

        assert!(v.groups().is_empty());
        assert!(v.get(sid).is_some(), "删分组绝不能级联删会话");
        assert!(
            v.get(sid).unwrap().identity.group_id.is_none(),
            "归属该组的会话 group_id 应置 None"
        );
    }

    #[test]
    fn delete_missing_group_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        assert!(v.delete_group(GroupId(99)).is_err());
    }

    #[test]
    fn resolve_for_uses_group_layer_when_attached() {
        use crate::inherit::DEFAULT_SCROLLBACK;
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let g = v.add_group("生产".into());
        v.group_mut(g).unwrap().terminal.scrollback = Some(50_000);
        v.group_mut(g).unwrap().tags.push("prod".into());

        let mut d = draft_pw("a", "p");
        d.identity.group_id = Some(g);
        d.identity.tags.push("web01".into());
        let sid = v.add(d, "t");

        let cfg = v.resolve_for(sid).unwrap();
        assert_eq!(cfg.scrollback, 50_000, "应取分组值");
        assert_eq!(cfg.tags, vec!["prod".to_string(), "web01".to_string()]);

        // 未分组会话回落内置默认
        let sid2 = v.add(draft_pw("b", "p"), "t");
        assert_eq!(v.resolve_for(sid2).unwrap().scrollback, DEFAULT_SCROLLBACK);
    }

    /// F120:SFTP 偏好必须**存得进盘、也改得动**。
    ///
    /// 这条补的是一个真实缺口:schema v8 只给 `SessionRecord` 加了 `sftp`,
    /// `SessionDraft` 上没有对应字段 —— `add` 硬写 `SftpPrefs::default()`、
    /// `update` 压根不碰它。症状是**编辑器里填了、点保存、重开全没了**,
    /// 且没有任何报错。补上字段之后仍然零守护:实测把 `update` 里
    /// `rec.sftp = draft.sftp;` 整行删掉、或把 `add` 里 `sftp: draft.sftp`
    /// 改回 `SftpPrefs::default()`,全 workspace 测试**一条都不红**。
    ///
    /// 所以这里两条路径都要走到:`add`(新建)与 `update`(改已有),
    /// 而且都要**存盘再重开**,不能只查内存里那份 —— 只查内存的话,
    /// 序列化漏字段(比如 `skip_serializing_if` 写错)照样测不出来。
    #[test]
    fn sftp_prefs_survive_save_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let id;
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            let mut d = draft();
            d.sftp = crate::sftp::SftpPrefs {
                default_remote: Some("/srv/app".into()),
                default_local: None,
                screenshot_dir: Some("/srv/shots".into()),
                bookmarks: vec![crate::sftp::Bookmark {
                    name: "日志".into(),
                    path: "/var/log".into(),
                }],
                local_bookmarks: Vec::new(),
            };
            id = v.add(d, "2026-08-13T00:00:00Z");
            v.save().unwrap();
        }
        {
            let v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            let rec = v.get(id).unwrap();
            assert_eq!(rec.sftp.default_remote.as_deref(), Some("/srv/app"));
            assert_eq!(rec.sftp.bookmarks.len(), 1, "书签在新建这条路径上丢了");
            assert_eq!(rec.sftp.bookmarks[0].path, "/var/log");
        }
        // 再走一遍 `update`:新建存得住不代表改得动,两条是分开的写入口。
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            let mut d = draft();
            d.sftp.default_remote = Some("/opt/data".into());
            d.sftp.screenshot_dir = Some("/srv/shots".into());
            v.update(id, d, "2026-08-13T01:00:00Z").unwrap();
            v.save().unwrap();
        }
        let v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let rec = v.get(id).unwrap();
        assert_eq!(
            rec.sftp.default_remote.as_deref(),
            Some("/opt/data"),
            "update 没把 SFTP 偏好写回去 —— 用户改了保存,下次打开还是旧值"
        );
        // F209:新加的字段走的是同一条整份覆盖,漏了序列化同样是「配了等于
        // 没配」,而且**没有任何报错** —— 截图会一直往 /tmp 里扔。
        assert_eq!(
            rec.sftp.screenshot_dir.as_deref(),
            Some("/srv/shots"),
            "截图上传目录没存住"
        );
        // F189 起这里**反过来**了:书签不再跟着整份 draft 覆盖(见 `update`
        // 里那段注释 —— draft 带的是编辑器打开那一刻的快照,而路径条上的 ☆
        // 是同一份数据的另一条写入口)。编辑器里那张表要生效走 `set_bookmarks`。
        assert_eq!(
            rec.sftp.bookmarks.len(),
            1,
            "update 把书签一起覆盖了 —— 编辑器开着时收藏的目录会被旧快照顶掉"
        );
        assert_eq!(rec.sftp.bookmarks[0].path, "/var/log");
    }

    /// F139:路径条上的 ☆ 收藏必须**存得进盘**,而不是只改内存里那份 ——
    /// 只改内存的症状是「收藏了,重开客户端没了」,且全程没有报错。
    ///
    /// 顺带守住去重:同一个路径收藏两次只该留一条。路径条的 ★/☆ 靠
    /// 「当前目录在不在列表里」现算,重复项会让「取消收藏」看起来点了没反应。
    #[test]
    fn bookmarks_added_from_the_path_bar_survive_save_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let id;
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            id = v.add(draft(), "2026-08-20T00:00:00Z");
            v.add_bookmark(
                id,
                crate::sftp::Bookmark {
                    name: "log".into(),
                    path: "/var/log".into(),
                },
            )
            .unwrap();
            // 同一个路径再来一次(用户在同一个目录连点两下 ☆ 之间隔了一次
            // 刷新,列表还没同步),名字不同也不许多出一条。
            v.add_bookmark(
                id,
                crate::sftp::Bookmark {
                    name: "另一个名字".into(),
                    path: "/var/log".into(),
                },
            )
            .unwrap();
            v.save().unwrap();
        }
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            let rec = v.get(id).unwrap();
            assert_eq!(rec.sftp.bookmarks.len(), 1, "同一路径收藏两次该去重");
            assert_eq!(rec.sftp.bookmarks[0].path, "/var/log");
            assert_eq!(
                rec.sftp.bookmarks[0].name, "log",
                "去重要留先来的那条,不是拿后来的覆盖"
            );
            v.remove_bookmark(id, "/var/log").unwrap();
            v.save().unwrap();
        }
        let v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        assert!(
            v.get(id).unwrap().sftp.bookmarks.is_empty(),
            "取消收藏没存盘 —— 删掉的书签重启后会回来"
        );
    }

    /// F189 / 用户报的问题 1:**多开是本项目的主场景**,而每个实例都在
    /// `open` 那一刻把整个库读进内存,此后任何一次 `save()` 都是整份覆盖。
    ///
    /// 现象:A 实例开着不动,B 实例收藏了几个目录并存盘,A 这边随手点一下
    /// 保存 —— B 写进去的东西当场消失,全程没有任何报错。
    ///
    /// 自证会变红:把 `set_group`(或任何一个 mutator)开头那句
    /// `self.sync_from_disk_if_untouched();` 删掉。
    #[test]
    fn another_instances_bookmarks_survive_our_next_save() {
        let dir = tempfile::tempdir().unwrap();
        let id;
        {
            let mut seed = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            id = seed.add(draft(), "2026-08-28T00:00:00Z");
            seed.save().unwrap();
        }
        // A:开着,手上是这一刻的快照。
        let mut a = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        // A 先自己收藏一个目录并存盘。**这一步是必要的,而且必须真的改动
        // 内容**:`save` 结尾若不把两个基准对齐到刚写出去那份,`synced_toml`
        // 就永远停在开机那一刻,此后「手上有没落盘的改动」恒为真 —— 重读
        // 从此静默停摆(不是报错)。用一句改不动任何东西的 `set_group`
        // (值本来就是 `None`)当这一步的话,序列化结果没变,基准对不对齐
        // 都一样,这条变异就逃掉了 —— 已实测。
        a.add_bookmark(
            id,
            crate::sftp::Bookmark {
                name: "我的".into(),
                path: "/srv".into(),
            },
        )
        .unwrap();
        a.save().unwrap();
        let _ = a.take_reload_notes();
        // B:另一个实例收藏了一个目录并存盘。
        {
            let mut b = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            b.add_bookmark(
                id,
                crate::sftp::Bookmark {
                    name: "日志".into(),
                    path: "/var/log".into(),
                },
            )
            .unwrap();
            b.save().unwrap();
        }
        // A 这边随手改点别的再存。
        a.set_group(id, None).unwrap();
        a.save().unwrap();
        assert!(
            !a.take_reload_notes().is_empty(),
            "重读这件事必须留痕 —— 没有日志的话,用户报「我明明收藏过」时无从对账"
        );

        let v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let paths: Vec<&str> = v
            .get(id)
            .unwrap()
            .sftp
            .bookmarks
            .iter()
            .map(|b| b.path.as_str())
            .collect();
        assert!(
            paths.contains(&"/var/log"),
            "另一个实例收藏的目录被我们这份快照整份覆盖掉了:{paths:?}"
        );
        assert!(paths.contains(&"/srv"), "我们自己收的那条也丢了:{paths:?}");
    }

    /// F244:**每一张表**都要跟着重读,不是其中几张。
    ///
    /// 原来漏了 `projects`(F189 写那段时项目表还不存在)。后果不是「看不见」
    /// 而是**丢数据**:重读把会话换成了盘上的新版、`projects` 停在旧快照,
    /// 紧接着的 `save()` 整份覆盖 —— 别的实例新建的项目当场从盘上消失,
    /// 零报错。
    ///
    /// 判据是**结构式**的:「重读之后内存里序列化出来的那份 == 盘上那份」。
    /// 逐表点名的话,明天新加第六张表时这条照样绿(F189 那条列举式清单栽的
    /// 就是这个跟头)。
    ///
    /// **B 必须把每一张表都动一遍**:少动一张,那张表两边都是空的、序列化
    /// 结果一样,删掉它的重读这条断言照样绿 —— 实测过(去掉
    /// `self.credentials = loaded.credentials;` 那一版恒绿)。
    ///
    /// 自证会变红:把 `sync_from_disk_if_untouched` 里任意一句
    /// `self.<表> = loaded.<表>;` 删掉。
    #[test]
    fn every_table_on_disk_is_reloaded_not_just_some_of_them() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        // A 先写一笔并落盘,把两个基准对齐 —— 不对齐的话「手上有没落盘的
        // 改动」恒为真,重读静默停摆,这条会因为别的原因变红。
        a.add(draft(), "2026-09-09T00:00:00Z");
        a.save().unwrap();
        let _ = a.take_reload_notes();

        // B 把每一张表都动一遍。
        {
            let mut b = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            let sid = b.add(draft(), "2026-09-09T00:00:01Z");
            b.add_group("B 的分组".into());
            b.add_credential(cred_draft("B 的凭据", "u", Some("pw")));
            b.add_tunnel(tunnel_draft(sid, 9001));
            b.add_project("B 的项目".into(), "/srv/b".into(), "2026-09-09T00:00:02Z");
            b.save().unwrap();
        }

        a.refresh_from_disk();
        let mine = a.sessions_toml().expect("序列化");
        let disk = fs::read_to_string(a.sessions_path()).expect("读盘");
        assert_eq!(
            mine, disk,
            "重读之后内存里那份跟盘上对不上 —— 有表没跟着读回来,\
             下一次 save() 会把它整份覆盖掉"
        );
    }

    /// F414:密文读不了时 `discard_unsaved` 必须整体不动(返回 false),
    /// 不能出现「会话回到盘上、密文还是合并后的」这种不一致。
    #[test]
    fn discard_unsaved_leaves_memory_untouched_when_secrets_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        v.add(draft(), "2026-09-09T00:00:00Z");
        v.save().unwrap();
        v.add(draft(), "2026-09-09T00:00:01Z");
        let before = v.sessions_toml().unwrap();
        fs::write(v.secrets_path(), b"not a secrets file").unwrap();
        // 盘上的 sessions.toml 也变一下,否则重读什么都不会发生。
        let mut text = fs::read_to_string(v.sessions_path()).unwrap();
        text.push('\n');
        fs::write(v.sessions_path(), text).unwrap();
        assert!(!v.discard_unsaved());
        assert_eq!(v.sessions_toml().unwrap(), before, "内存必须原样保留");
        assert_eq!(v.list().len(), 2);
    }

    /// F414:`discard_unsaved` 丢掉内存里没落盘的改动、回到盘上那份;
    /// 普通 `refresh_from_disk` 在这种情况下什么都不做(那正是它要的保护)。
    #[test]
    fn discard_unsaved_drops_pending_changes_but_refresh_keeps_them() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = v.add(draft(), "2026-09-09T00:00:00Z");
        v.save().unwrap();
        let on_disk = v.get(id).unwrap().identity.name.clone();
        v.add(draft(), "2026-09-09T00:00:01Z");
        assert_eq!(v.list().len(), 2);
        v.refresh_from_disk();
        assert_eq!(v.list().len(), 2, "refresh 不该丢未落盘的改动");
        assert!(v.discard_unsaved());
        assert_eq!(v.list().len(), 1);
        assert_eq!(v.get(id).unwrap().identity.name, on_disk);
        // 丢弃之后库是「干净」的:别的实例随后写的东西能被读到。
        assert!(v.sessions_toml().unwrap() == fs::read_to_string(v.sessions_path()).unwrap());
    }

    /// F244:读路径重读的**用户可见结果** —— A 实例新建的项目,B 这边刷一下
    /// 就看得见,不用先去写点什么。
    ///
    /// 自证会变红:把 `refresh_from_disk` 的函数体清空。
    #[test]
    fn a_project_created_by_another_instance_shows_up_after_a_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        a.add(draft(), "2026-09-09T00:00:00Z");
        a.save().unwrap();
        let _ = a.take_reload_notes();
        {
            let mut b = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            b.add_project(
                "另一个实例的活".into(),
                "/srv/b".into(),
                "2026-09-09T00:00:01Z",
            );
            b.save().unwrap();
        }
        assert!(
            a.projects().is_empty(),
            "还没刷就看见了 —— 这条测试的前提没成立"
        );
        a.refresh_from_disk();
        let names: Vec<&str> = a.projects().iter().map(|p| p.name.as_str()).collect();
        assert!(
            names.contains(&"另一个实例的活"),
            "刷了还是看不见:{names:?}"
        );
    }

    /// 重读的**反面**:手上有还没落盘的改动时一律不读。
    ///
    /// 导入 ssh config(F2)那条路径是「连着 `add` 十几条,最后统一 `save`」——
    /// 中途重读一次,前面几条只在内存里的会话就被静默丢掉了,用户看到的是
    /// 「导入了 20 条,只进来最后 1 条」。
    ///
    /// 自证会变红:把 `sync_from_disk_if_untouched` 里那句
    /// `if mine != self.synced_toml { return; }` 删掉。
    #[test]
    fn a_batch_of_unsaved_adds_is_never_reloaded_out_from_under_itself() {
        let named = |n: &str| {
            let mut d = draft();
            d.identity.name = n.into();
            d
        };
        let dir = tempfile::tempdir().unwrap();
        let mut a = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        a.add(named("导入-1"), "2026-08-28T00:00:00Z");
        // 中途别的实例写了盘(A 手上那条还没落盘)。
        {
            let mut b = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            b.add(named("别人的"), "2026-08-28T00:00:01Z");
            b.save().unwrap();
        }
        a.add(named("导入-2"), "2026-08-28T00:00:02Z");
        a.save().unwrap();
        let v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        // **按名字点名,不数条数**:只数条数的话,「A 的第一条被吞掉、
        // 换成了 B 那条」同样是 2,断言照样绿(实测过)。
        let names: Vec<&str> = v.list().iter().map(|r| r.identity.name.as_str()).collect();
        assert!(
            names.contains(&"导入-1") && names.contains(&"导入-2"),
            "这一批里有会话被中途的重读吞掉了:{names:?}"
        );
    }

    /// 自己刚写出去的那份**不算「别人动过」**。对不齐的话每次改动都要多读
    /// 一遍整个库,而且会往日志里刷一行假警报。
    ///
    /// 自证会变红:把 `save()` 结尾那两句 `self.disk_toml = ...` /
    /// `self.synced_toml = ...` 删掉。
    #[test]
    fn our_own_save_is_not_mistaken_for_another_instance() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = v.add(draft(), "2026-08-28T00:00:00Z");
        v.save().unwrap();
        let _ = v.take_reload_notes();
        v.set_group(id, None).unwrap();
        assert!(
            v.take_reload_notes().is_empty(),
            "把自己刚写的内容当成了别的实例的改动"
        );
    }

    /// **机械完备性守护**:`Vault` 上每一个会改状态的 `pub fn` 都必须以
    /// `sync_from_disk_if_untouched()` 开头。
    ///
    /// 这条守的不是今天的 18 个方法,而是**明天新加的那个**:漏掉一个的后果
    /// 是「只有走那条入口时才会覆盖掉别的实例」,概率性、无报错、极难复现
    /// (「列举式门控在加档时必然漏」,本项目已踩过三次)。
    ///
    /// 自证会变红:随便删掉一句 `self.sync_from_disk_if_untouched();`。
    #[test]
    fn every_mutating_entry_point_reloads_before_it_writes() {
        // `save` 自己就是落盘那一步 —— 它前面不该再读(读了等于把要写的
        // 东西丢掉);它在结尾对齐两个基准。`take_reload_notes` 动的是
        // 「重读时留下的说明」这本账,不是库的内容。`discard_unsaved`(F414)
        // 本身就是无条件重读,前面再套一层「没改动才读」没有意义。
        const EXEMPT: &[&str] = &["save", "take_reload_notes", "discard_unsaved"];
        let src = include_str!("vault.rs");
        let (prod, _) = src
            .split_once("\n#[cfg(test)]\nmod tests {")
            .expect("vault.rs 的测试模块分界变了,这条断言的锚点失效了");
        let mut checked = 0;
        for (i, _) in prod.match_indices("\n    pub fn ") {
            let rest = &prod[i + 1..];
            let name = rest["    pub fn ".len()..]
                .split(['(', '<'])
                .next()
                .expect("函数名")
                .to_string();
            // 签名可能跨多行:找到函数体的左大括号(第一条以 `{` 结尾的行)。
            let mut at = 0;
            let head = loop {
                let eol = rest[at..].find('\n').expect("函数没有结尾") + at;
                if rest[at..eol].trim_end().ends_with('{') {
                    break eol;
                }
                at = eol + 1;
            };
            if !rest[..head].contains("&mut self") || EXEMPT.contains(&name.as_str()) {
                continue;
            }
            let first = rest[head + 1..]
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("");
            assert_eq!(
                first.trim(),
                "self.sync_from_disk_if_untouched();",
                "`Vault::{name}` 改状态却没先重读 —— 走这条入口时会把别的实例\
                 刚写进去的东西整份覆盖掉,且完全静默"
            );
            checked += 1;
        }
        assert!(
            checked >= 25,
            "只扫到 {checked} 个 mutator,切片逻辑多半失效了(退化成恒绿)"
        );
    }

    /// F187:每条会话名下那份老的本地书签**必须仍然读得出来** —— 迁移
    /// (`Settings::merge_local_bookmarks`)的输入就是它。
    ///
    /// F154 当初把本地书签挂在会话下,F187 把它搬去了全局 `settings.toml`。
    /// 写入侧的两个方法(`add_local_bookmark`/`remove_local_bookmark`)随之
    /// 删掉了,**但字段留着**:老库里的数据要在首次启动时被读一遍并进去。
    /// 这条钉的就是那个读取口。
    ///
    /// 自证会变红:把 `SftpPrefs::local_bookmarks` 上的 `#[serde(default)]`
    /// 连同字段一起删掉(反序列化当场失败)。
    #[test]
    fn the_old_per_session_local_bookmarks_are_still_readable_for_the_migration() {
        let dir = tempfile::tempdir().unwrap();
        let id;
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            id = v.add(draft(), "2026-08-21T00:00:00Z");
            // 写入侧的方法已随 F187 删掉,直接摆字段 —— 这条测的是**读**。
            let rec = v.sessions.iter_mut().find(|r| r.id == id).unwrap();
            rec.sftp.local_bookmarks.push(crate::sftp::Bookmark {
                name: "工程".into(),
                path: r"D:\work".into(),
            });
            v.save().unwrap();
        }
        let v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let rec = v.get(id).unwrap();
        assert_eq!(
            rec.sftp.local_bookmarks.len(),
            1,
            "老数据读不出来了 —— 升级时用户的本地收藏会静默清零"
        );
        assert_eq!(rec.sftp.local_bookmarks[0].path, r"D:\work");
    }

    /// F154:老的 TOML(没有 `local_bookmarks` 这个键)读得进来,且是空列表。
    /// 不成立的话,这次升级会让所有既有会话直接读不出来 —— 用户的整个库消失。
    #[test]
    fn a_record_written_before_local_bookmarks_existed_still_loads() {
        let toml = r#"
default_remote = "/srv/app"

[[bookmarks]]
name = "日志"
path = "/var/log"
"#;
        let prefs: crate::sftp::SftpPrefs = toml::from_str(toml).expect("老记录该读得进来");
        assert_eq!(prefs.bookmarks.len(), 1);
        assert!(prefs.local_bookmarks.is_empty(), "缺键时该是空列表");
    }

    #[test]
    fn groups_survive_save_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let g;
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            g = v.add_group("生产".into());
            v.group_mut(g).unwrap().terminal.scrollback = Some(1234);
            v.save().unwrap();
        }
        let v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        assert_eq!(v.groups().len(), 1);
        assert_eq!(v.groups()[0].terminal.scrollback, Some(1234));
    }

    /// 最小合法 draft:不带密钥、不分组。计划文档假定本文件已有同名辅助函数,
    /// 实际只有 `draft_pw`;这里补上,风格与 `draft_pw` 保持一致。
    /// F221:新建的项目能读回来,id 从 1 起(同 `add_group` 的姿态)。
    #[test]
    fn a_new_project_is_readable_and_ids_start_at_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = v.add_project(
            "Mullion".into(),
            "/data/Mullion".into(),
            "2026-09-08T00:00:00Z",
        );
        assert_eq!(id, crate::project::ProjectId(1));
        let p = v.projects().iter().find(|p| p.id == id).expect("读得回来");
        assert_eq!(p.name, "Mullion");
        assert_eq!(p.dir, "/data/Mullion");
        assert_eq!(p.created_at, "2026-09-08T00:00:00Z");
        assert_eq!(p.last_accessed_at, None, "刚建的项目没有访问记录");
    }

    /// **F221 的关键行为**:删会话把它从各项目的节点列表里摘掉,
    /// 但**项目本身留着**——哪怕摘空了。
    ///
    /// 目录和 tmux 名是用户手打的东西,不能因为一次删会话就蒸发
    /// (同 `IconKind` 历史变体不敢删的思路:别让一次操作静默销毁用户输入)。
    ///
    /// 自证会变红:把 `delete` 里那段摘节点的代码删掉(悬垂引用留在项目里),
    /// 或者改成「摘空就连项目一起删」。
    #[test]
    fn deleting_a_session_unlists_it_but_never_deletes_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let sid = v.add(draft(), "2026-09-08T00:00:00Z");
        let pid = v.add_project(
            "Mullion".into(),
            "/data/Mullion".into(),
            "2026-09-08T00:00:00Z",
        );
        v.set_project_nodes(pid, vec![sid], Some(sid)).unwrap();

        v.delete(sid).unwrap();

        let p = v
            .projects()
            .iter()
            .find(|p| p.id == pid)
            .expect("项目必须还在 —— 目录和 tmux 名是用户手打的");
        assert!(p.nodes.is_empty(), "被删的会话要从节点列表里摘掉");
        assert_eq!(p.preferred, None, "首选节点指向已删会话时必须清空");
        assert_eq!(p.dir, "/data/Mullion", "用户手打的目录不能跟着蒸发");
    }

    /// 撞名的更新必须被拒绝,**且库里的值一点没动**(拒绝要是原子的)。
    ///
    /// 半途改一半再报错的话,用户看到「保存失败」但配置已经变了一部分。
    #[test]
    fn a_rejected_update_leaves_the_stored_project_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let a = v.add_project("web".into(), "/srv/web".into(), "t");
        let b = v.add_project("api".into(), "/srv/api".into(), "t");

        let mut draft = v.projects().iter().find(|p| p.id == b).unwrap().clone();
        draft.name = "web".into(); // 撞 a
        draft.dir = "/srv/changed".into();
        let err = v.update_project(b, draft).unwrap_err();
        assert_eq!(err, crate::project::ProjectIssue::DuplicateName { with: a });

        let stored = v.projects().iter().find(|p| p.id == b).unwrap();
        assert_eq!(stored.name, "api", "被拒的更新不该改掉名字");
        assert_eq!(stored.dir, "/srv/api", "被拒的更新不该改掉目录");
    }

    /// F224:记一笔访问时间。**只动这一个字段**,别的一律不碰 ——
    /// 这条入口每次真实开项目都会走一遍,顺手重建整份记录的话,用户在别处
    /// 改的配置会被这一下静默盖回去。
    #[test]
    fn recording_a_visit_writes_only_the_timestamp() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = v.add_project("web".into(), "/srv/web".into(), "2026-09-01T00:00:00Z");
        let before = v.projects().iter().find(|p| p.id == id).unwrap().clone();
        assert_eq!(before.last_accessed_at, None, "刚建的项目没有访问时间");

        v.touch_project_accessed(id, "2026-09-08T10:00:00Z");

        let after = v.projects().iter().find(|p| p.id == id).unwrap();
        assert_eq!(
            after.last_accessed_at.as_deref(),
            Some("2026-09-08T10:00:00Z")
        );
        assert_eq!(
            after,
            &crate::project::ProjectRecord {
                last_accessed_at: after.last_accessed_at.clone(),
                ..before
            },
            "除了访问时间以外的字段被动过了"
        );
    }

    /// 记到一个已经被删掉的项目上是 no-op,不是 panic —— 上报是异步到达的,
    /// 用户完全可能在 attach 落地前就把项目删了。
    #[test]
    fn recording_a_visit_on_a_deleted_project_is_a_no_op() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = v.add_project("web".into(), "/srv/web".into(), "2026-09-01T00:00:00Z");
        v.delete_project(id).unwrap();
        v.touch_project_accessed(id, "2026-09-08T10:00:00Z");
        assert!(v.projects().is_empty());
    }

    /// F257:归档 / 取消归档只改这一个字段,**不跑 validate** —— 理由同
    /// `touch_project_accessed`:收起一个项目不该因为库里别处有个撞名的老项目
    /// 就失败。真要拦,拦在保存那一刻。
    /// F367:pane 里的备忘浮层只动 memos / note 两个字段,且不过整份校验 ——
    /// 走 `update_project` 的话,项目里任何一处历史遗留的不合法值都会让
    /// 「加一条备忘」失败,而用户根本没碰那些字段。
    #[test]
    fn memo_mutators_touch_only_their_own_field_and_skip_validation() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = v.add_project("web".into(), "/srv/web".into(), "2026-11-01T00:00:00Z");
        let before = v.projects().iter().find(|p| p.id == id).unwrap().clone();
        v.add_project_memo(id, "上线前清缓存".into(), "2026-11-17T08:00:00Z");
        v.add_project_memo(id, "周五备份".into(), "2026-11-17T09:00:00Z");
        let p = v.projects().iter().find(|p| p.id == id).unwrap().clone();
        assert_eq!(p.memos.len(), 2);
        v.remove_project_memo(id, &p.memos[0]);
        let p = v.projects().iter().find(|p| p.id == id).unwrap().clone();
        assert_eq!(p.memos.len(), 1);
        assert_eq!(p.memos[0].text, "周五备份");
        v.set_project_note(id, "长期说明".into());
        let after = v.projects().iter().find(|p| p.id == id).unwrap().clone();
        assert_eq!(after.note, "长期说明");
        assert_eq!(
            crate::project::ProjectRecord {
                memos: Vec::new(),
                note: String::new(),
                ..after
            },
            before,
            "只许动 memos / note"
        );
    }

    /// F384:改一条备忘只换正文、时间不动;原条已不在时什么都不写、报 `false`。
    ///
    /// 自证会变红:找不到时改成 push 一条新的(第二段红);或把 `created_at`
    /// 一并刷成新值(第一段红)。
    #[test]
    fn editing_a_memo_keeps_its_time_and_never_resurrects_a_deleted_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = v.add_project("web".into(), "/srv/web".into(), "2026-11-01T00:00:00Z");
        v.add_project_memo(id, "旧字".into(), "2026-11-17T08:00:00Z");
        v.add_project_memo(id, "另一条".into(), "2026-11-17T09:00:00Z");
        let old = v.projects()[0].memos[0].clone();
        assert!(v.edit_project_memo(id, &old, "新字".into()));
        let p = v.projects().iter().find(|p| p.id == id).unwrap();
        assert_eq!(p.memos[0].text, "新字");
        assert_eq!(p.memos[0].created_at, "2026-11-17T08:00:00Z");
        assert_eq!(p.memos[1].text, "另一条");

        let before = p.memos.clone();
        assert!(
            !v.edit_project_memo(id, &old, "再改".into()),
            "原条已经不在了"
        );
        let p = v.projects().iter().find(|p| p.id == id).unwrap();
        assert_eq!(p.memos, before, "找不到原条时不该写任何东西");
    }

    #[test]
    fn archiving_flips_only_the_archive_field_and_can_be_undone() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = v.add_project("web".into(), "/srv/web".into(), "2026-09-01T00:00:00Z");
        let before = v.projects().iter().find(|p| p.id == id).unwrap().clone();

        v.set_project_archived(id, true, "2026-09-11T08:00:00Z");
        let after = v.projects().iter().find(|p| p.id == id).unwrap();
        assert_eq!(after.archived_at.as_deref(), Some("2026-09-11T08:00:00Z"));
        assert_eq!(
            crate::project::ProjectRecord {
                archived_at: None,
                memos: Vec::new(),
                ..after.clone()
            },
            before,
            "归档只许动 archived_at 一个字段"
        );

        v.set_project_archived(id, false, "2026-09-11T09:00:00Z");
        assert_eq!(
            v.projects()
                .iter()
                .find(|p| p.id == id)
                .unwrap()
                .archived_at,
            None,
            "取消归档要把键清掉"
        );
    }

    /// F257 同形状排查:`update_project` 是**整份覆盖**
    /// (`*slot = ProjectRecord { id, ..draft }`),不是像 `update` 那样
    /// 逐字段赋值。它对 `archived_at` 的安全来源和 `update` 对
    /// `last_connected_at` 的安全来源不一样:`SessionDraft` 结构上物理没有
    /// `last_connected_at` 字段,调用方传不出错值;而这里 `draft` 的类型就是
    /// `ProjectRecord` 本身,归档态能不能保住完全靠调用方传进来的那份 draft
    /// 本身就带着当前的 `archived_at`。
    ///
    /// app 层确实这么做:`ProjectIntent::Save` 的 draft 取自
    /// `ui_state.project_draft`,而 `project_draft` 在 `SetArchived` 之后会
    /// 被立刻刷新成 store 里最新那份(见 `app.rs` 里
    /// `archiving_a_project_refreshes_the_draft_shown_in_the_form` 那条源码
    /// 切片自证)。这条测试守的是 **store 这一层的契约**:只要调用方传进来的
    /// draft 里 `archived_at` 是对的,`update_project` 就不会把它覆盖丢——
    /// 同 `update` 旁边 F189 的教训一样,防的是「以后有人简化实现时不小心
    /// 漏了某个派生字段」。
    ///
    /// 自证会变红:在 `update_project` 里 `let next = ...` 那行之后临时加一行
    /// `next.archived_at = None;`。
    #[test]
    fn saving_other_project_edits_does_not_erase_archived_at() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = v.add_project("web".into(), "/srv/web".into(), "2026-09-01T00:00:00Z");
        v.set_project_archived(id, true, "2026-09-11T08:00:00Z");

        let mut draft = v.projects().iter().find(|p| p.id == id).unwrap().clone();
        draft.note = "下线了,等清理".into();
        v.update_project(id, draft).unwrap();

        let after = v.projects().iter().find(|p| p.id == id).unwrap();
        assert_eq!(
            after.note, "下线了,等清理",
            "确认这次 update_project 真的改了点别的字段,不是没生效"
        );
        assert_eq!(
            after.archived_at.as_deref(),
            Some("2026-09-11T08:00:00Z"),
            "保存别的编辑不该把 archived_at 带走 —— 否则归档态会在项目\
             管理器里静默消失"
        );
    }

    /// F258:记一笔「连上了」只改这一个字段,不跑任何校验 —— 同
    /// `touch_project_accessed`:记一笔访问不该因为库里别处有问题就失败。
    #[test]
    fn touching_a_session_connection_flips_only_that_one_field() {
        let (mut v, _tmp) = vault_with_one_session();
        let id = v.list()[0].id;
        let before = v.list()[0].clone();
        v.touch_session_connected(id, "2026-09-11T08:00:00Z");
        let after = v.list()[0].clone();
        assert_eq!(
            after.last_connected_at.as_deref(),
            Some("2026-09-11T08:00:00Z")
        );
        assert_eq!(
            SessionRecord {
                last_connected_at: None,
                route_label: None,
                routes: Vec::new(),
                ..after
            },
            before,
            "记一笔连接只许动 last_connected_at —— 碰了 modified_at 的话,\
             「上次编辑」会被每次连接刷掉"
        );
    }

    /// F258 + F189 同形状:`update` 是逐字段赋值,`last_connected_at` 不在
    /// 赋值列表里,所以保存别的编辑不会把它带走 —— 但这只是「当前实现恰好
    /// 挨个赋值」这一隐性不变量,没有测试守着。真正的安全来源其实还更硬一层:
    /// `SessionDraft` 结构上根本没有 `last_connected_at` 这个字段,调用方
    /// 物理上传不出一个过期值。
    ///
    /// `update` 里紧挨着的注释记着 F189 那次事故:书签就是被「整份 draft
    /// 覆盖」坑过一次 —— 编辑器开着时收藏的目录,点一下保存就被旧快照顶掉,
    /// 且毫无提示。`last_connected_at` 如果哪天被人「简化」成结构体展开式
    /// 整份覆盖(`*rec = SessionRecord { id: rec.id, ..从draft重建 }` 之类),
    /// 会复现同一种事故,而且没有任何东西会变红,只会表现成「排序不对」,
    /// 离真根因很远。
    ///
    /// 自证会变红:把 `update` 里那串逐字段赋值换成结构体展开式整份覆盖,
    /// 或退而求其次,在赋值之后临时加一行 `rec.last_connected_at = None;`。
    #[test]
    fn saving_other_edits_does_not_erase_last_connected_at() {
        let (mut v, _tmp) = vault_with_one_session();
        let id = v.list()[0].id;
        v.touch_session_connected(id, "2026-09-11T08:00:00Z");
        assert_eq!(
            v.get(id).unwrap().last_connected_at.as_deref(),
            Some("2026-09-11T08:00:00Z")
        );

        let mut d = draft_pw("renamed", "hunter2");
        d.connection.host = "newhost".into();
        v.update(id, d, "2026-09-11T09:00:00Z").unwrap();

        let rec = v.get(id).unwrap();
        assert_eq!(
            rec.identity.name, "renamed",
            "确认这次 update 真的改了点别的字段,不是没生效"
        );
        assert_eq!(
            rec.last_connected_at.as_deref(),
            Some("2026-09-11T08:00:00Z"),
            "保存别的编辑不该把 last_connected_at 带走 —— 否则会话管理器\
             按「最近连接」排序会静默错乱"
        );
    }

    fn draft() -> SessionDraft {
        SessionDraft {
            identity: Identity {
                name: "a".into(),
                note: String::new(),
                group_id: None,
                tags: Vec::new(),
            },
            connection: Connection {
                host: "h".into(),
                port: 22,
                protocol: Protocol::Ssh,
            },
            auth: Auth::inline("u", AuthKind::Password),
            terminal: TerminalPrefs::default(),
            appearance: AppearancePrefs::default(),
            network: crate::network::NetworkPrefs::default(),
            automation: crate::automation::AutomationPrefs::default(),
            sftp: crate::sftp::SftpPrefs::default(),
            secret: None,
        }
    }

    #[test]
    fn resolve_for_carries_network_from_group() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let gid = v.add_group("生产".into());
        v.group_mut(gid).unwrap().network = crate::network::NetworkPrefs {
            proxy: Some(crate::network::ProxyChoice::Socks5(
                crate::network::ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 7891,
                    user: None,
                },
            )),
            jump: None,
        };
        let mut d = draft();
        d.identity.group_id = Some(gid);
        let id = v.add(d, "2026-07-31T00:00:00Z");

        let got = v.resolve_for(id).unwrap();
        assert!(
            matches!(got.proxy, Some(crate::network::ProxyChoice::Socks5(_))),
            "分组代理应经 resolve_for 透出"
        );
    }

    #[test]
    fn expand_jump_chain_reports_dangling_reference() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let mut d = draft();
        d.network = crate::network::NetworkPrefs {
            proxy: None,
            jump: Some(vec![crate::network::JumpRef(SessionId(999))]),
        };
        let id = v.add(d, "2026-07-31T00:00:00Z");
        let err = v.expand_jump_chain(id).unwrap_err();
        assert!(matches!(err, StoreError::JumpDangling(SessionId(999))));
    }

    #[test]
    fn migration_failure_is_reported_as_migration_not_generic_parse_error() {
        // 结构坏掉的 v1(缺 host)迁移失败时,错误要说清「这是迁移失败」,
        // 而不是笼统的「TOML 解析失败(文件可能被手改坏)」——后者会
        // 把用户引去查语法,实际是版本/结构问题。
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("sessions.toml"),
            "[[session]]\nid = 1\nname = \"x\"\n",
        )
        .unwrap();

        let Err(err) = Vault::open(dir.path().to_path_buf(), &key()) else {
            panic!("结构损坏的 v1 迁移必须失败,不能静默成功");
        };
        assert!(matches!(err, StoreError::Migration(_)), "应报迁移失败");
        let msg = err.to_string();
        assert!(msg.contains("迁移"), "错误文案应点明迁移:{msg}");
        assert!(
            !msg.contains("手改坏"),
            "迁移失败不该把用户引去查语法,应是单层语义自洽的迁移错误:{msg}"
        );
        assert!(
            dir.path().join("sessions.toml.bak").exists(),
            "迁移失败也要保住备份 —— 用户数据不能只剩一份坏的"
        );
    }

    #[test]
    fn automation_survives_save_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let id;
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            let mut d = draft();
            d.automation = crate::automation::AutomationPrefs {
                enabled: Some(true),
                tmux: Some(crate::automation::TmuxChoice::Attach {
                    session_name: Some("claude".into()),
                }),
                commands: Some(vec![crate::automation::AutomationCommand {
                    text: "echo 'hi'".into(),
                    delay_ms: Some(500),
                }]),
                work_dir: Some("/srv".into()),
                env: Some(vec![crate::automation::EnvVar {
                    key: "RUST_LOG".into(),
                    value: "debug".into(),
                }]),
                initial_delay_ms: Some(300),
                inter_delay_ms: None,
                ready_timeout_ms: None,
            };
            id = v.add(d, "2026-08-06T00:00:00Z");
            v.save().unwrap();
        }
        let v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let a = &v.get(id).unwrap().automation;
        assert_eq!(
            a.tmux,
            Some(crate::automation::TmuxChoice::Attach {
                session_name: Some("claude".into())
            })
        );
        assert_eq!(a.commands.as_ref().unwrap()[0].text, "echo 'hi'");
        assert_eq!(a.commands.as_ref().unwrap()[0].delay_ms, Some(500));
        assert_eq!(a.work_dir.as_deref(), Some("/srv"));
        assert_eq!(a.env.as_ref().unwrap()[0].key, "RUST_LOG");
        assert_eq!(a.inter_delay_ms, None, "未设的字段不能被写成 0");
    }

    #[test]
    fn group_automation_survives_save_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let g;
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            g = v.add_group("生产".into());
            v.group_mut(g).unwrap().automation.tmux = Some(crate::automation::TmuxChoice::Off);
            v.save().unwrap();
        }
        let v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        assert_eq!(
            v.groups()[0].automation.tmux,
            Some(crate::automation::TmuxChoice::Off),
            "显式 Off 必须能落盘再读回,不能被当成未设写没"
        );
    }

    #[test]
    fn resolve_for_carries_automation_from_group() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let gid = v.add_group("生产".into());
        v.group_mut(gid).unwrap().automation.tmux = Some(crate::automation::TmuxChoice::Attach {
            session_name: Some("shared".into()),
        });
        let mut d = draft();
        d.identity.group_id = Some(gid);
        let id = v.add(d, "2026-08-06T00:00:00Z");

        let got = v.resolve_for(id).unwrap();
        assert_eq!(
            got.automation.tmux,
            Some(crate::automation::TmuxChoice::Attach {
                session_name: Some("shared".into())
            }),
            "分组的 tmux 设置应经 resolve_for 透出"
        );
    }

    #[test]
    fn update_replaces_automation() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let mut d = draft();
        d.automation.tmux = Some(crate::automation::TmuxChoice::Attach {
            session_name: Some("old".into()),
        });
        let id = v.add(d, "t");

        let mut d2 = draft();
        d2.automation.tmux = Some(crate::automation::TmuxChoice::Off);
        v.update(id, d2, "t2").unwrap();

        assert_eq!(
            v.get(id).unwrap().automation.tmux,
            Some(crate::automation::TmuxChoice::Off),
            "update 必须把 automation 一起替换掉"
        );
    }

    /// v<5 的真实文件:私钥只有一个**路径**。
    fn v4_with_key_path(path: &str) -> String {
        format!(
            r#"
schema_version = 4

[[session]]
id = 1
modified_at = "t"

[session.identity]
name = "a"

[session.connection]
host = "h"
port = 22
protocol = "ssh"

[session.auth]
user = "u"
kind = "public_key"
path = "{path}"
has_passphrase = false
"#
        )
    }

    /// v4→v5 迁移的主路径:打开时把路径指向的**私钥内容**读进加密侧车,
    /// 并把路径本身从 sessions.toml 里抹掉。
    ///
    /// 三条断言缺一不可:内容进了侧车(否则公钥会话直接连不上)、路径不再落盘
    /// (这是本次改动的全部目的)、私钥内容没跟着落进明文 TOML(那比留路径更糟)。
    #[test]
    fn opening_a_v4_file_imports_the_key_file_content_and_drops_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let key_file = dir.path().join("id_ed25519");
        let body = "-----BEGIN OPENSSH PRIVATE KEY-----\nMIGRATED-BODY\n-----END OPENSSH PRIVATE KEY-----\n";
        std::fs::write(&key_file, body).unwrap();
        std::fs::write(
            dir.path().join("sessions.toml"),
            v4_with_key_path(&key_file.display().to_string()),
        )
        .unwrap();

        let v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        assert_eq!(
            v.secret(SessionId(1))
                .and_then(|s| s.private_key.as_deref()),
            Some(body),
            "私钥内容必须被读进加密侧车"
        );

        let on_disk = std::fs::read_to_string(dir.path().join("sessions.toml")).unwrap();
        assert!(
            !on_disk.contains("id_ed25519"),
            "迁移后 sessions.toml 里不该再有私钥路径: {on_disk}"
        );
        assert!(
            !on_disk.contains("MIGRATED-BODY"),
            "私钥内容绝不能落进明文 sessions.toml: {on_disk}"
        );
        assert!(on_disk.contains(&format!("schema_version = {CURRENT_SCHEMA}")));
    }

    /// 私钥文件已经不在了(被删/挪走/权限不足)时,库仍必须能打开 —— 整个
    /// 会话库因为一个私钥文件没了就打不开,用户连进去改都改不了。
    /// 降级后的表现是「这条会话没有私钥」,由 UI 提示重新导入。
    #[test]
    fn an_unreadable_legacy_key_file_degrades_to_no_key_instead_of_failing_to_open() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("sessions.toml"),
            v4_with_key_path("/definitely/not/here/id_rsa"),
        )
        .unwrap();

        let v = Vault::open(dir.path().to_path_buf(), &key())
            .expect("私钥文件读不到不该让整个库打不开");
        assert!(
            v.secret(SessionId(1))
                .and_then(|s| s.private_key.as_ref())
                .is_none(),
            "读不到就该是「没有私钥」,不能塞一个假值进去"
        );
        assert_eq!(v.list().len(), 1, "会话本身必须保留下来供用户重新导入");
    }

    /// 已经在侧车里的私钥**不能**被旧路径覆盖。用户有可能先用新版导入过一次
    /// 私钥、之后又打开了一份还带 path 的旧文件(比如从备份恢复 sessions.toml);
    /// 让路径赢会把用户刚导入的、可能已经轮换过的私钥换成一把旧钥匙。
    #[test]
    fn an_already_imported_private_key_is_not_overwritten_by_the_legacy_path() {
        let dir = tempfile::tempdir().unwrap();
        let key_file = dir.path().join("id_ed25519");
        std::fs::write(&key_file, "OLD-KEY-FROM-FILE").unwrap();
        std::fs::write(
            dir.path().join("sessions.toml"),
            v4_with_key_path(&key_file.display().to_string()),
        )
        .unwrap();
        // 先造出一份「侧车里已有私钥」的状态:直接写 secrets.enc 太绕,
        // 借一次正常的 open+update 把新私钥存进去,再把 sessions.toml 换回 v4。
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            let mut d = draft();
            d.auth = Auth::inline(
                "u",
                AuthKind::PublicKey {
                    has_passphrase: false,
                },
            );
            d.secret = Some(SecretEntry {
                password: None,
                passphrase: None,
                proxy_password: None,
                private_key: Some("NEW-KEY-ALREADY-IMPORTED".into()),
            });
            v.update(SessionId(1), d, "t2").unwrap();
            v.save().unwrap();
        }
        std::fs::write(
            dir.path().join("sessions.toml"),
            v4_with_key_path(&key_file.display().to_string()),
        )
        .unwrap();

        let v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        assert_eq!(
            v.secret(SessionId(1))
                .and_then(|s| s.private_key.as_deref()),
            Some("NEW-KEY-ALREADY-IMPORTED"),
            "侧车里已有的私钥不该被旧路径里的内容覆盖"
        );
    }

    // ---- F121 手动排序 --------------------------------------------------

    /// F121:组内前移。`before` 指向谁,就插在谁**前面**。
    ///
    /// 自证会变红:把实现里「先 remove 再定位 before」改成「先定位再 remove」——
    /// 目标在被拖走那条右边时会差一位。
    #[test]
    fn move_session_puts_the_record_right_before_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let mut names = Vec::new();
        for n in ["a", "b", "c"] {
            let mut d = draft();
            d.identity.name = n.into();
            names.push(v.add(d, "2026-08-16T00:00:00Z"));
        }
        // c 挪到 a 前面 → c, a, b
        v.move_session(names[2], None, Some(names[0])).unwrap();
        let order: Vec<&str> = v.list().iter().map(|r| r.identity.name.as_str()).collect();
        assert_eq!(order, vec!["c", "a", "b"]);

        // a 挪到 b 前面(目标在自己右边)→ c, a, b 不变
        v.move_session(names[0], None, Some(names[1])).unwrap();
        let order: Vec<&str> = v.list().iter().map(|r| r.identity.name.as_str()).collect();
        assert_eq!(
            order,
            vec!["c", "a", "b"],
            "先定位再 remove 会把 a 插到 b 后面"
        );
    }

    /// `before = None` = 挪到末尾。组内最后一行的下半区落点走这条。
    #[test]
    fn move_session_with_no_target_goes_to_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let mut ids = Vec::new();
        for n in ["a", "b", "c"] {
            let mut d = draft();
            d.identity.name = n.into();
            ids.push(v.add(d, "2026-08-16T00:00:00Z"));
        }
        v.move_session(ids[0], None, None).unwrap();
        let order: Vec<&str> = v.list().iter().map(|r| r.identity.name.as_str()).collect();
        assert_eq!(order, vec!["b", "c", "a"]);
    }

    /// 跨组拖动:顺带改 `group_id`。位置与组两件事一个入口做完 ——
    /// 分两次调用会在中间留下一个「已经改了组、还没挪位置」的可观察状态。
    #[test]
    fn move_session_across_groups_sets_the_group_too() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let gid = v.add_group("生产".into());
        let a = v.add(draft(), "2026-08-16T00:00:00Z");
        v.move_session(a, Some(gid), None).unwrap();
        assert_eq!(v.get(a).unwrap().identity.group_id, Some(gid));
    }

    /// 拖到自己身上 = 什么都不做,**不报错**。UI 侧已经挡了一道,
    /// 这里再挡一道:报错会让上层弹一个用户看不懂的失败提示。
    #[test]
    fn move_session_onto_itself_is_a_no_op() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let a = v.add(draft(), "2026-08-16T00:00:00Z");
        let b = v.add(draft(), "2026-08-16T00:00:00Z");
        v.move_session(a, None, Some(a)).unwrap();
        assert_eq!(
            v.list().iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![a, b]
        );
    }

    /// `before` 指向一条已经不存在的记录(别处刚删掉)→ 落到末尾,不报错。
    #[test]
    fn move_session_with_a_dangling_target_falls_back_to_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let a = v.add(draft(), "2026-08-16T00:00:00Z");
        let b = v.add(draft(), "2026-08-16T00:00:00Z");
        v.move_session(a, None, Some(SessionId(9999))).unwrap();
        assert_eq!(
            v.list().iter().map(|r| r.id).collect::<Vec<_>>(),
            vec![b, a]
        );
    }

    /// 被拖的记录不存在 → `Err`。这一条是真错误(UI 手上的 id 来自本帧列表)。
    #[test]
    fn move_session_reports_a_missing_record() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        assert!(v.move_session(SessionId(9999), None, None).is_err());
    }

    /// 换位置不算「改了这条会话」——`modified_at` 不许动(同 `set_group` 的理由)。
    ///
    /// 自证会变红:在 `move_session` 里补一句写 `modified_at`。
    #[test]
    fn move_session_does_not_touch_modified_at() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let a = v.add(draft(), "2026-08-16T00:00:00Z");
        let b = v.add(draft(), "2026-08-16T00:00:00Z");
        let before = v.get(a).unwrap().modified_at.clone();
        v.move_session(a, None, Some(b)).unwrap();
        assert_eq!(v.get(a).unwrap().modified_at, before);
    }

    /// F402:`TunnelId` 最高位为 1 的保留区(隐藏隧道)不可能经 sessions.toml 进库。
    /// TOML 整数是 i64,2^63 起装不下;迁移包/云备份导入走同一个解析,同样进不来。
    /// 若有人把 id 改成字符串或 u128 存储,这条会红,提醒他补「拒收保留区」的显式检查。
    #[test]
    fn a_tunnel_id_in_the_hidden_space_cannot_be_loaded_from_toml() {
        let doc = |id: &str| {
            format!(
                "schema_version = 99\n[[tunnel]]\nid = {id}\nsession_id = 1\nlisten_port = 1\nkind = \"dynamic\"\n"
            )
        };
        // 对照:同一份文档用普通 id 必须能解析,否则下面的失败可能另有原因(假绿)
        let ok = toml::from_str::<SessionsFile>(&doc("1")).expect("普通 id 应能解析");
        assert_eq!(ok.tunnel.len(), 1);
        // 2^63:i64 装不下的最小值
        assert!(toml::from_str::<SessionsFile>(&doc("9223372036854775808")).is_err());
    }

    /// F410:v15 的库打开即升到 16 —— 留 `.bak`、内容不变、单线路。
    ///
    /// 自证会变红:把 `CURRENT_SCHEMA` 改回 15(`.bak` 不再产生)。
    #[test]
    fn a_v15_library_is_backed_up_and_reads_as_single_route_sessions() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
            v.add(draft_pw("A", "pw"), "2026-12-17T00:00:00Z");
            v.save().unwrap();
        }
        let path = dir.path().join("sessions.toml");
        let now = fs::read_to_string(&path).unwrap();
        let old = now.replace(
            &format!("schema_version = {CURRENT_SCHEMA}"),
            "schema_version = 15",
        );
        assert_ne!(old, now, "夹具没改到版本号");
        fs::write(&path, &old).unwrap();

        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join("sessions.toml.bak")).unwrap(),
            old,
            "升级前必须留下原文件"
        );
        assert!(v.list()[0].routes.is_empty());
        assert_eq!(
            v.secret(v.list()[0].id).unwrap().password.as_deref(),
            Some("pw")
        );
        v.save().unwrap();
        assert!(fs::read_to_string(&path)
            .unwrap()
            .contains("schema_version = 16"));
    }

    fn extra_route(host: &str, port: u16) -> crate::route::Route {
        crate::route::Route {
            label: None,
            host: host.into(),
            port,
            network: crate::network::NetworkPrefs::default(),
        }
    }

    /// F410:编辑器保存(`update`)拿的是不含线路的 `SessionDraft` —— 第 2 条起的
    /// 线路与第 1 条的标签**必须留着**。R4 之前没有任何界面能把它们配回来。
    ///
    /// 自证会变红:在 `update` 里加一句 `rec.routes.clear();`。
    #[test]
    fn saving_from_the_editor_does_not_wipe_extra_routes() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = v.add(draft_pw("A", "pw"), "t0");
        let mut all = v.get(id).unwrap().all_routes();
        all[0].label = Some("公司".into());
        all.push(extra_route("127.0.0.1", 47317));
        v.set_routes(id, all, "t1").unwrap();

        v.update(id, draft_pw("A 改名", "pw"), "t2").unwrap();
        let rec = v.get(id).unwrap();
        assert_eq!(rec.routes, vec![extra_route("127.0.0.1", 47317)]);
        assert_eq!(rec.route_label.as_deref(), Some("公司"));
    }

    /// 克隆把线路一起带走(线路是配置,不是用量)。
    #[test]
    fn cloning_a_session_carries_its_routes() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = v.add(draft_pw("A", "pw"), "t0");
        let mut all = v.get(id).unwrap().all_routes();
        all.push(extra_route("127.0.0.1", 47317));
        v.set_routes(id, all, "t1").unwrap();
        let copy = v.clone_session(id, "t2").unwrap();
        assert_eq!(v.get(copy).unwrap().routes.len(), 1);
    }

    /// `set_routes` 先校验、通过了才写;不存在的会话报 `NotFound`。
    #[test]
    fn set_routes_validates_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let id = v.add(draft_pw("A", "pw"), "t0");
        let proxied = |p: &str| {
            let mut r = extra_route("h", 22);
            r.network.proxy = Some(crate::network::ProxyChoice::Socks5(
                crate::network::ProxyEndpoint {
                    host: p.into(),
                    port: 1080,
                    user: Some("u".into()),
                },
            ));
            r
        };
        let err = v
            .set_routes(id, vec![proxied("p1"), proxied("p2")], "t1")
            .unwrap_err();
        assert!(err.to_string().contains("代理"), "{err}");
        assert!(v.get(id).unwrap().routes.is_empty(), "拒绝时不许改动");
        assert_eq!(v.get(id).unwrap().modified_at, "t0");
        assert!(v
            .set_routes(SessionId(999), vec![extra_route("h", 22)], "t1")
            .is_err());
    }

    /// F410:合并后被并入方的密文条目必须消失,保留方的内联密码还在。
    ///
    /// 自证会变红:删掉 `merge_sessions` 里 `self.secrets.remove(&absorb...)`。
    #[test]
    fn merging_moves_secrets_and_leaves_no_orphan() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let a = v.add(draft_pw("A", "pw"), "t");
        let b = v.add(draft_pw("B", "pw"), "t");
        let mut all = v.get(b).unwrap().all_routes();
        all[0].host = "other".into();
        v.set_routes(b, all, "t").unwrap();
        // 准入要求两边都主动连上过(D7)。
        v.touch_session_connected(a, "2026-12-01T00:00:00Z");
        v.touch_session_connected(b, "2026-12-01T00:00:00Z");
        let fp = |_: &str, _: u16| Some("SHA256:X".to_string());
        v.merge_sessions(a, b, &fp, "now").unwrap();
        assert!(v.secret(b).is_none());
        assert_eq!(v.secret(a).unwrap().password.as_deref(), Some("pw"));
        assert_eq!(v.get(a).unwrap().all_routes().len(), 2);
        // 明文不落盘的既有守护(f70)靠 save 路径保证,这里只确认能存能开。
        v.save().unwrap();
        let v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        assert!(v.get(b).is_none());
    }

    /// F411:第 1 条线路的解析结果必须与 F411 之前的 `resolve_for` + `expand_jump_chain`
    /// 逐字段相同 —— 单线路设备的拨号不许因本片改变。
    #[test]
    fn the_first_route_path_matches_the_legacy_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let gid = v.add_group("生产".into());
        v.group_mut(gid).unwrap().network = crate::network::NetworkPrefs {
            proxy: Some(crate::network::ProxyChoice::Socks5(
                crate::network::ProxyEndpoint {
                    host: "127.0.0.1".into(),
                    port: 7891,
                    user: None,
                },
            )),
            jump: None,
        };
        let jump_id = v.add(draft(), "2026-07-31T00:00:00Z");
        let mut d = draft();
        d.identity.group_id = Some(gid);
        d.connection.host = "target".into();
        d.network.jump = Some(vec![crate::network::JumpRef(jump_id)]);
        let id = v.add(d, "2026-07-31T00:00:00Z");

        let paths = v.route_paths(id).unwrap();
        assert_eq!(paths.len(), 1);
        let legacy = v.resolve_for(id).unwrap();
        assert!(legacy.proxy.is_some(), "夹具须真带分组代理");
        assert_eq!(paths[0].proxy, legacy.proxy);
        let jumps: Vec<_> = paths[0]
            .jumps
            .as_ref()
            .unwrap()
            .iter()
            .map(|r| r.id)
            .collect();
        let legacy_jumps: Vec<_> = v
            .expand_jump_chain(id)
            .unwrap()
            .iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(jumps, vec![jump_id]);
        assert_eq!(jumps, legacy_jumps);
        let rec = v.get(id).unwrap();
        assert_eq!(
            (paths[0].host.as_str(), paths[0].port),
            (rec.connection.host.as_str(), rec.connection.port)
        );
    }

    #[test]
    fn each_route_resolves_its_own_network_and_a_dangling_jump_fails_only_that_route() {
        use crate::network::{JumpRef, NetworkPrefs};
        use crate::route::Route;
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let a = v.add(draft(), "2026-07-31T00:00:00Z");
        let mut dj = draft();
        dj.identity.name = "跳板甲".into();
        let j = v.add(dj, "2026-07-31T00:00:00Z");
        let mut routes = v.get(a).unwrap().all_routes();
        routes.push(Route {
            label: None,
            host: "10.0.0.9".into(),
            port: 22,
            network: NetworkPrefs {
                jump: Some(vec![JumpRef(j)]),
                ..Default::default()
            },
        });
        routes.push(Route {
            label: Some("备用".into()),
            host: "10.0.0.10".into(),
            port: 2222,
            network: NetworkPrefs {
                jump: Some(vec![JumpRef(SessionId(99))]),
                ..Default::default()
            },
        });
        v.set_routes(a, routes, "2026-07-31T00:00:01Z").unwrap();
        let p = v.route_paths(a).unwrap();
        assert_eq!(p.len(), 3);
        assert!(p[0].jumps.as_ref().unwrap().is_empty());
        assert_eq!(p[0].label, "直连");
        assert_eq!(
            p[1].jumps
                .as_ref()
                .unwrap()
                .iter()
                .map(|r| r.id)
                .collect::<Vec<_>>(),
            vec![j]
        );
        assert_eq!(p[1].label, "经「跳板甲」");
        assert!(p[2].jumps.is_err(), "悬空跳板只坏这一条线路");
        assert_eq!(p[2].label, "备用", "用户起的名字优先");
    }

    #[test]
    fn a_route_that_jumps_through_its_own_device_is_a_cycle() {
        use crate::network::{JumpRef, NetworkPrefs};
        use crate::route::Route;
        let dir = tempfile::tempdir().unwrap();
        let mut v = Vault::open(dir.path().to_path_buf(), &key()).unwrap();
        let a = v.add(draft(), "2026-07-31T00:00:00Z");
        let mut routes = v.get(a).unwrap().all_routes();
        routes.push(Route {
            label: None,
            host: "x".into(),
            port: 22,
            network: NetworkPrefs {
                jump: Some(vec![JumpRef(a)]),
                ..Default::default()
            },
        });
        v.set_routes(a, routes, "2026-07-31T00:00:01Z").unwrap();
        let p = v.route_paths(a).unwrap();
        assert!(
            matches!(p[1].jumps, Err(StoreError::JumpCycle(..))),
            "{:?}",
            p[1].jumps
        );
    }
}
