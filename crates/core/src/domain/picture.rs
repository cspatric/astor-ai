//! Pictures that a model asks for and another one paints. That takes minutes,
//! and the memory of the first one, which would take another minute to come
//! back only to say that the picture is there. So it says beforehand all there
//! is to say, and whether anything is left to do.
//!
//! A diagram is there at once. Still, a large model on a small computer takes
//! longer to say so than the user takes to see it.

use astor_protocol::tool;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::domain::{
    message::{Block, Call, Message},
    prompt::ImageSource,
};

/// What the model reads if it goes on.
pub const SHOWN: &str =
    "The user is looking at it, with its caption. You cannot see it, so do not say how it came out.";

/// Whether what this tool leaves is a picture.
pub fn is_painted(tool: &str) -> bool {
    [tool::CREATE_IMAGE, tool::EDIT_IMAGE].contains(&tool)
}

/// Whether nothing is left to do after this call.
pub fn is_last_step(call: &Call) -> bool {
    let shows = is_painted(&call.name) || call.name == tool::DRAW_DIAGRAM;
    shows && call.input.get("last_step").and_then(Value::as_bool).unwrap_or_default()
}

/// The pictures that the user sent, in the order in which they came.
pub fn sent(thread: &[Message]) -> Vec<Uuid> {
    let mut sent = Vec::new();
    for block in thread.iter().flat_map(|message| &message.content) {
        if let Block::Image { source: ImageSource::File { file_id } } = block
            && !sent.contains(file_id)
        {
            sent.push(*file_id);
        }
    }
    sent
}

/// What the model calls one of them, which is how Qwen was taught to tell them
/// apart. It would get an id wrong sooner or later.
pub fn name(at: usize) -> String {
    format!("Picture {}", at + 1)
}

/// Which one has this name. `None` for a file.
fn position(name: &str) -> Option<usize> {
    let name = name.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    let number = name.strip_prefix("picture").or_else(|| name.strip_prefix("image")).unwrap_or(&name);
    number.trim_start_matches([' ', '-', '_', '#']).parse::<usize>().ok()?.checked_sub(1)
}

/// Puts the id of a picture that the user sent where the model wrote its name. A
/// file stays as it is. If there is no such picture, says what there is.
pub fn point_at(input: &mut Value, thread: &[Message]) -> Result<(), String> {
    let Some(named) = input.get("picture").and_then(Value::as_str) else { return Ok(()) };
    let sent = sent(thread);
    let found = match (position(named), Uuid::parse_str(named)) {
        (Some(at), _) => sent.get(at),
        (None, Ok(id)) => sent.iter().find(|known| **known == id),
        (None, Err(_)) => return Ok(()),
    };
    if let Some(id) = found {
        input["picture"] = json!(id);
        return Ok(());
    }
    let known: Vec<String> = (0..sent.len()).map(name).collect();
    Err(match known.as_slice() {
        [] => "the user sent no picture. Name a file instead.".to_owned(),
        _ => format!("the user sent no such picture. There is {}. Name one of them, or a file.", known.join(", ")),
    })
}

/// All that a call says: to whoever paints, and to the user.
pub fn words(input: &Value) -> String {
    let text = |name: &str| input.get(name).and_then(Value::as_str);
    match (text("prompt"), text("caption")) {
        (Some(prompt), Some(caption)) => format!("{prompt}\n{caption}"),
        // Another program may have a tool with this name, and other names in it.
        _ => input.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{prompt::Role, thread::tests::message};

    #[test]
    fn a_picture_goes_by_its_place_in_the_conversation() {
        let [kite, boat] = [Uuid::now_v7(), Uuid::now_v7()];
        let shows = |id: Uuid| Block::Image { source: ImageSource::File { file_id: id } };
        let thread = [message(Role::User, vec![shows(kite)]), message(Role::User, vec![shows(kite), shows(boat)])];
        let named = |name: &str, thread: &[Message]| {
            let mut input = json!({ "picture": name });
            point_at(&mut input, thread).map(|()| input["picture"].as_str().unwrap().to_owned())
        };
        for name in ["Picture 2", "picture-2", "Picture 2:", "[Picture 2]", "image 2", "2", &boat.to_string()] {
            assert_eq!(named(name, &thread), Ok(boat.to_string()), "{name}");
        }
        for file in ["beach.png", "picture 2.png", "photos/2", "Picture", "Picture 0", "2024-01-02"] {
            assert_eq!(named(file, &thread), Ok(file.to_owned()));
        }
        let missing = named("Picture 3", &thread).unwrap_err();
        assert!(missing.contains("There is Picture 1, Picture 2."), "{missing}");
        assert!(named(&Uuid::now_v7().to_string(), &thread).is_err(), "it is of another conversation");
        assert!(named("Picture 1", &[]).unwrap_err().contains("sent no picture"));
    }
}
