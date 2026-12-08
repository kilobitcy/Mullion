//! F402:开启成功后的底部小卡片(**非模态**:开启要等几十秒到几分钟,用户这期间在
//! 终端里打字,弹模态会吞键,T8)。只有按钮、没有输入框,所以键盘事件照常归终端。
//!
//! 按钮只写 intent(`CardOut`),剪贴板由 App 写(同 F281 的分层)。

const HINT_COPY: &str = "想让节点里的 Claude Code 知道怎么用,把这段文字加进它的 CLAUDE.md";
const HINT_RESHELL: &str = "已在跑的 shell 若找不到 win,重开即可";
const COPY_BTN: &str = "复制文字";
const CLOSE_BTN: &str = "×";

/// 这一帧用户点了什么。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CardOut {
    pub copy: bool,
    pub dismiss: bool,
}

pub fn show(ctx: &egui::Context, title: &str) -> CardOut {
    let mut out = CardOut::default();
    egui::Area::new(egui::Id::new("mullion_win_link_card"))
        // 比 toast(-56)高一档,两者同时在时不叠。
        .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -100.0])
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(480.0f32.min(ctx.screen_rect().width() * 0.8));
                ui.label(title);
                ui.weak(HINT_COPY);
                ui.weak(HINT_RESHELL);
                ui.horizontal(|ui| {
                    if ui.button(COPY_BTN).clicked() {
                        out.copy = true;
                    }
                    if ui.button(CLOSE_BTN).on_hover_text("收起").clicked() {
                        out.dismiss = true;
                    }
                });
            });
        });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(ctx: &egui::Context, title: &str, events: Vec<egui::Event>) -> CardOut {
        let mut out = CardOut::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| out = show(ctx, title));
        out
    }

    fn texts(ctx: &egui::Context, title: &str) -> Vec<String> {
        let mut acc = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        let o = ctx.run(input, |ctx| {
            show(ctx, title);
        });
        fn walk(s: &egui::Shape, acc: &mut Vec<String>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, acc)),
                egui::Shape::Text(t) => acc.push(t.galley.text().to_string()),
                _ => {}
            }
        }
        o.shapes.iter().for_each(|c| walk(&c.shape, &mut acc));
        acc
    }

    #[test]
    fn the_card_shows_title_hints_and_both_buttons() {
        let ctx = egui::Context::default();
        let _ = texts(&ctx, "Windows 连接已开启:节点A");
        let t = texts(&ctx, "Windows 连接已开启:节点A");
        for want in [
            "Windows 连接已开启:节点A",
            HINT_COPY,
            HINT_RESHELL,
            COPY_BTN,
            CLOSE_BTN,
        ] {
            assert!(t.iter().any(|x| x == want), "缺 {want}:{t:?}");
        }
    }

    #[test]
    fn an_idle_card_reports_no_intent() {
        let ctx = egui::Context::default();
        let _ = run(&ctx, "x", vec![]);
        assert_eq!(run(&ctx, "x", vec![]), CardOut::default());
    }

    /// 非模态:卡片开着时键盘事件不该被它吞掉(T8)—— 这里的判据是它不开 `Modal`,
    /// 守护在 `app.rs` 的 `win_link_card_is_not_a_modal`;本模块只管不碰剪贴板。
    ///
    /// 自证会变红:在本文件生产代码里加一行含 `clipboard` 的语句。
    #[test]
    fn the_card_never_touches_the_clipboard() {
        let src = include_str!("win_link_card.rs");
        let prod = src.split("\n#[cfg(test)]\nmod tests {").next().unwrap();
        let code = prod
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();
        assert!(!code.contains("clipboard"), "ui 层不许碰剪贴板");
    }
}
