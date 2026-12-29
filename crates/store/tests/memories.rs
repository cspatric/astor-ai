//! What is known about the user, in a real database.

use std::time::Duration;

use astor_core::{
    domain::{
        conversation::{Effort, Mode, NewConversation},
        meaning::Meaning,
        memory::{MOST, Memory, MemoryKind, MemoryPatch, NewMemory, Origin},
        settings::Settings,
    },
    jobs,
    memory::Lesson,
    ports::{
        Added, Claim, Cleaning as _, Conversations, Job, Jobs as _, Lane, Memories, NewJob, SettingsStore as _,
        StoreError,
    },
};
use astor_store::{Store, testing::TestDatabase};
use futures_util::future::join_all;
use uuid::Uuid;

fn new(text: &str) -> NewMemory {
    let evidence = Some(format!("Hi, {text}"));
    NewMemory { origin: Origin::Learned, evidence, ..NewMemory::told(MemoryKind::Setup, text.into(), None) }
}

async fn add(store: &Store, text: &str) -> Uuid {
    let Added::Kept(memory) = store.add(new(text)).await.unwrap() else { panic!("{text} is not new") };
    memory.id
}

async fn conversation(store: &Store) -> Uuid {
    let chat = NewConversation {
        title: "Chat".into(),
        model: "m".into(),
        workspace: "/tmp".into(),
        mode: Mode::Ask,
        effort: Effort::Medium,
    };
    store.create(chat).await.unwrap().id
}

/// A lesson in the hands of a worker.
async fn lesson(store: &Store, conversation: Uuid) -> Job {
    let lesson = Lesson { conversation, after: None, said: "I use Vim".into(), told: vec![] };
    store.enqueue(NewJob { delay: Duration::ZERO, ..jobs::learn(&lesson) }).await.unwrap();
    let Claim::Taken(job) = store.claim(Lane::Background, "w", &[], Duration::from_secs(30)).await.unwrap() else {
        panic!("it is waiting")
    };
    job
}

async fn known(store: &Store) -> Vec<Memory> {
    Memories::list(store).await.unwrap()
}

async fn texts(store: &Store) -> Vec<String> {
    known(store).await.into_iter().map(|memory| memory.text).collect()
}

#[tokio::test]
async fn nothing_is_known_twice() {
    let database = TestDatabase::new().await;
    let store = &database.store;
    let vim = add(store, "I use Vim").await;
    assert_eq!(store.add(new("i  use “vím”.")).await.unwrap(), Added::KnownAlready);
    let emacs = add(store, "I use Emacs").await;
    assert_eq!(texts(store).await, ["I use Emacs", "I use Vim"]);

    let edit = async |text: Option<&str>, kind| {
        store.edit(emacs, &MemoryPatch { kind, text: text.map(Into::into) }).await.unwrap()
    };
    assert_eq!(edit(Some("i use vim"), None).await, None);
    let filed = edit(None, Some(MemoryKind::Preference)).await.unwrap();
    assert_eq!((filed.kind, filed.origin), (MemoryKind::Preference, Origin::Learned));
    assert_eq!(filed.evidence.as_deref(), Some("Hi, I use Emacs"));
    let Memory { text, origin, evidence, .. } = edit(Some("I use Helix"), None).await.unwrap();
    assert_eq!((text.as_str(), origin, evidence), ("I use Helix", Origin::Told, None));

    store.forget(vim).await.unwrap();
    assert!(matches!(store.forget(vim).await, Err(StoreError::NotFound("memory"))));
    store.forget_all().await.unwrap();
    assert_eq!(texts(store).await, [""; 0]);
}

