mod connections;
use crate::{Workspace, unix_seconds as now};
use rune::{Cx, El, col, el, row, text, tok};
use serde_json::{Value, json};

#[derive(Default)]
pub struct Providers {
    connections: connections::Connections,
    catalog_generation: u64,
    generation: u64,
    state: Value,
    loading: bool,
    failed: bool,
    confirm: Option<String>,
    next_monitor: u64,
    reasoning_effort: Option<String>,
    reasoning_menu: bool,
}

impl Providers {
    pub fn refresh(&mut self) -> Value {
        self.catalog_generation = self.connections.generation();
        self.generation = self.generation.wrapping_add(1);
        self.confirm = None;
        self.state = Value::Null;
        self.loading = true;
        self.failed = false;
        json!({"action":"refresh","generation":self.generation})
    }
    pub fn receive(&mut self, value: Value) {
        if value["action"] == "connections" {
            self.connections.receive(value);
            return;
        }
        if value["generation"].as_u64() != Some(self.generation) || value["action"] != "refresh" {
            return;
        }
        self.loading = false;
        self.failed = false;
        if self.catalog_generation == self.connections.generation()
            && !self.connections.busy()
            && value["catalog"].is_object()
        {
            self.connections.apply(value["catalog"].clone());
        }
        self.state = value;
        self.next_monitor = now().saturating_add(60);
    }
    pub fn failed(&mut self) {
        self.connections.failure();
        self.generation = self.generation.wrapping_add(1);
        self.confirm = None;
        self.state = Value::Null;
        self.loading = false;
        self.failed = true;
        self.next_monitor = now().saturating_add(60);
    }
    fn action(&mut self, mut request: Value) -> Option<Value> {
        if !self.fresh() || self.loading {
            return None;
        }
        request["ticket"] = self.state["controls"]["ticket"].as_str()?.into();
        request["generation"] = self.refresh()["generation"].clone();
        Some(request)
    }
    /// The application may call this from its normal wake/poll cycle.
    /// An expired view can only trigger a fresh read, never a redemption.
    pub fn monitor_if_due(&mut self) -> Option<Value> {
        if self.generation == 0 || self.loading || now() < self.next_monitor {
            return None;
        }
        if !self.fresh() {
            return Some(self.refresh());
        }
        if self.confirm.is_some() {
            return None;
        }
        if self.state["controls"]["enabled"] == true {
            self.action(json!({"action":"monitor"}))
        } else {
            Some(self.refresh())
        }
    }
    fn fresh(&self) -> bool {
        self.state["checkedAt"]
            .as_u64()
            .is_some_and(|t| now().abs_diff(t) < 300)
    }
    /// Most constrained current bucket for the settings indicator, including genuine zero.
    pub fn remaining(&self) -> Option<u8> {
        if !self.fresh() {
            return None;
        }
        self.state["windows"]
            .as_array()?
            .iter()
            .filter(|w| w["resetsAt"].as_u64().is_none_or(|t| t > now()))
            .filter_map(|w| w["remaining"].as_u64().filter(|v| *v <= 100))
            .min()
            .map(|v| v as u8)
    }
    pub fn view(&self, _: &mut Cx<Workspace>) -> El {
        let refresh = button("Refresh", "refresh-usage")
            .disabled(self.loading)
            .on_press(|s: &mut Workspace| {
                let request = s.providers.refresh();
                s.providers_request(request);
            });
        let mut body = col().w_full().gap(14.).child(
            row()
                .w_full()
                .center_y()
                .child(crate::settings::page_title("Usage").grow(1.))
                .child(refresh),
        );
        body = body.child(label("Local Codex account"));
        if self.loading {
            body = body.child(label("Checking your plan and limits…"));
        } else if self.failed {
            body = body.child(label("Could not reach the provider service."));
        } else if let Some(reason) = self.state["error"].as_str() {
            body = body.child(label(reason));
        } else if self.state["connected"] != true {
            body = body.child(label("Refresh to check the Codex login on this computer."));
        } else if !self.fresh() {
            body = body.child(label("Usage has expired. Refresh to check your limits."));
        } else {
            let plan = self.state["plan"].as_str().unwrap_or("Plan unavailable");
            body = body
                .child(heading(&format!("ChatGPT · {plan}")))
                .child(heading("Plan limits"));
            let windows = self.state["windows"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if windows.is_empty() {
                body = body.child(label("Codex did not report any plan limits."));
            }
            for window in windows {
                body = body.child(limit(window));
            }
            if let Some(count) = self.state["availableResets"].as_u64() {
                body = body.child(label(&format!("Active Codex reset credits · {count}")));
            }
        }
        body = body.child(
            button("View usage on ChatGPT", "provider-dashboard").on_press(|s: &mut Workspace| {
                #[cfg(target_arch = "wasm32")]
                {
                    if let Some(window) = web_sys::window() {
                        let _ = window.open_with_url_and_target_and_features(
                            "https://chatgpt.com/codex/settings/usage",
                            "_blank",
                            "noopener,noreferrer",
                        );
                    }
                    let _ = s;
                }
                #[cfg(not(target_arch = "wasm32"))]
                s.providers_request(
                    json!({"action":"open_usage","generation":s.providers.generation}),
                );
            }),
        );
        for connected in self.connections.rows() {
            if !matches!(connected["auth"].as_str(), Some("Keychain" | "Environment")) {
                continue;
            }
            let Some((id, title)) = connected["id"].as_str().and_then(|id| {
                Some((
                    id,
                    match id {
                        "openai-api" => "OpenAI API usage",
                        "anthropic" => "Claude API usage",
                        "google" => "Gemini API usage",
                        "xai" => "Grok API usage",
                        _ => return None,
                    },
                ))
            }) else {
                continue;
            };
            let id = id.to_owned();
            body=body.child(button(title,&format!("usage-{id}")).on_press(move|s:&mut Workspace|
                s.providers_request(json!({"action":"open_usage","provider":id,"generation":s.providers.generation}))
            ));
        }
        if self.fresh() && self.state["controls"]["ticket"].is_string() {
            body = body.child(self.reset_controls());
        }
        body
    }
    fn reset_controls(&self) -> El {
        let enabled = self.state["controls"]["enabled"] == true;
        let p = crate::appearance::palette();
        let mut switch = row()
            .key("toggle-auto-reset")
            .role("switch")
            .label("Allow automatic usage resets")
            .checked(enabled)
            .focusable(true)
            .w(38.)
            .h(22.)
            .px(3.)
            .center_y()
            .radius(11.)
            .fill(if enabled {
                rune::oklch(0.74, 0.13, 157.)
            } else {
                p.indicator
            });
        if enabled {
            switch = switch.child(el().grow(1.));
        }
        switch = switch
            .child(el().w(16.).h(16.).radius(8.).fill(p.knob))
            .on_press(move |s: &mut Workspace| {
                if let Some(request) = s
                    .providers
                    .action(json!({"action":"auto","enabled":!enabled}))
                {
                    s.providers_request(request);
                }
            });
        let mut group = col().w_full().gap(8.).child(heading("Usage resets"));
        if let Some(message) = self.state["notice"].as_str() {
            group = group.child(label(message));
        }
        group=group.child(row().w_full().center_y().gap(12.).child(col().grow(1.).gap(4.)
            .child(heading("Automatic resets")).child(label("Use one reset when a Codex limit falls below 5% while Code: One is open."))).child(switch));
        for (index, credit) in self.state["controls"]["credits"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let Some(id) = credit["id"].as_str() else {
                continue;
            };
            let name = credit["title"].as_str().unwrap_or("Usage reset");
            let status = credit["status"].as_str().unwrap_or("unavailable");
            let mut details = col().grow(1.).gap(3.).child(heading(name));
            if let Some(at) = credit["expiresAt"].as_u64().filter(|t| *t > now()) {
                let hours = (at - now()).div_ceil(3600);
                let expiry = if hours > 48 {
                    format!("Expires in {} days", hours.div_ceil(24))
                } else {
                    format!("Expires in {hours}h")
                };
                details = details.child(label(&expiry));
            }
            let mut item = row().w_full().center_y().gap(8.).child(details);
            if status != "available" || credit["expiresAt"].as_u64().is_some_and(|t| t <= now()) {
                item = item.child(label(if status == "available" {
                    "expired"
                } else {
                    status
                }));
            } else if self.confirm.as_deref() == Some(id) {
                let id = id.to_owned();
                item = item
                    .child(label("Use this reset?"))
                    .child(
                        button("Cancel", &format!("cancel-reset-{index}"))
                            .on_press(|s: &mut Workspace| s.providers.confirm = None),
                    )
                    .child(
                        button("Confirm reset", &format!("confirm-reset-{index}")).on_press(
                            move |s: &mut Workspace| {
                                if s.providers.confirm.as_deref() == Some(id.as_str())
                                    && let Some(request) = s.providers.action(
                                        json!({"action":"redeem","credit":id,"confirmed":true}),
                                    )
                                {
                                    s.providers_request(request);
                                }
                            },
                        ),
                    );
            } else {
                let id = id.to_owned();
                item = item.child(button("Use reset", &format!("use-reset-{index}")).on_press(
                    move |s: &mut Workspace| {
                        if s.providers.fresh() {
                            s.providers.confirm = Some(id.clone());
                        }
                    },
                ));
            }
            group = group.child(item);
        }
        group
    }
}
fn label(value: &str) -> El {
    text(value.to_owned())
        .font(tok::type_::LABEL)
        .color(crate::appearance::palette().text_secondary)
}
fn heading(value: &str) -> El {
    text(value.to_owned())
        .font(tok::type_::TITLE)
        .color(crate::appearance::palette().text)
}
fn button(title: &str, key: &str) -> El {
    el().key(key)
        .role("button")
        .label(title)
        .focusable(true)
        .w_fit()
        .h(32.)
        .px(12.)
        .center()
        .radius(6.)
        .fill(crate::appearance::palette().control_off)
        .hover(crate::appearance::kit().c.hover)
        .press(crate::appearance::kit().c.pressed)
        .child(
            text(title.to_owned())
                .font(tok::type_::LABEL)
                .color(crate::appearance::palette().text),
        )
}
fn limit(window: &Value) -> El {
    let p = crate::appearance::palette();
    let name = match window["minutes"].as_u64() {
        Some(10080) => "Weekly limit".into(),
        Some(300) => "5-hour limit".into(),
        Some(n) if n % 60 == 0 => format!("{}-hour limit", n / 60),
        Some(n) => format!("{n}-minute limit"),
        None => "Usage limit".into(),
    };
    let bucket = window["bucket"].as_str().unwrap_or("Codex");
    let timestamp = window["resetsAt"].as_u64();
    let now = now();
    let reset = timestamp
        .map(|at| {
            if at <= now {
                return "Reset time reached · refresh usage".into();
            }
            let remaining = at - now;
            if remaining > 24 * 60 * 60 {
                let hours = remaining / 60 / 60;
                format!("Resets in {}d {}h", hours / 24, hours % 24)
            } else {
                let minutes = remaining.div_ceil(60);
                format!("Resets in {}h {}m", minutes / 60, minutes % 60)
            }
        })
        .unwrap_or_else(|| "Reset time unavailable".into());
    let current = timestamp.is_none_or(|at| at > now);
    let value = window["remaining"]
        .as_u64()
        .filter(|v| *v <= 100 && current);
    let mut card = col()
        .w_full()
        .radius(8.)
        .padding(12.)
        .gap(6.)
        .fill(p.card)
        .child(
            row()
                .w_full()
                .child(heading(&name).grow(1.))
                .child(label(bucket)),
        )
        .child(label(&reset));
    if let Some(expiry) = timestamp.filter(|at| *at > now).and_then(expiry_date) {
        card = card.child(label(&format!("Expires {expiry}")));
    }
    if let Some(n) = value {
        let color = if n <= 10 {
            rune::oklch(0.67, 0.21, 27.)
        } else {
            rune::oklch(0.77, 0.14, 157.)
        };
        let mut track = row().w_full().h(5.).radius(2.).fill(p.control_off);
        if n > 0 {
            track = track.child(el().grow(n as f32).h(5.).radius(2.).fill(color));
        }
        if n < 100 {
            track = track.child(el().grow((100 - n) as f32).h(5.));
        }
        card = card.child(label(&format!("{n}% left"))).child(track);
    }
    card
}
fn expiry_date(timestamp: u64) -> Option<String> {
    use chrono::TimeZone;

    chrono::Local
        .timestamp_opt(i64::try_from(timestamp).ok()?, 0)
        .single()
        .map(|date| date.format("%b %-d, %Y at %-I:%M %p %Z").to_string())
}
