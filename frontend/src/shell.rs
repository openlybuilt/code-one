#[path = "shell_brand.rs"]
mod brand;
#[path = "shell_inbox_menu.rs"]
mod session_actions;
use super::Workspace;

use crate::appearance::{kit, palette};
use code_one_protocol::tasks::Task;
use rune::{Cx, El, ScrollSpec, TextStyle, col, el, icon, row, text, tok};
use rune_kit::shell::WindowTitlebar;
use rune_theme_opencode::icons as glyph;

pub(crate) const TASKS: rune::Icon = rune::Icon {
    name: "tasks",
    view: 20.,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="2.5" y="2.5" width="15" height="15" rx="2"/><path d="m5.2 8 1.4 1.4 2.6-3M11 8h3.5M5.5 13h9"/></g>"#,
};

pub(super) fn picked(button: El, selected: bool) -> El {
    if selected {
        button.fill(kit().c.pressed).current(rune::Current::True)
    } else {
        button
    }
}

pub(super) fn button(label: &str, key: &str) -> El {
    let p = palette();
    el().key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .center()
        .px(12.)
        .h(32.)
        .radius(6.)
        .fill(p.control_off)
        .hover(kit().c.hover)
        .press(kit().c.pressed)
        .child(text(label.to_owned()).font(tok::type_::LABEL).color(p.text))
}

use crate::sidebar;
pub(super) const TITLEBAR_HEIGHT: f32 = if cfg!(target_arch = "wasm32") {
    30.
} else {
    44.
};

