# F413-a 线路编辑表单 + 列表副标题 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 会话管理器「连接」页能查看、增删、排序、编辑一台设备的全部线路；会话列表和启动页的副标题显示「第一候选线路」，悬停列出尝试顺序。

**Architecture:** 表单沿用现有单线路控件，把它们当作**选中线路的工作副本**（`host/port/proxy_*/jump_*` + 新增 `route_label`），其余线路存成 `RouteForm` 快照（`EditorBuffer.routes` + `route_sel`）。切换、增删、移动都先 `flush`（把工作副本写回快照）。保存时整份线路走 store 已有的 `Vault::set_routes`（先校验后写）。副标题的首跳键在 `refresh_appearance` 时从 `SessionStore::dial_routes_for` 预算好（和拨号同源），每帧用 `Ledger::order_at` 排序（和选路同源）。

**Tech Stack:** Rust、egui 0.30、mullion-store（`route` 模块）、mullion-ssh（`route_pick`）。

**上位设计:** `docs/superpowers/specs/2026-12-17-device-routes-design.md` §6、§7 R4。本片是 R4 的前半；标题条线路菜单、手动指定、「恢复自动」、「改走下一条」留给 F413-b（用户 2026-12-21 定：a → F414 → b）。

**用户已定（2026-12-21）:** 表单布局 = 顶部线路列表 + 下方编辑选中线路；单线路时列表不出现，与今天一致，只多一个「+ 添加线路」。

---

## 文件结构

| 文件 | 职责 | 动作 |
|---|---|---|
| `crates/mullion-app/src/ui/session_manager/routes.rs` | `RouteForm` 与 `Route` 的互转；`EditorBuffer` 上的线路操作（flush/select/add/remove/move/normalized）；全部线路转 `Vec<Route>`；列表行标签 | 新建 |
| `crates/mullion-app/src/ui/session_manager/buffer.rs` | `EditorBuffer` 新字段；`from_record` 装入全部线路；`build_draft` 取第 1 条；`SaveIntent.routes`；`is_dirty` 先规范化 | 改 |
| `crates/mullion-app/src/ui/session_manager/fields.rs` | 「连接」页：线路列表分节、线路名称行、主机/端口行抽成辅助函数、按选中线路加 id salt | 改 |
| `crates/mullion-app/src/ui/session_manager/editor.rs` | 线路校验红字与禁用保存；查重传全部线路；测试连接结果过期判据带上 `route_sel` | 改 |
| `crates/mullion-app/src/ui/session_manager/dedupe.rs` | 查重/区分信息遍历全部线路 | 改 |
| `crates/mullion-app/src/ui/session_manager/mod.rs` | `mod routes;`；保存时组 `SaveIntent.routes` | 改 |
| `crates/mullion-app/src/shell/store.rs` | `SessionStore::set_routes` 包装 | 改 |
| `crates/mullion-app/src/app.rs` | `apply_save` 先校验再写线路；`build_probe_config` 测选中线路；`refresh_appearance` 预算线路视图 | 改 |
| `crates/mullion-app/src/ui/badge.rs` | `AppearanceCache` 挂线路视图与账本；`first_candidate` / `try_order_text` 纯函数 | 改 |
| `crates/mullion-app/src/ui/launcher.rs`、`ui/session_manager/list.rs` | 副标题与悬停 | 改 |
| `crates/mullion-ssh/src/route_pick.rs` | `impl Debug for Ledger`（`AppearanceCache` 派生 Debug 需要） | 改 |
| `spec.md`、`docs/superpowers/specs/2026-12-17-device-routes-design.md` | 状态登记 | 改 |

**改动前先跑一遍基线**（确认起点是绿的）：

```bash
cd /data/Mullion
cargo test --workspace </dev/null > /tmp/base.log 2>&1; grep -nE "test result|FAILED|panicked" /tmp/base.log | tail -5
```

`</dev/null` 必须加：`win_node_script.rs` 的假 ssh 会 `cat` 读 stdin，没有 tty 时会永久卡住。

---

### Task 1: `RouteForm` 与互转

**Files:**
- Create: `crates/mullion-app/src/ui/session_manager/routes.rs`
- Modify: `crates/mullion-app/src/ui/session_manager/mod.rs`（`mod buffer;` 下一行加 `mod routes;`，并 `pub(crate) use routes::RouteForm;`，跟随该文件现有的 `use` 写法）

- [ ] **Step 1: 写失败测试**

在新文件里先放类型骨架和测试：

```rust
//! F413-a:表单里的线路。选中那条的内容在 `EditorBuffer` 的工作字段里
//! (`route_label/host/port/proxy_*/jump_*`),其余在 `EditorBuffer.routes` 快照里。
//! 一切结构操作先 [`EditorBuffer::flush_route`],否则工作副本里的改动会丢。
//!
//! **代理口令不在这里**:每台设备只有一格(设计 D9),仍是 `EditorBuffer.proxy_password`。

use mullion_store::route::Route;
use mullion_store::{JumpRef, NetworkPrefs, ProxyChoice, ProxyEndpoint, SessionId};

use super::buffer::{EditorBuffer, JumpModeUi, ProxyModeUi};

/// 一条线路的表单形态。字段与 `EditorBuffer` 的同名工作字段一一对应。
#[derive(Debug, Clone, PartialEq)]
pub struct RouteForm {
    pub label: String,
    pub host: String,
    pub port: String,
    pub proxy_mode: ProxyModeUi,
    pub proxy_host: String,
    pub proxy_port: String,
    pub proxy_user: String,
    pub jump_mode: JumpModeUi,
    pub jump_chain: Vec<SessionId>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(host: &str, port: u16, network: NetworkPrefs) -> Route {
        Route { label: None, host: host.into(), port, network }
    }

    /// 读进来再写出去必须原样:线路本身、跳板三态、代理三种都不能走样。
    #[test]
    fn a_route_survives_form_round_trip() {
        let cases = [
            route("a", 22, NetworkPrefs::default()),
            route("b", 2222, NetworkPrefs { proxy: Some(ProxyChoice::Direct), jump: Some(Vec::new()) }),
            Route {
                label: Some("在家".into()),
                host: "127.0.0.1".into(),
                port: 47317,
                network: NetworkPrefs {
                    proxy: Some(ProxyChoice::Socks5(ProxyEndpoint { host: "p".into(), port: 1080, user: Some("u".into()) })),
                    jump: Some(vec![JumpRef(SessionId(6))]),
                },
            },
        ];
        for r in cases {
            assert_eq!(RouteForm::from_route(&r).to_route().unwrap(), r);
        }
    }

    /// 空白标签等于没起(写回 `None`,界面自动起名)。
    #[test]
    fn a_blank_label_is_written_as_none() {
        let mut f = RouteForm::from_route(&route("a", 22, NetworkPrefs::default()));
        f.label = "  ".into();
        assert_eq!(f.to_route().unwrap().label, None);
    }

    #[test]
    fn a_route_with_an_empty_host_is_refused() {
        let mut f = RouteForm::from_route(&route("a", 22, NetworkPrefs::default()));
        f.host = " ".into();
        assert!(f.to_route().is_err());
    }
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p mullion-app routes::tests 2>&1 | tail -20`
Expected: 编译失败，`from_route` / `to_route` 不存在。

- [ ] **Step 3: 实现，并让 `build_draft` / `from_record` 复用同一份转换**

