//! F402/F391:Windows 连接 / 手机连接开启成功后的右下角卡片(**非模态**:开启要等几十秒
//! 到几分钟,用户这期间在终端里打字,弹模态会吞键,T8)。
//!
//! 卡片展示给节点里 Claude Code 用的提示文字(可划选复制),开启成功时 App 已经把同一段
//! 自动写进剪贴板;「复制」钮是剪贴板被别的东西覆盖后的补救。
//!
//! 按钮只写 intent(`CardOut`),剪贴板由 App 写(同 F281 的分层)。
//! 同时有两张(Windows + 手机)时放进同一个 Area 竖着排,不会叠在一起。

const HINT_COPIED: &str = "已复制到剪贴板,可粘给节点里的 Claude Code 或加进它的 CLAUDE.md";
const COPY_BTN: &str = "复制";
const CLOSE_BTN: &str = "×";

/// 一张卡片的内容。
pub struct Card<'a> {
    pub title: &'a str,
    /// 提示文字本体(可划选)。
    pub body: &'a str,
    /// 额外的一行小字(可无)。
    pub hint: Option<&'a str>,
}

/// 这一帧用户在某张卡片上点了什么。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CardOut {
    pub copy: bool,
    pub dismiss: bool,
}

/// 右下角留给状态栏的高度(状态栏一行 + 余量)。
const BOTTOM_GAP: f32 = 36.0;

/// 画全部卡片;返回值与 `cards` 下标一一对应。`cards` 为空不画。
pub fn show(ctx: &egui::Context, cards: &[Card<'_>]) -> Vec<CardOut> {
    let mut outs = vec![CardOut::default(); cards.len()];
    if cards.is_empty() {
        return outs;
    }
    egui::Area::new(egui::Id::new("mullion_link_card"))
        .anchor(egui::Align2::RIGHT_BOTTOM, [-12.0, -BOTTOM_GAP])
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            for (i, c) in cards.iter().enumerate() {
                let w = 420.0f32.min(ctx.screen_rect().width() * 0.8);
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    // 显式给宽度:Area 有尺寸棘轮(见 `toast::max_width`)。
                    ui.set_max_width(w);
                    ui.set_min_width(w);
                    ui.push_id(i, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(c.title);
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.button(CLOSE_BTN).on_hover_text("收起").clicked() {
                                        outs[i].dismiss = true;
                                    }
                                    if ui.button(COPY_BTN).clicked() {
                                        outs[i].copy = true;
                                    }
                                },
                            );
                        });
                        ui.add(
                            egui::Label::new(egui::RichText::new(c.body).monospace())
                                .selectable(true)
                                .wrap(),
                        );
                        ui.weak(HINT_COPIED);
                        if let Some(h) = c.hint {
                            ui.weak(h);
                        }
                    });
                });
            }
        });
    outs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card<'a>(title: &'a str) -> Card<'a> {
        Card {
            title,
            body: "BODY-TEXT",
            hint: Some("HINT-LINE"),
        }
    }

    fn run(ctx: &egui::Context, titles: &[&str], events: Vec<egui::Event>) -> Vec<CardOut> {
        let mut out = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            events,
            ..Default::default()
        };
        let cards: Vec<_> = titles.iter().map(|t| card(t)).collect();
        let _ = ctx.run(input, |ctx| out = show(ctx, &cards));
        out
    }

    fn texts(ctx: &egui::Context, titles: &[&str]) -> Vec<(String, egui::Pos2)> {
        let mut acc = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        let cards: Vec<_> = titles.iter().map(|t| card(t)).collect();
        let o = ctx.run(input, |ctx| {
            show(ctx, &cards);
        });
        fn walk(s: &egui::Shape, acc: &mut Vec<(String, egui::Pos2)>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, acc)),
                egui::Shape::Text(t) => acc.push((t.galley.text().to_string(), t.pos)),
                _ => {}
            }
        }
        o.shapes.iter().for_each(|c| walk(&c.shape, &mut acc));
        acc
    }

    #[test]
    fn the_card_shows_title_body_hints_and_both_buttons() {
        let ctx = egui::Context::default();
        let _ = texts(&ctx, &["Windows 连接已开启:节点A"]);
        let t = texts(&ctx, &["Windows 连接已开启:节点A"]);
        for want in [
            "Windows 连接已开启:节点A",
            "BODY-TEXT",
            HINT_COPIED,
            "HINT-LINE",
            COPY_BTN,
            CLOSE_BTN,
        ] {
            assert!(t.iter().any(|(x, _)| x == want), "缺 {want}:{t:?}");
        }
    }

    /// 用户要求放在右下角。
    ///
    /// 自证会变红:把 anchor 改回 `CENTER_BOTTOM`。
    #[test]
    fn the_card_sits_in_the_bottom_right_corner() {
        let ctx = egui::Context::default();
        for _ in 0..3 {
            let _ = texts(&ctx, &["T"]);
        }
        let r = ctx
            .memory(|m| m.area_rect(egui::Id::new("mullion_link_card")))
            .expect("卡片 Area 不见了");
        assert!(r.right() > 760.0 && r.left() > 300.0, "{r:?}");
        assert!(
            r.bottom() > 540.0 && r.bottom() <= 600.0 - BOTTOM_GAP + 1.0,
            "{r:?}"
        );
    }

    /// 两张同时在时竖着排、不叠。
    #[test]
    fn two_cards_stack_instead_of_overlapping() {
        let ctx = egui::Context::default();
        let _ = texts(&ctx, &["甲卡", "乙卡"]);
        let t = texts(&ctx, &["甲卡", "乙卡"]);
        let y = |w: &str| t.iter().find(|(x, _)| x == w).unwrap().1.y;
        assert!(y("乙卡") > y("甲卡") + 20.0, "{t:?}");
    }

    #[test]
    fn an_idle_card_reports_no_intent() {
        let ctx = egui::Context::default();
        let _ = run(&ctx, &["x"], vec![]);
        assert_eq!(run(&ctx, &["x"], vec![]), vec![CardOut::default()]);
        assert!(run(&ctx, &[], vec![]).is_empty());
    }

    /// 非模态:卡片开着时键盘事件不该被它吞掉(T8)—— 这里的判据是它不开 `Modal`,
    /// 守护在 `app.rs` 的 `win_link_card_is_not_a_modal`;本模块只管不碰剪贴板。
    ///
    /// 自证会变红:在本文件生产代码里加一行含 `clipboard` 的语句。
    #[test]
    fn the_card_never_touches_the_clipboard() {
        let src = include_str!("link_card.rs");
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
