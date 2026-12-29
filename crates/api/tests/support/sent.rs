//! Pictures that the user sends along with a message.

use serde_json::{Value, json};

use super::TestApp;

/// As much of a picture as Astor looks at.
pub const KITE: &[u8] = b"\x89PNG\r\n\x1a\na kite";

pub async fn upload(app: &TestApp, field: &str, name: &str, data: &[u8]) -> (u16, Value) {
    let head = format!("--part\r\ncontent-disposition: form-data; name=\"{field}\"; filename=\"{name}\"\r\n\r\n");
    let body = [head.as_bytes(), data, b"\r\n--part--"].concat();
    let sent = app.http.post(format!("{}/v1/files", app.url));
    let sent = sent.header("content-type", "multipart/form-data; boundary=part").body(body).send().await.unwrap();
    (sent.status().as_u16(), sent.json().await.unwrap())
}

pub async fn picture(app: &TestApp) -> Value {
    let (code, file) = upload(app, "file", "kite.png", KITE).await;
    assert_eq!(code, 201, "{file}");
    file["id"].clone()
}

/// Shows a picture and says something about it, or nothing at all.
pub async fn show(app: &TestApp, chat: &str, file: &Value, words: &str) -> (u16, Value) {
    let source = json!({ "type": "file", "file_id": file });
    let content = json!([{ "type": "image", "source": source }, { "type": "text", "text": words }]);
    app.send("POST", &format!("{chat}/messages"), json!({ "content": content })).await
}

pub async fn shown(app: &TestApp, chat: &str, file: &Value, words: &str) -> Vec<Value> {
    let (code, started) = show(app, chat, file, words).await;
    assert_eq!(code, 202, "{started}");
    app.follow(started["run_id"].as_str().unwrap(), 0).rest().await
}
