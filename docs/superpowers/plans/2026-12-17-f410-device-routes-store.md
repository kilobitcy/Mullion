# F410 设备多线路:store 数据层(R1) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让 `mullion-store` 能存、读、校验「一条会话含多条线路」,并提供把两条会话合并成一台设备的纯函数(含准入、结果、引用改写)。

**Architecture:** `SessionRecord` 新增 `route_label` + `routes`(第 2 条起的线路);第 1 条线路仍是 `connection.host/port` + `network`。新文件 `route.rs` 放线路类型与校验,`merge.rs` 放合并纯函数;`Vault` 只做薄封装。schema 15 → 16,零迁移代码。本片不改任何拨号行为、不动 UI。

**Tech Stack:** Rust、serde + toml 0.8、time 0.3(已在依赖里)。不引新依赖。

设计文档:`docs/superpowers/specs/2026-12-17-device-routes-design.md`(§3、§4、D5/D7/D8/D9/D10)。

---

## 范围

**本片做**:数据模型、schema 16、线路校验、合并准入/结果/引用改写(限 `sessions.toml` + `secrets.enc` 内的引用)、`Vault` 封装、ADR-016、spec 登记。

**本片不做(留给后续片,别顺手写)**:
- 选路器、按线路拨号、多线路跳板链的拨号期展开(R2)。
- 布局文件/历史文件/F402 隐藏隧道与授权标记里的会话 id 改写,备份,跨实例「有连接在用」的准入(R5,在 app 侧编排)。
- 任何 UI(R4/R5)。`SessionDraft` **不加**线路字段(R4 再加);本片保证 `Vault::update` 不会把线路冲掉。
- 不 bump 版本、不发版:schema 16 随本片进库,桌面 Release 要等 R2 的手机版先发(设计 §7 次序约束)。

**与设计文档的两处细化(已同步改进设计文档)**:
1. 第 1 条线路的标签存在 `SessionRecord.route_label`(设计只写了 `Route.label`,没说第 1 条存哪)。
2. D9「至多一条线路带认证代理」落成判据:**各线路生效的认证代理端点(host, port, user)去重后不超过一个**。两条线路都继承分组的同一个认证代理是合法的——一格口令服务一个端点。

## 文件结构

| 文件 | 职责 |
|---|---|
| `crates/mullion-store/src/route.rs`(新) | `Route`、`RouteIssue`、`SessionRecord` 的线路访问器、生效网络、认证代理校验 |
| `crates/mullion-store/src/merge.rs`(新) | `MergeRefusal`、`MergePlan`、`DroppedField`、`Tables`、`check_admission`、`plan`、`apply` |
| `crates/mullion-store/src/model.rs` | `SessionRecord` 加两个字段;`CURRENT_SCHEMA = 16` 与文档 |
| `crates/mullion-store/src/vault.rs` | `set_routes`、`preview_merge`、`merge_sessions`;两条守护测试 |
| `crates/mullion-store/src/jump.rs` | 仅加一条 D8 守护测试 |
| `crates/mullion-store/src/{migrate,project}.rs` | 钉版本号的守护改 16 |
| `crates/mullion-store/src/lib.rs` | `pub mod` + `pub use` |
| `crates/mullion-store/tests/f410_merge_real_shape.rs`(新) | 真实配置形状的端到端(Vault 建库 → 合并 → 落盘 → 重开) |
| 全工作区约 45 处 `SessionRecord { .. }` 字面量 | 机械补两个字段 |
| `docs/adr-016-session-is-device-with-routes.md`(新)、`spec.md` | 决策记录与 F410~F414 登记 |

所有命令在仓库根 `/data/Mullion` 下执行。提交信息中文,结尾带:

```
Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>
```

---

### Task 1: `Route` 类型与 `SessionRecord` 的两个新字段

**Files:**
- Create: `crates/mullion-store/src/route.rs`
- Modify: `crates/mullion-store/src/model.rs`(`SessionRecord`,约 94 行之后)
- Modify: `crates/mullion-store/src/lib.rs`
- Modify: 全工作区的 `SessionRecord { .. }` 字面量

- [ ] **Step 1: 新建 `route.rs`,先只放类型与失败测试**

