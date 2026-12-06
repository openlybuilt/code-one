use super::*;
impl Management {
    pub(super) fn skills_view(&self) -> El {
        let mut view = col().gap(10.).w_full();
        let mut registration = card()
            .child(title("Register a skill"))
            .child(field(
                &self.name,
                "skill-name",
                "Name",
                "review-notes",
                self.busy,
                |m| &mut m.name,
            ))
            .child(label("Choose SKILL.md or the folder containing it."))
            .child(
                row()
                    .gap(8.)
                    .child(
                        button("Choose file…", "skill-pick-file")
                            .disabled(self.busy)
                            .on_press_tx(|s: &mut Workspace, tx| pick(s, tx, false)),
                    )
                    .child(
                        button("Choose folder…", "skill-pick-folder")
                            .disabled(self.busy)
                            .on_press_tx(|s: &mut Workspace, tx| pick(s, tx, true)),
                    ),
            );
        if !self.path.text.is_empty() {
            registration = registration.child(label(&self.path.text).w_full());
        }
        view=view.child(registration
            .child(button("Register skill","skill-register")
                .disabled(self.busy || self.name.text.trim().is_empty() || self.path.text.trim().is_empty())
                .on_press(|s:&mut Workspace|send(s,json!({"action":"skills.register","name":s.management.name.text.trim(),"path":s.management.path.text.trim()})))));
        let selected = items(&self.snapshot, "selected");
        let skills = items(&self.snapshot, "skills");
        if skills.is_empty() && !self.snapshot.is_null() {
            view = view.child(label("No registered skills."));
        }
        for skill in skills {
            let name = string(skill, "name").to_owned();
            let mut actions = row().gap(6.).center_y();
            if self.project.is_some() {
                let enabled = selected.iter().any(|s| s.as_str() == Some(&name));
                let n = name.clone();
                actions = actions.child(
                    button(
                        if enabled {
                            "Disable for project"
                        } else {
                            "Enable for project"
                        },
                        &format!("skill-project-{name}"),
                    )
                    .disabled(self.busy)
                    .on_press(move |s: &mut Workspace| {
                        send(
                            s,
                            json!({"action":"skills.project","name":n,"enabled":!enabled}),
                        )
                    }),
                );
            }
            actions = actions.child(confirm_action(
                self,
                &name,
                "Unregister",
                "Confirm unregister",
                json!({"action":"skills.unregister","name":name}),
            ));
            view = view.child(
                card()
                    .child(title(format!("${{{name}}}")))
                    .child(label(string(skill, "path")))
                    .child(actions),
            );
        }
        view
    }
}

fn pick(s: &mut Workspace, tx: &mut rune::Tx, folder: bool) {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = tx;
        send(
            s,
            json!({"action":if folder {"skills.pick_folder"} else {"skills.pick_file"}}),
        );
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if s.management.busy {
            return;
        }
        s.management.busy = true;
        s.management.error.clear();
        let project = s.management.project.clone();
        let answer = move |s: &mut Workspace,
                           picked: Result<Option<std::path::PathBuf>, rune::FileDialogError>,
                           _: &mut rune::Tx| {
            if s.management.page != Page::Skills || s.management.project != project {
                return;
            }
            s.management.busy = false;
            match picked {
                Ok(Some(path)) => send(s, json!({"action":"skills.inspect","path":path})),
                Ok(None) => (),
                Err(e) => s.management.error = e.to_string(),
            }
        };
        let options = rune::FileDialogOptions {
            title: if folder {
                "Choose a skill folder"
            } else {
                "Choose SKILL.md"
            }
            .into(),
            ..Default::default()
        };
        if folder {
            tx.open_folder(options, answer);
        } else {
            tx.open_file(options.filter("Skill file", &["md"]), answer);
        }
    }
}
