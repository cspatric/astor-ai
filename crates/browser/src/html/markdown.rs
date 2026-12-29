//! Writes a page as Markdown: what says something, in as few words as possible,
//! because a small model pays for each one.

use std::collections::HashSet;

use url::Url;

use super::content::Content;
use crate::{
    address,
    text::{line, seen},
    tree::{Id, Tree},
};

/// Deeper than any tree that the parser makes, so this is only for safety.
const MAX_DEPTH: usize = 600;
/// Nobody reads this much in parts. It also stops pages that would grow when
/// their links are written in full.
const MAX_BYTES: usize = 2 * 1024 * 1024;
/// Longer addresses are for machines, and cost more than what they tell.
const MAX_ADDRESS: usize = 300;
/// Of what a cell that takes many rows repeats in each one.
const MAX_REPEATED: usize = 100;
const MAX_COLUMNS: usize = 60;
/// Between what would be in different lines, where there can only be one.
const APART: &str = " · ";

pub fn write(tree: &Tree, content: &Content, base: &Url, here: &Url) -> String {
    let mut writer = Writer {
        tree,
        out: &content.out,
        base,
        here,
        flow: Flow::default(),
        margin: String::new(),
        close: 0,
        depth: 0,
        linked: HashSet::new(),
    };
    writer.node(content.root);
    writer.flow.text
}

/// What has to come before the next word.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Gap {
    #[default]
    None,
    Space,
    Line,
    Paragraph,
}

/// Text as it is being written.
#[derive(Default)]
struct Flow {
    text: String,
    gap: Gap,
    /// The distance that was asked for before the first word, where there is none.
    lead: Gap,
    /// After the mark of an item, which is like the start of a text.
    marked: bool,
    /// Between two elements that only a style sheet keeps apart.
    touching: bool,
    /// In a single line, as in the cell of a table.
    flat: bool,
}

struct Writer<'a> {
    tree: &'a Tree,
    out: &'a [bool],
    base: &'a Url,
    here: &'a Url,
    flow: Flow,
    /// What each line starts with, inside of lists and quotes.
    margin: String,
    /// Inside of how many lists, whose paragraphs stay close to each other.
    close: usize,
    depth: usize,
    /// Addresses are long, so each one is written once.
    linked: HashSet<String>,
}