#[tokio::test]
async fn forgetting_is_for_good() {
    let database = TestDatabase::new().await;
    let store = &database.store;
    let npm = add(store, "I use npm").await;
    let yarn = add(store, "I use Yarn").await;
    store.replace(npm, yarn).await.unwrap();
    let pnpm = add(store, "I use pnpm").await;
    store.replace(yarn, pnpm).await.unwrap();
    let now = known(store).await;
    assert_eq!((now.len(), now[0].replaced.as_deref()), (1, Some("I use Yarn")));

    // In a circle, all of them would disappear.
    store.replace(pnpm, npm).await.unwrap();
    assert_eq!(texts(store).await, ["I use pnpm"]);

    // Corrected back to what it had replaced, and still one that can be forgotten.
    let patch = MemoryPatch { kind: None, text: Some("I use npm".into()) };
    store.edit(pnpm, &patch).await.unwrap().unwrap();
    store.forget(pnpm).await.unwrap();
    assert_eq!(database.count("select count(*) from memories").await, 0);
}

#[tokio::test]
async fn a_lesson_that_was_dropped_adds_nothing() {
    let database = TestDatabase::new().await;
    let store = &database.store;
    let chat = conversation(store).await;
    let learn = async |job: &Job, text: &str| {
        store.learn(job, NewMemory { conversation_id: Some(chat), ..new(text) }, None).await
    };
    let go = add(store, "I use Go").await;
    let edit = async |patch| store.edit(go, &patch).await.unwrap();
    let off = Settings { learn_about_me: false, ..Settings::default() };

    let job = lesson(store, chat).await;
    edit(MemoryPatch { kind: Some(MemoryKind::Work), text: None }).await;
    store.save(&Settings::default()).await.unwrap();
    learn(&job, "I use Vim").await.unwrap();
    assert_eq!(texts(store).await, ["I use Vim", "I use Go"]);
    // Somebody else has taken it since then.
    let late = Job { attempt: job.attempt - 1, ..job };
    assert!(matches!(learn(&late, "I use Emacs").await, Err(StoreError::Superseded)));
    store.forget_all().await.unwrap();

    for way in ["forget", "forget all", "correct", "turn off"] {
        let one = add(store, "I use Go").await;
        let job = lesson(store, chat).await;
        match way {
            "forget" => store.forget(one).await.unwrap(),
            "forget all" => store.forget_all().await.unwrap(),
            "correct" => {
                let patch = MemoryPatch { kind: None, text: Some("I use Rust".into()) };
                store.edit(one, &patch).await.unwrap().unwrap();
            }
            _ => store.save(&off).await.unwrap(),
        }
        assert!(matches!(learn(&job, "I use Vim").await, Err(StoreError::Superseded)), "{way}");
        assert!(!texts(store).await.contains(&"I use Vim".to_owned()), "{way}");
        store.forget_all().await.unwrap();
    }
}

#[tokio::test]
async fn what_is_learned_takes_the_place_of_what_it_corrects() {
    let database = TestDatabase::new().await;
    let store = &database.store;
    let chat = conversation(store).await;
    let npm = add(store, "I use npm").await;
    let job = lesson(store, chat).await;
    let pnpm = NewMemory { conversation_id: Some(chat), ..new("I use pnpm") };
    store.learn(&job, pnpm.clone(), Some(npm)).await.unwrap();
    let now = known(store).await;
    assert_eq!((now.len(), now[0].id, now[0].replaced.as_deref()), (1, pnpm.id, Some("I use npm")));

    Conversations::delete(store, chat).await.unwrap();
    assert!(matches!(store.learn(&job, pnpm, None).await, Err(StoreError::NotFound("conversation"))));
}

