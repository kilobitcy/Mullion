//! F414:合并两条会话前的确认页。
//! 键盘隔离与 F401/F402 同一套(回车 = 取消、确认钮不可聚焦),直接复用其实现。

use crate::merge_flow::{LineKind, Summary, SummaryLine};
use crate::theme::{self, Theme};
use crate::ui::host_sshd_consent::{swallow_enter, CONFIRM_SENSE};
use crate::ui::metrics::{FIELD_W_M, SP_L, SP_S, SP_XS};

/// 确认页要显示的内容与它所对应的那一对会话。
pub struct View {
    pub keep: mullion_store::SessionId,
    pub absorb: mullion_store::SessionId,
    pub title: String,
    pub summary: Summary,
}

/// 一行的文字色:端口冲突用危险红,备份路径与「按值显示」的次要信息用灰。
fn line_color(t: &Theme, kind: LineKind) -> Option<egui::Color32> {
    match kind {
        LineKind::PortClash => Some(theme::c32(t.danger_text)),
        LineKind::Backup => Some(theme::c32(t.fg_muted)),
        _ => None,
    }
}

fn draw_line(ui: &mut egui::Ui, t: &Theme, l: &SummaryLine) {
    let mut text = egui::RichText::new(&l.text);
    if let Some(c) = line_color(t, l.kind) {
        text = text.color(c);
    }
    ui.add(egui::Label::new(text).wrap());
    if let Some((keep, absorbed)) = &l.values {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(SP_L);
            ui.label(
                egui::RichText::new(format!("保留 {keep}  ·  舍弃 {absorbed}"))
                    .color(theme::c32(t.fg_muted)),
            );
        });
    }
}