在 `routes.rs` 中实现。代理和跳板的解析逻辑**从 `buffer.rs` 的 `build_draft`（约 :761-805）和 `from_record`（约 :371-396）原样搬过来**，那两处随后改为调用这里（Task 2），只保留一份：

```rust
impl RouteForm {
    pub fn from_route(r: &Route) -> Self {
        let mut f = RouteForm {
            label: r.label.clone().unwrap_or_default(),
            host: r.host.clone(),
            port: r.port.to_string(),
            proxy_mode: ProxyModeUi::Inherit,
            proxy_host: String::new(),
            proxy_port: "1080".into(),
            proxy_user: String::new(),
            jump_mode: JumpModeUi::Inherit,
            jump_chain: Vec::new(),
        };
        match &r.network.proxy {
            None => f.proxy_mode = ProxyModeUi::Inherit,
            Some(ProxyChoice::Direct) => f.proxy_mode = ProxyModeUi::Direct,
            Some(ProxyChoice::Socks5(ep)) | Some(ProxyChoice::HttpConnect(ep)) => {
                f.proxy_mode = if matches!(r.network.proxy, Some(ProxyChoice::Socks5(_))) {
                    ProxyModeUi::Socks5
                } else {
                    ProxyModeUi::HttpConnect
                };
                f.proxy_host = ep.host.clone();
                f.proxy_port = ep.port.to_string();
                f.proxy_user = ep.user.clone().unwrap_or_default();
            }
        }
        // 三态回填:`Some(vec![])` → 「无」(理由见原 `from_record` 注释,一并搬来)。
        f.jump_mode = match &r.network.jump {
            None => JumpModeUi::Inherit,
            Some(c) if c.is_empty() => JumpModeUi::None,
            Some(c) => {
                f.jump_chain = c.iter().map(|j| j.0).collect();
                JumpModeUi::Custom
            }
        };
        f
    }

    /// 表单 → 线路。端口走 `validate::port`(全表单唯一真源,走查 15)。
    pub fn to_route(&self) -> Result<Route, String> {
        let host = self.host.trim();
        if host.is_empty() {
            return Err("主机不能为空".into());
        }
        let port = super::validate::port(&self.port).map_err(str::to_string)?;
        let proxy = match self.proxy_mode {
            ProxyModeUi::Inherit => None,
            ProxyModeUi::Direct => Some(ProxyChoice::Direct),
            ProxyModeUi::Socks5 | ProxyModeUi::HttpConnect => {
                let pport: u16 = self
                    .proxy_port
                    .trim()
                    .parse()
                    .map_err(|_| "代理端口非法,须为 1-65535 的整数".to_string())?;
                let ep = ProxyEndpoint {
                    host: self.proxy_host.trim().to_string(),
                    port: pport,
                    user: Some(self.proxy_user.trim().to_string()).filter(|u| !u.is_empty()),
                };
                Some(if self.proxy_mode == ProxyModeUi::Socks5 {
                    ProxyChoice::Socks5(ep)
                } else {
                    ProxyChoice::HttpConnect(ep)
                })
            }
        };
        // 「无」写 `Some(vec![])` 不写 `None`:后者是继承(原 `build_draft` 注释一并搬来)。
        let jump = match self.jump_mode {
            JumpModeUi::None => Some(Vec::new()),
            JumpModeUi::Inherit => None,
            JumpModeUi::Custom => Some(self.jump_chain.iter().map(|id| JumpRef(*id)).collect()),
        };
        Ok(Route {
            label: Some(self.label.trim().to_string()).filter(|l| !l.is_empty()),
            host: host.to_string(),
            port,
            network: NetworkPrefs { proxy, jump },
        })
    }
}
```

`ProxyModeUi` / `JumpModeUi` 如果是 buffer.rs 私有的，改成 `pub(crate)`（它们已在 `EditorBuffer` 的 `pub` 字段里出现，实际上应该已经可见；以编译结果为准）。`ProxyModeUi` 和 `JumpModeUi` 需要 `PartialEq` 和 `Debug`；没有的话补派生。

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p mullion-app routes::tests 2>&1 | grep -E "test result|FAILED"`
Expected: 3 passed。

- [ ] **Step 5: 提交**

```bash
git add crates/mullion-app/src/ui/session_manager/routes.rs crates/mullion-app/src/ui/session_manager/mod.rs crates/mullion-app/src/ui/session_manager/buffer.rs
git commit -m "feat(app): 线路表单形态 RouteForm 与 Route 互转 (F413)"
```

---

### Task 2: `EditorBuffer` 持有全部线路，装入与写回

**Files:**
- Modify: `crates/mullion-app/src/ui/session_manager/buffer.rs`（结构体 :64-159，`Default` :161-204，`is_dirty` :212，`from_record` :336-411，`SaveIntent` :700-722，`build_draft` :746-855）
- Modify: `crates/mullion-app/src/ui/session_manager/routes.rs`

- [ ] **Step 1: 写失败测试**（放进 `routes.rs` 的 tests）

```rust
    use mullion_store::SessionRecord;

    /// 两条线路的会话记录。从 `buffer.rs` 测试里已有的造记录函数改,
    /// 名字以那边为准(`grep -n "fn rec\|fn sess" buffer.rs`)。
    fn two_route_record() -> SessionRecord {
        let mut r = super::super::buffer::tests_support::record("Brain", "192.0.2.23");
        r.route_label = Some("公司".into());
        r.routes.push(route("127.0.0.1", 47317, NetworkPrefs {
            proxy: None,
            jump: Some(vec![JumpRef(SessionId(9))]),
        }));
        r
    }

    #[test]
    fn from_record_loads_every_route_and_selects_the_first() {
        let buf = EditorBuffer::from_record(&two_route_record());
        assert_eq!(buf.routes.len(), 2);
        assert_eq!(buf.route_sel, 0);
        assert_eq!(buf.host, "192.0.2.23");
        assert_eq!(buf.route_label, "公司");
    }

    /// 切到第 2 条再改主机,切回来:两条各自的改动都在。
    /// 自证会变红:`select_route` 里去掉开头的 `flush_route()`。
    #[test]
    fn edits_survive_switching_between_routes() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.host = "10.0.0.1".into();
        buf.select_route(1);
        assert_eq!(buf.host, "127.0.0.1");
        buf.port = "47318".into();
        buf.select_route(0);
        assert_eq!(buf.host, "10.0.0.1");
        let out = buf.all_routes_out().unwrap();
        assert_eq!(out[0].host, "10.0.0.1");
        assert_eq!(out[1].port, 47318);
    }

    /// 删掉正选中的那条:选中落到相邻一条,工作副本换成它的内容。
    #[test]
    fn removing_the_selected_route_selects_a_neighbour() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.select_route(1);
        buf.remove_route(1);
        assert_eq!(buf.routes.len(), 1);
        assert_eq!(buf.route_sel, 0);
        assert_eq!(buf.host, "192.0.2.23");
    }

    #[test]
    fn the_last_route_cannot_be_removed() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.remove_route(1);
        buf.remove_route(0);
        assert_eq!(buf.routes.len(), 1, "最后一条不可删");
    }

    /// 移动时选中跟着那条线路走,不停在原下标上。
    #[test]
    fn moving_keeps_the_selection_on_the_same_route() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.move_route(0, 1);
        assert_eq!(buf.route_sel, 1);
        assert_eq!(buf.host, "192.0.2.23");
        assert_eq!(buf.all_routes_out().unwrap()[0].port, 47317);
    }

    #[test]
    fn adding_a_route_selects_the_new_blank_one() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.add_route();
        assert_eq!(buf.routes.len(), 3);
        assert_eq!(buf.route_sel, 2);
        assert_eq!(buf.host, "");
        assert_eq!(buf.port, "22");
    }

    /// 只是换了选中、什么都没改:不算脏(否则切走时白弹一次确认)。
    /// 自证会变红:`is_dirty` 改回 `buf != baseline`。
    #[test]
    fn switching_the_selected_route_alone_is_not_dirty() {
        let base = EditorBuffer::from_record(&two_route_record());
        let mut buf = base.clone();
        buf.select_route(1);
        assert!(!super::super::buffer::is_dirty(&buf, &base));
        buf.port = "1".into();
        assert!(super::super::buffer::is_dirty(&buf, &base));
    }

    /// 保存写的是第 1 条线路,不是正在看的那条。
    /// 自证会变红:`build_draft` 改回读 `buf.host`。
    #[test]
    fn the_draft_connection_is_the_first_route_not_the_selected_one() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.user = "brain".into();
        buf.select_route(1);
        let d = super::super::buffer::build_draft(&buf).unwrap();
        assert_eq!(d.connection.host, "192.0.2.23");
        assert_eq!(d.connection.port, 22);
    }

    /// 第 2 条线路端口填错,保存被拦下,且报的是哪一条。
    #[test]
    fn a_bad_port_on_another_route_blocks_the_save_and_names_the_route() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.select_route(1);
        buf.port = "99999".into();
        buf.select_route(0);
        let e = buf.all_routes_out().unwrap_err();
        assert!(e.contains("第 2 条线路"), "{e}");
    }
