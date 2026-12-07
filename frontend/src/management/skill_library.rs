use super::*;
impl Management {
    pub(super) fn skills_view(&self, overlays: &mut Vec<El>) -> El {
        let mut view = col().gap(10.).w_full().child(self.source_picker(overlays));
        let skills = items(&self.snapshot, "skills");
        if skills.is_empty() && !self.snapshot.is_null() {
            view = view.child(label("No registered skills."));
        }
        for skill in skills {
            let name = string(skill, "name");
            view = view.child(
                card()
                    .child(title(name))
                    .child(label(string(skill, "path")).w_full())
                    .child(self.skill_project_picker(name, overlays)),
            );
        }
        view
    }

    fn skill_project_picker(&self, name: &str, overlays: &mut Vec<El>) -> El {
        use rune_kit::{Menu, MenuItem};
        let projects = items(&self.snapshot, "projects");
        let selected: Vec<String> = projects
            .iter()
            .filter(|p| items(p, "skills").iter().any(|s| s.as_str() == Some(name)))
            .map(|p| string(p, "id").to_owned())
            .collect();
        let caption = match selected.as_slice() {
            [] => "All projects".to_owned(),
            [id] => projects
                .iter()
                .find(|p| p["id"] == *id)
                .map(|p| string(p, "name").to_owned())
                .unwrap_or_default(),
            _ => format!("{} projects", selected.len()),
        };
        let toggle_name = name.to_owned();
        let mut menu = Menu::new(format!("skill-project-choice-{name}"))
            .trigger(
                button(&caption, &format!("skill-project-{name}"))
                    .label(format!("Projects for {name}"))
                    .disabled(self.busy)
                    .on_press(move |s: &mut Workspace| {
                        s.management.skill_project_menu =
                            if s.management.skill_project_menu.as_deref() == Some(&toggle_name) {
                                None
                            } else {
                                Some(toggle_name.clone())
                            };
                    }),
            )
            .open(self.skill_project_menu.as_deref() == Some(name))
            .on_close(|s: &mut Workspace| s.management.skill_project_menu = None);
        for project in std::iter::once(None).chain(projects.iter().map(Some)) {
            let id = project.map(|p| string(p, "id").to_owned());
            let caption = project.map_or("All projects", |p| string(p, "name"));
            let checked = id
                .as_ref()
                .map_or(selected.is_empty(), |id| selected.contains(id));
            let mut next = selected.clone();
            if let Some(id) = id {
                if checked {
                    next.retain(|p| p != &id);
                } else {
                    next.push(id);
                }
            } else {
                next.clear();
            }
            let name = name.to_owned();
            menu = menu.item(
                MenuItem::new(caption)
                    .checked(checked)
                    .disabled(self.busy)
                    .on_select(move |s: &mut Workspace| {
                        s.management.skill_project_menu = None;
                        send(
                            s,
                            json!({"action":"skills.projects","name":name,"projects":next}),
                        );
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
