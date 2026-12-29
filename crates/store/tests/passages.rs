//! What was said in the conversations, cut in passages, in a real database.

use astor_core::{
    domain::{
        conversation::{Conversation, ConversationPatch, Effort, Mode, NewConversation},
        meaning::Meaning,
        memory::MemoryChanges,
        message::{Block, Message, NewMessage},
        prompt::Role,
        recall::{Passage, Question, passages},
        run::{RunKind, RunStatus},
        settings::Settings,
    },
    ports::{Conversations, End, Messages as _, NewRun, Passages as _, Runs, SettingsStore as _, Start, Ticket},
};
use astor_store::{Store, testing::TestDatabase};
use uuid::Uuid;

async fn conversation(store: &Store, title: &str) -> Conversation {
    let new = NewConversation {
        title: title.into(),
        model: "m".into(),
        workspace: "/tmp".into(),
        mode: Mode::Ask,
        effort: Effort::Medium,
    };
    store.create(new).await.unwrap()
}

fn text(text: &str) -> Vec<Block> {
    vec![Block::Text { text: text.into() }]
}

/// Starts to answer a question. `finish` is what ends it.
async fn ask(store: &Store, conversation: Uuid, asked: &str) -> (Ticket, Message) {
    let id = Uuid::now_v7();
    let parent = Conversations::get(store, conversation).await.unwrap().active_leaf_id;
    let message = Box::new(NewMessage::from_user(parent, text(asked)));
    let start = Start::Message { message, memory: MemoryChanges::default(), title: None };
    let question = store.start(NewRun { id, conversation, kind: RunKind::Answer, start }, vec![]).await.unwrap();
    let ticket = Ticket { run: id, attempt: 1 };
    store.begin(ticket).await.unwrap();
    (ticket, question.unwrap())
}

async fn finish(store: &Store, (ticket, question): (Ticket, Message), said: &str) {
    let answer = NewMessage { role: Role::Assistant, ..NewMessage::from_user(Some(question.id), text(said)) };
    store.append(ticket, answer).await.unwrap();
    store.finish(ticket, &End { status: RunStatus::Completed, problem: None }, 0, vec![]).await.unwrap();
}

async fn cut(store: &Store) -> usize {
    let outdated = store.outdated().await.unwrap();
    for conversation in &outdated {
        let thread = store.thread(conversation.active_leaf_id.unwrap()).await.unwrap();
        store.replace(conversation, &passages(&thread)).await.unwrap();
    }
    outdated.len()
}

async fn unread(store: &Store, model: &str) -> Vec<String> {
    store.unread(model, 10).await.unwrap().into_iter().map(|(_, text)| text).collect()
}

fn meaning(model: &str, vector: [f32; 2]) -> Meaning {
    Meaning { model: model.into(), vector: vector.into() }
}

async fn read_all(store: &Store, model: &str) {
    for (id, _) in store.unread(model, 10).await.unwrap() {
        store.understand(id, &meaning(model, [1.0, 0.0])).await.unwrap();
    }
}

#[tokio::test]
async fn only_what_is_new_has_to_be_read_again() {
    let database = TestDatabase::new().await;
    let store = &database.store;
    let chat = conversation(store, "Bread").await;
    assert_eq!(cut(store).await, 0);
    let first = ask(store, chat.id, "How long?").await;
    assert_eq!((cut(store).await, unread(store, "m").await), (1, vec!["Bread\nUser: How long?".to_owned()]));
    finish(store, first, "An hour.").await;
    assert_eq!((cut(store).await, cut(store).await), (1, 0));
    assert_eq!(unread(store, "m").await, ["Bread\nUser: How long?\nAstor: An hour."]);
    read_all(store, "m").await;
    assert_eq!((unread(store, "m").await.len(), unread(store, "other").await.len()), (0, 1));

    finish(store, ask(store, chat.id, "How hot?").await, "Very.").await;
    assert_eq!(cut(store).await, 1);
    assert_eq!(unread(store, "m").await, ["Bread\nUser: How hot?\nAstor: Very."]);
    read_all(store, "m").await;

    // Another question in the place of the first one, and then another title.
    let back = ConversationPatch { active_leaf_id: chat.active_leaf_id, ..ConversationPatch::default() };
    store.update(chat.id, back).await.unwrap();
    let title = ConversationPatch { title: Some("Rye bread".into()), ..ConversationPatch::default() };
    store.update(chat.id, title).await.unwrap();
    assert_eq!(cut(store).await, 1);
    let latest_first = ["Rye bread\nUser: How hot?\nAstor: Very.", "Rye bread\nUser: How long?\nAstor: An hour."];
    assert_eq!(unread(store, "m").await, latest_first);
}

#[tokio::test]
async fn passages_are_compared_with_what_the_same_model_made_of_them() {
    let database = TestDatabase::new().await;
    let store = &database.store;
    let bread = conversation(store, "Bread").await;
    finish(store, ask(store, bread.id, "How long?").await, "An hour.").await;
    let logo = conversation(store, "Logo").await;
    finish(store, ask(store, logo.id, "Which color?").await, "Blue.").await;
    cut(store).await;
    read_all(store, "m").await;

    let find = async |model: &str| {
        let question = Question::new("color", Some(meaning(model, [1.0, 0.0])));
        let best = question.best(store.compare(&question).await.unwrap());
        store.read(&best.iter().map(|place| place.id).collect::<Vec<_>>()).await.unwrap()
    };
    let found = find("m").await;
    let titles: Vec<_> = found.iter().map(|found| found.conversation.title.as_str()).collect();
    assert_eq!(titles, ["Logo", "Bread"]);
    let thread = store.thread(Conversations::get(store, logo.id).await.unwrap().active_leaf_id.unwrap()).await.unwrap();
    let passage = Passage { message_id: thread[0].id, asked: "Which color?".into(), said: "Blue.".into() };
    assert_eq!((&found[0].passage, found[0].said_at), (&passage, thread[0].created_at));
    // To another model, only the words say something.
    assert_eq!(find("other").await.len(), 1);

    store.delete(logo.id).await.unwrap();
    assert_eq!(find("m").await.len(), 1);
}

#[tokio::test]
async fn nothing_is_left_when_the_user_does_not_want_it() {
    let database = TestDatabase::new().await;
    let store = &database.store;
    let chat = conversation(store, "Bread").await;
    finish(store, ask(store, chat.id, "How long?").await, "An hour.").await;
    cut(store).await;
    store.save(&Settings { recall_conversations: false, ..Settings::default() }).await.unwrap();
    assert_eq!(database.count("select count(*) from passages").await, 0);
    // All of it can come back.
    assert_eq!(cut(store).await, 1);
}
