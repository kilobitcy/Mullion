//! 凭据模式的左栏(F74)。
//!
//! 与会话列表**不共用**渲染:凭据没有分组、没有图标、没有连接状态,
//! 套三档密度那套只会把「一行说清一份身份」复杂化(同隧道档 D11)。

use egui::Ui;
use mullion_store::{AuthKind, CredentialId, CredentialRecord, SessionRecord};

use crate::theme::{self, Theme};
use crate::ui::annotate;

use super::UiState;

/// 「+ 新建凭据」按钮的显式 id。理由同 `tunnel_list::new_button_id()` ——
/// 守护测试要用 `Context::read_response` 读回真实矩形。
pub(crate) fn new_button_id() -> egui::Id {
    egui::Id::new("mullion_credential_new_button")
}

/// 一行的副标题:`ops · 密码`。
pub(crate) fn row_subtitle(rec: &CredentialRecord) -> String {
    let kind = match rec.kind {
        AuthKind::Password => "密码",
        AuthKind::PublicKey { .. } => "公钥",
    };
    format!("{} · {}", rec.user, kind)
}

/// 一行的第三行:有多少条会话在用。**没人用时写「未被引用」而不是留空** ——
/// 空白读起来像「还没算出来」,而「有没有人在用」正是删之前要知道的事。
pub(crate) fn usage_label(id: CredentialId, sessions: &[SessionRecord]) -> String {
    let n = usage_count(id, sessions);
    if n == 0 {
        "未被引用".to_string()
    } else {
        format!("{n} 个会话在用")
    }
}

/// 引用这份凭据的会话条数。
pub(crate) fn usage_count(id: CredentialId, sessions: &[SessionRecord]) -> usize {
    sessions
        .iter()
        .filter(|s| s.auth.credential_id() == Some(id))
        .count()
}

/// 稳定顺序:按 `CredentialId` 升序。存储顺序会随增删漂移,直接拿来渲染
/// 会让列表在用户眼皮底下重排(同 `tunnel_list::visible_order`)。
pub(crate) fn visible_order(credentials: &[CredentialRecord]) -> Vec<CredentialId> {
    let mut ids: Vec<CredentialId> = credentials.iter().map(|c| c.id).collect();
    ids.sort();
    ids
}

pub(super) fn show(
    ui: &mut Ui,
    t: &Theme,
    ui_state: &mut UiState,
    credentials: &[CredentialRecord],
    sessions: &[SessionRecord],
) {
    // 底部「+ 新建」先占位,理由同 `tunnel_list::show` —— 面板先分配高度,
    // 下面的 `ScrollArea` 才吃得到真实剩余高度。
    egui::TopBottomPanel::bottom(ui.id().with("credential_list_bottom"))
        .frame(egui::Frame::none())
        .show_separator_line(false)
        .show_inside(ui, |ui| {
            ui.separator();
            ui.horizontal(|ui| {
                let b = new_button(ui);
                annotate::mark(ui.ctx(), "会话管理器/左栏/新建凭据按钮", b.rect);
                if b.clicked() {
                    ui_state.credential_editor_id = None;
                    let fresh = super::CredentialEditorBuffer::default();
                    ui_state.credential_editor_baseline = Some(fresh.clone());
                    ui_state.credential_editor = Some(fresh);
                }
            });
        });

    if credentials.is_empty() {
        ui.add_space(crate::ui::metrics::SP_XS);
        ui.colored_label(theme::c32(t.fg_dimmer), "还没有共享凭据");
        ui.colored_label(
            theme::c32(t.fg_dimmer),
            "一份凭据可被多条会话引用,换密钥只改一处。",
        );
        return;
    }

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let mut first = true;
            for id in visible_order(credentials) {
                let Some(rec) = credentials.iter().find(|c| c.id == id) else {
                    continue;
                };
                // F416:条目之间画分割线(同隧道 F385),否则三行一条分不清归属。
                if !first {
                    ui.separator();
                }
                first = false;
                row(ui, t, ui_state, rec, sessions);
            }
        });
}

