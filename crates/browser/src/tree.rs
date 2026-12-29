//! A page as a tree. The parsers are the ones that Servo uses, which make of a
//! broken page the same that browsers do.

use std::{
    borrow::Cow,
    cell::{Cell, Ref, RefCell},
    collections::{HashMap, HashSet},
    iter, mem,
    time::Instant,
};

use html5ever::{
    Attribute, LocalName, ParseOpts, QualName,
    interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink},
    ns,
    tendril::{StrTendril, TendrilSink, fmt::UTF8},
    tree_builder::TreeBuilderOpts,
};
use xml5ever::driver::XmlParseOpts;

use crate::{
    error::Failure,
    text::{Words, words},
};

/// Of nodes and attributes. The longest pages for people have some 40,000, and
/// this many take less than a hundred megabytes.
const MAX_SIZE: usize = 250_000;
/// As in browsers, what is deeper than this goes on the last level.
const MAX_DEPTH: usize = 512;
/// The parser goes through the elements that are open again and again, so with
/// many thousands of them it would hardly move.
const MAX_OPEN: usize = 8 * MAX_DEPTH;
/// How much is parsed between two looks at the limits.
const STEP: usize = 4 * 1024;

/// A script that is not one: facts in JSON, in the words of schema.org.
pub const LD_JSON: &str = "application/ld+json";

/// The ones that say something about what is in a page, or about what is hidden.
static ATTRIBUTES: Words = Words::new(|| {
    words(
        "aria-hidden class colspan content data-lang datetime encoding hidden href id itemprop name open property rel role
         rowspan start style type",
    )
});

pub type Id = usize;
/// The page itself, above everything in it.
pub const PAGE: Id = 0;

pub struct Tree {
    nodes: Vec<Node>,
}

struct Node {
    kind: Kind,
    parent: Option<Id>,
    children: Vec<Id>,
    /// How many elements were open around it, which can be more than there are
    /// levels above it.
    open: usize,
}

enum Kind {
    Element(QualName, Vec<(LocalName, String)>),
    Text(String),
    /// The page, and what is not for people, such as comments.
    Other,
}

impl Tree {
    pub fn from_html(html: &str, deadline: Instant) -> Result<Self, Failure> {
        // As a reader without scripts, for whom some pages have another version.
        let tree_builder = TreeBuilderOpts { scripting_enabled: false, ..Default::default() };
        let options = ParseOpts { tree_builder, ..Default::default() };
        let parser = html5ever::parse_document(TreeBuilder::new(), options);
        let mut tree = parse(parser, html, |parser| &parser.tokenizer.sink.sink, deadline)?;
        tree.settle(html);
        Ok(tree)
    }

    pub fn from_xml(xml: &str, deadline: Instant) -> Result<Self, Failure> {
        let parser = xml5ever::driver::parse_document(TreeBuilder::new(), XmlParseOpts::default());
        parse(parser, xml, |parser| &parser.tokenizer.sink.sink, deadline)
    }

