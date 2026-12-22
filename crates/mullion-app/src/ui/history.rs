//! F148:「恢复上次的现场」弹窗(设计 D9/D10)。
//!
//! **零 IO**:这里只画一份已经准备好的行、回报用户选了哪条,真的读盘/摆标签
//! 在 `app.rs`。
//!
//! 时间显示用**相对时间**(设计 X3):`time` 0.3 只开了 `formatting` feature,
//! 拿不到本地时区偏移(`now_local` 要 `local-offset`,而且在多线程进程里按
//! soundness 规则通常返回 `Err`)。绝对时间在中国时区会差 8 小时 —— 相对时间
//! 既规避了这个坑,对「认出哪条记录」也更好用。

use crate::theme::{self, Theme};
use crate::ui::annotate;
use crate::ui::metrics::{SP_L, SP_M, SP_S, SP_XS};

/// 摘要里最多列几个会话名,超出的折成 `+N`。
const SUMMARY_MAX: usize = 3;

/// 列表里的一行。**已经算好的字符串**,画的时候不做任何计算 ——
/// 这些文本的判据(几天前、摘要怎么折)全是纯函数,单独测。
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryRow {
    /// 实例 id,回报给 `app.rs` 用来认领槽位(D12)。
    pub id: String,
    /// 第一行:`3 小时前 · 4 个标签 · 7 块分屏`。
    pub head: String,
    /// 第二行:`prod-web-01 · nas · db-01 · +1`。
    pub summary: String,
    /// F315:第二行前半段的项目名(`Mullion · blog`),画成 `fg_strong`。
    /// 空串 = 这条现场里没有 pane 能对上项目。
    pub projects: String,
    /// F315:悬停明细,逐标签列出各 pane 的项目/tmux 名。**不进搜索**
    /// (搜到了但行上看不见匹配词,比搜不到更糟)。空串 = 不弹。
    pub detail: String,
    /// F256:第三行的标注(`note_text` 算的)。**空串 = 这一行不画第三行**,
    /// 行高也不加(见 `row_height`)—— 绝大多数记录都是这一种,不该为了少数
    /// 几条把每一行都撑高。
    pub note: String,
}

/// 一行占多高。带标注的要多留出一行的位置。
///
/// 不加高的后果在无头环境下**看不出来**:第三行的文字照样进 shape 树,
/// 只是画到了下一条记录的地盘上,两条记录的字叠在一起。判据因此落在这个
/// 纯函数上,而不是靠人眼。
pub fn row_height(has_note: bool) -> f32 {
    if has_note {
        62.0
    } else {
        44.0
    }
}

/// 弹窗自己的那点状态。
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryDraft {
    pub rows: Vec<HistoryRow>,
    /// 选中第几行。恒有值 —— 列表非空才会建这个草稿(见 `new`)。
    pub selected: usize,
}

impl HistoryDraft {
    /// **只在 `rows` 非空时调**:空列表的弹窗等于让用户点一下才能开始干活
    /// (D9:没有任何记录时不弹)。
    pub fn new(rows: Vec<HistoryRow>) -> Self {
        Self { rows, selected: 0 }
    }
}

/// 这一帧用户干了什么。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryOut {
    /// 恢复这个实例 id 的现场。
    Restore(String),
    /// 「不恢复」/ 关掉弹窗。菜单里还有常驻入口能再打开(D9)。
    Dismiss,
}

/// 相对时间(设计 X3)。`now` 与 `updated_at` 都是 Unix 秒(UTC)。
///
/// 超过 7 天退回 `MM-DD`(UTC 日期,最多差一天)—— 到那个尺度上,「11 天前」
/// 不如一个日期好定位。
pub fn when_text(now: i64, updated_at: i64) -> String {
    // 未来的时刻(时钟往回跳过)按「刚刚」算 —— 显示「-3 小时前」更莫名其妙。
    let d = now.saturating_sub(updated_at);
    if d < 60 {
        return "刚刚".into();
    }
    if d < 3600 {
        return format!("{} 分钟前", d / 60);
    }
    if d < 86_400 {
        return format!("{} 小时前", d / 3600);
    }
    if d < 7 * 86_400 {
        return format!("{} 天前", d / 86_400);
    }
    match time::OffsetDateTime::from_unix_timestamp(updated_at) {
        Ok(dt) => format!("{:02}-{:02}", dt.month() as u8, dt.day()),
        // 时刻本身是垃圾(手改过的文件)。用破折号而不是编一个日期出来。
        Err(_) => "—".into(),
    }
}

/// F315:一个标签在现场里的样子,喂给 [`summary_parts`]。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabBrief {
    pub title: String,
    /// 每块 pane 一项:`(对上的项目名, 当时所在的 tmux 会话名)`。
    pub panes: Vec<(Option<String>, Option<String>)>,
}

