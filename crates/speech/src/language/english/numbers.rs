//! Numbers as they are said in the United States.

use super::super::Number;

const SMALL: [&str; 20] = [
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];
const TENS: [&str; 10] = ["", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
const SCALES: [&str; 5] = ["", " thousand", " million", " billion", " trillion"];

pub fn number(written: &str) -> Number {
    Number::parse(written, ',')
}

pub fn say(number: &Number) -> String {
    let all = |parts: &[String], link: &str| parts.iter().map(|part| whole(part)).collect::<Vec<_>>().join(link);
    match number {
        Number::Whole(digits) => whole(digits),
        Number::Decimal(before, _, after) => format!("{} point {}", whole(before), one_by_one(after)),
        Number::Parts('.', parts) => all(parts, " point "),
        Number::Parts(_, parts) => all(parts, ", "),
    }
}

pub fn is_one(number: &Number) -> bool {
    matches!(number, Number::Whole(digits) if digits == "1")
}

fn whole(digits: &str) -> String {
    match digits.parse() {
        Ok(number) if digits.len() <= 12 && (digits.len() == 1 || !digits.starts_with('0')) => cardinal(number),
        // Codes and phone numbers, as opposed to amounts.
        _ => one_by_one(digits),
    }
}

/// Letters are said by their names, as in "5B".
pub fn one_by_one(digits: &str) -> String {
    let say = |c: char| c.to_digit(10).map_or(c.to_uppercase().to_string(), |digit| cardinal(digit.into()));
    digits.chars().map(say).collect::<Vec<_>>().join(" ")
}

/// Up to 999 trillion.
pub fn cardinal(number: u64) -> String {
    if number == 0 {
        return SMALL[0].to_owned();
    }
    let mut said = Vec::new();
    for (scale, name) in SCALES.iter().enumerate().rev() {
        let group = number / 1000_u64.pow(u32::try_from(scale).unwrap_or_default()) % 1000;
        if group > 0 {
            said.push(format!("{}{name}", below_a_thousand(group)));
        }
    }
    said.join(" ")
}

fn below_a_thousand(number: u64) -> String {
    let pick = |words: &[&'static str], at: u64| words[usize::try_from(at).unwrap_or_default()];
    let rest = match number % 100 {
        rest @ 0..20 => pick(&SMALL, rest).to_owned(),
        rest if rest % 10 == 0 => pick(&TENS, rest / 10).to_owned(),
        rest => format!("{}-{}", pick(&TENS, rest / 10), pick(&SMALL, rest % 10)),
    };
    match (number / 100, number % 100) {
        (0, _) => rest,
        (hundreds, 0) => format!("{} hundred", pick(&SMALL, hundreds)),
        (hundreds, _) => format!("{} hundred {rest}", pick(&SMALL, hundreds)),
    }
}

pub fn ordinal(number: u64) -> String {
    const IRREGULAR: [(&str, &str); 7] = [
        ("one", "first"),
        ("two", "second"),
        ("three", "third"),
        ("five", "fifth"),
        ("eight", "eighth"),
        ("nine", "ninth"),
        ("twelve", "twelfth"),
    ];
    let said = cardinal(number);
    // Only the last word changes, as in "twenty-first".
    let at = said.rfind([' ', '-']).map_or(0, |at| at + 1);
    let (start, last) = said.split_at(at);
    if let Some((_, irregular)) = IRREGULAR.iter().find(|(word, _)| *word == last) {
        return format!("{start}{irregular}");
    }
    match last.strip_suffix('y') {
        Some(stem) => format!("{start}{stem}ieth"),
        None => format!("{said}th"),
    }
}

/// As in "nineteen oh five" and "twenty twenty-six".
pub fn year(number: u64) -> String {
    match (number / 100, number % 100) {
        (11..=19, 0) => format!("{} hundred", cardinal(number / 100)),
        (century @ 11..=20, rest @ 10..) => format!("{} {}", cardinal(century), cardinal(rest)),
        (century @ 11..=19, rest) => format!("{} oh {}", cardinal(century), cardinal(rest)),
        _ => cardinal(number),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cardinals() {
        for (number, said) in [
            (0, "zero"),
            (16, "sixteen"),
            (21, "twenty-one"),
            (100, "one hundred"),
            (101, "one hundred one"),
            (999, "nine hundred ninety-nine"),
            (1000, "one thousand"),
            (1234, "one thousand two hundred thirty-four"),
            (32_768, "thirty-two thousand seven hundred sixty-eight"),
            (1_200_000, "one million two hundred thousand"),
            (2_000_001, "two million one"),
        ] {
            assert_eq!(cardinal(number), said);
        }
    }

    #[test]
    fn written_numbers() {
        for (written, said) in [
            ("1,234", "one thousand two hundred thirty-four"),
            ("1,234.5", "one thousand two hundred thirty-four point five"),
            ("3.14", "three point one four"),
            ("0.05", "zero point zero five"),
            ("127.0.0.1", "one hundred twenty-seven point zero point zero point one"),
            ("19.2.4", "nineteen point two point four"),
            ("1,2,3", "one, two, three"),
            ("007", "zero zero seven"),
            ("5511987654321", "five five one one nine eight seven six five four three two one"),
        ] {
            assert_eq!(say(&number(written)), said, "{written}");
        }
    }

    #[test]
    fn ordinals_and_years() {
        for (number, said) in [
            (1, "first"),
            (2, "second"),
            (3, "third"),
            (4, "fourth"),
            (12, "twelfth"),
            (20, "twentieth"),
            (21, "twenty-first"),
            (100, "one hundredth"),
            (103, "one hundred third"),
        ] {
            assert_eq!(ordinal(number), said);
        }
        for (number, said) in [
            (1900, "nineteen hundred"),
            (1905, "nineteen oh five"),
            (1999, "nineteen ninety-nine"),
            (2000, "two thousand"),
            (2005, "two thousand five"),
            (2010, "twenty ten"),
            (2026, "twenty twenty-six"),
        ] {
            assert_eq!(year(number), said);
        }
    }
}