pub fn view(s: &Workspace, _cx: &mut Cx<Workspace>) -> El {
    crate::appearance::set_dark(s.appearance.dark.unwrap_or_else(|| _cx.system_dark()));
    let reduced = s
        .appearance
        .reduced_motion
        .unwrap_or_else(|| _cx.system_reduced_motion());
    _cx.reduced_motion(reduced);
    s.reply_stream.reduced_motion(reduced);
    let p = palette();
    let insets = _cx.chrome_insets();
    let mac = cfg!(target_os = "macos") && insets.leading > 0.;
    // The Mac traffic lights begin 25 points down and are 14 points tall.
    let top_pad = if mac {
        20.
    } else if cfg!(target_arch = "wasm32") {
        0.
    } else {
        4.
    };
    let mut bar = WindowTitlebar::from_insets(insets)
        .height(TITLEBAR_HEIGHT)
        .top_padding(top_pad)
        .leading_padding(if cfg!(target_arch = "wasm32") {
            0.
        } else if mac {
            (74. - insets.leading).max(0.) + 4.
        } else {
            8.
        })
        .fill(kit().c.bg_deep);
    let inbox_width = sidebar::width();
    let show_inbox = !s.editor_layout && !s.narrow_window && !s.inbox_hidden;
    let drawer = !s.editor_layout && s.narrow_window && s.inbox_drawer;
    let show_inbox_toggle = !s.editor_layout && s.narrow_window && !drawer;
    if cfg!(target_arch = "wasm32") {
        if show_inbox || drawer {
            bar = bar.leading(
                row()
                    .w(inbox_width)
                    .shrink()
                    .min_w(0.)
                    .h_full()
                    .pt(8.)
                    .center()
                    .child(brand::wordmark(brand::Size::Compact)),
            );
        } else if show_inbox_toggle {
            bar = bar.leading(inbox_toggle(false));
        }
        if s.narrow_window {
            bar = bar.gap(2.);
        }
    } else if show_inbox_toggle {
        bar = bar.leading(inbox_toggle(false));
    }
    let switch = if s.editor_layout {
        "Switch to Agent"
    } else {
        "Switch to Editor"
    };
    if s.settings.is_none() {
        bar = bar.trailing(ghost(switch, "layout").on_press(|s: &mut Workspace| {
            s.editor_layout = !s.editor_layout;
            s.inbox_drawer = false;
            s.remember();
        }));
        if s.editor_layout {
            let icon_width = if cfg!(target_arch = "wasm32") && s.narrow_window {
                24.
            } else {
                36.
            };
            bar = bar.trailing(
                picked(
                    tool(
                        &glyph::TERMINAL,
                        if s.terminal_panel {
                            "Hide terminal"
                        } else {
                            "Terminal"
                        },
                        "toggle-terminal",
                    ),
                    s.terminal_panel,
                )
                .max_w(icon_width)
                .max_h(TITLEBAR_HEIGHT)
                .on_press_tx(|s: &mut Workspace, tx| crate::terminal::toggle(s, tx)),
            );
            bar = bar.trailing(
                picked(
                    tool(
                        &glyph::LAYOUT_RIGHT,
                        if s.panel_open() {
                            "Hide agent"
                        } else {
                            "Show agent"
                        },
                        "toggle-agent",
                    ),
                    s.panel_open(),
                )
                .max_w(icon_width)
                .max_h(TITLEBAR_HEIGHT)
                .on_press(|s: &mut Workspace| {
                    s.show_panel(!s.panel_open());
                    s.remember();
                }),
            );
        }
        if s.editor_layout && !s.panel_open() && s.current.as_ref().is_some_and(|c| !c.task.parked)
        {
            let activity = if cfg!(target_arch = "wasm32") && s.narrow_window {
                tool(&glyph::BULLET_LIST, "Activity", "activity").size(24., 24.)
            } else {
                ghost("Activity", "activity")
            };
            bar = bar.trailing(activity.on_press(crate::activity::open));
        }
    }
    let bar = bar.build(kit());
    let explorer_footer = s.editor_layout
        && s.settings.is_none()
        && s.editor.shows_tree()
        && !(s.narrow_window && s.panel_open())
        && (s.panel_open() || s.activity.is_none());
    let surface = if s.settings.is_some() {
        crate::settings::view(s, _cx)
    } else if s.editor_layout {
        let mut primary = col()
            .grow(1.)
            .shrink()
            .h_full()
            .on_layout_tx(|s: &mut Workspace, bounds, tx| s.terminal.measure_panel(bounds[3], tx));
        if !(s.terminal_panel && s.terminal.maximized()) {
            primary = primary.child(
                col().grow(1.).shrink().min_h(0.).w_full().child(
                    s.editor
                        .view(explorer_footer.then(|| settings_controls(s, false))),
                ),
            );
        }
        if s.terminal_panel {
            let panel = col().w_full().min_h(0.).child(s.terminal.view(_cx));
            primary = primary.child(if s.terminal.maximized() {
                panel.grow(1.)
            } else {
                col()
                    .w_full()
                    .min_h(0.)
                    .h(s.terminal.panel_height())
                    .child(s.terminal.divider())
                    .child(panel.grow(1.))
            });
        }
        if !s.terminal_panel && s.terminal.has_running() {
            primary = primary.child(crate::terminal::reopen_button().pin(
                None,
                None,
                Some(12.),
                Some(12.),
            ));
        }
        let card = |element| kit().elevate(element, &kit().elevation.raised);
        primary = primary
            .key("editor-files-panel")
            .min_w(0.)
            .fill(p.bg)
            .clip_rounded(10.)
            .radius(10.);
        let mut content = row().grow(1.).shrink().w_full();
        if !s.panel_open() || !s.narrow_window {
            content = content.child(card(primary));
        }
        if s.panel_open() {
            let divider_width = 14.;
            let max = (s.window_width - 16. - 40. - 320. - divider_width).max(280.);
            let width = if s.panel_width > 0. {
                s.panel_width
            } else {
                400.
            }
            .clamp(280., max);
            let mut agent = col()
                .key("editor-agent-panel")
                .role("complementary")
                .label("Agent panel")
                .min_w(0.)
                .min_h(0.)
                .h_full()
                .fill(p.bg)
                .clip_rounded(10.)
                .radius(10.);
            if s.narrow_window {
                agent = agent.grow(1.);
            } else {
                let separator = el()
                    .key("agent-divider")
                    .role("separator")
                    .label("Resize agent panel")
                    .help("Drag to resize the agent panel; press Escape to cancel")
                    .focusable(true)
                    .cursor(rune::Cursor::ResizeColumn)
                    .w(divider_width)
                    .min_w(divider_width)
                    .h_full()
                    .center()
                    .fill(kit().c.bg_deep)
                    .hover_group()
                    .hover(kit().c.hover)
                    .press(kit().c.hover)
                    .child(
                        el().size(2., 32.)
                            .radius(1.)
                            .fill(kit().c.text_accent)
                            .group_opacity(if s.resizing_agent { 0.85 } else { 0.2 }, 0.85)
                            .inert(),
                    )
                    .on_key(move |s: &mut Workspace, ev, tx| {
                        let delta = match ev.key {
                            rune::Key::Left => 24.,
                            rune::Key::Right => -24.,
                            _ => return false,
                        };
                        s.panel_width = (width + delta).clamp(280., max);
                        tx.instant();
                        s.remember();
                        true
                    })
                    .drag_threshold(0.)
                    .on_drag(move |s: &mut Workspace, drag, tx| {
                        tx.instant();
                        match drag.phase {
                            rune::Phase::Down => {
                                drag.data = width;
                                s.resizing_agent = true;
                            }
                            rune::Phase::Move => {
                                let next = (drag.data - drag.dx).clamp(280., max);
                                if s.panel_width == next {
                                    tx.live_only();
                                } else {
                                    s.panel_width = next;
                                }
                            }
                            rune::Phase::Up => {
                                s.panel_width = if drag.cancelled() {
                                    drag.data
                                } else {
                                    (drag.data - drag.dx).clamp(280., max)
                                };
                                s.resizing_agent = false;
                                s.remember();
                            }
                        }
                    });
                content = content.child(separator);
                agent = agent.w(width);
            }
            if s.starting() && s.activity.is_none() {
                agent = agent.child(
                    col()
                        .key("editor-draft-activity")
                        .w_full()
                        .fill(kit().c.bg_deep)
                        .padding(12.)
                        .gap(5.)
                        .border_sides([0., 0., 1., 0.], kit().c.border_muted)
                        .child(
                            row()
                                .w_full()
                                .center_y()
                                .child(
                                    text("Agent activity")
                                        .font(TextStyle::new(16., 560.))
                                        .color(p.text)
                                        .grow(1.),
                                )
                                .child(
                                    ghost("View log", "workbench-open-log")
                                        .on_press(crate::activity::open),
                                ),
                        )
                        .child(
                            text("No actions recorded yet.")
                                .font(TextStyle::new(12., 540.).lh(17.))
                                .color(p.text_secondary),
                        ),
                );
            }
            let view = if let Some(log) = &s.activity {
                crate::activity::view(s, log)
            } else {
                conversation(s, _cx)
            };
            content = content.child(card(agent.child(view)));
        }
        // Provider updates can animate unrelated content during a captured drag.
        // Keep the pane boundaries attached to the pointer until it is released.
        if s.resizing_agent {
            content = content.instant_changes();
        }
        if !s.panel_open()
            && let Some(log) = &s.activity
        {
            crate::activity::view(s, log)
        } else {
            content
        }
    } else if let Some(log) = &s.activity {
        crate::activity::view(s, log)
    } else {
        conversation(s, _cx)
    };
    let panel = if s.editor_layout && s.settings.is_none() {
        surface
    } else {
        kit().elevate(
            col()
                .key("workspace-panel")
                .grow(1.)
                .shrink()
                .min_w(0.)
                .h_full()
                .fill(p.bg)
                .radius(10.)
                .clip_rounded(10.)
                .child(surface),
            &kit().elevation.raised,
        )
    };
    let show_rail = !explorer_footer && !show_inbox && (s.editor_layout || !s.narrow_window);
    let main = row()
        .w_full()
        .grow(1.)
        .shrink()
        .min_h(0.)
        .pt(if cfg!(target_arch = "wasm32") { 4. } else { 8. })
        .pb(8.)
        .pr(8.)
        .pl(if show_inbox {
            0.
        } else if explorer_footer {
            4.
        } else {
            8.
        })
        .children(show_inbox.then(|| inbox(s, inbox_width)))
        .children(show_rail.then(|| sidebar_rail(s)))
        .child(panel);
    let mut root = col()
        .w_full()
        .h_full()
        .fill(kit().c.bg_deep)
        .child(bar)
        .child(main)
        .on_layout_tx(|s: &mut Workspace, bounds, tx| {
            let narrow = bounds[2] < 680.;
            if s.narrow_window != narrow || s.window_width != bounds[2] {
                s.window_width = bounds[2];
                if s.narrow_window != narrow {
                    s.inbox_drawer = false;
                }
                s.narrow_window = narrow;
            } else {
                tx.live_only();
            }
        });
    if drawer {
        root = root
            .child(
                el().pin(Some(0.), Some(TITLEBAR_HEIGHT), Some(0.), Some(0.))
                    .fill(kit().c.scrim)
                    .on_press(|s: &mut Workspace| s.inbox_drawer = false),
            )
            .child(
                col()
                    .w(inbox_width)
                    .pin(Some(0.), Some(TITLEBAR_HEIGHT), None, Some(0.))
                    .child(inbox(s, inbox_width)),
            );
    }
    if s.intro {
        root = root.child(
            col()
                .key("code-one-intro")
                .role("dialog")
                .label("Code: One by Openly")
                .pin(Some(0.), Some(0.), Some(0.), Some(0.))
                .center()
                .gap(9.)
                .fill(kit().c.bg_deep)
                .sequence(rune::Sequence::new(INTRO_FADE_OUT).delay(1.65))
                .child(brand::wordmark(brand::Size::Display))
                .child(
                    text("by Openly")
                        .font(TextStyle::new(13., 440.))
                        .color(p.text_secondary),
                ),
        );
    }
    if s.editor_layout && s.settings.is_none() {
        root = root.children(s.editor.context_layers());
        if s.terminal_panel {
            root = root.children(s.terminal.clipboard_layers());
        }
    }
    let root = session_actions::layer(s, root.children(crate::new_drafts::menu(s)));
    let root = crate::pasted_text::dialog(s, root);
    let root = crate::permissions::dialog(s, root);
    let root = crate::error_dialog::dialog(s, root);
    crate::fork::view(
        s,
        crate::composer::commands::palette(
            s,
            root.on_key_preview(crate::composer::commands::shortcut),
        ),
    )
    .on_paste(crate::terminal::paste)
    .on_wheel(crate::terminal::selection_wheel)
}

