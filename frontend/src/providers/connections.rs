use super::{Providers, button, heading, label, now};
use crate::Workspace;
use rune::{Cx, El, ScrollSpec, TextEdit, col, el, row, text_input, tok};
use serde_json::{Value, json};

#[derive(Default)]
pub(super) struct Connections {
    catalog: Value,
    received: u64,
    generation: u64,
    busy: bool,
    error: String,
    form: Option<String>,
    key: TextEdit,
    host: TextEdit,
    picker: bool,
}
pub(crate) fn name(id: &str) -> &str {
    match id {
        "codex" => "ChatGPT subscription",
        "openai-api" => "OpenAI API",
        "anthropic" => "Claude",
        "google" => "Gemini",
        "xai" => "Grok",
        "ollama" => "Ollama",
        _ => id,
    }
}
impl Connections {
    pub(super) fn generation(&self) -> u64 {
        self.generation
    }
    pub(super) fn busy(&self) -> bool {
        self.busy
    }
    pub(super) fn apply(&mut self, catalog: Value) {
        self.catalog = catalog;
        self.received = now();
    }
    pub(super) fn failure(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.catalog = Value::Null;
        self.busy = false;
        self.key.replace_text("");
        self.form = None;
        self.picker = false;
    }
    pub(super) fn rows(&self) -> &[Value] {
        self.catalog["rows"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
    fn models<'a>(&self, row: &'a Value) -> &'a [Value] {
        if now().saturating_sub(self.received) >= row["validFor"].as_u64().unwrap_or(0) {
            return &[];
        }
        row["models"].as_array().map(Vec::as_slice).unwrap_or(&[])
    }
    fn request(&mut self, mut input: Value) -> Value {
        self.generation = self.generation.wrapping_add(1);
        input["generation"] = json!(self.generation);
        self.busy = true;
        self.error.clear();
        self.picker = false;
        input
    }
    pub(super) fn receive(&mut self, reply: Value) {
        if reply["generation"] != self.generation {
            return;
        }
        self.busy = false;
        self.error = reply["error"].as_str().unwrap_or("").to_owned();
        self.apply(reply["catalog"].clone());
    }
    fn selection(&self) -> Option<(&Value, &Value)> {
        if self.busy {
            return None;
        }
        let choice = &self.catalog["selection"];
        let id = if choice.is_null() {
            "codex"
        } else {
            choice["provider"].as_str()?
        };
        let row = self
            .rows()
            .iter()
            .find(|r| r["id"] == id && (choice.is_null() || r["host"] == choice["host"]))?;
        let list = self.models(row);
        let model = if choice.is_null() {
            list.iter().find(|m| m["default"] == true).or(list.first())
        } else {
            list.iter().find(|m| m["id"] == choice["model"])
        }?;
        Some((row, model))
    }
    fn selected_reasoning_efforts(&self) -> Vec<String> {
        let Some((row, model)) = self.selection() else {
            return Vec::new();
        };
        match row["id"].as_str().unwrap_or_default() {
            "codex" => model["reasoningEfforts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            "openai-api" => {
                let id = model["id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if id.starts_with("gpt-5") || id.starts_with("gpt-6") {
                    let mut efforts =
                        vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()];
                    if id.starts_with("gpt-6") {
                        efforts.push("xhigh".to_owned());
                    }
                    efforts
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        }
    }
}
fn send(s: &mut Workspace, input: Value) {
    if input["action"] == "choose" {
        s.providers.reasoning_effort = None;
        s.providers.reasoning_menu = false;
    }
    let req = s.providers.connections.request(input);
    s.providers_request(req);
}

impl Providers {
    pub(crate) fn choose_model(&mut self) {
        self.connections.picker = true;
    }
    pub fn connections_refresh(&mut self) -> Value {
        self.connections.request(json!({"action":"connections"}))
    }
    pub fn selection(&self) -> Option<(&str, &str)> {
        let (row, model) = self.connections.selection()?;
        Some((row["id"].as_str()?, model["id"].as_str()?))
    }
    pub(crate) fn selected_window(
        &self,
    ) -> Option<code_one_protocol::response_usage::ContextLimit> {
        let (_, m) = self.connections.selection()?;
        serde_json::from_value(m["context"].clone()).ok()
    }
    pub fn selection_host(&self) -> Option<&str> {
        let (row, _) = self.connections.selection()?;
        if row["id"] == "ollama" {
            row["host"].as_str()
        } else {
            None
        }
    }
    pub(crate) fn reasoning_effort(&self) -> Option<&str> {
        let options = self.connections.selected_reasoning_efforts();
        self.reasoning_effort
            .as_deref()
            .filter(|effort| options.iter().any(|option| option == effort))
    }
    pub(crate) fn reasoning_picker(&self) -> Option<El> {
        let options = self.connections.selected_reasoning_efforts();
        if options.is_empty() {
            return None;
        }
        let selected = self.reasoning_effort();
        let label = selected.map_or("Auto", reasoning_label);
        let trigger = crate::composer::picker(
            "chat-reasoning-effort",
            None,
            &format!("Reasoning · {label}"),
            false,
        )
        .help("Choose how much reasoning the selected model should use")
        .on_press(|s: &mut Workspace| {
            s.providers.reasoning_menu = !s.providers.reasoning_menu;
        });
        let mut pane = col().w_fit().shrink().min_w(0.).child(trigger);
        if !self.reasoning_menu {
            return Some(pane);
        }
        let mut menu = col().w_full().gap(2.).child(heading("Reasoning effort"));
        for effort in
            std::iter::once(None).chain(options.iter().map(|effort| Some(effort.as_str())))
        {
            let caption = effort.map_or("Auto", reasoning_label);
            let value = effort.map(str::to_owned);
            let picked = selected == effort;
            menu = menu.child(
                crate::composer::choice(caption, &format!("reasoning-{caption}"), picked).on_press(
                    move |s: &mut Workspace| {
                        s.providers.reasoning_effort = value.clone();
                        s.providers.reasoning_menu = false;
                    },
                ),
            );
        }
        pane = pane.child(
            crate::composer::menu("chat-reasoning-effort", 190.)
                .role("menu")
                .modal(true, |s: &mut Workspace| s.providers.reasoning_menu = false)
                .focus_return("chat-reasoning-effort")
                .child(menu),
        );
        Some(pane)
    }
    pub fn chat_picker(&self, expanded_label: bool) -> El {
        let c = &self.connections;
        let selected = c.selection();
        let title = selected
            .and_then(|(_, model)| model["name"].as_str())
            .unwrap_or("Choose model");
        let provider = selected.and_then(|(row, _)| row["id"].as_str()).map(|id| {
            if matches!(id, "codex" | "openai-api") {
                "OpenAI"
            } else {
                name(id)
            }
        });
        let mut pane = if expanded_label {
            col().w_full()
        } else {
            col().w_fit()
        }
        .shrink()
        .min_w(0.)
        .child(
            crate::composer::picker("chat-model", provider, title, expanded_label)
                .label("Choose AI model")
                .on_press(|s: &mut Workspace| {
                    s.providers.connections.picker = !s.providers.connections.picker;
                }),
        );
        if !c.picker {
            return pane;
        }
        let mut menu = col().w_full().gap(2.);
        for row in c.rows() {
            let Some(id) = row["id"].as_str() else {
                continue;
            };
            let models = c.models(row);
            menu = menu.child(heading(name(id))).child(el().h(8.));
            if models.is_empty() {
                menu = menu.child(
                    crate::composer::option("Unavailable", &format!("disabled-{id}"))
                        .disabled(true)
                        .opacity(0.48),
                );
            }
            for model in models {
                let Some(model_id) = model["id"].as_str() else {
                    continue;
                };
                let request =
                    json!({"action":"choose","provider":id,"model":model_id,"host":row["host"]});
                let picked = selected.is_some_and(|(provider, current)| {
                    provider["id"] == row["id"]
                        && provider["host"] == row["host"]
                        && current["id"] == model["id"]
                });
                menu = menu.child(
                    crate::composer::choice(
                        model["name"].as_str().unwrap_or(model_id),
                        &format!("model-{id}-{model_id}"),
                        picked,
                    )
                    .on_press(move |s: &mut Workspace| send(s, request.clone())),
                );
            }
        }
        if c.rows().is_empty() {
            menu = menu.child(label("Check connections in Settings."));
        }
        pane = pane.child(
            crate::composer::menu("chat-model", 270.)
                .role("menu")
                .modal(true, |s: &mut Workspace| {
                    s.providers.connections.picker = false
                })
                .focus_return("chat-model")
                .max_h(260.)
                .scroll(ScrollSpec::default())
                .child(menu),
        );
        pane
    }
    pub fn connections_view(&self, _: &mut Cx<Workspace>) -> El {
        let c = &self.connections;
        let p = crate::appearance::palette();
        let mut body = col().w_full().gap(12.).child(
            row()
                .w_full()
                .center_y()
                .child(crate::settings::page_title("Providers").grow(1.))
                .child(
                    button("Refresh", "provider-connections-refresh")
                        .disabled(c.busy)
                        .on_press(|s: &mut Workspace| send(s, json!({"action":"connections"}))),
                ),
        );
        if c.busy {
            body = body.child(label("Checking provider settings…"));
        }
        if !c.error.is_empty() {
            body = body.child(label(&c.error));
        }
        if c.rows().is_empty() && !c.busy {
            body = body.child(label("Refresh to load provider connections."));
        }
        for entry in c.rows() {
            let row = entry;
            let Some(id) = row["id"].as_str() else {
                continue;
            };
            let host = row["host"].as_str().unwrap_or("");
            let auth = row["auth"].as_str().unwrap_or("Unavailable");
            let models = c.models(row);
            let verified = row["models"].is_array()
                && now().saturating_sub(c.received) < row["validFor"].as_u64().unwrap_or(0);
            let status = if verified {
                format!(
                    "Verified · {} {}",
                    models.len(),
                    if models.len() == 1 { "model" } else { "models" }
                )
            } else {
                format!("{auth} · Unverified")
            };
            let mut card = col()
                .w_full()
                .gap(7.)
                .radius(8.)
                .padding(12.)
                .fill(p.card)
                .child(
                    row_el()
                        .w_full()
                        .child(heading(name(id)).grow(1.))
                        .child(label(&status)),
                );
            card = card.child(label(if id == "codex" {
                "Uses the account signed in to Codex on this computer."
            } else {
                host
            }));
            let check = json!({"action":"check","provider":id});
            let mut actions = row_el().child(
                button("Verify connection", &format!("check-{id}"))
                    .disabled(c.busy || auth == "Missing key")
                    .opacity(if c.busy || auth == "Missing key" {
                        0.48
                    } else {
                        1.
                    })
                    .on_press(move |s: &mut Workspace| send(s, check.clone())),
            );
            if id != "codex" {
                let id = id.to_owned();
                let host = host.to_owned();
                actions = actions.child(
                    button("Configure", &format!("edit-{id}"))
                        .disabled(c.busy)
                        .on_press(move |s: &mut Workspace| {
                            let c = &mut s.providers.connections;
                            c.key.replace_text("");
                            c.host.replace_text(host.clone());
                            c.form = if c.form.as_deref() == Some(id.as_str()) {
                                None
                            } else {
                                Some(id.clone())
                            };
                        }),
                );
            }
            card = card.child(actions);
            if c.form.as_deref() == Some(id) {
                card = card.child(self.connection_form(row));
            }
            body = body.child(card);
        }
        body
    }
    fn connection_form(&self, row: &Value) -> El {
        let c = &self.connections;
        let p = crate::appearance::palette();
        let id = row["id"].as_str().unwrap_or("");
        let host = row["host"].as_str().unwrap_or("");
        let mut form = col().w_full().gap(6.);
        if id == "ollama" {
            let edit = text_input(&c.host, tok::type_::BODY)
                .key("ollama-address")
                .label("Ollama server address")
                .w_full()
                .h(36.)
                .padding(8.)
                .fill(p.bg)
                .color(p.text)
                .on_edit(|s: &mut Workspace| &mut s.providers.connections.host);
            form = form.child(label("Server address")).child(edit).child(
                button("Save address", "save-ollama-address")
                    .disabled(c.busy)
                    .on_press(|s: &mut Workspace| {
                        let host = s.providers.connections.host.text.clone();
                        s.providers.connections.form = None;
                        send(s, json!({"action":"set_host","host":host}));
                    }),
            );
        }
        if row["canStore"] == true {
            let secret = text_input(&c.key, tok::type_::BODY)
                .secure()
                .key("provider-api-key")
                .label("API key")
                .placeholder("API key", p.text_secondary)
                .w_full()
                .h(36.)
                .padding(8.)
                .fill(p.bg)
                .color(p.text)
                .on_edit(|s: &mut Workspace| &mut s.providers.connections.key);
            let (id, host) = (id.to_owned(), host.to_owned());
            form = form
                .child(label("Save an API key to this computer’s Keychain."))
                .child(secret)
                .child(
                    button("Save key", "save-provider-key")
                        .disabled(c.busy || c.key.text.trim().is_empty())
                        .on_press(move |s: &mut Workspace| {
                            let c = &mut s.providers.connections;
                            let key = std::mem::take(&mut c.key.text);
                            c.key.replace_text("");
                            c.form = None;
                            send(
                                s,
                                json!({"action":"set_key","provider":id,"host":host,"key":key}),
                            );
                        }),
                );
        }
        if let Some(env) = row["environment"].as_str() {
            form = form.child(label(&format!("Environment variable · {env}")));
        }
        if row["auth"] == "Keychain" {
            let request = json!({"action":"forget_key","provider":id,"host":host});
            form = form.child(
                button("Remove saved key", "forget-provider-key")
                    .disabled(c.busy)
                    .on_press(move |s: &mut Workspace| send(s, request.clone())),
            );
        }
        form
    }
}
fn reasoning_label(effort: &str) -> &'static str {
    match effort {
        "minimal" => "Minimal",
        "low" => "Low",
        "medium" => "Medium",
        "high" => "High",
        "xhigh" => "Extra high",
        "max" => "Maximum",
        other => {
            let _ = other;
            "Custom"
        }
    }
}

