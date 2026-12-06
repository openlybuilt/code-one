use super::*;
impl Management {
    pub(super) fn skills_view(&self, overlays: &mut Vec<El>) -> El {
        let mut view = col().gap(10.).w_full();
        let mut registration = card()
            .child(title("Register a skill"))
            .child(field(
                &self.name,
                "skill-name",
                "Name (optional)",
                "Use the skill folder name",
                self.busy,
                |m| &mut m.name,
            ))
            .child(label("Project"))
            .child(self.skill_project_picker(overlays))
            .child(label("Choose SKILL.md or the folder containing it."))
            .child(self.source_picker(overlays));
        if !self.path.text.is_empty() {
            registration = registration.child(label(&self.path.text).w_full());
        }
        view = view.child(registration);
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

    fn skill_project_picker(&self, overlays: &mut Vec<El>) -> El {
        let projects: Vec<_> = items(&self.snapshot, "projects")
            .iter()
            .filter_map(|p| Some((p["id"].as_str()?.to_owned(), p["name"].as_str()?.to_owned())))
            .collect();
        use rune_kit::{Menu, MenuItem};
        let selected = self
            .skill_project
            .as_ref()
            .and_then(|id| projects.iter().find(|p| &p.0 == id))
            .map_or("All projects", |p| p.1.as_str());
        let mut menu = Menu::new("skill-project-choice")
            .trigger(
                button(selected, "skill-project")
                    .label("Skill project")
                    .disabled(self.busy)
                    .on_press(|s: &mut Workspace| {
                        s.management.skill_project_menu = !s.management.skill_project_menu
                    }),
            )
            .open(self.skill_project_menu)
            .on_close(|s: &mut Workspace| s.management.skill_project_menu = false);
        for (project, label) in std::iter::once((None, "All projects".to_owned()))
            .chain(projects.into_iter().map(|(id, name)| (Some(id), name)))
        {
            menu = menu.item(
                MenuItem::new(label)
                    .checked(self.skill_project == project)
                    .disabled(self.busy)
                    .on_select(move |s: &mut Workspace| {
                        s.management.skill_project_menu = false;
                        s.management.skill_project = project.clone();
                    }),
            );
        }
        menu.build(crate::appearance::kit(), overlays)
    }

    fn source_picker(&self, overlays: &mut Vec<El>) -> El {
        let trigger = button("Choose skill…", "skill-pick").disabled(self.busy);
        #[cfg(target_os = "macos")]
        {
            let _ = overlays;
            trigger.on_press(pick_any)
        }
        #[cfg(not(target_os = "macos"))]
        {
            use rune_kit::{Menu, MenuItem};
            Menu::new("skill-source-picker")
                .trigger(trigger.on_press(|s: &mut Workspace| {
                    s.management.skill_picker = !s.management.skill_picker;
                }))
                .open(self.skill_picker)
                .on_close(|s: &mut Workspace| s.management.skill_picker = false)
                .item(
                    MenuItem::new("Skill file…").on_select_tx(|s: &mut Workspace, tx| {
                        s.management.skill_picker = false;
                        pick(s, tx, false);
                    }),
                )
                .item(
                    MenuItem::new("Skill folder…").on_select_tx(|s: &mut Workspace, tx| {
                        s.management.skill_picker = false;
                        pick(s, tx, true);
                    }),
                )
                .build(crate::appearance::kit(), overlays)
        }
    }
}

#[cfg(target_os = "macos")]
fn pick_any(s: &mut Workspace) {
    if s.management.busy {
        return;
    }
    let (Some(sender), Some(wake)) = (s.sender.clone(), s.wake.clone()) else {
        return;
    };
    let project = s.management.project.clone();
    s.management.busy = true;
    s.management.error.clear();
    std::thread::spawn(move || {
        let path = pollster::block_on(
            rfd::AsyncFileDialog::new()
                .set_title("Choose a skill file or folder")
                .pick_file_or_folder(),
        )
        .map(|file| file.path().to_owned());
        let _ = sender.send(crate::Event::SkillPicked(project, path));
        wake();
    });
}

#[cfg(not(target_os = "macos"))]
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