const INTRO_FADE_OUT: &[rune::Beat] = &[
    rune::Beat::new(0.0).opacity(1.0),
    rune::Beat::new(0.2)
        .opacity(0.0)
        .easing(rune::Easing::EASE_IN),
];

pub(super) fn ghost(label: &str, key: &str) -> El {
    rune_kit::Button::new(label)
        .variant(rune_kit::ButtonVariant::Ghost)
        .control_size(rune_kit::ControlSize::Regular)
        .build(kit())
        .key(key)
}

pub(super) fn tool(glyph: &'static rune::Icon, label: &str, key: &str) -> El {
    tool_button(label, key)
        .hover(kit().c.hover)
        .press(kit().c.pressed)
        .child(icon(glyph, 16.).color(kit().c.icon_muted))
}

pub(super) fn tool_button(label: &str, key: &str) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .help(label)
        .focusable(true)
        .size(36., 28.)
        .radius(6.)
        .center()
}

const CLOCK: rune::Icon = rune::Icon {
    name: "clock",
    view: 16.,
    body: r#"<g fill="none" stroke="currentColor" stroke-linecap="round"><circle cx="8" cy="8" r="6.5"/><path d="M8 4v4l3 2"/></g>"#,
};

pub(super) fn inbox_action(glyph: &'static rune::Icon, label: &str, key: &str) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .h(28.)
        .w_full()
        .px(8.)
        .gap(8.)
        .center_y()
        .radius(6.)
        .hover(kit().c.hover)
        .press(kit().c.pressed)
        .child(icon(glyph, 16.).color(kit().c.icon_faint))
        .child(
            text(label)
                .font(TextStyle::new(13., 440.).lh(16.))
                .color(kit().c.text_faint)
                .truncate(),
        )
}

pub(super) fn section(label: &str) -> El {
    text(label)
        .pl(8.)
        .pt(12.)
        .pb(6.)
        .font(TextStyle::new(13., 500.).lh(16.))
        .color(kit().c.text_muted)
}

fn new_session(s: &mut Workspace) {
    s.inbox_drawer = false;
    s.navigate(None);
}

fn recents_header(collapsed: bool) -> El {
    const COMPOSE: rune::Icon = rune::Icon {
        name: "compose-session",
        view: 24.,
        body: r#"<g fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M12 4H7a4 4 0 0 0-4 4v9a4 4 0 0 0 4 4h9a4 4 0 0 0 4-4v-5"/><path d="m10 15 1-4 7.6-7.6a1.9 1.9 0 0 1 2.7 2.7L13.7 14Z"/></g>"#,
    };
    let toggle = row()
        .key("recents-toggle")
        .role("button")
        .label(if collapsed {
            "Expand Recents"
        } else {
            "Collapse Recents"
        })
        .help(if collapsed {
            "Expand Recents"
        } else {
            "Collapse Recents"
        })
        .focusable(true)
        .h(32.)
        .gap(6.)
        .center_y()
        .child(section("Recents").pt(0.).pb(0.))
        .child(
            icon(
                if collapsed {
                    &glyph::CHEVRON_RIGHT
                } else {
                    &glyph::CHEVRON_DOWN
                },
                14.,
            )
            .color(kit().c.icon_muted),
        )
        .hover(kit().c.hover)
        .radius(6.)
        .px(8.)
        .on_press(|s: &mut Workspace| s.recents_collapsed = !s.recents_collapsed);
    row()
        .key("recents-header")
        .w_full()
        .pt(6.)
        .center_y()
        .child(toggle.grow(1.))
        .child(
            tool_button("Create new session", "recents-new")
                .size(36., 32.)
                .hover_group()
                .child(
                    icon(&COMPOSE, 16.)
                        .color(kit().c.icon_muted)
                        .group_color(kit().c.icon_base),
                )
                .on_press(new_session),
        )
}

