//! F390:节点请求操作手机时的询问弹窗。
//!
//! 键盘策略(与 F401/F402 同一套):Esc = 拒绝;回车什么都不做(吞掉,也不让它去
//! 激活带焦点的按钮);两颗「允许」按钮用不可聚焦的 `CONFIRM_SENSE`,键盘永远按不到。
//! 键盘不漏给终端靠 app.rs 的 `Modal::AdbAsk` 进了 `modal_open`(T8)。
//! 弹窗静止,没有倒计时显示,不请求重绘(T3)。

use crate::adb_ask::{AskId, Choice};
use crate::ui::host_sshd_consent::{swallow_enter, CONFIRM_SENSE};
use std::time::Duration;

/// 请求文本超过这么多字符就截断,点「展开」看全文。
pub const TRUNCATE_AT: usize = 200;

/// 一次询问的展示数据(app.rs 从队首拷出来,egui 闭包里借不到队列)。
pub struct View<'a> {
    /// 本次渲染的是哪条询问;回答带上它,app 侧只对仍是队首的同一条生效。
    pub id: AskId,
    /// 队首刚换人时还要等多久才接受点击(None = 已就绪)。
    pub armed_in: Option<Duration>,
    pub node: &'a str,
    pub what: &'a str,
    pub summary: &'a str,
    /// 队首之后还有几条。
    pub more: usize,
}

/// 截到 `max` 个字符(按 char,不切坏汉字);返回(文本, 是否被截)。
pub fn truncate_chars(s: &str, max: usize) -> (String, bool) {
    match s.char_indices().nth(max) {
        Some((i, _)) => (format!("{}...", &s[..i]), true),
        None => (s.to_string(), false),
    }
}