```rust
//! F410:一条会话(= 一台设备)的多条线路。只放数据类型与纯判定,零 IO。
//!
//! 设计见 `docs/superpowers/specs/2026-12-17-device-routes-design.md` 与 ADR-016。
//!
//! **第 1 条线路不在 `routes` 里**:它仍是 `SessionRecord.connection.host/port` +
//! `SessionRecord.network`,标签在 `SessionRecord.route_label`。这样单线路会话
//! 写出的 TOML 与 v15 逐字节相同,全库读主机/端口的既有代码也不用同时改。

use serde::{Deserialize, Serialize};

use crate::network::NetworkPrefs;

/// 到达同一台设备的一种方式。**不带凭据**(设计 D2):凭据是设备级的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    /// 空 = 界面自动起名(「直连」/「经〈跳板名〉」/「经代理」)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub host: String,
    pub port: u16,
    /// 这条线路自己的跳板/代理。字段为 `None` 仍表示继承分组。
    #[serde(default)]
    pub network: NetworkPrefs,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SessionsFile;

    /// 一条单线路会话。用结构体建再序列化,不手抄 TOML ——
    /// `Auth` 的磁盘形状是手写 serde(`source` 键),抄错了测的就不是真实形状。
    fn single() -> SessionsFile {
        SessionsFile {
            schema_version: crate::model::CURRENT_SCHEMA,
            group: Vec::new(),
            session: vec![crate::model::SessionRecord {
                id: crate::model::SessionId(1),
                modified_at: "t".into(),
                identity: crate::model::Identity {
                    name: "A".into(),
                    note: String::new(),
                    group_id: None,
                    tags: Vec::new(),
                },
                connection: crate::model::Connection {
                    host: "a.example".into(),
                    port: 22,
                    protocol: crate::model::Protocol::Ssh,
                },
                auth: crate::credential::Auth::inline("u", crate::model::AuthKind::Password),
                terminal: Default::default(),
                appearance: Default::default(),
                network: Default::default(),
                automation: Default::default(),
                sftp: Default::default(),
                last_connected_at: None,
                route_label: None,
                routes: Vec::new(),
            }],
            tunnel: Vec::new(),
            credential: Vec::new(),
            project: Vec::new(),
        }
    }

    /// v15 写出的文件长什么样:单线路会话序列化后把版本号改回 15。
    fn v15_text() -> String {
        toml::to_string_pretty(&single()).unwrap().replace(
            &format!("schema_version = {}", crate::model::CURRENT_SCHEMA),
            "schema_version = 15",
        )
    }

    /// 旧文件没有 `routes`/`route_label` → 读成单线路,不报错。
    #[test]
    fn an_old_file_without_routes_reads_as_a_single_route_session() {
        let f: SessionsFile = toml::from_str(&v15_text()).unwrap();
        assert!(f.session[0].routes.is_empty());
        assert!(f.session[0].route_label.is_none());
    }

    /// 单线路会话写出去**不出现** `routes` 与 `route_label` 两个键
    /// (与 v15 的字节形状一致,升级后 diff 里只有版本号)。
    #[test]
    fn a_single_route_session_writes_no_route_keys() {
        let s = toml::to_string_pretty(&single()).unwrap();
        assert!(!s.contains("routes"), "{s}");
        assert!(!s.contains("route_label"), "{s}");
    }

    /// 多线路往返:第 2 条线路连同它自己的跳板、标签原样读回。
    ///
    /// 自证会变红:给 `SessionRecord.routes` 加 `#[serde(skip)]`。
    #[test]
    fn a_multi_route_session_round_trips() {
        let mut f = single();
        f.session[0].route_label = Some("公司".into());
        f.session[0].routes.push(Route {
            label: Some("在家".into()),
            host: "127.0.0.1".into(),
            port: 47317,
            network: NetworkPrefs {
                proxy: None,
                jump: Some(vec![crate::network::JumpRef(crate::model::SessionId(6))]),
            },
        });
        let s = toml::to_string_pretty(&f).unwrap();
        assert!(s.contains("[[session.routes]]"), "{s}");
        let back: SessionsFile = toml::from_str(&s).unwrap();
        assert_eq!(back.session, f.session);
    }
}
```

- [ ] **Step 2: `lib.rs` 接线**

在 `pub mod project_view;` 之后加 `pub mod route;`;在 `pub use project::{` 那一组之后加:

```rust
pub use route::Route;
```

- [ ] **Step 3: 跑测试确认失败**

Run: `cargo test -p mullion-store route:: 2>&1 | tail -20`
Expected: 编译失败,`no field routes on type SessionRecord` / `no field route_label`。

- [ ] **Step 4: `model.rs` 的 `SessionRecord` 末尾加两个字段**

接在 `pub last_connected_at: Option<String>,` 之后:

```rust
    /// F410:第 1 条线路的标签(第 1 条线路本身就是 `connection.host/port` +
    /// `network`)。`None` = 界面自动起名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_label: Option<String>,
    /// F410:第 2 条起的线路,按**尝试顺序**排(设计 D5:完全按用户排的顺序)。
    /// 单线路会话为空,不写出这个键。
    ///
    /// **升了 schema(v16)**:旧客户端读到会把它当未知字段丢掉再写回,
    /// 用户配的线路静默消失,丢了不会自愈。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<crate::route::Route>,
```

- [ ] **Step 5: 机械补全工作区的字面量**

```bash
grep -rlE "^\s*last_connected_at: [^,]*,$" --include=*.rs crates \
  | xargs sed -i -E 's/^(\s*)(last_connected_at: [^,]*,)$/\1\2\n\1route_label: None,\n\1routes: Vec::new(),/'
cargo check --workspace --all-targets 2>&1 | grep -E "^error" -A8 | head -60
```

Expected: 无 `error`。若有:
- `missing fields route_label, routes`:那处字面量的 `last_connected_at` 值跨行,sed 没匹配到,手工补两行。
- `struct X has no field named routes`:sed 误伤了别的结构体里同名的 `last_connected_at`,把那两行删掉。

Windows 专属代码在 Linux 上不参与编译,另查一遍:

```bash
cargo check --target x86_64-pc-windows-gnu -p mullion-app 2>&1 | grep -E "^error" -A8 | head -40
```

Expected: 无输出。

- [ ] **Step 6: 跑测试确认通过**

Run: `cargo test -p mullion-store route:: 2>&1 | grep -E "test result|FAILED|panicked"`
Expected: `test result: ok. 3 passed`

- [ ] **Step 7: 提交**

```bash
cargo fmt
git add -A crates
git commit -m "feat(store): 会话记录加线路列表 routes 与 route_label (F410)"
```

---

### Task 2: schema 升 16

**Files:**
- Modify: `crates/mullion-store/src/model.rs`(`CURRENT_SCHEMA` 及其文档,约 268~283 行)
- Modify: `crates/mullion-store/src/migrate.rs:262-264`、`crates/mullion-store/src/project.rs:533-535`
- Modify: `crates/mullion-store/src/vault.rs`(tests 模块末尾加一条)

- [ ] **Step 1: 把两条钉版本号的守护改成 16(先红)**

`migrate.rs`:

```rust
    #[test]
    fn current_schema_is_sixteen() {
        assert_eq!(crate::model::CURRENT_SCHEMA, 16);
    }
```

`project.rs` 的 `the_schema_version_is_bumped_so_old_clients_refuse_instead_of_dropping_projects`:断言改为 `16`,文档注释末尾补一句「再升到 16(F410,`[[session.routes]]`)」。

- [ ] **Step 2: `vault.rs` tests 模块加 v15 → v16 的升级测试**

```rust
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
        assert_eq!(v.secret(v.list()[0].id).unwrap().password.as_deref(), Some("pw"));
        v.save().unwrap();
        assert!(fs::read_to_string(&path).unwrap().contains("schema_version = 16"));
    }
