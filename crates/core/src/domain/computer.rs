//! What this computer has for the models, and what is left of it.

use serde::{Deserialize, Serialize};

use crate::domain::model::LoadedModel;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Computer {
    /// `None` when it does not say, as with the card.
    pub memory: Option<Memory>,
    pub card: Option<Card>,
}

/// In bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Memory {
    pub total: u64,
    /// What a model could use, along with what is only there to save time.
    pub available: u64,
}

/// The graphics card.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    pub name: String,
    /// In bytes.
    pub total: u64,
    pub free: u64,
    /// How busy it is, out of 100.
    pub load: u32,
    /// Whether a lifelike voice is there.
    pub voice: bool,
}

impl Computer {
    /// Whether a model of this size, in bytes, can work here. It is read from the
    /// file as needed, so a little may be missing. When more is, it goes back to the
    /// disk for every word.
    pub fn has_room_for(&self, size: u64) -> bool {
        let Some(memory) = self.memory else { return true };
        let card = self.card.as_ref().map_or(0, |card| card.total);
        memory.available + card >= size / 100 * 85
    }
}

impl Card {
    /// What a lifelike voice needs, with some room.
    const VOICE: u64 = 2_500_000_000;

    /// Whether a model has it all, and a voice would find no place.
    pub fn is_taken_by(&self, model: &LoadedModel) -> bool {
        !self.voice && self.free < Self::VOICE && model.is_on_the_card()
    }

    /// Whether a model of this size fits only when it has the card for itself.
    /// The largest ones are a little larger than the card, as part of their file
    /// stays out of it. The smallest leave room for a voice.
    pub fn is_just_enough_for(&self, size: u64) -> bool {
        (self.total.saturating_sub(Self::VOICE)..=self.total / 10 * 11).contains(&size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;

    fn card(free: u64, voice: bool) -> Card {
        Card { total: 6 * GB, free, voice, ..Card::default() }
    }

    #[test]
    fn a_model_takes_the_card_only_if_a_voice_would_not_fit() {
        let whole = LoadedModel { size: 6_550_000_000, size_vram: 5_600_000_000, ..LoadedModel::named("m") };
        let split = LoadedModel { size_vram: 4 * GB, ..whole.clone() };
        assert!(card(GB, false).is_taken_by(&whole));
        assert!(!card(GB, true).is_taken_by(&whole), "the voice is in");
        assert!(!card(3 * GB, false).is_taken_by(&whole), "there is room");
        assert!(!card(GB, false).is_taken_by(&split), "it left room when it came");
    }

    #[test]
    fn a_model_has_room_when_little_of_it_is_missing() {
        let with =
            |available| Computer { memory: Some(Memory { total: 32 * GB, available }), card: Some(card(0, true)) };
        assert_eq!([18, 16, 15].map(|free| with(free * GB).has_room_for(25 * GB)), [true, true, false]);
        let without_a_card = Computer { card: None, ..with(18 * GB) };
        assert!(!without_a_card.has_room_for(25 * GB));
        assert!(Computer::default().has_room_for(25 * GB), "nobody knows");
    }

    #[test]
    fn only_some_models_need_the_card_for_themselves() {
        let sizes = [GB, 3 * GB, 4 * GB, 6 * GB + GB / 2, 7 * GB, 25 * GB];
        assert_eq!(sizes.map(|size| card(0, false).is_just_enough_for(size)), [false, false, true, true, false, false]);
    }
}