```

`tests_support::record`：如果 `buffer.rs` 测试模块里已有造 `SessionRecord` 的辅助函数，就把它提到一个 `#[cfg(test)] pub(super) mod tests_support` 里复用；没有的话照 `crates/mullion-store/src/route.rs:174-205` 的 `single()` 写一个（`connection.host = host`，`auth = Auth::inline("brain", AuthKind::Password)`）。

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p mullion-app routes::tests 2>&1 | tail -20`
Expected: 编译失败，`routes`、`route_sel`、`route_label`、`select_route` 等不存在。

- [ ] **Step 3: 实现**

`buffer.rs` 的 `EditorBuffer` 里，紧跟 `jump_mode` 加：

```rust
    /// F413-a:选中线路的名称(空 = 自动起名)。和 `host/port/proxy_*/jump_*`
    /// 一起构成「选中线路的工作副本」。
    pub route_label: String,
    /// F413-a:全部线路的快照,顺序即尝试顺序,恒非空。**`route_sel` 那一格可能是旧的**:
    /// 选中线路的最新内容在工作字段里,读全量必须走 `all_routes_out`。
    pub routes: Vec<super::routes::RouteForm>,
    /// 正在编辑第几条。
    pub route_sel: usize,
```

`Default`：`route_label: String::new()`、`route_sel: 0`、`routes` 为**一条**用默认工作字段构造的 `RouteForm`。在 `Default` 里先构造 `buf`，再 `buf.routes = vec![buf.take_route()]`。

`from_record`：保留身份、凭据、透传、SFTP 等字段的装入，**删掉**它对 `rec.connection.host/port` 和 `rec.network` 的回填（:371-396 那两段已搬进 `RouteForm::from_route`），改成：

```rust
        buf.routes = rec.all_routes().iter().map(super::routes::RouteForm::from_route).collect();
        buf.route_sel = 0;
        buf.put_route(buf.routes[0].clone());
```

`routes.rs` 里在 `impl EditorBuffer` 中实现：

```rust
impl EditorBuffer {
    /// 工作字段 → 一条 `RouteForm`。
    pub(crate) fn take_route(&self) -> RouteForm {
        RouteForm {
            label: self.route_label.clone(),
            host: self.host.clone(),
            port: self.port.clone(),
            proxy_mode: self.proxy_mode,
            proxy_host: self.proxy_host.clone(),
            proxy_port: self.proxy_port.clone(),
            proxy_user: self.proxy_user.clone(),
            jump_mode: self.jump_mode,
            jump_chain: self.jump_chain.clone(),
        }
    }

    /// 一条 `RouteForm` → 工作字段。
    pub(crate) fn put_route(&mut self, f: RouteForm) {
        self.route_label = f.label;
        self.host = f.host;
        self.port = f.port;
        self.proxy_mode = f.proxy_mode;
        self.proxy_host = f.proxy_host;
        self.proxy_port = f.proxy_port;
        self.proxy_user = f.proxy_user;
        self.jump_mode = f.jump_mode;
        self.jump_chain = f.jump_chain;
    }

    /// 把工作副本写回快照。所有结构操作的第一步。
    pub(crate) fn flush_route(&mut self) {
        let f = self.take_route();
        match self.routes.get_mut(self.route_sel) {
            Some(slot) => *slot = f,
            // 不变量破了(不该发生):宁可补一条,也不丢用户的输入。
            None => {
                self.routes.push(f);
                self.route_sel = self.routes.len() - 1;
            }
        }
    }

    pub(crate) fn select_route(&mut self, i: usize) {
        if i >= self.routes.len() || i == self.route_sel {
            return;
        }
        self.flush_route();
        self.route_sel = i;
        self.put_route(self.routes[i].clone());
    }

    /// 新线路:空主机、端口 22、代理与跳板都「继承」(与新建会话的默认一致)。
    pub(crate) fn add_route(&mut self) {
        self.flush_route();
        let blank = EditorBuffer::default().take_route();
        self.routes.push(blank.clone());
        self.route_sel = self.routes.len() - 1;
        self.put_route(blank);
    }

    /// 最后一条不可删(设计 §6)。
    pub(crate) fn remove_route(&mut self, i: usize) {
        if self.routes.len() <= 1 || i >= self.routes.len() {
            return;
        }
        self.flush_route();
        self.routes.remove(i);
        if self.route_sel > i || self.route_sel >= self.routes.len() {
            self.route_sel = self.route_sel.saturating_sub(1);
        }
        self.put_route(self.routes[self.route_sel].clone());
    }

    /// 交换 `a`、`b` 两条。选中跟着线路走。
    pub(crate) fn move_route(&mut self, a: usize, b: usize) {
        if a >= self.routes.len() || b >= self.routes.len() || a == b {
            return;
        }
        self.flush_route();
        self.routes.swap(a, b);
        if self.route_sel == a {
            self.route_sel = b;
        } else if self.route_sel == b {
            self.route_sel = a;
        }
    }

    /// 全部线路(含工作副本里的最新改动),按顺序转成 `Route`。
    /// 多条时报错带上「第 N 条线路」,单条时与今天的文案一字不差。
    pub(crate) fn all_routes_out(&self) -> Result<Vec<Route>, String> {
        let mut me = self.clone();
        me.flush_route();
        let multi = me.routes.len() > 1;
        me.routes
            .iter()
            .enumerate()
            .map(|(i, f)| {
                f.to_route().map_err(|e| if multi { format!("第 {} 条线路:{e}", i + 1) } else { e })
            })
            .collect()
    }