```

- [ ] **Step 3: 跑测试确认失败**

Run: `cargo test -p mullion-store -- current_schema_is_sixteen the_schema_version_is_bumped a_v15_library 2>&1 | grep -E "test result|FAILED|panicked"`
Expected: 3 条 FAILED。

- [ ] **Step 4: 升号并写理由**

`model.rs`:在 `pub const CURRENT_SCHEMA` 上方文档的 v15 那段之后插入一段,并把常量改成 16:

```rust
/// v16 = v15 + `[[session.routes]]` 与 `session.route_label`(F410):一条会话
/// 可含多条线路。
///
/// 同样**没有一行迁移转换代码**(旧文件没这两个键 → `serde(default)` 补空)。
/// **无条件升号**,不做「单线路保持 15」:写盘恒盖 `CURRENT_SCHEMA`、加载以
/// `< CURRENT_SCHEMA` 判迁移并覆盖 `.bak`,条件式版本与这套机制冲突(设计 D10)。
/// 升号理由同 v12:线路是用户配的,旧客户端丢掉再写回不会自愈。
```

```rust
pub const CURRENT_SCHEMA: u32 = 16;
```

- [ ] **Step 5: 跑 store 全部测试**

Run: `cargo test -p mullion-store > /tmp/test.log 2>&1; grep -nE "test result|FAILED|panicked" /tmp/test.log`
Expected: 全部 `ok`。若有别的测试写死了 `15`(本计划写作时只查到上面两处),按同样方式改成 16。

- [ ] **Step 6: 提交**

```bash
git add crates/mullion-store
git commit -m "feat(store): schema 升 16,旧客户端拒读多线路文件 (F410)"
```

---

### Task 3: 线路访问器、生效网络、认证代理校验

**Files:**
- Modify: `crates/mullion-store/src/route.rs`
- Modify: `crates/mullion-store/src/lib.rs`

- [ ] **Step 1: 写失败测试(加进 `route.rs` 的 tests 模块)**

```rust
    use crate::group::GroupRecord;
    use crate::model::{GroupId, SessionId};
    use crate::network::{JumpRef, ProxyChoice, ProxyEndpoint};

    fn route(host: &str, port: u16) -> Route {
        Route {
            label: None,
            host: host.into(),
            port,
            network: NetworkPrefs::default(),
        }
    }

    fn auth_proxy(host: &str) -> ProxyChoice {
        ProxyChoice::Socks5(ProxyEndpoint {
            host: host.into(),
            port: 1080,
            user: Some("u".into()),
        })
    }

    fn group_with(network: NetworkPrefs) -> GroupRecord {
        GroupRecord {
            id: GroupId(1),
            name: "g".into(),
            tags: Vec::new(),
            terminal: Default::default(),
            appearance: Default::default(),
            network,
            automation: Default::default(),
        }
    }

    /// 第 1 条线路由 connection + network + route_label 合成,其后接 `routes`。
    #[test]
    fn all_routes_puts_the_connection_first() {
        let mut f = single();
        let rec = &mut f.session[0];
        rec.route_label = Some("公司".into());
        rec.routes.push(route("127.0.0.1", 47317));
        let all = rec.all_routes();
        assert_eq!(all.len(), 2);
        assert_eq!((all[0].host.as_str(), all[0].port), ("a.example", 22));
        assert_eq!(all[0].label.as_deref(), Some("公司"));
        assert_eq!(all[1].port, 47317);
    }

    /// `set_routes` 是 `all_routes` 的逆:第 1 条写回 connection/network/route_label。
    /// 协议留在设备层,不被线路动到。
    #[test]
    fn set_routes_is_the_inverse_of_all_routes() {
        let mut f = single();
        let rec = &mut f.session[0];
        let mut second = route("b.example", 2222);
        second.label = Some("备用".into());
        rec.set_routes(vec![second.clone(), route("a.example", 22)])
            .unwrap();
        assert_eq!(rec.connection.host, "b.example");
        assert_eq!(rec.connection.port, 2222);
        assert_eq!(rec.connection.protocol, crate::model::Protocol::Ssh);
        assert_eq!(rec.route_label.as_deref(), Some("备用"));
        assert_eq!(rec.routes, vec![route("a.example", 22)]);
        assert_eq!(rec.all_routes()[0], second);
    }

    /// 最后一条线路不可删。
    #[test]
    fn a_session_cannot_be_left_with_no_route() {
        let mut f = single();
        assert_eq!(f.session[0].set_routes(Vec::new()), Err(RouteIssue::Empty));
        assert_eq!(f.session[0].connection.host, "a.example", "拒绝时不许改动");
    }

    /// 线路自己没设的,取分组的;设了的(含显式直连)以线路为准。
    #[test]
    fn effective_network_falls_back_to_the_group() {
        let g = group_with(NetworkPrefs {
            proxy: Some(auth_proxy("p")),
            jump: Some(vec![JumpRef(SessionId(6))]),
        });
        let inherit = route("h", 22);
        assert_eq!(
            effective_network(&inherit, Some(&g)),
            (Some(auth_proxy("p")), vec![JumpRef(SessionId(6))])
        );
        let mut explicit = route("h", 22);
        explicit.network = NetworkPrefs {
            proxy: Some(ProxyChoice::Direct),
            jump: Some(Vec::new()),
        };
        assert_eq!(
            effective_network(&explicit, Some(&g)),
            (Some(ProxyChoice::Direct), Vec::new())
        );
        assert!(is_plain(&explicit, Some(&g)));
        assert!(!is_plain(&inherit, Some(&g)));
        assert!(is_plain(&inherit, None));
    }

    /// D9:一格代理口令只能服务一个认证代理端点。
    ///
    /// 自证会变红:把 `validate_routes` 里的 `> 1` 改成 `> 2`。
    #[test]
    fn two_different_authenticated_proxies_are_refused() {
        let mut a = route("h", 22);
        a.network.proxy = Some(auth_proxy("p1"));
        let mut b = route("h2", 22);
        b.network.proxy = Some(auth_proxy("p2"));
        assert_eq!(
            validate_routes(&[a.clone(), b], None),
            Err(RouteIssue::TooManyAuthProxies)
        );
        // 同一个端点出现两次不算两个。
        assert_eq!(validate_routes(&[a.clone(), a], None), Ok(()));
    }

    /// 两条线路都继承分组的同一个认证代理:合法。
    #[test]
    fn two_routes_inheriting_the_same_group_proxy_are_fine() {
        let g = group_with(NetworkPrefs {
            proxy: Some(auth_proxy("p")),
            jump: None,
        });
        assert_eq!(
            validate_routes(&[route("h", 22), route("h2", 22)], Some(&g)),
            Ok(())
        );
    }

    /// 免认证代理不占口令格,不受限制。
    #[test]
    fn unauthenticated_proxies_are_not_counted() {
        let open = |h: &str| {
            let mut r = route(h, 22);
            r.network.proxy = Some(ProxyChoice::HttpConnect(ProxyEndpoint {
                host: h.into(),
                port: 8080,
                user: None,
            }));
            r
        };
        assert_eq!(validate_routes(&[open("p1"), open("p2")], None), Ok(()));
    }
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p mullion-store route:: 2>&1 | tail -20`
Expected: 编译失败,`cannot find function effective_network` 等。

- [ ] **Step 3: 实现(加在 `route.rs` 的 `Route` 定义之后、tests 之前)**

文件头的 `use` 改成:

```rust
use serde::{Deserialize, Serialize};

use crate::group::GroupRecord;
use crate::model::SessionRecord;
use crate::network::{JumpRef, NetworkPrefs, ProxyChoice, ProxyEndpoint};
```

```rust
/// 线路列表不合法的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteIssue {
    /// 一条线路都没有。最后一条不可删。
    Empty,
    /// 生效的认证代理端点不止一个(设计 D9:代理口令每会话只有一格)。
    TooManyAuthProxies,
}

impl std::fmt::Display for RouteIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RouteIssue::Empty => write!(f, "至少要保留一条线路"),
            RouteIssue::TooManyAuthProxies => write!(
                f,
                "同一台设备的各条线路只能共用一个带用户名的代理 —— 代理口令只存一份"
            ),
        }
    }
}

impl SessionRecord {
    /// 全部线路,按尝试顺序。第 1 条由 `connection` + `network` + `route_label` 合成。
    pub fn all_routes(&self) -> Vec<Route> {
        let mut out = Vec::with_capacity(1 + self.routes.len());
        out.push(Route {
            label: self.route_label.clone(),
            host: self.connection.host.clone(),
            port: self.connection.port,
            network: self.network.clone(),
        });
        out.extend(self.routes.iter().cloned());
        out
    }

    /// 整份替换线路列表:第 1 条写回 `connection`/`network`/`route_label`,其余进
    /// `routes`。空列表拒绝,且**拒绝时不改动任何字段**。
    ///
    /// 只管结构;认证代理的约束要分组信息,走 [`validate_routes`]。
    pub fn set_routes(&mut self, routes: Vec<Route>) -> Result<(), RouteIssue> {
        let mut it = routes.into_iter();
        let first = it.next().ok_or(RouteIssue::Empty)?;
        self.connection.host = first.host;
        self.connection.port = first.port;
        self.network = first.network;
        self.route_label = first.label;
        self.routes = it.collect();
        Ok(())
    }
}

/// 一条线路**生效**的代理与跳板链:线路自己设了就用自己的,否则取分组的。
///
/// 与 `inherit::resolve` 对 `network` 分节的规则一致(第一个 `Some` 胜出)。
/// 单独写一份是因为 `Route` 不是 `PrefsLayer` —— 它没有标签/终端/外观那几节。
pub fn effective_network(
    route: &Route,
    group: Option<&GroupRecord>,
) -> (Option<ProxyChoice>, Vec<JumpRef>) {
    let proxy = route
        .network
        .proxy
        .clone()
        .or_else(|| group.and_then(|g| g.network.proxy.clone()));
    let jump = route
        .network
        .jump
        .clone()
        .or_else(|| group.and_then(|g| g.network.jump.clone()))
        .unwrap_or_default();
    (proxy, jump)
}