    /// React sends the slow parts of a page last and hidden, and a script puts
    /// each one in the place that was kept for it.
    fn settle(&mut self, html: &str) {
        let calls = html.split("(\"B:").skip(1).filter_map(|call| call.split_once('"'));
        let calls =
            calls.filter(|(number, rest)| rest.strip_prefix(",\"S:").is_some_and(|rest| rest.starts_with(number)));
        let calls: HashSet<_> = calls.map(|(number, _)| number).collect();
        if calls.is_empty() {
            return;
        }
        let (mut places, mut parts) = (HashMap::new(), Vec::new());
        for id in 0..self.len() {
            match self.attribute(id, "id").and_then(|id| id.split_once(':')) {
                Some(("B", number)) if self.name(id) == "template" => {
                    places.insert(number.to_owned(), id);
                }
                Some(("S", number)) if calls.contains(number) => parts.push((number.to_owned(), id)),
                _ => {}
            }
        }
        for (number, part) in parts {
            let place = places.get(&number).copied();
            let Some((place, parent)) = place.and_then(|place| Some((place, self.parent(place)?))) else { continue };
            // A part inside of itself would never end.
            if iter::successors(Some(parent), |id| self.parent(*id)).any(|id| id == part) {
                continue;
            }
            let children = mem::take(&mut self.nodes[part].children);
            for child in &children {
                self.nodes[*child].parent = Some(parent);
            }
            let siblings = &mut self.nodes[parent].children;
            let at = siblings.iter().position(|id| *id == place).unwrap_or(siblings.len());
            siblings.splice(at..at, children);
        }
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn children(&self, id: Id) -> &[Id] {
        &self.nodes[id].children
    }

    pub fn parent(&self, id: Id) -> Option<Id> {
        self.nodes[id].parent
    }

    /// The name of an element, or nothing for the rest.
    pub fn name(&self, id: Id) -> &str {
        match &self.nodes[id].kind {
            Kind::Element(name, _) => &name.local,
            _ => "",
        }
    }

    pub fn text(&self, id: Id) -> Option<&str> {
        match &self.nodes[id].kind {
            Kind::Text(text) => Some(text),
            _ => None,
        }
    }

    pub fn attribute(&self, id: Id, name: &str) -> Option<&str> {
        match &self.nodes[id].kind {
            Kind::Element(_, attributes) => {
                attributes.iter().find(|(key, _)| &**key == name).map(|(_, value)| &**value)
            }
            _ => None,
        }
    }

    /// An element and what is inside of it, in the order of the page, without
    /// going into what `enter` refuses.
    pub fn walk(&self, root: Id, enter: impl Fn(Id) -> bool) -> impl Iterator<Item = Id> {
        let mut waiting = vec![root];
        iter::from_fn(move || {
            loop {
                let id = waiting.pop()?;
                if enter(id) {
                    waiting.extend(self.children(id).iter().rev());
                    return Some(id);
                }
            }
        })
    }

    /// All the text inside of an element, as it is.
    pub fn text_within(&self, id: Id) -> String {
        self.walk(id, |_| true).filter_map(|id| self.text(id)).collect()
    }
}

/// Goes through a text little by little, and stops when it has become too much.
fn parse<P: TendrilSink<UTF8, Output = Tree>>(
    mut parser: P,
    text: &str,
    builder: impl Fn(&P) -> &TreeBuilder,
    deadline: Instant,
) -> Result<Tree, Failure> {
    let mut rest = text;
    while !rest.is_empty() {
        let (step, after) = rest.split_at(rest.floor_char_boundary(STEP));
        parser.process(StrTendril::from_slice(step));
        rest = after;
        if builder(&parser).is_too_much() || Instant::now() > deadline {
            return Err(Failure::too_large());
        }
    }
    Ok(parser.finish())
}

struct TreeBuilder {
    nodes: RefCell<Vec<Node>>,
    attributes: Cell<usize>,
    /// The most elements that were open at the same time.
    most_open: Cell<usize>,
}

impl TreeBuilder {
    fn new() -> Self {
        let page = Node { kind: Kind::Other, parent: None, children: Vec::new(), open: 0 };
        Self { nodes: RefCell::new(vec![page]), attributes: Cell::new(0), most_open: Cell::new(0) }
    }

    fn is_too_much(&self) -> bool {
        self.nodes.borrow().len() + self.attributes.get() > MAX_SIZE || self.most_open.get() > MAX_OPEN
    }

    fn create(&self, kind: Kind) -> Id {
        let mut nodes = self.nodes.borrow_mut();
        nodes.push(Node { kind, parent: None, children: Vec::new(), open: 0 });
        nodes.len() - 1
    }