/// F315:第二行的三段 `(项目名, 其余摘要, 悬停明细)`。
///
/// 每块 pane 取一个标签:对上项目的取**项目名**,否则在 tmux 里的取 **tmux 名**,
/// 都不是的取**所在标签的标题**(机器名)。去重后项目在前、tmux 居中、机器名
/// 最后,合计超过 `SUMMARY_MAX` 的折成 `+N`。已被项目/tmux 覆盖的 pane 不会再
/// 贡献机器名;项目被删或改名后 tmux 名对不上,就显示 tmux 名 —— 不去猜。
pub fn summary_parts(tabs: &[TabBrief]) -> (String, String, String) {
    let (mut projects, mut tmuxes, mut titles) = (Vec::new(), Vec::new(), Vec::new());
    fn push(v: &mut Vec<String>, s: &str) {
        if !v.iter().any(|x| x == s) {
            v.push(s.to_string());
        }
    }
    let mut detail = Vec::new();
    for t in tabs {
        let mut labels = Vec::new();
        for (proj, tmux) in &t.panes {
            match (proj, tmux) {
                (Some(p), _) => {
                    push(&mut projects, p);
                    labels.push(p.clone());
                }
                (None, Some(m)) => {
                    push(&mut tmuxes, m);
                    labels.push(format!("tmux {m}"));
                }
                (None, None) => {
                    push(&mut titles, &t.title);
                    labels.push("(无 tmux)".to_string());
                }
            }
        }
        detail.push(format!("{}: {}", t.title, labels.join(" | ")));
    }
    let total = projects.len() + tmuxes.len() + titles.len();
    if total == 0 {
        return (String::new(), "(没有可恢复的标签)".into(), String::new());
    }
    let cut = |v: &mut Vec<String>, room: &mut usize| {
        let keep = v.len().min(*room);
        v.truncate(keep);
        *room -= keep;
    };
    let mut room = SUMMARY_MAX;
    cut(&mut projects, &mut room);
    cut(&mut tmuxes, &mut room);
    cut(&mut titles, &mut room);
    let shown = projects.len() + tmuxes.len() + titles.len();
    let mut rest: Vec<String> = tmuxes.into_iter().chain(titles).collect();
    if total > shown {
        rest.push(format!("+{}", total - shown));
    }
    (projects.join(" · "), rest.join(" · "), detail.join("\n"))
}

/// F256:一条记录旁边那句标注。空串 = 没什么要说的(绝大多数行都是这一种)。
///
/// 这个函数存在的理由是「**不许再静默丢掉整条记录**」。原来 `history_rows` 里
/// 有三处 `continue`:别的实例活着、可用标签为空、`store` 没打开 —— 三条都让
/// 那条现场从列表里彻底消失,而用户看到的只是「没有可恢复的现场」。用户报的
/// 「关掉 exe / 直接关 Windows,现场就丢了、等多久都不出现」只可能是第一条:
/// `is_alive` 的 `saturating_sub` 把「心跳在未来」算作**活着**(那对 NTP 校时
/// 是对的),而开机时系统时钟完全可能还没跟网络对齐,上次关机写下的心跳就落
/// 在未来 —— 于是那条记录被判成「有人在用」而一直不进列表。
///
/// 改成「列出来 + 标一句」之后,判活误判的代价从「永久看不见」降到「多一句
/// 灰字」,而这跟活性判定本身对不对**解耦** —— 那一条无论怎么改进都还会有
/// 误判窗口,判据不该建在它准确无误的前提上。
///
/// 两个原因同时成立时合并成一句、「活着」在前:它决定用户点下去会发生什么
/// (克隆一份 vs 接管那个槽位),缺几个标签只是内容少一点。
///
/// 纯字符串,零 IO —— 与 `when_text`/`summary_text` 同类。
pub fn note_text(alive: bool, dropped_tabs: usize) -> String {
    let lost = if dropped_tabs > 0 {
        Some(format!("{dropped_tabs} 个标签的会话已删除"))
    } else {
        None
    };
    match (alive, lost) {
        // 「其中」是必要的:没有它就读成两件平行的事,而实际上后一句说的是
        // 前一句那个现场里的标签。
        (true, Some(lost)) => format!("另一个窗口正在使用 · 其中 {lost}"),
        (true, None) => "另一个窗口正在使用".into(),
        (false, Some(lost)) => lost,
        (false, None) => String::new(),
    }
}

/// 第一行。`panes` 是所有标签的分屏数之和。
///
/// 单标签单分屏时不啰嗦「1 个标签 · 1 块分屏」—— 那两句话没有信息量,
/// 只是把真正有用的时间挤到一边。
pub fn head_text(when: &str, tabs: usize, panes: usize) -> String {
    if tabs <= 1 && panes <= 1 {
        return when.to_string();
    }
    // F417:一个窗口只有一个标签,「1 个标签」同样没有信息量。
    if tabs <= 1 {
        return format!("{when} · {panes} 块分屏");
    }
    if panes <= tabs {
        return format!("{when} · {tabs} 个标签");
    }
    format!("{when} · {tabs} 个标签 · {panes} 块分屏")
}

