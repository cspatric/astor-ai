//! The language this service comes with, and an example for others.

mod numbers;

use std::sync::LazyLock;

use numbers::{cardinal, is_one, number, one_by_one, ordinal, say, year};
use regex::Captures;

use super::{Language, Number, Rules, Say, code, signs};

pub struct English;

impl Language for English {
    fn code(&self) -> &'static str {
        "en"
    }

    fn name(&self) -> &'static str {
        "english"
    }

    fn spoken(&self, text: &str) -> String {
        RULES.apply(text)
    }

    fn links(&self) -> &'static [&'static str] {
        &[
            "a", "an", "and", "at", "because", "but", "by", "called", "for", "from", "if", "into", "my", "named", "of",
            "or", "our", "than", "the", "their", "to", "whose", "with", "your",
        ]
    }

    fn greeting(&self) -> &'static str {
        "Hi."
    }

    fn words(&self) -> &'static [&'static str] {
        &[
            "about", "all", "and", "any", "are", "be", "been", "but", "by", "can", "could", "did", "does", "done",
            "for", "from", "get", "good", "great", "had", "has", "have", "he", "hello", "here", "hey", "hi", "how",
            "i", "i'd", "i'll", "i'm", "i've", "if", "in", "is", "it", "it's", "just", "let", "let's", "like", "more",
            "my", "need", "not", "now", "of", "on", "one", "or", "our", "please", "ready", "she", "should", "so",
            "some", "sorry", "sure", "thanks", "that", "that's", "the", "their", "them", "then", "there", "these",
            "they", "this", "to", "up", "want", "was", "we", "well", "were", "what", "when", "where", "which", "why",
            "will", "with", "would", "yes", "you", "you're", "your",
        ]
    }
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

const UNITS: &str = "[KkMGT]i?B|[KkMG]bps|[KkMG]?Hz|mph|km|cm|mm|ms|min|kg|lbs?|kWh|kW|px|fps|dB|[hsgmWkKMBx]";

