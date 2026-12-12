use super::*;
use code_one_protocol::tasks::Conversation;
use uuid::Uuid;

fn create(store: &Store) -> String {
    let id = Uuid::new_v4().to_string();
    let cmd = Command::Create {
        scope: None,
        id: id.clone(),
        prompt: "A private sample".into(),
        mode: None,
    };
    assert!(matches!(
        store.run_from(cmd, false),
        Ok(Reply::Conversation(_))
    ));
    id
}
fn open(store: &Store, cmd: Command) -> Conversation {
    match store.run_from(cmd, false).unwrap() {
        Reply::Conversation(value) => *value,
        _ => panic!("expected a conversation"),
    }
}

#[test]
fn paging_preserves_message_order_and_draft_on_reopen() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::open(home.path()).unwrap();
    let id = create(&store);
    let mut db = store.0.lock().unwrap();
    let tx = db.transaction().unwrap();
    for i in 0..155 {
        tx.execute(
            "INSERT INTO message(task_id,role,body) VALUES(?1,'assistant',?2)",
            params![id, i.to_string()],
        )
        .unwrap();
    }
    tx.commit().unwrap();
    drop(db);
    store
        .run_from(
            Command::Draft {
                parked: false,
                id: id.clone(),
                previous: String::new(),
                text: "Continue here".into(),
            },
            false,
        )
        .unwrap();
    let newest = open(&store, Command::Open { id: id.clone() });
    let previous = open(
        &store,
        Command::History {
            id: id.clone(),
            anchor: newest.older.unwrap(),
            older: true,
        },
    );
    assert_eq!(previous.messages.last().unwrap().text, "94");
    assert_eq!(newest.messages.first().unwrap().text, "95");
    let again = open(
        &store,
        Command::History {
            id: id.clone(),
            anchor: previous.newer.unwrap(),
            older: false,
        },
    );
    assert_eq!(again.messages.last().unwrap().text, "154");
    drop(store);
    let store = Store::open(home.path()).unwrap();
    assert_eq!(open(&store, Command::Open { id }).draft, "Continue here");
}

#[test]
fn bulk_archival_actions_update_private_logs_and_preserve_active_tasks() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::open(home.path()).unwrap();
    let id = create(&store);
    let active = create(&store);
    let log = home.path().join("activity").join(format!("{id}.log"));
    let archive = || {
        store
            .run_from(Command::Archive { id: id.clone() }, false)
            .unwrap()
    };
    archive();
    assert!(
        std::fs::read_to_string(&log)
            .unwrap()
            .contains("Task archived")
    );
    store
        .run_from(Command::RestoreArchive { id: None }, false)
        .unwrap();
    assert!(
        std::fs::read_to_string(&log)
            .unwrap()
            .contains("Task restored")
    );
    archive();
    store
        .run_from(Command::DeleteArchived { id: None }, false)
        .unwrap();
    assert!(!log.exists());
    assert!(store.run_from(Command::Open { id }, false).is_err());
    assert_eq!(open(&store, Command::Open { id: active }).messages.len(), 1);
}

