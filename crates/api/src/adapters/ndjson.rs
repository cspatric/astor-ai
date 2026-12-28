use bytes::{Buf as _, BytesMut};
use futures_util::{Stream, StreamExt as _};
use serde::de::DeserializeOwned;

/// Reads newline-delimited JSON from a response body.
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

    pub async fn next<T: DeserializeOwned>(&mut self) -> Option<Result<T, LineError>> {
        loop {
            if let Some(end) = self.buffer.iter().position(|byte| *byte == b'\n') {
                let line = self.buffer.split_to(end);
                self.buffer.advance(1);
                if line.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                return Some(serde_json::from_slice(&line).map_err(Into::into));
            }
            match self.body.next().await {
                Some(Ok(bytes)) => self.buffer.extend_from_slice(&bytes),
                Some(Err(error)) => return Some(Err(error.into())),
                None if self.buffer.iter().all(u8::is_ascii_whitespace) => return None,
                None => return Some(serde_json::from_slice(&self.buffer.split()).map_err(Into::into)),
            }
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
}