/// F239:窗口标题。`app.rs::dismiss_areas` 与这里的 `Window::new` 必须用
/// 同一个常量算 egui area id,否则标题漂移后「点外面关」会静默失效。
pub(crate) const WINDOW_TITLE: &str = "恢复上次的现场";

/// `row` 的 `list` 实参:恢复弹窗这一份。
pub const DIALOG_LIST: &str = "dialog";
/// `row` 的 `list` 实参:F288 启动页第三列那一份。
pub const LAUNCHER_LIST: &str = "launcher";

/// 一行的 egui id。`list` 区分调用方([`DIALOG_LIST`] / [`LAUNCHER_LIST`])。
///
/// **必须区分**:F288 之后同一条记录会同时出现在恢复弹窗和启动页第三列里,
/// 两处算出同一个 id 的话交互互相打架(同 `project_row::row_id` 的理由)。
pub fn row_id(list: &str, instance_id: &str) -> egui::Id {
    egui::Id::new(("mullion_history_row", list, instance_id))
}

/// 手绘一行现场记录,返回整行的点击判定。
///
/// **两处共用**:F148 的恢复弹窗和 F288 启动页的第三列。各写一份的话,
/// 同一条记录在两个地方的行高、标注颜色、命中区域都会各自漂移 ——
/// `project_row` 那边为完全相同的理由抽过一次。
///
/// 整行可点:只让文字可点的话,行末的空白点不中,而用户会去点行的任何
/// 地方(J 片「标签宿主一行都点不中」的同一个教训)。
pub fn row(
    ui: &mut egui::Ui,
    t: &Theme,
    list: &str,
    r: &HistoryRow,
    selected: bool,
) -> egui::Response {
    // 占位只占位(`hover`),点击判定交给下面挂了显式 id 的 `interact` ——
    // `allocate_exact_size` 自动生成的 id 跟控件在父容器里的位置绑定,
    // 换一个调用方就变了,两处共用时测试拿不住它。
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_height(!r.note.is_empty())),
        egui::Sense::hover(),
    );
    let resp = ui.interact(rect, row_id(list, &r.id), egui::Sense::click());
    // 选中 / 悬停的底色与会话列表同源:那边是
    // `session_manager::list::row_bg(selected, hovered, None, t)`
    // 的两条常量臂。**照抄取值而不是调那个函数** ——
    // 它是 `pub(crate)` 且第三个参数是节点色(本列表没有
    // 节点概念),为两个常量拉一条跨模块依赖不划算。
    // 色板已冻结,**不许**往 `Theme` 里加新字段。
    if selected {
        ui.painter()
            .rect_filled(rect, egui::Rounding::same(4.0), theme::c32(t.sunken_bg));
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, egui::Rounding::same(4.0), theme::c32(t.panel_head));
    }
    let mut p = rect.min + egui::vec2(SP_S, SP_XS);
    ui.painter().text(
        p,
        egui::Align2::LEFT_TOP,
        &r.head,
        egui::FontId::proportional(14.0),
        theme::c32(t.fg_strong),
    );
    p.y += 20.0;
    // F315:项目名 `fg_strong`、其余 `fg_muted`,一段 LayoutJob 排成一行。
    let fid = egui::FontId::proportional(12.0);
    let mut job = egui::text::LayoutJob::default();
    let fmt = |c: egui::Color32| egui::TextFormat::simple(fid.clone(), c);
    if !r.projects.is_empty() {
        job.append(&r.projects, 0.0, fmt(theme::c32(t.fg_strong)));
        if !r.summary.is_empty() {
            job.append(" · ", 0.0, fmt(theme::c32(t.fg_muted)));
        }
    }
    job.append(&r.summary, 0.0, fmt(theme::c32(t.fg_muted)));
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(p, galley, theme::c32(t.fg_muted));
    // F256:第三行的标注。**用 `warn` 而不是 `fg_muted`** ——
    // 跟摘要同色的话它读起来像摘要的续行,而这句话说的是
    // 「点下去会发生什么不一样的事」(克隆一份 vs 接管槽位)。
    // 色板已冻结,`warn` 是既有字段,不新增。
    //
    // 文案里除了 `·` 没有非 ASCII 符号 —— `·` 已在
    // `ui::glyphs::VERIFIED` 里(摘要那一行本来就用它分隔)。
    if !r.note.is_empty() {
        p.y += 18.0;
        ui.painter().text(
            p,
            egui::Align2::LEFT_TOP,
            &r.note,
            egui::FontId::proportional(12.0),
            theme::c32(t.warn),
        );
    }
    if r.detail.is_empty() {
        resp
    } else {
        resp.on_hover_text(&r.detail)
    }
}

