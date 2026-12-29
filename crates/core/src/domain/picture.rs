//! Pictures that a model asks for and another one paints. That takes minutes,
//! and the memory of the first one, which would take another minute to come
//! back only to say that the picture is there. So it says beforehand all there
//! is to say, and whether anything is left to do.

use astor_protocol::tool;
use serde_json::Value;

use crate::domain::message::Call;

/// What the model reads if it goes on.
pub const SHOWN: &str =
    "The user is looking at it, with its caption. You cannot see it, so do not say how it came out.";

/// Whether what this tool leaves is a picture.
pub fn is_painted(tool: &str) -> bool {
    [tool::CREATE_IMAGE, tool::EDIT_IMAGE].contains(&tool)
}

/// Whether nothing is left to do after this call.
pub fn is_last_step(call: &Call) -> bool {
    is_painted(&call.name) && call.input.get("last_step").and_then(Value::as_bool).unwrap_or_default()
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