/// 把控制字符与双向覆盖字符换成可见转义,免得请求文本伪造多行 / 反转显示。
pub fn sanitize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let bidi = matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}');
        if c.is_control() || bidi {
            out.push_str(&format!("\\u{{{:X}}}", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}

/// 用户做出选择时把 `Some((id, choice))` 写进 `reply`,由 app.rs 事后施加。
pub fn show(
    ctx: &egui::Context,
    v: &View,
    expanded: &mut bool,
    reply: &mut Option<(AskId, Choice)>,
) {
    // 只在防误点窗口内要一次定时唤醒;窗口过了弹窗静止(T3)。
    if let Some(d) = v.armed_in {
        ctx.request_repaint_after(d);
    }
    let armed = v.armed_in.is_none();
    // 先于任何部件吞掉回车:回车不绑定任何按钮。
    let _ = ctx.input_mut(|i| swallow_enter(&mut i.events));
    let resp = egui::Modal::new(egui::Id::new("adb_ask")).show(ctx, |ui| {
        ui.horizontal(|ui| {
            ui.heading("节点请求操作手机");
            if v.more > 0 {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(format!("还有 {} 条", v.more));
                });
            }
        });
        ui.separator();
        ui.label(format!("节点:{}", v.node));
        ui.label(v.what);
        let clean = sanitize(v.summary);
        let (short, cut) = truncate_chars(&clean, TRUNCATE_AT);
        let text = if *expanded {
            clean.as_str()
        } else {
            short.as_str()
        };
        ui.add(egui::Label::new(egui::RichText::new(text).monospace()).wrap());
        if cut && !*expanded {
            ui.label("(已截断)");
        }
        if cut
            && ui
                .small_button(if *expanded { "收起" } else { "展开" })
                .clicked()
        {
            *expanded = !*expanded;
        }
        ui.separator();
        ui.add_enabled_ui(armed, |ui| {
            ui.horizontal(|ui| {
                // 「拒绝」在左(安全默认位),也是唯一可聚焦的按钮
                if ui.button("拒绝").clicked() {
                    *reply = Some((v.id, Choice::Deny));
                }
                if ui
                    .add(egui::Button::new("允许一次").sense(CONFIRM_SENSE))
                    .clicked()
                {
                    *reply = Some((v.id, Choice::AllowOnce));
                }
                if ui
                    .add(egui::Button::new("本次连接内同类都允许").sense(CONFIRM_SENSE))
                    .clicked()
                {
                    *reply = Some((v.id, Choice::AllowSameKind));
                }
            })
        });
    });
    // 点遮罩 / Esc 都走 egui 自己的出口,一律等于拒绝。
    if resp.should_close() {
        *reply = Some((v.id, Choice::Deny));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        summary: &str,
        expanded: &mut bool,
        reply: &mut Option<(AskId, Choice)>,
    ) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let v = View {
            node: "n",
            what: "w",
            id: 7,
            armed_in: None,
            summary,
            more: 2,
        };
        let _ = ctx.run(input, |ctx| show(ctx, &v, expanded, reply));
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

    #[test]
    fn escape_denies() {
        let ctx = egui::Context::default();
        let (mut ex, mut reply) = (false, None);
        frame(&ctx, vec![], "x", &mut ex, &mut reply);
        assert_eq!(reply, None);
        frame(
            &ctx,
            vec![key(egui::Key::Escape, true), key(egui::Key::Escape, false)],
            "x",
            &mut ex,
            &mut reply,
        );
        assert_eq!(reply, Some((7, Choice::Deny)));
    }

    #[test]
    fn enter_does_nothing() {
        let ctx = egui::Context::default();
        let (mut ex, mut reply) = (false, None);
        frame(&ctx, vec![], "x", &mut ex, &mut reply);
        frame(
            &ctx,
            vec![key(egui::Key::Enter, true), key(egui::Key::Enter, false)],
            "x",
            &mut ex,
            &mut reply,
        );
        assert_eq!(reply, None, "回车不该绑定任何按钮");
    }

    /// Tab 走遍可聚焦部件,每停一处按空格和回车 —— 键盘永远不能得出任何「允许」。
    ///
    /// 自证会变红:把某颗允许钮的 `CONFIRM_SENSE` 换成默认(可聚焦)。
    #[test]
    fn the_keyboard_can_never_allow() {
        let ctx = egui::Context::default();
        let (mut ex, mut reply) = (false, None);
        for _ in 0..8 {
            frame(
                &ctx,
                vec![key(egui::Key::Tab, true), key(egui::Key::Tab, false)],
                "x",
                &mut ex,
                &mut reply,
            );
            for k in [egui::Key::Space, egui::Key::Enter] {
                frame(
                    &ctx,
                    vec![key(k, true), key(k, false)],
                    "x",
                    &mut ex,
                    &mut reply,
                );
                assert!(
                    !matches!(reply, Some((_, Choice::AllowOnce | Choice::AllowSameKind))),
                    "键盘激活了允许钮({k:?})"
                );
            }
        }
    }

    #[test]
    fn truncation_cuts_at_200_chars_and_never_splits_a_char() {
        let short = "a".repeat(200);
        assert_eq!(truncate_chars(&short, TRUNCATE_AT), (short.clone(), false));
        let long = "汉".repeat(201);
        let (t, cut) = truncate_chars(&long, TRUNCATE_AT);
        assert!(cut);
        assert_eq!(t.chars().count(), 203);
        assert!(t.ends_with("..."));
    }

    /// 长文本下弹窗画得出来,展开开关不被 Esc/回车等误改。
    #[test]
    fn a_long_summary_renders_in_both_modes() {
        let ctx = egui::Context::default();
        let long = "x".repeat(500);
        let (mut ex, mut reply) = (false, None);
        frame(&ctx, vec![], &long, &mut ex, &mut reply);
        ex = true;
        frame(&ctx, vec![], &long, &mut ex, &mut reply);
        assert!(ex);
        assert_eq!(reply, None);
    }

    #[test]
    fn control_and_bidi_characters_are_shown_as_visible_escapes() {
        let s = sanitize("a\nb\r\tc\u{202E}d\u{2066}e\u{200F}f");
        assert_eq!(s, "a\\u{A}b\\u{D}\\u{9}c\\u{202E}d\\u{2066}e\\u{200F}f");
        assert_eq!(sanitize("汉 ok"), "汉 ok");
    }
}