    /// 脏判定与「选中哪条」无关:先 flush,再把选中挪回第 1 条。
    pub(crate) fn normalized(&self) -> EditorBuffer {
        let mut me = self.clone();
        me.flush_route();
        me.route_sel = 0;
        me.put_route(me.routes[0].clone());
        me
    }
}
```

`is_dirty` 改为：

```rust
pub(crate) fn is_dirty(buf: &EditorBuffer, baseline: &EditorBuffer) -> bool {
    buf.normalized() != baseline.normalized()
}
```

文档注释补一句：「F413-a:比较前先规范化 —— 只是切换选中的线路不算改动」。

`build_draft`：删掉其中的 `port` 解析和代理、跳板两段（已在 `RouteForm::to_route`），改成：

```rust
    let routes = buf.all_routes_out()?;
    let first = &routes[0];
```

然后 `connection: Connection { host: first.host.clone(), port: first.port, protocol: buf.protocol }`，`network: first.network.clone()`。函数开头的走查 15 注释移到 `to_route` 上。

`SaveIntent` 加字段：

```rust
    /// F413-a:整份线路(第 1 条与 `draft.connection/network` 相同)。
    /// `apply_save` 在 `update`/`add` 之后用 `set_routes` 写入 —— `Vault::update`
    /// 不碰 `routes`/`route_label`,不另写的话表单里的线路改动全部静默丢失。
    pub routes: Vec<mullion_store::route::Route>,
```

`grep -n "SaveIntent {" crates/mullion-app/src` 找到全部构造点（`mod.rs` 的 `save_click`，约 :831-855，以及测试），补上 `routes: buf.all_routes_out()?`（或对应的错误路径：`build_draft` 已经先返回同一个 `Err`，此处可以 `expect`，但要注释写明理由；更稳的是让 `build_draft` 返回 `(SessionDraft, Vec<Route>)`。**选后者**：签名改为 `-> Result<(SessionDraft, Vec<Route>), String>`，调用点 `mod.rs` 保存、`app.rs::build_probe_config`、测试一并改）。

- [ ] **Step 4: 跑测试确认通过，旧测试不回退**

Run: `cargo test -p mullion-app session_manager 2>&1 | grep -E "test result|FAILED|panicked"`
Expected: 全部通过。如果有旧测试因 `build_draft` 签名变了编译失败，只改它的解构写法（`let (d, _) = build_draft(..)`），**不改断言**。

- [ ] **Step 5: 提交**

```bash
git add -u crates/mullion-app
git commit -m "feat(app): 编辑缓冲区持有全部线路,保存取第 1 条、脏判定忽略选中 (F413)"
```

---

### Task 3: 保存写入全部线路（先校验后写）

**Files:**
- Modify: `crates/mullion-app/src/shell/store.rs`（`set_bookmarks` 下方，约 :212）
- Modify: `crates/mullion-app/src/app.rs`（`apply_save` :20815-20868；测试在 :37040 一带）

- [ ] **Step 1: 写失败测试**（放在 `apply_save_new_returns_id_allocated_by_store` 旁边，照它造 store 的写法）

```rust
    /// F413-a:表单里的第 2 条线路真的落进库里(`Vault::update` 不碰 `routes`)。
    /// 自证会变红:删掉 `apply_save` 里的 `set_routes` 调用。
    #[test]
    fn apply_save_writes_every_route() {
        let (mut store, _dir) = /* 照 apply_save_new_returns_id_allocated_by_store 造 store */;
        let mut save = /* 照同一测试造一个新建的 SaveIntent */;
        save.routes.push(mullion_store::route::Route {
            label: Some("在家".into()),
            host: "127.0.0.1".into(),
            port: 47317,
            network: Default::default(),
        });
        let id = apply_save(&mut store, save, "2026-12-21T00:00:00Z").unwrap();
        let rec = store.vault().get(id).unwrap();
        assert_eq!(rec.routes.len(), 1);
        assert_eq!(rec.routes[0].port, 47317);
    }

    /// 两条线路各用一个不同的认证代理:拒绝,且**库里什么都没改**。
    /// 自证会变红:把校验挪到 `update` 之后。
    #[test]
    fn apply_save_refuses_two_auth_proxies_without_touching_the_store() {
        let (mut store, _dir) = /* 同上,并先 add 一条会话拿到 id,save 成编辑它 */;
        let before = store.vault().get(id).unwrap().clone();
        let auth = |h: &str| mullion_store::NetworkPrefs {
            proxy: Some(mullion_store::ProxyChoice::Socks5(mullion_store::ProxyEndpoint {
                host: h.into(), port: 1080, user: Some("u".into()),
            })),
            jump: None,
        };
        save.draft.identity.name = "改了名".into();
        save.routes[0].network = auth("p1");
        save.routes.push(mullion_store::route::Route { label: None, host: "h2".into(), port: 22, network: auth("p2") });
        let e = apply_save(&mut store, save, "t").unwrap_err();
        assert!(e.contains("代理"), "{e}");
        assert_eq!(store.vault().get(id).unwrap(), &before);
    }
```

两处 `/* 照 … */` 是**指示，不是占位**：动手前先读 `apply_save_new_returns_id_allocated_by_store`（`app.rs:37040`）和 `apply_save_merges_three_secret_slots_independently_and_syncs_has_passphrase`（:37163），照抄它们造 store 和 SaveIntent 的那几行（SaveIntent 现在多一个 `routes` 字段，第 1 条要与 `draft.connection` 一致）。

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p mullion-app apply_save_ 2>&1 | grep -E "test result|FAILED|panicked"`
Expected: 两条新测试失败（第 2 条线路没写入；校验不存在）。

- [ ] **Step 3: 实现**

`store.rs`：

```rust
    /// F413-a:整份替换线路。校验(认证代理至多一个)在 vault 里,先校验后写。
    pub fn set_routes(
        &mut self,
        id: SessionId,
        routes: Vec<mullion_store::route::Route>,
        now: &str,
    ) -> Result<(), StoreError> {
        self.vault.set_routes(id, routes, now)
    }
```

`apply_save`：解构 `routes`；在 `merge_secret` **之前**加校验（分组取**保存之后**的分组，即 `draft.identity.group_id`）：

```rust
    // F413-a:先校验再动库。`update` 之后再拒绝的话,内存里已经改了一半、
    // 而磁盘没写 —— 下一次任何保存都会把那一半带出去。
    let group = draft
        .identity
        .group_id
        .and_then(|g| store.groups().iter().find(|x| x.id == g));
    mullion_store::route::validate_routes(&routes, group)
        .map_err(|e| format!("保存失败:{e}"))?;
```

`Some(id)` 分支：`update` 之后、`set_bookmarks` 之前：

```rust
            store
                .set_routes(id, routes, now)
                .map_err(|e| format!("保存失败:{e}"))?;
```

`None` 分支：`let id = store.add(draft, now);` 之后同样调用 `set_routes`。

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p mullion-app apply_save 2>&1 | grep -E "test result|FAILED|panicked"`
Expected: 全过。

- [ ] **Step 5: 提交**

```bash
git add -u crates/mullion-app
git commit -m "feat(app): 保存会话时写入全部线路,认证代理冲突先拒绝再动库 (F413)"
```

---

### Task 4: 「连接」页的线路列表

**Files:**
- Modify: `crates/mullion-app/src/ui/session_manager/fields.rs`（`basic` :175-384；测试模块）
- Modify: `crates/mullion-app/src/ui/session_manager/routes.rs`（列表行标签）

布局（用户已定）：

```
基本      名称 [...]
          协议 ssh