fn inbox_toggle(open: bool) -> El {
    picked(
        tool(
            if open {
                &glyph::LAYOUT_LEFT_FULL
            } else {
                &glyph::LAYOUT_LEFT
            },
            "Toggle inbox",
            "toggle-inbox",
        ),
        open,
    )
    .expanded(open)
    .on_press(|s: &mut Workspace| {
        if s.narrow_window {
            s.inbox_drawer = !s.inbox_drawer;
        } else {
            s.inbox_hidden = !s.inbox_hidden;
        }
    })
}

fn settings_controls(s: &Workspace, compact: bool) -> El {
    let controls = if compact { col() } else { row().center_y() };
    let settings = picked(
        tool(&glyph::SETTINGS_GEAR, "Settings", "settings"),
        s.settings.is_some(),
    )
    .on_press(|s: &mut Workspace| {
        s.inbox_drawer = false;
        if s.settings.is_some() {
            s.settings = None;
        } else {
            s.open_settings(crate::settings::Page::General);
        }
    });
    let usage = s.providers.remaining().map(usage_ring);
    if compact {
        controls.children(usage).child(settings)
    } else {
        controls.child(settings).children(usage)
    }
}

fn sidebar_rail(s: &Workspace) -> El {
    col()
        .w(40.)
        .h_full()
        .pt(16.)
        .children((!s.editor_layout).then(|| inbox_toggle(false)))
        .child(el().grow(1.))
        .child(settings_controls(s, true))
}

fn inbox(s: &Workspace, inbox_width: f32) -> El {
    let c = &kit().c;
    let new = inbox_action(&glyph::EDIT, "New session", "new").on_press(new_session);
    let new = if cfg!(target_arch = "wasm32") {
        row()
            .w_full()
            .center_y()
            .child(new.grow(1.).shrink().min_w(0.))
            .child(inbox_toggle(true))
    } else {
        new
    };
    let mut inbox = col()
        .w_full()
        .grow(1.)
        .shrink()
        .min_h(0.)
        .pl(11.)
        .pr(19.)
        .gap(3.)
        .child(new)
        .child(
            inbox_action(&CLOCK, "Automations", "automations")
                .on_press(|s: &mut Workspace| s.open_settings(crate::settings::Page::Automations)),
        );
    inbox = inbox.child(
        inbox_action(&TASKS, "Tasks", "tasks")
            .on_press(|s: &mut Workspace| s.open_settings(crate::settings::Page::Tasks)),
    );
    if !s.unread.is_empty() {
        let n = s.unread.len();
        let label = if n == 1 {
            "1 unread run".to_string()
        } else {
            format!("{n} unread runs")
        };
        inbox = inbox.child(
            inbox_action(&CLOCK, &label, "unread-runs")
                .on_press(|s: &mut Workspace| s.open_settings(crate::settings::Page::Automations)),
        );
    }
    let items = col()
        .w_full()
        .gap(2.)
        .scroll(ScrollSpec::default())
        .shrink()
        .min_h(0.)
        .grow(1.);
    let items = crate::new_drafts::cards(s, items.child(s.projects.sidebar(s)));
    col()
        .w(inbox_width)
        .h_full()
        .pt(16.)
        .gap(3.)
        .fill(c.bg_deep)
        .children((!cfg!(target_arch = "wasm32")).then(|| {
            row()
                .key("inbox-header")
                .w_full()
                .h(28.)
                .center()
                .child(brand::wordmark(brand::Size::Compact))
                .child(inbox_toggle(true).pin(None, Some(0.), Some(19.), None))
        }))
        .child(
            inbox
                .child(session_list(s, items, None))
                .child(settings_controls(s, false)),
        )
        .child(el().w(1.).fill(kit().c.border_muted))
}

