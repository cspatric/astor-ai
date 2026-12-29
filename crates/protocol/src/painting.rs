//! What Astor and its painter say to each other. The painter is a large model
//! that takes the whole graphics card, and only while it paints.

use serde::{Deserialize, Serialize};

use crate::base64_text;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaintRequest {
    pub prompt: String,
    pub canvas: Canvas,
}

/// What a painting starts from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Canvas {
    Blank(Shape),
    /// Another picture, as it is in its file.
    Picture(#[serde(with = "base64_text")] Vec<u8>),
}

/// Which size each one is, the painter knows best.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    #[default]
    Square,
    Wide,
    Tall,
}

/// What it says while it works, in a line each. One of the last two ends it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaintEvent {
    /// So many steps are done, each about as long as the others.
    Step { done: u32, of: u32 },
    /// A PNG. All the memory that it took is free again.
    Picture(#[serde(with = "base64_text")] Vec<u8>),
    /// Why there is none.
    Failed(String),
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_painting_is_asked_for_and_told_in_plain_json() {
        let asked = |canvas| serde_json::to_value(PaintRequest { prompt: "A cat".into(), canvas }).unwrap();
        assert_eq!(asked(Canvas::Blank(Shape::Wide)), json!({"prompt": "A cat", "canvas": {"blank": "wide"}}));
        assert_eq!(asked(Canvas::Picture(vec![0, 255]))["canvas"], json!({"picture": "AP8="}));
        let told = |line| serde_json::from_value::<PaintEvent>(line).unwrap();
        assert_eq!(told(json!({"step": {"done": 1, "of": 4}})), PaintEvent::Step { done: 1, of: 4 });
        assert_eq!(told(json!({"picture": "AP8="})), PaintEvent::Picture(vec![0, 255]));
    }
}