#[test]
fn restarted_tool_reviews_preserve_each_result_once_without_replay() {
    let profile = tempfile::tempdir().unwrap();
    let db = Store::open_database(profile.path()).unwrap();
    crate::runs::init(&db).unwrap();
    db.execute_batch(
        "INSERT INTO task(id,title) VALUES('task','Restart fixture');
         INSERT INTO agent_run(id,task_id,state) VALUES('run','task','awaiting_approval');
         INSERT INTO tool_review(id,task,run,project,root,identity,mode,proposal,state)
         VALUES ('first','task','run','project','','','plan','{\"tool\":\"read_file\"}','executing');",
    ).unwrap();
    db.execute(
        "UPDATE tool_review SET state='succeeded',output='fixture' WHERE id='first'",
        [],
    )
    .unwrap();
    // Old builds could persist the result before writing its transcript entry.
    db.execute_batch(
        "DELETE FROM tool_receipt;
         INSERT INTO tool_review(id,task,run,project,root,identity,mode,proposal,state,output)
         SELECT 'second',task,run,project,root,identity,mode,proposal,state,output FROM tool_review WHERE id='first';
         INSERT INTO tool_review(id,task,run,project,root,identity,mode,proposal,state)
         SELECT 'unfinished',task,run,project,root,identity,mode,proposal,'executing' FROM tool_review WHERE id='first';",
    ).unwrap();
    drop(db);
    for _ in 0..2 {
        let store = Store::open(profile.path()).unwrap();
        let db = store.0.lock().unwrap();
        let counts: (i64, i64) = db.query_row(
            "SELECT (SELECT count(*) FROM message WHERE role='tool' AND body=?1),(SELECT count(*) FROM tool_receipt)",
            ["read_file · succeeded\nfixture"], |r| Ok((r.get(0)?, r.get(1)?)),
        ).unwrap();
        assert_eq!(counts, (2, 2));
        for sql in [
            "SELECT state FROM tool_review WHERE id='unfinished'",
            "SELECT state FROM agent_run WHERE id='run'",
        ] {
            assert_eq!(
                db.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap(),
                "interrupted"
            );
        }
    }
}

#[test]
fn starting_in_a_secondary_folder_uses_that_folder_as_the_new_tasks_primary() {
    use code_one_backend::projects;
    let home = tempfile::tempdir().unwrap();
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let store = Store::open(home.path()).unwrap();
    let mut db = store.0.lock().unwrap();
    let initial = projects::start_in_folder(&mut db, first.path()).unwrap();
    let original = initial["selected"].as_str().unwrap();
    projects::grant_selected(&db, original, second.path()).unwrap();
    let selected = projects::start_in_folder(&mut db, second.path()).unwrap();
    let id = selected["selected"].as_str().unwrap();
    assert_ne!(id, original);
    assert_eq!(
        projects::scope(&db, id).unwrap(),
        vec![second.path().canonicalize().unwrap()]
    );
    assert_eq!(
        projects::start_in_folder(&mut db, second.path()).unwrap()["selected"],
        id
    );
    drop(db);
    let task = create(&store);
    assert_eq!(
        open(&store, Command::Open { id: task }).project.as_deref(),
        Some(id)
    );
}

#[test]
fn concurrent_drafts_are_conditional_and_never_revive_archived_tasks() {
    use code_one_protocol::tasks::TaskChange;
    let home = tempfile::tempdir().unwrap();
    let store = Store::open(home.path()).unwrap();
    let id = create(&store);
    let read = |since| match store
        .run_from(
            Command::Changes {
                since,
                current: Some(id.clone()),
            },
            false,
        )
        .unwrap()
    {
        Reply::Changes {
            revision,
            current,
            inbox,
        } => (revision, current, inbox),
        _ => panic!("expected changes"),
    };
    let draft = |previous: &str, text: &str| {
        store.run_from(
            Command::Draft {
                parked: false,
                id: id.clone(),
                previous: previous.into(),
                text: text.into(),
            },
            false,
        )
    };
    let (base, _, _) = read(0);
    draft("", "native").unwrap();
    assert!(draft("", "web").is_err());
    draft("", "native").unwrap();
    let (next, current, inbox) = read(base);
    assert!(!inbox);
    assert!(
        matches!(current,Some(TaskChange::Updated{draft:Some(d),history:false,permissions:false}) if d=="native")
    );
    assert!(read(next).1.is_none());
    store
        .run_from(Command::Archive { id: id.clone() }, false)
        .unwrap();
    assert!(draft("native", "late web edit").is_err());
    let (closed, current, inbox) = read(next);
    assert!(inbox);
    assert!(matches!(
        current,
        Some(TaskChange::Closed { archived: true })
    ));
    store
        .run_from(
            Command::DeleteArchived {
                id: Some(id.clone()),
            },
            false,
        )
        .unwrap();
    assert!(matches!(
        read(closed).1,
        Some(TaskChange::Closed { archived: false })
    ));
}

