# F403 设计:标题条连接图标(Windows / 手机)

2026-12-09 与用户对话定案。Windows 图标本切片实现;手机图标随手机通道(F388~F392)切片 3 落地,
本文只定它的形态,使两个图标是同一套。

## 目标

标题条中间放连接图标:点击连接、显示连接状态、再点击断开。取代「右键菜单才能开启、状态标记在最左」
的现状(F402-C3)。

## 位置与让位

标题条从左到右:标题文字 … 节点状态段(F298)| 端口格(F339)| **连接图标组** | 三按钮凹槽(F306)。
(2026-12-09 复核后改定:原案「状态段左侧」会随状态段异步到达/让位而横跳,而图标一点就关。)

- `right_to_left` 布局里,三按钮凹槽画完后、端口格与状态段之前加入图标组。位置固定;端口格与状态段的
  `stats_fit(ui.available_width(), ..)` 此时已自动扣掉图标组宽度,判据不用改。
- 图标组自成一个凹槽(同 F306 的画法:先占 `Shape::Noop` 形状位、画完回填 `sunken_bg`),与三按钮凹槽
  之间留 `item_spacing` 的空隙,防止与「切项目」按钮连成一片误点。
- 图标组不让位,与三按钮一样始终在;不得撑破标题条(固定边长格 + painter,同 F337 的做法)。

## Windows 图标(本切片)

一个图标四种形态,由现有 `win_link::menu_state` 的返回值推导,**不新增状态**:

| `WinMenu` | 外观 | 点击 | 悬停文字 |
|---|---|---|---|
| `Start` | `Glyph::WinLink`,`fg_muted` | `WinMenuPick::Start`(首次对该节点仍弹 F402 确认框) | 开启 Windows 连接 |
| `Cancel`(开启中) | 转圈,`accent` | `WinMenuPick::Cancel` | 正在开启 Windows 连接,点击取消 |
| `Close`(已开启) | `Glyph::WinLink`,`accent` | `WinMenuPick::Close`,不二次确认 | Windows 连接已开启,点击关闭 |
| `StartDisabled(why)` | `Glyph::WinLink`,`fg_dim`,不响应点击 | 无 | `why` 原文 |
| `Hidden` | 不画、不占位(连凹槽一起) | — | — |

- `Hidden` 的条件不变:非 Windows 版;抽屉 pane 也不画(与右键菜单一致)。
- 动作走现有 `TitleAction.win_menu`,App 侧处理分支(`begin_win_open` / `cancel_win_open` / `win_link_stop`)不动。

**状态按节点显示(语义变更,用户 2026-12-09 确认)**

旧标记(`win_mark_of`)只在「开启那一刻已连着的成员 pane」上亮。新图标按**节点**显示:`menu_state` 取的
`win_phase` 本就是节点级,该节点的所有 pane(含后开的、重连回来的)都显示同一状态,任何一块上点击都
关闭该节点的连接 —— 与实际能力一致(连接是节点级的,任何 pane 里的 `win` 都能用)。

- 连接寿命不变:仍只跟开启时在场的成员 pane(`WinLinks` 只减不增),成员都离开后连接关闭,其余 pane 的
  图标随之变灰。这是状态如实变化,不另做提示。
- 随之删除:`TitleView.win_mark`、`app.rs` 的 `win_mark_of` 与每帧的 `win_members` 取数、
  `win_link::WinMark`(非测试代码已无别的使用方)、成员口径的那条测试(`win_mark_of` 的)。
  `WinLinks::members()` 若再无调用方一并删,否则保留。

**关闭不二次确认的代价(如实记录)**:关闭会停掉隐藏隧道,节点上正在跑的 `win run` 会被打断;重开通常
不弹 UAC(本机已装配且该节点已登记时),但要重新走隧道/节点装配/自检,几秒到几十秒。位置固定 + 独立凹槽
+ 下面的双击保护是对误点的全部防护。

**实现约束**

