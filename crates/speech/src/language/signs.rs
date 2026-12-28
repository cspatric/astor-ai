//! Signs. What is around one of them tells what it means.

use regex::Captures;

/// As in "1e-5", but not the start of an identifier such as "550e8400".
pub const POWER: &str = r"\b(\d{1,3}(?:[.,]\d+)?)[eE]([-−+]?)(\d{1,3})\b";

/// As in "n^2" and "m²".
pub const EXPONENT: &str = r"(\w+|\))(?:\^([-−]?\w+)| ?([²³]))";

/// As in "60 * 1000" and "10 / 4", up to the second number.
pub const OPERATION: &str = r"(\w+|\)) ([*/]) ";

pub fn operation(found: &Captures<'_>, after: &str, times: &str, over: &str) -> String {
    let (first, times_sign) = (&found[1], &found[2] == "*");
    // Nothing is multiplied in "SELECT * FROM".
    let known = first.len() == 1 || starts_digit(first);
    if starts_digit(after) || times_sign && known && after.starts_with(char::is_alphanumeric) {
        return format!("{first} {} ", if times_sign { times } else { over });
    }
    found[0].to_owned()
}

/// As in `n-1` and `x[i]-1`, up to the number. Only these letters are taken for
/// variables: "p-4" is a style, and "utf-8" is a name.
pub const SUBTRACTION: &str = r"((?:^|[^\w'’])(?:[ijkntxyN]|\d+n) ?|[)\]])[-−] ?";

/// As in "-5", up to the number.
pub const NEGATIVE: &str = r"(^|[\s(\[=,:/])[-−]";

/// As in "100€".
pub const CURRENCY_LAST: &str = r"(\d+(?:[.,]\d+)*) ?([$€£])";

/// Uses what was `said` for a sign if it comes before an amount.
pub fn before_amount(found: &Captures<'_>, after: &str, said: String) -> String {
    if starts_amount(after) { said } else { found[0].to_owned() }
}

/// As in "5 ms", "$5" and "R$ 5".
fn starts_amount(text: &str) -> bool {
    let money = ["US$", "R$", "$", "€", "£"].iter().find_map(|currency| text.strip_prefix(currency));
    starts_digit(money.map_or(text, str::trim_start))
}

fn starts_digit(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_digit())
}

/// As in "length - 1", which is only a subtraction if nothing is counted.
pub const MINUS_ONE: &str = r"(\p{L}+|[)\]]) [-−] 1\b";

pub fn minus_one(found: &Captures<'_>, after: &str, minus: &str) -> String {
    if after.trim_start().starts_with(char::is_alphanumeric) {
        return found[0].to_owned();
    }
    format!("{} {minus} 1", &found[1])
}

/// Between spaces it compares anything, as in "a < b". Without them, it may be
/// part of a type or a tag, as in `Vec<u8>`, unless a number follows.
pub const COMPARISON: &str = r" ?([<>]) ?";

pub fn comparison(found: &Captures<'_>, after: &str, less: &str, greater: &str) -> String {
    let mut letters = after.chars();
    // As in "Settings > Privacy", which tells where to go.
    if &found[0] == " > "
        && letters.next().is_some_and(char::is_uppercase)
        && letters.next().is_some_and(char::is_lowercase)
    {
        return ", ".to_owned();
    }
    let said = format!(" {} ", if &found[1] == "<" { less } else { greater });
    if found[0].len() == 3 { said } else { before_amount(found, after, said) }
}

/// Writes "100€" as "€100". In "$1 $2", the second sign is not of the first number.
pub fn currency_first(found: &Captures<'_>, after: &str) -> String {
    if after.starts_with(char::is_alphanumeric) {
        return found[0].to_owned();
    }
    format!("{}{}", &found[2], &found[1])
}

/// The first end of a range and its hyphen, as in "10MB-20MB" and "10:30-11:00".
/// What comes before it leaves out names, such as "i7-12700" and "opus-4-5".
pub fn range_pattern(units: &str) -> String {
    let unit = format!(r"%|°[CF]?|[$€£]|[AaPp]\.?[Mm]|{units}");
    format!(r"(^|[^\w.,-])((?:US\$|R\$|[$€£]) ?)?(\d+(?:[.,]\d+)*(?:[:h][0-5]\d)?(?: ?(?:{unit}))?)[-–]")
}

pub fn range(found: &Captures<'_>, after: &str, to: &str) -> String {
    let currency = found.get(2).map_or_default(|currency| currency.as_str());
    let (before, first) = (&found[1], &found[3]);
    let (last, next) = after.split_at(after.find(|c: char| !c.is_ascii_digit()).unwrap_or(after.len()));
    let goes_down =
        first.len() > 3 && first.parse::<u64>().is_ok_and(|first| last.parse().is_ok_and(|last| first > last));
    // "28-12-2026", "2026-12" and "98765-4321" are read as they are written.
    if goes_down || next.strip_prefix('-').is_some_and(starts_digit) {
        return found[0].to_owned();
    }
    // "$10-20" is said as "10 to $20".
    let said = if starts_digit(after) {
        format!("{before}{first} {to} {currency}")
    } else {
        format!("{before}{currency}{first} {to} ")
    };
    before_amount(found, after, said)
}

/// As in "the file (new)", or "It works. (Not here.)".
pub const ASIDE: &str = r"(^|[.!?])?\s*\(([^()]*)\)";

/// Pauses around an aside, unless something else already does.
pub fn aside(found: &Captures<'_>, after: &str) -> String {
    let before = found.get(1).map_or(",", |mark| mark.as_str());
    let pause = if after.trim_start().is_empty() || found[2].ends_with(['.', '!', '?']) { "" } else { "," };
    format!("{before} {}{pause}", &found[2])
}
