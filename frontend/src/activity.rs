//! Keep the log beside the working file; only build entries near the viewport.
use crate::{Workspace, appearance::kit, session_export, shell::ghost};
use code_one_protocol::{response_usage::RunDetails, tasks::Command};
mod context;
mod details;
use code_one_protocol::response_usage::SessionStats;
pub(crate) use context::indicator;
use rune::{El, ScrollSpec, TextStyle, col, el, row, text};

#[derive(Default)]
pub(crate) struct Log {
    id: Option<String>,
    lines: Option<Vec<String>>,
    details: Option<RunDetails>,
    path: Option<String>,
    stats: Option<SessionStats>,
    traces: bool,
    problem: Option<String>,
}

pub(crate) fn button(usage: Option<&code_one_protocol::response_usage::ResponseUsage>) -> El {
    let label = match usage.and_then(|r| r.total) {
        Some(tokens) => format!("Activity · {tokens} tokens"),
        None => "Activity".to_owned(),
    };
    let mut control = ghost(&label, "activity").on_press(open);
    if let Some(total) = usage.and_then(|r| r.total) {
        control = control.label(format!("Activity · {total} tokens in the last response"));
    }
    control
}

pub(crate) fn open(s: &mut Workspace) {
    let id = s
        .current
        .as_ref()
        .filter(|c| !c.task.parked)
        .map(|c| c.task.id.clone());
    s.activity = Some(Log {
        id: id.clone(),
        lines: id.is_none().then(Vec::new),
        ..Default::default()
    });
    if let Some(id) = id {
        s.request(Command::Activity { id });
    }
}

pub(crate) fn receive(
    s: &mut Workspace,
    id: &str,
    value: &str,
    path: Option<String>,
    details: Option<RunDetails>,
    stats: Option<SessionStats>,
) {
    if let Some(log) = &mut s.activity
        && log.id.as_deref() == Some(id)
    {
        log.stats = stats;
        log.path = path;
        log.details = details;
        log.lines = Some(value.lines().map(str::to_owned).collect());
    }
}

pub(crate) fn refresh_if_visible(s: &mut Workspace, id: &str) {
    if s.activity.as_ref().and_then(|a| a.id.as_deref()) == Some(id) {
        s.request(Command::Activity { id: id.to_owned() });
    }
}

