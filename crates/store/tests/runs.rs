//! What has to be true of a run whatever happens to the workers.

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use astor_core::{
    domain::{
        Problem,
        conversation::{Compaction, ConversationPatch, Effort, Mode, NewConversation},
        memory::MemoryChanges,
        message::{Block, NewMessage, ResultDetails, visible_text},
        run::{Decision, Delta, RunEvent, RunKind, RunStatus},
    },
    jobs,
    memory::Lesson,
    ports::{
        Attempted, Calls, Claim, Cleaning as _, Conversations, End, Health as _, Jobs, Lane, Messages, NewRun, RunLog,
        Runs, Signal, Signals, Start, StoreError, Ticket,
    },
};
use astor_store::{MIGRATOR, PostgresSignals, Store};
use sqlx::{
    PgPool,
    migrate::Migrator,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::watch,
    time::timeout,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const COMPLETED: End = End { status: RunStatus::Completed, problem: None };

async fn conversation(store: &Store) -> Uuid {
    let new = NewConversation {
        title: "New chat".to_owned(),
        model: "model".to_owned(),
        workspace: "/home/somebody/project".to_owned(),
        mode: Mode::Ask,
        effort: Effort::Medium,
    };
    Conversations::create(store, new).await.unwrap().id
}

fn message(text: &str) -> NewMessage {
    NewMessage::from_user(None, vec![Block::Text { text: text.to_owned() }])
}

async fn start(store: &Store, conversation: Uuid, text: &str) -> Result<Uuid, StoreError> {
    let id = Uuid::now_v7();
    let (message, memory) = (Box::new(message(text)), MemoryChanges::default());
    let start = Start::Message { message, memory, title: Some(text.to_owned()) };
    Runs::start(store, NewRun { id, conversation, kind: RunKind::Answer, start }, vec![jobs::run(id)]).await?;
    Ok(id)
}

fn text(text: &str) -> RunEvent {
    RunEvent::ContentBlockDelta { index: 0, delta: Delta::TextDelta { text: text.to_owned() } }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn of_many_messages_at_once_one_is_accepted(pool: PgPool) {
    let store = Store::new(pool);
    let id = conversation(&store).await;
    let attempts = (0..20).map(|n| {
        let store = store.clone();
        tokio::spawn(async move { start(&store, id, &format!("message {n}")).await })
    });
    let mut accepted = Vec::new();
    for attempt in attempts.collect::<Vec<_>>() {
        match attempt.await.unwrap() {
            Ok(run) => accepted.push(run),
            Err(error) => assert!(matches!(error, StoreError::Busy), "{error}"),
        }
    }
    let [run] = accepted[..] else { panic!("{} were accepted", accepted.len()) };

    let conversation = Conversations::get(&store, id).await.unwrap();
    let messages = Messages::all(&store, id).await.unwrap();
    assert_eq!((messages.len(), conversation.run_id), (1, Some(run)));
    assert_eq!(conversation.active_leaf_id, Some(messages[0].id));
    assert_eq!(conversation.title, visible_text(&messages[0].content));
    assert_eq!(store.stats().await.unwrap().waiting, 1, "one job for one run");

    assert!(matches!(start(&store, Uuid::now_v7(), "x").await, Err(StoreError::NotFound("conversation"))));
    assert_eq!(store.stats().await.unwrap().waiting, 1);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_worker_that_was_replaced_writes_nothing(pool: PgPool) {
    let store = Store::new(pool);
    let id = conversation(&store).await;
    let run = start(&store, id, "hello").await.unwrap();
    let (old, new) = (Ticket { run, attempt: 1 }, Ticket { run, attempt: 2 });

    assert!(matches!(Runs::append(&store, old, message("early")).await, Err(StoreError::Superseded)));
    assert_eq!(store.begin(old).await.unwrap().status, RunStatus::Running);
    RunLog::append(&store, old, 0, &[text("a"), text("b")]).await.unwrap();
    Calls::start(&store, old, "call").await.unwrap();
    store.begin(new).await.unwrap();

    assert!(matches!(store.begin(old).await, Err(StoreError::Superseded)));
    assert!(matches!(Runs::append(&store, old, message("late")).await, Err(StoreError::Superseded)));
    assert!(matches!(RunLog::append(&store, old, 2, &[text("c")]).await, Err(StoreError::Superseded)));
    assert!(matches!(store.ask(old, "other").await, Err(StoreError::Superseded)));
    assert!(matches!(Calls::start(&store, old, "other").await, Err(StoreError::Superseded)));
    let result = Block::ToolResult {
        tool_use_id: "call".to_owned(),
        content: "late".to_owned(),
        is_error: false,
        details: ResultDetails::default(),
    };
    assert!(matches!(Calls::finish(&store, old, "call", &result).await, Err(StoreError::Superseded)));
    assert!(matches!(Runs::finish(&store, old, &COMPLETED, 2, vec![]).await, Err(StoreError::Superseded)));

    assert_eq!(store.look(run, "call").await.unwrap(), Attempted::Unknown);
    assert_eq!(store.look(run, "other").await.unwrap(), Attempted::Never);
    assert_eq!(Messages::all(&store, id).await.unwrap().len(), 1);
    assert_eq!(store.length(run).await.unwrap(), 2);

    Calls::finish(&store, new, "call", &result).await.unwrap();
    assert_eq!(store.look(run, "call").await.unwrap(), Attempted::Finished(Box::new(result)));
    Runs::finish(&store, new, &COMPLETED, 2, vec![jobs::title(id)]).await.unwrap();
    // Ended for good: neither the past nor the future can change it.
    assert!(matches!(Runs::append(&store, new, message("more")).await, Err(StoreError::Superseded)));
    let after = store.begin(Ticket { run, attempt: 3 }).await.unwrap();
    assert_eq!((after.status, after.attempt), (RunStatus::Completed, 2));
    let missing = Ticket { run: Uuid::now_v7(), attempt: 1 };
    assert!(matches!(Runs::append(&store, missing, message("x")).await, Err(StoreError::NotFound("run"))));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn the_log_is_read_whole_and_ends_once(pool: PgPool) {
    let store = Store::new(pool);
    let id = conversation(&store).await;
    let run = start(&store, id, "hello").await.unwrap();
    let ticket = Ticket { run, attempt: 1 };
    store.begin(ticket).await.unwrap();

    // Commands can print anything, even what a text in Postgres cannot hold.
    let strange = text("nul \0 and \u{1f600}");
    let events: Vec<_> = (0..1199).map(|n| text(&n.to_string())).chain([strange.clone()]).collect();
    RunLog::append(&store, ticket, 0, &events).await.unwrap();
    let first = store.read(run, 0).await.unwrap();
    assert_eq!((first.events.len(), first.events[0].0, first.closed), (1000, 1, false));
    let problem = Problem::internal().with("reason", "something");
    let end = End { status: RunStatus::Failed, problem: Some(problem.clone()) };
    Runs::finish(&store, ticket, &end, 1200, vec![]).await.unwrap();
    assert!(!store.read(run, 0).await.unwrap().closed, "there is more to read");
    let rest = store.read(run, 1000).await.unwrap();
    assert_eq!((rest.events.len(), rest.closed), (201, true));
    assert_eq!(rest.events[199].1, serde_json::to_string(&strange).unwrap());
    let done = RunEvent::Done { status: RunStatus::Failed, error: Some(problem.clone()) };
    assert_eq!(rest.events[200], (1201, serde_json::to_string(&done).unwrap()));
    let nothing = store.read(run, 1201).await.unwrap();
    assert!(nothing.closed && nothing.events.is_empty());

    let saved = Runs::last(&store, id).await.unwrap().unwrap();
    assert_eq!((saved.id, saved.problem), (run, Some(problem)));
    assert!(matches!(store.read(Uuid::now_v7(), 0).await, Err(StoreError::NotFound("run"))));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn stopping_works_before_during_and_after(pool: PgPool) {
    let store = Store::new(pool);
    let id = conversation(&store).await;

    let waiting = start(&store, id, "one").await.unwrap();
    store.request_cancel(waiting).await.unwrap();
    let page = store.read(waiting, 0).await.unwrap();
    assert!(page.closed && page.events[0].1.contains("cancelled"), "{page:?}");
    assert_eq!(store.begin(Ticket { run: waiting, attempt: 1 }).await.unwrap().status, RunStatus::Cancelled);

    let running = start(&store, id, "two").await.unwrap();
    let ticket = Ticket { run: running, attempt: 1 };
    store.begin(ticket).await.unwrap();
    assert!(!store.cancel_requested(running).await.unwrap());
    store.request_cancel(running).await.unwrap();
    assert!(store.cancel_requested(running).await.unwrap());
    assert_eq!(Runs::get(&store, running).await.unwrap().status, RunStatus::Running, "its worker ends it");
    Runs::finish(&store, ticket, &COMPLETED, 0, vec![]).await.unwrap();
    store.request_cancel(running).await.unwrap();
    assert_eq!(Runs::get(&store, running).await.unwrap().status, RunStatus::Completed);
    assert!(matches!(store.request_cancel(Uuid::now_v7()).await, Err(StoreError::NotFound("run"))));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_question_is_answered_once(pool: PgPool) {
    let store = Store::new(pool);
    let id = conversation(&store).await;
    let run = start(&store, id, "hello").await.unwrap();
    let ticket = Ticket { run, attempt: 1 };
    store.begin(ticket).await.unwrap();

    let refuse = Decision::Deny { feedback: "no".to_owned() };
    assert!(!store.decide(run, "call", &Decision::Allow).await.unwrap(), "nobody asked yet");
    assert_eq!(store.ask(ticket, "call").await.unwrap(), None);
    assert!(store.decide(run, "call", &refuse).await.unwrap());
    assert!(!store.decide(run, "call", &Decision::Allow).await.unwrap());
    // The next worker asks again, and finds the answer.
    let heir = Ticket { run, attempt: 2 };
    store.begin(heir).await.unwrap();
    assert_eq!(store.ask(heir, "call").await.unwrap(), Some(refuse));

    store.ask(heir, "late").await.unwrap();
    Runs::finish(&store, heir, &COMPLETED, 0, vec![]).await.unwrap();
    assert!(!store.decide(run, "late", &Decision::Allow).await.unwrap(), "the run is over");
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn signals_arrive_with_the_change_and_survive_a_lost_connection(pool: PgPool) {
    let store = Store::new(pool.clone());
    let stop = CancellationToken::new();
    let signals = PostgresSignals::listen(&pool, stop.clone()).await.unwrap();
    let mut heard = signals.subscribe();
    let mut next = async || timeout(Duration::from_secs(5), heard.next()).await.expect("no signal").unwrap();

    let id = conversation(&store).await;
    assert_eq!(next().await, Signal::Conversation(id));
    let run = start(&store, id, "hello").await.unwrap();
    assert_eq!((next().await, next().await), (Signal::Jobs, Signal::Conversation(id)));
    // Refused, so nothing happened and nothing is said.
    start(&store, id, "again").await.unwrap_err();
    let ticket = Ticket { run, attempt: 1 };
    store.begin(ticket).await.unwrap();
    RunLog::append(&store, ticket, 0, &[text("a")]).await.unwrap();
    assert_eq!(next().await, Signal::Log(run));
    store.request_cancel(run).await.unwrap();
    assert_eq!(next().await, Signal::Control(run));

    let killed: i64 = sqlx::query_scalar(
        "select count(pg_terminate_backend(pid)) from pg_stat_activity
         where datname = current_database() and query like 'LISTEN%'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(killed, 1);
    assert_eq!(next().await, Signal::Missed, "whoever was waiting has to look for themselves");
    // It may take a moment to be listening again.
    timeout(Duration::from_secs(5), async {
        loop {
            Conversations::suggest_title(&store, id, "Another title").await.unwrap();
            if timeout(Duration::from_millis(200), heard.until(|signal| signal == Signal::Conversation(id)))
                .await
                .is_ok()
            {
                break;
            }
        }
    })
    .await
    .expect("it never listened again");
    stop.cancel();
}

/// Stands between a pool and the database, and can cut it off.
struct Wire {
    port: u16,
    /// Whether whoever connects gets through.
    open: watch::Sender<bool>,
    connections: Arc<AtomicUsize>,
}

impl Wire {
    async fn to(server: &PgConnectOptions) -> Self {
        let server = format!("{}:{}", server.get_host(), server.get_port());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (open, connections) = (watch::Sender::new(true), Arc::new(AtomicUsize::new(0)));
        let (is_open, count) = (open.subscribe(), connections.clone());
        tokio::spawn(async move {
            loop {
                let (mut near, _) = listener.accept().await.unwrap();
                count.fetch_add(1, Ordering::SeqCst);
                let (server, mut is_open) = (server.clone(), is_open.clone());
                tokio::spawn(async move {
                    if *is_open.borrow_and_update() {
                        let mut far = TcpStream::connect(server).await.unwrap();
                        tokio::select! {
                            _ = tokio::io::copy_bidirectional(&mut near, &mut far) => {}
                            _ = is_open.changed() => {}
                        }
                    }
                });
            }
        });
        Self { port, open, connections }
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_database_that_is_away_is_not_hammered_and_its_return_is_told(pool: PgPool) {
    let direct = Store::new(pool.clone());
    let id = conversation(&direct).await;
    let wire = Wire::to(&pool.connect_options()).await;
    let options = (*pool.connect_options()).clone().host("127.0.0.1").port(wire.port);
    let through_it = PgPoolOptions::new().acquire_timeout(Duration::from_secs(1)).connect_with(options).await.unwrap();
    let signals = PostgresSignals::listen(&through_it, CancellationToken::new()).await.unwrap();
    let mut heard = signals.subscribe();
    let mut next = async || timeout(Duration::from_secs(5), heard.next()).await.expect("no signal").unwrap();

    wire.open.send(false).unwrap();
    let before = wire.connections.load(Ordering::SeqCst);
    assert!(timeout(Duration::from_secs(2), next()).await.is_err(), "it is not back yet");
    let tries = wire.connections.load(Ordering::SeqCst) - before;
    assert!((1..=5).contains(&tries), "{tries} connections in two seconds");

    wire.open.send(true).unwrap();
    assert_eq!(next().await, Signal::Missed);
    Conversations::suggest_title(&direct, id, "Another title").await.unwrap();
    assert_eq!(next().await, Signal::Conversation(id));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn cleaning_frees_what_nobody_will_finish(pool: PgPool) {
    let store = Store::new(pool.clone());
    let [lost, alive, ended] = [conversation(&store).await, conversation(&store).await, conversation(&store).await];
    let lost_run = start(&store, lost, "lost").await.unwrap();
    let Claim::Taken(job) = store.claim(Lane::Interactive, "one", &[], Duration::from_secs(9)).await.unwrap() else {
        panic!("no job");
    };
    // What it had already said, for whoever is following it.
    let ticket = Ticket { run: lost_run, attempt: 1 };
    store.begin(ticket).await.unwrap();
    RunLog::append(&store, ticket, 0, &[text("a"), text("b")]).await.unwrap();
    store.bury(&job, "failed too many times").await.unwrap();
    let alive_run = start(&store, alive, "alive").await.unwrap();
    let ended_run = start(&store, ended, "ended").await.unwrap();
    let ticket = Ticket { run: ended_run, attempt: 1 };
    store.begin(ticket).await.unwrap();
    RunLog::append(&store, ticket, 0, &[text("a")]).await.unwrap();
    Runs::finish(&store, ticket, &COMPLETED, 1, vec![]).await.unwrap();

    store.clean().await.unwrap();
    assert_eq!(Runs::get(&store, lost_run).await.unwrap().status, RunStatus::Interrupted);
    let page = store.read(lost_run, 2).await.unwrap();
    assert!(page.closed && page.events[0].0 == 3 && page.events[0].1.contains("interrupted"), "{page:?}");
    assert_eq!(Runs::get(&store, alive_run).await.unwrap().status, RunStatus::Queued);
    assert_eq!(store.read(ended_run, 0).await.unwrap().events.len(), 2, "somebody may still be reading");
    sqlx::query("update runs set finished_at = now() - interval '1 hour'").execute(&pool).await.unwrap();
    store.clean().await.unwrap();
    let page = store.read(ended_run, 0).await.unwrap();
    assert!(page.closed && page.events.is_empty());
    assert!(start(&store, lost, "again").await.is_ok());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn work_for_later_goes_with_its_conversation_or_with_time(pool: PgPool) {
    let store = Store::new(pool.clone());
    let kept = conversation(&store).await;
    let later = async |id: Uuid| {
        let lesson = Lesson { conversation: id, after: None, said: "I use Vim".into(), told: vec![] };
        store.enqueue(jobs::learn(&lesson)).await.unwrap();
        store.enqueue(jobs::title(id)).await.unwrap();
    };
    let left = async || -> Vec<(String, String)> {
        let sql = "select kind, payload ->> 'conversation' from jobs order by kind";
        sqlx::query_as(sql).fetch_all(&pool).await.unwrap()
    };
    let of_the_kept = |kind: &str| (kind.to_owned(), kept.to_string());
    later(kept).await;
    let deleted = conversation(&store).await;
    later(deleted).await;
    assert_eq!(left().await.len(), 4);
    Conversations::delete(&store, deleted).await.unwrap();
    assert_eq!(left().await, [of_the_kept("learn"), of_the_kept("title")]);

    sqlx::query("update jobs set created_at = now() - interval '8 days' where kind = 'learn'")
        .execute(&pool)
        .await
        .unwrap();
    store.clean().await.unwrap();
    assert_eq!(left().await, [of_the_kept("title")], "nobody used that model for a week");
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn conversations_are_found_and_changed(pool: PgPool) {
    let store = Store::new(pool);
    let [first, second] = [conversation(&store).await, conversation(&store).await];
    start(&store, first, "Où est l'École 100%_sure?").await.unwrap();
    let found = async |query: &str| {
        let hits = Conversations::search(&store, query, 10, 0).await.unwrap();
        hits.into_iter().map(|hit| (hit.id, hit.snippet)).collect::<Vec<_>>()
    };
    let hit = vec![(first, Some("ou est l'ecole 100%_sure?".to_owned()))];
    assert_eq!(found("ECOLE").await, hit);
    assert_eq!(found("100%_").await, hit);
    assert_eq!(found("0%s").await, []);

    let patch = ConversationPatch {
        title: Some("Été à Nîmes".to_owned()),
        pinned: Some(true),
        mode: Some(Mode::Auto),
        effort: Some(Effort::Max),
        ..ConversationPatch::default()
    };
    let changed = Conversations::update(&store, second, patch).await.unwrap();
    assert_eq!((changed.mode, changed.effort), (Mode::Auto, Effort::Max));
    let of_another = Messages::all(&store, first).await.unwrap().first().map(|message| message.id);
    let patch = ConversationPatch { active_leaf_id: of_another, pinned: Some(false), ..ConversationPatch::default() };
    let refused = Conversations::update(&store, second, patch).await;
    assert!(matches!(refused, Err(StoreError::NotFound("message"))));
    assert_eq!(found("nimes").await, vec![(second, None)]);
    Conversations::suggest_title(&store, second, "Mine is better").await.unwrap();
    Conversations::suggest_title(&store, first, "School").await.unwrap();
    let list = Conversations::list(&store, 10, 0).await.unwrap();
    assert_eq!(list.iter().map(|item| item.title.as_str()).collect::<Vec<_>>(), ["Été à Nîmes", "School"]);
    assert_eq!(list.iter().map(|item| (item.id, item.running)).collect::<Vec<_>>(), [(second, false), (first, true)]);
    assert_eq!(Conversations::by_preview_token(&store, changed.preview_token).await.unwrap().id, second);

    for _ in 0..2 {
        store.allow_command(first, "cargo test").await.unwrap();
    }
    assert_eq!(Conversations::get(&store, first).await.unwrap().allowed_commands, ["cargo test"]);
    Conversations::delete(&store, first).await.unwrap();
    assert!(matches!(Conversations::get(&store, first).await, Err(StoreError::NotFound("conversation"))));
    assert!(matches!(Conversations::delete(&store, first).await, Err(StoreError::NotFound("conversation"))));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_command_allowed_for_good_is_not_allowed_elsewhere(pool: PgPool) {
    let store = Store::new(pool);
    let id = conversation(&store).await;
    let none = ConversationPatch::default;
    for (patch, still_allowed) in [
        (ConversationPatch { title: Some("Other".into()), ..none() }, true),
        (ConversationPatch { workspace: Some("/home/somebody/project".into()), ..none() }, true),
        (ConversationPatch { mode: Some(Mode::AcceptEdits), ..none() }, true),
        (ConversationPatch { workspace: Some("/home/somebody/other".into()), ..none() }, false),
        (ConversationPatch { mode: Some(Mode::Ask), ..none() }, false),
    ] {
        store.allow_command(id, "npm test").await.unwrap();
        let changed = store.update(id, patch.clone()).await.unwrap();
        assert_eq!(!changed.allowed_commands.is_empty(), still_allowed, "{patch:?}");
    }
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn knows_whether_anybody_does_the_work(pool: PgPool) {
    let store = Store::new(pool.clone());
    assert!(store.is_answering().await);
    assert!(!store.has_worker(None).await.unwrap());
    let name = format!("{} 1", astor_store::WORKER);
    let options = (*pool.connect_options()).clone().application_name(&name);
    let worker = PgPool::connect_with(options).await.unwrap();
    assert!(store.has_worker(None).await.unwrap());
    assert!(!store.has_worker(Some(&name)).await.unwrap(), "nobody else is there");
    worker.close().await;
    timeout(Duration::from_secs(5), async {
        while store.has_worker(None).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("it still counts somebody who left");
}

/// Postgres makes no index for a foreign key. Without one, each row deleted at
/// one end reads the whole table at the other.
#[sqlx::test(migrator = "MIGRATOR")]
async fn every_foreign_key_has_an_index(pool: PgPool) {
    let without: Vec<String> = sqlx::query_scalar(
        "select conrelid::regclass || ' ' || conname from pg_constraint c
         where contype = 'f' and not exists (
             select 1 from pg_index i where i.indrelid = c.conrelid
                 and (i.indkey::smallint[])[0:cardinality(c.conkey) - 1] = c.conkey)",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(without, [""; 0]);
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_database_that_refuses_is_not_one_that_is_away(pool: PgPool) {
    let store = Store::new(pool);
    let refused = store.allow_command(conversation(&store).await, "nul \0").await.unwrap_err();
    assert!(matches!(refused, StoreError::Failed(_)), "{refused}");
    store.close().await;
    let away = store.stats().await.unwrap_err();
    assert!(matches!(away, StoreError::Unavailable(_)), "{away}");
}

/// Conversations made before there was a queue have to come through unharmed.
#[sqlx::test(migrations = false)]
async fn older_data_is_kept(pool: PgPool) {
    let before = Migrator {
        migrations: MIGRATOR.migrations.iter().filter(|migration| migration.version <= 2).cloned().collect(),
        ..Migrator::DEFAULT
    };
    before.run(&pool).await.unwrap();
    let id = Uuid::now_v7();
    for sql in [
        "insert into conversations (id, title, model, workspace, mode, preview_token)
         values ($1, 'Crème brûlée', 'model', '/w', 'ask', gen_random_uuid())",
        "insert into messages (id, conversation_id, role, content, search_text)
         values (gen_random_uuid(), $1, 'user', '[{\"type\":\"text\",\"text\":\"hello\"}]', 'hello')",
        "insert into runs (id, conversation_id, status, error, finished_at)
         values (gen_random_uuid(), $1, 'failed', 'It broke.', now())",
        "insert into runs (id, conversation_id, status) values (gen_random_uuid(), $1, 'running')",
        "update conversations set active_leaf_id = (select id from messages) where id = $1",
    ] {
        sqlx::query(sql).bind(id).execute(&pool).await.unwrap_or_else(|error| panic!("{sql}: {error}"));
    }
    MIGRATOR.run(&pool).await.unwrap();

    let store = Store::new(pool.clone());
    assert_eq!(Conversations::search(&store, "creme brulee", 5, 0).await.unwrap()[0].id, id);
    let thread = store.thread(Conversations::get(&store, id).await.unwrap().active_leaf_id.unwrap()).await.unwrap();
    assert_eq!(visible_text(&thread[0].content), "hello");
    let problem: serde_json::Value =
        sqlx::query_scalar("select problem from runs where status = 'failed'").fetch_one(&pool).await.unwrap();
    assert_eq!(problem["message"], "It broke.");
    // What was running when the application was updated is over.
    assert!(matches!(start(&store, id, "again").await, Err(StoreError::Busy)));
    store.clean().await.unwrap();
    assert!(start(&store, id, "again").await.is_ok());
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn a_summary_is_kept_with_its_conversation(pool: PgPool) {
    let store = Arc::new(Store::new(pool));
    let id = conversation(&store).await;
    start(&store, id, "hello").await.unwrap();
    let last = Messages::all(&*store, id).await.unwrap()[0].id;
    let compaction = Compaction { summary: "they said hello".to_owned(), upto: last };
    store.set_compaction(id, &compaction).await.unwrap();
    let saved = Conversations::get(&*store, id).await.unwrap().compaction.unwrap();
    assert_eq!((saved.summary, saved.upto), (compaction.summary, last));
}

#[sqlx::test(migrator = "MIGRATOR")]
async fn deleting_a_conversation_never_collides_with_its_answer(pool: PgPool) {
    let store = Store::new(pool);
    for _ in 0..25 {
        let id = conversation(&store).await;
        let ticket = Ticket { run: start(&store, id, "hi").await.unwrap(), attempt: 1 };
        Runs::begin(&store, ticket).await.unwrap();
        let writing = tokio::spawn({
            let store = store.clone();
            async move {
                loop {
                    if let Err(error) = Runs::append(&store, ticket, message("more")).await {
                        break error;
                    }
                }
            }
        });
        tokio::time::sleep(Duration::from_millis(5)).await;
        Conversations::delete(&store, id).await.unwrap();
        assert!(matches!(writing.await.unwrap(), StoreError::NotFound("run")));
    }
}