/// 「直连」线路:生效后既无跳板也无代理。合并时这类排前面(设计 D5)。
pub fn is_plain(route: &Route, group: Option<&GroupRecord>) -> bool {
    let (proxy, jump) = effective_network(route, group);
    jump.is_empty() && matches!(proxy, None | Some(ProxyChoice::Direct))
}

/// 各线路生效的**带用户名**代理端点,去重。
pub fn auth_proxy_endpoints(routes: &[Route], group: Option<&GroupRecord>) -> Vec<ProxyEndpoint> {
    let mut out: Vec<ProxyEndpoint> = Vec::new();
    for r in routes {
        let ep = match effective_network(r, group).0 {
            Some(ProxyChoice::Socks5(ep)) | Some(ProxyChoice::HttpConnect(ep)) => ep,
            Some(ProxyChoice::Direct) | None => continue,
        };
        if ep.user.is_some() && !out.contains(&ep) {
            out.push(ep);
        }
    }
    out
}

/// 线路列表是否合法:非空,且认证代理端点至多一个(设计 D9)。
pub fn validate_routes(routes: &[Route], group: Option<&GroupRecord>) -> Result<(), RouteIssue> {
    if routes.is_empty() {
        return Err(RouteIssue::Empty);
    }
    if auth_proxy_endpoints(routes, group).len() > 1 {
        return Err(RouteIssue::TooManyAuthProxies);
    }
    Ok(())
}
```

`lib.rs` 的导出改为:

```rust
pub use route::{Route, RouteIssue};
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p mullion-store route:: 2>&1 | grep -E "test result|FAILED|panicked"`
Expected: `test result: ok. 10 passed`

- [ ] **Step 5: 提交**

```bash
cargo fmt
git add crates/mullion-store
git commit -m "feat(store): 线路访问器、生效网络与认证代理至多一个的校验 (F410)"
```

---

### Task 4: `Vault` 不冲掉线路 + `set_routes`

**Files:**
- Modify: `crates/mullion-store/src/vault.rs`(`impl Vault` 里 `set_bookmarks` 之后;tests 模块)

- [ ] **Step 1: 写失败测试(tests 模块,用已有的 `draft_pw` / `key`)**

```rust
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
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p mullion-store vault:: 2>&1 | tail -15`
Expected: 编译失败,`no method named set_routes found for struct Vault`。

- [ ] **Step 3: 实现 `Vault::set_routes`**

`error.rs`:在 `PackTooOld(u32),` 之后加一个变体,并在 `Display` 的 `match` 里加一支:

```rust
    /// F410:线路列表不合法(空 / 认证代理端点不止一个)。
    Routes(crate::route::RouteIssue),
```

```rust
            StoreError::Routes(e) => write!(f, "线路配置不合法:{e}"),
```

`vault.rs`,接在 `set_bookmarks` 之后:

```rust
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
```

`update` 与 `clone_session` **不改代码**:前者逐字段赋值、不碰 `routes`/`route_label`,后者整条 `clone()`。上面两条测试就是钉住这个现状。

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p mullion-store -- saving_from_the_editor cloning_a_session_carries set_routes_validates 2>&1 | grep -E "test result|FAILED|panicked"`
Expected: `3 passed`

若别的 crate 对 `StoreError` 做了穷尽 `match`,`cargo check --workspace --all-targets` 会报 `non-exhaustive patterns`;按那处其它「配置不合法」类变体的处理方式补一支。

- [ ] **Step 5: 提交**

```bash
cargo fmt
git add crates
git commit -m "feat(store): Vault::set_routes;编辑保存与克隆不丢线路 (F410)"
```

---

### Task 5: 被当作跳板只认第 1 条线路(D8 守护)

**Files:**
- Modify: `crates/mullion-store/src/jump.rs`(tests 模块)

`jump::expand_chain` 读的是 `rec.network`,即第 1 条线路 —— 行为已经符合 D8,本任务只加守护,不改实现。

- [ ] **Step 1: 加测试**

用 tests 模块里已有的 `rec(id, jump_ids)`、`index(vec![..])`、`no_groups()`。

```rust
    /// F410 / 设计 D8:一台设备被别人当跳板时,**只认它的第 1 条线路**。
    /// 第 2 条线路自己挂的跳板不参与链展开,也不参与环检测。
    ///
    /// 自证会变红:让 `layers_for` 去读 `rec.routes[0].network`。
    #[test]
    fn a_jump_host_is_expanded_through_its_first_route_only() {
        // 2 是跳板:第 1 条线路直连;第 2 条线路经 3。
        let mut jump_host = rec(2, vec![]);
        jump_host.routes.push(crate::route::Route {
            label: None,
            host: "alt".into(),
            port: 22,
            network: crate::network::NetworkPrefs {
                proxy: None,
                jump: Some(vec![JumpRef(SessionId(3))]),
            },
        });
        let idx = index(vec![rec(1, vec![2]), jump_host, rec(3, vec![])]);
        assert_eq!(
            expand_chain(SessionId(1), &idx, &no_groups()).unwrap(),
            vec![SessionId(2)],
            "第 2 条线路的跳板(3)不该出现在链里"
        );
    }
```

- [ ] **Step 2: 跑测试**

Run: `cargo test -p mullion-store jump::tests::a_jump_host_is_expanded 2>&1 | grep -E "test result|FAILED|panicked"`
Expected: `1 passed`(实现本来就对)。

- [ ] **Step 3: 做一次变异确认它会红**

在 `expand_chain` 里临时把 `resolve(&layers_for(rec, groups)).jump` 换成
`rec.routes.first().and_then(|r| r.network.jump.clone()).unwrap_or_default()`,跑一遍确认本条 FAILED,再改回。

- [ ] **Step 4: 提交**

```bash
git add crates/mullion-store/src/jump.rs
git commit -m "test(store): 跳板只按第 1 条线路展开 (F410, D8)"
```

---

### Task 6: 合并准入

**Files:**
- Create: `crates/mullion-store/src/merge.rs`
- Modify: `crates/mullion-store/src/lib.rs`

- [ ] **Step 1: 新建 `merge.rs`:类型 + 失败测试**

```rust
//! F410:把两条会话合并成一台设备(纯函数,零 IO)。
//!
//! 设计 §4。**合并不可逆**,所以准入从严(D7:两边都连过且指纹相同)。
//! 这里只管 `sessions.toml` + `secrets.enc` 里的东西;布局/历史文件、F402
//! 隐藏隧道、备份、「有连接在用」的判断都在 app 侧(R5)。

use crate::credential::Auth;
use crate::group::GroupRecord;
use crate::model::{SecretEntry, SessionId, SessionRecord};
use crate::project::{ProjectId, ProjectRecord};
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
    /// 这条线路还没连过,拿不到主机指纹。
    NotVerified { host: String, port: u16 },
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
            MergeRefusal::NotVerified { host, port } => {
                write!(f, "{host}:{port} 还没连过,无法确认是同一台机器 —— 先各连一次")
            }
            MergeRefusal::DifferentMachine => write!(f, "主机指纹不同,不是同一台机器"),
            MergeRefusal::TooManyAuthProxies => {
                write!(f, "合并后会有两个带用户名的代理,而代理口令只存一份")
            }
            MergeRefusal::JumpCycle => write!(f, "合并后跳板链会成环"),
        }
    }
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

    fn pair() -> Vec<SessionRecord> {
        vec![rec(1, "A", "10.0.0.5", 22), rec(8, "AR", "127.0.0.1", 47317)]
    }

    #[test]
    fn a_verified_pair_with_the_same_credential_is_admitted() {
        assert_eq!(admit(&pair(), &no_secret, &same_fp), Ok(()));
    }

    #[test]
    fn merging_a_session_with_itself_or_a_missing_one_is_refused() {
        let s = pair();
        assert_eq!(
            check_admission(SessionId(1), SessionId(1), &tables(&s), &no_secret, &same_fp),
            Err(MergeRefusal::SameSession)
        );
        assert_eq!(
            check_admission(SessionId(1), SessionId(99), &tables(&s), &no_secret, &same_fp),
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
}
```

