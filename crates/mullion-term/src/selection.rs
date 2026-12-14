//! 选区的对外类型(F18)。
//!
//! alacritty 的 `SelectionType` / `Side` / `Point` **不外泄给 app**:app 只传
//! 0-based viewport 单元格坐标和这里的两个枚举,换算与 alacritty 打交道全在
//! `emulator.rs` 内部。这与 B0 重导出 `TermMode`/`Scroll` 的口径一致——
//! 能封的就封,封不掉的才重导出。

/// 选区类型:拖拽 / 双击选词 / 三击选行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionKind {
    /// 拖拽:精确按格,不做任何扩展。
    Simple,
    /// 双击:向两侧扩展到最近的语义分隔符(词边界)。
    Semantic,
    /// 三击:整行。
    Lines,
}

/// 指针落在单元格的左半还是右半。决定该格算不算进选区,直接影响"跟手"。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellSide {
    Left,
    Right,
}

/// F335:选区里的一个屏幕行,供 [`join_as_one_line`] 拼接。由
/// `Emulator::selection_rows` 从网格里取,这里不碰 alacritty 类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelRow {
    /// 这一行被选中的文字,不含换行。
    pub text: String,
    /// 这一行最后一个非空格写到了网格**最后一列**。
    pub reaches_right_edge: bool,
    /// alacritty 记的软折行(`WRAPLINE`):程序写满一行后自动折到下一行。
    pub soft_wrapped: bool,
    /// 最后一个非空格格子距网格右缘的空列数(0 = 写到了最后一列)。
    /// Ink 按自己算的宽度硬切长 token,常比终端实际列数窄几格,这时
    /// `reaches_right_edge` 为假但仍是被硬切开的同一个 token(见
    /// [`EDGE_SLACK`])。
    pub slack: usize,
}

/// 硬切位置距右缘的容差(列)。Claude Code(Ink)的折行宽度与终端列数会差几格
/// (中文宽度/边距算法不同),严格要求「写满最后一列」认不出这类硬切。
/// 双击(路径/URL)与 Alt+拖选共用这一个值。
pub const EDGE_SLACK: usize = 12;

/// 续行允许的前导空格数。Claude Code 给折行后的续行加两格悬挂缩进(消息前的
/// `● ` 占的两格),v0.1.162 实机双击 URL 只选到第一行就是栽在这里。
pub const CONT_INDENT: usize = 2;

/// F335:把一段多行选区拼成**一行**(Alt+拖选)。
///
/// Claude Code(Ink)按终端宽度在词边界插**硬换行**、续行补两格缩进;一个比
/// 可用宽度还长的 token(长 URL、`a/$(b)/c` 这种)则在宽度处被硬切开。两种
/// 断行都不带 `WRAPLINE`(tmux 用绝对定位重画),只能靠网格位置区分:
///
/// - 上一行**写到了最后一列** → 被硬切开的 token,直接拼;
/// - 没写满 → 词边界断行(Ink 把行尾空格修掉了),补一个空格。
///
/// 参照必须是**网格右缘**,不能是「选区里最宽那一行」:两行选区里最宽的
/// 那行就是它自己,词边界断行会被误判成硬切、两个词粘在一起。
/// 已认下:某行在词边界处恰好写满整宽时会少一个空格。
///
/// 续行的前导空白一律去掉(Ink 的缩进),软折行的续行除外 —— 那是程序
/// 自己写满后的自动折行,行首空格是真内容。空行跳过、不影响分隔判断。
/// 整体再去首尾空白(代码块每行都有缩进)。
pub fn join_as_one_line(rows: &[SelRow]) -> String {
    let mut out = String::new();
    let mut prev: Option<&SelRow> = None;
    for row in rows {
        let verbatim = prev.is_some_and(|p| p.soft_wrapped);
        let text = row.text.trim_end();
        let text = if verbatim { text } else { text.trim_start() };
        if text.is_empty() {
            continue;
        }
        if let Some(p) = prev {
            if !(p.soft_wrapped || p.reaches_right_edge || cut_inside_path_token(p, text)) {
                out.push(' ');
            }
        }
        out.push_str(text);
        prev = Some(row);
    }
    out.trim().to_string()
}