/// F416:一份凭据 = 一块整体可点的区域,三行分层(版式照隧道 F385):
/// ① 圆点 + 名称(强调色、大一号);② `用户 · 认证方式`(正文色);③ 引用数(小字、暗)。
///
/// 圆点实心 = 有会话在用,空心 = 未被引用 —— 删之前最要紧的那件事一眼可见。
/// 块内文字一律 `selectable(false)`,理由同 `tunnel_list::row`。
fn row(
    ui: &mut Ui,
    t: &Theme,
    ui_state: &mut UiState,
    rec: &CredentialRecord,
    sessions: &[SessionRecord],
) {
    let selected = ui_state.credential_editor_id == Some(rec.id);
    let in_use = usage_count(rec.id, sessions) > 0;

    // 背景先占位,等整块画完、知道矩形和悬停态再填。
    let bg = ui.painter().add(egui::Shape::Noop);
    let block = ui.scope_builder(
        egui::UiBuilder::new()
            .id_salt(("mullion_credential_row", rec.id.0))
            .sense(egui::Sense::click()),
        |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let line_h = ui.text_style_height(&egui::TextStyle::Body);
            ui.horizontal(|ui| {
                let (dot, _) =
                    ui.allocate_exact_size(egui::vec2(10.0, line_h), egui::Sense::hover());
                let c = dot.center();
                if in_use {
                    ui.painter().circle_filled(c, 4.0, theme::c32(t.accent));
                } else {
                    ui.painter().circle_stroke(
                        c,
                        3.5,
                        egui::Stroke::new(1.2, theme::c32(t.fg_dimmer)),
                    );
                }
                let name_size = ui
                    .style()
                    .text_styles
                    .get(&egui::TextStyle::Body)
                    .map_or(14.0, |f| f.size)
                    + 1.0;
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&rec.name)
                            .size(name_size)
                            .color(theme::c32(t.fg_strong)),
                    )
                    .truncate()
                    .selectable(false),
                );
            });
            ui.add(
                egui::Label::new(egui::RichText::new(row_subtitle(rec)).color(theme::c32(t.fg)))
                    .truncate()
                    .selectable(false),
            );
            ui.add(
                egui::Label::new(
                    egui::RichText::new(usage_label(rec.id, sessions))
                        .small()
                        .color(theme::c32(t.fg_dimmer)),
                )
                .truncate()
                .selectable(false),
            );
        },
    );
    let resp = block.response;
    if resp.clicked() {
        ui_state.credential_editor_id = Some(rec.id);
        let buf = super::CredentialEditorBuffer::from_record(rec);
        ui_state.credential_editor_baseline = Some(buf.clone());
        ui_state.credential_editor = Some(buf);
    }
    let fill = if selected {
        Some(ui.visuals().selection.bg_fill)
    } else if resp.hovered() {
        Some(ui.visuals().widgets.hovered.weak_bg_fill)
    } else {
        None
    };
    if let Some(fill) = fill {
        ui.painter().set(
            bg,
            egui::Shape::rect_filled(resp.rect.expand(2.0), 3.0, fill),
        );
    }
}

