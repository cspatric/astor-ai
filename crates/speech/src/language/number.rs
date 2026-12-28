/// What someone wrote with digits. How to say it is up to each language.
#[derive(Debug, PartialEq, Eq)]
pub enum Number {
    Whole(String),
    /// The whole part, the mark after it, and the rest.
    Decimal(String, char, String),
    /// What is not one amount, such as a version, an address, or a list, and
    /// the mark between its parts.
    Parts(char, Vec<String>),
}

impl Number {
    /// `thousands` is the mark that groups digits in the language of the text.
    /// With a comma, "1,234" is a big number and "1.234" is a small one. When
    /// only one reading makes sense, it wins, whatever the language is.
    pub fn parse(written: &str, thousands: char) -> Self {
        let marks: Vec<char> = written.chars().filter(|c| !c.is_ascii_digit()).collect();
        let plain = |text: &str| text.replace(['.', ','], "");
        let (Some(&first), Some(&last)) = (marks.first(), marks.last()) else {
            return Self::Whole(written.to_owned());
        };
        // Of two different marks, the last one starts the decimals.
        if marks.len() == 1 && !(first == thousands && grouped(written, first)) || first != last {
            let (whole, rest) = written.rsplit_once(last).unwrap_or((written, ""));
            return Self::Decimal(plain(whole), last, rest.to_owned());
        }
        if grouped(written, first) && !is_address(written) {
            return Self::Whole(plain(written));
        }
        Self::Parts(first, written.split(first).map(str::to_owned).collect())
    }
}

/// As in "1,234,567": every group but the first has three digits.
fn grouped(written: &str, mark: char) -> bool {
    let mut groups = written.split(mark).map(str::len);
    !written.starts_with('0') && groups.next().is_some_and(|first| first <= 3) && groups.all(|length| length == 3)
}

/// As in "192.168.100.200".
fn is_address(written: &str) -> bool {
    written.split('.').filter(|part| part.parse::<u8>().is_ok()).count() == 4
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marks_tell_amounts_from_the_rest() {
        let whole = |digits: &str| Number::Whole(digits.into());
        let decimal = |before: &str, mark, after: &str| Number::Decimal(before.into(), mark, after.into());
        let parts = |mark, parts: &[&str]| Number::Parts(mark, parts.iter().map(|part| (*part).into()).collect());
        for (written, with_commas, with_points) in [
            ("42", whole("42"), whole("42")),
            ("1,234", whole("1234"), decimal("1", ',', "234")),
            ("1.234", decimal("1", '.', "234"), whole("1234")),
            ("1,234.5", decimal("1234", '.', "5"), decimal("1234", '.', "5")),
            ("1.234,5", decimal("1234", ',', "5"), decimal("1234", ',', "5")),
            ("1,234,567", whole("1234567"), whole("1234567")),
            ("1.234.567", whole("1234567"), whole("1234567")),
            ("3.14", decimal("3", '.', "14"), decimal("3", '.', "14")),
            ("0.125", decimal("0", '.', "125"), decimal("0", '.', "125")),
            ("19.2.4", parts('.', &["19", "2", "4"]), parts('.', &["19", "2", "4"])),
            ("1,2,3", parts(',', &["1", "2", "3"]), parts(',', &["1", "2", "3"])),
        ] {
            assert_eq!(Number::parse(written, ','), with_commas, "{written}");
            assert_eq!(Number::parse(written, '.'), with_points, "{written}");
        }
        for address in ["127.0.0.1", "192.168.100.200"] {
            assert!(matches!(Number::parse(address, '.'), Number::Parts('.', _)), "{address}");
        }
    }
}