    /// Puts something in `parent`, at the end or right before one of its children.
    fn insert(&self, parent: Id, before: Option<Id>, child: NodeOrText<Id>) {
        let nodes = &mut *self.nodes.borrow_mut();
        let open = nodes[parent].open + 1;
        let parent = nodes[parent].parent.filter(|_| open > MAX_DEPTH).unwrap_or(parent);
        let siblings = &nodes[parent].children;
        // The place is nearly always among the last ones.
        let place = before.and_then(|id| siblings.iter().rposition(|child| *child == id)).unwrap_or(siblings.len());
        let id = match child {
            NodeOrText::AppendNode(id) => id,
            NodeOrText::AppendText(text) => {
                if is_program(&nodes[parent].kind) {
                    return;
                }
                let previous = place.checked_sub(1).map(|place| siblings[place]);
                if let Some(Kind::Text(so_far)) = previous.map(|id| &mut nodes[id].kind) {
                    so_far.push_str(&text);
                    return;
                }
                nodes.push(Node { kind: Kind::Text(text.to_string()), parent: None, children: Vec::new(), open: 0 });
                nodes.len() - 1
            }
        };
        nodes[parent].children.insert(place, id);
        nodes[id].parent = Some(parent);
        nodes[id].open = open;
        self.most_open.set(self.most_open.get().max(open));
    }
}

/// Scripts and styles are often most of a page, and nobody reads them. The
/// exception is what some pages say about themselves for other programs.
fn is_program(kind: &Kind) -> bool {
    let Kind::Element(name, attributes) = kind else { return false };
    match &*name.local {
        "style" => true,
        "script" => !attributes.iter().any(|(key, value)| &**key == "type" && value.eq_ignore_ascii_case(LD_JSON)),
        _ => false,
    }
}

impl TreeSink for TreeBuilder {
    type Handle = Id;
    type Output = Tree;
    type ElemName<'a> = Ref<'a, QualName>;

    fn finish(self) -> Tree {
        Tree { nodes: self.nodes.into_inner() }
    }

    fn parse_error(&self, _: Cow<'static, str>) {}

    fn get_document(&self) -> Id {
        PAGE
    }

    fn elem_name<'a>(&'a self, target: &'a Id) -> Ref<'a, QualName> {
        Ref::map(self.nodes.borrow(), |nodes| match &nodes[*target].kind {
            Kind::Element(name, _) => name,
            _ => unreachable!("the parser only asks for the names of elements"),
        })
    }

    fn create_element(&self, name: QualName, attributes: Vec<Attribute>, _: ElementFlags) -> Id {
        let attributes: Vec<_> = useful(attributes).collect();
        self.attributes.set(self.attributes.get() + attributes.len());
        self.create(Kind::Element(name, attributes))
    }

    fn create_comment(&self, _: StrTendril) -> Id {
        self.create(Kind::Other)
    }

    fn create_pi(&self, _: StrTendril, _: StrTendril) -> Id {
        self.create(Kind::Other)
    }

    fn append(&self, parent: &Id, child: NodeOrText<Id>) {
        self.insert(*parent, None, child);
    }

    fn append_based_on_parent_node(&self, element: &Id, previous: &Id, child: NodeOrText<Id>) {
        let parent = self.nodes.borrow()[*element].parent;
        match parent {
            Some(parent) => self.insert(parent, Some(*element), child),
            None => self.insert(*previous, None, child),
        }
    }

    fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}

    fn get_template_contents(&self, target: &Id) -> Id {
        *target
    }

    fn same_node(&self, x: &Id, y: &Id) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, _: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &Id, new_node: NodeOrText<Id>) {
        if let NodeOrText::AppendNode(id) = new_node {
            self.remove_from_parent(&id);
        }
        let parent = self.nodes.borrow()[*sibling].parent;
        if let Some(parent) = parent {
            self.insert(parent, Some(*sibling), new_node);
        }
    }

    fn add_attrs_if_missing(&self, target: &Id, more: Vec<Attribute>) {
        if let Kind::Element(_, attributes) = &mut self.nodes.borrow_mut()[*target].kind {
            for (key, value) in useful(more) {
                if !attributes.iter().any(|(existing, _)| *existing == key) {
                    attributes.push((key, value));
                }
            }
        }
    }

    fn remove_from_parent(&self, target: &Id) {
        let mut nodes = self.nodes.borrow_mut();
        if let Some(parent) = nodes[*target].parent.take() {
            let siblings = &mut nodes[parent].children;
            if let Some(place) = siblings.iter().rposition(|child| child == target) {
                siblings.remove(place);
            }
        }
    }

    fn reparent_children(&self, node: &Id, new_parent: &Id) {
        let mut nodes = self.nodes.borrow_mut();
        let children = mem::take(&mut nodes[*node].children);
        for child in &children {
            nodes[*child].parent = Some(*new_parent);
        }
        nodes[*new_parent].children.extend(children);
    }
}