pub(super) fn session_list(s: &Workspace, mut items: El, project: Option<&str>) -> El {
    let c = &kit().c;
    let nested = project.is_some();
    let mut filtered = s
        .tasks
        .iter()
        .filter(|task| !task.parked && (task.project.as_deref() == project || !nested))
        .collect::<Vec<_>>();
    if !nested {
        filtered.sort_by(|a, b| {
            let rank = |task: &Task| {
                if task.needs_attention {
                    0
                } else if task.pinned {
                    1
                } else {
                    2
                }
            };
            rank(a).cmp(&rank(b)).then_with(|| {
                b.updated_ms
                    .unwrap_or_default()
                    .cmp(&a.updated_ms.unwrap_or_default())
            })
        });
    }
    let page = if nested {
        s.project_offset
    } else {
        s.inbox_offset
    };
    let count = filtered.len();
    let offset = if nested {
        page.min(count.saturating_sub(1) / 40 * 40)
    } else {
        0
    };
    let mut group = None;
    let now = crate::unix_seconds();
    let mut recent_count = 0;
    for item in filtered
        .iter()
        .skip(offset)
        .take(if nested { 40 } else { usize::MAX })
    {
        let heading = if item.needs_attention {
            "Needs attention"
        } else if item.pinned {
            "Pinned"
        } else {
            "Recents"
        };
        if group != Some(heading) && (!nested || heading != "Recents") {
            items = items.child(if heading == "Recents" {
                recents_header(s.recents_collapsed)
            } else {
                section(heading)
            });
            group = Some(heading);
        }
        if !nested && heading == "Recents" {
            if s.recents_collapsed || recent_count >= 20 {
                continue;
            }
            recent_count += 1;
        }
        let menu_id = item.id.clone();
        let id = item.id.clone();
        let archive = id.clone();
        let active = s
            .current
            .as_ref()
            .is_some_and(|current| current.task.id == item.id);
        let age = item.running_since_ms.or(item.updated_ms).map(|at| {
            let seconds = now.saturating_sub(at.max(0) as u64 / 1000);
            match seconds {
                0..60 if item.running_since_ms.is_some() => format!("{seconds}s"),
                0..60 => "now".into(),
                60..3600 => format!("{}m", seconds / 60),
                3600..86400 => format!("{}h", seconds / 3600),
                _ => format!("{}d", seconds / 86400),
            }
        });
        let end = row()
            .h(16.)
            .min_w(24.)
            .gap(6.)
            .center_y()
            .justify_end()
            .children((item.needs_attention || item.unread).then(|| {
                let (color, label) = if item.needs_attention {
                    (
                        crate::appearance::color("state-fg-warning"),
                        "Approval requested",
                    )
                } else {
                    (c.icon_accent, "Unread")
                };
                el().size(7., 7.)
                    .radius(3.5)
                    .fill(color)
                    .label(label)
                    .group_opacity(1., 0.)
            }))
            .children(age.map(|label| {
                text(label)
                    .key(format!("age-{id}"))
                    .font(
                        TextStyle::new(12., 440.)
                            .lh(16.)
                            .tracking(-0.04)
                            .features("\"tnum\""),
                    )
                    .color(c.text_faint)
                    .group_opacity(1., 0.)
            }));
        // Keep the row and Archive as sibling buttons in both accessibility trees.
        let archive_button = tool(
            &glyph::ARCHIVE,
            &format!("Archive {}", item.title),
            &format!("archive-{archive}"),
        )
        .size(24., 24.)
        .press_on_return()
        .pin(None, Some(if nested { 3. } else { 26. }), Some(8.), None)
        .group_opacity(0., 1.)
        .focus_ring(1., -1., c.border_focus)
        .on_press(move |s: &mut Workspace| s.archive(archive.clone()));
        let row_key = format!("inbox-row-{id}");
        let card = inbox_card(
            &item.title,
            (!nested).then(|| {
                item.project
                    .as_deref()
                    .and_then(|id| s.projects.name_for(Some(id)))
                    .unwrap_or("Personal")
            }),
            &format!("task-{id}"),
            active,
            Some(end),
        )
        .on_press(move |s: &mut Workspace| {
            s.inbox_drawer = false;
            s.navigate(Some(id.clone()));
        });
        items = items.child(
            el().key(row_key)
                .w_full()
                .radius(6.)
                .fill(if active {
                    c.pressed
                } else {
                    rune::Color::TRANSPARENT
                })
                .hover(c.hover)
                .hover_group_focus()
                .hover_motion(rune::Anim::INSTANT, rune::Anim::INSTANT)
                .on_secondary_press(move |s: &mut Workspace, point, _| {
                    s.session_menu = Some((menu_id.clone(), Some(point)))
                })
                .child(card)
                .child(archive_button),
        );
    }
    if !nested && group != Some("Recents") {
        items = items.child(recents_header(s.recents_collapsed));
    }
    for (show, caption, target) in [
        (
            nested && offset > 0,
            "Newer sessions",
            offset.saturating_sub(40),
        ),
        (nested && offset + 40 < count, "Older sessions", offset + 40),
    ] {
        if show {
            items = items.child(
                button(
                    caption,
                    &format!("{caption}-{}", project.unwrap_or("personal")),
                )
                .on_press(move |s: &mut Workspace| {
                    if nested {
                        s.project_offset = target;
                    } else {
                        s.inbox_offset = target;
                    }
                }),
            );
        }
    }
    items
}

pub(super) fn project_badge(project: &str) -> El {
    let initial = project
        .chars()
        .next()
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    el().size(16., 16.)
        .radius(4.)
        .center()
        .fill(crate::appearance::color("avatar-bg-gray"))
        .box_shadow(rune::Shadow {
            spread: 0.5,
            inset: true,
            color: crate::appearance::color("avatar-border-gray"),
            ..Default::default()
        })
        .child(
            text(initial)
                .font(TextStyle::new(11., 530.).lh(16.))
                .color(crate::appearance::color("avatar-fg")),
        )
}

pub(super) fn inbox_card(
    title: &str,
    project: Option<&str>,
    key: &str,
    selected: bool,
    end: Option<El>,
) -> El {
    let c = &kit().c;
    let card = col()
        .key(key)
        .role("button")
        .label(title)
        .focusable(true)
        .focus_selected(selected)
        .press_on_return()
        .focus_ring(1., -1., c.border_focus)
        .h(if project.is_some() { 54. } else { 30. })
        .w_full()
        .min_w(0.)
        .padding(8.)
        .gap(6.)
        .radius(6.);
    // Session metadata and its sibling Archive button share the outer row's hover state.
    // Standalone draft cards paint their own background.
    let card = if end.is_none() {
        card.hover(c.hover).fill(if selected {
            c.pressed
        } else {
            rune::Color::TRANSPARENT
        })
    } else {
        card
    };
    let caption = text(title)
        .grow(1.)
        .shrink()
        .min_w(0.)
        .truncate()
        .font(TextStyle::new(13., 500.).lh(16.).tracking(-0.04))
        .color(c.text_base);
    let Some(project) = project else {
        return card.center_y().child(
            row()
                .w_full()
                .center_y()
                .gap(4.)
                .child(caption)
                .children(end),
        );
    };
    card.child(
        row()
            .w_full()
            .h(16.)
            .gap(8.)
            .center_y()
            .child(project_badge(project))
            .child(caption),
    )
    .child(
        row()
            .w_full()
            .h(16.)
            .pl(24.)
            .gap(8.)
            .center_y()
            .child(
                text(project)
                    .grow(1.)
                    .shrink()
                    .min_w(0.)
                    .truncate()
                    .font(TextStyle::new(13., 440.).lh(16.).tracking(-0.04))
                    .color(c.text_muted),
            )
            .children(end),
    )
}