impl Writer<'_> {
    fn node(&mut self, id: Id) {
        if self.out[id] || self.depth > MAX_DEPTH || self.is_full() {
            return;
        }
        self.depth += 1;
        match self.tree.text(id) {
            Some(text) => self.words(text),
            None => self.element(id),
        }
        self.depth -= 1;
    }

    fn is_full(&self) -> bool {
        self.flow.text.len() > MAX_BYTES
    }

    fn children(&mut self, id: Id) {
        let mut after_element = false;
        for child in self.tree.children(id) {
            let is_element = !self.tree.name(*child).is_empty();
            self.flow.touching |= after_element && is_element;
            after_element = is_element;
            self.node(*child);
        }
    }

    fn element(&mut self, id: Id) {
        let name = self.tree.name(id);
        match name {
            "br" => self.flow.gap = if self.flow.gap >= Gap::Line { Gap::Paragraph } else { Gap::Line },
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.heading(id, usize::from(name.as_bytes()[1] - b'0')),
            "a" => self.link(id),
            "code" | "kbd" | "samp" | "tt" => self.code(id),
            "pre" | "xmp" | "listing" => self.code_block(id),
            "ul" | "ol" | "menu" => self.list(id),
            "li" | "dt" => self.item(id, "- "),
            "dd" => self.definition(id),
            "blockquote" => self.quote(id),
            "table" => self.table(id),
            "del" | "s" | "strike" => self.around(id, "~~"),
            "sup" => self.superscript(id),
            "q" => self.around(id, "\""),
            "math" => self.formula(id),
            "td" | "th" => self.with_gap(id, Gap::Space),
            "address" | "center" | "dir" | "div" | "form" | "legend" | "tr" => self.with_gap(id, Gap::Line),
            "article" | "aside" | "body" | "caption" | "details" | "dl" | "fieldset" | "figcaption" | "figure"
            | "footer" | "header" | "hgroup" | "hr" | "main" | "p" | "section" | "summary" => self.block(id),
            _ => self.children(id),
        }
    }

    /// Asks for some distance before the next word, if there is not more already.
    fn apart(&mut self, gap: Gap) {
        let gap = if self.close > 0 { gap.min(Gap::Line) } else { gap };
        self.flow.gap = self.flow.gap.max(gap);
    }

    fn with_gap(&mut self, id: Id, gap: Gap) {
        self.apart(gap);
        self.children(id);
        self.apart(gap);
    }

    fn block(&mut self, id: Id) {
        self.with_gap(id, Gap::Paragraph);
    }

    fn words(&mut self, text: &str) {
        for piece in seen(text).split_inclusive(char::is_whitespace) {
            let word = piece.trim_end();
            if !word.is_empty() {
                self.raw(word);
            }
            if word.len() < piece.len() {
                self.flow.gap = self.flow.gap.max(Gap::Space);
            }
        }
    }

    /// Writes something as it is, after the distance that was asked for.
    fn raw(&mut self, text: &str) {
        let gap = std::mem::take(&mut self.flow.gap);
        let is_word = |c: char| c.is_alphanumeric();
        let glued = std::mem::take(&mut self.flow.touching)
            && self.flow.text.ends_with(|c| is_word(c) || c == ')')
            && text.starts_with(|c| is_word(c) || "[(".contains(c));
        match gap {
            _ if self.flow.text.is_empty() => self.flow.lead = gap,
            _ if self.flow.marked => {}
            Gap::None if glued => self.flow.text.push(' '),
            Gap::None => {}
            Gap::Space => self.flow.text.push(' '),
            Gap::Line | Gap::Paragraph if self.flow.flat => self.flow.text.push_str(APART),
            Gap::Line => self.new_line(),
            Gap::Paragraph => {
                self.flow.text.push('\n');
                self.flow.text.push_str(self.margin.trim_end());
                self.new_line();
            }
        }
        self.flow.marked = false;
        self.flow.text.push_str(text);
    }

    fn new_line(&mut self) {
        self.flow.text.push('\n');
        self.flow.text.push_str(&self.margin);
    }

    /// What is inside of an element, in one line.
    fn flat(&mut self, id: Id) -> Flow {
        let outside = std::mem::replace(&mut self.flow, Flow { flat: true, ..Default::default() });
        self.children(id);
        std::mem::replace(&mut self.flow, outside)
    }

    /// Writes what is inside of an element in one line, dressed as something.
    fn inline(&mut self, id: Id, dress: impl FnOnce(&mut Self, String) -> String) {
        let inside = self.flat(id);
        self.flow.gap = self.flow.gap.max(inside.lead.min(Gap::Space));
        let text = if inside.text.is_empty() { inside.text } else { dress(self, inside.text) };
        if !text.is_empty() {
            self.raw(&text);
        }
        self.flow.gap = self.flow.gap.max(inside.gap.min(Gap::Space));
    }

    fn heading(&mut self, id: Id, level: usize) {
        let title = self.flat(id).text;
        if !title.is_empty() {
            self.apart(Gap::Paragraph);
            if !self.flow.flat {
                self.raw(&"#".repeat(level));
                self.flow.gap = Gap::Space;
            }
            self.raw(&title);
            self.apart(Gap::Paragraph);
        }
    }

    fn link(&mut self, id: Id) {
        let mut around = Gap::None;
        self.inline(id, |writer, text| {
            // An arrow, or the mark that links to a section from its own title.
            if !text.contains(|c: char| c.is_alphanumeric() || c == '`') {
                return String::new();
            }
            // A card, with a title and a price for example, stands on its own.
            if text.contains(APART) {
                around = Gap::Line;
                writer.apart(around);
            }
            let address = writer.tree.attribute(id, "href").and_then(|href| writer.address(href));
            match address.filter(|address| *address != text && writer.linked.insert(address.clone())) {
                Some(address) => format!("[{text}]({address})"),
                None => text,
            }
        });
        self.apart(around);
    }

    /// Where a link leads, if it is to another page.
    fn address(&self, href: &str) -> Option<String> {
        let href = href.trim();
        if href.is_empty() || href.starts_with('#') {
            return None;
        }
        let url = address::clean(self.base.join(href).ok()?);
        let leads_out = ["http", "https"].contains(&url.scheme()) && address::key(&url) != address::key(self.here);
        // Markdown would take a parenthesis for the end of the address.
        let address = address::readable(&url).replace('(', "%28").replace(')', "%29");
        (leads_out && address.len() <= MAX_ADDRESS).then_some(address)
    }

    fn code(&mut self, id: Id) {
        let mut code = String::new();
        self.verbatim(id, &mut code);
        let words = line(&code);
        if code.starts_with(char::is_whitespace) {
            self.flow.gap = self.flow.gap.max(Gap::Space);
        }
        if !words.is_empty() {
            let fence = if words.contains('`') { "``" } else { "`" };
            self.raw(&format!("{fence}{words}{fence}"));
        }
        if code.ends_with(char::is_whitespace) {
            self.flow.gap = self.flow.gap.max(Gap::Space);
        }
    }

    fn code_block(&mut self, id: Id) {
        let mut code = String::new();
        self.verbatim(id, &mut code);
        let code = seen(&code);
        let code = code.trim_matches('\n').trim_end();
        if code.trim().is_empty() {
            return;
        }
        if self.flow.flat {
            self.apart(Gap::Paragraph);
            self.raw(&line(code));
            self.apart(Gap::Paragraph);
            return;
        }
        let fence = if code.contains("```") { "````" } else { "```" };
        self.apart(Gap::Paragraph);
        self.raw(fence);
        self.flow.text.push_str(&self.language(id));
        for line in code.lines() {
            if self.is_full() {
                break;
            }
            self.new_line();
            self.flow.text.push_str(line.trim_end());
        }
        self.new_line();
        self.flow.text.push_str(fence);
        self.apart(Gap::Paragraph);
    }

    /// Text with the spaces and lines that it has.
    fn verbatim(&self, id: Id, code: &mut String) {
        for id in self.tree.walk(id, |id| !self.out[id]) {
            match self.tree.name(id) {
                "br" => code.push('\n'),
                "" => code.push_str(self.tree.text(id).unwrap_or_default()),
                name if !code.is_empty() && !code.ends_with('\n') => {
                    let is_line = self.tree.attribute(id, "class") == Some("line");
                    if is_line || ["div", "li", "p", "tr"].contains(&name) {
                        code.push('\n');
                    }
                }
                _ => {}
            }
        }
    }

    /// The language of some code, in one of the ways that sites write it.
    fn language(&self, id: Id) -> String {
        let around = [self.tree.parent(id), Some(id), self.tree.children(id).first().copied()];
        let of = |id: Id| {
            let classes = self.tree.attribute(id, "class").unwrap_or_default().split_ascii_whitespace();
            let named = classes.filter_map(|class| {
                ["language-", "lang-", "highlight-source-", "brush:"]
                    .iter()
                    .find_map(|prefix| class.strip_prefix(prefix))
            });
            named.chain(self.tree.attribute(id, "data-lang")).next().map(str::to_owned)
        };
        let language = around.into_iter().flatten().find_map(of).unwrap_or_default();
        language.chars().take_while(|c| c.is_ascii_alphanumeric() || "+#-".contains(*c)).take(20).collect()
    }

    fn list(&mut self, id: Id) {
        self.apart(Gap::Paragraph);
        self.close += 1;
        let mut number: usize = self.tree.attribute(id, "start").and_then(|start| start.parse().ok()).unwrap_or(1);
        for child in self.tree.children(id) {
            if self.tree.name(*child) == "li" && self.tree.name(id) == "ol" && !self.out[*child] {
                self.item(*child, &format!("{number}. "));
                number = number.saturating_add(1);
            } else {
                self.node(*child);
            }
        }
        self.close -= 1;
        self.apart(Gap::Paragraph);
    }

    /// Writes an element after a mark, and nothing at all if it is empty.
    fn marked(&mut self, id: Id, mark: &str, margin: &str) {
        let before = (self.flow.text.len(), self.flow.gap, self.flow.marked);
        self.raw(mark);
        let started = self.flow.text.len();
        self.flow.marked = true;
        let outside = self.margin.len();
        self.margin.push_str(margin);
        self.children(id);
        self.margin.truncate(outside);
        if self.flow.text.len() == started {
            self.flow.text.truncate(before.0);
            (self.flow.gap, self.flow.marked) = (before.1, before.2);
        } else {
            self.flow.gap = Gap::None;
        }
    }

    fn item(&mut self, id: Id, mark: &str) {
        if self.flow.flat {
            return self.block(id);
        }
        self.apart(Gap::Line);
        self.close += 1;
        self.marked(id, mark, &" ".repeat(mark.len()));
        self.close -= 1;
        self.apart(Gap::Line);
    }

    /// Goes on after the term that it defines.
    fn definition(&mut self, id: Id) {
        let margin = self.margin.len();
        if !self.flow.flat {
            self.margin.push_str("  ");
        }
        self.close += 1;
        self.block(id);
        self.close -= 1;
        self.margin.truncate(margin);
    }

    fn quote(&mut self, id: Id) {
        if self.flow.flat {
            return self.around(id, "\"");
        }
        self.apart(Gap::Paragraph);
        self.marked(id, "> ", "> ");
        self.apart(Gap::Paragraph);
    }

    fn around(&mut self, id: Id, mark: &str) {
        self.inline(id, |_, text| format!("{mark}{text}{mark}"));
    }

    /// Powers matter, and the numbers of notes at the bottom of the page do not.
    fn superscript(&mut self, id: Id) {
        let to_a_note = |id: Id| self.tree.attribute(id, "href").is_some_and(|href| href.contains('#'));
        if !self.tree.walk(id, |_| true).any(to_a_note) {
            let is_power = |text: &str| text.chars().all(|c| c.is_ascii_digit() || "+-−n".contains(c));
            self.inline(id, |_, text| if is_power(&text) { format!("^{text}") } else { text });
        }
    }

    /// Mathematics comes with how it is written in TeX, if somebody can read it.
    fn formula(&mut self, id: Id) {
        let tex = |id: &Id| self.tree.attribute(*id, "encoding") == Some("application/x-tex");
        match self.tree.walk(id, |_| true).find(tex) {
            Some(tex) => self.raw(&format!("${}$", line(&self.tree.text_within(tex)))),
            None => self.children(id),
        }
    }

    fn table(&mut self, id: Id) {
        if self.flow.flat || self.is_layout(id) {
            return self.block(id);
        }
        let rows = self.rows(id);
        let mut filled = vec![false; rows.iter().map(Vec::len).max().unwrap_or_default()];
        for row in &rows {
            filled.iter_mut().zip(row).for_each(|(filled, cell)| *filled |= !cell.is_empty());
        }
        let width = filled.iter().filter(|filled| **filled).count();
        for caption in self.tree.children(id).iter().filter(|child| self.tree.name(**child) == "caption") {
            self.node(*caption);
        }
        self.apart(Gap::Paragraph);
        for (number, row) in rows.iter().filter(|row| row.iter().any(|cell| !cell.is_empty())).enumerate() {
            if self.is_full() {
                break;
            }
            let mut cells: Vec<_> =
                row.iter().zip(&filled).filter(|(_, filled)| **filled).map(|(cell, _)| cell.as_str()).collect();
            // Only the first one needs all of its cells for the rest to be a table.
            if number == 0 {
                cells.resize(width, "");
            }
            self.raw(&format!("| {} |", cells.join(" | ")));
            self.flow.gap = Gap::Line;
            if number == 0 {
                self.raw(&format!("|{}", " --- |".repeat(width)));
                self.flow.gap = Gap::Line;
            }
        }
        self.apart(Gap::Paragraph);
    }

    /// Old pages use tables to put things side by side.
    fn is_layout(&self, id: Id) -> bool {
        let mut cells = 0;
        let mut rows = 0;
        let has_blocks = self.tree.walk(id, |id| !self.out[id]).skip(1).any(|id| {
            match self.tree.name(id) {
                "td" | "th" => cells += 1,
                "tr" => rows += 1,
                _ => {}
            }
            ["table", "pre", "h1", "h2", "h3", "h4", "article", "section", "blockquote"].contains(&self.tree.name(id))
        });
        has_blocks
            || rows < 2
            || cells == rows
            || matches!(self.tree.attribute(id, "role"), Some("presentation" | "none"))
    }

    fn rows(&mut self, table: Id) -> Vec<Vec<String>> {
        let tree = self.tree;
        let groups = tree.children(table).iter().filter(|id| ["thead", "tbody", "tfoot"].contains(&tree.name(**id)));
        let lines: Vec<_> =
            groups.flat_map(|group| tree.children(*group)).filter(|id| tree.name(**id) == "tr").collect();
        let mut rows = Vec::new();
        // For each column, for how many more rows its last cell goes on.
        let mut going_on: Vec<(usize, String)> = Vec::new();
        let mut bytes = 0;
        for line in lines.into_iter().filter(|id| !self.out[**id]) {
            let mut row = Vec::new();
            for cell in
                tree.children(*line).iter().filter(|id| ["td", "th"].contains(&tree.name(**id)) && !self.out[**id])
            {
                continue_rows(&mut row, &mut going_on);
                let span = |name| tree.attribute(*cell, name).and_then(|span| span.parse().ok()).unwrap_or(1);
                let (columns, more_rows): (usize, usize) = (span("colspan"), span("rowspan"));
                let text = self.flat(*cell).text.replace('|', "\\|");
                let repeated: String = text.chars().take(MAX_REPEATED).collect();
                let first = row.len();
                row.push(text);
                for at in first..first.saturating_add(columns.max(1)).min(MAX_COLUMNS) {
                    row.resize(at + 1, String::new());
                    going_on.resize(going_on.len().max(at + 1), (0, String::new()));
                    let text = if at == first { repeated.clone() } else { String::new() };
                    going_on[at] = (more_rows.saturating_sub(1), text);
                }
            }
            continue_rows(&mut row, &mut going_on);
            bytes += row.iter().map(|cell| size_of::<String>() + cell.len()).sum::<usize>();
            rows.push(row);
            if bytes + self.flow.text.len() > MAX_BYTES {
                break;
            }
        }
        rows
    }
}

/// Puts in a row the cells that started above it and are next in it.
fn continue_rows(row: &mut Vec<String>, going_on: &mut [(usize, String)]) {
    while let Some((left, text)) = going_on.get_mut(row.len()).filter(|(left, _)| *left > 0) {
        *left -= 1;
        row.push(text.clone());
    }
}