线路      （仅多条时出现）
          顺序即尝试顺序;前一条连不上才试下一条
          [直连 · 192.0.2.23:22      ] ↑ ↓ ×
          [经「J」 · 127.0.0.1:47317  ] ↑ ↓ ×     ← 选中的行高亮
          + 添加线路
          线路名称 [      ] (留空自动起名)
          主机 [...]  端口 [...]
归类 …
代理 …（编辑选中线路）
跳板 …（编辑选中线路）
```

单线路时：「基本」分节与今天完全一样（名称、主机、端口、协议），只在网格下方多一个「+ 添加线路」按钮。

- [ ] **Step 1: 写失败测试**（`fields.rs` tests，用现有的 `run_basic` / `find_text_pos` / `sess`）

```rust
    /// 单线路:不出现线路列表,只多一个「+ 添加线路」(设计 §6「与今天一致」)。
    #[test]
    fn a_single_route_session_shows_no_route_list() {
        let mut buf = EditorBuffer::default();
        let out = run_basic(&mut buf, &[]);
        assert!(find_text_pos(&out.shapes, "+ 添加线路").is_some());
        assert!(find_text_pos(&out.shapes, "顺序即尝试顺序").is_none());
        assert!(find_text_pos(&out.shapes, "线路名称").is_none());
    }

    /// 多线路:列出每条(自动标签 + 地址),给出顺序说明和线路名称框。
    #[test]
    fn a_multi_route_session_lists_every_route() {
        let sessions = [sess(9, "跳板机", "10.0.0.9")];
        let mut buf = EditorBuffer::default();
        buf.host = "192.0.2.23".into();
        buf.add_route();
        buf.host = "127.0.0.1".into();
        buf.port = "47317".into();
        buf.jump_mode = JumpModeUi::Custom;
        buf.jump_chain = vec![SessionId(9)];
        buf.select_route(0);
        let out = run_basic(&mut buf, &sessions);
        assert!(find_text_pos(&out.shapes, "顺序即尝试顺序").is_some());
        assert!(find_text_pos(&out.shapes, "192.0.2.23:22").is_some());
        assert!(find_text_pos(&out.shapes, "127.0.0.1:47317").is_some());
        assert!(find_text_pos(&out.shapes, "经「跳板机」").is_some(), "自动标签要用跳板名");
        assert!(find_text_pos(&out.shapes, "线路名称").is_some());
    }
```

`find_text_pos` 是按整段文本匹配还是子串匹配，先读它的实现（`grep -n "fn find_text_pos" fields.rs`）。如果是整段匹配，就把断言改成与行文本完全一致的字符串（例如 `"直连 · 192.0.2.23:22"`），**不放宽成别的判据**。

在 `routes.rs` 的 tests 里加行标签的纯函数测试：

```rust
    #[test]
    fn a_route_row_shows_its_auto_label_and_address() {
        let f = RouteForm::from_route(&route("127.0.0.1", 47317, NetworkPrefs {
            proxy: None,
            jump: Some(vec![JumpRef(SessionId(9))]),
        }));
        let name_of = |id: SessionId| (id == SessionId(9)).then(|| "J".to_string());
        assert_eq!(row_text(&f, None, name_of), "经「J」 · 127.0.0.1:47317");
        let mut bad = f.clone();
        bad.port = "x".into();
        assert_eq!(row_text(&bad, None, name_of), "经「J」 · 127.0.0.1:x", "端口没填好也照原样显示,不吞掉整行");
    }
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p mullion-app -- route_row a_single_route a_multi_route 2>&1 | grep -E "test result|FAILED|panicked|error"`
Expected: 失败（`row_text` 不存在；「+ 添加线路」没画）。

- [ ] **Step 3: 实现行标签**（`routes.rs`）

```rust
/// 列表一行:「标签 · host:port」。标签由 store 的 `display_label` 起
/// (与拨号时 `RouteCand.label` 同一个函数),继承的跳板/代理按分组解析。
/// 端口没填好时原样显示用户输入,不因一格错把整行变空。
pub(crate) fn row_text(
    f: &RouteForm,
    group: Option<&mullion_store::GroupRecord>,
    name_of: impl Fn(SessionId) -> Option<String>,
) -> String {
    let mut probe = f.clone();
    if super::validate::port(&probe.port).is_err() {
        probe.port = "22".into();
    }
    if probe.host.trim().is_empty() {
        probe.host = "?".into();
    }
    let label = match probe.to_route() {
        Ok(r) => {
            let (proxy, chain) = mullion_store::route::effective_network(&r, group);
            mullion_store::route::display_label(&r, &chain, proxy.as_ref(), name_of)
        }
        // 代理端口坏了等:退到用户起的名字,没起就「线路」。
        Err(_) => Some(f.label.trim().to_string()).filter(|l| !l.is_empty()).unwrap_or_else(|| "线路".into()),
    };
    format!("{label} · {}:{}", f.host.trim(), f.port.trim())
}
```

- [ ] **Step 4: 实现 UI**（`fields.rs::basic`）

1. 把主机行和端口行（:212-244）原样抽成 `fn host_port_rows(ui: &mut Ui, t: &Theme, buf: &mut EditorBuffer, touched: &mut super::validate::Touched)`，在 `grid` 闭包里调用，行为不变。
2. 「基本」网格里：`let multi = buf.routes.len() > 1;`。`!multi` 时在名称后调 `host_port_rows`（与今天顺序一致）；`multi` 时跳过，主机和端口挪到下面的「线路」分节。
3. 「基本」网格结束后：

```rust
    let group = buf
        .preserved_group_id
        .and_then(|gid| groups.iter().find(|g| g.id == gid));
    let name_of = |id: SessionId| sessions.iter().find(|s| s.id == id).map(|s| s.identity.name.clone());
    if buf.routes.len() <= 1 {
        if ui.button("+ 添加线路").clicked() {
            buf.add_route();
        }
    } else {
        section(ui, t, "会话管理器/右栏", "线路", &mut first);
        ui.label(
            egui::RichText::new("顺序即尝试顺序;前一条连不上才试下一条")
                .color(crate::theme::c32(t.fg_muted)),
        );
        // 先 flush,列表才显示工作副本里的最新内容。
        buf.flush_route();
        let len = buf.routes.len();
        let (mut pick, mut swap, mut remove) = (None, None, None);
        for i in 0..len {
            let text = super::routes::row_text(&buf.routes[i], group, name_of);
            ui.push_id(("sm_route_row", i), |ui| {
                ui.horizontal(|ui| {
                    use crate::ui::icon::{icon_button, Glyph};
                    let icon_w = ui.spacing().interact_size.y + ui.spacing().item_spacing.x;
                    let w = field_w(ui.available_width(), FIELD_W_L, 3.0 * icon_w);
                    if ui
                        .add_sized([w, ui.spacing().interact_size.y], egui::SelectableLabel::new(i == buf.route_sel, text))
                        .clicked()
                    {
                        pick = Some(i);
                    }
                    if icon_button(ui, Glyph::ArrowUp, i > 0, "上移(先试)") {
                        swap = Some((i, i - 1));
                    }
                    if icon_button(ui, Glyph::ArrowDown, i + 1 < len, "下移(后试)") {
                        swap = Some((i, i + 1));
                    }
                    if icon_button(ui, Glyph::Cross, true, "删除这条线路") {
                        remove = Some(i);
                    }
                });
            });
        }
        // 变更在遍历后统一施加(同自动化命令列表,fields.rs:1611 的理由)。
        if let Some(i) = pick { buf.select_route(i); }
        if let Some((a, b)) = swap { buf.move_route(a, b); }
        if let Some(i) = remove { buf.remove_route(i); }
        if ui.button("+ 添加线路").clicked() {
            buf.add_route();
        }
        // 选中线路的名称 + 主机 + 端口。id 带上 route_sel:切换线路后
        // TextEdit 的撤销栈不能串到另一条线路上(同 :1530 世代号的理由)。
        ui.push_id(("sm_route_edit", buf.route_sel), |ui| {
            grid(ui, "sm_route_fields", |ui| {
                ui.label("线路名称");
                ui.add(
                    egui::TextEdit::singleline(&mut buf.route_label)
                        .hint_text("留空自动起名")
                        .desired_width(field_w(ui.available_width(), FIELD_W_M, 0.0)),
                );
                ui.end_row();
                host_port_rows(ui, t, buf, touched);
            });
        });
    }
