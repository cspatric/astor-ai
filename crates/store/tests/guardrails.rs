//! What the guardrails did, in a real database.

use astor_core::{
    domain::{
        conversation::{Effort, Mode, NewConversation},
        guardrails::{Category, NewEvent, Outcome, Source, Stage},
    },
    ports::{Cleaning as _, Conversations, GuardrailLog as _},
};
use astor_store::{Store, testing::TestDatabase};
use uuid::Uuid;

fn event(conversation_id: Option<Uuid>, excerpt: &str) -> NewEvent {
    NewEvent {
        conversation_id,
        stage: Stage::Input,
        category: Category::SelfHarm,
        outcome: Outcome::Blocked,
        source: Source::Classifier,
        excerpt: Some(excerpt.to_owned()),
    }
}

async fn excerpts(store: &Store, limit: u32, before: Option<Uuid>) -> Vec<String> {
    store.events(limit, before).await.unwrap().into_iter().filter_map(|event| event.what.excerpt).collect()
}

#[tokio::test]
async fn the_latest_events_come_first_a_page_at_a_time() {
    let db = TestDatabase::new().await;
    for text in ["one", "two\0", "three"] {
        db.store.record(event(None, text)).await.unwrap();
    }
    let first = db.store.events(2, None).await.unwrap();
    assert_eq!(first[1].what, event(None, "two"));
    assert_eq!(excerpts(&db.store, 2, None).await, ["three", "two"]);
    assert_eq!(excerpts(&db.store, 2, Some(first[1].id)).await, ["one"]);
    db.store.forget_events().await.unwrap();
    assert_eq!(excerpts(&db.store, 2, None).await, Vec::<String>::new());
}

#[tokio::test]
async fn events_go_away_with_their_conversation_or_with_time() {
    let db = TestDatabase::new().await;
    let chat = NewConversation {
        title: "Chat".into(),
        model: "m".into(),
        workspace: "/tmp".into(),
        mode: Mode::Ask,
        effort: Effort::Medium,
    };
    let chat = db.store.create(chat).await.unwrap().id;
    db.store.record(event(Some(chat), "in a chat")).await.unwrap();
    db.store.record(event(None, "old")).await.unwrap();
    db.run("update guardrail_events set created_at = now() - interval '91 days' where excerpt = 'old'").await;
    db.store.clean().await.unwrap();
    assert_eq!(excerpts(&db.store, 9, None).await, ["in a chat"]);
    Conversations::delete(&db.store, chat).await.unwrap();
    assert_eq!(excerpts(&db.store, 9, None).await, Vec::<String>::new());
    db.store.record(event(Some(chat), "too late")).await.unwrap();
    assert_eq!(excerpts(&db.store, 9, None).await, Vec::<String>::new());
}
