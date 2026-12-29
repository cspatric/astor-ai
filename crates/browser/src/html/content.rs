//! Finds what a person came to a page for, among menus, banners, and notices.

use super::hidden::is_hidden;
use crate::{
    text::{Words, words},
    tree::{Id, PAGE, Tree},
};

/// Parts of a page that are about the site, wherever they are.
static FURNITURE_ROLES: Words = Words::new(|| {
    words("alertdialog banner contentinfo dialog menu menubar navigation search tablist toolbar tooltip")
});
/// Words in the names that sites give to such parts.
static FURNITURE_WORDS: Words = Words::new(|| {
    words(
        "ad ads advertisement ambox breadcrumb breadcrumbs catlinks compartilhar consent cookie cookies dropdown gdpr lgpd
         lightbox modal navbox newsletter noprint popup printfooter publicidade recommendations recommended related
         relacionadas relacionados share sharing social sponsored tooltip",
    )
});
/// Names of whole parts, for the pages that do not mark where their content is.
static AROUND: Words = Words::new(|| {
    words(
        "cabecalho footer global-nav header main-menu menu nav navbar navigation rodape side-bar sidebar site-footer
         site-header topbar topnav",
    )
});

/// A `<main>` with less text than this was left empty, or is for something else.
const ENOUGH: usize = 200;

pub struct Content {
    /// The element that has it all.
    pub root: Id,
    /// What to leave out of it, for each element.
    pub out: Vec<bool>,
}

/// How many characters there are in an element, and how many of them in links.
#[derive(Clone, Copy, Default)]
struct Weight {
    all: usize,
    links: usize,
    how_many_links: usize,
    longest_link: usize,
}

impl Weight {
    fn prose(self) -> usize {
        self.all - self.links
    }

    fn is_mostly_links(self) -> bool {
        self.links * 2 > self.all
    }

    /// The links of a menu are a few words, and the ones of a list of news are sentences.
    fn is_menu(self) -> bool {
        self.links * 5 > self.all * 4 && self.how_many_links > 3 && self.longest_link < 30
    }
}

pub fn find(tree: &Tree) -> Content {
    let mut out: Vec<_> = (0..tree.len()).map(|id| is_hidden(tree, id)).collect();
    let weights = weigh(tree, &out);
    // Usually a line about JavaScript. It can also be all of the page, for those
    // who do not run its scripts.
    let asides: Vec<_> = tree.walk(PAGE, |id| !out[id]).filter(|id| tree.name(*id) == "noscript").collect();
    let aside: usize = asides.iter().map(|id| weights[*id].all).sum();
    if aside * 2 < weights[PAGE].all {
        for id in asides {
            out[id] = true;
        }
    }

    let weights = weigh(tree, &out);
    let all: Vec<_> = tree.walk(PAGE, |id| !out[id]).collect();
    let is_main = |id: &Id| tree.name(*id) == "main" || tree.attribute(*id, "role") == Some("main");
    let main = all.iter().copied().filter(is_main).max_by_key(|id| weights[*id].all);
    let main = main.filter(|id| weights[*id].all >= ENOUGH || weights[*id].all * 2 > weights[PAGE].all);

    let root = main.unwrap_or(PAGE);
    let inside: Vec<_> = tree.walk(root, |id| !out[id]).skip(1).collect();
    for id in inside {
        let weight = weights[id];
        // What has most of the text is the content, whatever its name is.
        if weight.all * 2 < weights[root].all && is_furniture(tree, id, weight, main.is_some()) {
            out[id] = true;
        }
    }

    let weights = weigh(tree, &out);
    let root = article(tree, root, &out, &weights).unwrap_or(root);
    Content { root, out }
}

/// The article that a page is about, when the rest is only there to lead to
/// others. Forums have an article for each answer, and shops have one for each
/// product, so those pages are read whole.
fn article(tree: &Tree, root: Id, out: &[bool], weights: &[Weight]) -> Option<Id> {
    let shown: Vec<_> = tree.walk(root, |id| !out[id]).collect();
    let (place, article) = shown
        .iter()
        .enumerate()
        .filter(|(_, id)| tree.name(**id) == "article")
        .max_by_key(|(_, id)| weights[**id].prose())
        .map(|(place, id)| (place, *id))?;
    let before: usize = shown[..place].iter().filter(|id| tree.text(**id).is_some()).map(|id| weights[*id].all).sum();
    let (within, page) = (weights[article], weights[root]);
    let is_all_there_is =
        before * 5 < within.all && within.all * 2 > page.all && (page.prose() - within.prose()) * 4 < within.prose();
    is_all_there_is.then_some(article)
}

fn weigh(tree: &Tree, out: &[bool]) -> Vec<Weight> {
    let mut weights = vec![Weight::default(); tree.len()];
    let order: Vec<_> = tree.walk(PAGE, |id| !out[id]).collect();
    // From the last to the first, so that children come before their parents.
    for id in order.into_iter().rev() {
        let own = tree.text(id).map_or(0, |text| text.chars().filter(|c| !c.is_whitespace()).count());
        let mut weight = Weight { all: own, ..Default::default() };
        for child in tree.children(id) {
            weight.all += weights[*child].all;
            weight.links += weights[*child].links;
            weight.how_many_links += weights[*child].how_many_links;
            weight.longest_link = weight.longest_link.max(weights[*child].longest_link);
        }
        if tree.name(id) == "a" && weight.all > 0 {
            (weight.links, weight.how_many_links, weight.longest_link) = (weight.all, 1, weight.all);
        }
        weights[id] = weight;
    }
    weights
}

fn is_furniture(tree: &Tree, id: Id, weight: Weight, in_main: bool) -> bool {
    let name = tree.name(id);
    let role = tree.attribute(id, "role").unwrap_or_default();
    match name {
        "" | "a" => return false,
        "nav" => return true,
        "footer" => return tree.parent(id).is_none_or(|parent| tree.name(parent) != "blockquote"),
        "header" if weight.is_mostly_links() => return true,
        _ if name == "aside" || role == "complementary" => return !in_main || weight.is_mostly_links(),
        _ if !in_main && weight.is_menu() => return true,
        _ => {}
    }
    let names =
        || ["class", "id"].into_iter().filter_map(|key| tree.attribute(id, key)).flat_map(str::split_ascii_whitespace);
    FURNITURE_ROLES.contains(role)
        || names().any(|name| pieces(name).any(|word| FURNITURE_WORDS.contains(word.as_str())))
        || !in_main && names().any(|name| AROUND.contains(name.to_ascii_lowercase().as_str()))
}

/// The words of a name such as `cookie-banner`, `share_buttons`, or `relatedPosts`.
fn pieces(name: &str) -> impl Iterator<Item = String> {
    // Styles written as a class, such as `has-[.modal]:hidden`, are not names.
    let name = if name.contains([':', '[']) { "" } else { name };
    name.split(|c: char| !c.is_ascii_alphanumeric()).flat_map(|piece| {
        let mut starts: Vec<_> =
            piece.char_indices().filter(|(_, c)| c.is_ascii_uppercase()).map(|(at, _)| at).collect();
        starts.push(piece.len());
        let mut from = 0;
        starts.into_iter().map(move |to| piece[std::mem::replace(&mut from, to)..to].to_ascii_lowercase())
    })
}
