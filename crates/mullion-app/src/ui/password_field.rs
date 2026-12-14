//! 密码输入框 + 右侧「眼睛」开关:点一下在遮住/明文之间切换。
//!
//! 调用方照常写 `TextEdit::singleline(..).password(true)`(打码仍是调用点
//! 自己声明的,源码切片守护认的就是这个字面量),这里只在显示明文时把它
//! 改回 `password(false)`。明文状态存在 egui 的 temp memory 里,**不进草稿、
//! 不落盘**:窗口关掉再开又回到遮住。

use egui::{Response, TextEdit, Ui};

use super::icon::{self, Glyph};

/// 同 [`add`],但整体按 `enabled` 置灰(云端分节的门控按「是否 add_enabled」做源码守护,
/// 函数名里的 `add_enabled` 就是给它认的)。
pub fn add_enabled(ui: &mut Ui, enabled: bool, edit: TextEdit<'_>, width: f32) -> Response {
    ui.add_enabled_ui(enabled, |ui| add(ui, edit, width)).inner
}

/// 画一个带眼睛按钮的密码框。`width` 是**整体**宽度(输入框 + 按钮),
/// 这样换成它之后行宽不变,不会把右侧顶出面板。返回输入框的 `Response`。
pub fn add(ui: &mut Ui, edit: TextEdit<'_>, width: f32) -> Response {
    let id = ui.auto_id_with("password_eye");
    let show = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let btn = ui.spacing().interact_size.y;
    let edit_w =
        (width - btn - ui.spacing().item_spacing.x - crate::ui::metrics::TEXT_EDIT_MARGIN_X)
            .max(btn);
    ui.horizontal(|ui| {
        let resp = ui.add(edit.password(!show).desired_width(edit_w));
        let (glyph, tip) = if show {
            (Glyph::EyeOff, "隐藏密码")
        } else {
            (Glyph::Eye, "显示密码")
        };
        if icon::icon_button(ui, glyph, true, tip) {
            ui.data_mut(|d| d.insert_temp(id, !show));
        }
        resp
    })
    .inner
}
