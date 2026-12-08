//! F402:首次对某个节点开启 Windows 连接前的危险确认。
//! 键盘隔离与 F401 同一套(回车 = 取消、确认钮不可聚焦),直接复用其实现。

use crate::ui::host_sshd_consent::{swallow_enter, CONFIRM_SENSE};

/// `subject`:「节点:名称(user@host:port)」,由调用方拼好。
/// 用户做出选择时把 `Some(ok)` 写进 `reply`,由 app.rs 事后施加
/// ——egui 闭包里借不到 `&mut App`。
///
/// 用 `egui::Modal`:键盘不漏给终端靠的是 app.rs 的
/// `Modal::WinLinkConfirm` 进了 `modal_open`(T8)。
pub fn show(ctx: &egui::Context, subject: &str, reply: &mut Option<bool>) {
    // 先于任何部件吞掉回车:回车 = 取消,也不让它去激活带焦点的按钮。
    if ctx.input_mut(|i| swallow_enter(&mut i.events)) {
        *reply = Some(false);
    }
    let resp = egui::Modal::new(egui::Id::new("win_link_confirm")).show(ctx, |ui| {
        ui.heading("允许节点操作这台 Windows");
        ui.separator();
        ui.label(subject);
        ui.separator();
        ui.label(crate::win_consent::BODY);
        ui.separator();
        ui.horizontal(|ui| {
            // 「取消」在左(安全默认位)
            if ui.button("取消").clicked() {
                *reply = Some(false);
            }
            if ui
                .add(egui::Button::new("我了解风险,开启").sense(CONFIRM_SENSE))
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

    fn frame(ctx: &egui::Context, events: Vec<egui::Event>, reply: &mut Option<bool>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| show(ctx, "节点:x", reply));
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

    /// 回车只等于取消。
    #[test]
    fn enter_cancels_the_dangerous_confirm() {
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
    }

    /// Tab 走遍所有可聚焦部件,每停一处按空格和回车 —— 确认按钮永远不能被键盘激活。
    ///
    /// 自证会变红:把 `CONFIRM_SENSE` 换成 `Sense::click()`(可聚焦)。
    #[test]
    fn the_keyboard_can_never_press_the_confirm_button() {
        let ctx = egui::Context::default();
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
                assert_ne!(reply, Some(true), "键盘激活了确认按钮({k:?})");
            }
        }
    }

    /// 剥掉行注释:源码切片守护必须剥注释,否则判据会命中注释文字。
    fn strip_comments(s: &str) -> String {
        s.lines()
            .map(|l| l.split("//").next().unwrap_or(l))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// 本模块用的就是 `host_sshd_consent::CONFIRM_SENSE`,没有自己另写一份可聚焦的。
    #[test]
    fn the_confirm_button_uses_the_shared_unfocusable_sense() {
        let src = include_str!("win_link_confirm.rs");
        let prod = src
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("测试模块分界变了,这条测试的锚点失效了");
        assert!(prod.len() < src.len(), "没能切掉测试模块");
        let flat: String = strip_comments(prod)
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        assert!(
            flat.contains("sense(CONFIRM_SENSE)).clicked()"),
            "确认钮不再用共享的 CONFIRM_SENSE"
        );
        assert!(!flat.contains("focusable"), "本模块自己定义了 Sense");
    }
}
