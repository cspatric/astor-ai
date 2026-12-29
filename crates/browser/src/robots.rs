//! What a site asks of programs, in its `robots.txt`.

/// Whether `rules` leave `path` open to a program without a name of its own.
/// Of the rules that apply to it, the longest decides.
pub fn allows(rules: &str, path: &str) -> bool {
    let mut naming = false;
    let mut everybody = false;
    let mut best = (0, true);
    for line in rules.lines() {
        let line = line.split('#').next().unwrap_or_default();
        let Some((key, value)) = line.split_once(':') else { continue };
        let (key, value) = (key.trim().to_ascii_lowercase(), value.trim());
        if key == "user-agent" {
            // Many names in a row share the rules that come after them.
            everybody = value == "*" || naming && everybody;
            naming = true;
            continue;
        }
        naming = false;
        let allowed = key == "allow";
        if everybody && (allowed || key == "disallow") && !value.is_empty() && matches(value, path) {
            best = best.max((value.len(), allowed));
        }
    }
    best.1
}

/// In a rule, `*` stands for anything, and `$` for the end of the address.
fn matches(rule: &str, path: &str) -> bool {
    let (rule, to_the_end) = rule.strip_suffix('$').map_or((rule, false), |rule| (rule, true));
    let mut pieces = rule.split('*');
    let Some(mut rest) = path.strip_prefix(pieces.next().unwrap_or_default()) else { return false };
    let mut pieces = pieces.peekable();
    while let Some(piece) = pieces.next() {
        if to_the_end && pieces.peek().is_none() {
            return rest.ends_with(piece);
        }
        let Some(at) = rest.find(piece) else { return false };
        rest = &rest[at + piece.len()..];
    }
    !to_the_end || rest.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_rules_for_everybody_count() {
        let rules = "User-agent: GreedyBot\nDisallow: /\n\nUser-agent: *\nDisallow: /private # not this\nAllow: /private/open\n\
                     Sitemap: https://site.example/map.xml\n\nUser-agent: OtherBot\nDisallow: /news\n";
        for (path, expected) in
            [("/", true), ("/news", true), ("/private", false), ("/private/x", false), ("/private/open/1", true)]
        {
            assert_eq!(allows(rules, path), expected, "{path}");
        }
    }

    #[test]
    fn names_in_a_row_share_their_rules() {
        assert!(!allows("User-agent: a\nUser-agent: *\nDisallow: /x", "/x"));
        assert!(!allows("User-agent: *\nUser-agent: a\nDisallow: /x", "/x"));
        assert!(allows("User-agent: *\nCrawl-delay: 5\nUser-agent: a\nDisallow: /", "/x"));
    }

    #[test]
    fn a_rule_can_have_wildcards_and_an_end() {
        for (rule, path, expected) in [
            ("/*.pdf$", "/a/b.pdf", true),
            ("/*.pdf$", "/a/b.pdf?x=1", false),
            ("/a*b*c", "/a-b-c-d", true),
            ("/a*b*c", "/a-c-b", false),
            ("/exact$", "/exact", true),
            ("/exact$", "/exactly", false),
            ("*", "/anything", true),
            ("/busca?q=", "/busca?q=carro", true),
        ] {
            assert_eq!(matches(rule, path), expected, "{rule} {path}");
        }
    }

    #[test]
    fn what_is_not_a_list_of_rules_forbids_nothing() {
        for rules in ["", "<!DOCTYPE html><p style='color: red'>Not found</p>", "User-agent: *\nDisallow:"] {
            assert!(allows(rules, "/x"), "{rules}");
        }
        assert!(!allows("USER-AGENT:*\r\nDISALLOW:/\r\n", "/x"));
    }
}
