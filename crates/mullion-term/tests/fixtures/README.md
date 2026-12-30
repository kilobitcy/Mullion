# VT 快照 fixture 录制约定

终端仿真的正确性没法靠眼睛看。做法(见项目 `CLAUDE.md`「VT 快照测试」):

1. **录制**:在真实环境里抓一段原始字节流,存成 `*.bin`。实际用过、能重复的一套:

   ```bash
   # tmux 的 pipe-pane 抓的就是应用写进 pty 的原始字节(含全部转义序列)
   tmux -L snap new-session -d -s p -x 100 -y 30 'sh -c "sleep 3; exec <要录的程序>"'
   tmux -L snap pipe-pane -t p -o 'cat >> /tmp/probe.raw'
   # …在这期间用 send-keys 打字、等它画完想要的那一帧…
   tmux -L snap kill-server
   ```

   开头那个 `sleep 3` 是为了**先把 pipe 挂上再启动程序**,否则第一屏漏掉。
   `-x/-y` 就是测试里 `Emulator::new` 要传的 cols/rows,两边必须一致。

   **客户端流**:要看 tmux **自己**往外层终端发的字节(BEL 转发、重画 pane 时补的
   `CSI K`、`set-titles` 的 OSC 0……)时,pipe-pane 录不到,必须用 `script` 包住
   attach 录外层:

   ```bash
   tmux -L snap -f /dev/null new-session -d -s t -x 80 -y 24 'sleep 30'
   script -qfc 'tmux -L snap attach -t t' /tmp/out.raw   # 另开一处跑,或放后台
   # …制造要录的事件(如 printf '\a' > 后台 window 的 #{pane_tty})…
   tmux -L snap kill-server
   ```

   `script` 会在头尾各写一行 `Script started/done …`,对 `Emulator` 无害,不必剪。

2. **脱敏**:落库前把个人信息换掉,**且必须等长**(按字节数一比一)。
   流里全是 `CSI row;colH` 这类绝对定位,字节数一变就和内容错位,
   渲出来的不再是真机上那一帧。

3. **喂入**:测试里把 `*.bin` 的字节喂进 `Emulator::feed`,
   把 grid 渲染成「纯文本 + 属性摘要」(见 `tests/vt_fixtures.rs`)。

4. **比对**:跟同名 `*.snap` 比对。确认改动是有意的之后用
   `UPDATE_VT_SNAPSHOTS=1 cargo test -p mullion-term` 重写。

## 命名

- `<场景>.bin` —— 录制的原始字节流(输入)。
- `<场景>.snap` —— 期望的 grid 文本快照(输出)。

## 现有 fixture

| 名字 | 录自 | 钉住的事实 |
|---|---|---|
| `claude-code-input-cursor` | `tmux new-session -x 100 -y 30 claude`,输入 `hi` 后停在输入框 | Claude Code 全程 `?25l`(`?25h` 只在启动出现一次),输入位置**全靠一格 SGR 7 反显块**自绘(F197 / F198) |
| `claude-code-compact-repaint` | `tmux -x 120 -y 30` 里跑 Claude Code 执行 `/compact` | 重绘流里那一处 `CSI K`(擦转圈行)会把**整段跨行选区**丢掉,连没被碰过的行一起 —— 按住左键时必须补回(F212) |
| `claude-code-timer-tick-repaint` | **tmux 客户端流**:`script -q -f -c 'tmux -L snap attach -t p' out.raw`(外层 `TERM=xterm-256color`,snap 服务器登记 `terminal-features[99] xterm-256color:sync`),120×30 里 Claude Code 跑 `sleep` 工具;截计时器 4 跳(4 个同步块),等长脱敏 | tmux 往外层重画 pane 时凡不满宽的行都补 `CSI K`,计时器一跳整屏**原样**重画也会把松手后的选区丢掉 —— 同坐标文字未变就补回,变了不补(F309)。**pipe-pane 录的内层流里没有这批 `CSI K`,复现不出来** |
| `claude-code-wrapped-command` | `tmux -L snap new-session -x 60 -y 40 claude`(pipe-pane 内层流),让它原样回一条单行长命令;等长脱敏(会话名) | Ink 在词边界插**硬换行**、续行缩进两格,超宽 token 在**网格右缘**硬切(`…/$(hostname)/` 写满第 60 列接 `$(date…`);全程无 `WRAPLINE`。Alt+拖选拼成一行时据「写没写到最后一列」决定补不补空格(F335) |
| `tmux-client-wrapped-path` | **tmux 客户端流**:`script -q -c 'stty cols 40 rows 10; tmux -L f371 attach -t p'`(外层 `TERM=xterm-256color`),pane 里 `printf` 一行「中文冒号 + 长路径 + 中文」;去掉 `script` 首尾行,等长脱敏(主机名) | 40 列下 `设计文档：` 占 10 列,路径写满第 40 列后折到下一行行首;双击两半中的任一半都选出整条路径、不带中文冒号(F371) |
| `tmux-client-wrapped-url` | **tmux 客户端流**:同 `tmux-client-wrapped-path` 的录法(`tmux -L f375`,`status off` 前的状态行也在流里),pane 里 `printf` 一行「`发布：` + 长 URL + `。`」;截在 detach 前(否则退出备用屏、内容没了),等长脱敏(主机名) | 40 列下 `发布：` 占 6 列,URL 写满第 40 列后折到下一行行首;双击两半任一半(含 `https` 那格)都选出整条带协议头的 URL,不带中文与句号(F375) |
| `tmux-client-bell` | **tmux 客户端流**:`-f /dev/null` + `set-titles on`,80×24,两个 window 都跑 `sleep`,往后台 window 的 pane tty 写一个 `\a`;等长脱敏(主机名) | tmux 把后台 window 的 BEL 原样转给客户端(`bell-action any`);流里铃前后各有一条以 `\x07` 结尾的 OSC 0,不能算铃(F337) |
| `codex-osc52-direct` / `codex-osc52-tmux` | Codex CLI 0.180.0,110×32,`!echo MULLION_SAMPLE` 后拖选输出中的 `MULLION`。直连与 tmux 3.7b(`mouse on`,`set-clipboard on`)各从外层 PTY 截取一条完整 OSC 52 | 直连目标为 `c`,tmux 目标留空,两者都要写入剪贴板(F418) |

## 规则

- **新增 VT 相关功能必须配一个 fixture**,否则该功能在真实 TUI 下的表现无人知晓。
- fixture 是二进制原始流,**不要手改**;要改就重录。
- `.snap` 的头两行是光标状态与反显格坐标,**语义位在文本网格之前** ——
  快照失配时先看到的该是它们,而不是去一百列宽的文本里数格子。