pub(crate) fn reply_markdown(
    source: &str,
    streaming: bool,
    hit: Option<std::ops::Range<usize>>,
) -> El {
    let k = kit();
    let style = rune_kit::MarkdownStyle::from_kit(k)
        .inline_code_font(1., 530.)
        .inline_code_pad(4.)
        .list(32., 8.)
        .list_markers_outside(true)
        .list_nested_indent(16., 28.);
    rune_kit::Markdown::new(source)
        .style(style)
        .highlights(hit.map(|r| {
            (
                [r].to_vec(),
                rune_kit::Highlight::new()
                    .bg(k.c.text_accent)
                    .fg(k.c.bg_deep)
                    .pad(0.)
                    .vpad(0.5)
                    .radius(0.)
                    .key("transcript-active-match"),
            )
        }))
        .selectable(true)
        .streaming(streaming)
        .reveal(0.16)
        .scroll_wide(true)
        .wrap_anywhere(true)
        .tasks_read_only()
        .on_link_tx(|s: &mut Workspace, url: &str, tx| {
            if (url.starts_with("https://") || url.starts_with("http://"))
                && let Err(error) = tx.open_url(url)
            {
                s.status = error.to_string().into();
            }
        })
        .build(k)
        .key("reply-content")
        .w_full()
        .min_w(0.)
        .transition(rune::Transition::opacity())
        .transition_motion(
            rune::Curve::tween(0.12, rune::Easing::EASE_OUT),
            rune::Anim::INSTANT,
        )
}

fn assistant_reply(source: &str, streaming: bool, hit: Option<std::ops::Range<usize>>) -> El {
    let copy = source.to_owned();
    col()
        .w_full()
        .min_w(0.)
        .gap(8.)
        .items_start()
        .child(reply_markdown(source, streaming, hit))
        .children((!streaming).then(|| {
            tool(&glyph::COPY, "Copy response", "copy-response")
                .size(24., 24.)
                .on_press_tx(move |_: &mut Workspace, tx| tx.copy(&copy))
        }))
}

fn live_status(label: &str, animated: bool) -> El {
    const PULSE: &[(f32, f32)] = &[(0.0, 0.24), (0.5, 1.0), (1.0, 0.24)];
    let k = kit();
    let mut indicator = row()
        .key("reply-status-indicator")
        .w_full()
        .gap(8.)
        .center_y()
        .child(
            text(label)
                .key("reply-status-label")
                .wrap_anywhere()
                .font(k.ty.body)
                .color(if animated {
                    k.c.text_accent
                } else {
                    palette().text_secondary
                }),
        );
    if animated {
        for index in 0..3 {
            indicator = indicator.child(
                el().key(format!("reply-status-dot-{index}"))
                    .size(4., 4.)
                    .radius(2.)
                    .fill(k.c.text_accent)
                    .a11y_hidden()
                    .cycle(rune::Cycle {
                        period: 0.9,
                        phase: index as f32 * 0.18,
                        stops: PULSE,
                        still: 0.55,
                        fps: rune::Cycle::DISPLAY_RATE,
                    }),
            );
        }
    }
    col().w_full().items_start().pt(14.).pb(8.).child(indicator)
}

fn live_reply(s: &Workspace) -> El {
    let Some(run) = &s.run else { return el() };
    let body = run.text.trim_start();
    // Host proposals are control messages; show their reviewed action card instead
    // of flashing partial JSON as the provider streams it.
    let proposal =
        body.starts_with('{') && (body.len() < 32 || body.contains("\"code_one_proposal\""));
    if !run.text.is_empty() && !proposal {
        let mut reply = col().w_full().min_w(0.).child(assistant_reply(
            s.reply_stream.text(run),
            s.running(),
            None,
        ));
        if let Some(progress) = &run.progress {
            reply = reply.child(live_status(progress, s.running()));
        }
        return reply;
    }
    let label = if run.state == "awaiting_approval" {
        if s.permissions.automatic() {
            "Running action…"
        } else {
            "Waiting for your approval…"
        }
    } else if proposal {
        "Preparing action…"
    } else {
        run.progress.as_deref().unwrap_or("Thinking")
    };
    live_status(label, s.running())
}

fn conversation_message(role: &str, source: &str, hit: Option<std::ops::Range<usize>>) -> El {
    let p = palette();
    let mark = || {
        hit.clone().map(|r| {
            rune::TextHighlight::new(r, kit().c.text_accent)
                .color(kit().c.bg_deep)
                .pad(0.)
                .vpad(0.5)
                .radius(0.)
                .key("transcript-active-match")
        })
    };
    match role {
        "user" => {
            let copy = source.to_owned();
            col()
                .w_full()
                .items_end()
                .pt(8.)
                .hover_group_focus()
                .child(
                    row().w_full().justify_end().child(
                        text(source.to_owned())
                            .key("user-bubble")
                            .wrap_anywhere()
                            .text_highlights(mark())
                            .role("note")
                            .label("Your message")
                            .selectable(true)
                            .shrink()
                            .min_w(0.)
                            .max_w(688.)
                            .px(12.)
                            .py(8.)
                            .radius(10.)
                            .fill(kit().c.layer_02)
                            .font(TextStyle::new(14., 440.).lh(21.))
                            .color(p.text),
                    ),
                )
                .child(
                    row().h(48.).center_y().child(
                        tool(&glyph::COPY, "Copy message", "copy-message")
                            .size(24., 24.)
                            .group_opacity(0., 1.)
                            .on_press_tx(move |_: &mut Workspace, tx| tx.copy(&copy)),
                    ),
                )
        }
        "assistant" => assistant_reply(source, false, hit),
        _ => col()
            .w_full()
            .gap(4.)
            .child(text(role).font(tok::type_::LABEL).color(p.text_secondary))
            .child(
                text(source)
                    .wrap_anywhere()
                    .text_highlights(mark())
                    .selectable(true)
                    .w_full()
                    .color(p.text),
            ),
    }
}