/// 用户做出选择时把 `Some(ok)` 写进 `reply`,由 app.rs 事后施加。
/// 键盘不漏给终端靠的是 `Modal::MergeConfirm` 进了 `modal_open`(T8)。
pub fn show(
    ctx: &egui::Context,
    t: &Theme,
    title: &str,
    summary: &Summary,
    reply: &mut Option<bool>,
) {
    // 先于任何部件吞掉回车:回车 = 取消,也不让它去激活带焦点的按钮。
    if ctx.input_mut(|i| swallow_enter(&mut i.events)) {
        *reply = Some(false);
    }
    let max_h = ctx.screen_rect().height() * 0.5;
    let resp = egui::Modal::new(egui::Id::new("merge_confirm")).show(ctx, |ui| {
        ui.set_width(FIELD_W_M.max(ui.available_width().min(FIELD_W_M * 1.5)));
        ui.heading(title);
        ui.separator();
        egui::ScrollArea::vertical()
            .max_height(max_h)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for l in &summary.lines {
                    draw_line(ui, t, l);
                    ui.add_space(SP_XS);
                }
            });
        ui.separator();
        ui.add_space(SP_S);
        ui.horizontal(|ui| {
            // 「取消」在左(安全默认位)
            if ui.button("取消").clicked() {
                *reply = Some(false);
            }
            if ui
                .add(egui::Button::new("合并").sense(CONFIRM_SENSE))
                .clicked()
            {
                *reply = Some(true);
            }
        });
    });
    // 点遮罩 / Esc 都走 egui 自己的出口,一律等于取消。
    if resp.should_close() {
        *reply = Some(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary() -> Summary {
        Summary {
            lines: vec![
                SummaryLine {
                    kind: LineKind::Route,
                    text: "线路:并入 1 条".into(),
                    values: None,
                },
                SummaryLine {
                    kind: LineKind::PortClash,
                    text: "端口冲突".into(),
                    values: None,
                },
                SummaryLine {
                    kind: LineKind::Backup,
                    text: "备份在 /tmp/x".into(),
                    values: Some(("a".into(), "b".into())),
                },
            ],
        }
    }

    fn frame(ctx: &egui::Context, events: Vec<egui::Event>, reply: &mut Option<bool>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let s = summary();
        let _ = ctx.run(input, |ctx| {
            show(ctx, &theme::MULLION_DARK, "合并会话", &s, reply)
        });
    }

    fn key(key: egui::Key, pressed: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// 回车只等于取消;Tab 走遍所有可聚焦部件后每停一处按回车/空格,都不得确认。
    ///
    /// 自证会变红:把 `CONFIRM_SENSE` 换成 `Sense::click()`。
    #[test]
    fn enter_cancels_and_never_merges() {
        let ctx = egui::Context::default();
        let mut reply = None;
        frame(&ctx, vec![], &mut reply);
        assert_eq!(reply, None);
        frame(
            &ctx,
            vec![key(egui::Key::Enter, true), key(egui::Key::Enter, false)],
            &mut reply,
        );
        assert_eq!(reply, Some(false), "回车没被当作取消");

        for _ in 0..8 {
            let mut reply = None;
            frame(
                &ctx,
                vec![key(egui::Key::Tab, true), key(egui::Key::Tab, false)],
                &mut reply,
            );
            assert_ne!(reply, Some(true));
            frame(&ctx, vec![], &mut reply);
            for k in [egui::Key::Space, egui::Key::Enter] {
                frame(&ctx, vec![key(k, true), key(k, false)], &mut reply);
                assert_ne!(reply, Some(true), "键盘激活了合并钮({k:?})");
            }
        }
    }

    #[test]
    fn escape_cancels() {
        let ctx = egui::Context::default();
        let mut reply = None;
        frame(&ctx, vec![], &mut reply);
        frame(
            &ctx,
            vec![key(egui::Key::Escape, true), key(egui::Key::Escape, false)],
            &mut reply,
        );
        assert_eq!(reply, Some(false));
    }

    /// 鼠标点「合并」确认:找到按钮位置再点,而不是猜坐标。
    #[test]
    fn clicking_merge_confirms() {
        let ctx = egui::Context::default();
        let mut reply = None;
        frame(&ctx, vec![], &mut reply);
        frame(&ctx, vec![], &mut reply);
        // 通过无障碍树找「合并」按钮的矩形。
        ctx.enable_accesskit();
        let mut pos = None;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 800.0),
            )),
            ..Default::default()
        };
        let s = summary();
        let out = ctx.run(input, |ctx| {
            show(ctx, &theme::MULLION_DARK, "合并会话", &s, &mut reply)
        });
        if let Some(u) = out.platform_output.accesskit_update {
            for (_, node) in u.nodes {
                if node.label() == Some("合并") {
                    if let Some(r) = node.bounds() {
                        pos = Some(egui::pos2(
                            ((r.x0 + r.x1) / 2.0) as f32,
                            ((r.y0 + r.y1) / 2.0) as f32,
                        ));
                    }
                }
            }
        }
        let pos = pos.expect("没找到「合并」按钮");
        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&ctx, vec![egui::Event::PointerMoved(pos)], &mut reply);
        frame(&ctx, vec![click(true)], &mut reply);
        frame(&ctx, vec![click(false)], &mut reply);
        assert_eq!(reply, Some(true));
    }

    fn strip_comments(s: &str) -> String {
        s.lines()
            .map(|l| l.split("//").next().unwrap_or(l))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// 合并钮用的就是共享的不可聚焦 Sense,没有另写一份。
    #[test]
    fn the_merge_button_uses_the_shared_unfocusable_sense() {
        let src = include_str!("merge_confirm.rs");
        let prod = src
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("测试模块分界变了,这条测试的锚点失效了");
        let flat: String = strip_comments(prod)
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        assert!(
            flat.contains("sense(CONFIRM_SENSE))"),
            "合并钮不再用 CONFIRM_SENSE"
        );
        assert!(!flat.contains("focusable"), "本模块自己定义了 Sense");
    }
}
