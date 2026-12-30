//! VT 快照 fixture:拿**真实录下来的字节流**喂 `Emulator`,比对渲染结果。
//!
//! 录制与命名约定见 `tests/fixtures/README.md`。快照失配时先看 diff 是不是
//! 真的退化,确认是有意改动再用 `UPDATE_VT_SNAPSHOTS=1 cargo test -p mullion-term`
//! 重写 `.snap`。**不要手改 `.bin`**——要改就重录。

use std::fmt::Write as _;
use std::path::PathBuf;

use mullion_term::emulator::Emulator;
use mullion_term::palette;
use mullion_term::selection::{CellSide, SelectionKind};
use mullion_term::snapshot::{CursorShape, GridSnapshot};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn fixture_bytes(name: &str) -> Vec<u8> {
    let path = fixtures_dir().join(format!("{name}.bin"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("读不到 {}: {e}", path.display()))
}

/// 把 `<名字>.bin` 喂进一个 `cols×rows` 的仿真器。
fn play(name: &str, cols: u16, rows: u16) -> GridSnapshot {
    let mut emu = Emulator::new(cols, rows);
    emu.feed(&fixture_bytes(name));
    emu.snapshot()
}

/// 反显格(SGR 7)在快照里的判据:前景/背景**对调过**。
///
/// 直接比 `bg == DEFAULT_FG` 会把「程序显式把底色设成前景色」也算进来,
/// 那不是同一件事;两边都要对上才算。
fn is_inverted(cell: &mullion_term::snapshot::SnapCell) -> bool {
    cell.bg == palette::DEFAULT_FG && cell.fg == palette::DEFAULT_BG
}

/// 渲染成「纯文本网格 + 属性摘要」。**属性摘要在前**:快照失配时先看到的
/// 应该是光标与反显这些语义位,而不是去一百列宽的文本里数格子。
fn render(snap: &GridSnapshot) -> String {
    let mut out = String::new();
    let c = &snap.cursor;
    let _ = writeln!(
        out,
        "cursor row={} col={} visible={} shape={:?} blinking={}",
        c.row, c.col, c.visible, c.shape, c.blinking
    );
    let inverted: Vec<String> = (0..snap.rows)
        .flat_map(|r| {
            snap.row(r)
                .iter()
                .enumerate()
                .filter(|(_, cell)| is_inverted(cell))
                .map(move |(col, _)| format!("{r},{col}"))
                .collect::<Vec<_>>()
        })
        .collect();
    let _ = writeln!(out, "inverse cells: [{}]", inverted.join(" "));
    out.push_str("--- grid ---\n");
    for r in 0..snap.rows {
        let mut line = String::new();
        for cell in snap.row(r) {
            if cell.spacer {
                continue; // 宽字符右半:字形由左格承载
            }
            line.push(if cell.ch == '\0' { ' ' } else { cell.ch });
        }
        let _ = writeln!(out, "{:02}|{}", r, line.trim_end());
    }
    out
}

/// 与 `<名字>.snap` 比对。`UPDATE_VT_SNAPSHOTS=1` 时重写。
fn assert_snapshot(name: &str, actual: &str) {
    let path = fixtures_dir().join(format!("{name}.snap"));
    if std::env::var_os("UPDATE_VT_SNAPSHOTS").is_some() {
        std::fs::write(&path, actual).unwrap();
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "读不到 {}: {e}(首次生成用 UPDATE_VT_SNAPSHOTS=1)",
            path.display()
        )
    });
    assert_eq!(
        actual, expected,
        "\n{name} 的渲染结果和快照对不上。确认是有意改动后用 \
         `UPDATE_VT_SNAPSHOTS=1 cargo test -p mullion-term` 重写"
    );
}

