use bytes::{Buf as _, Bytes, BytesMut};
use futures_util::{Stream, StreamExt as _};
use serde::de::DeserializeOwned;

/// Reads JSON as it comes in a response body, a line at a time.
pub struct Lines<S> {
    body: S,
    buffer: BytesMut,
}

#[derive(Debug, thiserror::Error)]
pub enum LineError {
    #[error("connection lost: {0}")]
    Transport(#[from] reqwest::Error),
    #[error("unexpected data: {0}")]
    Decode(#[from] serde_json::Error),
}

impl<S: Stream<Item = reqwest::Result<bytes::Bytes>> + Unpin> Lines<S> {
    pub fn new(body: S) -> Self {
        Self { body, buffer: BytesMut::new() }
    }

    async fn line(&mut self) -> Option<Result<Bytes, LineError>> {
        loop {
            if let Some(end) = self.buffer.iter().position(|byte| *byte == b'\n') {
                let line = self.buffer.split_to(end).freeze();
                self.buffer.advance(1);
                if line.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                return Some(Ok(line));
            }
            match self.body.next().await {
                Some(Ok(bytes)) => self.buffer.extend_from_slice(&bytes),
                Some(Err(error)) => return Some(Err(error.into())),
                None if self.buffer.iter().all(u8::is_ascii_whitespace) => return None,
                None => return Some(Ok(self.buffer.split().freeze())),
            }
        }
    }

    /// The next line of newline-delimited JSON.
    pub async fn next<T: DeserializeOwned>(&mut self) -> Option<Result<T, LineError>> {
        let line = self.line().await?;
        Some(line.and_then(|line| Ok(serde_json::from_slice(&line)?)))
    }

    /// The data of the next server-sent event, for servers that put each one in
    /// a single line and end with `[DONE]`.
    pub async fn event<T: DeserializeOwned>(&mut self) -> Option<Result<T, LineError>> {
        loop {
            let line = match self.line().await? {
                Ok(line) => line,
                Err(error) => return Some(Err(error)),
            };
            // The rest are comments, that keep the connection open, and names.
            let Some(data) = line.strip_prefix(b"data:") else { continue };
            return match data.trim_ascii() {
                b"[DONE]" => None,
                data => Some(serde_json::from_slice(data).map_err(Into::into)),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::stream;

    #[tokio::test]
    async fn joins_lines_split_across_chunks() {
        let chunks = ["{\"a\"", ":1}\n\n{\"a\":2}", "\n{\"a\":3}"].map(|c| Ok(bytes::Bytes::from(c)));
        let mut lines = Lines::new(stream::iter(chunks));
        let mut seen = Vec::new();
        while let Some(line) = lines.next::<serde_json::Value>().await {
            seen.push(line.unwrap()["a"].as_i64().unwrap());
        }
        assert_eq!(seen, [1, 2, 3]);
    }

    #[tokio::test]
    async fn events_end_when_the_server_says_so() {
        let chunks =
            [": wait\n\nda", "ta: {\"a\":1}\r\n\r\nevent: b\ndata:{\"a\":2}\n\n", "data: [DONE]\n\ndata: {\"a\":3}\n"];
        let mut lines = Lines::new(stream::iter(chunks.map(|c| Ok(bytes::Bytes::from(c)))));
        let mut seen = Vec::new();
        while let Some(event) = lines.event::<serde_json::Value>().await {
            seen.push(event.unwrap()["a"].as_i64().unwrap());
        }
        assert_eq!(seen, [1, 2]);
    }
}