static RULES: LazyLock<Rules> = LazyLock::new(|| {
    let n = r"\d+(?:[.,]\d+)*";
    let months = MONTHS.join("|");
    let short_months = MONTHS.map(|month| &month[..3]).join("|");
    let rules: [(&str, Say); 56] = [
        // Short forms. An answer that starts with "No." has no number.
        (r"\b[Ee]\.g\.,?", |_, _| "for example,".into()),
        (r"\b[Ii]\.e\.,?", |_, _| "that is,".into()),
        (r"\b[Vv]s\b\.?", |_, _| "versus".into()),
        (r"([\p{L}\d]+,? |\()[Nn]o\. ?(\d+)", |c, _| format!("{}number {}", &c[1], &c[2])),
        // Names and places in code.
        (code::ADDRESS, |c, _| code::address(c)),
        (r"(\p{L}+)/(s|min|h)\b", |c, _| {
            let time = match &c[2] {
                "s" => "second",
                "min" => "minute",
                _ => "hour",
            };
            format!("{} per {time}", &c[1])
        }),
        (r"(\d+(?: ?\p{L}+)?(?:/\p{L}+)?)/(hour|day|week|month|mo|year|yr)\b", |c, _| {
            let time = match &c[2] {
                "mo" => "month",
                "yr" => "year",
                time => time,
            };
            format!("{} per {time}", c[1].replace('/', " per "))
        }),
        // A flag, but not the sign in "-R$ 5".
        (r"(^|\s)--?(\p{L}[\w-]*)", |c, after| {
            if after.starts_with('$') { c[0].to_owned() } else { format!("{}{}", &c[1], &c[2]) }
        }),
        (code::PATH, |c, _| code::path(c, "slash", "dot")),
        (code::POSITION, |c, _| format!("{}, line {}, column {}", &c[1], &c[2], &c[3])),
        (code::NETWORK, |c, _| format!("{} {} {}", &c[1], if &c[2] == ":" { "port" } else { "slash" }, &c[3])),
        (code::HASH, |c, _| code::hash(c, one_by_one)),
        (code::HEXADECIMAL, |c, _| format!("hex {}", one_by_one(&c[1]))),
        (code::SHORTENED, |c, _| format!("{} {} {}", &c[1], say(&number(&c[2])), &c[3])),
        (r"\b(Ctrl|Cmd|Alt|Shift) ?[-+] ?", |c, _| {
            let key = match &c[1] {
                "Ctrl" => "control",
                "Cmd" => "command",
                key => key,
            };
            format!("{key} ")
        }),
        // Dates, before their marks are taken for signs.
        (code::TIMESTAMP, |c, _| {
            let zone = if c.get(4).is_some() { " UTC" } else { "" };
            format!("{} at {}{}{zone}", &c[1], &c[2], c.get(3).map_or_default(|seconds| seconds.as_str()))
        }),
        (r"\b(\d{4})-(\d{2})-(\d{2})\b", |c, _| date(&c[2], &c[3], &c[1])),
        (r"\b(\d{1,2})/(\d{1,2})/(\d{4})\b", |c, _| date(&c[1], &c[2], &c[3])),
        // Signs, while the numbers next to them are still in digits.
        (r"(^|[^\w.])\.", |c, after| signs::before_amount(c, after, format!("{}0.", &c[1]))),
        (r" ?(?:[-=]+>|→) ?", |_, _| " to ".into()),
        (signs::POWER, |c, _| {
            let minus = if matches!(&c[2], "-" | "−") { "minus " } else { "" };
            format!("{} times ten to the {minus}{}", &c[1], &c[3])
        }),
        (signs::EXPONENT, |c, _| {
            let base = &c[1];
            match c.get(2).or(c.get(3)).map_or_default(|power| power.as_str()) {
                "2" | "²" => format!("{base} squared"),
                "3" | "³" => format!("{base} cubed"),
                power => format!("{base} to the power of {power}"),
            }
        }),
        (signs::OPERATION, |c, after| signs::operation(c, after, "times", "over")),
        (&signs::range_pattern(UNITS), |c, after| signs::range(c, after, "to")),
        (signs::COMPARISON, |c, after| signs::comparison(c, after, "less than", "greater than")),
        (signs::SUBTRACTION, |c, after| signs::before_amount(c, after, format!("{} minus ", &c[1]))),
        (signs::NEGATIVE, |c, after| signs::before_amount(c, after, format!("{}minus ", &c[1]))),
        (signs::MINUS_ONE, |c, after| signs::minus_one(c, after, "minus")),
        (r"(\w*)~ ?", |c, after| {
            // Git counts back from a commit in "HEAD~1".
            let said = if c[1].is_empty() { " about ".into() } else { format!("{} tilde ", &c[1]) };
            signs::before_amount(c, after, said)
        }),
        // Money, dates and times in words.
        (signs::CURRENCY_LAST, signs::currency_first),
        (&format!(r"(US\$|R\$|[$€£]) ?({n})(?: ?(thousand|million|billion|trillion|[KkMB])\b)?"), |c, after| {
            // As in "$20/user" and "$3/1M tokens".
            format!("{}{}", money(c), if after.starts_with('/') { " per" } else { "" })
        }),
        (
            &format!(r"\b({months}|(?:{short_months}|Sept)\.?) (\d{{1,2}})(?:st|nd|rd|th)?\b(?:,? (\d{{4}})\b)?"),
            |c, _| {
                let month = MONTHS.iter().find(|month| month.starts_with(c[1].trim_end_matches('.'))).unwrap_or(&"");
                let year = c.get(3).map_or_default(|digits| format!(", {}", year(amount_of(digits.as_str()))));
                format!("{month} {}{year}", ordinal(amount_of(&c[2])))
            },
        ),
        // Anywhere else "1920" is how many there are, as it is in "of 2048 tokens".
        (
            &format!(
                r"\b((?i:in|since|until|during|year|(by|from|of))|{months}) (1[1-9]\d\d|20\d\d)\b([.,]\d+| ?%| (?:{UNITS})\b)?"
            ),
            |c, after| {
                let counts = c.get(2).is_some() && after.trim_start().starts_with(char::is_alphabetic);
                if counts || c.get(4).is_some() {
                    c[0].to_owned()
                } else {
                    format!("{} {}", &c[1], year(amount_of(&c[3])))
                }
            },
        ),
        (r"\b((?i:the|early|late) )?(1[89]|20)(\d)0s\b", |c, _| {
            // "1800s" may be half an hour.
            if c.get(1).is_none() && &c[3] == "0" {
                return c[0].to_owned();
            }
            let year = year(amount_of(&format!("{}{}0", &c[2], &c[3])));
            let decade = year.strip_suffix('y').map_or(format!("{year}s"), |stem| format!("{stem}ies"));
            format!("{}{decade}", c.get(1).map_or_default(|before| before.as_str()))
        }),
        (r"\b24/7\b", |_, _| "twenty-four seven".into()),
        (r"\b(\d+)/(\d+)\b", |c, _| format!("{} out of {}", &c[1], &c[2])),
        (r"\b([01]?\d|2[0-3]):([0-5]\d)(?::([0-5]\d))?(?: ?([AaPp])\.?[Mm])?\b", time),
        (r"\b(1?\d) ?([AaPp])\.?[Mm]\b", |c, _| format!("{} {}M", &c[1], c[2].to_uppercase())),
        (code::DURATION, |c, _| code::parts(c).join(" ")),
        // Amounts, and the numbers in names.
        (r"\bv(\d+)", |c, _| format!("version {}", &c[1])),
        (r"#(\d+)", |c, _| format!("number {}", &c[1])),
        (r"(\p{L}+)[-:](\d+)", |c, _| format!("{} {}", &c[1], &c[2])),
        (&format!(r"(^|[^\w.,])({n}) ?([x×:]) ?({n})"), |c, _| {
            let link = match &c[3] {
                "x" => "by",
                "×" => "times",
                _ => "to",
            };
            format!("{}{} {link} {}", &c[1], &c[2], &c[4])
        }),
        (r"\b(\d+)(?:st|nd|rd|th)\b", |c, _| ordinal(amount_of(&c[1]))),
        (&format!(r"({n})(?:( ?)(%|°[CF]?|(?:{UNITS})\b))?"), amount),
        // Other symbols.
        (r"(\p{L})\+\+", |c, _| format!("{} plus plus", &c[1])),
        (r"\b([CF])#", |c, _| format!("{} sharp", &c[1])),
        (r" ?(>=|≥|<=|≤|!==?|≠|=+|\|\|) ?", |c, _| {
            match &c[1] {
                ">=" | "≥" => " greater than or equal to ",
                "<=" | "≤" => " less than or equal to ",
                "!=" | "!==" | "≠" => " not equal to ",
                "||" => " or ",
                _ => " equals ",
            }
            .into()
        }),
        (r" ?([+&~≈@×±]+) ?", symbol),
        (r#"["“”«»#$€£<>*{}\[\]\\|\p{So}\p{Sk}\u{FE0F}\u{200D}]|\(\)|^[-•] "#, |_, _| String::new()),
        (signs::ASIDE, signs::aside),
        (r"/|::?\b", |_, _| " ".into()),
        // Words, and what is left of the punctuation.
        (code::NAME, |c, _| code::name(c)),
        (r"[\p{L}'’]+", |c, _| spelled(&c[0])),
        (r"[\s,]*,[\s,]*([.;:!?])|\s+([.,;:!?])", |c, _| {
            c.get(1).or(c.get(2)).map_or_default(|mark| mark.as_str()).to_owned()
        }),
        (r",[\s,]*,", |_, _| ",".into()),
    ];
    Rules::new(rules)
});

fn amount_of(digits: &str) -> u64 {
    digits.parse().unwrap_or_default()
}

fn money(found: &Captures<'_>) -> String {
    let (one, many) = match &found[1] {
        "R$" => ("real", "reais"),
        "€" => ("euro", "euros"),
        "£" => ("pound", "pounds"),
        _ => ("dollar", "dollars"),
    };
    let written = number(&found[2]);
    if let Some(scale) = found.get(3) {
        let scale = match scale.as_str() {
            "K" | "k" => "thousand",
            "M" => "million",
            "B" => "billion",
            scale => scale,
        };
        return format!("{} {scale} {many}", say(&written));
    }
    let coins = |amount: u64, one, many| format!("{} {}", cardinal(amount), if amount == 1 { one } else { many });
    match &written {
        Number::Decimal(whole, _, cents) if cents.len() <= 2 => {
            match (amount_of(whole), amount_of(&format!("{cents:0<2}"))) {
                (amount, 0) => coins(amount, one, many),
                (0, cents) => coins(cents, "cent", "cents"),
                (amount, cents) => format!("{} and {}", coins(amount, one, many), coins(cents, "cent", "cents")),
            }
        }
        written => format!("{} {}", say(written), if is_one(written) { one } else { many }),
    }
}

/// The month comes first, unless there is no such month.
fn date(month: &str, day: &str, in_year: &str) -> String {
    let (mut month, mut day) = (amount_of(month), amount_of(day));
    if month > 12 {
        (month, day) = (day, month);
    }
    let name = usize::try_from(month).ok().and_then(|month| MONTHS.get(month.checked_sub(1)?));
    let year = year(amount_of(in_year));
    match name {
        Some(name) if (1..=31).contains(&day) => format!("{name} {}, {year}", ordinal(day)),
        _ => format!("{}, {}, {year}", cardinal(month), cardinal(day)),
    }
}

fn time(found: &Captures<'_>, _: &str) -> String {
    let hour = amount_of(&found[1]);
    let seconds = found.get(3).map_or(0, |seconds| amount_of(seconds.as_str()));
    let half = found.get(4).map_or_default(|half| format!(" {}M", half.as_str().to_uppercase()));
    let said = match amount_of(&found[2]) {
        0 if !half.is_empty() => format!("{}{half}", cardinal(hour)),
        0 if (1..=12).contains(&hour) => format!("{} o'clock", cardinal(hour)),
        0 => format!("{} hundred", cardinal(hour)),
        minutes @ 1..10 => format!("{} oh {}{half}", cardinal(hour), cardinal(minutes)),
        minutes => format!("{} {}{half}", cardinal(hour), cardinal(minutes)),
    };
    match seconds {
        0 => said,
        1 => format!("{said}, one second"),
        seconds => format!("{said}, {} seconds", cardinal(seconds)),
    }
}

/// A number and what it counts.
fn amount(found: &Captures<'_>, _: &str) -> String {
    let number = number(&found[1]);
    let Some(unit) = found.get(3) else { return say(&number) };
    let glued = found.get(2).is_none_or(|space| space.is_empty());
    let (one, many) = match unit.as_str() {
        "%" => ("percent", "percent"),
        "°C" => ("degree Celsius", "degrees Celsius"),
        "°F" => ("degree Fahrenheit", "degrees Fahrenheit"),
        "°" => ("degree", "degrees"),
        "KB" | "kB" | "KiB" => ("kilobyte", "kilobytes"),
        "MB" | "MiB" => ("megabyte", "megabytes"),
        "GB" | "GiB" => ("gigabyte", "gigabytes"),
        "TB" | "TiB" => ("terabyte", "terabytes"),
        "Kbps" | "kbps" => ("kilobit per second", "kilobits per second"),
        "Mbps" => ("megabit per second", "megabits per second"),
        "Gbps" => ("gigabit per second", "gigabits per second"),
        "Hz" => ("hertz", "hertz"),
        "KHz" | "kHz" => ("kilohertz", "kilohertz"),
        "MHz" => ("megahertz", "megahertz"),
        "GHz" => ("gigahertz", "gigahertz"),
        "mph" => ("mile per hour", "miles per hour"),
        "km" => ("kilometer", "kilometers"),
        "cm" => ("centimeter", "centimeters"),
        "mm" => ("millimeter", "millimeters"),
        "ms" => ("millisecond", "milliseconds"),
        "min" => ("minute", "minutes"),
        "kg" => ("kilogram", "kilograms"),
        "lb" | "lbs" => ("pound", "pounds"),
        "kWh" => ("kilowatt hour", "kilowatt hours"),
        "kW" => ("kilowatt", "kilowatts"),
        "W" => ("watt", "watts"),
        "px" => ("pixel", "pixels"),
        "fps" => ("frame per second", "frames per second"),
        "dB" => ("decibel", "decibels"),
        "h" => ("hour", "hours"),
        "s" => ("second", "seconds"),
        "g" => ("gram", "grams"),
        "m" if glued => ("minute", "minutes"),
        "m" => ("meter", "meters"),
        "k" | "K" => ("thousand", "thousand"),
        "M" => ("million", "million"),
        "B" => ("billion", "billion"),
        "x" => ("time", "times"),
        other => (other, other),
    };
    format!("{} {}", say(&number), if is_one(&number) { one } else { many })
}

fn symbol(found: &Captures<'_>, after: &str) -> String {
    match &found[1] {
        "+" => " plus ",
        // A reference, as in "a &str".
        "&" if found[0] == *" &" => " ",
        "&" | "&&" => " and ",
        "~" if !after.starts_with(char::is_alphabetic) || found[0].ends_with(' ') => " home ",
        "~" | "≈" => " about ",
        "@" => " at ",
        "×" => " times ",
        "±" => " plus or minus ",
        _ => " ",
    }
    .into()
}

/// Nothing in English goes without a vowel, so "npm" is read by letters.
fn spelled(word: &str) -> String {
    const SAID_IN_FULL: [&str; 12] = ["mr", "mrs", "ms", "dr", "jr", "sr", "st", "pm", "hmm", "shh", "psst", "nth"];
    let lower = word.to_lowercase();
    if lower == "src" {
        return "source".to_owned();
    }
    let vowel = |letter: char| !letter.is_ascii_alphabetic() || "aeiouy".contains(letter);
    if !(2..=5).contains(&lower.len()) || lower.contains(vowel) || SAID_IN_FULL.contains(&lower.as_str()) {
        return word.to_owned();
    }
    word.to_uppercase().chars().map(String::from).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn check(written: &str, said: &str) {
        assert_eq!(English.spoken(written), said, "{written}");
    }

    #[test]
    fn plain_text_is_left_alone() {
        for text in [
            "Done, I created the file. Should I open it?",
            "It's a well-known bug, and I don't think it's yours.",
            "Mr. Smith's laptop said hmm.",
            "I can't open it: the cache — which nobody uses — is gone...",
            "It's a small change - only two files; the others don't matter.",
        ] {
            check(text, text);
        }
    }

    #[test]
    fn amounts_and_units() {
        check("I changed 21 lines in 2 files.", "I changed twenty-one lines in two files.");
        check("It uses 16 GB, or 1.5GB.", "It uses sixteen gigabytes, or one point five gigabytes.");
        check("It took 200ms, 1 s or 2 h.", "It took two hundred milliseconds, one second or two hours.");
        check("Up 12.5% at 50 MB/s.", "Up twelve point five percent at fifty megabytes per second.");
        check("It is 2x faster on 10k lines.", "It is two times faster on ten thousand lines.");
        check("The 1st of 30B, at 90°.", "The first of thirty billion, at ninety degrees.");
        check("From -5°C to 41 °F.", "From minus five degrees Celsius to forty-one degrees Fahrenheit.");
    }

    #[test]
    fn money_dates_and_times() {
        check(
            "It costs $1,234.56 a month.",
            "It costs one thousand two hundred thirty-four dollars and fifty-six cents a month.",
        );
        check("From $1 to €0.50.", "From one dollar to fifty cents.");
        check(
            "They raised $2 million, then £3.5M.",
            "They raised two million dollars, then three point five million pounds.",
        );
        check("Released on 2026-12-28.", "Released on December twenty-eighth, twenty twenty-six.");
        check(
            "On 1/5/2005 or 28/12/1999.",
            "On January fifth, two thousand five or December twenty-eighth, nineteen ninety-nine.",
        );
        check(
            "Since 2019, by June 3rd or May 2027.",
            "Since twenty nineteen, by June third or May twenty twenty-seven.",
        );
        check("It has 1920 lines.", "It has one thousand nine hundred twenty lines.");
        check("At 14:05, 9:30 am or 9:00.", "At fourteen oh five, nine thirty AM or nine o'clock.");
        check("At 5pm, 5:30pm, 24/7.", "At five PM, five thirty PM, twenty-four seven.");
        check("10/12 tests passed.", "ten out of twelve tests passed.");
        check("It costs 100€, and I owe -$5.", "It costs one hundred euros, and I owe minus five dollars.");
        check("It was new in the 1990s, or the 2000s.", "It was new in the nineteen nineties, or the two thousands.");
        check(
            "The limit is 300s, or 1800s.",
            "The limit is three hundred seconds, or one thousand eight hundred seconds.",
        );
        check(
            "It took 1m30s, then 1h2m3.5s.",
            "It took one minute thirty seconds, then one hour two minutes three point five seconds.",
        );
        check(
            "At 2026-12-28T14:05:33Z, or 2026-12-28 09:00:00.123-03:00.",
            "At December twenty-eighth, twenty twenty-six at fourteen oh five, thirty-three seconds UTC, \
             or December twenty-eighth, twenty twenty-six at nine o'clock.",
        );
    }

    #[test]
    fn a_year_is_not_an_amount() {
        check(
            "It went from 2048 MB to 1200 MB.",
            "It went from two thousand forty-eight megabytes to one thousand two hundred megabytes.",
        );
        check("It answers in 1500 ms.", "It answers in one thousand five hundred milliseconds.");
        check("A window of 2048 tokens.", "A window of two thousand forty-eight tokens.");
        check("A total of 1234.56 dollars.", "A total of one thousand two hundred thirty-four point five six dollars.");
        check("In 2024 it left, from 1999.", "In twenty twenty-four it left, from nineteen ninety-nine.");
    }

    #[test]
    fn an_answer_is_not_a_number() {
        check("No. 3 of them failed.", "No. three of them failed.");
        check("Did they pass? No. 2 failed.", "Did they pass? No. two failed.");
        check("See page No. 3, or issue no. 4.", "See page number three, or issue number four.");
    }

    #[test]
    fn ranges_keep_their_ends() {
        check("It costs $10-20 a month.", "It costs ten to twenty dollars a month.");
        check("From $10-$20 to 1-2€.", "From ten dollars to twenty dollars to one to two euros.");
        check("It is 2x-3x faster.", "It is two times to three times faster.");
        check(
            "It uses 10MB-20MB, or 50%-60%.",
            "It uses ten megabytes to twenty megabytes, or fifty percent to sixty percent.",
        );
        check("Open from 10:30-11:00, or 9am-5pm.", "Open from ten thirty to eleven o'clock, or nine AM to five PM.");
        check("On 28-12-2026.", "On twenty-eight-twelve-two thousand twenty-six.");
        check("In 2019-2024.", "In twenty nineteen to two thousand twenty-four.");
        check("Use qwen3:8b, or Qwen2.5-7B.", "Use qwen three eight b, or Qwen two point five-seven billion.");
    }

    #[test]
    fn signs_are_not_lost() {
        check("Files >100 MB are skipped.", "Files greater than one hundred megabytes are skipped.");
        check("Keep it <5 ms, or <$5.", "Keep it less than five milliseconds, or less than five dollars.");
        check("if i<10 or a < b", "if i less than ten or a less than b");
        check("A Vec<String> in a <div>.", "A Vec String in a div.");
        check("Use a => b, or go from 1 -> 2.", "Use a to b, or go from one to two.");
        check("The index goes from 0 to n-1.", "The index goes from zero to n minus one.");
        check("It runs n - 1 times, x = y - 1.", "It runs n minus one times, x equals y minus one.");
        check("2n-1 is odd, and 2x - 3 failed.", "two n minus one is odd, and two times - three failed.");
        check("Up to length - 1, or a[-1].", "Up to length minus one, or a minus one.");
        check("They pass - 3 are new, and - 1 is old.", "They pass - three are new, and - one is old.");
        check(
            "Set it to 1e-5, or 2.5e6.",
            "Set it to one times ten to the minus five, or two point five times ten to the six.",
        );
        check("Use utf-8, F-16, GPT-4 or p-4.", "Use utf eight, F sixteen, G P T four or p four.");
        check("~5 files, ~$5, in ~.", "about five files, about five dollars, in home.");
        check("An opacity of .5, or -.25.", "An opacity of zero point five, or minus zero point two five.");
    }

    #[test]
    fn versions_codes_and_ranges() {
        check("Use React 19.2.4 or v3.", "Use React nineteen point two point four or version three.");
        check(
            "Lines 10-20 of a 1920x1080 screen.",
            "Lines ten to twenty of a one thousand nine hundred twenty by one thousand eighty screen.",
        );
        check("It is at localhost:3000, issue #42.", "It is at localhost three thousand, issue number forty-two.");
        check("An h1 in utf8.", "An h one in utf eight.");
        check("Deploy it to k8s, with e2e tests.", "Deploy it to k eight s, with e two e tests.");
        check(
            "It is at http://127.0.0.1:8080, in 10.0.0.0/8.",
            "It is at one hundred twenty-seven point zero point zero point one port eight thousand eighty, \
             in ten point zero point zero point zero slash eight.",
        );
        check("See src/main.rs:12:10: it fails.", "See source slash main dot R S, line twelve, column ten: it fails.");
        check("The flag is 0x10, or 0x5B.", "The flag is hex one zero, or hex five B.");
    }

    #[test]
    fn what_a_sign_means_depends_on_its_neighbors() {
        check("Go to Settings > Privacy & security > Sessions.", "Go to Settings, Privacy and security, Sessions.");
        check("Undo it with HEAD~1.", "Undo it with HEAD tilde one.");
        check("7 * 6 = 42, and 60 * 60 * n.", "seven times six equals forty-two, and sixty times sixty times n.");
        check(
            "10 / 4 = 2.5, on 3.1 GB / 8 GB.",
            "ten over four equals two point five, on three point one gigabytes over eight gigabytes.",
        );
        check("Run SELECT * FROM users.", "Run SELECT FROM users.");
        check("It is O(n^2), in 3 m².", "It is O, n squared, in three meters squared.");
        check("2^10, or 10^-3.", "two to the power of ten, or ten to the power of minus three.");
        check("It takes a &str, for R&D.", "It takes a S T R, for R and D.");
        check("The diff is +12/-3.", "The diff is plus twelve minus three.");
        check(
            "In 2026-12, 90210-1234.",
            "In twenty twenty-six twelve, ninety thousand two hundred ten-one thousand two hundred thirty-four.",
        );
        check(
            "Call std::env::args, build:prod, on :8080.",
            "Call S T D env args, build prod, on eight thousand eighty.",
        );
        check("Great 🎉 it works ✅, ✓ and 👍🏽.", "Great it works, and.");
        check("- Add an index.", "Add an index.");
    }

    #[test]
    fn prices_and_rates() {
        check("It is $9.99/month.", "It is nine dollars and ninety-nine cents per month.");
        check("From $5/user/month, or $20/mo.", "From five dollars per user per month, or twenty dollars per month.");
        check("$3/1M tokens, $2/GB.", "three dollars per one million tokens, two dollars per G B.");
        check("5,000 requests/hour, 5 h/week.", "five thousand requests per hour, five hours per week.");
        check("See api/stats/day.", "See api slash stats slash day.");
    }

    #[test]
    fn hashes_are_read_by_digits() {
        check("Commit 1f945da broke it.", "Commit one F nine four five D A broke it.");
        check("At 9fceb02d0ae598e95dc970b74767f19372d61af8.", "At nine F C E B zero two.");
        check("The id 550e8400-e29b-41d4-a716-446655440000.", "The id five five zero E eight four zero.");
        check("Use #ff6600 or #fff.", "Use F F six six zero zero or F F F.");
        check("A facade of 1000000, issue #123.", "A facade of one million, issue number one hundred twenty-three.");
    }

    #[test]
    fn short_months_are_said_in_full() {
        check("On Dec. 3rd, or Dec 28, 2026.", "On December third, or December twenty-eighth, twenty twenty-six.");
        check("On Sept. 5, or May 5.", "On September fifth, or May fifth.");
    }

    #[test]
    fn asides_leave_no_mark_behind() {
        check("It failed (core dumped)", "It failed, core dumped");
        check("(This is optional.)", "This is optional.");
        check("It works. (Not here.) Next.", "It works. Not here. Next.");
        check("Half (50%) of it (see below).", "Half, fifty percent, of it, see below.");
    }

    #[test]
    fn programming() {
        check("Call useState from npm over HTTP.", "Call use State from N P M over H T T P.");
        check(
            "Call run() in src/main.rs, at 100 requests/min.",
            "Call run in source slash main dot R S, at one hundred requests per minute.",
        );
        check("Add --watch, then press Ctrl+C or Ctrl-K.", "Add watch, then press control C or control K.");
        check(
            "In ~/.config/astor/app.toml, or $HOME/.cache.",
            "In dot config slash astor slash app dot toml, or HOME slash dot cache.",
        );
        check("Write to ana@example.com.", "Write to ana at example dot com.");
        check(
            "Open the .env file, the .c one and ~/notes.txt.",
            "Open the dot env file, the dot c one and notes dot T X T.",
        );
        check("An A/B test at https://example.com/a?b=2.", "An A B test at example dot com.");
        check("If x >= 2 && y != 3 || z.", "If x greater than or equal to two and y not equal to three or z.");
        check("a = b + c, in C++ or C#.", "a equals b plus c, in C plus plus or C sharp.");
        check("The file (new) and the folder (old).", "The file, new, and the folder, old.");
        check("Some \"names\", e.g. this one vs. that one.", "Some names, for example, this one versus that one.");
    }
}