fn sent_parts(
    text: &str,
    parts: &[code_one_protocol::pastes::SentAttachment],
    index: usize,
    hit: Option<std::ops::Range<usize>>,
) -> El {
    let mut group = col().w_full().items_end();
    for (i, part) in parts.iter().enumerate() {
        let Some(original) = part.original(text) else {
            return conversation_message("user", text, None);
        };
        let (title, kind) = part
            .name
            .as_deref()
            .map_or((original.as_ref(), "Pasted text"), |name| (name, "File"));
        group = group.child(crate::pasted_text::sent_card(
            title,
            &original,
            kind,
            &format!("sent-attachment-{index}-{i}"),
        ));
        if let Some(m) = &hit
            && m.start >= part.start
            && m.end <= part.end
        {
            group = group.child(conversation_message(
                "user",
                &text[part.start..part.end],
                Some(m.start - part.start..m.end - part.start),
            ));
        }
    }
    if let Some(caption) = parts
        .last()
        .and_then(|p| text.get(p.end..))
        .and_then(|tail| tail.strip_prefix("\n\n"))
        .filter(|s| !s.is_empty())
    {
        let offset = text.len() - caption.len();
        let found = hit
            .filter(|r| r.start >= offset)
            .map(|r| r.start - offset..r.end - offset);
        group = group.child(conversation_message("user", caption, found));
    }
    group
}
fn conversation(s: &Workspace, _cx: &mut Cx<Workspace>) -> El {
    let p = palette();
    let compose = crate::composer::view(s, _cx);
    let gutter = if s.editor_layout { 12. } else { 24. };
    let mut body = col()
        .key("agent-conversation-panel")
        .w_full()
        .min_w(0.)
        .grow(1.)
        .shrink()
        .h_full()
        .fill(p.bg);
    if let Some(task) = s.current.as_ref().filter(|c| !c.task.parked) {
        let mut messages = col()
            .w_full()
            .max_w(720.)
            .px(if s.editor_layout { 0. } else { 12. })
            .gap(10.);
        if let Some(anchor) = task.older {
            let id = task.task.id.clone();
            messages = messages.child(button("Earlier messages", "older-messages").on_press(
                move |s: &mut Workspace| {
                    s.transcript_find.reset();
                    s.request(code_one_protocol::tasks::Command::History {
                        id: id.clone(),
                        anchor,
                        older: true,
                    })
                },
            ));
        }
        let mut timeline = crate::tool_groups::rows(&task.messages);
        if crate::tool_groups::live(s) {
            timeline.push(crate::tool_groups::Row::Live);
        }
        let timeline = std::sync::Arc::new(timeline);
        let row_keys = timeline.clone();
        messages = messages.child(
            col()
                .key(format!(
                    "transcript-{}-{:?}-{:?}",
                    task.task.id, task.older, task.newer
                ))
                .w_full()
                .gap(10.)
                .growth(rune::GrowthSpec::default())
                .virtual_rows(
                    timeline.len(),
                    80.,
                    move |s: &Workspace, index| {
                        crate::tool_groups::row_key(s, row_keys[index]).into()
                    },
                    move |s: &Workspace, row| {
                        let index = match timeline[row] {
                            crate::tool_groups::Row::Live => return live_reply(s),
                            crate::tool_groups::Row::Message(index) => index,
                            crate::tool_groups::Row::Tools { start, end } => {
                                return crate::tool_groups::view(s, start, end);
                            }
                        };
                        let Some(message) = s.current.as_ref().and_then(|c| c.messages.get(index))
                        else {
                            return el();
                        };
                        let hit = s.transcript_find.range_for_row(index);
                        if message.role == "user" {
                            let (text, ids) = code_one_protocol::images::split(&message.text);
                            if let Some(parts) =
                                message.attachments.as_ref().filter(|v| !v.is_empty())
                            {
                                let content = rune::memo(
                                    format!("sent-parts-{index}"),
                                    (kit().dark, text, parts, &hit),
                                    || sent_parts(text, parts, index, hit.clone()),
                                );
                                return col().w_full().child(content).children(
                                    (!ids.is_empty())
                                        .then(|| crate::pictures::gallery(s, &ids, false)),
                                );
                            }
                            if message.attachments.is_none()
                                && hit.is_none()
                                && crate::pasted_text::long(text)
                            {
                                let preview = rune::memo(
                                    format!("long-message-{index}"),
                                    (kit().dark, text),
                                    || crate::pasted_text::sent(text, index),
                                );
                                return col().w_full().child(preview).children(
                                    (!ids.is_empty())
                                        .then(|| crate::pictures::gallery(s, &ids, false)),
                                );
                            }
                            if !ids.is_empty() {
                                return col()
                                    .w_full()
                                    .items_end()
                                    .children(
                                        (!text.is_empty())
                                            .then(|| conversation_message("user", text, hit)),
                                    )
                                    .child(crate::pictures::gallery(s, &ids, false));
                            }
                        }
                        rune::memo(
                            format!("transcript-row-{index}"),
                            (kit().dark, &message.role, &message.text, &hit),
                            || conversation_message(&message.role, &message.text, hit.clone()),
                        )
                    },
                ),
        );
        if let Some(anchor) = task.newer {
            let id = task.task.id.clone();
            messages = messages.child(button("Later messages", "newer-messages").on_press(
                move |s: &mut Workspace| {
                    s.transcript_find.reset();
                    s.request(code_one_protocol::tasks::Command::History {
                        id: id.clone(),
                        anchor,
                        older: false,
                    })
                },
            ));
        }
        if let Some(run) = &s.run
            && run.task == task.task.id
            && !s.running()
            && !run.error.is_empty()
        {
            messages = messages.child(
                text(&run.error)
                    .role("alert")
                    .w_full()
                    .wrap_anywhere()
                    .selectable(true)
                    .color(p.text_secondary),
            );
            if run.state == "failed" && task.messages.last().is_some_and(|m| m.role == "user") {
                let task_id = task.task.id.clone();
                messages = messages.child(
                    button("Retry reply", "retry-reply")
                        .self_start()
                        .disabled(s.busy || !s.connected)
                        .on_press(move |s: &mut Workspace| {
                            if !s.busy && !s.running() {
                                s.start_run(
                                    task_id.clone(),
                                    None,
                                    uuid::Uuid::new_v4().to_string(),
                                );
                            }
                        }),
                );
            }
        }
        let project = s
            .projects
            .name_for(task.task.project.as_deref())
            .unwrap_or("Personal");
        let id = task.task.id.clone();
        let rename = id.clone();
        let crumb = TextStyle::new(13., 500.).lh(16.);
        let header = row()
            .w_full()
            .h(48.)
            .px(16.)
            .center_y()
            .child(project_badge(project))
            .child(
                text(project)
                    .key("location-project")
                    .ml(8.)
                    .font(crumb)
                    .color(p.text_secondary),
            )
            .child(text("/").ml(7.).font(crumb).color(p.text_secondary))
            .child(
                text(&task.task.title)
                    .key("session-title")
                    .role("button")
                    .label("Rename session")
                    .focusable(true)
                    .on_press_tx(move |s: &mut Workspace, tx| {
                        session_actions::begin_rename(s, &rename, tx)
                    })
                    .ml(7.)
                    .truncate()
                    .shrink()
                    .min_w(0.)
                    .font(crumb)
                    .color(p.text),
            )
            .child(
                tool(&glyph::OUTLINE_DOTS, "More options", "session-menu-trigger")
                    .ml(6.)
                    .size(28., 28.)
                    .on_press(move |s: &mut Workspace| {
                        s.session_menu = Some((id.clone(), None));
                    }),
            )
            .child(el().grow(1.))
            .child(
                tool(
                    &glyph::MAGNIFYING_GLASS,
                    "Find in conversation",
                    "open-transcript-find",
                )
                .size(28., 28.)
                .on_press_tx(crate::transcript_find::open),
            )
            .child(crate::activity::button(task.response.as_ref()));
        body = body
            .pb(12.)
            .items_center()
            .child(header)
            .children(crate::transcript_find::bar(s))
            .child(
                col()
                    .grow(1.)
                    .shrink()
                    .min_h(0.)
                    .w_full()
                    .px(gutter)
                    .pt(8.)
                    .items_center()
                    .key("transcript-scroll")
                    .on_at_bottom_if(crate::transcript_scroll::at_bottom)
                    .on_layout_tx(|s: &mut Workspace, rect, _| {
                        s.transcript_find.viewport_height = rect[3];
                    })
                    .scroll(ScrollSpec {
                        stick_bottom: !s.transcript_find.shown(s),
                    })
                    .child(messages),
            )
            .child(
                col()
                    .w_full()
                    .items_center()
                    .px(gutter)
                    .pt(12.)
                    .child(compose)
                    .children(crate::transcript_scroll::button(s)),
            );
    } else {
        body = body.px(gutter).py(12.).gap(12.);
        let draft = col()
            .w_full()
            .max_w(720.)
            .gap(4.)
            .child(compose)
            .child(crate::location::view(s));
        body = if s.editor_layout {
            body.child(el().grow(1.)).child(draft)
        } else {
            body.center()
                .gap(24.)
                .child(brand::wordmark(brand::Size::Display))
                .child(
                    text("by Openly")
                        .font(TextStyle::new(13., 440.))
                        .color(p.text_secondary),
                )
                .child(draft)
        };
    }
    if s.starting() && !s.unread.is_empty() {
        let mut runs = col()
            .w_full()
            .max_w(740.)
            .gap(4.)
            .child(text("Automation results").color(p.text_secondary));
        for run in &s.unread {
            let id = run.id.clone();
            runs = runs.child(button(&run.title, &format!("unread-{id}")).on_press(
                move |s: &mut Workspace| {
                    s.settings = Some(crate::settings::Page::Automations);
                    let _ = s.management.open_automations();
                    s.management_request(
                        serde_json::json!({"action":"automations.result","id":id}),
                    );
                },
            ));
        }
        body = body.child(runs);
    }
    if !s.status.is_empty() {
        body = body.child(
            text(s.status.to_string())
                .w_full()
                .px(gutter)
                .wrap_anywhere()
                .opacity(s.status.opacity())
                .font(tok::type_::LABEL)
                .color(p.text_secondary),
        );
    }
    body.on_key_preview(crate::transcript_find::shortcut)
}