```

「删除」按钮在只剩一条时不会出现（单线路走上面的分支），所以 `icon_button` 的 enabled 恒为 `true`。

4. 代理、跳板分节同样要按线路隔离撤销栈：把 `network(..)` 和 `jump(..)` 两个调用（:372-383）包进 `ui.push_id(("sm_route_net", buf.route_sel), |ui| { … })`。`first` 游标照常往里传。
5. 多线路时，代理/跳板编辑的是选中那条，要让用户看得出来：在这两次调用之前，多线路时加一行灰字 `"以下代理与跳板属于:「{row_text 的标签部分}」"`。单线路时不画。

- [ ] **Step 5: 跑测试**

Run: `cargo test -p mullion-app session_manager 2>&1 | grep -E "test result|FAILED|panicked"`，再跑两个守护：
`cargo test -p mullion-app --test form_guidelines --test glyph_whitelist 2>&1 | grep -E "test result|FAILED"`
Expected: 全过。form_guidelines 要求 session_manager 目录下 `add_space` / `desired_width` 不写数字字面量（上面的代码只用了 `field_w`）。glyph_whitelist：文案里的「」〈〉;· 都在白名单内；`↑↓` 用的是自绘图标，不是字符。

- [ ] **Step 6: 提交**

```bash
git add -u crates/mullion-app
git commit -m "feat(app): 会话管理器连接页线路列表:增删、上下移、选中编辑 (F413)

守护:form_guidelines、glyph_whitelist"
```

---

### Task 5: 编辑器的校验、查重、测试连接跟上多线路

**Files:**
- Modify: `crates/mullion-app/src/ui/session_manager/editor.rs`（:130-160 校验与查重；:683 测试连接结果过期判据）
- Modify: `crates/mullion-app/src/ui/session_manager/dedupe.rs`
- Modify: `crates/mullion-app/src/app.rs`（`build_probe_config`）

- [ ] **Step 1: 写失败测试**

`dedupe.rs` tests（照该文件现有测试造记录的写法）：

```rust
    /// F413-a:第 2 条线路撞上另一条会话的地址,也算重复(设计 §3「这台设备有哪些地址」)。
    /// 自证会变红:`duplicate_of` 只比 `addrs[0]`。
    #[test]
    fn a_second_route_matching_another_session_counts_as_duplicate() {
        let other = /* 现有造记录辅助:name "Brain",user "brain",host "127.0.0.1",port 47317 */;
        let addrs = [("192.0.2.23".to_string(), 22u16), ("127.0.0.1".to_string(), 47317u16)];
        assert_eq!(
            duplicate_of("Brain", "brain", &addrs, Protocol::Ssh, None, &[other.clone()], &[]),
            Some(other.id)
        );
    }
```

`routes.rs` tests：

```rust
    /// 测试连接测的是**正在编辑的那条**线路。
    #[test]
    fn the_probe_targets_the_selected_route() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        buf.user = "brain".into();
        buf.select_route(1);
        let d = buf.probe_draft().unwrap();
        assert_eq!((d.connection.host.as_str(), d.connection.port), ("127.0.0.1", 47317));
        assert_eq!(d.network.jump, Some(vec![JumpRef(SessionId(9))]));
    }

    /// 换了选中线路,上一次的测试结果就不再适用(哪怕什么都没改)。
    #[test]
    fn switching_route_makes_a_probe_result_stale() {
        let at_probe = EditorBuffer::from_record(&two_route_record());
        let mut cur = at_probe.clone();
        cur.select_route(1);
        assert!(probe_stale(&cur, &at_probe));
        cur.select_route(0);
        assert!(!probe_stale(&cur, &at_probe));
    }

    /// 两条线路各配一个不同的认证代理:编辑时就给出原因(保存按钮据此禁用)。
    #[test]
    fn two_auth_proxies_are_reported_while_editing() {
        let mut buf = EditorBuffer::from_record(&two_route_record());
        for i in 0..2 {
            buf.select_route(i);
            buf.proxy_mode = ProxyModeUi::Socks5;
            buf.proxy_host = format!("p{i}");
            buf.proxy_user = "u".into();
        }
        assert!(route_issue(&buf, None).unwrap().contains("代理"));
    }
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p mullion-app -- duplicate probe_ route_issue two_auth 2>&1 | grep -E "test result|FAILED|error\["`
Expected: 编译失败（签名、函数不存在）。

- [ ] **Step 3: 实现**

`routes.rs`：

```rust
impl EditorBuffer {
    /// 「测试连接」用的草稿:与保存同一个 `build_draft`,只把连接与网络换成选中线路。
    pub(crate) fn probe_draft(&self) -> Result<mullion_store::SessionDraft, String> {
        let (mut d, _) = super::buffer::build_draft(self)?;
        let r = self.take_route().to_route()?;
        d.connection.host = r.host;
        d.connection.port = r.port;
        d.network = r.network;
        Ok(d)
    }
}

/// 测试连接的结果是否已过期:表单动过,或换了正在看的线路。
pub(crate) fn probe_stale(cur: &EditorBuffer, at_probe: &EditorBuffer) -> bool {
    super::buffer::is_dirty(cur, at_probe) || cur.route_sel != at_probe.route_sel
}

/// 线路层面不能保存的原因(端口/主机填错、认证代理冲突)。`None` = 可以保存。
pub(crate) fn route_issue(buf: &EditorBuffer, group: Option<&mullion_store::GroupRecord>) -> Option<String> {
    match buf.all_routes_out() {
        Err(e) => Some(e),
        Ok(rs) => mullion_store::route::validate_routes(&rs, group).err().map(|e| e.to_string()),
    }
}
```

`editor.rs`：
- :683 `super::is_dirty(cur, at_probe)` 改为 `super::routes::probe_stale(cur, at_probe)`。
- :137 的 `missing` 之后算 `route_issue`（分组取 `buf.preserved_group_id`，与 `fields::basic` 相同）。保存按钮的禁用条件加上 `|| route_issue.is_some()`，禁用时 `on_disabled_hover_text(issue)`（表单规范第 9 条）。**只在多线路时**在线路列表下方用 `form::field_error` 画出这句：单线路时端口的红字已经由 `host_port_rows` 画了，不重复。具体位置：`editor.rs` 拿不到 `basic` 内部布局，所以把 `route_issue` 当参数传给 `fields::basic`，由它在「+ 添加线路」后面画。
- 查重：`duplicate_of` 的调用改为传全部线路地址：

```rust
    let addrs: Vec<(String, u16)> = buf
        .all_routes_out()
        .map(|rs| rs.into_iter().map(|r| (r.host, r.port)).collect())
        .unwrap_or_default();