#[test]
fn prompt_recall_is_scoped_and_byte_bounded() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::open(home.path()).unwrap();
    let personal = create(&store);
    let scoped = create(&store);
    {
        let db = store.0.lock().unwrap();
        db.execute("INSERT INTO local_project VALUES('work','Work')", [])
            .unwrap();
        db.execute("INSERT INTO task_project VALUES(?1,'work')", [&scoped])
            .unwrap();
        for (task, role, text) in [
            (&personal, "user", "personal"),
            (&scoped, "assistant", "answer"),
            (&scoped, "user", "newest"),
            (&scoped, "user", "newest"),
        ] {
            db.execute(
                "INSERT INTO message(task_id,role,body) VALUES(?1,?2,?3)",
                params![task, role, text],
            )
            .unwrap();
        }
        db.execute("UPDATE task SET draft='unfinished' WHERE id=?1", [scoped])
            .unwrap();
    }
    let recall = |project| match store
        .run_from(Command::PromptHistory { project, ticket: 1 }, false)
        .unwrap()
    {
        Reply::PromptHistory(rows) => rows,
        _ => panic!("expected prompt history"),
    };
    assert_eq!(recall(Some("work".into())), ["newest", "A private sample"]);
    assert_eq!(recall(None), ["personal", "A private sample"]);
    {
        let db = store.0.lock().unwrap();
        for n in 0..6 {
            let full = format!(
                "{n}{}",
                "a".repeat(code_one_protocol::pastes::MAX_DRAFT_BYTES / 4 - 1)
            );
            db.execute(
                "INSERT INTO message(task_id,role,body) VALUES(?1,'user',?2)",
                params![personal, full],
            )
            .unwrap();
        }
    }
    let rows = recall(None);
    assert_eq!(rows.len(), 4);
    assert!(rows[0].starts_with('5'));
}

#[test]
fn images_are_preserved_across_recalled_prompts_then_deleted_with_the_final_reference() {
    use code_one_protocol::images::{Picture, wire};
    let home = tempfile::tempdir().unwrap();
    let store = Store::open(home.path()).unwrap();
    let owner = create(&store);
    let other = create(&store);
    let id = Uuid::new_v4().to_string();
    let pic=Picture{id:id.clone(),name:"fixture.png".into(),mime:String::new(),data:"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGPo7+8HAANeAa7uNixnAAAAAElFTkSuQmCC".into()};
    let mut truncated = pic.clone();
    truncated.data = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1Pe".into();
    assert!(code_one_backend::images::put(&store.0, &owner, &truncated).is_err());
    code_one_backend::images::put(&store.0, &owner, &pic).unwrap();
    let db = store.0.lock().unwrap();
    let typed = wire("Review", std::slice::from_ref(&id));
    db.execute(
        "UPDATE task SET draft=?2 WHERE id=?1",
        params![other, typed],
    )
    .unwrap();
    db.execute("DELETE FROM task WHERE id=?", [&owner]).unwrap();
    assert_eq!(
        code_one_backend::images::get(&db, &id).unwrap().data,
        pic.data
    );
    db.execute("DELETE FROM task WHERE id=?", [&other]).unwrap();
    assert!(code_one_backend::images::get(&db, &id).is_err());
}