- [ ] **Step 2: `lib.rs` 接线**

`pub mod master_key;` 之后加 `pub mod merge;`;导出区加:

```rust
pub use merge::{MergePlan, MergeRefusal};
```

(`MergePlan` 在 Task 7 才定义,本步先只写 `pub use merge::MergeRefusal;`,Task 7 再补全。)

- [ ] **Step 3: 跑测试确认失败**

Run: `cargo test -p mullion-store merge:: 2>&1 | tail -10`
Expected: 编译失败,`cannot find function check_admission`。

- [ ] **Step 4: 实现 `check_admission`(加在 `Display` 实现之后)**

```rust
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
```

- [ ] **Step 5: 跑测试确认通过**

Run: `cargo test -p mullion-store merge:: 2>&1 | grep -E "test result|FAILED|panicked"`
Expected: `test result: ok. 9 passed`

`TunnelId`/`TunnelRecord`/`ProjectId`/`GroupRecord` 的 `use` 此时可能报 unused;clippy `-D warnings` 会拦。本任务先只留用到的 `use`,Task 7/8 用到时再加回。

- [ ] **Step 6: 提交**

```bash
cargo fmt
git add crates/mullion-store
git commit -m "feat(store): 合并准入——协议/凭据(含密文)/同机已验证 (F410, D7)"
```

---

### Task 7: 合并结果(`plan`)

**Files:**
- Modify: `crates/mullion-store/src/merge.rs`
- Modify: `crates/mullion-store/src/lib.rs`

- [ ] **Step 1: 写失败测试(加进 `merge.rs` tests 模块)**

```rust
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
        let p = plan(SessionId(8), SessionId(1), &tables(&s), &no_secret, &same_fp, "now").unwrap();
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
            p.merged.all_routes().iter().map(|r| r.port).collect::<Vec<_>>(),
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
        let paths: Vec<_> = p.merged.sftp.bookmarks.iter().map(|b| b.path.as_str()).collect();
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
        assert_eq!(p.absorbed.identity.note, "在家用", "确认页要拿它显示被丢弃的值");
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
        let p = plan(SessionId(1), SessionId(8), &tables(&s), &secret_of, &same_fp, "now").unwrap();
        assert_eq!(
            p.merged_secret.unwrap().proxy_password.as_deref(),
            Some("proxy-pw-of-8")
        );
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
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p mullion-store merge:: 2>&1 | tail -10`
Expected: 编译失败,`cannot find function plan` / `cannot find type MergePlan`。

- [ ] **Step 3: 实现(加在 `check_admission` 之后)**

文件头补 `use`:

```rust
use crate::network::{NetworkPrefs, ProxyChoice};
use crate::route::{auth_proxy_endpoints, effective_network, is_plain, validate_routes, Route};
```

```rust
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
#[derive(Debug, Clone)]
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
    let keep_had_auth_proxy = !auth_proxy_endpoints(&routes, kg).is_empty();
    for mut r in a.all_routes() {
        if k.identity.group_id != a.identity.group_id {
            // 换组之后继承来源变了:把原来生效的值写死,行为才不变。
            let (proxy, jump) = effective_network(&r, ag);
            r.network = NetworkPrefs {
                proxy: Some(proxy.unwrap_or(ProxyChoice::Direct)),
                jump: Some(jump),
            };
        }
        let same = |x: &Route| {
            x.host == r.host
                && x.port == r.port
                && effective_network(x, kg) == effective_network(&r, kg)
        };
        if !routes.iter().any(same) {
            routes.push(r);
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
    note(k.identity.group_id != a.identity.group_id, DroppedField::Group);
    note(k.identity.tags != a.identity.tags, DroppedField::Tags);
    note(k.appearance.color != a.appearance.color, DroppedField::Color);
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
    let sk = secret_of(keep).unwrap_or_default();
    let sa = secret_of(absorb).unwrap_or_default();
    let proxy_password = if keep_had_auth_proxy {
        sk.proxy_password.clone().or(sa.proxy_password.clone())
    } else {
        sa.proxy_password.clone().or(sk.proxy_password.clone())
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

    Ok(MergePlan {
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
    })
}
```

`lib.rs` 导出补全:

```rust
pub use merge::{DroppedField, MergePlan, MergeRefusal};
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p mullion-store merge:: 2>&1 | grep -E "test result|FAILED|panicked"`
Expected: `test result: ok. 21 passed`

可能的编译问题与处理:
- `SecretEntry { proxy_password, ..sk }` 之后又用了 `sk`:把前面读 `sk.proxy_password` 的地方保持 `.clone()`(上面已是)。
- `TunnelKind` 若没有 `PartialEq`:它 derive 了(`tunnel.rs:48`),无需处理。
- `AutomationPrefs`/`TerminalPrefs` 都 derive 了 `PartialEq`(`SessionRecord` 整体 derive 了 `Eq`)。

- [ ] **Step 5: 提交**

```bash
cargo fmt
git add crates/mullion-store
git commit -m "feat(store): 合并结果——线路排序、隧道去重、书签并集、丢弃项清单 (F410)"
```

---

### Task 8: 落表与引用改写(`apply`)+ 成环拒绝 + 遍历式守护

**Files:**
- Modify: `crates/mullion-store/src/merge.rs`

- [ ] **Step 1: 写失败测试**

```rust
    use crate::project::ProjectRecord;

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
    ) -> (Vec<SessionRecord>, Vec<GroupRecord>, Vec<TunnelRecord>, Vec<ProjectRecord>) {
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
            vec![project(1, &[8, 1], Some(8)), project(2, &[8], None), project(3, &[1], Some(1))],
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
        assert_eq!(tunnels.iter().map(|t| t.id.0).collect::<Vec<_>>(), vec![1, 4]);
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
        assert!(sessions.iter().all(|x| x.id != SessionId(8)), "被并入方已删除");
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
        let mut keep = rec(1, "A", "10.0.0.5", 22);
        let mut gone = rec(GONE, "AR", "127.0.0.1", 47317);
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
        let tunnels = vec![adb_tunnel(1, 1), adb_tunnel(2, GONE), local_tunnel(3, GONE, 9322, 9222)];
        let projects = vec![project(1, &[GONE, 1], Some(GONE))];

        let (mut s, mut g, mut tn, mut pr) = (sessions, groups, tunnels, projects);
        let p = {
            let t = Tables {
                sessions: &s,
                groups: &g,
                tunnels: &tn,
                projects: &pr,
            };
            plan(SessionId(1), SessionId(GONE), &t, &no_secret, &same_fp, "now").unwrap()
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
                if l.starts_with("//") || !l.contains("SessionId") {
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
                "network.rs: pub struct JumpRef(pub SessionId);",
                "tunnel.rs: pub session_id: SessionId,",
                "project.rs: pub nodes: Vec<crate::model::SessionId>,",
                "project.rs: pub preferred: Option<crate::model::SessionId>,",
            ],
            "存会话 id 的字段清单变了 —— 去 merge::apply 补改写,\
             再把新位置加进 nothing_in_the_serialized_library_still_mentions_the_absorbed_id 的夹具"
        );
    }
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p mullion-store merge:: 2>&1 | tail -10`
Expected: 编译失败,`cannot find function apply`。

