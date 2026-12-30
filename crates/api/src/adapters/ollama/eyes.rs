//! A model that sees, with its eyes closed.
//!
//! They are a file of their own, and take a sixth of a small graphics card even when
//! there is nothing to look at. Without them the rest may fit there whole, and then it
//! writes twice as fast. So that rest gets a name of its own in Ollama: it is the same
//! file, and takes no more of the disk.

/// How that name ends.
const CLOSED: &str = "-astor-text";

pub fn closed(model: &str) -> String {
    format!("{model}{CLOSED}")
}

/// The model that a name is for, with its eyes or without them.
pub fn owner(name: &str) -> &str {
    name.strip_suffix(CLOSED).unwrap_or(name)
}

pub fn are_closed(name: &str) -> bool {
    name.ends_with(CLOSED)
}

/// The digest of the file with everything but the eyes, if they are in another one.
/// Ollama tells the files of a model in this order, each in a line.
pub fn all_but(modelfile: &str) -> Option<&str> {
    // What was added to a model in training would be left behind.
    if modelfile.lines().any(|line| line.starts_with("ADAPTER ")) {
        return None;
    }
    let mut files = modelfile.lines().filter_map(|line| line.strip_prefix("FROM ")?.rsplit_once("sha256-"));
    let (_, first) = files.next()?;
    files.next().map(|_| first.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_eyes_in_a_file_of_their_own_can_be_left_out() {
        let whole = "# To build a new Modelfile based on this, replace FROM with:\n# FROM qwen3.5:9b\n\n\
            FROM /home/ana/.ollama/models/blobs/sha256-02d4\nFROM /home/ana/.ollama/models/blobs/sha256-f836\n\
            TEMPLATE {{ .Prompt }}\nPARAMETER top_k 20\n";
        assert_eq!(all_but(whole), Some("02d4"));
        assert_eq!(all_but("FROM C:\\Users\\Ana\\.ollama\\models\\blobs\\sha256-02d4\nTEMPLATE x"), None);
        assert_eq!(all_but(&format!("{whole}ADAPTER /x/sha256-77aa\n")), None);
        assert_eq!(all_but(""), None);
    }

    #[test]
    fn a_model_is_the_same_with_its_eyes_closed() {
        let name = closed("huihui_ai/seer:9b");
        assert_eq!((owner(&name), are_closed(&name)), ("huihui_ai/seer:9b", true));
        assert_eq!((owner("coder:latest"), are_closed("coder:latest")), ("coder:latest", false));
    }
}
