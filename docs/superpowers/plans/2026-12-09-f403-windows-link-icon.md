# F403 标题条 Windows 连接图标 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 标题条三按钮凹槽左侧加一个可点击的 Windows 连接图标(开启/取消/关闭/禁用四形态),删掉最左的旧标记。

**Architecture:** 纯 UI 切片。形态由 `TitleView.win_menu`(`win_link::menu_state` 的结果,节点级)推导,动作走现有
`TitleAction.win_menu`;App 侧处理分支不动,只删旧标记的取数。设计见
`docs/superpowers/specs/2026-12-09-f403-title-bar-link-icons-design.md`。

**Tech Stack:** egui 0.30(手动 `allocate_exact_size` + `interact` 固定 id,同 `small_action_button`)。

---

### Task 1: 图标与动作(`crates/mullion-app/src/ui/pane_title.rs`)

- [ ] 先写测试(同文件 `tests`,复用 `win_view` / `click_button_with` / `delay`):
  - `clicking_the_windows_icon_starts_cancels_or_closes_by_state`:`Start`/`Cancel`/`Close` 点 `win_icon_id(PaneId(1))`
    得 `Some((PaneId(1), 对应 WinMenuPick))`。
  - `a_disabled_windows_icon_is_drawn_but_does_nothing`:`StartDisabled` 有该 id 的矩形、点击得 `None`。
  - `a_hidden_windows_icon_takes_no_room`:`Hidden` 与抽屉下 `read_response(win_icon_id)` 为 `None`,且三按钮矩形与
    `Start` 时相同(图标在按钮组左边,不挤按钮)、凹槽只有一块。
  - `a_double_click_on_the_windows_icon_acts_only_once`:相隔 0.1s 连点两次,第二帧 `win_menu == None`。
  - `pressing_on_the_windows_icon_never_starts_a_title_bar_drag`:两块 pane,在图标上按下拖到另一块松手,`swap == None`
    (`Start` 与 `StartDisabled` 各一遍)。
  - `the_windows_icon_stays_put_whatever_the_stats_do`:有/无 `stats`、宽 1200 与窄 300,图标矩形相对右沿不变且在场;
    Area 矩形恒等于 `title_px`。
  - `the_link_icons_sit_in_their_own_groove_left_of_the_buttons`:两块 `sunken_bg` 凹槽,互不相交,图标凹槽在左。
  - 重写 `only_the_opening_mark_asks_for_repaints` → `only_the_opening_icon_asks_for_repaints`
    (`Cancel` ≤100ms;`Start`/`Close`/`StartDisabled` 为 `Duration::MAX`)。
- [ ] 跑 `cargo test -p mullion-app pane_title` 确认红。
- [ ] 实现:`win_icon_id`;`link_icon(ui, id, menu, t) -> (Response, Option<WinMenuPick>)`(尺寸同
  `small_action_button`;`Cancel` 分支内 `request_repaint_after(100ms)`;动作判据
  `clicked() && !double_clicked() && !triple_clicked()`);`show` 里三按钮凹槽回填之后、端口格之前画图标凹槽
  (`!v.drawer && v.win_menu != Hidden`),矩形进 `click_rects`;删左侧旧标记块;删 `TitleView.win_mark`。
- [ ] 现有凹槽测试 `the_three_buttons_sit_in_one_sunken_group_apart_from_the_stats` 用的是 `Hidden`,应保持一块凹槽不变。

### Task 2: 清理死代码

- [ ] `app.rs`:删 `win_mark:` 字段初始化、`win_members` 取数、`win_mark_of` 及其测试。
- [ ] `win_link.rs`:删 `WinMark`。`WinLinks::members()` 保留(`app.rs` 另有两处调用)。
- [ ] `ui/pane_edges.rs`、`ui/mod.rs`、`ui/files_panel.rs`:删 `win_mark: ..None` 填充。

### Task 3: 绿 + 发版

- [ ] `cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`、
  Windows 目标 clippy。
- [ ] 新测试逐条做变异自证(删动作赋值、去掉双击判据、不登记 `click_rects`、把重绘挪出分支)。
- [ ] `spec.md` F403 状态更新;按 `.claude/skills/release-windows/SKILL.md` 发版,notes 带人工验收清单。