#[cfg(test)]
mod reasoning_tests {
    use super::*;

    #[test]
    fn codex_reasoning_options_follow_the_selected_models_catalog() {
        let mut connections = Connections {
            received: now(),
            catalog: json!({
                "selection":{"provider":"codex","host":"","model":"gpt-6.3-astra"},
                "rows":[{"id":"codex","host":"","validFor":300,"models":[{
                    "id":"gpt-6.3-astra","reasoningEfforts":["low","medium","high","xhigh"]
                }]}]
            }),
            ..Default::default()
        };
        assert_eq!(
            connections.selected_reasoning_efforts(),
            ["low", "medium", "high", "xhigh"]
        );
        connections.catalog["rows"][0]["models"][0]["reasoningEfforts"] = json!(["low"]);
        assert_eq!(connections.selected_reasoning_efforts(), ["low"]);
    }

    #[test]
    fn openai_api_reasoning_controls_are_limited_to_reasoning_model_families() {
        let connections = Connections {
            received: now(),
            catalog: json!({
                "selection":{"provider":"openai-api","host":"","model":"gpt-6.2-astra"},
                "rows":[{"id":"openai-api","host":"","validFor":300,"models":[{
                    "id":"gpt-6.2-astra"
                }]}]
            }),
            ..Default::default()
        };
        assert_eq!(
            connections.selected_reasoning_efforts(),
            ["low", "medium", "high", "xhigh"]
        );
    }
}
fn row_el() -> El {
    row().gap(6.).center_y()
}
