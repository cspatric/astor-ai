//! What a conversation gets to know of the others.

mod support;

use serde_json::{Value, json};
use support::{TestApp, model::Reply, of_kind, status};

fn search(query: &str) -> Reply {
    Reply::call("search_conversations", &[("query", query)])
}

/// Two conversations that have ended, with a small model that has read them if
/// there is one.
async fn after_two_talks(synonyms: &[&'static [&'static str]]) -> TestApp {
    let app = TestApp::new().await;
    app.model.takes_as_alike(synonyms);
    for (title, asked, answered) in
        [("The shop", "Which color for the drawing?", "Blue."), ("Sunday", "How long do I bake a loaf?", "An hour.")]
    {
        app.model.will_reply([Reply::text(answered)]);
        let chat = app.conversation("ask").await;
        app.send("PATCH", &chat, json!({ "title": title })).await;
        app.exchange(&chat, asked).await;
    }
    app.let_it_think().await;
    app
}

/// What the model reads when it looks for something, and what the page gets.
async fn find(app: &TestApp, chat: &str, query: &str) -> (String, Value) {
    app.model.will_reply([search(query), Reply::text("I see.")]);
    let events = app.exchange(chat, "What did we say?").await;
    assert_eq!((status(&events), of_kind(&events, "approval_requested").len()), ("completed", 0));
    let prompt = app.model.turns().pop().unwrap();
    let from = prompt.rfind("<tool_response>").unwrap();
    (prompt[from..].to_owned(), of_kind(&events, "tool_result")[0]["result"].clone())
}

const MEANINGS: &[&[&str]] = &[&["logo", "drawing"], &["bread", "loaf"]];

#[tokio::test]
async fn what_was_said_in_another_conversation_is_found_by_what_it_means() {
    let app = after_two_talks(MEANINGS).await;
    let chat = app.conversation("plan").await;
    let (read, result) = find(&app, &chat, "the logo").await;
    assert!(read.contains("<earlier_conversations>\n1. The shop (20"), "{read}");
    assert!(read.contains(", today)\nUser: Which color for the drawing?\nAstor: Blue.\n</earlier_conversations>"));
    let [found] = &result["conversations"].as_array().unwrap()[..] else { panic!("{result}") };
    let conversation = app.get(&format!("/v1/conversations/{}", found["id"].as_str().unwrap())).await;
    assert_eq!((&found["title"], &conversation["title"]), (&json!("The shop"), &json!("The shop")));
    assert_eq!(conversation["messages"][0]["content"][0]["text"], "Which color for the drawing?");

    let (nothing, result) = find(&app, &chat, "the garden").await;
    assert!(nothing.contains("Nothing like that was said") && result.get("conversations").is_none(), "{nothing}");
}

#[tokio::test]
async fn without_the_small_model_the_words_are_enough() {
    let app = after_two_talks(&[]).await;
    let chat = app.conversation("ask").await;
    assert!(find(&app, &chat, "color of the drawing").await.0.contains("Astor: Blue."));
    assert!(find(&app, &chat, "logo").await.0.contains("Nothing like that was said"));
    assert_eq!(app.get("/v1/conversations?query=logo&by=meaning").await, json!([]));
}

#[tokio::test]
async fn what_only_looks_like_an_answer_is_left_out_and_the_best_comes_first() {
    let app = after_two_talks(&[]).await;
    let chat = app.conversation("ask").await;
    let titles = async || {
        let result = find(&app, &chat, "drawing of a loaf").await.1;
        let found = result["conversations"].as_array().unwrap().iter();
        found.map(|found| found["title"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    let as_found = titles().await;
    assert_eq!(as_found.len(), 2);
    app.model.takes_as_answers(&[("The shop", 0.02), ("Sunday", 0.9)]);
    assert_eq!(titles().await, ["Sunday", "The shop"]);
    let app = after_two_talks(&[]).await;
    app.model.takes_as_answers(&[("Blue.", 0.9)]);
    let chat = app.conversation("ask").await;
    let read = find(&app, &chat, "drawing of a loaf").await.0;
    assert!(read.contains("Astor: Blue.") && !read.contains("An hour."), "{read}");
}

#[tokio::test]
async fn its_own_conversation_is_left_out_but_for_what_was_summarized() {
    let app = after_two_talks(MEANINGS).await;
    let chat = app.conversation("ask").await;
    app.model.will_reply([Reply::text("Green.")]);
    app.exchange(&chat, "Which color for the logo of the shop?").await;
    let read = find(&app, &chat, "logo").await.0;
    assert!(read.contains("Astor: Blue.") && !read.contains("Astor: Green."), "{read}");
    let run = app.run(&format!("{chat}/compact"), Value::Null).await;
    app.follow(&run, 0).rest().await;
    assert!(find(&app, &chat, "logo").await.0.contains("Astor: Green."));
}

#[tokio::test]
async fn no_conversation_knows_of_the_others_if_the_user_does_not_want_it() {
    let app = after_two_talks(MEANINGS).await;
    let mut settings = app.get("/v1/settings").await;
    settings["recall_conversations"] = json!(false);
    assert_eq!(app.send("PUT", "/v1/settings", settings).await.0, 200);
    let chat = app.conversation("ask").await;
    let read = find(&app, &chat, "drawing").await.0;
    assert!(read.contains("search_conversations is not available"), "{read}");
    app.let_it_think().await;
    assert_eq!(app.database.count("select count(*) from passages").await, 0);
    assert_eq!(app.get("/v1/conversations?query=logo&by=meaning").await, json!([]));
    // The words are still there for the user.
    assert_eq!(app.get("/v1/conversations?query=drawing").await.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_search_also_finds_conversations_about_the_same() {
    let app = after_two_talks(MEANINGS).await;
    let snippets = async |query: &str| {
        let found = app.get(&format!("/v1/conversations?query={query}")).await;
        found.as_array().unwrap().iter().map(|found| found["snippet"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(snippets("logo").await, [""; 0]);
    assert_eq!(snippets("logo&by=meaning").await, ["Blue."]);
    // Those that have the words come with the others.
    assert_eq!(snippets("drawing").await, ["which color for the drawing?"]);
    assert_eq!(snippets("drawing&by=meaning").await, [""; 0]);

    // The computer is busy, and looking for words takes nothing from it.
    app.model.will_reply([Reply::text(&"A long answer. ".repeat(100)).slow()]);
    let run = app.say(&app.conversation("ask").await, "Tell me more").await;
    let mut events = app.follow(&run, 0);
    events.until("content_block_delta").await;
    assert_eq!((snippets("logo&by=meaning").await.len(), snippets("drawing").await.len()), (0, 1));
}
