//! Names for conversations.

use crate::domain::{message::Block, text::fold};

/// Asks the model for a title, at the end of the conversation it just had.
pub const REQUEST: &str = "Write a title for this conversation, with 3 to 6 words, in the language the user writes in. Do not call functions. Reply with the title only, without quotes.";

pub const LONGEST: usize = 120;

/// Until there is something to name it after.
pub const UNTITLED: &str = "New chat";

/// A readable title right away, while the model has not suggested one.
pub fn provisional(content: &[Block]) -> Option<String> {
    const MAX: usize = 48;
    let text = content.iter().find_map(|block| match block {
        Block::Text { text } => text.lines().map(str::trim).find(|line| !line.is_empty()),
        Block::Attachment { name, .. } => Some(name.as_str()),
        _ => None,
    })?;
    if text.chars().count() <= MAX {
        return Some(text.to_owned());
    }
    // One more, to know whether the last word is whole.
    let short: String = text.chars().take(MAX + 1).collect();
    let short = short.rsplit_once(' ').map_or(short.as_str(), |(head, _)| head);
    Some(format!("{}…", short.trim_end_matches([',', '.', ':', ';'])))
}

/// What the model answered, without the decoration that models like to add.
pub fn clean(raw: &str) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line = line.trim_start_matches(['#', '*', ' ']);
    // "Title:" in any of the languages that borrowed the word from Latin.
    let line = line.split_once(':').filter(|(label, _)| fold(label).starts_with("tit")).map_or(line, |(_, rest)| rest);
    let title = line.trim_matches(['"', '\'', '*', '“', '”', '`', '.', ' ']);
    let length = title.chars().count();
    (2..=80).contains(&length).then(|| title.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_are_short_and_clean() {
        let long = "Write a Python script that reads the sales file, adds up the totals, and saves them";
        let text = |text: &str| [Block::Text { text: text.into() }];
        assert_eq!(provisional(&text(long)).as_deref(), Some("Write a Python script that reads the sales file…"));
        assert_eq!(provisional(&text("\n")), None);
        assert_eq!(clean("**\"Reading floor plans\"**.\nmore").as_deref(), Some("Reading floor plans"));
        assert_eq!(clean("\n"), None);
    }
}