/// 上一行在容差内被切开(且不是切在 `/` 之后),且切开处是个路径/URL 形的词、续行又紧接路径字符
/// 起头 → 同一个 token。只对「像路径」的行尾词放宽:词边界断行的行尾空白
/// 是常态,单看距离会把普通英文词粘在一起。
fn cut_inside_path_token(prev: &SelRow, next_text: &str) -> bool {
    if prev.slack > EDGE_SLACK {
        return false;
    }
    let tail = prev
        .text
        .trim_end()
        .rsplit(char::is_whitespace)
        .next()
        .unwrap_or("");
    let looks_like_path = !tail.is_empty()
        && tail.chars().all(is_url_char)
        && (tail.contains('/') || tail.contains("://"));
    // 断点落在 `/` 之后多半是「目录 + 下一个参数」的词边界断行,不放宽。
    looks_like_path && !tail.ends_with('/') && next_text.chars().next().is_some_and(is_path_char)
}

/// F371:算不算路径里的字符。只认 ASCII —— 中文文件名的路径会在中文处截断
/// (设计已认下,退回拖选);换来的是 `见docs/x.md`、`设计文档：docs/…` 这种
/// 中文紧贴路径的写法能切干净。
pub fn is_path_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "._-/~+@%=".contains(c)
}

/// F371:双击落在 `(row, col)` 上,若那里是一条路径,返回它的起止格(含两端,
/// `(行, 列)`,可跨行);不是路径返回 `None`,交回 alacritty 语义选择。
///
/// - 向两侧扩到路径字符的最大连续段,该段**含 `/`** 才算路径;段尾的 `.` 不剥
///   (与 app 侧 `files::reveal::TRAILING_PUNCT` 对齐)。
/// - 跨行用 F335 同一条「写满右缘」判据(见 [`join_as_one_line`]):tmux 绝对
///   定位重画,断行不带 `WRAPLINE`。段写到最后一列、下一行第 0 列也是路径字符
///   → 同一个 token 被硬切开了,续上;向上同理。恰好写满又恰好下一行以路径
///   字符开头而两者无关时会多选一截,已认下。
///
/// `rows` 每行按**列**排(宽字 spacer 由调用方换成非路径字符),行宽一致。
pub fn path_span(
    rows: &[Vec<char>],
    row: usize,
    col: usize,
) -> Option<((usize, usize), (usize, usize))> {
    let ((sr, sc), (er, ec)) = run_span(rows, row, col, is_path_char)?;
    let has_slash = rows[sr..=er].iter().enumerate().any(|(i, line)| {
        let from = if i == 0 { sc } else { 0 };
        let to = if sr + i == er { ec } else { line.len() - 1 };
        line[from..=to].contains(&'/')
    });
    has_slash.then_some(((sr, sc), (er, ec)))
}

/// F375:URL 里除路径字符外还会出现的(端口、查询串、锚点、子分隔符)。
/// `()[]`、引号不算 —— Markdown 链接 `[t](https://…)` 要切干净。
fn is_url_char(c: char) -> bool {
    is_path_char(c) || ":?&#!$*,;".contains(c)
}

/// URL 尾部要剥的标点:句末/逗号后接 URL 是常态,它们几乎不会是 URL 的最后一个字。
const URL_TRAILING: &[char] = &['.', ',', ';', ':', '!', '?'];