fn useful(attributes: Vec<Attribute>) -> impl Iterator<Item = (LocalName, String)> {
    attributes
        .into_iter()
        .filter(|attribute| attribute.name.ns == ns!() && ATTRIBUTES.contains(&*attribute.name.local))
        .map(|attribute| (attribute.name.local, attribute.value.to_string()))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn parse(html: &str) -> Result<Tree, Failure> {
        Tree::from_html(html, Instant::now() + Duration::from_secs(20))
    }

    fn text(html: &str) -> String {
        parse(html).unwrap().text_within(PAGE)
    }

    #[test]
    fn a_broken_page_is_what_browsers_make_of_it() {
        assert_eq!(text("<table>a<tr><td>b</table><p>c<p>d<b>e</p>f</b>"), "abcdef");
        assert_eq!(
            text("<title>t</title><script>no()</script><style>no{}</style><!-- no --><p>&ccedil;&#227;o"),
            "tção"
        );
    }

    #[test]
    fn late_parts_go_in_their_place() {
        let page = "<main>a<template id=\"B:1\"></template>c</main><div hidden id=\"S:1\"><p>b</p></div>";
        assert_eq!(text(&format!("{page}<script>$RC(\"B:1\",\"S:1\")</script>")), "abc");
        assert_eq!(text(page), "acb");
        // A page can ask for something that has no end.
        let inside =
            "<div id=\"S:1\"><p>a<template id=\"B:1\"></template></p></div><script>$RC(\"B:1\",\"S:1\")</script>";
        assert_eq!(text(inside), "a");
        let crossed = "<div id=\"S:1\"><p>a<template id=\"B:2\"></template></p></div>\
                       <div id=\"S:2\"><p>b<template id=\"B:1\"></template></p></div>\
                       <script>$RC(\"B:1\",\"S:1\");$RC(\"B:2\",\"S:2\")</script>";
        assert_eq!(text(crossed), "ba");
    }

    #[test]
    fn what_is_too_deep_goes_on_the_last_level() {
        let tree = parse(&format!("{}x{}y", "<div>".repeat(2000), "</div>".repeat(2000))).unwrap();
        let depth = |mut id: Id| iter::from_fn(|| tree.parent(id).inspect(|parent| id = *parent)).count();
        assert!((0..tree.len()).all(|id| depth(id) <= MAX_DEPTH));
        assert_eq!(tree.text_within(PAGE), "xy");
    }

    #[test]
    fn xml_keeps_what_html_would_not() {
        let xml = "<?xml version='1.0'?><!-- no --><a:item xmlns:a='x'><link>one</link><a:b><![CDATA[<b> & ]]></a:b>&lt;&#231;";
        let tree = Tree::from_xml(xml, Instant::now() + Duration::from_secs(20)).unwrap();
        assert_eq!(tree.text_within(PAGE), "one<b> & <ç");
        let names: Vec<_> = tree.walk(PAGE, |_| true).map(|id| tree.name(id)).filter(|name| !name.is_empty()).collect();
        assert_eq!(names, ["item", "link", "b"]);
    }

    #[test]
    fn a_page_with_too_much_in_it_is_given_up() {
        let some = MAX_SIZE / 2;
        for piece in ["<p>x", "<br id=x>"] {
            assert!(parse(&piece.repeat(some - 100)).is_ok(), "{piece}");
            assert_eq!(parse(&piece.repeat(some + 100)).err(), Some(Failure::too_large()), "{piece}");
        }
    }

    #[test]
    fn a_page_made_to_take_forever_is_given_up_soon() {
        let attributes: String =
            (0..200_000).flat_map(|n| [" a".to_owned(), n.to_string(), "=''".to_owned()]).collect();
        let started = Instant::now();
        for hostile in [
            "<div>".repeat(100_000),
            "<b>".repeat(100_000),
            "<table>".repeat(100_000),
            format!("{}{}", "<div>".repeat(4000), "<p>".repeat(200_000)),
            format!("<p{attributes}>x"),
        ] {
            for parse in [Tree::from_html, Tree::from_xml] {
                let deadline = Instant::now() + Duration::from_millis(200);
                assert_eq!(parse(&hostile, deadline).err(), Some(Failure::too_large()), "{}", &hostile[..20]);
            }
        }
        assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    }
}