pub(super) fn meter_ring(fraction: f32, color: rune::Color) -> El {
    ring_with_track(fraction, color, palette().control_off)
}

fn ring_with_track(fraction: f32, color: rune::Color, track: rune::Color) -> El {
    use rune::{LineCap, Shape, canvas};
    let path = |fraction: f32| {
        (0..=48)
            .map(|step| {
                let angle = std::f32::consts::TAU * fraction * step as f32 / 48.;
                [10. + 8. * angle.sin(), 10. - 8. * angle.cos()]
            })
            .collect::<Vec<_>>()
    };
    let mut ring = Shape::new().stroke_with(path(1.), true, 2., LineCap::Round, track);
    if fraction > 0. {
        ring = ring.stroke_with(path(fraction.min(1.)), false, 2., LineCap::Round, color);
    }
    canvas(ring).size(20., 20.)
}
fn usage_ring(left: u8) -> El {
    let c = &kit().c;
    let color = if left <= 10 {
        rune::Color::p3(0.9, 0.27, 0.27)
    } else {
        c.icon_base
    };
    tool_button(&format!("Usage: {left}% remaining"), "usage")
        .hover_group()
        .child(
            ring_with_track(f32::from(left) / 100., color, c.icon_muted.alpha(0.55))
                .group_opacity(0.72, 1.),
        )
        .on_press(|s: &mut Workspace| s.open_settings(crate::settings::Page::Usage))
}