/// F375:双击落在 `(row, col)` 上,若那里在一条 `scheme://…` URL 里,返回它的
/// 起止格(含两端,可跨行);否则 `None`,交回 [`path_span`]。
///
/// 按 URL 字符扩最大连续段(跨行判据同 [`path_span`]),段里每个 `://` 前紧挨的
/// scheme(字母开头、字母数字 `+.-`)起一条 URL —— 仅当它在段首或紧跟 `,` `;`、
/// 且 `://` 后还有字;嵌在别的 URL 里的不另起。止于段尾或下一条 URL 的 scheme
/// 之前,再剥尾部标点。点击须落在这个范围里(含剥掉的标点)—— `foo,https://…`
/// 点在 `foo` 上不算。无 scheme 的 `host:8080/x` 不在这里管。
pub fn url_span(
    rows: &[Vec<char>],
    row: usize,
    col: usize,
) -> Option<((usize, usize), (usize, usize))> {
    let ((sr, sc), (er, ec)) = run_span(rows, row, col, is_url_char)?;
    // 扁平化成 (行, 列, 字),跨行的段按阅读顺序接起来。
    let mut cells = Vec::new();
    for (r, line) in rows.iter().enumerate().take(er + 1).skip(sr) {
        let from = if r == sr { sc } else { 0 };
        let to = if r == er { ec } else { line.len() - 1 };
        for (c, &ch) in line.iter().enumerate().take(to + 1).skip(from) {
            // 容差续行时,非末行尾部的空格不属于 URL,摊平时跳过。
            if ch != ' ' {
                cells.push((r, c, ch));
            }
        }
    }
    let chars: Vec<char> = cells.iter().map(|&(_, _, ch)| ch).collect();
    let is_scheme_char = |c: char| c.is_ascii_alphanumeric() || "+.-".contains(c);
    // 每条 URL 的 scheme 起点(`://` 前往回走,再前移到第一个字母)。
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= chars.len() {
        if chars[i..i + 3] == [':', '/', '/'] {
            let mut s = i;
            while s > 0 && is_scheme_char(chars[s - 1]) {
                s -= 1;
            }
            while s < i && !chars[s].is_ascii_alphabetic() {
                s += 1;
            }
            // 另起一条 URL:scheme 在段首或紧跟 `,` `;` `:`(并列的两条、「发布页:https://…」),且 `://`
            // 后还有字。嵌在路径/查询串里的(`/web/2020/https://…`、
            // `?u=https://…`)是外层 URL 的一部分(复核)。
            let fresh = s == 0 || matches!(chars[s - 1], ',' | ';' | ':');
            if s < i && fresh && i + 3 < chars.len() {
                starts.push(s);
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    let at = cells.iter().position(|&(r, c, _)| (r, c) == (row, col))?;
    for (k, &s) in starts.iter().enumerate() {
        let raw_end = starts.get(k + 1).map_or(chars.len(), |&next| next) - 1;
        let mut e = raw_end;
        while e > s && URL_TRAILING.contains(&chars[e]) {
            e -= 1;
        }
        // 点在剥掉的尾部标点上也算这条 URL —— 交回路径判据会得到 `//…`(复核)。
        if (s..=raw_end).contains(&at) {
            let (a, b) = (cells[s], cells[e]);
            return Some(((a.0, a.1), (b.0, b.1)));
        }
    }
    None
}

/// 第 `r` 行最后一个非空格格子的列号;整行空白 → `None`。
fn tail_col(rows: &[Vec<char>], r: usize) -> Option<usize> {
    rows[r].iter().rposition(|&c| c != ' ')
}

/// 从 `(row, col)` 起按 `pred` 向两侧扩最大连续段,跨行判据见 [`path_span`]。
/// 起点本身不满足 `pred` → `None`。
fn run_span(
    rows: &[Vec<char>],
    row: usize,
    col: usize,
    pred: fn(char) -> bool,
) -> Option<((usize, usize), (usize, usize))> {
    let at = |r: usize, c: usize| rows.get(r).and_then(|l| l.get(c)).copied();
    if !at(row, col).is_some_and(pred) {
        return None;
    }
    let last = |r: usize| rows[r].len().saturating_sub(1);
    let (mut sr, mut sc) = (row, col);
    loop {
        while sc > 0 && at(sr, sc - 1).is_some_and(pred) {
            sc -= 1;
        }
        // 段首前面只有不超过 `CONT_INDENT` 格空格 → 可能是续行(Ink 的悬挂缩进)。
        if sc <= CONT_INDENT && rows[sr][..sc].iter().all(|&c| c == ' ') && sr > 0 {
            // 上一行最后一个非空格格子在容差内且满足 `pred` → 续上。
            match tail_col(rows, sr - 1) {
                Some(p)
                    if last(sr - 1) - p <= EDGE_SLACK
                        && at(sr - 1, p).is_some_and(pred)
                        && (p == last(sr - 1) || at(sr - 1, p) != Some('/')) =>
                {
                    sr -= 1;
                    sc = p;
                    continue;
                }
                _ => {}
            }
        }
        break;
    }
    let (mut er, mut ec) = (row, col);
    loop {
        while ec < last(er) && at(er, ec + 1).is_some_and(pred) {
            ec += 1;
        }
        // 本行 `ec` 之后全是空格、且离右缘不超过容差(`ec == last` 是 0 空列的特例)。
        let tail_blank = rows[er][ec + 1..].iter().all(|&c| c == ' ');
        // 容差内(没写满)的断点落在 `/` 之后,多半是「目录 + 下一个参数」的词边界
        // 断行,不是硬切;只有写满最后一列才无条件续。
        let cut_after_slash = ec != last(er) && at(er, ec) == Some('/');
        if tail_blank && last(er) - ec <= EDGE_SLACK && !cut_after_slash {
            // 下一行第一个非空格格子在 `CONT_INDENT` 内且满足 `pred` → 续上。
            let next = rows
                .get(er + 1)
                .and_then(|l| l.iter().position(|&c| c != ' '));
            if let Some(k) = next.filter(|&k| k <= CONT_INDENT && at(er + 1, k).is_some_and(pred)) {
                er += 1;
                ec = k;
                continue;
            }
        }
        break;
    }
    Some(((sr, sc), (er, ec)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(text: &str, edge: bool) -> SelRow {
        SelRow {
            text: text.into(),
            reaches_right_edge: edge,
            soft_wrapped: false,
            slack: if edge { 0 } else { 99 },
        }
    }

    /// 词边界断行补空格、续行缩进去掉。自证会变红:删掉 `out.push(' ')`。
    #[test]
    fn a_word_boundary_break_becomes_one_space() {
        let rows = [row("  git commit -m foo", false), row("  --amend", false)];
        assert_eq!(join_as_one_line(&rows), "git commit -m foo --amend");
    }

    /// 写满整行的是被硬切开的长 token,直接拼。用户主场景:
    /// `backup@host:/srv/$(hostname)/` + `$(date +%Y%m%d)/`。
    /// 自证会变红:把判据里的 `p.reaches_right_edge` 删掉。
    #[test]
    fn a_row_that_reaches_the_right_edge_is_a_cut_token_and_joins_without_space() {
        let rows = [
            row("  backup@archive.example.com:/srv/$(hostname)/", true),
            row("  $(date +%Y%m%d)/ && echo done", false),
        ];
        assert_eq!(
            join_as_one_line(&rows),
            "backup@archive.example.com:/srv/$(hostname)/$(date +%Y%m%d)/ && echo done"
        );
    }

    /// 软折行的续行原样接上,行首空格是真内容。
    #[test]
    fn a_soft_wrapped_continuation_keeps_its_leading_space() {
        let rows = [
            SelRow {
                text: "echo a".into(),
                reaches_right_edge: true,
                soft_wrapped: true,
                slack: 0,
            },
            row(" b", false),
        ];
        assert_eq!(join_as_one_line(&rows), "echo a b");
    }

    #[test]
    fn blank_rows_are_skipped_and_the_ends_are_trimmed() {
        let rows = [
            row("   ls ", false),
            row("    ", false),
            row("  -la  ", false),
        ];
        assert_eq!(join_as_one_line(&rows), "ls -la");
        assert_eq!(join_as_one_line(&[]), "");
    }

    /// 网格:每行补空格到 `width` 列。中文按一格算 —— 宽字的 spacer 由
    /// `Emulator` 换成空格,对路径判据而言两者都只是「非路径字符」。
    fn grid(width: usize, lines: &[&str]) -> Vec<Vec<char>> {
        lines
            .iter()
            .map(|l| {
                let mut v: Vec<char> = l.chars().collect();
                v.resize(width, ' ');
                v
            })
            .collect()
    }

    /// F371:中文冒号后紧跟的路径,点在路径里任意一格都选出整段,且只有那一段。
    #[test]
    fn a_double_click_anywhere_in_a_path_takes_the_whole_path() {
        let g = grid(60, &["设计文档：docs/superpowers/specs/x-design.md 之后"]);
        // `设计文档：` 占 5 个字符格,路径从第 5 列起。
        let len = "docs/superpowers/specs/x-design.md".len();
        for col in [5, 9, 20, 5 + len - 1] {
            assert_eq!(
                path_span(&g, 0, col),
                Some(((0, 5), (0, 5 + len - 1))),
                "点在第 {col} 列"
            );
        }
    }

    /// 不含 `/` 的词不算路径,交回语义选择。
    #[test]
    fn a_word_without_a_slash_is_not_a_path() {
        let g = grid(40, &["hello world.txt"]);
        assert_eq!(path_span(&g, 0, 2), None);
        assert_eq!(path_span(&g, 0, 8), None);
    }

    /// 点在非路径字符上(空格、中文、全角冒号)不走路径判据。
    #[test]
    fn a_click_off_the_path_is_not_a_path() {
        let g = grid(40, &["见：docs/a.md"]);
        assert_eq!(path_span(&g, 0, 0), None);
        assert_eq!(path_span(&g, 0, 1), None);
    }

    /// 段尾的 `.` 不剥(与 `files::reveal::TRAILING_PUNCT` 对齐);`,` `:`
    /// 本就不是路径字符。
    #[test]
    fn a_trailing_dot_is_kept_and_a_comma_ends_the_path() {
        let g = grid(40, &["at ../x/y. and a/b, c"]);
        assert_eq!(path_span(&g, 0, 4), Some(((0, 3), (0, 9))));
        assert_eq!(path_span(&g, 0, 16), Some(((0, 15), (0, 17))));
    }

    /// 写满右缘、下一行行首紧接路径字符 → 被硬切开的同一条路径,跨行续上。
    /// 两头都点一次:从上半截往下续、从下半截往上续,结果相同。
    #[test]
    fn a_path_cut_at_the_right_edge_continues_on_the_next_row() {
        let g = grid(10, &["see a/bcde", "f/gh.rs ok"]);
        let want = Some(((0, 4), (1, 6)));
        assert_eq!(path_span(&g, 0, 6), want);
        assert_eq!(path_span(&g, 1, 2), want);
    }

    /// 离右缘超过容差(`EDGE_SLACK`)就不续:那是词边界断行,下一行是另一段文字。
    #[test]
    fn a_path_that_stops_well_short_of_the_edge_does_not_continue() {
        let g = grid(40, &["see a/bcde", "fgh/x.rs"]);
        assert_eq!(path_span(&g, 0, 6), Some(((0, 4), (0, 9))));
        assert_eq!(path_span(&g, 1, 1), Some(((1, 0), (1, 7))));
    }

    /// 用户实报:Ink 在比终端窄几格处硬切,上一行没写满最后一列,但离右缘
    /// 在容差内、下一行第 0 列接着写 → 同一条路径。两头都点一次。
    /// 自证会变红:把 `run_span` 的 `<= EDGE_SLACK` 换回只认 `== 0`。
    #[test]
    fn a_path_cut_a_few_columns_before_the_edge_still_continues() {
        let g = grid(20, &["see a/bcde", "f/gh.rs ok"]);
        let want = Some(((0, 4), (1, 6)));
        assert_eq!(path_span(&g, 0, 6), want);
        assert_eq!(path_span(&g, 1, 2), want);
    }

    /// 容差内断在 `/` 之后:多半是「目录 + 下一个参数」的词边界断行,双击不续。
    /// 自证会变红:删掉 `cut_after_slash`。
    #[test]
    fn a_break_right_after_a_slash_inside_the_slack_is_a_word_break() {
        let g = grid(20, &["cp a/b/", "c/d.rs ok"]);
        assert_eq!(path_span(&g, 0, 4), Some(((0, 3), (0, 6))));
    }

    /// Alt+拖选:行尾是路径形的词、离右缘在容差内、续行紧接路径字符 → 直接拼。
    /// 自证会变红:删掉 `cut_inside_path_token` 那一项。
    #[test]
    fn alt_join_glues_a_path_cut_inside_the_slack() {
        let mut a = row("● 见 projects/limei-capsule/asset", false);
        a.slack = 8;
        let b = row("s/voiceover.wav。", false);
        assert_eq!(
            join_as_one_line(&[a, b]),
            "● 见 projects/limei-capsule/assets/voiceover.wav。"
        );
    }

    /// Alt+拖选:行尾不是路径形的词,哪怕离右缘很近也只是词边界断行 → 补空格。
    #[test]
    fn alt_join_keeps_the_space_after_an_ordinary_word_near_the_edge() {
        let mut a = row("git commit -m foo", false);
        a.slack = 3;
        let b = row("--amend", false);
        assert_eq!(join_as_one_line(&[a, b]), "git commit -m foo --amend");
    }

    /// v0.1.162 实机:续行带两格悬挂缩进(`● ` 之后的折行)→ 照样续上。
    /// 缩进多于 `CONT_INDENT` 格就不续(那是别的缩进文本)。
    /// 自证会变红:把 `CONT_INDENT` 改成 0。
    #[test]
    fn a_full_row_followed_by_a_hanging_indent_continues_but_deep_indent_does_not() {
        let g = grid(10, &["see a/bcde", "  fgh"]);
        assert_eq!(path_span(&g, 0, 6), Some(((0, 4), (1, 4))));
        assert_eq!(path_span(&g, 1, 3), Some(((0, 4), (1, 4))));
        let deep = grid(10, &["see a/bcde", "     fgh"]);
        assert_eq!(path_span(&deep, 0, 6), Some(((0, 4), (0, 9))));
    }

    /// 用户实报原样:URL 在行尾写满,续行缩进两格。
    #[test]
    fn a_url_cut_at_the_edge_with_an_indented_continuation_is_one_url() {
        let g = grid(20, &["● see https://a.io/b/t", "  ag/v0.1.162 end"]);
        let want = Some(((0, 6), (1, 12)));
        assert_eq!(url_span(&g, 0, 10), want);
        assert_eq!(url_span(&g, 1, 6), want);
    }

    /// F375:用户实报 —— 双击 `github` 得 `//github.com/…`,丢了 `https:`。
    /// 点在 scheme、主机、路径、版本号上都给整条。
    #[test]
    fn a_double_click_anywhere_in_a_url_takes_the_scheme_too() {
        let url = "https://github.com/kilobitcy/Mullion/releases/tag/v0.1.146";
        let g = grid(80, &[url]);
        let want = Some(((0, 0), (0, url.len() - 1)));
        for col in [0, 3, 10, 30, url.len() - 1] {
            assert_eq!(url_span(&g, 0, col), want, "点在第 {col} 列");
        }
    }

    /// 实报:`发布页:https://…` 里 `:` 也是 URL 字符,会并进段首,scheme 不在段首
    /// 被当成嵌套 URL,双击只得 `//github.com/…`。自证会变红:去掉 `fresh` 里的 `':'`。
    #[test]
    fn a_url_right_after_a_colon_still_takes_its_scheme() {
        let line = "发布页:https://github.com/a/b/tag/v0.1.27";
        let g = grid(80, &[line]);
        let s = line.chars().position(|c| c == 'h').unwrap();
        let e = line.chars().count() - 1;
        for col in [s, s + 9, e] {
            assert_eq!(
                url_span(&g, 0, col),
                Some(((0, s), (0, e))),
                "点在第 {col} 列"
            );
        }
    }

    /// 端口、查询串、锚点都在 URL 里;中文与句尾全角句号不在。
    #[test]
    fn a_url_keeps_port_query_and_fragment_but_not_the_chinese_around_it() {
        let url = "https://a.com:8080/x?a=1&b=2#f";
        let g = grid(60, &[&format!("见：{url}。")]);
        assert_eq!(url_span(&g, 0, 10), Some(((0, 2), (0, 2 + url.len() - 1))));
    }

    /// Markdown 链接的括号不进 URL;句末的 `.` `,` 剥掉。
    #[test]
    fn brackets_and_trailing_punctuation_stay_out_of_the_url() {
        let g = grid(40, &["[t](https://a.com/x) see https://b.io/y."]);
        assert_eq!(url_span(&g, 0, 8), Some(((0, 4), (0, 18))));
        assert_eq!(url_span(&g, 0, 30), Some(((0, 25), (0, 38))));
        let g = grid(40, &["https://a.com/x, then"]);
        assert_eq!(url_span(&g, 0, 2), Some(((0, 0), (0, 14))));
    }

    /// 点在 scheme 前面粘着的前缀上(`foo,https://…` 的 `foo`)不是 URL;
    /// 没有 `://` 的也不是。两者都交回路径判据。
    #[test]
    fn a_click_outside_the_url_or_without_a_scheme_is_not_a_url() {
        let g = grid(40, &["foo,https://a.com/x"]);
        assert_eq!(url_span(&g, 0, 1), None);
        assert_eq!(url_span(&g, 0, 6), Some(((0, 4), (0, 18))));
        let g = grid(40, &["host:8080/x a/b"]);
        assert_eq!(url_span(&g, 0, 2), None);
        assert_eq!(url_span(&g, 0, 12), None);
    }

    /// 同一段里挨着两条 URL:各选各的。
    #[test]
    fn two_urls_glued_together_are_taken_one_at_a_time() {
        let g = grid(40, &["https://a.io/x,https://b.io/y"]);
        assert_eq!(url_span(&g, 0, 9), Some(((0, 0), (0, 13))));
        assert_eq!(url_span(&g, 0, 20), Some(((0, 15), (0, 28))));
    }

    /// 复核:嵌在路径/查询串里的 URL 是外层 URL 的一部分(archive 链接、重定向
    /// 参数),不另起一条。只有段首或 `,` `;` 之后的 `scheme://` 才另起。
    ///
    /// 自证会变红:把「另起」判据放宽成每个 `://` 都另起。
    #[test]
    fn a_url_nested_in_another_url_belongs_to_the_outer_one() {
        let a = "https://web.archive.org/web/2020/https://example.com/a";
        let g = grid(80, &[a]);
        assert_eq!(url_span(&g, 0, 10), Some(((0, 0), (0, a.len() - 1))));
        assert_eq!(url_span(&g, 0, 40), Some(((0, 0), (0, a.len() - 1))));
        let q = "https://a.com/?u=https://b.com/x";
        let g = grid(80, &[q]);
        assert_eq!(url_span(&g, 0, 3), Some(((0, 0), (0, q.len() - 1))));
    }

    /// 复核:点在被剥掉的句末标点上也给 URL(不剥的话退回路径判据,得到的正是
    /// `//a.com/x.` 这个原症状);只有 `https://` 没有下文的不算 URL。
    #[test]
    fn a_click_on_stripped_punctuation_still_takes_the_url_but_a_bare_scheme_is_not_one() {
        let g = grid(40, &["see https://a.com/x."]);
        assert_eq!(url_span(&g, 0, 19), Some(((0, 4), (0, 18))));
        let g = grid(40, &["https:// x"]);
        assert_eq!(url_span(&g, 0, 2), None);
    }

    /// 写满右缘被硬切的 URL 跨行续上,两半都点一次。
    #[test]
    fn a_url_cut_at_the_right_edge_continues_on_the_next_row() {
        let g = grid(12, &["go https://a", ".com/x?q=1 z"]);
        let want = Some(((0, 3), (1, 9)));
        assert_eq!(url_span(&g, 0, 5), want);
        assert_eq!(url_span(&g, 1, 7), want);
    }
}
