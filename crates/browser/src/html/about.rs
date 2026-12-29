//! What a page says about itself for other programs, such as the ones that
//! make a preview of a link.

use std::{collections::HashSet, fmt::Write as _};

use jiff::ToSpan as _;
use serde_json::Value;

use crate::{
    text::{Words, day, line, words},
    tree::{Id, LD_JSON, PAGE, Tree},
};

/// Facts can be inside of others. Whoever goes deeper than this is not describing a page.
const MAX_DEPTH: usize = 8;
/// In memory, JSON takes many times what it does as text.
const MAX_FACTS_BYTES: usize = 512 * 1024;

static DATE_NAMES: Words = Words::new(|| {
    words(
        "article:published article:published_time citation_publication_date date datepublished dc.date dc.date.issued
         dcterms.date og:published_time parsely-pub-date pubdate publish-date publish_date publishdate",
    )
});

/// What to tell of a thing or of an article that cannot be seen, in this order.
const FACTS: [(&str, &str); 16] = [
    ("/name", "Name"),
    ("/headline", "Headline"),
    ("/description", "Description"),
    ("/articleBody", "Text"),
    ("/author/name", "Author"),
    ("/brand/name", "Brand"),
    ("/offers/price", "Price"),
    ("/offers/lowPrice", "Lowest price"),
    ("/offers/priceCurrency", "Currency"),
    ("/offers/availability", "Availability"),
    ("/aggregateRating/ratingValue", "Rating"),
    ("/startDate", "Starts"),
    ("/endDate", "Ends"),
    ("/location/name", "Place"),
    ("/address/streetAddress", "Address"),
    ("/telephone", "Telephone"),
];

pub struct About {
    pub title: Option<String>,
    pub published: Option<String>,
    description: Option<String>,
    things: Vec<Value>,
}

impl About {
    pub fn of(tree: &Tree) -> Self {
        let (mut metas, mut titles, mut things) = (Vec::new(), Vec::new(), Vec::new());
        let mut room = MAX_FACTS_BYTES;
        // A drawing has titles of its own.
        for id in tree.walk(PAGE, |id| tree.name(id) != "svg") {
            match tree.name(id) {
                "meta" | "time" => metas.extend(meta(tree, id)),
                "title" => titles.push(line(&tree.text_within(id))),
                "script" if tree.attribute(id, "type").is_some_and(|kind| kind.eq_ignore_ascii_case(LD_JSON)) => {
                    let facts = tree.text_within(id);
                    let Some(left) = room.checked_sub(facts.len()) else { continue };
                    room = left;
                    // Whoever wrote it wrong said nothing.
                    collect(serde_json::from_str(&facts).unwrap_or_default(), 0, &mut things);
                }
                _ => {}
            }
        }
        let find = |names: &[&str]| {
            names.iter().find_map(|name| metas.iter().find(|(key, _)| key == name)).map(|(_, value)| line(value))
        };
        let title = titles.into_iter().find(|title| !title.is_empty());
        // The preview often has the title without the name of the site, and
        // sometimes the same one for all its pages.
        let title = match (find(&["og:title"]), title) {
            (Some(short), Some(title)) if title.contains(&short) => Some(short),
            (short, title) => title.or(short),
        };
        let named = metas.iter().filter(|(key, _)| DATE_NAMES.contains(key.as_str())).find_map(|(_, date)| day(date));
        let of_a_thing = |name| things.iter().find_map(|thing| thing.get(name)?.as_str().and_then(day));
        let published = named.or_else(|| of_a_thing("datePublished"));
        // An encyclopedia is not as old as the first version of its pages.
        let kept_up = of_a_thing("dateModified").filter(|last| published.is_some_and(|first| first + 1.year() < *last));
        Self {
            title: title.filter(|title| !title.is_empty()),
            published: kept_up.or(published).map(|day| day.to_string()),
            description: find(&["og:description", "description", "twitter:description"]),
            things,
        }
    }

    /// All of it in a few lines, for a page that shows nothing else.
    pub fn summary(&self) -> String {
        let mut told = HashSet::new();
        let mut summary = String::new();
        let mut tell = |label: &str, value: String| {
            if !value.is_empty() && told.insert(value.clone()) {
                let _ = writeln!(summary, "{label}: {value}");
            }
        };
        tell("Description", self.description.clone().unwrap_or_default());
        for thing in &self.things {
            // A page that is only for subscribers can have all its text in here.
            let open = !matches!(thing.get("isAccessibleForFree"), Some(Value::Bool(false)));
            for (place, label) in FACTS {
                if label != "Text" || open {
                    tell(label, fact(thing, place).unwrap_or_default());
                }
            }
        }
        summary
    }
}

fn meta(tree: &Tree, id: Id) -> Option<(String, String)> {
    let first = |names: &[&str]| names.iter().find_map(|name| tree.attribute(id, name));
    Some((first(&["property", "name", "itemprop"])?.to_ascii_lowercase(), first(&["content", "datetime"])?.to_owned()))
}

/// Finds the things that have a type, wherever they are.
fn collect(facts: Value, depth: usize, things: &mut Vec<Value>) {
    match facts {
        Value::Array(facts) if depth < MAX_DEPTH => {
            for fact in facts {
                collect(fact, depth + 1, things);
            }
        }
        Value::Object(mut thing) => match thing.remove("@graph") {
            Some(graph) if depth < MAX_DEPTH => collect(graph, depth + 1, things),
            _ => things.push(Value::Object(thing)),
        },
        _ => {}
    }
}

/// Follows a path such as `/offers/price`, through the first one of each list.
fn fact(thing: &Value, path: &str) -> Option<String> {
    let mut value = thing;
    for key in path.split('/').skip(1) {
        value = first(value).get(key)?;
    }
    match first(value) {
        Value::String(text) => {
            Some(line(text.trim_start_matches("https://schema.org/").trim_start_matches("http://schema.org/")))
        }
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn first(value: &Value) -> &Value {
    value.as_array().and_then(|values| values.first()).unwrap_or(value)
}
