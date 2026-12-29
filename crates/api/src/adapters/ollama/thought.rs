//! Where a model writes what it thinks.
//!
//! The models that think do it between two tags, at the start of each answer. The
//! first one is already in the prompt, and so are both when it has to answer
//! without thinking.

const OPEN: &str = "<think>";
const CLOSE: &str = "</think>";

/// How an answer begins when the model may think.
pub const BEGUN: &str = "<think>\n";
/// How it begins when it may not, which is having thought of nothing.
pub const SKIPPED: &str = "<think>\n\n</think>\n\n";

/// A thought as it is written before an answer.
pub fn closed(thinking: &str) -> String {
    format!("{OPEN}\n{thinking}\n{CLOSE}\n\n")
}

/// An answer without what the model thought before it. Having thought of nothing
/// takes no room, and leaving it in is what the server has already read.
pub fn without(raw: &str) -> &str {
    match raw.split_once(CLOSE) {
        Some((_, said)) if raw.starts_with(OPEN) && !raw.starts_with(SKIPPED) => said.trim_start_matches('\n'),
        _ => raw,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_it_thought_is_left_out_of_what_it_said() {
        let raw = |thinking: &str| format!("{}Yes.", closed(thinking));
        assert_eq!((without(&raw("hm")), without("Yes.\n</think>")), ("Yes.", "Yes.\n</think>"));
        assert_eq!(without(&format!("{SKIPPED}Yes.")), raw(""), "it is what the model was given");
    }
}
