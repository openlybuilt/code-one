//! The backend owns the undo deadline. Each toast can only undo the session it names.
use crate::{Workspace, appearance::kit, shell::ghost};
use code_one_protocol::tasks::{Command, Reply};
use rune::{El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Dialog, Toast, ToastRegion};
#[derive(Default)]
pub(super) struct State {
    asked: Option<(String, String)>,
    pub(super) sending: bool,
    offers: Vec<Offer>,
}
struct Offer {
    id: String,
    title: String,
    token: String,
    until: f64,
    reopen: bool,
}

pub(super) fn ask(s: &mut Workspace, id: &str, tx: &mut Tx) {
    let Some(t) = s.tasks.iter().find(|t| t.id == id && !t.parked) else {
        return;
    };
    s.session_menu = None;
    s.deletion.asked = Some((t.id.clone(), t.title.clone()));
    tx.focus_when_shown("delete-session-cancel", true);
}
fn confirm(s: &mut Workspace) {
    let Some((id, _)) = &s.deletion.asked else {
        return;
    };
    if s.deletion.sending || !s.connected || dirty(s, id) {
        return;
    }
    s.deletion.sending = true;
    s.send_command(
        Command::DeleteSession {
            id: id.clone(),
            token: uuid::Uuid::new_v4().to_string(),
        },
        false,
    );
}
fn dirty(s: &Workspace, id: &str) -> bool {
    s.current.as_ref().is_some_and(|c| {
        c.task.id == id && (s.draft_dirty() || crate::pictures::uploading_for(s, id))
    })
}
fn cancel(s: &mut Workspace) {
    if !s.deletion.sending {
        s.deletion.asked = None;
    }
}
pub(super) fn receive(s: &mut Workspace, cmd: &Command, result: Result<Reply, String>) {
    s.deletion.sending = false;
    match (cmd, result) {
        (Command::DeleteSession { id, token }, Ok(Reply::DeleteWindow { remaining_ms })) => {
            let title = s
                .deletion
                .asked
                .take()
                .map(|(_, t)| t)
                .unwrap_or_else(|| "Session".into());
            let reopen = s.current.as_ref().is_some_and(|c| c.task.id == *id);
            s.tasks.retain(|t| t.id != *id);
            if reopen {
                s.close_task();
            }
            s.deletion.offers.push(Offer {
                id: id.clone(),
                title,
                token: token.clone(),
                until: s.now + remaining_ms as f64 / 1000.,
                reopen,
            });
        }
        (Command::UndoDeleteSession { id, token }, Ok(Reply::Saved)) => {
            let reopen = s
                .deletion
                .offers
                .iter()
                .any(|o| o.token == *token && o.reopen);
            s.deletion.offers.retain(|o| o.token != *token);
            if reopen
                && s.current.is_none()
                && s.navigation.is_none()
                && s.settings.is_none()
                && s.activity.is_none()
                && s.wire().is_empty()
            {
                s.navigate(Some(id.clone()));
            }
        }
        (_, Err(e)) => {
            s.deletion.asked = None;
            s.status = e.into();
        }
        _ => {}
    }
    s.request(Command::List { archived: false });
}
pub(super) fn tick(s: &mut Workspace, tx: &mut Tx) -> bool {
    let before = s.deletion.offers.len();
    s.deletion.offers.retain(|o| s.now < o.until);
    if let Some(o) = s.deletion.offers.first() {
        tx.wake_at(o.until);
    }
    before != s.deletion.offers.len()
}
pub(super) fn layer(s: &Workspace, overlays: &mut Vec<El>) {
    if !s.deletion.offers.is_empty() {
        let mut region = ToastRegion::new();
        for o in &s.deletion.offers {
            let (id, token) = (o.id.clone(), o.token.clone());
            region = region.toast(
                Toast::new(format!("session-deleted-{token}"), "Session deleted")
                    .description(&o.title)
                    .action(kit(), "Undo", true, move |s: &mut Workspace, _| {
                        if !s.deletion.sending {
                            s.deletion.sending = true;
                            s.send_command(
                                Command::UndoDeleteSession {
                                    id: id.clone(),
                                    token: token.clone(),
                                },
                                false,
                            );
                        }
                    })
                    .build(kit()),
            );
        }
        overlays.push(region.build(kit()));
    }
    let Some((id, title)) = &s.deletion.asked else {
        return;
    };
    let mut body = col().w_full().padding(16.).gap(12.).child(
        text(format!("Delete session “{title}”?"))
            .color(kit().c.text_base)
            .wrap()
            .w_full(),
    );
    if dirty(s, id) {
        body = body.child(
            text("Save or resolve your draft before deleting this session.")
                .color(kit().c.text_muted)
                .wrap()
                .w_full(),
        );
    }
    let actions = row()
        .w_full()
        .justify_end()
        .gap(8.)
        .child(
            ghost("Cancel", "delete-session-cancel")
                .disabled(s.deletion.sending)
                .on_press(cancel),
        )
        .child(
            Button::new("Delete session")
                .variant(ButtonVariant::Danger)
                .label_with(|font, _| {
                    text("Delete session")
                        .font(font)
                        .color(crate::appearance::color("state-fg-danger"))
                })
                .build(kit())
                .key("delete-session-confirm")
                .fill(crate::appearance::color("state-bg-danger"))
                .border(1., crate::appearance::color("state-border-danger"))
                .disabled(!s.connected || s.deletion.sending || dirty(s, id))
                .on_press(confirm),
        );
    Dialog::new("delete-active-session", "Delete session")
        .width(400.)
        .fit()
        .open(true)
        .on_close(cancel)
        .child(body.child(actions))
        .build(kit(), overlays);
}
