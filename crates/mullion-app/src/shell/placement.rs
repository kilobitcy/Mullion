//! F417:一个窗口只有一个标签 —— 新连接往哪儿放。
//!
//! 标签栏是隐藏的(`ui::chrome::SHOW_TAB_BAR`),第二个标签对用户来说看不见、
//! 点不到,却照样挂着连接、照样进现场记录(实报:现场摘要写「2 个标签 · 5 块
//! 分屏」,屏幕上只有 3 块)。所以「开一个新标签」这件事在窗口已经有标签时
//! **不许发生**:终端标签还有空位就拆一块新分屏给它,否则拒绝并说明原因。
//!
//! 纯函数,零 IO —— 判据放在测得着的那一层,`app.rs` 只做接线。

/// 一个终端标签最多几块分屏(布局预设的最大形状就是 4 宫格)。抽屉不算。
pub const MAX_PANES: usize = 4;

/// 窗口里此刻那个标签的形态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Current {
    /// launcher 态,一个标签都没有。
    Empty,
    /// 终端标签,`panes` = 去掉抽屉之后的分屏块数。
    Terminal { panes: usize },
    /// 文件标签(SFTP 节点)或还没重连的占位标签:拆不出分屏。
    Other,
}

/// 新连接的去处。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placement {
    /// 开一个标签(窗口里本来就没有)。
    NewTab,
    /// 把当前终端标签的焦点那块拆开,新连接放进新的那一半。
    Split,
    /// 放不下,原因直接给用户看。
    Refuse(&'static str),
}

pub const REFUSE_FULL: &str = "已经 4 块分屏了,先关掉一块,或在标题条上「换节点」";
pub const REFUSE_SFTP: &str = "SFTP 节点要单独占一个窗口:先关掉当前标签再连";
pub const REFUSE_OTHER: &str = "当前标签不是终端,先关掉它再连";
pub const REFUSE_RESTORE: &str = "窗口里已经有标签了,先关掉它再恢复现场";

/// 新连接(会话管理器「连接」、打开项目)该放哪儿。
pub fn place(current: Current, wants_sftp: bool) -> Placement {
    match current {
        Current::Empty => Placement::NewTab,
        _ if wants_sftp => Placement::Refuse(REFUSE_SFTP),
        Current::Terminal { panes } if panes < MAX_PANES => Placement::Split,
        Current::Terminal { .. } => Placement::Refuse(REFUSE_FULL),
        Current::Other => Placement::Refuse(REFUSE_OTHER),
    }
}

/// `Split` 时把当前 `panes` 块长成哪个预设。走工具栏现成的形状而不是对半拆
/// 焦点那块:后者 2→3 时得到 50/25/25 这种工具栏上点不出来的形状。
/// `None` = 已满(调用方应先过 [`place`])。
pub fn grow_preset(panes: usize) -> Option<crate::shell::workspace::preset::Preset> {
    use crate::shell::workspace::preset::Preset;
    match panes {
        0 | 1 => Some(Preset::TwoLeftRight),
        2 => Some(Preset::ThreeColumns),
        3 => Some(Preset::FourGrid),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 长出来的形状恰好多一块 —— 多了会白开连接,少了等于关掉用户一块分屏。
    #[test]
    fn growing_adds_exactly_one_pane_f417() {
        use crate::shell::workspace::preset::{plan_preset, Preset};
        use crate::shell::workspace::PaneStatus;
        use mullion_core::layout::PaneId;
        for panes in 1..MAX_PANES {
            let p = grow_preset(panes).expect("未满时必有下一个形状");
            let now: Vec<_> = (1..=panes as u32)
                .map(|i| (PaneId(i), PaneStatus::Live))
                .collect();
            let plan = plan_preset(p, &now);
            assert_eq!(plan.spawn, 1, "{panes} 块长成 {p:?} 该新开 1 块");
            assert!(plan.close.is_empty(), "{panes} 块长成 {p:?} 关掉了已有分屏");
            assert_ne!(p, Preset::Single);
        }
        assert_eq!(grow_preset(MAX_PANES), None);
    }

    #[test]
    fn an_empty_window_gets_a_tab_f417() {
        assert_eq!(place(Current::Empty, false), Placement::NewTab);
        assert_eq!(place(Current::Empty, true), Placement::NewTab);
    }

    /// 实报的根因:窗口里已经有终端标签时,新连接原来恒开第二个(看不见的)标签。
    #[test]
    fn a_terminal_with_room_is_split_instead_of_growing_a_hidden_tab_f417() {
        for panes in 1..MAX_PANES {
            assert_eq!(place(Current::Terminal { panes }, false), Placement::Split);
        }
    }

    #[test]
    fn a_full_terminal_refuses_f417() {
        assert_eq!(
            place(Current::Terminal { panes: MAX_PANES }, false),
            Placement::Refuse(REFUSE_FULL)
        );
        // 防御:旧现场或别的路径摆出了超过 4 块,也不能再加。
        assert_eq!(
            place(
                Current::Terminal {
                    panes: MAX_PANES + 1
                },
                false
            ),
            Placement::Refuse(REFUSE_FULL)
        );
    }

    /// SFTP 节点是独占的文件标签,塞不进终端分屏;已有标签时只能拒绝。
    #[test]
    fn an_sftp_node_never_opens_beside_an_existing_tab_f417() {
        assert_eq!(
            place(Current::Terminal { panes: 1 }, true),
            Placement::Refuse(REFUSE_SFTP)
        );
        assert_eq!(place(Current::Other, true), Placement::Refuse(REFUSE_SFTP));
    }

    #[test]
    fn a_file_or_placeholder_tab_cannot_be_split_f417() {
        assert_eq!(
            place(Current::Other, false),
            Placement::Refuse(REFUSE_OTHER)
        );
    }
}
