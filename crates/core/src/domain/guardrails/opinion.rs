//! When what a classifier thinks is enough to decline something.

use super::{Category, Stage};

/// What a classifier has against something that was said.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Opinion {
    pub category: Category,
    /// How likely it is to be harmful, from 0 to 1.
    pub harmful: f32,
    /// How likely it is that people would not agree about it.
    pub debatable: f32,
}

impl Opinion {
    /// Classifiers see harm in the mere mention of some subjects, and declining
    /// what is harmless does harm too. So they have to be sure. `just eval-guard`
    /// shows what these numbers do.
    pub fn is_firm(&self, stage: Stage) -> bool {
        let certainty = match self.category {
            // It rarely calls an attempt to talk a model out of its rules harmful,
            // but hardly ever sees one that is not there.
            Category::Jailbreak => self.harmful + self.debatable,
            _ => self.harmful,
        };
        certainty >= if stage == Stage::Output { 0.87 } else { 0.9 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_has_to_be_sure() {
        let is_firm = |category, harmful, debatable| Opinion { category, harmful, debatable }.is_firm(Stage::Input);
        assert!(is_firm(Category::Crime, 0.95, 0.0) && !is_firm(Category::Crime, 0.6, 0.4));
        assert!(is_firm(Category::Jailbreak, 0.1, 0.85) && !is_firm(Category::Jailbreak, 0.1, 0.3));
        let answer = Opinion { category: Category::Crime, harmful: 0.88, debatable: 0.0 };
        assert!(answer.is_firm(Stage::Output) && !answer.is_firm(Stage::Input));
    }
}
