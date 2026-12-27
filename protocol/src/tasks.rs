use serde::{Deserialize, Serialize};

pub const MAX_MARKDOWN_IMPORT: usize = 8 * 1024 * 1024;
pub const COMMAND: &str = "/api/command";

#[derive(Clone, Serialize, Deserialize)]
pub struct RunRequest {
    #[serde(default)]
    pub editor_layout: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<DraftVersion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor: Option<EditorContext>,
    pub id: String,
    pub task: String,
    pub message: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    pub host: Option<String>,
}

/// Relative editor paths provide context, never authority to open a directory.
#[derive(Clone, Serialize, Deserialize)]
pub struct EditorContext {
    #[serde(default)]
    pub scope: Option<String>,
    pub root: usize,
    pub active: Option<String>,
    pub open_files: Vec<String>,
    #[serde(default)]
    pub unsaved_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<Box<EditorSnapshot>>,
}

pub const MAX_EDITOR_SNAPSHOT: usize = 64 * 1024;

/// The active, possibly unsaved buffer at send time. Positions are one-based;
/// selection ends are exclusive. This is input data, never filesystem authority.
#[derive(Clone, Serialize, Deserialize)]
pub struct EditorSnapshot {
    pub text: String,
    pub start_line: usize,
    pub start_column: usize,
    pub truncated: bool,
    pub cursor: Option<[usize; 2]>,
    pub selections: Vec<[usize; 4]>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct DraftVersion {
    pub draft: String,
    pub last_user: Option<i64>,
}
pub const STALE_SEND: &str =
    "This task changed in another client. Review the conversation before sending.";
#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Command {
    Checkouts {
        project: String,
    },
    DraftCheckout {
        id: String,
        previous: Option<String>,
        folder: Option<String>,
    },
    FindText {
        id: String,
        query: String,
        after: Option<crate::transcript::Cursor>,
        reverse: bool,
        ticket: u64,
    },
    ForkPoints {
        source: String,
        query: String,
        before: Option<i64>,
    },
    ForkSession {
        source: String,
        id: String,
        point: i64,
    },
    PutPicture {
        task: String,
        picture: crate::images::Picture,
    },
    GetPicture {
        id: String,
    },
    PromptHistory {
        project: Option<String>,
        ticket: u64,
    },
    FileMention {
        request: crate::mentions::Request,
    },
    Bootstrap,
    Permissions {
        request: serde_json::Value,
    },
    Management {
        request: serde_json::Value,
    },
    Editor {
        request: serde_json::Value,
    },
    Restore,
    Changes {
        since: i64,
        current: Option<String>,
    },
    RefreshTask {
        id: String,
    },
    Home,
    Activity {
        id: String,
    },
    ImportMarkdown {
        id: String,
        name: String,
        markdown: String,
        project: Option<String>,
    },
    ExportSession {
        id: String,
    },
    Providers {
        request: serde_json::Value,
    },
    Projects {
        request: serde_json::Value,
    },
    StartRun {
        #[serde(flatten)]
        request: RunRequest,
    },
    WatchRun {
        id: String,
        revision: i64,
    },
    ReadRun {
        id: String,
    },
    CancelRun {
        id: String,
    },
    Park {
        #[serde(default)]
        folder: Option<String>,
        id: String,
        text: String,
        mode: String,
        project: Option<String>,
    },
    Promote {
        id: String,
        previous: String,
        text: String,
    },
    DiscardParked {
        id: String,
    },
    Organize {
        id: String,
        edit: InboxEdit,
    },
    DeleteSession {
        id: String,
        token: String,
    },
    UndoDeleteSession {
        id: String,
        token: String,
    },
    Archive {
        id: String,
    },
    RestoreArchive {
        id: Option<String>,
    },
    DeleteArchived {
        id: Option<String>,
    },
    Remember {
        #[serde(default)]
        pane: Option<Pane>,
        selected: Option<String>,
        editor: bool,
    },
    List {
        archived: bool,
    },
    Create {
        #[serde(default)]
        scope: Option<CreateScope>,
        #[serde(default)]
        mode: Option<String>,
        id: String,
        prompt: String,
    },
    History {
        id: String,
        anchor: i64,
        older: bool,
    },
    Open {
        id: String,
    },
    Draft {
        #[serde(default)]
        parked: bool,
        id: String,
        previous: String,
        text: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TaskChange {
    Closed {
        archived: bool,
    },
    Updated {
        draft: Option<String>,
        history: bool,
        permissions: bool,
    },
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Checkout {
    pub id: String,
    pub path: String,
    pub branch: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct CreateScope {
    #[serde(default)]
    pub folder: Option<String>,
    pub project: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Pane {
    pub open: bool,
    pub width: u16,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxEdit {
    Rename(String),
    Pin(bool),
    Unread(bool),
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Task {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_since_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_attention: bool,
    #[serde(default)]
    pub parked: bool,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub unread: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub id: String,
    pub title: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Message {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<crate::pastes::SentAttachment>>,
    pub role: String,
    pub text: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Run {
    #[serde(default)]
    pub segment: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<String>,
    pub revision: i64,
    pub id: String,
    pub task: String,
    pub state: String,
    pub text: String,
    pub error: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Conversation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<String>,
    #[serde(default)]
    pub last_user: Option<i64>,
    pub project: Option<String>,
    pub latest_run: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<crate::response_usage::ResponseUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_usage: Option<crate::response_usage::ResponseUsage>,
    pub task: Task,
    pub draft: String,
    pub messages: Vec<Message>,
    pub older: Option<i64>,
    pub newer: Option<i64>,
}
#[derive(Serialize, Deserialize)]
pub struct ForkPoint {
    pub sequence: i64,
    pub preview: String,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Reply {
    Checkouts(Vec<Checkout>),
    DeleteWindow {
        remaining_ms: i64,
    },
    TextMatch(Option<(crate::transcript::Match, crate::transcript::Page)>),
    ForkPoints {
        rows: Vec<ForkPoint>,
        more: bool,
    },
    PictureSaved,
    Picture(crate::images::Picture),
    PromptHistory(Vec<String>),
    FileMention(crate::mentions::Result),
    Bootstrap(Vec<Reply>),
    Permissions(serde_json::Value),
    SessionExport(serde_json::Value),
    Activity {
        id: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default)]
        details: Option<Box<crate::response_usage::RunDetails>>,
        #[serde(default)]
        stats: Option<crate::response_usage::SessionStats>,
    },
    Home {
        skills: Vec<String>,
        unread: Vec<Task>,
    },
    Run(Run),
    Providers(serde_json::Value),
    Projects(serde_json::Value),
    Management(serde_json::Value),
    Editor(serde_json::Value),
    View {
        #[serde(default)]
        pane: Option<Pane>,
        selected: Option<String>,
        editor: bool,
    },
    Changes {
        revision: i64,
        inbox: bool,
        current: Option<TaskChange>,
    },
    Tasks(Vec<Task>),
    Conversation(Box<Conversation>),
    Saved,
}

pub fn bootstrap_requests() -> [Command; 4] {
    [
        Command::List { archived: false },
        Command::Restore,
        Command::Home,
        Command::Projects {
            request: serde_json::json!({"action":"projects.list"}),
        },
    ]
}
