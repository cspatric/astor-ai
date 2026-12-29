//! What a person would not see on a page, going by its markup. Such places are
//! where a page can hide orders for whoever reads it without eyes.

use crate::{
    text::{Words, words},
    tree::{Id, Tree},
};

/// Names that style sheets give to what is hidden, and names of things that are
/// not words: icons drawn from letters, and the numbers beside lines of code.
static HIDING_CLASSES: Words = Words::new(|| {
    words(
        "blob-num d-none hidden hide hljs-ln-numbers invisible is-hidden line-number linenumber lineno linenos
         material-icons material-symbols-outlined material-symbols-rounded mw-editsection screen-reader-only
         screen-reader-text sr-only visually-hidden visuallyhidden",
    )
});

pub fn is_hidden(tree: &Tree, id: Id) -> bool {
    let attribute = |name| tree.attribute(id, name);
    match tree.name(id) {
        // Scripts often uncover the page itself, once it is ready.
        "" | "html" | "body" => return false,
        // Never text, or only for a program or a finger to use.
        "applet" | "area" | "audio" | "canvas" | "datalist" | "embed" | "head" | "iframe" | "img" | "input"
        | "link" | "map" | "meta" | "meter" | "object" | "picture" | "progress" | "script" | "select" | "source"
        | "style" | "svg" | "template" | "textarea" | "title" | "video" => return true,
        "button" if !is_title(tree, id) => return true,
        "dialog" if attribute("open").is_none() => return true,
        _ => {}
    }
    attribute("hidden").is_some()
        || attribute("aria-hidden").is_some_and(|value| value.eq_ignore_ascii_case("true"))
        || attribute("class").is_some_and(class_hides)
        || attribute("style").is_some_and(style_hides)
}

/// What opens and closes often has a button for a title.
fn is_title(tree: &Tree, id: Id) -> bool {
    let Some(parent) = tree.parent(id) else { return false };
    let is_blank = |id: Id| tree.text(id).is_some_and(|text| text.trim().is_empty());
    ["h1", "h2", "h3", "h4", "h5", "h6"].contains(&tree.name(parent))
        && tree.children(parent).iter().all(|child| *child == id || is_blank(*child))
}

fn class_hides(classes: &str) -> bool {
    let mut classes = classes.split_ascii_whitespace();
    // Hidden on a phone and shown on a computer, as in `hidden md:block` or `d-none d-lg-flex`.
    let wide = |class: &str| {
        (class.contains(':') || class.starts_with("d-"))
            && ["block", "flex", "grid", "inline", "table", "contents", "visible"]
                .iter()
                .any(|shown| class.ends_with(shown))
    };
    classes.clone().any(|class| HIDING_CLASSES.contains(class)) && !classes.any(wide)
}

fn style_hides(style: &str) -> bool {
    let style = style.to_ascii_lowercase();
    let rules = style.split(';').filter_map(|rule| rule.split_once(':'));
    let rules: Vec<_> =
        rules.map(|(name, value)| (name.trim(), value.trim().trim_end_matches("!important").trim())).collect();
    let value = |wanted: &str| rules.iter().rev().find(|(name, _)| *name == wanted).map(|(_, value)| *value);
    let paint = value("background-color").or_else(|| value("background"));
    let clipped = value("overflow").is_some_and(|value| value == "hidden" || value == "clip");
    rules.iter().any(|(name, value)| match *name {
        "display" | "content-visibility" | "visibility" => ["none", "hidden", "collapse"].contains(value),
        "opacity" => size(value).is_some_and(|(number, unit)| number < if unit == "%" { 10.0 } else { 0.1 }),
        "font-size" => size(value).is_some_and(|(number, unit)| {
            number
                < match unit {
                    "%" => 20.0,
                    "em" | "rem" => 0.2,
                    _ => 3.0,
                }
        }),
        "color" => *value == "transparent" || paint == Some(*value),
        "left" | "right" | "top" | "bottom" | "text-indent" | "margin-left" | "margin-top" => {
            size(value).is_some_and(|(number, _)| number <= -500.0)
        }
        "width" | "height" | "max-width" | "max-height" => {
            clipped && size(value).is_some_and(|(number, _)| number <= 1.0)
        }
        "clip" => value.starts_with("rect(0") || value.starts_with("rect(1px"),
        "clip-path" => ["inset(50%", "inset(100%", "circle(0"].iter().any(|cut| value.starts_with(cut)),
        "transform" => value.contains("scale(0)"),
        _ => false,
    })
}

/// A number and its unit, as in `-9999px`.
fn size(value: &str) -> Option<(f32, &str)> {
    let end = value.find(|c: char| !c.is_ascii_digit() && !"+-.".contains(c)).unwrap_or(value.len());
    Some((value[..end].parse().ok()?, value[end..].trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_style_can_hide_in_many_ways() {
        for style in [
            "display:none",
            "color: red; DISPLAY : NONE !important",
            "visibility:hidden",
            "opacity:0",
            "opacity: 0.01",
            "font-size:0",
            "font-size: 0px",
            "font-size:1px",
            "font-size:.1em",
            "position:absolute;left:-9999px",
            "text-indent:-10000px",
            "color:transparent",
            "color:#fff;background:#fff",
            "color: white; background-color: white",
            "height:0;overflow:hidden",
            "width:1px;height:1px;overflow:hidden",
            "clip:rect(0,0,0,0)",
            "clip-path: inset(50%)",
            "transform:scale(0)",
        ] {
            assert!(style_hides(style), "{style}");
        }
    }

    #[test]
    fn a_style_that_shows_does_not_hide() {
        for style in [
            "",
            "display:block",
            "opacity:1",
            "opacity:.8",
            "font-size:12px",
            "font-size:.9em",
            "font-size:100%",
            "font-size:small",
            "margin-left:-15px",
            "color:#fff;background:#000",
            "height:0",
            "overflow:hidden;height:200px",
            "transform:scale(0.5)",
            "background:url(data:image/png;base64,AAAA)",
        ] {
            assert!(!style_hides(style), "{style}");
        }
    }

    #[test]
    fn a_class_hides_unless_wider_screens_show_it() {
        for (classes, hides) in [
            ("sr-only", true),
            ("card hidden", true),
            ("overflow-hidden", false),
            ("hidden md:block", false),
            ("hidden dark:text-white", true),
            ("d-none d-lg-flex", false),
            ("d-none", true),
            ("sr-only focus:not-sr-only", true),
        ] {
            assert_eq!(class_hides(classes), hides, "{classes}");
        }
    }
}
