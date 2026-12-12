//! Blocking dialogs for errors that require the user to repair a local grant.
use crate::Workspace;
use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant, Dialog};

pub(crate) fn dialog(s: &Workspace, root: El) -> El {
    let Some(message) = &s.blocking_error else {
        return root;
    };
    let kit = crate::appearance::kit();
    let mut layers = Vec::new();
    Dialog::new("project-folder-changed", "Project folder changed")
        .open(true)
        .fit()
        .width((s.window_width - 32.).clamp(280., 520.))
        .on_close(|s: &mut Workspace| s.blocking_error = None)
        .child(
            col()
                .w_full()
                .min_w(0.)
                .padding(20.)
                .gap(18.)
                .child(
                    text(message.clone())
                        .w_full()
                        .wrap_anywhere()
                        .color(kit.c.text_base),
                )
                .child(
                    row().w_full().justify_end().child(
                        Button::new("Okay")
                            .variant(ButtonVariant::Submit)
                            .build(kit)
                            .key("project-folder-changed-dismiss")
                            .on_press(|s: &mut Workspace| s.blocking_error = None),
                    ),
                ),
        )
        .build(kit, &mut layers);
    root.children(layers)
}