```

`dedupe.rs`：
- `duplicate_of(name, user, addrs: &[(String, u16)], protocol, editing, all, credentials)`：把 `r.connection.host == host && r.connection.port == port` 换成「`r.all_routes()` 中任一 `(host, port)` 落在 `addrs` 里」（比较前 `trim`）。
- `looks_same`：`a.connection.host == b.connection.host` 换成「两边 `all_routes()` 的主机集合有交集」。
- 删掉 :22-23 那段「F411:多线路设备只比第 1 条线路……」注释（它的前提「表单只编辑这一条」已不成立），改写为「F413-a:遍历全部线路(设计 §3)」。

`app.rs::build_probe_config`：`build_draft(buf)?` 改为 `buf.probe_draft()?`（`probe_draft` 需要 `pub(crate)` 可见，且 `routes` 模块经 `session_manager` 导出，跟随 Task 1 的导出写法）。

- [ ] **Step 4: 跑测试**

Run: `cargo test -p mullion-app 2>&1 </dev/null | grep -E "test result|FAILED|panicked"`
Expected: 全过。

- [ ] **Step 5: 提交**

```bash
git add -u crates/mullion-app
git commit -m "feat(app): 线路校验禁用保存、查重遍历全部线路、测试连接测选中线路 (F413)"
```

---

### Task 6: 列表副标题显示第一候选线路（与选路同源）

**Files:**
- Modify: `crates/mullion-ssh/src/route_pick.rs`（`Ledger` 加 Debug）
- Modify: `crates/mullion-app/src/ui/badge.rs`（`AppearanceCache`）
- Modify: `crates/mullion-app/src/app.rs`（`refresh_appearance` :11968；App 初始化 :3703 一带）
- Modify: `crates/mullion-app/src/ui/launcher.rs`（`session_subtitle` :369；调用 :464）
- Modify: `crates/mullion-app/src/ui/session_manager/list.rs`（:800-804、:204-209）

- [ ] **Step 1: 写失败测试**（`badge.rs` tests）

```rust
    use mullion_ssh::route_pick::{Ledger, RouteCand};
    use std::time::Instant;

    fn view(label: &str, key: &str, addr: &str) -> RouteView {
        RouteView { label: label.into(), key: key.into(), host: addr.into() }
    }

    /// 无降级:第一候选就是用户排的第 1 条。
    #[test]
    fn the_first_candidate_follows_the_user_order() {
        let l = Ledger::default();
        let v = [view("直连", "192.0.2.23:22", "192.0.2.23"), view("在家", "127.0.0.1:47317", "127.0.0.1")];
        assert_eq!(first_candidate(&v, &l, Instant::now()).unwrap().label, "直连");
    }

    /// **与选路同源**:降级期内的线路排到后面,副标题跟着换;参数坏(键为空)的跳过。
    /// 用真实的 `pick` 对照,而不是另写一份期望 ——「显示 A、连上 B」靠这条防。
    #[test]
    fn the_first_candidate_is_what_pick_would_choose() {
        let l = Ledger::default();
        let now = Instant::now();
        l.note_at("192.0.2.23:22", &Err("超时".into()), now);
        let v = [
            view("坏的", "", "x"),
            view("直连", "192.0.2.23:22", "192.0.2.23"),
            view("在家", "127.0.0.1:47317", "127.0.0.1"),
        ];
        let cands: Vec<RouteCand<usize>> = v
            .iter()
            .enumerate()
            .map(|(i, x)| RouteCand {
                label: x.label.clone(),
                key: x.key.clone(),
                plan: if x.key.is_empty() { Err("坏".into()) } else { Ok(i) },
            })
            .collect();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let picked = rt
            .block_on(mullion_ssh::route_pick::pick(cands, &l, |_| async { Ok(()) }))
            .unwrap();
        assert_eq!(first_candidate(&v, &l, now).unwrap().label, picked.label);
        assert_eq!(picked.label, "在家");
    }

    #[test]
    fn the_try_order_hover_lists_routes_only_when_there_are_several() {
        let l = Ledger::default();
        let one = [view("直连", "a:22", "a")];
        assert_eq!(try_order_text(&one, &l, Instant::now()), None);
        let two = [view("直连", "a:22", "a"), view("在家", "b:22", "b")];
        assert_eq!(
            try_order_text(&two, &l, Instant::now()).unwrap(),
            "依次尝试:直连 a → 在家 b\n前一条 3 秒连不上才换下一条"
        );
    }
```

`mullion-app` 的 dev-dependencies 里如果没有 `tokio`（带 `rt` 特性），先看 `Cargo.toml`：app 本身依赖 tokio，测试可以直接用。`pick` 若不是 `pub`，看 `route_pick.rs:172`：它是 `pub async fn`。

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p mullion-app badge:: 2>&1 | grep -E "test result|FAILED|error\["`
Expected: 编译失败（`RouteView` / `first_candidate` / `try_order_text` 不存在）。

- [ ] **Step 3: 实现**

`route_pick.rs`（`Ledger` 定义之后）：

```rust
impl std::fmt::Debug for Ledger {
    /// 账本里是主机地址和失败原因,不打印 —— 只是让持有它的结构能派生 Debug。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Ledger(..)")
    }
}
```

`badge.rs`：

```rust
/// F413-a:一条线路在列表上要用到的全部信息。由 `refresh_appearance` 从
/// `SessionStore::dial_routes_for` 预算(**与拨号同一个来源**),每帧只做排序。
#[derive(Debug, Clone, PartialEq)]
pub struct RouteView {
    pub label: String,
    /// 首跳键;参数解析失败的线路为空串(拨号时 `pick` 会跳过它)。
    pub key: String,
    pub host: String,
}

/// 这台设备此刻**第一个会去试**的线路。排序调 `Ledger::order_at`(设计 §5「副标题
/// 与选路同源」),再跳过键为空的那些(同 `pick`)。全坏时退回第 1 条。
pub fn first_candidate<'a>(views: &'a [RouteView], ledger: &Ledger, now: Instant) -> Option<&'a RouteView> {
    let ordered = ledger.order_at(views.iter().collect(), |v| v.key.as_str(), now);
    ordered.iter().find(|v| !v.key.is_empty()).copied().or_else(|| views.first())
}

/// 悬停文字。单线路返回 `None`(没有「依次」可言)。措辞对齐项目行的
/// `candidates_hover_text`(project_row.rs:242)。
pub fn try_order_text(views: &[RouteView], ledger: &Ledger, now: Instant) -> Option<String> {
    if views.len() < 2 {
        return None;
    }
    let ordered = ledger.order_at(views.iter().collect(), |v| v.key.as_str(), now);
    let line = ordered
        .iter()
        .map(|v| format!("{} {}", v.label, v.host))
        .collect::<Vec<_>>()
        .join(" → ");
    Some(format!("依次尝试:{line}\n前一条 3 秒连不上才换下一条"))
}
```

`AppearanceCache` 加两个字段和三个方法：

```rust
    /// F413-a:每台设备的线路视图。只由 `set_routes` 整表替换。
    routes: HashMap<SessionId, Vec<RouteView>>,
    /// 与 `App.route_ledger` 是同一份(克隆共享 `Arc`)。
    ledger: Ledger,
```