/// 手绘「+ 新建」,挂显式 id。做法照抄 `tunnel_list::new_button`。
fn new_button(ui: &mut Ui) -> egui::Response {
    let galley = egui::WidgetText::from("+ 新建凭据").into_galley(
        ui,
        None,
        ui.available_width(),
        egui::TextStyle::Button,
    );
    let padding = ui.spacing().button_padding;
    let size = galley.size() + padding * 2.0;
    let (_auto_id, rect) = ui.allocate_space(size);
    let resp = ui.interact(rect, new_button_id(), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&resp);
        ui.painter().rect(
            rect.expand(visuals.expansion),
            visuals.rounding,
            visuals.weak_bg_fill,
            visuals.bg_stroke,
        );
        let text_pos = ui
            .layout()
            .align_size_within_rect(galley.size(), rect.shrink2(padding))
            .min;
        ui.painter().galley(text_pos, galley, visuals.text_color());
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use mullion_store::{Auth, Connection, Identity, NetworkPrefs, Protocol, SessionId};

    fn cred(id: u64, name: &str, user: &str, kind: AuthKind) -> CredentialRecord {
        CredentialRecord {
            id: CredentialId(id),
            name: name.into(),
            user: user.into(),
            kind,
        }
    }

    fn session(id: u64, auth: Auth) -> SessionRecord {
        SessionRecord {
            id: SessionId(id),
            modified_at: "t".into(),
            identity: Identity {
                name: format!("s{id}"),
                note: String::new(),
                group_id: None,
                tags: Vec::new(),
            },
            connection: Connection {
                host: "h".into(),
                port: 22,
                protocol: Protocol::Ssh,
            },
            auth,
            terminal: Default::default(),
            appearance: Default::default(),
            network: NetworkPrefs::default(),
            automation: Default::default(),
            sftp: Default::default(),
            last_connected_at: None,
            route_label: None,
            routes: Vec::new(),
        }
    }

    /// 一行要同时说清「是谁」和「什么认证方式」:凭据名是用户自己起的,
    /// 「运维号」这种名字光看名字分不出是 root 还是 ops、密码还是公钥。
    #[test]
    fn a_row_shows_both_the_user_and_the_auth_kind() {
        assert_eq!(
            row_subtitle(&cred(1, "运维号", "ops", AuthKind::Password)),
            "ops · 密码"
        );
        assert_eq!(
            row_subtitle(&cred(
                2,
                "部署号",
                "root",
                AuthKind::PublicKey {
                    has_passphrase: true
                }
            )),
            "root · 公钥"
        );
    }

    /// 「几个会话在用」是删之前唯一要知道的事,不能只数会话总数。
    #[test]
    fn the_usage_label_counts_only_the_sessions_referencing_this_credential() {
        let sessions = vec![
            session(1, Auth::Ref(CredentialId(7))),
            session(2, Auth::Ref(CredentialId(7))),
            session(3, Auth::Ref(CredentialId(8))),
            session(4, Auth::inline("ops", AuthKind::Password)),
        ];
        assert_eq!(usage_label(CredentialId(7), &sessions), "2 个会话在用");
        assert_eq!(usage_label(CredentialId(8), &sessions), "1 个会话在用");
        assert_eq!(usage_label(CredentialId(9), &sessions), "未被引用");
    }

    /// 顺序按 id 升序,不跟存储顺序走 —— 否则改一份凭据、列表整个重排。
    #[test]
    fn rows_are_ordered_by_id_not_by_storage_order() {
        let creds = vec![
            cred(3, "c", "u", AuthKind::Password),
            cred(1, "a", "u", AuthKind::Password),
            cred(2, "b", "u", AuthKind::Password),
        ];
        assert_eq!(
            visible_order(&creds),
            vec![CredentialId(1), CredentialId(2), CredentialId(3)]
        );
    }

    fn render(
        ctx: &egui::Context,
        ui_state: &mut UiState,
        creds: &[CredentialRecord],
        sessions: &[SessionRecord],
        input: egui::RawInput,
    ) -> egui::FullOutput {
        let t = crate::theme::MULLION_DARK;
        ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                show(ui, &t, ui_state, creds, sessions);
            });
        })
    }

    /// 预热一帧再取第二帧的形状(首帧布局未定)。
    fn settled(creds: &[CredentialRecord], sessions: &[SessionRecord]) -> egui::FullOutput {
        let ctx = egui::Context::default();
        let mut s = UiState::default();
        let _ = render(&ctx, &mut s, creds, sessions, egui::RawInput::default());
        render(&ctx, &mut s, creds, sessions, egui::RawInput::default())
    }

    fn walk_shapes(shapes: &[egui::epaint::ClippedShape]) -> Vec<&egui::Shape> {
        fn walk<'a>(s: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, out)),
                other => out.push(other),
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|cs| walk(&cs.shape, &mut out));
        out
    }

    fn count_hlines(shapes: &[egui::epaint::ClippedShape]) -> usize {
        walk_shapes(shapes)
            .into_iter()
            .filter(|s| {
                matches!(s, egui::Shape::LineSegment { points, .. } if points[0].y == points[1].y)
            })
            .count()
    }

    fn find_text_pos(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<egui::Pos2> {
        walk_shapes(shapes).into_iter().find_map(|s| match s {
            egui::Shape::Text(t) if t.galley.job.text.contains(needle) => Some(t.pos),
            _ => None,
        })
    }

    /// F416:条目之间有分割线 —— N 份凭据比 1 份多出 N-1 根横线。
    ///
    /// 自证会变红:删掉 `show` 循环里的 `ui.separator()`。
    #[test]
    fn credential_entries_are_separated_by_a_line_between_each_pair() {
        let one = vec![cred(1, "a", "u", AuthKind::Password)];
        let three = vec![
            cred(1, "a", "u", AuthKind::Password),
            cred(2, "b", "u", AuthKind::Password),
            cred(3, "c", "u", AuthKind::Password),
        ];
        let lines = |list: &[CredentialRecord]| count_hlines(&settled(list, &[]).shapes);
        assert_eq!(lines(&three), lines(&one) + 2);
    }

    /// F416:点在整条任意位置都选中 —— 这里点第三行「未被引用」,改版前它是
    /// 一句不可点的灰字。
    ///
    /// 自证会变红:去掉 `UiBuilder` 上的 `.sense(egui::Sense::click())`,或去掉第三行的
    /// `selectable(false)`(可划选的 Label 吞点击)。
    #[test]
    fn clicking_anywhere_on_the_credential_row_opens_its_editor() {
        let creds = vec![cred(5, "row-click-target", "ops", AuthKind::Password)];
        let ctx = egui::Context::default();
        let mut s = UiState::default();
        let _ = render(&ctx, &mut s, &creds, &[], egui::RawInput::default());
        let out = render(&ctx, &mut s, &creds, &[], egui::RawInput::default());
        let p = find_text_pos(&out.shapes, "未被引用").expect("第三行应该画出来了");
        let p = egui::pos2(p.x + 4.0, p.y + 4.0);
        let click = |pressed| egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        let _ = render(
            &ctx,
            &mut s,
            &creds,
            &[],
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(p), click(true), click(false)],
                ..Default::default()
            },
        );
        assert_eq!(s.credential_editor_id, Some(CredentialId(5)));
        assert!(s.credential_editor.is_some());
    }

    /// F416:名称是视觉重点 —— 用 `fg_strong` 且比正文大一号;副标题用正文色,
    /// 引用数用暗色。三层颜色不能塌成一种(改版前三行全是同一个暗灰)。
    ///
    /// 自证会变红:把名称的 `.color(fg_strong)` 换成 `fg_dimmer`,或去掉 `+ 1.0`。
    #[test]
    fn the_name_is_the_visual_anchor_of_a_credential_row() {
        let t = crate::theme::MULLION_DARK;
        let out = settled(&[cred(1, "anchor-name", "ops", AuthKind::Password)], &[]);
        let style_of = |needle: &str| {
            walk_shapes(&out.shapes)
                .into_iter()
                .find_map(|s| match s {
                    egui::Shape::Text(x) if x.galley.job.text.contains(needle) => {
                        let f = &x.galley.job.sections[0].format;
                        Some((f.color, f.font_id.size))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("没画出 {needle}"))
        };
        let (name_c, name_sz) = style_of("anchor-name");
        let (sub_c, sub_sz) = style_of("ops · 密码");
        let (use_c, _) = style_of("未被引用");
        assert_eq!(name_c, theme::c32(t.fg_strong));
        assert_eq!(sub_c, theme::c32(t.fg));
        assert_eq!(use_c, theme::c32(t.fg_dimmer));
        assert!(name_sz > sub_sz, "名称应比正文大: {name_sz} vs {sub_sz}");
    }

    /// F416:圆点实心 = 有会话在用,空心 = 未被引用。
    ///
    /// 自证会变红:把 `in_use` 恒设为 `false`(或 `true`)。
    #[test]
    fn the_dot_is_filled_only_when_some_session_uses_the_credential() {
        let filled_dots = |sessions: &[SessionRecord]| {
            let out = settled(&[cred(7, "c", "u", AuthKind::Password)], sessions);
            walk_shapes(&out.shapes)
                .into_iter()
                .filter_map(|s| match s {
                    egui::Shape::Circle(c) => Some(c.fill != egui::Color32::TRANSPARENT),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(filled_dots(&[]), vec![false]);
        assert_eq!(
            filled_dots(&[session(1, Auth::Ref(CredentialId(7)))]),
            vec![true]
        );
    }
}
