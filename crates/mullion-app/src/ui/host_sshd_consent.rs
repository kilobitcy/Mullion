//! F401:首次在本机启动「联动 sshd」隧道前的危险确认。按机器记,不进同步数据。
//! 不绑回车确认:这是危险操作,回车只能等于取消(与 F379 的无害确认相反)。

use mullion_store::{SessionRecord, TunnelId, TunnelRecord};

use crate::ui::session_manager::tunnel_list;

/// 文案。抽成常量便于测试和字形白名单(T9)检查;只用 GBK 内的字符。
pub const BODY: &str = "这条隧道会在启动时同时启动本机 sshd,停止时一并停掉。\n\n\
开着时,节点能以管理员身份在这台电脑上执行任意程序,能读出 Mullion 保存的全部密码和私钥。\n\
关闭后无法撤销已经发生的事(已读走的凭据、已装上的程序)。\n\
隧道断线自动重连时,这个权限也会自动恢复;要收回就停止隧道。";

/// 「这次确认的是哪条隧道」。确认只问一次,所以这一次必须说清对象:
/// 名称/转发串 + 所属会话(节点就是那台会话)。纯函数,可单测。
pub fn subject(id: TunnelId, tunnels: &[TunnelRecord], sessions: &[SessionRecord]) -> String {
    let Some(rec) = tunnels.iter().find(|t| t.id == id) else {
        return "隧道:(已不存在)".into();
    };
    let title = tunnel_list::row_title(rec);
    let forward = tunnel_list::forward_summary(rec);
    let what = if title == forward {
        title
    } else {
        format!("{title}({forward})")
    };
    let node = sessions
        .iter()
        .find(|s| s.id == rec.session_id)
        .map_or("(会话已删除)", |s| s.identity.name.as_str());
    format!("隧道:{what}\n节点(所属会话):{node}")
}

/// 吞掉这一帧所有的回车(含小键盘回车:egui-winit 把 `NumpadEnter` 也映射成
/// `Key::Enter`)。返回有没有按过回车 —— 按过就等于取消。
///
/// 吞掉而不是只读:否则带焦点的按钮会把回车当激活键(egui `Context::interact`
/// 里 `Space || Enter` → `fake_primary_click`)。
pub(crate) fn swallow_enter(events: &mut Vec<egui::Event>) -> bool {
    let mut pressed = false;
    events.retain(|e| match e {
        egui::Event::Key {
            key: egui::Key::Enter,
            pressed: p,
            ..
        } => {
            pressed |= *p;
            false
        }
        _ => true,
    });
    pressed
}

/// 「我了解风险,启动」按钮的感知:只认鼠标点击,**不可获得键盘焦点**。
/// 可聚焦的话 Tab 移过去再按空格/回车就能激活(egui 0.30 `Context::interact`:
/// `sense.click && has_focus && (Space || Enter)`)。
pub(crate) const CONFIRM_SENSE: egui::Sense = egui::Sense {
    click: true,
    drag: false,
    focusable: false,
};

/// 画确认框。用户做出选择时把 `Some(ok)` 写进 `reply`,由 app.rs 事后施加
/// ——egui 闭包里借不到 `&mut App`(同 `paste::show`)。
///
/// 用 `egui::Modal`:挡下层点击;键盘不漏给终端靠的是 app.rs 的
/// `Modal::HostSshdConsent` 进了 `modal_open`(T8)。
pub fn show(ctx: &egui::Context, subject: &str, reply: &mut Option<bool>) {
    // 先于任何部件吞掉回车:回车 = 取消,也不让它去激活带焦点的按钮。
    if ctx.input_mut(|i| swallow_enter(&mut i.events)) {
        *reply = Some(false);
    }
    let resp = egui::Modal::new(egui::Id::new("host_sshd_consent")).show(ctx, |ui| {
        ui.heading("允许节点在本机执行程序");
        ui.separator();
        ui.label(subject);
        ui.separator();
        ui.label(BODY);
        ui.separator();
        ui.horizontal(|ui| {
            // 「取消」在左(安全默认位),同 paste.rs / host_key.rs
            if ui.button("取消").clicked() {
                *reply = Some(false);
            }
            if ui
                .add(egui::Button::new("我了解风险,启动").sense(CONFIRM_SENSE))
                .clicked()
            {
                *reply = Some(true);
            }
        });
    });
    // 点遮罩 / Esc 都走 egui 自己的出口,一律等于取消(同 paste.rs)。
    if resp.should_close() {
        *reply = Some(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mullion_store::{SessionId, TunnelKind};

    fn frame(ctx: &egui::Context, events: Vec<egui::Event>, reply: &mut Option<bool>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| show(ctx, "隧道:x", reply));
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

    /// 计划偏差 2:回车只等于取消。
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

    /// Tab 走遍所有可聚焦部件,每停一处按空格和回车 —— 确认按钮永远不能被
    /// 键盘激活。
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

    /// 自证这套无头帧确实能让键盘激活**可聚焦**的按钮 —— 否则上一条是恒绿。
    #[test]
    fn the_headless_harness_can_press_a_focusable_button_by_keyboard() {
        let ctx = egui::Context::default();
        let mut hit = false;
        for _ in 0..4 {
            for ev in [
                vec![key(egui::Key::Tab, true), key(egui::Key::Tab, false)],
                vec![],
                vec![key(egui::Key::Space, true), key(egui::Key::Space, false)],
            ] {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 300.0),
                    )),
                    events: ev,
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if ui.button("b").clicked() {
                            hit = true;
                        }
                    });
                });
            }
        }
        assert!(hit, "无头帧里键盘按不动可聚焦按钮 —— 上一条守护是恒绿的");
    }

    #[test]
    fn swallow_enter_removes_every_enter_and_keeps_the_rest() {
        let mut ev = vec![
            key(egui::Key::Enter, true),
            key(egui::Key::A, true),
            key(egui::Key::Enter, false),
        ];
        assert!(swallow_enter(&mut ev));
        assert_eq!(ev.len(), 1);
        let mut ev = vec![key(egui::Key::A, true)];
        assert!(!swallow_enter(&mut ev));
        assert_eq!(ev.len(), 1);
    }

    /// L1:确认框要说清是哪条隧道、哪台节点。
    #[test]
    fn the_subject_names_the_tunnel_and_its_session() {
        let rec = TunnelRecord {
            id: TunnelId(3),
            session_id: SessionId(9),
            listen_port: 2222,
            name: "回连".into(),
            note: String::new(),
            autostart: false,
            kind: TunnelKind::Remote {
                target_host: "127.0.0.1".into(),
                target_port: 22,
                expose: false,
                link_host_sshd: true,
            },
        };
        let s = subject(TunnelId(3), std::slice::from_ref(&rec), &[]);
        assert!(s.contains("回连") && s.contains("2222"), "{s}");
        assert!(s.contains("会话已删除"), "{s}");
        assert!(subject(TunnelId(4), &[rec], &[]).contains("已不存在"));
    }
}
