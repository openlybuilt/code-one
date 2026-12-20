//! The inbox and project editor use the same project identity as the agent.
use super::*;
use crate::{appearance::kit, shell};
use rune_kit::Dialog;
use rune_theme_opencode::icons as glyph;

const PENCIL: rune::Icon = rune::Icon {
    name: "project-pencil",
    view: 16.,
    body: r#"<path d="m2.5 13.5 1-3.6 7.8-7.8a1.4 1.4 0 0 1 2 2l-7.8 7.8-3 1.6Zm7.5-10 2 2" fill="none" stroke="currentColor" stroke-linejoin="round"/>"#,
};

impl Projects {
    pub(crate) fn sidebar(&self, s: &Workspace) -> El {
        let folders = entries(&self.snapshot, "projects");
        let list = col().key("project-tree").w_full().child(
            row()
                .key("projects-header")
                .w_full()
                .center_y()
                .child(shell::section("Projects").grow(1.))
                .child(
                    shell::tool_button("New project", "new-session-folder")
                        .size(36., 36.)
                        .hover_group()
                        .child(
                            rune::icon(&glyph::PLUS, 20.)
                                .color(kit().c.icon_muted)
                                .group_color(kit().c.icon_base),
                        )
                        .disabled(self.busy)
                        .on_press_tx(Projects::begin_create),
                ),
        );
        let mut project_list = col()
            .key("project-tree-scroll")
            .w_full()
            .max_h(276.)
            .shrink()
            .min_h(0.)
            .gap(2.)
            .scroll(ScrollSpec::default());
        for project in folders {
            let Some(id) = project["id"].as_str() else {
                continue;
            };
            let name = string(project, "name");
            let expanded = self.expanded.as_deref() == Some(id);
            let target = (!expanded).then(|| id.to_owned());
            let folder = shell::inbox_action(&glyph::FOLDER, name, &format!("inbox-folder-{id}"))
                .pr(34.)
                .expanded(expanded)
                .fill(if expanded {
                    kit().c.pressed
                } else {
                    rune::Color::TRANSPARENT
                })
                .on_press_tx({
                    let row_key = format!("project-row-{id}");
                    move |s: &mut Workspace, tx| {
                        s.projects.expanded = target.clone();
                        s.project_offset = 0;
                        tx.keep_on_screen(row_key.clone());
                    }
                });
            let edit = shell::tool_button(&format!("Edit {name}"), &format!("edit-folder-{id}"))
                .size(26., 26.)
                .pin(None, Some(1.), Some(3.), None)
                .group_opacity(0., 1.)
                .child(rune::icon(&PENCIL, 15.).color(kit().c.icon_base))
                .disabled(self.busy)
                .on_press_tx({
                    let id = id.to_owned();
                    let name = name.to_owned();
                    move |s: &mut Workspace, tx| {
                        Projects::manage(s);
                        s.projects.edit(&id, &name, tx);
                    }
                });
            let mut branch = col()
                .key(format!("project-branch-{id}"))
                .w_full()
                .gap(2.)
                .fold_glide(rune::Spring::new(0.20, 0.))
                .fold_feather(4.)
                .child(
                    el().key(format!("project-row-{id}"))
                        .w_full()
                        .radius(6.)
                        .hover(kit().c.hover)
                        .hover_group()
                        .child(folder)
                        .child(edit),
                );
            if expanded {
                branch = branch.child(shell::session_list(
                    s,
                    col()
                        .key(format!("project-sessions-{id}"))
                        .w_full()
                        .pl(16.)
                        .gap(2.),
                    Some(id),
                ));
            }
            project_list = project_list.child(branch);
        }
        list.child(project_list).max_h(320.).shrink().min_h(0.)
    }
    pub(crate) fn begin_move(s: &mut Workspace, id: &str) {
        s.projects.moving = Some(id.to_owned());
        let request = s.projects.open();
        s.projects_request(request);
    }
    pub(crate) fn move_dialog(&self, s: &Workspace, overlays: &mut Vec<El>) {
        let Some(task) = self
            .moving
            .as_ref()
            .and_then(|id| s.tasks.iter().find(|t| t.id == *id))
        else {
            return;
        };
        let mut options = col().w_full().gap(6.).padding(12.);
        for (target, name) in std::iter::once((None, "Personal tasks")).chain(
            entries(&self.snapshot, "projects")
                .iter()
                .map(|p| (p["id"].as_str(), string(p, "name"))),
        ) {
            let current = task.project.as_deref() == target;
            options = options.child(
                shell::picked(
                    action(
                        self,
                        name,
                        format!("move-folder-{}", target.unwrap_or("personal")),
                        json!({"action":"projects.move_session","task":task.id,"project":target}),
                    ),
                    current,
                )
                .disabled(current || self.busy),
            );
        }
        if !self.error.is_empty() {
            options = options.child(label(&self.error).role("alert").wrap());
        }
        Dialog::new(
            "move-session-folder",
            if task.parked {
                "Choose destination project"
            } else {
                "Move session to project"
            },
        )
        .width(360.)
        .fit()
        .open(true)
        .on_close(|s: &mut Workspace| s.projects.moving = None)
        .child(
            col()
                .w_full()
                .max_h(360.)
                .scroll(ScrollSpec::default())
                .child(options),
        )
        .build(kit(), overlays);
    }
}