- [ ] **Step 3: 实现 `apply` 与成环检查**

加在 `plan` 之后:

```rust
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

/// 合并之后跳板链有没有环。
///
/// `jump::expand_chain` 只看第 1 条线路(设计 D8);第 2 条起的线路各自的链用
/// `expand_chain_of` 展开,而它不知道发起方是谁 —— 所以再补一句「链里不许出现
/// 发起方自己」。
fn has_jump_cycle(sessions: &[SessionRecord], groups: &[GroupRecord]) -> bool {
    use std::collections::BTreeMap;
    let s_idx: BTreeMap<SessionId, SessionRecord> =
        sessions.iter().map(|s| (s.id, s.clone())).collect();
    let g_idx: BTreeMap<crate::model::GroupId, GroupRecord> =
        groups.iter().map(|g| (g.id, g.clone())).collect();
    let is_cycle = |e: &crate::StoreError| matches!(e, crate::StoreError::JumpCycle(_));
    for s in sessions {
        if let Err(e) = crate::jump::expand_chain(s.id, &s_idx, &g_idx) {
            if is_cycle(&e) {
                return true;
            }
        }
        let group = s.identity.group_id.and_then(|gid| g_idx.get(&gid));
        for r in &s.routes {
            let chain = effective_network(r, group).1;
            match crate::jump::expand_chain_of(&chain, &s_idx, &g_idx) {
                Ok(ids) if ids.contains(&s.id) => return true,
                Err(e) if is_cycle(&e) => return true,
                _ => {}
            }
        }
    }
    false
}
```

在 `plan` 末尾,把 `Ok(MergePlan { .. })` 改成先构造、试落一遍、查环再返回:

```rust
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
    };
    // 在副本上落一遍再查环:环可能只在引用改写之后才出现。
    let mut sessions = t.sessions.to_vec();
    let mut groups = t.groups.to_vec();
    let mut tunnels = t.tunnels.to_vec();
    let mut projects = t.projects.to_vec();
    apply(&plan, &mut sessions, &mut groups, &mut tunnels, &mut projects);
    if has_jump_cycle(&sessions, &groups) {
        return Err(MergeRefusal::JumpCycle);
    }
    Ok(plan)
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p mullion-store merge:: 2>&1 | grep -E "test result|FAILED|panicked"`
Expected: `test result: ok. 28 passed`

若 `the_list_of_fields_holding_a_session_id_has_not_grown_unnoticed` 红:**先读它打印的实际清单**。多出来的行若确实是落进 `sessions.toml` 的新引用位置 → 在 `apply` 里补改写并加进夹具;若只是行形状与本计划写作时不同(换行、路径写法)→ 把期望清单改成实际文本。不许靠放宽判据让它变绿。

- [ ] **Step 5: 变异自证(三条)**

逐条临时改、跑、确认 FAILED、改回:
1. 删掉 `apply` 里 `for g in groups.iter_mut()` 那三行 → `jump_references_everywhere_are_rewritten` 与 `nothing_in_the_serialized_library...` 红。
2. 删掉 `apply` 里改写 `s.routes` 的内层循环 → 同上两条红。
3. 删掉 `plan` 末尾的 `has_jump_cycle` 判断 → 三条成环测试红。

- [ ] **Step 6: 提交**

```bash
cargo fmt
git add crates/mullion-store
git commit -m "feat(store): 合并落表与引用改写,改写后成环则拒绝 (F410)

守护:nothing_in_the_serialized_library_still_mentions_the_absorbed_id、
the_list_of_fields_holding_a_session_id_has_not_grown_unnoticed"
```

---

### Task 9: `Vault` 封装 + 真实配置形状的端到端

**Files:**
- Modify: `crates/mullion-store/src/vault.rs`
- Create: `crates/mullion-store/tests/f410_merge_real_shape.rs`

- [ ] **Step 1: 写失败的集成测试**

`crates/mullion-store/tests/f410_merge_real_shape.rs`:

```rust
//! F410:按实机配置的形状建库(脱敏),走一遍「合并 → 落盘 → 重开」。
//!
//! 形状来自实机:同一台机器两条会话(直连 / 经跳板的回环端口),共用一份
//! 凭据;几十个项目的节点写成 `[经跳板, 直连]`;adb 隧道两边各建了一份;
//! Chrome 调试隧道在两边手工错开了端口。主机名、端口、名称全部是占位。

use mullion_store::model::{
    AppearancePrefs, AuthKind, Connection, Identity, Protocol, SecretEntry, SessionId,
    TerminalPrefs,
};
use mullion_store::{
    Auth, Bookmark, CredentialDraft, HostKeyEntry, InMemoryKey, JumpRef, KnownHostsFile, MergeRefusal,
    NetworkPrefs, SessionDraft, TunnelDraft, TunnelKind, Vault,
};

fn key() -> InMemoryKey {
    InMemoryKey([7u8; 32])
}

fn draft(name: &str, host: &str, port: u16, auth: Auth, jump: Option<SessionId>) -> SessionDraft {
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
        network: NetworkPrefs {
            proxy: None,
            jump: jump.map(|j| vec![JumpRef(j)]),
        },
        automation: Default::default(),
        sftp: Default::default(),
        secret: None,
    }
}

fn tunnel(session: SessionId, port: u16, kind: TunnelKind) -> TunnelDraft {
    TunnelDraft {
        session_id: session,
        listen_port: port,
        name: String::new(),
        note: String::new(),
        autostart: false,
        kind,
    }
}

fn chrome(target: u16) -> TunnelKind {
    TunnelKind::Local {
        target_host: "127.0.0.1".into(),
        target_port: target,
        expose: false,
    }
}

/// 与 `mullion_ssh::known_hosts::host_key_id` 同一拼法(store 不能依赖 ssh)。
fn host_key_id(host: &str, port: u16) -> String {
    if port == 22 {
        host.to_string()
    } else {
        format!("[{host}]:{port}")
    }
}

struct Lib {
    dir: tempfile::TempDir,
    direct: SessionId,
    via_jump: SessionId,
    projects: Vec<mullion_store::project::ProjectId>,
}

fn build() -> Lib {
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
    let direct = v.add(draft("A", "a.lan.example", 22, Auth::Ref(cred), None), "t");
    let jump = v.add(draft("J", "jump.example", 22, Auth::Ref(cred), None), "t");
    let via_jump = v.add(
        draft("AR", "127.0.0.1", 47317, Auth::Ref(cred), Some(jump)),
        "t",
    );
    v.add_tunnel(tunnel(direct, 15037, TunnelKind::Adb));
    v.add_tunnel(tunnel(via_jump, 15037, TunnelKind::Adb));
    v.add_tunnel(tunnel(direct, 9222, chrome(9222)));
    v.add_tunnel(tunnel(via_jump, 9322, chrome(9222)));
    let mark = |path: &str| Bookmark {
        name: String::new(),
        path: path.into(),
    };
    v.add_bookmark(direct, mark("/data/a")).unwrap();
    v.add_bookmark(via_jump, mark("/data/a")).unwrap();
    v.add_bookmark(via_jump, mark("/data/b")).unwrap();
    let mut projects = Vec::new();
    for i in 0..40 {
        let p = v.add_project(format!("p{i}"), format!("/srv/p{i}"), "t");
        v.set_project_nodes(p, vec![via_jump, direct], Some(via_jump))
            .unwrap();
        projects.push(p);
    }
    v.save().unwrap();
    Lib {
        dir,
        direct,
        via_jump,
        projects,
    }
}

fn known(rows: &[(&str, u16, &str)]) -> KnownHostsFile {
    let mut t = KnownHostsFile::default();
    for (host, port, fp) in rows {
        t.record(
            &host_key_id(host, *port),
            HostKeyEntry {
                algo: "ssh-ed25519".into(),
                fingerprint: (*fp).into(),
            },
        );
    }
    t
}

#[test]
fn merging_the_pair_leaves_one_device_and_survives_a_reopen() {
    let lib = build();
    let table = known(&[
        ("a.lan.example", 22, "SHA256:SAME"),
        ("127.0.0.1", 47317, "SHA256:SAME"),
    ]);
    let fp = |h: &str, p: u16| table.get(&host_key_id(h, p)).map(|e| e.fingerprint.clone());

    let mut v = Vault::open(lib.dir.path().to_path_buf(), &key()).unwrap();
    // 预览不改库。
    let preview = v.preview_merge(lib.via_jump, lib.direct, &fp, "now").unwrap();
    assert_eq!(v.list().len(), 3, "预览不许改库");
    assert_eq!(preview.projects_touched.len(), 40);

    let done = v.merge_sessions(lib.via_jump, lib.direct, &fp, "now").unwrap();
    assert_eq!(done.tunnels_deduped.len(), 1, "adb 隧道去重掉一份");
    v.save().unwrap();

    let v = Vault::open(lib.dir.path().to_path_buf(), &key()).unwrap();
    assert!(v.get(lib.direct).is_none(), "被并入方已不存在");
    let dev = v.get(lib.via_jump).unwrap();
    let routes = dev.all_routes();
    assert_eq!(
        routes.iter().map(|r| r.host.as_str()).collect::<Vec<_>>(),
        vec!["a.lan.example", "127.0.0.1"],
        "直连在前"
    );
    assert!(routes[1].network.jump.as_ref().is_some_and(|j| j.len() == 1));
    assert_eq!(v.tunnels().len(), 3);
    assert!(v.tunnels().iter().all(|t| t.session_id == lib.via_jump));
    assert_eq!(dev.sftp.bookmarks.len(), 2);
    for p in v.projects() {
        assert_eq!(p.nodes, vec![lib.via_jump]);
        assert_eq!(p.preferred, Some(lib.via_jump));
    }
    assert_eq!(v.projects().len(), lib.projects.len());
    // 凭据仍解析得出来(引用没被动)。
    assert_eq!(v.resolve_auth(dev).unwrap().user, "dev");
    // 被并入方的密文条目没有留成孤儿。
    assert!(v.secret(lib.direct).is_none());
}

#[test]
fn a_pair_that_was_not_both_connected_is_refused_and_nothing_changes() {
    let lib = build();
    let table = known(&[("a.lan.example", 22, "SHA256:SAME")]);
    let fp = |h: &str, p: u16| table.get(&host_key_id(h, p)).map(|e| e.fingerprint.clone());
    let mut v = Vault::open(lib.dir.path().to_path_buf(), &key()).unwrap();
    let before = std::fs::read_to_string(lib.dir.path().join("sessions.toml")).unwrap();
    let err = v
        .merge_sessions(lib.via_jump, lib.direct, &fp, "now")
        .unwrap_err();
    assert_eq!(
        err,
        MergeRefusal::NotVerified {
            host: "127.0.0.1".into(),
            port: 47317
        }
    );
    v.save().unwrap();
    assert_eq!(
        std::fs::read_to_string(lib.dir.path().join("sessions.toml")).unwrap(),
        before,
        "拒绝之后再保存,文件不变"
    );
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p mullion-store --test f410_merge_real_shape 2>&1 | tail -10`
Expected: 编译失败,`no method named preview_merge` / `merge_sessions`。

- [ ] **Step 3: 实现两个封装(`vault.rs`,接在 `set_routes` 之后)**

```rust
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
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p mullion-store --test f410_merge_real_shape 2>&1 | grep -E "test result|FAILED|panicked"`
Expected: `test result: ok. 2 passed`

- [ ] **Step 5: 加一条密文搬家的单测(`vault.rs` tests 模块)**

```rust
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
```

Run: `cargo test -p mullion-store merging_moves_secrets 2>&1 | grep -E "test result|FAILED|panicked"`
Expected: `1 passed`

- [ ] **Step 6: 提交**

```bash
cargo fmt
git add crates/mullion-store
git commit -m "feat(store): Vault::preview_merge / merge_sessions,真实配置形状端到端 (F410)"
```

---

### Task 10: ADR-016、spec 登记、跑绿、安全复核

**Files:**
- Create: `docs/adr-016-session-is-device-with-routes.md`
- Modify: `spec.md`(F409 那一行之后)
- Modify: `CLAUDE.md`(本任务不动;`mullion-store` 的一行描述仍成立)

- [ ] **Step 1: 写 ADR-016**

