//! Human-only mode consent stays separate from model messages and action cards.
use super::*;
use rune_kit::{Button, ButtonVariant, Dialog};

pub(crate) fn dialog(s: &Workspace, root: El) -> El {
    let root = plans::dialog(s, root);
    let Some(task) = &s.permissions.confirm_unrestricted else {
        return root;
    };
    if s.editor_layout || cfg!(target_arch = "wasm32") || s.permissions.task.as_ref() != Some(task)
    {
        return root;
    }
    let task = task.clone();
    let k = crate::appearance::kit();
    let mut layers = vec![];
    Dialog::new("unrestricted-consent", "Enable Build: Unrestricted?")
        .open(true).fit().width((s.window_width - 32.).clamp(240., 480.))
        .on_close(|s: &mut Workspace| s.permissions.confirm_unrestricted = None)
        .child(col().w_full().min_w(0.).padding(20.).gap(16.)
            .child(text("The agent can read and edit files and run commands with your computer account, including outside this project.")
                .font(k.ty.body).color(k.c.text_base).w_full().wrap_anywhere())
            .child(note("Actions run automatically without individual approvals. Switch modes or restart Code: One to revoke access.")
                .w_full().wrap_anywhere())
            .child(row().w_full().gap(8.).justify_end()
                .child(Button::new("Cancel").variant(ButtonVariant::Neutral).build(k)
                    .key("unrestricted-cancel").on_press(|s: &mut Workspace| s.permissions.confirm_unrestricted = None))
                .child(Button::new("Enable Unrestricted").variant(ButtonVariant::Warning).build(k)
                    .key("unrestricted-enable").disabled(s.permissions.busy)
                    .on_press(move |s: &mut Workspace| {
                        if !s.editor_layout && s.permissions.task.as_ref() == Some(&task) {
                            s.permissions.confirm_unrestricted = None;
                            send(s, json!({"action":"tools.arm","task":task,"confirmed":true}));
                        }
                    }))))
        .build(k, &mut layers);
    root.children(layers)
}