#[test]
fn session_fork_copies_the_committed_prefix_without_replaying_actions_or_grants() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::open(home.path()).unwrap();
    let source = create(&store);
    let fork = Uuid::new_v4().to_string();
    let foreign = create(&store);
    let point = {
        let db = store.0.lock().unwrap();
        db.execute("INSERT INTO local_project VALUES('p','Work')", [])
            .unwrap();
        db.execute("INSERT INTO task_project VALUES(?1,'p')", [&source])
            .unwrap();
        db.execute(
            "INSERT OR REPLACE INTO task_tool_mode VALUES(?1,'build_unrestricted')",
            [&source],
        )
        .unwrap();
        db.execute("INSERT INTO message(task_id,role,body) VALUES(?1,'assistant','old answer'),(?1,'tool','saved result'),(?1,'user','Revise my prompt')",[&source]).unwrap();
        let p = db.last_insert_rowid();
        db.execute(
            "INSERT INTO message(task_id,role,body) VALUES(?1,'assistant','later answer')",
            [&source],
        )
        .unwrap();
        p
    };
    let fork_command = || Command::ForkSession {
        source: source.clone(),
        id: fork.clone(),
        point,
    };
    assert!(
        store
            .run_from(
                Command::ForkSession {
                    source: foreign,
                    id: fork.clone(),
                    point
                },
                false
            )
            .is_err()
    );
    for _ in 0..2 {
        assert!(matches!(
            store.run_from(fork_command(), false),
            Ok(Reply::Saved)
        ));
    }
    let c = open(&store, Command::Open { id: fork.clone() });
    assert_eq!(c.draft, "Revise my prompt");
    assert_eq!(c.task.project.as_deref(), Some("p"));
    assert_eq!(
        c.messages
            .iter()
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>(),
        ["A private sample", "old answer", "saved result"]
    );
    assert_eq!(c.task.title, "A private sample (fork #1)");
    assert!(c.latest_run.is_none());
    let db = store.0.lock().unwrap();
    assert_eq!(
        code_one_backend::tools::mode_for_task(&db, &fork).unwrap(),
        code_one_backend::tools::Mode::Build
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM agent_run WHERE task_id=?",
            [&fork],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    drop(db);
    store
        .run_from(Command::Archive { id: fork.clone() }, false)
        .unwrap();
    store
        .run_from(
            Command::DeleteArchived {
                id: Some(fork.clone()),
            },
            false,
        )
        .unwrap();
    assert!(store.run_from(fork_command(), false).is_err());
}