/// 画弹窗。返回 `Some` = 这一帧有结论(由 `app.rs` 负责把 `draft` 置 `None`)。
///
/// `draft` 为 `None` = 弹窗关着,什么都不画。
pub fn show(
    ctx: &egui::Context,
    t: &Theme,
    draft: &mut Option<HistoryDraft>,
) -> Option<HistoryOut> {
    let d = draft.as_mut()?;
    let mut out = None;
    // F156-a:`.open()` 就是标题栏右上角那个 ×。**用 egui 自带的、不自绘一个
    // `×` 字符** —— 它是 `line_segment` 画的,不碰 T9 的字形白名单
    // (`tests/glyph_whitelist.rs`);自绘的话得往 `ui::glyphs::VERIFIED` 里
    // 登记一个系统本来就提供的控件,不划算。
    //
    // × 与底部的「不恢复」并存:后者是键盘路径的出口(Tab 够得到),
    // 前者是鼠标路径的直觉位置。删掉任一个都会让某一类用户找不到出口。
    let mut open = true;
    egui::Window::new(WINDOW_TITLE)
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            annotate::mark(ui.ctx(), "恢复现场弹窗", ui.max_rect());
            ui.label(theme::hint_text(
                t,
                "选一条摆回标签栏,会一条接一条自动重连。",
            ));
            ui.add_space(SP_M);
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .show(ui, |ui| {
                    for i in 0..d.rows.len() {
                        let selected = i == d.selected;
                        let resp = row(ui, t, DIALOG_LIST, &d.rows[i], selected);
                        // F153-b:**单击即恢复**。原来是「单击选中 + 双击恢复」,
                        // 用户报的是「点了没反应」—— 双击在高延迟远程桌面/触控板
                        // 上本来就不好按,而这个弹窗只有一件事可做。
                        //
                        // `selected` 与「恢复」按钮都留着:那是键盘路径的出口。
                        //
                        // 不再单列 `double_clicked()` 分支:双击的第一次点击已经
                        // 置过 `clicked()`,那条是死代码。
                        if resp.clicked() {
                            d.selected = i;
                            out = Some(HistoryOut::Restore(d.rows[i].id.clone()));
                        }
                    }
                });
            ui.add_space(SP_L);
            ui.horizontal(|ui| {
                if ui
                    .add(egui::Button::new("恢复").min_size([96.0, 28.0].into()))
                    .clicked()
                {
                    out = Some(HistoryOut::Restore(d.rows[d.selected].id.clone()));
                }
                ui.add_space(SP_S);
                if ui.button("不恢复").clicked() {
                    out = Some(HistoryOut::Dismiss);
                }
            });
        });
    // F156-a:× 和 Esc 同一个出口,都回报既有的 `Dismiss`。
    //
    // `get_or_insert` 而不是直接赋值:同一帧里既点某一行、又点 × 属同一路
    // 鼠标,物理上不可能;但 Esc 走键盘,和一次点击同帧到达是可能的 ——
    // 这里显式让内容里的结论(恢复哪一行 / 不恢复)优先于关窗。
    //
    // Esc 直接读 `ctx`:这个弹窗里没有文本框,不需要
    // `session_manager::keys::scan` 那套 `typing` 让位逻辑。
    if !open || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        out.get_or_insert(HistoryOut::Dismiss);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// F288:同一条现场记录会**同时**出现在恢复弹窗和启动页第三列里
    /// (弹窗在 launcher 态照样能开,菜单里有常驻入口)。两处算出同一个
    /// egui id 的话就是一帧里两个部件抢同一个 id —— egui 的处置是后一个
    /// 覆盖前一个,症状是弹窗那行点了没反应,而**日志里只有一条 id clash
    /// 警告,界面上什么都看不出来**。
    ///
    /// 自证会变红:把 `row_id` 里的元组去掉 `list` 那一项。
    #[test]
    fn the_same_record_gets_different_ids_in_the_dialog_and_on_the_launcher() {
        assert_ne!(
            row_id(DIALOG_LIST, "inst-a"),
            row_id(LAUNCHER_LIST, "inst-a"),
            "两处用了同一个 id,同一帧里会互相盖掉"
        );
        assert_ne!(
            row_id(DIALOG_LIST, "inst-a"),
            row_id(DIALOG_LIST, "inst-b"),
            "同一列里两条记录也必须分得开"
        );
    }

    #[test]
    fn a_fresh_record_says_just_now() {
        assert_eq!(when_text(1000, 1000), "刚刚");
        assert_eq!(when_text(1000, 941), "刚刚");
    }

    #[test]
    fn relative_time_walks_up_the_units() {
        assert_eq!(when_text(1_000_000, 1_000_000 - 120), "2 分钟前");
        assert_eq!(when_text(1_000_000, 1_000_000 - 3 * 3600), "3 小时前");
        assert_eq!(when_text(1_000_000, 1_000_000 - 2 * 86_400), "2 天前");
    }

    /// 超过一周退回日期 —— 「11 天前」在那个尺度上不如一个日期好定位。
    #[test]
    fn anything_older_than_a_week_falls_back_to_a_date() {
        // 1_755_000_000 = 2025-08-12T12:00:00Z,减 30 天 = 2025-07-13T12:00:00Z。
        assert_eq!(
            when_text(1_755_000_000, 1_755_000_000 - 30 * 86_400),
            "07-13"
        );
    }

    /// 时钟往回跳过(记录的时刻在未来)时不显示负数 —— 「-3 小时前」比
    /// 「刚刚」更让人以为程序坏了。
    ///
    /// 自证会变红:把 `when_text` 里的 `if d < 60` 改成 `if (0..60).contains(&d)`
    /// —— 兜住负数的是这条分支,**不是** `saturating_sub`(那个防的是另一件事,
    /// 见下一条测试)。
    #[test]
    fn a_record_stamped_in_the_future_reads_as_just_now() {
        assert_eq!(when_text(1000, 9999), "刚刚");
    }

    /// 记录文件是手能改的,`updated_at` 能塞进**任何** `i64`,包括 `i64::MIN`。
    /// `now - i64::MIN` 在 debug 构建下溢出 panic —— 一个被手改过的记录就能让
    /// 客户端起不来,所以 `when_text` 里的 `saturating_sub` 不是装饰。
    ///
    /// 饱和之后 `d` 变成 `i64::MAX`,落进「超过一周」那一支,而
    /// `from_unix_timestamp(i64::MIN)` 给 `Err` —— 于是显示破折号,而不是编一个
    /// 日期出来。
    ///
    /// 自证会变红:把 `saturating_sub` 换成裸减法(那会 panic,panic 也是红)。
    #[test]
    fn a_hand_edited_timestamp_at_the_low_extreme_does_not_crash_the_client() {
        assert_eq!(when_text(1000, i64::MIN), "—");
    }

    // ---- F256 一条记录旁边那句标注 ----

    /// 没什么要说的就一个字都不说 —— 绝大多数行是这一种,多一句灰字只是噪声。
    #[test]
    fn an_ordinary_record_gets_no_note() {
        assert_eq!(note_text(false, 0), "");
    }

    /// 别的窗口正开着那个现场 → 说一句,但**照样列出来**。
    ///
    /// 这是 F256 的核心:原来这一档是 `continue`(整条不进列表)。用户报的
    /// 「关掉 exe / 直接关 Windows,现场就没了、等多久都不出现」只可能是这一档
    /// —— `is_alive` 的 `saturating_sub` 把「心跳在未来」算作活着,而开机时
    /// 系统时钟还没跟网络对齐时,上次关机写下的心跳恰好落在未来。
    #[test]
    fn a_record_another_window_is_using_says_so_and_still_shows_up() {
        assert_eq!(note_text(true, 0), "另一个窗口正在使用");
    }

    /// 有几个标签的会话被删了 → 说清是**几个**,而不是把整条记录藏掉。
    ///
    /// 藏掉的后果:四个标签里删了一个会话,另外三个也一起消失,而用户完全
    /// 不知道自己丢了什么。
    #[test]
    fn a_record_with_deleted_sessions_says_how_many_it_lost() {
        assert_eq!(note_text(false, 1), "1 个标签的会话已删除");
        assert_eq!(note_text(false, 3), "3 个标签的会话已删除");
    }

    /// 两个原因同时成立时**合并成一句**,「活着」在前。
    ///
    /// 分成两行的话行高要按原因个数变;而「活着」在前是因为它决定用户点下去
    /// 会发生什么(克隆一份 vs 接管槽位),缺标签只是内容少一点。
    ///
    /// 自证会变红:把两段的拼接顺序换过来,或改成只报其中一个原因。
    #[test]
    fn both_reasons_merge_into_one_line_with_the_live_one_first() {
        assert_eq!(
            note_text(true, 2),
            "另一个窗口正在使用 · 其中 2 个标签的会话已删除"
        );
    }

    fn tab(title: &str, panes: &[(Option<&str>, Option<&str>)]) -> TabBrief {
        TabBrief {
            title: title.into(),
            panes: panes
                .iter()
                .map(|(p, m)| (p.map(String::from), m.map(String::from)))
                .collect(),
        }
    }

    /// F315:项目名优先,其次 tmux 名,最后才是机器名;被覆盖的 pane 不再贡献机器名。
    /// 自证会变红:把 `summary_parts` 里 `(Some(p), _)` 与 `(None, Some(m))` 两臂的
    /// 分类换位,或让 `(None, None)` 之外的臂也 push 标题。
    #[test]
    fn projects_come_first_then_tmux_then_machine_names() {
        let (p, rest, _) = summary_parts(&[
            tab(
                "web-01",
                &[(Some("Mullion"), Some("mullion")), (None, Some("ops"))],
            ),
            tab("nas", &[(None, None)]),
        ]);
        assert_eq!(p, "Mullion");
        assert_eq!(
            rest, "ops · nas",
            "web-01 的 pane 都被覆盖了,不该再列机器名"
        );
    }

    /// 长摘要折成 `+N` —— 不折的话第二行会把弹窗撑得比屏幕还宽。
    #[test]
    fn a_long_summary_is_folded() {
        let tabs: Vec<TabBrief> = (1..=6)
            .map(|i| tab(&format!("s{i}"), &[(None, None)]))
            .collect();
        let (p, rest, _) = summary_parts(&tabs);
        assert_eq!((p.as_str(), rest.as_str()), ("", "s1 · s2 · s3 · +3"));
    }

    /// 同一项目开在几块 pane 里只列一次。
    #[test]
    fn the_same_project_is_listed_once() {
        let (p, _, _) =
            summary_parts(&[tab("a", &[(Some("X"), Some("x")), (Some("X"), Some("x"))])]);
        assert_eq!(p, "X");
    }

    /// 项目被删/改名后 tmux 名对不上项目:显示 tmux 名,不猜。
    #[test]
    fn an_unmatched_tmux_name_is_shown_as_is() {
        let (p, rest, _) = summary_parts(&[tab("a", &[(None, Some("old-proj"))])]);
        assert_eq!((p.as_str(), rest.as_str()), ("", "old-proj"));
    }

    /// 空摘要给一句话,不是空字符串:那一行的高度还在,空着看着像渲染坏了。
    #[test]
    fn an_empty_summary_says_so_instead_of_going_blank() {
        assert_eq!(summary_parts(&[]).1, "(没有可恢复的标签)");
    }

    /// 悬停明细逐标签列出各 pane,且不受 `+N` 折叠限制。
    #[test]
    fn the_hover_detail_lists_every_tab_even_when_the_row_folds() {
        let tabs: Vec<TabBrief> = (1..=5)
            .map(|i| tab(&format!("s{i}"), &[(None, None)]))
            .collect();
        assert_eq!(summary_parts(&tabs).2.lines().count(), 5);
    }

    /// 单标签单分屏不啰嗦 —— 「1 个标签 · 1 块分屏」没有信息量。
    #[test]
    fn a_single_pane_record_does_not_brag_about_its_counts() {
        assert_eq!(head_text("刚刚", 1, 1), "刚刚");
    }

    /// F417:单标签多分屏只报分屏数。
    #[test]
    fn a_single_tab_record_only_reports_its_panes_f417() {
        assert_eq!(head_text("刚刚", 1, 3), "刚刚 · 3 块分屏");
    }

    #[test]
    fn a_record_with_splits_reports_both_counts() {
        assert_eq!(
            head_text("3 小时前", 4, 7),
            "3 小时前 · 4 个标签 · 7 块分屏"
        );
    }

    /// 标签数等于分屏数(每个标签都只有一块)时不重复报同一个数。
    #[test]
    fn a_record_without_splits_only_reports_the_tab_count() {
        assert_eq!(head_text("2 天前", 3, 3), "2 天前 · 3 个标签");
    }

    fn rows() -> Vec<HistoryRow> {
        vec![
            HistoryRow {
                id: "a".into(),
                head: "刚刚 · 2 个标签".into(),
                summary: "prod · nas".into(),
                projects: String::new(),
                detail: String::new(),
                note: String::new(),
            },
            HistoryRow {
                id: "b".into(),
                head: "3 小时前".into(),
                summary: "db-01".into(),
                projects: String::new(),
                detail: String::new(),
                note: String::new(),
            },
        ]
    }

    /// 跑两帧,收本帧画出来的所有文字。**两帧**:`egui::Window` 首帧
    /// `fade_in` 只记 `Shape::Noop`(同 `ui/restored.rs` 的说明)。
    fn texts(draft: &mut Option<HistoryDraft>) -> Vec<String> {
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(ts) => out.push(ts.galley.text().to_string()),
                _ => {}
            }
        }
        let t = crate::theme::MULLION_DARK;
        let ctx = egui::Context::default();
        let mut shapes = Vec::new();
        for _ in 0..2 {
            shapes = ctx
                .run(egui::RawInput::default(), |ctx| {
                    show(ctx, &t, draft);
                })
                .shapes;
        }
        let mut out = Vec::new();
        for cs in &shapes {
            walk(&cs.shape, &mut out);
        }
        out
    }

    /// 点一下写着 `label` 的那颗按钮,返回这一帧 `show` 的结论。
    fn click(draft: &mut Option<HistoryDraft>, label: &str) -> Option<HistoryOut> {
        fn find(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, label)),
                egui::Shape::Text(ts) if ts.galley.text() == label => {
                    Some(ts.pos + ts.galley.size() / 2.0)
                }
                _ => None,
            }
        }
        let t = crate::theme::MULLION_DARK;
        let ctx = egui::Context::default();
        let mut shapes = Vec::new();
        for _ in 0..2 {
            shapes = ctx
                .run(egui::RawInput::default(), |ctx| {
                    show(ctx, &t, draft);
                })
                .shapes;
        }
        let pos = shapes
            .iter()
            .find_map(|cs| find(&cs.shape, label))
            .unwrap_or_else(|| panic!("弹窗里没有写着「{label}」的控件"));
        let mut input = egui::RawInput::default();
        for pressed in [true, false] {
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
        let mut out = None;
        let _ = ctx.run(input, |ctx| {
            out = show(ctx, &t, draft);
        });
        out
    }

    /// 点第 `i` 行的中央。拿那一行的 `head` 文字当锚点 —— 它就画在那一行的
    /// rect 里,不必自己算行高(行高改了这里也不会跟着坏)。
    fn click_row(draft: &mut Option<HistoryDraft>, i: usize) -> Option<HistoryOut> {
        let head = draft.as_ref().expect("草稿").rows[i].head.clone();
        click(draft, &head)
    }

    /// 点标题栏右上角的 ×。
    ///
    /// **不能用上面的 `click(label)`** —— 那个靠找 `Shape::Text` 定位,而 egui
    /// 的 close button 是两条 `line_segment` 画出来的,树里根本没有文字。
    /// 改从本帧的 accesskit 树里按 egui 给它登记的 label 取 rect
    /// (`egui/src/containers/window.rs` 的 `close_button`:
    /// `WidgetInfo::labeled(WidgetType::Button, .., "Close window")`)。
    ///
    /// 取不到就 panic 并把树里所有 label 打出来:egui 换版本改了这个 label
    /// 的话,这条测试要**当场报出来**,而不是静默点到别处、变成一条恒绿。
    fn click_close_x(draft: &mut Option<HistoryDraft>) -> Option<HistoryOut> {
        let t = crate::theme::MULLION_DARK;
        let ctx = egui::Context::default();
        // 开了才构树(egui 的 `accesskit` feature 已由 `mullion-app` 打开)。
        ctx.enable_accesskit();
        // 两帧:`egui::Window` 首帧 `fade_in`,几何还没落定(同 `texts` 的说明)。
        // 开着 accesskit 时**每帧都会**产出一棵完整的树,所以取最后一帧那棵。
        let mut update = None;
        for _ in 0..2 {
            let mut full = ctx.run(egui::RawInput::default(), |ctx| {
                show(ctx, &t, draft);
            });
            update = full.platform_output.accesskit_update.take();
        }
        let nodes = update.expect("开了 accesskit 却没有产出树").nodes;
        let labels: Vec<String> = nodes
            .iter()
            .filter_map(|(_, n)| n.label().map(str::to_string))
            .collect();
        let b = nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Close window"))
            .and_then(|(_, n)| n.bounds())
            .unwrap_or_else(|| panic!("accesskit 树里没有关闭按钮;树里现有的 label:{labels:?}"));
        let pos = egui::pos2(((b.x0 + b.x1) / 2.0) as f32, ((b.y0 + b.y1) / 2.0) as f32);
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::PointerMoved(pos));
        for pressed in [true, false] {
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
        }
        let mut out = None;
        let _ = ctx.run(input, |ctx| {
            out = show(ctx, &t, draft);
        });
        out
    }

    /// F156-a:用户报的是「这个弹窗看起来关不掉」—— 底部虽然有「不恢复」,
    /// 但弹窗右上角没有 ×,而那是所有人找出口的第一个地方。
    ///
    /// 回报的是**既有的** `Dismiss`,不新增出口变体:`app.rs` 那侧
    /// 「无论恢复还是不恢复都把弹窗收掉」的处置一行都不用动。
    ///
    /// 自证会变红:把 `show` 里的 `.open(&mut open)` 去掉
    /// (树里就没有那个按钮了,脚手架的 panic 会打出实际的 label 列表)。
    #[test]
    fn closing_the_window_with_the_title_bar_x_reports_dismiss() {
        let mut draft = Some(HistoryDraft::new(rows()));
        assert_eq!(click_close_x(&mut draft), Some(HistoryOut::Dismiss));
    }

    /// F156-a:Esc 也是出口。× 只照顾鼠标,而这个弹窗是**启动时**弹的 ——
    /// 用户此刻手还在键盘上。
    ///
    /// 自证会变红:把 `show` 末尾那个 `key_pressed(Escape)` 分支删掉。
    #[test]
    fn pressing_escape_closes_the_dialog() {
        let mut draft = Some(HistoryDraft::new(rows()));
        let t = crate::theme::MULLION_DARK;
        let ctx = egui::Context::default();
        // 两帧预热,理由同 `texts`。
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                show(ctx, &t, &mut draft);
            });
        }
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        });
        let mut out = None;
        let _ = ctx.run(input, |ctx| {
            out = show(ctx, &t, &mut draft);
        });
        assert_eq!(out, Some(HistoryOut::Dismiss));
    }

    /// `None` 的草稿什么都不画 —— 弹窗关着就是关着。
    #[test]
    fn a_closed_dialog_draws_nothing() {
        let mut draft = None;
        assert!(texts(&mut draft).is_empty());
    }

    /// F256:标注真的画出来了,而且画在摘要**下面**一行,不是盖在它上面。
    ///
    /// 这条是接线守护:`note_text` 那四条把文案测扎实了,可这一段要是没画,
    /// 用户看到的仍然是一条来历不明的记录 —— 而 F256 的全部内容就是让他看见
    /// 那句话(「另一个窗口正在使用」决定了点下去是克隆还是接管)。
    ///
    /// 自证会变红:把 `show` 里画 `row.note` 那一段删掉。
    #[test]
    fn a_noted_row_draws_its_note_below_the_summary() {
        fn find_y(shape: &egui::Shape, want: &str) -> Option<f32> {
            match shape {
                egui::Shape::Vec(v) => v.iter().find_map(|s| find_y(s, want)),
                egui::Shape::Text(ts) if ts.galley.text() == want => Some(ts.pos.y),
                _ => None,
            }
        }
        let mut rows = rows();
        rows[0].note = "另一个窗口正在使用".into();
        let mut draft = Some(HistoryDraft::new(rows));
        let t = crate::theme::MULLION_DARK;
        let ctx = egui::Context::default();
        let mut shapes = Vec::new();
        // 两帧,理由同 `texts`。
        for _ in 0..2 {
            shapes = ctx
                .run(egui::RawInput::default(), |ctx| {
                    show(ctx, &t, &mut draft);
                })
                .shapes;
        }
        let y_of = |want: &str| {
            shapes
                .iter()
                .find_map(|cs| find_y(&cs.shape, want))
                .unwrap_or_else(|| panic!("弹窗里没画「{want}」"))
        };
        let note = y_of("另一个窗口正在使用");
        let summary = y_of("prod · nas");
        assert!(
            note > summary,
            "标注没画在摘要下面(标注 y={note},摘要 y={summary})—— 盖在一起两行都读不出来"
        );
    }

    /// F256:带标注的行必须**更高**。
    ///
    /// 不加高的话第三行会画到下一条记录的地盘上,两条记录的字叠在一起 ——
    /// 而这在无头环境下**看不出来**(文字照样进 shape 树,断言照样能找到它),
    /// 所以判据落在这个纯函数上。
    ///
    /// 判据是「至少多留一行的位置」,不是「等于某个数」:拿常量去断言常量
    /// 什么都测不到。
    #[test]
    fn a_noted_row_reserves_an_extra_line_of_height() {
        assert!(
            row_height(true) >= row_height(false) + 14.0,
            "带标注的行没多留出一行的位置:{} vs {}",
            row_height(true),
            row_height(false)
        );
    }

    /// 每一条记录的两行都要画出来:只画第一行的话,多开场景下两条记录的
    /// 时间可能很接近,用户分不出哪条是哪个窗口(D10)。
    #[test]
    fn every_row_shows_both_its_lines() {
        let mut draft = Some(HistoryDraft::new(rows()));
        let joined = texts(&mut draft).join(" ");
        assert!(joined.contains("刚刚 · 2 个标签"), "第一行没画:{joined}");
        assert!(joined.contains("prod · nas"), "第二行没画:{joined}");
        assert!(joined.contains("3 小时前"), "第二条记录没画:{joined}");
    }

    /// 「恢复」回报的是**当前选中那一条的 id**,不是恒第一条。
    ///
    /// 自证会变红:把 `d.rows[d.selected].id` 改成 `d.rows[0].id`。
    #[test]
    fn restoring_reports_the_selected_record_not_the_first_one() {
        let mut draft = Some(HistoryDraft::new(rows()));
        draft.as_mut().unwrap().selected = 1;
        assert_eq!(
            click(&mut draft, "恢复"),
            Some(HistoryOut::Restore("b".into()))
        );
    }

    #[test]
    fn dismissing_reports_dismiss() {
        let mut draft = Some(HistoryDraft::new(rows()));
        assert_eq!(click(&mut draft, "不恢复"), Some(HistoryOut::Dismiss));
    }

    /// 光把弹窗画出来不等于选了什么 —— 否则它一出现就自己恢复了,
    /// 「可以选择恢复」这条需求当场作废。
    #[test]
    fn merely_showing_the_dialog_restores_nothing() {
        let mut draft = Some(HistoryDraft::new(rows()));
        assert!(!texts(&mut draft).is_empty());
        let t = crate::theme::MULLION_DARK;
        let ctx = egui::Context::default();
        let mut out = None;
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                out = show(ctx, &t, &mut draft);
            });
        }
        assert_eq!(out, None);
    }

    /// F153-b:单击一行就恢复那一条,不用再去够「恢复」按钮。用户报的原话是
    /// 「点了没反应」—— 原来要双击。
    ///
    /// 自证会变红:把 `clicked()` 分支改回只写 `d.selected = i`。
    #[test]
    fn clicking_a_row_restores_that_record_right_away() {
        let mut draft = Some(HistoryDraft::new(rows()));
        assert_eq!(
            click_row(&mut draft, 1),
            Some(HistoryOut::Restore("b".into()))
        );
    }

    /// F153:提示语必须跟行为一致。自动重连之后,「点「重连」才拨号」是假话
    /// —— 用户照着它等,以为程序没反应。
    ///
    /// 自证会变红:把那句文案改回去。
    #[test]
    fn the_hint_no_longer_promises_a_manual_reconnect() {
        let mut draft = Some(HistoryDraft::new(rows()));
        let joined = texts(&mut draft).join(" ");
        assert!(
            !joined.contains("点「重连」才拨号"),
            "提示语还在说要手动重连:{joined}"
        );
        assert!(joined.contains("自动重连"), "提示语没说会自动重连:{joined}");
    }
}