pub(crate) fn view(s: &Workspace, log: &Log) -> El {
    let c = &kit().c;
    let back = if log.traces {
        "Back to activity"
    } else {
        "Session"
    };
    let mut top = row().w_full().center_y().gap(5.).flex_wrap();
    if let Some(id) = &log.id {
        let export = id.clone();
        top = top.child(
            ghost("Save a copy", "activity-save")
                .disabled(s.exporting)
                .on_press_tx(move |s, tx| session_export::activity(s, tx, export.clone())),
        );
    }
    top = top.child(el().grow(1.));
    if let Some(id) = &log.id {
        if !log.traces {
            top = top.child(ghost("View traces", "activity-traces").on_press(
                |s: &mut Workspace| {
                    if let Some(log) = &mut s.activity {
                        log.traces = true;
                    }
                },
            ));
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = log.path.clone() {
            top = top.child(ghost("Open local file", "activity-open-file").on_press(
                move |s: &mut Workspace| {
                    if let Some(log) = &mut s.activity {
                        log.problem = crate::native::open_trace_file(std::path::Path::new(&path))
                            .err()
                            .map(|e| e.to_string());
                    }
                },
            ));
        }
        let refresh = id.clone();
        top = top.child(
            ghost("Refresh", "activity-refresh")
                .on_press(move |s: &mut Workspace| refresh_if_visible(s, &refresh)),
        );
    }
    // Keep navigation out of the wrapping actions row as the agent panel narrows.
    let heading = row()
        .key("activity-header")
        .w_full()
        .min_h(32.)
        .center_y()
        .gap(8.)
        .child(
            text(if log.traces {
                "Session traces"
            } else {
                "Activity"
            })
            .font(TextStyle::new(21., 600.).lh(27.))
            .color(c.text_base)
            .grow(1.)
            .shrink()
            .min_w(0.)
            .truncate(),
        )
        .child(
            ghost(back, "close-activity")
                .min_w(76.)
                .fill(c.layer_02)
                .border(1., c.border_muted)
                .on_press(|s: &mut Workspace| {
                    if let Some(log) = &mut s.activity
                        && log.traces
                    {
                        log.traces = false;
                    } else {
                        s.activity = None;
                    }
                }),
        );
    let mut body = col()
        .key("activity-log")
        .w_full()
        .grow(1.)
        .shrink()
        .min_h(0.)
        .padding(12.)
        .gap(9.)
        .child(heading)
        .children(log.id.is_some().then_some(top));
    if let Some(task) = &s.current {
        body = body.child(
            text(&task.task.title)
                .font(TextStyle::new(13., 420.))
                .color(c.text_muted)
                .truncate(),
        );
    }
    if let Some(problem) = &log.problem {
        body = body.child(text(problem).role("alert").color(c.text_base).wrap());
    }
    if log.traces {
        if let Some(path) = &log.path {
            body = body.child(
                text(path)
                    .font(TextStyle::new(12., 440.))
                    .color(c.text_muted)
                    .selectable(true)
                    .wrap(),
            );
        }
    } else {
        let mut overview = col().w_full().gap(12.).child(details::view(
            s,
            log.details.as_ref(),
            log.stats.as_ref(),
        ));
        if let Some(lines) = &log.lines
            && !lines.is_empty()
        {
            overview = overview.child(
                text("Recent activity")
                    .font(TextStyle::new(13., 600.))
                    .color(c.text_base),
            );
            for line in lines.iter().rev().take(3) {
                overview = overview.child(entry(line));
            }
        } else {
            overview = overview.child(
                text(if log.lines.is_some() {
                    "No actions recorded yet."
                } else if s.status.is_empty() {
                    "Loading activity…"
                } else {
                    &s.status
                })
                .color(c.text_muted),
            );
        }
        return body.child(
            col()
                .w_full()
                .grow(1.)
                .min_h(0.)
                .scroll(ScrollSpec::default())
                .child(overview),
        );
    }
    let count = match &log.lines {
        Some(lines) if !lines.is_empty() => lines.len(),
        Some(_) => {
            return body
                .child(text("Actions will appear here as the agent works.").color(c.text_muted));
        }
        None => {
            return body.child(
                text(if s.status.is_empty() {
                    "Loading activity…"
                } else {
                    &s.status
                })
                .color(c.text_muted),
            );
        }
    };
    let rows = col()
        .growth(rune::GrowthSpec::default())
        .key("activity-entries")
        .w_full()
        .gap(8.)
        .virtual_rows(
            count,
            60.,
            |_: &Workspace, i| i.to_string().into(),
            |s: &Workspace, i| {
                let Some(line) = s
                    .activity
                    .as_ref()
                    .and_then(|l| l.lines.as_ref())
                    .and_then(|lines| lines.get(i))
                else {
                    return el();
                };
                entry(line)
            },
        );
    body.child(
        col()
            .w_full()
            .grow(1.)
            .min_h(0.)
            .scroll(ScrollSpec::default())
            .child(rows),
    )
}

fn entry(line: &str) -> El {
    let c = &kit().c;
    let mut entry = col()
        .w_full()
        .padding(11.)
        .radius(7.)
        .fill(c.layer_01)
        .gap(3.);
    let detail = if let Some((time, event)) = line.split_once("  ") {
        entry = entry.child(
            text(time)
                .font(TextStyle::new(12., 440.))
                .selectable(true)
                .color(c.text_muted),
        );
        event
    } else {
        line
    };
    entry.child(
        text(detail)
            .font(TextStyle::new(13., 440.))
            .selectable(true)
            .wrap()
            .color(c.text_base),
    )
}