#[test]
fn active_delete_undo_is_single_use_and_restart_cleans_only_its_target() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::open(home.path()).unwrap();
    let id = create(&store);
    let other = create(&store);
    let stage = |id: &str, token: &str| Command::DeleteSession {
        id: id.into(),
        token: token.into(),
    };
    let undo = |id: &str, token: &str| Command::UndoDeleteSession {
        id: id.into(),
        token: token.into(),
    };
    let token = Uuid::new_v4().to_string();
    let another = Uuid::new_v4().to_string();
    {
        let db = store.0.lock().unwrap();
        db.execute("INSERT INTO tool_review(id,task,run,project,root,identity,mode,proposal,state) VALUES('tool',?,'r','p','/','fixture','build',json_object('tool','read'),'executing')",[&id]).unwrap();
    }
    assert!(store.run_from(stage(&id, &token), false).is_err());
    store
        .0
        .lock()
        .unwrap()
        .execute("DELETE FROM tool_review WHERE id='tool'", [])
        .unwrap();
    assert!(store.run_from(stage("", &token), false).is_err());
    assert!(store.run_from(stage(&id, ""), false).is_err());
    store.run_from(stage(&id, &token), false).unwrap();
    assert!(
        matches!(store.run_from(stage(&id,&token),false),Ok(Reply::DeleteWindow{remaining_ms}) if (1..=8000).contains(&remaining_ms))
    );
    assert!(store.run_from(stage(&id, &another), false).is_err());
    assert!(store.run_from(undo(&id, &another), false).is_err());
    assert!(store.run_from(undo(&other, &token), false).is_err());
    assert!(
        store
            .run_from(Command::Archive { id: id.clone() }, false)
            .is_err()
    );
    store
        .run_from(Command::DeleteArchived { id: None }, false)
        .unwrap();
    store
        .run_from(Command::RestoreArchive { id: None }, false)
        .unwrap();
    assert!(
        store
            .run_from(Command::Open { id: id.clone() }, false)
            .is_err()
    );
    for command in [
        Command::ExportSession { id: id.clone() },
        Command::FindText {
            id: id.clone(),
            query: "a".into(),
            ticket: 1,
            after: None,
            reverse: false,
        },
    ] {
        assert!(store.run_from(command, false).is_err());
    }
    store.run_from(undo(&id, &token), false).unwrap();
    assert!(store.run_from(stage(&id, &token), false).is_err());
    let task = open(&store, Command::Open { id: id.clone() });
    assert_eq!(task.messages.len(), 1);
    store
        .run_from(Command::Archive { id: other.clone() }, false)
        .unwrap();
    assert!(store.run_from(stage(&other, &another), false).is_err());
    let parked = Uuid::new_v4().to_string();
    {
        let db = store.0.lock().unwrap();
        db.execute("INSERT INTO task(id,title) VALUES(?,'Unsent')", [&parked])
            .unwrap();
        db.execute("INSERT INTO new_draft VALUES(?)", [&parked])
            .unwrap();
        db.execute(
            "INSERT INTO agent_run(id,task_id,state) VALUES('pending',?,'awaiting_approval')",
            [&id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO tool_prompt VALUES('pending','private prompt')",
            [],
        )
        .unwrap();
        db.execute("INSERT INTO chat_image(id,owner,name,mime,data) VALUES('pic',?,'one.png','image/png',X'00')",[&id]).unwrap();
    }
    assert!(store.run_from(stage(&parked, &another), false).is_err());
    store.run_from(stage(&id, &another), false).unwrap();
    drop(store);
    let log = home.path().join("activity").join(format!("{id}.log"));
    assert!(log.is_file());
    let db = Store::open_database(home.path()).unwrap();
    db.execute("UPDATE session_delete SET due=0 WHERE task=?", [&id])
        .unwrap();
    drop(db);
    let store = Store::open(home.path()).unwrap();
    for _ in 0..100 {
        if !log.is_file() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!log.exists());
    assert!(store.run_from(undo(&id, &another), false).is_err());
    assert!(
        store
            .run_from(
                Command::Create {
                    id: id.clone(),
                    prompt: "A private sample".into(),
                    mode: None,
                    scope: None
                },
                false
            )
            .is_err()
    );
    let db = store.0.lock().unwrap();
    for table in ["agent_run", "tool_prompt", "chat_image", "session_delete"] {
        assert_eq!(
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    for (task, state) in [(&other, 1), (&parked, 0)] {
        assert_eq!(
            db.query_row("SELECT archived FROM task WHERE id=?", [task], |r| r
                .get::<_, i32>(0))
                .unwrap(),
            state
        );
    }
    assert!(
        db.query_row("PRAGMA foreign_key_check", [], |_| Ok(()))
            .optional()
            .unwrap()
            .is_none()
    );
}

#[test]
fn imported_sessions_can_attach_and_reopen_new_images() {
    use code_one_protocol::images::{Picture, wire};
    let home = tempfile::tempdir().unwrap();
    let store = Store::open(home.path()).unwrap();
    let task = format!("legacy-{}", "a".repeat(64));
    let id = Uuid::new_v4().to_string();
    let upload = || {
        Command::PutPicture { task: task.clone(), picture: Picture {
        id: id.clone(), name: "pixel.png".into(), mime: String::new(),
        data: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGPo7+8HAANeAa7uNixnAAAAAElFTkSuQmCC".into(),
    }}
    };
    assert!(store.run_from(upload(), false).is_err());
    let draft = wire("Review", std::slice::from_ref(&id)).into_owned();
    store
        .0
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO task(id,title,draft) VALUES(?,'Imported',?)",
            [&task, &draft],
        )
        .unwrap();
    assert!(matches!(
        store.run_from(upload(), false),
        Ok(Reply::PictureSaved)
    ));
    let Ok(Reply::Picture(picture)) = store.run_from(Command::GetPicture { id }, false) else {
        panic!("missing image")
    };
    assert_eq!(picture.mime, "image/png");
    assert_eq!(open(&store, Command::Open { id: task }).draft, draft);
}

mod legacy_pictures;

#[test]
fn historical_and_new_response_traces_reach_the_same_session_file_once() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::open(home.path()).unwrap();
    let id = create(&store);
    {
        let db = store.0.lock().unwrap();
        db.execute_batch("DROP TRIGGER activity_response").unwrap();
        db.execute(
            "INSERT INTO agent_run(id,task_id,state,model) VALUES('r',?,'completed','m')",
            [&id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO response_receipt VALUES('r',?)",
            [r#"{"input":7,"output":3,"total":10,"cached_input":2,"reasoning":1}"#],
        )
        .unwrap();
    }
    drop(store);
    let store = Store::open(home.path()).unwrap();
    {
        let db = store.0.lock().unwrap();
        db.execute(
            "INSERT INTO response_receipt VALUES('r',?)",
            [r#"{"input":0,"output":0,"total":0}"#],
        )
        .unwrap();
        db.execute("INSERT INTO response_receipt VALUES('r','{}')", [])
            .unwrap();
    }
    drop(store);
    let store = Store::open(home.path()).unwrap();
    let Reply::Activity {
        text,
        path,
        details,
        ..
    } = store.run_from(Command::Activity { id }, false).unwrap()
    else {
        panic!("Expected activity")
    };
    assert_eq!(text.matches("Provider response").count(), 3);
    assert!(text.contains("Time unavailable  Provider response · m · 10 tokens · input 7 · output 3 · cached input 2 · reasoning 1"));
    assert!(text.contains("0 tokens · input 0 · output 0"));
    assert!(text.contains("Token total unavailable"));
    let session = details.unwrap().session.unwrap();
    assert_eq!(
        (session.tokens, session.with_tokens, session.receipts),
        (Some(10), 2, 3)
    );
    assert_eq!(std::fs::read_to_string(path.unwrap()).unwrap(), text);
}

#[test]
fn folder_sessions_inherit_grants_and_skills_and_move_independently() {
    use code_one_backend::{projects, skills};
    use serde_json::json;
    let profile = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let store = Store::open(profile.path()).unwrap();
    let source = source.path().canonicalize().unwrap();
    let library = profile.path().join("SKILL.md");
    std::fs::write(&library, "Review the notes.").unwrap();
    let project = |request| match store
        .run_from(Command::Projects { request }, false)
        .unwrap()
    {
        Reply::Projects(value) => value,
        _ => panic!("Expected folder snapshot"),
    };
    let empty =
        project(json!({"action":"projects.create","name":"Personal notes"}))["created"].clone();
    let folder = project(json!({"action":"projects.create","name":"Client work"}))["created"]
        .as_str()
        .unwrap()
        .to_owned();
    {
        let mut db = store.0.lock().unwrap();
        projects::grant_selected(&db, &folder, &source).unwrap();
        skills::register(&mut db, "review", &library).unwrap();
    }
    project(json!({"action":"projects.skill","project":folder,"name":"review","enabled":true}));
    let a = create(&store);
    let b = create(&store);
    let check = |id: &str, expected: Option<&str>, mapped, inherited| {
        let db = store.0.lock().unwrap();
        let bound = projects::bound_project(&db, id).unwrap();
        assert_eq!(bound.as_deref(), expected);
        let roots = bound
            .as_ref()
            .map(|f| projects::scope(&db, f).unwrap())
            .unwrap_or_default();
        assert_eq!(roots.contains(&source), mapped);
        let tool_context = store.5.context(&db, id).unwrap().unwrap_or_default();
        assert_eq!(tool_context.contains(source.to_str().unwrap()), mapped);
        let resolved = skills::resolve(&db, bound.as_deref(), "Hello").unwrap();
        assert_eq!(
            resolved.iter().any(|s| s.markdown == "Review the notes."),
            inherited
        );
    };
    check(&a, Some(&folder), true, true);
    check(&b, Some(&folder), true, true);
    {
        let db = store.0.lock().unwrap();
        db.execute(
            "INSERT INTO agent_run(id,task_id,state) VALUES('pending',?,'awaiting_approval')",
            [&a],
        )
        .unwrap();
    }
    let blocked = Command::Projects {
        request: json!({"action":"projects.move_session","task":a,"project":empty}),
    };
    assert!(store.run_from(blocked, false).is_err());
    check(&a, Some(&folder), true, true);
    store
        .0
        .lock()
        .unwrap()
        .execute(
            "UPDATE agent_run SET state='completed' WHERE id='pending'",
            [],
        )
        .unwrap();
    project(json!({"action":"projects.move_session","task":a,"project":empty}));
    check(&a, empty.as_str(), false, false);
    check(&b, Some(&folder), true, true);
    project(json!({"action":"projects.skill","project":empty,"name":"review","enabled":true}));
    check(&a, empty.as_str(), false, true);
    project(json!({"action":"projects.move_session","task":a,"project":null}));
    check(&a, None, false, false);
}

#[test]
fn context_keeps_the_last_measured_step_after_a_failed_run() {
    let profile = tempfile::tempdir().unwrap();
    let store = Store::open(profile.path()).unwrap();
    let id = create(&store);
    {
        let db = store.0.lock().unwrap();
        db.execute("INSERT INTO agent_run(id,task_id,state) VALUES('first',?,'completed'),('next',?,'failed')", [&id,&id]).unwrap();
        for n in [84, 32] {
            crate::runs_usage::record(
                &db,
                "first",
                Some(&serde_json::json!({"total":n,"context":{"window":128}}).to_string()),
            )
            .unwrap();
        }
    }
    let c = open(&store, Command::Open { id });
    assert_eq!(c.latest_run.as_deref(), Some("next"));
    assert!(c.response.is_none());
    let measured = c.previous_usage.unwrap();
    assert_eq!(
        (measured.total, measured.context.map(|w| w.tokens())),
        (Some(32), Some(128))
    );
}

#[test]
fn project_creation_consumes_picked_sources_only_on_commit() {
    use code_one_backend::projects::{dispatch, picked_source, scope, snapshot};
    use serde_json::json;
    let profile = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let store = Store::open(profile.path()).unwrap();
    let mut db = store.0.lock().unwrap();
    assert!(picked_source(&db, None).unwrap()["id"].is_null());
    let id = picked_source(&db, Some(source.path())).unwrap()["id"].clone();
    let create = |sources| json!({"action":"projects.create","name":"Notes","sources":sources});
    assert!(dispatch(&mut db, create(json!([id, source.path()]))).is_err());
    assert_eq!(snapshot(&db).unwrap()["projects"], json!([]));
    let created = dispatch(&mut db, create(json!([id]))).unwrap();
    let project = created["created"].as_str().unwrap();
    assert_eq!(
        scope(&db, project).unwrap(),
        vec![source.path().canonicalize().unwrap()]
    );
    assert!(dispatch(&mut db, create(json!([id]))).is_err());
}

#[test]
fn stale_unrelated_project_root_does_not_block_active_root() {
    use code_one_backend::projects;
    use serde_json::json;

    let home = tempfile::tempdir().unwrap();
    let first = tempfile::tempdir().unwrap();
    let unrelated = tempfile::tempdir().unwrap();
    let store = Store::open(home.path()).unwrap();
    let project = match store
        .run_from(
            Command::Projects {
                request: json!({"action":"projects.create","name":"Scoped test"}),
            },
            false,
        )
        .unwrap()
    {
        Reply::Projects(value) => value["created"].as_str().unwrap().to_owned(),
        _ => panic!("expected project"),
    };
    {
        let db = store.0.lock().unwrap();
        projects::grant_selected(&db, &project, first.path()).unwrap();
        projects::grant_selected(&db, &project, unrelated.path()).unwrap();
        drop(unrelated);
        assert_eq!(
            projects::scope_at(&db, &project, 0).unwrap(),
            first.path().canonicalize().unwrap()
        );
        assert_eq!(projects::roots(&db, &project).unwrap().len(), 2);
        assert!(
            projects::scope_at(&db, &project, 1)
                .unwrap_err()
                .contains("A project folder changed")
        );
    }
}

#[test]
fn changing_an_unchecked_project_root_does_not_expire_active_run_policy() {
    use code_one_backend::projects;
    use serde_json::json;

    let home = tempfile::tempdir().unwrap();
    let checked_out = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let store = Store::open(home.path()).unwrap();
    let project = match store
        .run_from(
            Command::Projects {
                request: json!({"action":"projects.create","name":"Trigger test"}),
            },
            false,
        )
        .unwrap()
    {
        Reply::Projects(value) => value["created"].as_str().unwrap().to_owned(),
        _ => panic!("expected project"),
    };
    let task = create(&store);
    let db = store.0.lock().unwrap();
    projects::grant_selected(&db, &project, checked_out.path()).unwrap();
    projects::grant_selected(&db, &project, other.path()).unwrap();
    let mut query = db
        .prepare("SELECT id FROM project_folder WHERE project=?1 ORDER BY position,id")
        .unwrap();
    let folder_ids = query
        .query_map([&project], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    let (active_folder, unrelated_folder) = (&folder_ids[0], &folder_ids[1]);
    projects::set_checkout(&db, &task, Some(&active_folder)).unwrap();
    db.execute(
        "INSERT INTO tool_run_policy(run,task,mode,project,valid) VALUES('scope-test',?1,'build',?2,1)",
        params![task, project],
    )
    .unwrap();
    db.execute(
        "UPDATE project_folder SET position=position+10 WHERE id=?1",
        [unrelated_folder],
    )
    .unwrap();
    let still_valid: bool = db
        .query_row(
            "SELECT valid FROM tool_run_policy WHERE run='scope-test'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(still_valid);
    db.execute(
        "UPDATE project_folder SET position=position+10 WHERE id=?1",
        [active_folder],
    )
    .unwrap();
    let invalidated: bool = db
        .query_row(
            "SELECT valid=0 FROM tool_run_policy WHERE run='scope-test'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(invalidated);
}

#[test]
fn promoting_paste_draft_stores_complete_plain_text_once() {
    let home = tempfile::tempdir().unwrap();
    let store = Store::open(home.path()).unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let body = "Example text\n".repeat(180);
    let wire = format!(
        "{}Discuss",
        code_one_protocol::pastes::prefix(&[code_one_protocol::pastes::Attachment {
            name: None,
            body: body.clone()
        }])
    );
    open(
        &store,
        Command::Park {
            id: id.clone(),
            text: wire.clone(),
            mode: "build".into(),
            project: None,
            folder: None,
        },
    );
    for _ in 0..2 {
        let task = open(
            &store,
            Command::Promote {
                id: id.clone(),
                previous: wire.clone(),
                text: wire.clone(),
            },
        );
        assert_eq!(task.messages.len(), 1);
        let sent = &task.messages[0];
        assert_eq!(sent.text, format!("{body}\n\nDiscuss"));
        assert_eq!(
            code_one_protocol::pastes::editable(&sent.text, sent.attachments.as_ref().unwrap())
                .as_deref(),
            Some(wire.as_str())
        );
    }
}