- 图标是固定 id(`win_icon_id(pane)`,同 `close_id` 的做法,测试靠它取矩形)的
  `allocate_exact_size` 格:可点形态 `Sense::click()`,`StartDisabled` 用 `Sense::hover()`。
  **两种都登记进 `click_rects`**:在图标上按下拖动一律不触发 F324 换位。
- 双击保护:`Start` 后图标原地变 `Cancel`、`Close` 后原地变 `Start`,双击的第二下会把第一下抵消。
  只在 `clicked() && !double_clicked() && !triple_clicked()` 时产出动作。
- 只有「开启中」`request_repaint_after(100ms)`,且写在该形态的分支里;其余形态零帧(T3)。
- 悬停文字纯中文与 ASCII(T9);图标走 `ui::icon` 自绘;悬停时给与 `small_action_button` 同款的底色反馈。
- 右键菜单保留,但只在标题条空白处出(图标格盖在拖动感知之上,图标上右键不出菜单)。

**测试(`pane_title::tests`)**

- `Start`/`Cancel`/`Close` 各点一下,产出对应 `WinMenuPick`。
- `StartDisabled`:悬停文字等于 `why`;点击不产出动作。
- `Hidden`:不占位 —— 三按钮与状态段的矩形与「无此功能」时逐一相同。
- 双击只产出一次动作(第二下不算)。
- 在图标上(可点与禁用两种)按下并拖到另一块 pane,不产出换位动作。
- 图标在场时 Area 矩形仍恰等于 `title_px`(三档 DPI);窄标题条上状态段让位而图标仍在。
- 位置固定:有无状态段、状态段宽窄,图标矩形不变。
- 零帧:`Start`/`Close`/`StartDisabled` 不请求重绘;`Cancel` 的重绘间隔不短于 100ms
  (重写现有以 `WinMark` 驱动的那条,保留「挪到 match 外会红」的自证)。

**同步的文档**:F402 设计文里「标题条标记」「入口:pane 右键」两处注明已被 F403 取代。

**未验证,需人工确认**:图标观感与位置、`fg_dim`/`fg_muted`/`accent` 三档是否分得清、凹槽与按钮组的
间隔是否够防误点、悬停底色、转圈;每块 pane 常驻一个图标是否显得吵。

## 手机图标(随 F389~F391 落地,本切片不画)

- 入口替换:F391 原定的「会话菜单 → 连接手机到此节点 / 断开手机」改为标题条手机图标,行为不变
  (找 `adb.exe` → `adb start-server` → 为该会话建或复用 `Adb` 隧道 → 启动;再点 = 停止该隧道)。
  隧道管理器里的 Adb 隧道记录、表单、自动启动照原设计保留,图标只是快捷入口。
- 形态比 Windows 多一档警告:未连接(`fg_muted`)/ 连接中(转圈)/ 已连接(`accent`,悬停显示型号)/
  警告(`warn`:未检测到设备、设备未授权、本机 adb 未运行,悬停说明原因,点击 = 断开)/ 不可用(`fg_dim`)。
  状态来源是原设计 F391 的隧道行手机状态,不另起一份轮询。
- 与 Windows 图标同在连接图标凹槽里,手机在右;需要新增一个自绘 `Glyph`。
- 切片 1 不放手机图标:不放点了没用的入口。

## 用户已确认(2026-12-09)

1. 上面的状态表、去掉左侧旧标记、保留右键菜单;图标紧贴三按钮组左侧;状态按节点显示。
2. ADR-014(新增 `mullion-adb` crate)通过。
3. 找不到 `adb.exe` 时征得同意后执行 `winget install --id Google.PlatformTools -e`,Mullion 不自己下载解压。

## 切片顺序

1. **F403 Windows 图标** —— 本文,发版。
2. **F388** 过滤器 crate + fixture,不发版。
3. **F389 + F390 + 手机图标**,发版。
4. **F391 余下(adb.exe 发现与安装、手机状态)+ F392**,发版。