/// F198 / F197:**Claude Code 的输入框光标是一格 SGR 7 反显块,真光标全程隐藏。**
///
/// 字节流录自 `tmux new-session -x 100 -y 30 claude`(pipe-pane 抓 pane 输出,
/// 已等长脱敏),最后一帧是输入了 `hi` 之后停在输入框等待的稳定态。
///
/// 这条 fixture 钉的是两件在真机上一起出现、单独看都会得出错误结论的事实:
///
/// 1. 流里 `?25h` 只在启动时出现一次,随后 `?25l` 一直没再撤 —— 所以我们照画
///    真光标就是错的(F197),它停在最后写字那一格。
/// 2. 输入位置全靠 `❯ ` 后面那一格 `\e[7m \e[27m` 表示。不认 SGR 7 的话它退化
///    成普通空格,**输入框里连一个光标指示都不剩**(F198 的实报症状)。
///
/// 自证会变红:把 `Emulator::snapshot` 里 `Flags::INVERSE` 那段删掉——
/// `inverse cells` 立刻空掉。
#[test]
fn claude_code_draws_its_input_cursor_with_an_inverse_cell_while_the_real_one_stays_hidden() {
    let snap = play("claude-code-input-cursor", 100, 30);

    assert_eq!(
        snap.cursor.shape,
        CursorShape::Hidden,
        "Claude Code 自绘光标期间常驻 `?25l`,快照该报 Hidden"
    );

    let inverted: Vec<(u16, usize)> = (0..snap.rows)
        .flat_map(|r| {
            snap.row(r)
                .iter()
                .enumerate()
                .filter(|(_, cell)| is_inverted(cell))
                .map(move |(col, _)| (r, col))
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(
        inverted.len(),
        1,
        "输入框里应当恰好有一格反显块当光标,实得 {inverted:?}"
    );

    assert_snapshot("claude-code-input-cursor", &render(&snap));
}

/// `/compact` 期间的重绘流。用来钉 F212。
const COMPACT: &str = "claude-code-compact-repaint";
const COMPACT_COLS: u16 = 120;
const COMPACT_ROWS: u16 = 30;
/// 流里那一帧「任务转完、把转圈行擦掉」的同步块的起点。
/// 它内含唯一一处会命中选区的 `CSI K`(在第 22 行)。
const ERASING_BLOCK: &[u8] = b"\x1b[?2026h\x1b[H\r\x1b[16B";

/// 把 fixture 切成「擦行之前 / 擦行及其之后」两段。
fn compact_split() -> (Vec<u8>, Vec<u8>) {
    let bytes = fixture_bytes(COMPACT);
    let at = bytes
        .windows(ERASING_BLOCK.len())
        .position(|w| w == ERASING_BLOCK)
        .expect("fixture 里应当有那个擦行的同步块");
    (bytes[..at].to_vec(), bytes[at..].to_vec())
}

/// 在第 18~24 行上拉一段跨行选区(转圈行 22 落在中间)。
fn drag_across_the_spinner(emu: &mut Emulator) -> String {
    emu.selection_start(2, 18, SelectionKind::Simple, CellSide::Left);
    emu.selection_update(20, 24, CellSide::Right);
    emu.selection_text().expect("这几行上应当有可选的文本")
}

/// F212:**擦一行会把整段跨行选区全丢掉,连没被碰过的行一起。**
///
/// 字节流录自 `tmux -x 120 -y 30` 里跑 Claude Code 执行 `/compact`(pipe-pane 抓
/// pane 输出)。流里唯一一处 `CSI K` 落在第 22 行——那是转圈提示行,任务转完就
/// 擦掉。而用户此刻按着左键从第 18 行拖到第 24 行想复制上面的输出。
///
/// alacritty 的 `clear_line` 判据是 `!s.intersects_range(擦掉的那几格)`:**沾边
/// 就整段丢**。于是 18~21 行那些根本没被碰过的高亮也一起没了,用户看到的就是
/// 「高亮出现又被冲掉」。更要命的是 [`Emulator::selection_update`] 在 `None` 上是
/// 静默 no-op —— 拖到天涯海角也回不来,只能松手重按;而 `/compact` 期间它每秒
/// 擦好几次,等于**整个划选功能在这段时间里不可用**。
///
/// 自证会变红:把 `Emulator::feed` 里那段补回逻辑删掉,下半场立刻退化成上半场。
#[test]
fn a_repaint_that_erases_one_line_must_not_take_the_whole_held_selection_with_it() {
    let (before, after) = compact_split();

    // 上半场:不按住 —— 这是 alacritty 的原生行为,钉住它才知道补偿在补什么。
    let mut loose = Emulator::new(COMPACT_COLS, COMPACT_ROWS);
    loose.feed(&before);
    let wanted = drag_across_the_spinner(&mut loose);
    loose.feed(&after);
    assert_eq!(
        loose.selection_text(),
        None,
        "上游 alacritty 的行为变了(不再因擦行丢选区),F212 的补偿要重新评估"
    );

    // 下半场:按住左键 —— 选区是本地意图,远端擦行无权取消。
    let mut held = Emulator::new(COMPACT_COLS, COMPACT_ROWS);
    held.feed(&before);
    let same = drag_across_the_spinner(&mut held);
    assert_eq!(same, wanted, "两场的起点必须一致,否则下面比的不是同一件事");
    held.hold_selection(true);
    held.feed(&after);
    let survived = held
        .selection_text()
        .expect("按住左键时,远端擦掉一行不该把整段选区冲掉");

    // 第 22 行确实被擦空了,所以文本不会与擦行前逐字相同;但没被碰过的
    // 第 18 行必须原样还在——这正是用户丢掉的那部分。
    let first_line = wanted.lines().next().unwrap();
    assert!(
        survived.contains(first_line),
        "没被擦到的行也丢了。期望仍含 {first_line:?},实得 {survived:?}"
    );
}

/// F212 的边界:松手之后远端再擦行,选区就该正常消失 —— 补偿只在按住期间生效,
/// 不是「选区从此永生」。挂住的 hold 会让这个 pane 的选区再也擦不掉。
#[test]
fn once_the_button_is_up_an_erase_clears_the_selection_again() {
    let (before, after) = compact_split();
    let mut emu = Emulator::new(COMPACT_COLS, COMPACT_ROWS);
    emu.feed(&before);
    drag_across_the_spinner(&mut emu);
    emu.hold_selection(true);
    emu.hold_selection(false);
    emu.feed(&after);
    assert_eq!(emu.selection_text(), None, "松手后不该再兜底");
}

/// Claude Code 跑工具时计时器每秒一跳的重绘流。用来钉 F309。
///
/// **录自 tmux 客户端流**(`script` 包住 `tmux attach`,外层登记了
/// `xterm-256color:sync`),不是 pipe-pane —— 内层流里没有这批 `CSI K`,
/// 是 tmux 往外层重画整个 pane 时每行都补一个。4 个同步块 = 计时器 4 跳。
const TICK: &str = "claude-code-timer-tick-repaint";
const TICK_COLS: u16 = 120;
const TICK_ROWS: u16 = 30;
/// 流里用户那句提问所在的行,中间有一段路径。
const PATH_ROW: u16 = 6;
const PATH: &str = "~/.config/demo/env.mullion.bak";
/// 转圈 + 计时器那一行:每跳内容都变。
const SPINNER_ROW: u16 = 22;

/// 把 fixture 切成「第一帧 / 其余各帧」。
fn tick_split() -> (Vec<u8>, Vec<u8>) {
    let bytes = fixture_bytes(TICK);
    let esu = b"\x1b[?2026l";
    let end = bytes
        .windows(esu.len())
        .position(|w| w == esu)
        .expect("fixture 里应当有同步块")
        + esu.len();
    (bytes[..end].to_vec(), bytes[end..].to_vec())
}

fn row_text(emu: &Emulator, row: u16) -> String {
    emu.snapshot().row(row).iter().map(|c| c.ch).collect()
}

/// 模拟一次完整的「按下 → 拖 → 松手」,返回选中的文本。
fn drag_and_release(emu: &mut Emulator, row: u16, from: u16, to: u16) -> String {
    emu.selection_start(from, row, SelectionKind::Simple, CellSide::Left);
    emu.hold_selection(true);
    emu.selection_update(to, row, CellSide::Right);
    emu.hold_selection(false);
    emu.selection_text().expect("这一行上应当有可选的文本")
}

/// F309:**松手之后,TUI 原样重绘一遍就把选区冲掉。**
///
/// 用户实报:Claude Code 跑工具期间,在它那行提问里划中一段路径、松手、按
/// Ctrl+Shift+B —— 侧栏时而跳过去、时而只是开/关。逐帧看录像:选区高亮在
/// 计时器跳秒那一刻消失。原因是 tmux 往外层重画整个 pane 时,凡不满宽的行都补
/// `CSI K`,alacritty 的 `clear_line` 沾边就整段丢选区(T13)—— **哪怕这一行
/// 重画出来的字一个没变**。F212 只在按住期间兜底,松手后照丢。
///
/// 补偿的判据是**内容守恒**:同坐标上的文字没变,就是同一段文本,远端只是
/// 原样重画了它。
///
/// 自证会变红:把 `Emulator::feed` 里松手后那段补回逻辑删掉。
#[test]
fn a_verbatim_repaint_after_release_must_not_wipe_the_selection() {
    let (first, rest) = tick_split();

    // 钉住上游行为:不补偿时,这段流确实会把松手后的选区冲掉。
    let mut loose = Emulator::new(TICK_COLS, TICK_ROWS);
    loose.feed(&first);
    let line = row_text(&loose, PATH_ROW);
    // 一格一个 char;`find` 给的是字节下标,行首的 `❯` 占 3 字节,得换算成格。
    let byte_at = line.find(PATH).expect("第 6 行应当有那段路径");
    let at = line[..byte_at].chars().count() as u16;
    loose.selection_start(at, PATH_ROW, SelectionKind::Simple, CellSide::Left);
    loose.selection_update(at + PATH.len() as u16 - 1, PATH_ROW, CellSide::Right);
    loose.feed(&rest);
    assert_eq!(
        loose.selection_text(),
        None,
        "上游 alacritty 不再因原样重绘丢选区了,F309 的补偿要重新评估"
    );

    let mut emu = Emulator::new(TICK_COLS, TICK_ROWS);
    emu.feed(&first);
    let got = drag_and_release(&mut emu, PATH_ROW, at, at + PATH.len() as u16 - 1);
    assert_eq!(got, PATH, "起点就选错了,下面比的不是同一件事");
    emu.feed(&rest);
    assert_eq!(
        emu.selection_text().as_deref(),
        Some(PATH),
        "同一行原样重画,松手后的选区不该被冲掉"
    );
}

/// F309 的边界:重绘后**内容变了**,那就不是同一段文本了,选区该正常消失。
/// 否则高亮会盖在一段用户从没选过的字上,复制/跳转拿到的是错的东西。
#[test]
fn a_repaint_that_changes_the_text_still_clears_the_released_selection() {
    let (first, rest) = tick_split();
    let mut emu = Emulator::new(TICK_COLS, TICK_ROWS);
    emu.feed(&first);
    let line = row_text(&emu, SPINNER_ROW);
    assert!(line.contains("s ·"), "第 22 行应当是计时器行,实得 {line:?}");
    drag_and_release(&mut emu, SPINNER_ROW, 0, 40);
    // 只喂一跳:计时器 8s → 9s,这一行必变。
    let esu = b"\x1b[?2026l";
    let end = rest.windows(esu.len()).position(|w| w == esu).unwrap() + esu.len();
    emu.feed(&rest[..end]);
    assert_eq!(emu.selection_text(), None, "内容变了还补回去,就是张冠李戴");
}

/// F335 的 fixture:60 列 tmux 里的 Claude Code 回了一条单行长命令,被 Ink
/// 折成四行(词边界断行 + 一处在 `$(hostname)/` 后硬切开的长 token)。
const WRAPPED_CMD: &str = "claude-code-wrapped-command";

/// F335:**Alt+拖选把 Claude Code 折开的命令还原成能直接执行的一行。**
///
/// 普通复制拿到的是四行(粘贴即断成四条命令执行失败,用户实报);拼成一行
/// 时词边界断行补空格,写满到右缘那一行(`…/$(hostname)/` 接 `$(date…`)
/// 不补 —— 那是同一个 token 被硬切开。
///
/// 自证会变红:把 `join_as_one_line` 里的 `p.reaches_right_edge` 删掉(变成
/// `$(hostname)/ $(date`);或改用「选区里最宽那一行」作参照(词边界断行
/// 被误判成硬切)。
#[test]
fn alt_drag_turns_a_command_claude_code_wrapped_back_into_one_line() {
    let mut emu = Emulator::new(60, 40);
    emu.feed(&fixture_bytes(WRAPPED_CMD));
    let first = (0..40u16)
        .find(|&r| row_text(&emu, r).starts_with("● find"))
        .expect("fixture 里应当有 Claude Code 回的那条命令");
    // 从 `find` 的 f(第 2 列,跳过 `● `)拖到第四行行尾。
    emu.selection_start(2, first, SelectionKind::Simple, CellSide::Left);
    emu.selection_update(59, first + 3, CellSide::Right);

    let plain = emu.selection_text().expect("应当选中了文本");
    assert_eq!(plain.lines().count(), 4, "前提:普通复制是四行\n{plain}");

    let (one, merged) = emu.selection_text_one_line().expect("应当选中了文本");
    assert!(merged);
    assert_eq!(
        one,
        "find /var/log/nginx -type f -name \"*.log\" -mtime +7 -exec gzip -9 {} \\; \
         && rsync -avz --delete /var/log/nginx/ \
         backup@archive.example.com:/srv/backups/nginx/$(hostname)/$(date +%Y%m%d)/ \
         && echo done"
    );
}

/// F335:单行选区不算「合并」(app 据此不飘 toast),文本与普通复制一致。
#[test]
fn a_single_row_alt_drag_is_not_reported_as_merged() {
    let mut emu = Emulator::new(60, 40);
    emu.feed(&fixture_bytes(WRAPPED_CMD));
    let first = (0..40u16)
        .find(|&r| row_text(&emu, r).starts_with("● find"))
        .expect("fixture 里应当有那条命令");
    emu.selection_start(2, first, SelectionKind::Simple, CellSide::Left);
    emu.selection_update(19, first, CellSide::Right);
    let (one, merged) = emu.selection_text_one_line().expect("应当选中了文本");
    assert!(!merged);
    assert_eq!(one, emu.selection_text().unwrap());
}

/// 第一个**不是** OSC 终止符的 `\x07` 的位置 —— 即流里真正的那声铃。
fn first_bare_bel(bytes: &[u8]) -> usize {
    let mut in_osc = false;
    for (i, w) in bytes.windows(2).enumerate() {
        match (w[0], w[1]) {
            (0x1b, b']') => in_osc = true,
            (0x07, _) if in_osc => in_osc = false,
            (0x1b, b'\\') if in_osc => in_osc = false,
            (0x07, _) => return i,
            _ => {}
        }
    }
    panic!("fixture 里没有裸 BEL")
}

/// F337:tmux 把**后台 window** 的 BEL 转给客户端(`bell-action any` 默认值)。
/// 录的是 tmux **客户端**流(`script` 包 attach),不是 pipe-pane —— 后者只有应用
/// 写进 pty 的字节,看不到 tmux 自己往外发的那声铃。
///
/// 同一段流里还有 tmux 设标题的 OSC 0(`set-titles on`,终止符同为 `\x07`,
/// 铃前后各一条),这条同时钉住「OSC 终止符不算铃」在真实字节流上成立。
#[test]
fn tmux_forwards_a_background_window_bell_to_the_client() {
    let bytes = fixture_bytes("tmux-client-bell");
    let at = first_bare_bel(&bytes);
    let mut emu = Emulator::new(80, 24);
    emu.feed(&bytes[..at]);
    assert!(!emu.take_bell(), "铃之前只有 OSC 终止符,不该已经响了");
    emu.feed(&bytes[at..]);
    assert!(emu.take_bell(), "tmux 客户端流里的 BEL 没被认出来");
}

#[test]
fn f418_codex_osc52_survives_ssh_fragmentation_directly_and_through_tmux() {
    for name in ["codex-osc52-direct", "codex-osc52-tmux"] {
        let mut emu = Emulator::new(110, 32);
        let bytes = fixture_bytes(name);
        for byte in bytes {
            assert_eq!(emu.take_clipboard_store(), None);
            emu.feed(&[byte]);
        }
        assert_eq!(
            emu.take_clipboard_store().as_deref(),
            Some("MULLION"),
            "{name}"
        );
        assert_eq!(emu.take_clipboard_store(), None);
        assert!(!emu.take_bell());
        assert!(emu.take_pty_writes().is_empty());
    }
}

/// F375 的 fixture:40 列 tmux 客户端流,`发布：` 后跟一条写满右缘、折到下一行
/// 的长 URL,句末全角句号。
const WRAPPED_URL: &str = "tmux-client-wrapped-url";

/// F375:**双击折开的 URL 任一半(含协议头那格),选出整条 `https://…`,不带
/// 前面的中文与句末句号。** 用户实报原先得 `//github.com/…`。
///
/// 自证会变红:`Emulator::selection_start` 里去掉 `url_span(..).or_else(..)`
/// 只留 `path_span`(丢 `https:`)。
#[test]
fn double_clicking_either_half_of_a_wrapped_url_selects_the_whole_url() {
    let mut emu = Emulator::new(40, 10);
    emu.feed(&fixture_bytes(WRAPPED_URL));
    let first = (0..10u16)
        .find(|&r| row_text(&emu, r).contains("https://"))
        .expect("fixture 里应当有那条 URL");
    let want = "https://github.com/kilobitcy/Mullion/releases/tag/v0.1.146";
    for (col, row) in [(7, first), (20, first), (5, first + 1)] {
        emu.selection_start(col, row, SelectionKind::Semantic, CellSide::Left);
        let got = emu.selection_text().expect("应当选中了文本");
        assert_eq!(
            got.replace('\n', ""),
            want,
            "双击第 {row} 行第 {col} 列选出的是 {got:?}"
        );
    }
}

/// F371 的 fixture:40 列 tmux 客户端流,`设计文档：` 后跟一条写满右缘、折到
/// 下一行的长路径。
const WRAPPED_PATH: &str = "tmux-client-wrapped-path";

/// F371:**双击折开的路径任一半,选出整条路径,不带中文冒号与后面的中文。**
///
/// 自证会变红:把 `path_span` 里向下/向上续行的那两个 `continue` 分支删掉
/// (只选出半截);或把 `Emulator::selection_start` 的路径分支删掉(连
/// `设计文档：` 一起选,alacritty 的语义分隔符表不认全角冒号以外的边界时
/// 还会带上后面的中文)。
#[test]
fn double_clicking_either_half_of_a_wrapped_path_selects_the_whole_path() {
    let mut emu = Emulator::new(40, 10);
    emu.feed(&fixture_bytes(WRAPPED_PATH));
    let first = (0..10u16)
        .find(|&r| row_text(&emu, r).contains("docs/superpowers"))
        .expect("fixture 里应当有那条路径");
    let want = "docs/superpowers/specs/2026-11-17-f371-path-design.md";
    for (col, row) in [(15, first), (5, first + 1)] {
        emu.selection_start(col, row, SelectionKind::Semantic, CellSide::Left);
        let got = emu.selection_text().expect("应当选中了文本");
        assert_eq!(
            got.replace('\n', ""),
            want,
            "双击第 {row} 行第 {col} 列选出的是 {got:?}"
        );
    }
}
