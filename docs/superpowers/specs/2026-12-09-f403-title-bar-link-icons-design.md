# F403 设计:标题条连接图标(Windows / 手机)

2026-12-09 与用户对话定案。Windows 图标本切片实现;手机图标随手机通道(F388~F392)切片 3 落地,
本文只定它的形态,使两个图标是同一套。

## 目标

标题条中间放连接图标:点击连接、显示连接状态、再点击断开。取代「右键菜单才能开启、状态标记在最左」
的现状(F402-C3)。

## 位置与让位

标题条从左到右:标题文字 … **连接图标组** | 节点状态段(F298)| 端口格(F339)| 三按钮凹槽(F306)。
实现上是 `right_to_left` 布局里排在状态段之后加入。

- 图标组不让位:窄 pane 上状态段、端口格先让位(`node_stats::stats_fit` 现有规则),图标与右侧三按钮
  一样始终在。`stats_fit` 的可用宽度取图标组占位之后的余量,无需改判据。
- 标题文字照旧 `.truncate()`;图标组不得撑破标题条(painter 画在固定边长格里,同 F337/F402 的做法)。

## Windows 图标(本切片)

一个图标四种形态,状态与点击结果全部由现有 `win_link::menu_state` 的返回值推导,**不新增状态**:

| `WinMenu` | 外观 | 点击 | 悬停文字 |
|---|---|---|---|
| `Start` | `Glyph::WinLink`,`fg_muted` | `WinMenuPick::Start`(首次对该节点仍弹 F402 确认框) | 开启 Windows 连接 |
| `Cancel`(开启中) | 转圈,`accent` | `WinMenuPick::Cancel` | 正在开启 Windows 连接,点击取消 |
| `Close`(已开启) | `Glyph::WinLink`,`accent` | `WinMenuPick::Close`,不二次确认 | Windows 连接已开启,点击关闭 |
| `StartDisabled(why)` | `Glyph::WinLink`,`fg_dim`,不响应点击 | 无 | `why` 原文 |
| `Hidden` | 不画、不占位 | — | — |

- `Hidden` 的条件不变:非 Windows 版;抽屉 pane 也不画(与右键菜单一致,抽屉没有会话归属的入口)。
- 关闭不二次确认:重开是一次点击且不再弹 UAC,误点代价小。
- 动作走现有 `TitleAction.win_menu`,App 侧接线(`begin_win_open` 等)零改动。

**跟着改的两处**

- 标题最左的 `WinMark` 标记(F402-C3)删除,状态改由新图标表达;`TitleView.win_mark` 字段随之删除
  (本次改动使其无用)。标签栏等其他地方若仍用 `WinMark` 则保留该类型。
- 标题条右键菜单保留,与图标走同一条动作。

**实现约束**

- 图标是 `allocate_exact_size(.., Sense::click())` 的固定格,矩形登记进 `click_rects`:在图标上按下
  不得变成 F324 的换位拖动。`StartDisabled` 用 `Sense::hover()`。
- 只有「开启中」`request_repaint_after(100ms)`;其余形态零帧(T3)。
- 悬停文字是纯中文与 ASCII,不含链外字形(T9);图标走 `ui::icon` 自绘。
- 悬停时给一层与 `small_action_button` 同款的底色反馈,让它看得出可点。

**测试(`pane_title::tests`)**

- 四种形态各点一下:`Start`/`Cancel`/`Close` 产出对应 `WinMenuPick`;`StartDisabled` 与 `Hidden` 不产出动作。
- 图标在场时 Area 矩形仍恰等于 `title_px`(沿用现有越界守护的写法,三档 DPI)。
- 在图标上按下并拖动,不产出换位动作。
- 窄标题条:状态段让位后图标仍在。
- 原「左侧标记」相关测试改为断言新图标。

**未验证,需人工确认**:图标观感与位置、三种颜色是否分得清、悬停底色、转圈;点击开启/取消/关闭的
实机行为(流程本身 v0.1.154 已实机通过,这里只换入口)。

## 手机图标(随 F389~F391 落地,本切片不画)

- 入口替换:F391 原定的「会话菜单 → 连接手机到此节点 / 断开手机」改为标题条手机图标,行为不变
  (找 `adb.exe` → `adb start-server` → 为该会话建或复用 `Adb` 隧道 → 启动;再点 = 停止该隧道)。
  隧道管理器里的 Adb 隧道记录、表单、自动启动照原设计保留,图标只是快捷入口。
- 形态比 Windows 多一档警告:未连接(`fg_muted`)/ 连接中(转圈)/ 已连接(`accent`,悬停显示型号)/
  警告(`warn`:未检测到设备、设备未授权、本机 adb 未运行,悬停说明原因,点击 = 断开)/ 不可用(`fg_dim`)。
  状态来源是原设计 F391 的隧道行手机状态,不另起一份轮询。
- 与 Windows 图标并排,手机在右;需要新增一个自绘 `Glyph`。
- 切片 1 不放手机图标:不放点了没用的入口。

## 用户已确认(2026-12-09)

1. 上面的状态表、去掉左侧旧标记、保留右键菜单。
2. ADR-014(新增 `mullion-adb` crate)通过。
3. 找不到 `adb.exe` 时征得同意后执行 `winget install --id Google.PlatformTools -e`,Mullion 不自己下载解压。

## 切片顺序

1. **F403 Windows 图标** —— 本文,发版。
2. **F388** 过滤器 crate + fixture,不发版。
3. **F389 + F390 + 手机图标**,发版。
4. **F391 余下(adb.exe 发现与安装、手机状态)+ F392**,发版。
