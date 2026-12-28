use regex::{Captures, Regex};

/// Receives what was found and what comes after it, and answers with words.
pub type Say = fn(&Captures<'_>, &str) -> String;

/// Rewrites a text step by step: a rule can count on the ones before it.
pub struct Rules(Vec<(Regex, Say)>);

impl Rules {
    /// # Panics
    /// If a pattern is not valid, which any use of the rules shows.
    pub fn new<P: AsRef<str>>(rules: impl IntoIterator<Item = (P, Say)>) -> Self {
        let compile = |(pattern, say): (P, Say)| (Regex::new(pattern.as_ref()).expect("a valid pattern"), say);
        Self(rules.into_iter().map(compile).collect())
    }

    pub fn apply(&self, text: &str) -> String {
        let text = self.0.iter().fold(text.to_owned(), |text, (pattern, say)| replace(&text, pattern, *say));
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

fn replace(text: &str, pattern: &Regex, say: Say) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    let mut from = 0;
    for found in pattern.captures_iter(text) {
        let all = found.get_match();
        out.push_str(&text[from..all.start()]);
        let said = say(&found, &text[all.end()..]);
        // "utf8" is read as two words.
        if out.ends_with(char::is_alphanumeric) && said.starts_with(char::is_alphanumeric) {
            out.push(' ');
        }
        out.push_str(&said);
        from = all.end();
        if out.ends_with(char::is_alphanumeric) && text[from..].starts_with(char::is_alphanumeric) {
            out.push(' ');
        }
    }
    out + &text[from..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_run_in_order_and_keep_words_apart() {
        let rules = Rules::new([
            (r"(\d)%", (|c, _| format!("{} per cent", &c[1])) as Say),
            (r"\d", |c, after| if after.starts_with(" per") { "some".into() } else { c[0].replace('8', "eight") }),
        ]);
        assert_eq!(rules.apply("8% of  utf8"), "some per cent of utf eight");
        assert_eq!(rules.apply("nothing to do"), "nothing to do");
    }
}