#[tokio::test]
async fn there_is_a_limit_even_for_many_at_once() {
    let database = TestDatabase::new().await;
    let store = &database.store;
    database
        .run(&format!(
            "insert into memories (id, kind, text, signature, origin)
             select gen_random_uuid(), 'other', 'fact ' || n, 'fact ' || n, 'told' from generate_series(1, {}) n",
            MOST - 3
        ))
        .await;
    let texts: Vec<String> = (0..12).map(|n| format!("I have {n} plants")).collect();
    let added = join_all(texts.iter().map(|text| store.add(new(text)))).await;
    let is_kept = |added: &&Result<Added, StoreError>| matches!(added, Ok(Added::Kept(_)));
    assert_eq!(added.iter().filter(is_kept).count(), 3, "{added:?}");
    assert!(added.iter().any(|added| matches!(added, Ok(Added::Full))));
    assert_eq!(known(store).await.len(), MOST);
    // It is known, and that comes first.
    assert_eq!(store.add(new("fact 1")).await.unwrap(), Added::KnownAlready);
}

#[tokio::test]
async fn old_versions_do_not_stay_forever() {
    let database = TestDatabase::new().await;
    let store = &database.store;
    let npm = add(store, "I use npm").await;
    let pnpm = add(store, "I use pnpm").await;
    store.replace(npm, pnpm).await.unwrap();
    store.clean().await.unwrap();
    assert_eq!(known(store).await[0].replaced.as_deref(), Some("I use npm"));
    database.run("update memories set updated_at = now() - interval '181 days'").await;
    store.clean().await.unwrap();
    let known = known(store).await;
    assert_eq!((known.len(), known[0].replaced.as_deref()), (1, None));
}

#[tokio::test]
async fn a_memory_outlives_its_conversation_without_the_words_around_it() {
    let database = TestDatabase::new().await;
    let store = &database.store;
    let chat = conversation(store).await;
    let vim = NewMemory { conversation_id: Some(chat), ..new("I use Vim") };
    assert!(matches!(store.add(vim).await, Ok(Added::Kept(_))));
    Conversations::delete(store, chat).await.unwrap();
    let known = known(store).await.remove(0);
    assert_eq!((known.text.as_str(), known.conversation_id, known.evidence), ("I use Vim", None, None));

    // Not even when it is being learned at that very moment.
    for n in 0..20 {
        let chat = conversation(store).await;
        let job = lesson(store, chat).await;
        let cat = NewMemory { conversation_id: Some(chat), ..new(&format!("I have {n} cats")) };
        let (learned, deleted) = tokio::join!(store.learn(&job, cat, None), Conversations::delete(store, chat));
        deleted.unwrap();
        assert!(matches!(learned, Ok(()) | Err(StoreError::NotFound("conversation"))), "{learned:?}");
        store.complete(&job).await.unwrap();
    }
    assert_eq!(database.count("select count(*) from memories where evidence is not null").await, 0);
}

#[tokio::test]
async fn what_a_memory_means_lasts_as_long_as_its_words() {
    let database = TestDatabase::new().await;
    let store = &database.store;
    let (vim, tea) = (add(store, "I use Vim").await, add(store, "I like tea").await);
    let meaning = |vector: [f32; 2]| Meaning { model: "m".into(), vector: vector.into() };
    store.understand(vim, "I use Vim", &meaning([1.0, 0.0])).await.unwrap();
    store.understand(tea, "I like tea", &meaning([0.0, 1.0])).await.unwrap();
    assert_eq!(store.compare(&meaning([0.0, 1.0])).await.unwrap(), [(vim, 0.0), (tea, 1.0)].into());
    assert_eq!(store.compare(&Meaning { model: "other".into(), ..meaning([0.0, 1.0]) }).await.unwrap(), [].into());

    let edit = async |text: Option<&str>, kind| {
        store.edit(tea, &MemoryPatch { kind, text: text.map(Into::into) }).await.unwrap()
    };
    edit(None, Some(MemoryKind::Preference)).await;
    assert_eq!(store.unread("m", 10).await.unwrap(), []);
    edit(Some("I like coffee"), None).await;
    store.understand(tea, "I like tea", &meaning([0.0, 1.0])).await.unwrap();
    assert_eq!(store.unread("m", 10).await.unwrap(), [(tea, "I like coffee".to_owned())]);
    assert_eq!(store.unread("other", 10).await.unwrap().len(), 2);
}