```markdown
# ADR-016: 会话即设备,内含多条线路

- 状态: 已接受(2026-12-17 用户逐节确认设计并审阅文档)
- 日期: 2026-12-17
- 关联: spec F410~F414、设计文档
  `docs/superpowers/specs/2026-12-17-device-routes-design.md`、
  F221/F222(项目多节点与同机指纹)、F304(直连优先)、ADR-010(隧道是一等对象)

## 背景

同一台机器常有两种到达方式(局域网直连 / 经跳板的反向端口)。此前只能建两条
会话,后果是配置成对漂移:同一条隧道建多份、书签与自动化命令各存各的、会话列表
被线路刷屏,「这是一台机器」只在项目里成立。

## 决策

**会话就是设备。** `SessionRecord` 内含线路列表;凭据、隧道、书签、自动化、外观
都挂在设备上,只有「主机 / 端口 / 跳板 / 代理」按线路分。

- 第 1 条线路仍是 `connection.host/port` + `network`,第 2 条起存 `routes`。
  单线路会话的磁盘形状与此前逐字节相同。
- `SessionId` 不变,所有既有引用继续有效。
- schema 无条件升 16,零迁移代码。
- 旧的成对会话靠用户手动「合并到…」迁移;准入要求两边都连过且主机指纹相同。

## 被否的备选

**一、新增「设备」实体,会话降为线路。** 终点体验相同,但隧道、项目、布局、
历史、跳板引用全部要从会话 id 换成设备 id,是一次全库换身份;而「会话」在用户
心里本来就是「那台机器」。

**二、只加「同机关联」标记,列表折叠显示。** 只解决刷屏。配置仍是两份,漂移
照旧,隧道照样要建两遍。

**三、线路可覆盖凭据。** 换线路时会静默换一套身份登录。同一台机器需要不同凭据
的路线,用项目层的多节点表达(见下)。

## 与 F221/F222 项目多节点的关系

项目层的多节点**保留**。合并之后它的合法用途收窄为「同一台机器、不同凭据的
路线」;F222 的同机不变量不变。「同机同凭据换线路」下沉到设备层。合并会把项目
`nodes` 里的被并入方改写为保留方并去重,`preferred` 同步改写,F304 的选节点逻辑
在只剩一个节点时自然退化为直接用它。

## 首版限制与重评条件

- **被当作跳板时只用第 1 条线路**(D8)。跳板也选路会让链随线路组合变化,环检测
  与嵌套探测耗时都没有定义。重评条件:出现「跳板机本身在两个网络下地址不同」的
  实际需求。
- **各线路生效的认证代理端点至多一个**(D9)。代理口令沿用每会话一格
  (`SecretEntry.proxy_password`),不改 `secrets.enc` 结构。重评条件:有人需要
  两条线路各走一个不同的带口令代理。
- **不做拆分**。线路可单删;合并前有备份。

## 后果

- 读主机/端口的既有调用点要分三类改(连接目标 / 设备的全部地址 / 代表地址),
  在 F411 逐一处理。
- 手机端必须先发能读 schema 16 的版本,桌面才能发会写出 16 的版本。
- 合并不可逆,入口放在最后一片(F414),并要求先备份。
```

- [ ] **Step 2: `spec.md` 登记**

在 F409 那一行之后追加五行(列:编号 | 描述 | 优先级 | 状态):

```markdown
| F410 | **设备多线路·数据层**:会话记录内含线路列表(第 1 条仍是 `connection`+`network`,第 2 条起 `[[session.routes]]`),schema 16;各线路生效的认证代理端点至多一个;合并纯函数(准入:协议同、凭据同(内联连密文比)、两边都连过且指纹相同;结果:直连线路在前、隧道去重、书签并集、冲突取保留方并列出丢弃项;项目节点/跳板引用改写,改写后成环则拒绝)。设计 `docs/superpowers/specs/2026-12-17-device-routes-design.md`,ADR-016 | P1 | 已实现(未发版,等 F411 的手机版先发) |
| F411 | **设备多线路·选路接入**:统一选路器(用户顺序、首跳 TCP 3 秒、串行、末位不探、单线路零探测、刚失败的线路降队尾 5 分钟)接进首次连接/打开项目/恢复现场/隧道;被当作跳板只用第 1 条;F402 节点标识改按设备;ffi 同步并先发手机版 | P1 | 设计定案,未实现 |
| F412 | **设备多线路·重连与手动指定**:断线重连每次重新选路;「经〈线路〉连接」把该 pane 固定在一条线路(不落盘);TCP 通后失败不换线路,错误卡片给「改走〈下一条线路〉」 | P1 | 设计定案,未实现 |
| F413 | **设备多线路·界面**:会话管理器的线路列表(增删、上移下移,顺序即尝试顺序);标题条当前线路标记与切换菜单;列表副标题显示第一候选线路 | P1 | 设计定案,未实现 |
| F414 | **设备多线路·合并入口**:会话右键「合并到…」+ 确认页(同机验证、线路、隧道去重、丢弃项、改写项目数、备份路径;回车不触发);先备份再改;布局/历史/F402 标记里的引用改写;本实例与其他实例有连接时拒绝 | P1 | 设计定案,未实现 |
```

- [ ] **Step 3: 跑绿**

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -20
cargo test --workspace > /tmp/test.log 2>&1; grep -nE "test result|FAILED|panicked" /tmp/test.log
cargo check --target x86_64-pc-windows-gnu -p mullion-app 2>&1 | grep -E "^(error|warning)" -A6 | head -30
```

Expected: fmt 无输出;clippy 无输出;所有 `test result` 行为 `ok`、无 `FAILED`/`panicked`;Windows 目标无 error。

`cargo test --workspace` 有已知的偶发红(共享量判据,见记忆「判据建在共享量上就会随机红」):红了先单独重跑那一条,确认与本片无关再判定;与本片有关则按 systematic-debugging 处理,不许改弱测试。

本片不涉及 Android 构建产物(`mullion-ffi` 只是随 store 重新编译),不要求跑 `android/scripts/e2e.sh`。

- [ ] **Step 4: 提交文档**

```bash
git add docs/adr-016-session-is-device-with-routes.md spec.md
git commit -m "docs: ADR-016 会话即设备内含多线路;spec 登记 F410~F414"
```

- [ ] **Step 5: 安全复核(项目约定:涉及凭据/权限的改动完成后起 review subagent)**

派一个独立的 review subagent,只给代码不给结论。范围:`crates/mullion-store/src/{route,merge}.rs` 与 `vault.rs` 里本片新增的三个方法。请它专查:
1. `check_admission` 有没有能让两套不同凭据被判成相同的路径(含 `Auth::Ref` 悬空、`secret_of` 返回 `None` 与全空 `SecretEntry` 的等价处理)。
2. 合并后有没有任何路径让会话以**另一套**身份或经**另一条**跳板/代理登录(尤其是分组不同时的物化、代理口令的归属)。
3. `apply` 之后库里是否还可能残留指向被并入方的引用;`secrets` 里是否留孤儿或误删保留方的密文。
4. `MergePlan` / `MergeRefusal` 的 `Debug`/`Display` 会不会把密文带进日志。

复核发现的问题按 superpowers:receiving-code-review 处理:先核实再改,改完重跑绿。

- [ ] **Step 6: 收尾说明(不发版)**

向用户报告:R1 完成、未发版的原因(次序约束)、本片无法自动验证的部分为零(纯 store),下一步是 F411 的实现计划。

---

## 自查记录

- **设计覆盖**:§3 数据模型 → Task 1/2/3/4;D8 → Task 5;§4 准入 → Task 6(协议/凭据含密文/同机已验证)+ Task 7(认证代理)+ Task 8(成环);§4 结果 → Task 7;引用改写与遍历式守护 → Task 8;F247 读-改-写 → Task 9(`sync_from_disk_if_untouched` 后重算);ADR-016 与 spec 登记 → Task 10。
- **设计 §4 里本片不覆盖的项(已在「范围」写明去向)**:活动连接准入(本实例/跨实例)、备份、布局与历史文件改写、F402 隐藏隧道与标记 → F414;按线路拨号时的跳板链环检测 → F411(本片只在合并时查)。
- **§3「读主机/端口的调用点三类改造」**属于 F411:本片不改任何读取方,第 1 条线路的位置没变,行为与今天一致。
- **类型一致性**:`Route`/`RouteIssue`(Task 3)、`Tables`/`MergeRefusal`(Task 6)、`MergePlan`/`DroppedField`(Task 7)、`apply`(Task 8)、`Vault::{set_routes, preview_merge, merge_sessions}`(Task 4/9)在各任务里的签名一致;`plan` 的参数顺序为 `(keep, absorb, &Tables, secret_of, fingerprint_of, now)`。
