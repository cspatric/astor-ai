//! Getting to know the user: hearing what they ask to be kept, picking up what
//! they say about themselves, and telling new conversations about it.

mod learner;

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use uuid::Uuid;

pub use learner::{Learner, Lesson, ask_for};

use crate::{
    domain::{
        Problem,
        memory::{
            LONGEST, MOST, Meant, Memory, MemoryChanges, MemoryKind, MemoryPatch, NewMemory, Report, Sieve, Wish,
            all_fit, introduce, meant, report, signature, start,
        },
    },
    ports::{Added, Embedder, Memories, SettingsStore, StoreResult},
    recall::read,
};

/// What the small model is told that a message is for.
const TASK: &str = "Given a message, find the facts about its author that matter for the answer";
/// For it to read the message. The answer waits for this.
const PATIENCE: Duration = Duration::from_secs(3);
/// The start of a message says what it is about.
const LONGEST_MESSAGE: usize = 600;

/// Looks after what is known about the user.
pub struct MemoryEngine {
    pub memories: Arc<dyn Memories>,
    pub settings: Arc<dyn SettingsStore>,
    pub sieve: Arc<Sieve>,
    /// Finds what matters when there is more than a conversation can be told.
    pub embedder: Arc<dyn Embedder>,
}

/// What a message means for the memory.
#[derive(Debug, PartialEq)]
pub struct Heard {
    /// What the model has to know along with the message. It is true as long as
    /// the changes are saved with the message.
    pub note: Option<String>,
    pub changes: MemoryChanges,
    /// What to look at later, when nobody is waiting.
    pub lesson: Lesson,
}

impl MemoryEngine {
    /// Works out what a message asks of the memory, and changes nothing yet.
    /// `parent` is the message that it comes after, if any.
    pub async fn hear(&self, conversation: Uuid, parent: Option<Uuid>, own_words: &str) -> Result<Heard, Problem> {
        let (settings, known) = tokio::try_join!(self.settings.load(), self.memories.list())?;
        let has_to_choose = settings.learn_about_me && parent.is_none() && !all_fit(&known);
        let closeness = if has_to_choose { self.compare(own_words).await? } else { BTreeMap::new() };
        Ok(hear(&self.sieve, settings.learn_about_me, known, &closeness, conversation, parent, own_words))
    }

    /// How much each memory has to do with a message, as far as anybody knows.
    async fn compare(&self, message: &str) -> StoreResult<BTreeMap<Uuid, f32>> {
        let start = &message[..message.floor_char_boundary(LONGEST_MESSAGE)];
        // The model that answers is about to need the memory.
        match read(self.embedder.as_ref(), TASK, start, PATIENCE, Duration::ZERO).await {
            Some(meaning) => self.memories.compare(&meaning).await,
            None => Ok(BTreeMap::new()),
        }
    }

    /// Keeps what the user writes down themselves, outside a conversation. It is
    /// up to them, except for what would do harm if somebody read it.
    pub async fn write(&self, kind: MemoryKind, text: &str) -> Result<Memory, Problem> {
        match self.memories.add(NewMemory::told(kind, self.accept(text)?, None)).await? {
            Added::Kept(memory) => Ok(memory),
            Added::KnownAlready => Err(known_already()),
            Added::Full => {
                let message = format!("Astor can keep up to {MOST} memories. Delete some first.");
                Err(Problem::conflict("too_many_memories", message).with("max", MOST))
            }
        }
    }

    pub async fn change(&self, id: Uuid, mut patch: MemoryPatch) -> Result<Memory, Problem> {
        patch.text = patch.text.map(|text| self.accept(&text)).transpose()?;
        self.memories.edit(id, &patch).await?.ok_or_else(known_already)
    }

    pub async fn forget(&self, id: Uuid) -> Result<(), Problem> {
        Ok(self.memories.forget(id).await?)
    }

    pub async fn forget_all(&self) -> Result<(), Problem> {
        Ok(self.memories.forget_all().await?)
    }

    fn accept(&self, text: &str) -> Result<String, Problem> {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            return Err(Problem::invalid("memory_empty", "Write something to remember."));
        }
        if text.chars().count() > LONGEST {
            let message = format!("A memory can have up to {LONGEST} characters.");
            return Err(Problem::invalid("memory_too_long", message).with("max", LONGEST));
        }
        if self.sieve.is_secret(&text) {
            let message = "This looks like a password or a key, and those are not safe here.";
            return Err(Problem::invalid("memory_is_secret", message));
        }
        Ok(text)
    }
}

fn known_already() -> Problem {
    Problem::conflict("memory_known", "Astor already knows this.")
}

