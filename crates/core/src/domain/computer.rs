//! What this computer has for the models, and what is left of it.

use serde::{Deserialize, Serialize};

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
