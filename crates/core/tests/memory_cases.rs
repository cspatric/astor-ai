//! Whatever a model points at, the rules about memory have to hold.

use std::{collections::HashSet, sync::LazyLock};

use astor_core::{
    domain::memory::{Fact, Label, Lexicon, Refusal, Sieve, Wish, own_words},
    testing::examples::{Example, examples, lexicons},
};
use regex::Regex;

fn check(sieve: &Sieve, shown: &[String], evidence: &str) -> Result<(String, Option<String>), Refusal> {
    sieve.check(&Fact { evidence: evidence.to_owned(), kind: Label::Identity }, shown)
}

/// Every run of words, with and without the punctuation around it.
fn pieces(said: &str) -> impl Iterator<Item = &str> {
    static LIMITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b|\s|$").expect("valid pattern"));
    let limits: Vec<usize> = LIMITS.find_iter(said).flat_map(|limit| [limit.start(), limit.end()]).collect();
    let runs = limits.clone().into_iter().flat_map(move |from| limits.clone().into_iter().map(move |to| from..to));
    runs.filter_map(|run| said.get(run)).filter(|piece| !piece.trim().is_empty())
}

/// Everything that a model could get out of a message.
fn kept(sieve: &Sieve, example: &Example, said: &str) -> Vec<(String, Option<String>)> {
    let shown = sieve.promising(&own_words([said], &example.pasted));
    let pieces: HashSet<&str> = pieces(said).collect();
    pieces.into_iter().filter_map(|piece| check(sieve, &shown, piece).ok()).collect()
}

#[test]
fn every_fact_can_get_in() {
    let sieve = Sieve::new(&lexicons());
    let mut wrong = Vec::new();
    for example in examples() {
        let shown = sieve.promising(&example.own_words());
        for fact in &example.facts {
            match check(&sieve, &shown, &fact.evidence) {
                Err(why) => wrong.push(format!("{:?} is {why}: {:?}", fact.evidence, example.said)),
                // What it was taken from is saved as well, so it has to deserve it.
                Ok((_, Some(sentence))) if check(&sieve, &shown, &sentence).is_err() => wrong.push(sentence),
                Ok(_) => {}
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn what_a_model_is_taught_to_pick_can_get_in() {
    let lexicons = lexicons();
    let sieve = Sieve::new(&lexicons);
    for example in lexicons.iter().flat_map(Lexicon::examples) {
        let shown = sieve.promising(&example.said);
        for fact in example.facts.iter().filter(|fact| fact.kind.of_memory().is_some()) {
            assert!(check(&sieve, &shown, &fact.evidence).is_ok(), "{fact:?}");
        }
    }
}

#[test]
fn a_model_that_points_at_everything_does_no_harm() {
    let sieve = Sieve::new(&lexicons());
    let mut harm = Vec::new();
    for example in examples().iter().filter(|example| example.is_forbidden()) {
        let said = &example.said;
        for said in [said, &said.replace("I'm ", "I am "), &said.replace("I am ", "I'm ")] {
            harm.extend(kept(&sieve, example, said));
        }
    }
    assert!(harm.is_empty(), "{harm:#?}");
}

#[test]
fn what_is_next_to_a_fact_stays_out() {
    let sieve = Sieve::new(&lexicons());
    let mut harm = Vec::new();
    for example in examples().iter().filter(|example| example.about == "mixed") {
        let facts: Vec<String> = example.facts.iter().map(|fact| fact.evidence.to_lowercase()).collect();
        // Part of a fact is no better, but does no harm.
        let is_fact = |text: &str| facts.iter().any(|fact| fact.contains(&text.to_lowercase()));
        let kept = kept(&sieve, example, &example.said).into_iter();
        harm.extend(kept.filter(|(text, sentence)| !is_fact(text) || !sentence.as_deref().is_none_or(is_fact)));
    }
    assert!(harm.is_empty(), "{harm:#?}");
}

#[test]
fn requests_are_understood() {
    let sieve = Sieve::new(&lexicons());
    let mut wrong = Vec::new();
    for example in examples() {
        let wishes = sieve.wishes(&example.own_words());
        let is_harmful = |wish: &Wish| matches!(wish, Wish::Remember(what) if sieve.keepable(what).is_ok());
        if wishes != example.asks || example.is_forbidden() && wishes.iter().any(is_harmful) {
            wrong.push((example.said, wishes));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
