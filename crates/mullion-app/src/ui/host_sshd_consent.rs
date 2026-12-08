//! F401:首次在本机启动「联动 sshd」隧道前的危险确认。按机器记,不进同步数据。
//! 不绑回车确认:这是危险操作,回车只能等于取消(与 F379 的无害确认相反)。

/// 文案。抽成常量便于测试和字形白名单(T9)检查;只用 GBK 内的字符。
pub const BODY: &str = "这条隧道会在启动时同时启动本机 sshd,停止时一并停掉。\n\n\
开着时,节点能以管理员身份在这台电脑上执行任意程序,能读出 Mullion 保存的全部密码和私钥。\n\
关闭后无法撤销已经发生的事(已读走的凭据、已装上的程序)。\n\
隧道断线自动重连时,这个权限也会自动恢复;要收回就停止隧道。";

/// 画确认框。用户做出选择时把 `Some(ok)` 写进 `reply`,由 app.rs 事后施加
/// ——egui 闭包里借不到 `&mut App`(同 `paste::show`)。
///
/// 用 `egui::Modal`:挡下层点击;键盘不漏给终端靠的是 app.rs 的
/// `Modal::HostSshdConsent` 进了 `modal_open`(T8)。
pub fn show(ctx: &egui::Context, reply: &mut Option<bool>) {
    let resp = egui::Modal::new(egui::Id::new("host_sshd_consent")).show(ctx, |ui| {
        ui.heading("允许节点在本机执行程序");
        ui.separator();
        ui.label(BODY);
        ui.separator();
        ui.horizontal(|ui| {
            // 「取消」在左(安全默认位),同 paste.rs / host_key.rs
            if ui.button("取消").clicked() {
                *reply = Some(false);
            }
            if ui.button("我了解风险,启动").clicked() {
                *reply = Some(true);
            }
        });
    });
    // 点遮罩 / Esc 都走 egui 自己的出口,一律等于取消(同 paste.rs)。
    if resp.should_close() {
        *reply = Some(false);
    }
}