```rust
    pub fn attach_ledger(&mut self, ledger: Ledger) { self.ledger = ledger; }
    pub fn set_routes(&mut self, routes: HashMap<SessionId, Vec<RouteView>>) { self.routes = routes; }

    /// 副标题用的主机:第一候选线路的;没有线路视图(凭据悬空等)时 `None`,调用方退回 `connection.host`。
    pub fn first_host(&self, id: SessionId) -> Option<&str> {
        let v = self.routes.get(&id)?;
        first_candidate(v, &self.ledger, Instant::now()).map(|r| r.host.as_str())
    }

    pub fn try_order(&self, id: SessionId) -> Option<String> {
        try_order_text(self.routes.get(&id)?, &self.ledger, Instant::now())
    }
```

`rebuild` 不清 `routes`（两张表各有各的重建入口；`refresh_appearance` 两个都调）。

`app.rs`：
- App 初始化之后（`appearance: Default::default()` 所在的构造结束、`self.refresh_appearance()`（:3799）之前）加 `self.appearance.attach_ledger(self.route_ledger.clone());`。
- `refresh_appearance` 的 `Some(s)` 分支在 `rebuild` 之后：

```rust
                // F413-a:副标题的线路视图,与拨号同源(`dial_routes_for`)。
                // 整台设备不可拨(凭据悬空)就不放,列表退回 `connection.host`。
                let routes = s
                    .list()
                    .iter()
                    .filter_map(|rec| {
                        let (cands, _) = s.dial_routes_for(rec.id).ok()?;
                        let views = cands
                            .into_iter()
                            .zip(rec.all_routes())
                            .map(|(c, r)| crate::ui::badge::RouteView { label: c.label, key: c.key, host: r.host })
                            .collect();
                        Some((rec.id, views))
                    })
                    .collect();
                self.appearance.set_routes(routes);
```

  `None` 分支加 `self.appearance.set_routes(Default::default());`。`dial_routes_for` 只读内存里的 vault，不做 IO。`zip` 依赖它与 `all_routes()` 同序：`dial_routes_for` 用的是 `route_paths`，后者就是 `rec.all_routes().into_iter().map(..)`（vault.rs:1572），同序。

- 启动页：`session_subtitle(r, credentials)` 加参数 `appearance: &AppearanceCache`，主机取 `appearance.first_host(r.id).unwrap_or(&r.connection.host)`。调用点 :464 传 `cx.lists.appearance`。该行的悬停照项目行写法（project_row.rs:577-592，`sub_rect.contains(pointer)` + `show_tooltip_at_pointer`）挂 `appearance.try_order(r.id)`；为 `None` 时不挂。
- 会话管理器列表 :800-804：`rec.connection.host` 换成 `appearance_cache.first_host(rec.id).unwrap_or(&rec.connection.host)`。这里手上的 `appearance` 是 `&AppearanceCache`（`list.rs:762`），注意不要和单条的 `a: &Appearance` 混用。:204-209 的悬停：`Full` 档在 `try_order` 为 `Some` 时挂 `on_hover_text(order)`；`Compact` / `Icons` 档在原有文字后追加 `\n{order}`。

- [ ] **Step 4: 跑测试**

Run: `cargo test -p mullion-app 2>&1 </dev/null | grep -E "test result|FAILED|panicked"`；`cargo test -p mullion-ssh route_pick 2>&1 | grep -E "test result|FAILED"`
Expected: 全过。

- [ ] **Step 5: 提交**

```bash
git add -u crates/mullion-app crates/mullion-ssh
git commit -m "feat(app): 会话列表与启动页副标题显示第一候选线路,悬停列尝试顺序 (F413)

排序调 Ledger::order_at,线路视图取自 dial_routes_for,与拨号同源"
```

---

### Task 7: 跑绿、登记、发版

**Files:**
- Modify: `spec.md`（F413 行）
- Modify: `docs/superpowers/specs/2026-12-17-device-routes-design.md`（§7 表 R4 一行后加一句拆片说明）

- [ ] **Step 1: 全量绿**

```bash
cd /data/Mullion
cargo test --workspace </dev/null > /tmp/test.log 2>&1; grep -nE "test result|FAILED|panicked" /tmp/test.log | tail -20
cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -5
cargo fmt --check
```

Expected: 无 FAILED；clippy 无输出；fmt 无 diff。T1/T3/T7 守护（`emulator::tests::pty_write_is_collected`、`app::tests::redraw_is_frame_capped`、`frame::tests`）包含在内。本片没碰事件循环，但改了 `refresh_appearance`。

- [ ] **Step 2: 登记**

`spec.md` F413 行状态改为：「拆为 a/b。**a 已实现**(线路编辑表单 + 列表/启动页副标题第一候选;计划 `docs/superpowers/plans/2026-12-21-f413a-route-form-subtitle.md`);b(标题条线路菜单、手动指定、恢复自动、改走下一条)在 F414 之后」。

设计文档 §7 R4 行下加一句：「2026-12-21 用户定:R4 拆 a(表单+副标题)/b(标题条与手动指定),次序 a → R5 → b。」

```bash
git add spec.md docs/superpowers/specs/2026-12-17-device-routes-design.md docs/superpowers/plans/2026-12-21-f413a-route-form-subtitle.md
git commit -m "docs: F413-a 计划与状态登记 (F413)"
```

- [ ] **Step 3: 发版**

按 `.claude/skills/release-windows/SKILL.md` 一条龙（升 patch → 跑绿 → 交叉编译 + objdump → 签名 → Release）。

- [ ] **Step 4: 人工验收清单（写进 Release notes）**

1. 打开 Brain 会话 →「+ 添加线路」→ 填 `127.0.0.1` / `47317`、跳板按 BrainR 的配置 → 保存 → 重开管理器，两条线路都在，顺序不变。
2. 选中第 2 条改端口、切回第 1 条、再切回去：改动还在；不保存直接切到别的会话，弹「未保存」确认。
3. 上移 / 下移后保存，列表副标题的地址跟着第 1 条变。
4. 两条线路各配一个带用户名的代理：保存按钮变灰，悬停说明原因。
5. 断开局域网让直连探测失败一次后，5 分钟内会话列表副标题显示 `127.0.0.1`，悬停顺序是「在家 → 直连」。
6. 单线路会话的「连接」页与 v0.1.167 一样，只多一个「+ 添加线路」。
7. 两条线路时「测试连接」测的是选中那条（看报错或成功里的地址）。

无法自动验证：列表行的视觉、高亮、按钮对齐；悬停浮层位置。

---

## 自查记录

- 设计 §6「会话管理器」：线路列表（Task 4）、标签/主机/端口/跳板/代理（Task 4 选中编辑沿用现有分节）、上移/下移/删除与最后一条不可删（Task 2、4）、顺序说明灰字（Task 4）、自动标签（Task 4 `row_text` → `display_label`）。
- §6「列表/启动页」副标题 + 悬停（Task 6）。§5「副标题与选路同源」（Task 6 对照 `pick` 的测试）。
- §3「查重遍历全部线路」（Task 5）。D9 认证代理校验（Task 3 保存、Task 5 编辑时）。
- 不在本片：标题条、手动指定、恢复自动、改走下一条（F413-b）；合并（F414）；手机端（设计 §6 只读）。