fn hear(
    sieve: &Sieve,
    is_on: bool,
    mut known: Vec<Memory>,
    closeness: &BTreeMap<Uuid, f32>,
    conversation: Uuid,
    parent: Option<Uuid>,
    own_words: &str,
) -> Heard {
    const MOST_AT_ONCE: usize = 5;
    /// Few people say more than this about themselves at once, and a model has to
    /// read all of it.
    const LONGEST_LESSON: usize = 4000;
    let (mut changes, mut reports) = (MemoryChanges::default(), Vec::new());
    for wish in sieve.wishes(own_words).into_iter().take(MOST_AT_ONCE) {
        match wish {
            Wish::Remember(_) if !is_on => reports.push(Report::TurnedOff),
            Wish::Remember(what) => reports.push(remember(sieve, &known, conversation, what, &mut changes)),
            Wish::Forget { what, repeats, certain } => {
                changes.unlearn = true;
                let candidates = known.iter().filter(|memory| !repeats || !sieve.are_opposite(&what, &memory.text));
                match meant(candidates, &what, repeats) {
                    Meant::One(memory) => {
                        let id = memory.id;
                        known.retain(|memory| memory.id != id);
                        changes.forget.push(id);
                        reports.push(Report::Forgotten);
                    }
                    Meant::Several => reports.push(Report::NotClear),
                    Meant::Nothing => reports.extend(certain.then_some(Report::NotClear)),
                }
            }
        }
    }
    let known = if is_on && parent.is_none() { introduce(&known, closeness) } else { None };
    let notes: Vec<String> = [known, report(&reports)].into_iter().flatten().collect();
    let said = Some(start(own_words, LONGEST_LESSON)).filter(|said| is_on && !sieve.promising(said).is_empty());
    let told = changes.keep.iter().map(|new| new.id).collect();
    Heard {
        note: (!notes.is_empty()).then(|| notes.join("\n\n")),
        changes,
        lesson: Lesson { conversation, after: parent, said: said.unwrap_or_default().to_owned(), told },
    }
}

fn remember(sieve: &Sieve, known: &[Memory], conversation: Uuid, what: String, changes: &mut MemoryChanges) -> Report {
    if let Err(refusal) = sieve.keepable(&what) {
        return Report::Refused(refusal);
    }
    let mut texts = known.iter().map(|memory| &memory.text).chain(changes.keep.iter().map(|new| &new.text));
    if texts.any(|text| signature(text) == signature(&what)) {
        return Report::KnownAlready(what);
    }
    if known.len() + changes.keep.len() >= MOST {
        return Report::Full;
    }
    changes.keep.push(NewMemory::told(MemoryKind::Other, what.clone(), Some(conversation)));
    Report::Kept(what)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::memory::{Lexicon, tests::memory};

    fn hears(known: Vec<Memory>, said: &str) -> Heard {
        hear(&Sieve::new(&[Lexicon::english()]), true, known, &BTreeMap::new(), Uuid::nil(), None, said)
    }

    #[test]
    fn each_wish_counts_on_the_ones_before_it() {
        let vim = memory("I use Vim", 1);
        let said = "Forget that I use Vim. Remember that I use Vim. Remember that I use vim! Forget that I use Vim.";
        let Heard { note, changes, lesson } = hears(vec![vim.clone()], said);
        assert_eq!(changes.forget, [vim.id]);
        let [kept] = changes.keep.as_slice() else { panic!("{changes:?}") };
        assert_eq!((kept.text.as_str(), &lesson.told[..]), ("I use Vim", &[kept.id][..]));
        let note = note.unwrap();
        assert!(note.contains("just forgotten") && note.contains("just saved this") && note.contains("already knew"));
        assert!(!note.contains("<about_the_user>"), "{note}");
    }

    #[test]
    fn a_request_to_forget_reaches_what_is_not_known_yet() {
        let heard = hears(vec![memory("I use Go", 1)], "Forget that I live in Recife. I live in Natal");
        assert!(heard.changes.unlearn && heard.changes.forget.is_empty());
        assert_eq!(heard.lesson.said, "Forget that I live in Recife. I live in Natal");
        assert!(!heard.note.unwrap().contains("<memory>"));
        assert!(hears(vec![], "I use Go").changes.is_empty());
        assert!(hears(vec![], "run the tests").lesson.is_empty());
    }

    #[test]
    fn there_is_a_limit() {
        let known: Vec<Memory> = (0..MOST).map(|n| memory(&format!("I have {n} plants"), 1)).collect();
        let heard = hears(known, "Remember that I use Go");
        assert!(heard.changes.is_empty() && heard.note.unwrap().contains("memory is full"));
        let long = "I use Go. ".repeat(500);
        assert_eq!(hears(vec![], &long).lesson.said.len(), 4000);
    }
}
