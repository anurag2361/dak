//! Text editing with undo, syntax colors, and the response viewer.
use crate::http::pretty_json;
use crate::style::Tone;
use iced::advanced::text::Highlighter;
use iced::widget::text_editor::{Action, Content, Cursor, Edit, Motion, Position};
use std::borrow::Cow;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

// ---- editing ----

const UNDO_STEPS: usize = 100;
/// Typing without a pause this long is undone in one step.
const UNDO_PAUSE: Duration = Duration::from_millis(600);

pub struct Editor {
    pub content: Content,
    undo: Vec<(String, Cursor)>,
    redo: Vec<(String, Cursor)>,
    last_edit: Option<Instant>,
}

impl Editor {
    pub fn new(text: &str) -> Self {
        Self { content: Content::with_text(text), undo: vec![], redo: vec![], last_edit: None }
    }

    fn state(&self) -> (String, Cursor) {
        (self.content.text(), self.content.cursor())
    }

    /// Returns whether the text changed.
    pub fn perform(&mut self, action: Action) -> bool {
        if !action.is_edit() {
            self.content.perform(action);
            return false;
        }
        self.remember();
        let indent = match action {
            Action::Edit(Edit::Enter) => self.indent(),
            _ => String::new(),
        };
        self.content.perform(action);
        for space in indent.chars() {
            self.content.perform(Action::Edit(Edit::Insert(space)));
        }
        true
    }

    /// Shows text that was changed somewhere else, as a step that can be undone.
    pub fn replace(&mut self, text: &str) {
        self.remember();
        self.content = Content::with_text(text);
        self.content.perform(Action::Move(Motion::DocumentEnd));
    }

    /// Keeps the current text for undo, before an edit.
    fn remember(&mut self) {
        if self.last_edit.is_none_or(|last| last.elapsed() > UNDO_PAUSE) {
            self.undo.push(self.state());
            if self.undo.len() > UNDO_STEPS {
                self.undo.remove(0);
            }
        }
        self.last_edit = Some(Instant::now());
        self.redo.clear();
    }

    /// The white space before the text of the current line.
    fn indent(&self) -> String {
        let Position { line, column } = self.content.cursor().position;
        let text = self.content.line(line).map(|line| line.text.into_owned()).unwrap_or_default();
        text.chars().take(column).take_while(|c| matches!(c, ' ' | '\t')).collect()
    }

    pub fn undo(&mut self, forward: bool) -> bool {
        let now = self.state();
        let (from, to) = if forward { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        let Some((text, cursor)) = from.pop() else { return false };
        to.push(now);
        self.content = Content::with_text(&text);
        self.content.move_to(cursor);
        self.last_edit = None;
        true
    }
}

// ---- colors ----

#[derive(Clone, Copy, PartialEq)]
pub enum Syntax {
    Plain,
    Json,
    JavaScript,
}

/// Names of the variables that have a value.
pub type Known = Rc<[String]>;

#[derive(Clone, PartialEq)]
pub struct Paint {
    pub syntax: Syntax,
    /// Search text to mark.
    pub find: String,
    /// Without it, no variable is reported as missing.
    pub known: Option<Known>,
}

/// Colors one line at a time, so editing only repaints what changed.
pub struct Colors {
    paint: Paint,
    line: usize,
}

impl Highlighter for Colors {
    type Settings = Paint;
    type Highlight = Tone;
    type Iterator<'a> = std::vec::IntoIter<(Range<usize>, Tone)>;

    fn new(paint: &Paint) -> Self {
        Self { paint: Paint { find: paint.find.to_ascii_lowercase(), ..paint.clone() }, line: 0 }
    }
    fn update(&mut self, paint: &Paint) {
        *self = Self::new(paint);
    }
    fn change_line(&mut self, line: usize) {
        self.line = self.line.min(line);
    }
    fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_> {
        self.line += 1;
        let Paint { syntax, find, known } = &self.paint;
        mark(line, find, colors(line, *syntax, known.as_deref())).into_iter()
    }
    fn current_line(&self) -> usize {
        self.line
    }
}

const KEYWORDS: [&str; 24] = [
    "async", "await", "break", "case", "catch", "const", "else", "false", "for", "function", "if", "in", "let", "new",
    "null", "of", "return", "switch", "throw", "true", "try", "undefined", "var", "while",
];

fn colors(line: &str, syntax: Syntax, known: Option<&[String]>) -> Vec<(Range<usize>, Tone)> {
    let bytes = line.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'+' | b'.' | b'_' | b'$');
    let mut found = vec![];
    let mut at = 0;
    while at < bytes.len() {
        let start = at;
        let tone = match bytes[at] {
            _ if line.is_char_boundary(at) && variable(&line[at..]).is_some() => {
                at += variable(&line[at..]).unwrap_or(1);
                variable_tone(&line[start..at], known).unwrap_or(Tone::Orange)
            }
            quote @ (b'"' | b'\'' | b'`') if syntax == Syntax::JavaScript || (syntax == Syntax::Json && quote == b'"') => {
                at = end_of_string(line, at);
                let is_key = syntax == Syntax::Json && line[at..].trim_start().starts_with(':');
                let tone = if is_key { Tone::Blue } else { Tone::Green };
                add_string(line, start..at, tone, known, &mut found);
                continue;
            }
            b'/' if syntax == Syntax::JavaScript && bytes.get(at + 1) == Some(&b'/') => {
                at = bytes.len();
                Tone::Muted
            }
            first if syntax != Syntax::Plain && is_word(first) => {
                while at < bytes.len() && is_word(bytes[at]) {
                    at += 1;
                }
                match &line[start..at] {
                    word if KEYWORDS.contains(&word) => Tone::Purple,
                    word if word.trim_start_matches('-').starts_with(|c: char| c.is_ascii_digit()) => Tone::Orange,
                    _ => continue,
                }
            }
            _ => {
                at += 1;
                continue;
            }
        };
        found.push((start..at, tone));
    }
    found
}

/// Replaces the colors where `find` matches.
fn mark(line: &str, find: &str, found: Vec<(Range<usize>, Tone)>) -> Vec<(Range<usize>, Tone)> {
    if find.is_empty() {
        return found;
    }
    let lower = line.to_ascii_lowercase();
    let mut marked = vec![];
    let mut old = found.into_iter().peekable();
    for (start, _) in lower.match_indices(find) {
        let end = start + find.len();
        while let Some((range, tone)) = old.next_if(|(range, _)| range.start < start) {
            marked.push((range.start..range.end.min(start), tone));
            // The match is inside this part, so its rest comes after the match.
            if range.end > end {
                marked.push((start..end, Tone::Match));
                marked.push((end..range.end, tone));
            }
        }
        if marked.last().is_none_or(|(range, _)| range.end <= start) {
            marked.push((start..end, Tone::Match));
        }
        while old.next_if(|(range, _)| range.end <= end).is_some() {}
        if let Some((range, _)) = old.peek_mut() {
            range.start = range.start.max(end);
        }
    }
    marked.extend(old);
    marked
}

/// Length of the `{{variable}}` that `text` starts with.
fn variable(text: &str) -> Option<usize> {
    text.starts_with("{{").then(|| text.find("}}").map(|end| end + 2))?
}

/// The names of all `{{variables}}` in a text.
pub fn variables(text: &str) -> impl Iterator<Item = &str> {
    text.split("{{").skip(1).filter_map(|part| part.split_once("}}")).map(|(name, _)| name.trim())
}

/// Cuts a text into plain parts and `{{variables}}`, which take turns; plain parts can be empty.
pub fn split_variables(text: &str) -> impl Iterator<Item = &str> {
    text.split_inclusive("}}").flat_map(|part| {
        let start = part.rfind("{{").filter(|_| part.ends_with("}}")).unwrap_or(part.len());
        [&part[..start], &part[start..]]
    })
}

/// Orange for a text with variables, red when one has no value, nothing for other text.
pub fn variable_tone(text: &str, known: Option<&[String]>) -> Option<Tone> {
    let missing = |name: &str| !name.starts_with('$') && known.is_some_and(|known| !known.iter().any(|k| k == name));
    variables(text).map(|name| if missing(name) { Tone::Red } else { Tone::Orange }).max_by_key(|tone| *tone == Tone::Red)
}

fn end_of_string(line: &str, start: usize) -> usize {
    let bytes = line.as_bytes();
    let mut at = start + 1;
    while at < bytes.len() && bytes[at] != bytes[start] {
        at += if bytes[at] == b'\\' { 2 } else { 1 };
    }
    at = (at + 1).min(bytes.len());
    while !line.is_char_boundary(at) {
        at += 1;
    }
    at
}

/// Variables keep their own color inside strings.
fn add_string(
    line: &str,
    range: Range<usize>,
    tone: Tone,
    known: Option<&[String]>,
    found: &mut Vec<(Range<usize>, Tone)>,
) {
    let mut at = range.start;
    while let Some(start) = line[at..range.end].find("{{").map(|start| at + start) {
        let Some(len) = variable(&line[start..range.end]) else { break };
        let name = start..start + len;
        let color = variable_tone(&line[name.clone()], known).unwrap_or(tone);
        found.extend([(at..start, tone), (name, color)]);
        at = start + len;
    }
    found.push((at..range.end, tone));
}

// ---- response viewer ----

/// Longer lines are split when shown, because laying out one huge line is slow.
const MAX_LINE: usize = 10_000;
/// The editor needs about 9 KB for every line, so it only holds one page at a time.
const PAGE_LINES: usize = 1000;
const PAGE_BYTES: usize = 100_000;

#[derive(Default)]
pub struct BodyView {
    /// Indented copy, when the body is JSON.
    pretty: Option<Vec<u8>>,
    pub raw: bool,
    pub binary: bool,
    /// Where each line starts.
    lines: Vec<u32>,
    /// The first line of each page.
    pages: Vec<u32>,
    pub page: usize,
    pub find: String,
    /// Where `find` occurs in the text.
    found: Vec<u32>,
    at: usize,
    /// Only the visible response keeps its page loaded.
    pub content: Option<Content>,
}

impl BodyView {
    pub fn new(body: &[u8]) -> Self {
        let binary = body.iter().take(1024).any(|b| *b == 0);
        let pretty = if binary { None } else { pretty_json(body) };
        let mut view = Self { pretty, binary, ..Self::default() };
        if !binary {
            view.split(body);
        }
        view
    }

    pub fn is_json(&self) -> bool {
        self.pretty.is_some()
    }

    pub fn text<'a>(&'a self, body: &'a [u8]) -> &'a [u8] {
        self.pretty.as_deref().filter(|_| !self.raw).unwrap_or(body)
    }

    fn split(&mut self, body: &[u8]) {
        let text = self.text(body);
        let lines = split_lines(text);
        let mut pages = vec![0];
        for (line, start) in lines.iter().enumerate() {
            let first = *pages.last().unwrap_or(&0) as usize;
            if line - first >= PAGE_LINES || (*start - lines[first]) as usize >= PAGE_BYTES {
                pages.push(line as u32);
            }
        }
        (self.lines, self.pages, self.page, self.content) = (lines, pages, 0, None);
    }

    fn line<'a>(&'a self, body: &'a [u8], line: usize) -> Cow<'a, str> {
        let text = self.text(body);
        let end = self.lines.get(line + 1).map_or(text.len(), |end| *end as usize);
        let line = &text[self.lines[line] as usize..end];
        String::from_utf8_lossy(line.strip_suffix(b"\n").unwrap_or(line))
    }

    /// The lines on the current page, counted from 0.
    pub fn page_lines(&self) -> Range<usize> {
        let start = |page: usize| self.pages.get(page).map_or(self.lines.len(), |line| *line as usize);
        start(self.page)..start(self.page + 1)
    }

    pub fn total_lines(&self) -> usize {
        self.lines.len()
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Builds the visible page if needed.
    pub fn load(&mut self, body: &[u8]) {
        if self.content.is_none() && !self.binary {
            let page: Vec<Cow<str>> = self.page_lines().map(|line| self.line(body, line)).collect();
            self.content = Some(Content::with_text(&page.join("\n")));
            self.select_match(body);
        }
    }

    pub fn set_raw(&mut self, raw: bool, body: &[u8]) {
        self.raw = raw;
        self.split(body);
        self.search(self.find.clone(), body);
    }

    pub fn turn_page(&mut self, page: usize) {
        self.page = page.min(self.pages.len().saturating_sub(1));
        self.content = None;
    }

    /// Ignores the case of A–Z.
    pub fn search(&mut self, find: String, body: &[u8]) {
        self.found.clear();
        if !find.is_empty() {
            let text = self.text(body).to_ascii_lowercase();
            self.found = memchr::memmem::find_iter(&text, &find.to_ascii_lowercase()).map(|at| at as u32).collect();
        }
        (self.find, self.at) = (find, 0);
        self.show_match(body);
    }

    pub fn next_match(&mut self, body: &[u8]) {
        if !self.found.is_empty() {
            self.at = (self.at + 1) % self.found.len();
            self.show_match(body);
        }
    }

    /// "2 of 7", or nothing while not searching.
    pub fn match_count(&self) -> String {
        match (self.find.is_empty(), self.found.is_empty()) {
            (true, _) => String::new(),
            (_, true) => "No matches".into(),
            _ => format!("{} of {}", self.at + 1, self.found.len()),
        }
    }

    fn show_match(&mut self, body: &[u8]) {
        let Some(line) = self.found.get(self.at).map(|start| last_before(&self.lines, *start)) else { return };
        let page = last_before(&self.pages, line as u32);
        if page != self.page {
            self.turn_page(page);
        }
        self.load(body);
        self.select_match(body);
    }

    /// Selects the current match, which also scrolls to it.
    fn select_match(&mut self, body: &[u8]) {
        let Some(start) = self.found.get(self.at).copied() else { return };
        let (line, page) = (last_before(&self.lines, start), self.page_lines());
        if !page.contains(&line) {
            return;
        }
        let text = self.line(body, line);
        let position = |column: usize| Position { line: line - page.start, column: text.floor_char_boundary(column) };
        let start = (start - self.lines[line]) as usize;
        let cursor = Cursor { position: position(start + self.find.len()), selection: Some(position(start)) };
        if let Some(content) = &mut self.content {
            content.move_to(cursor);
        }
    }
}

/// Index of the last entry that is not after `value`.
fn last_before(sorted: &[u32], value: u32) -> usize {
    sorted.partition_point(|entry| *entry <= value).saturating_sub(1)
}

fn split_lines(text: &[u8]) -> Vec<u32> {
    let mut lines = vec![0];
    let mut start = 0;
    for (at, byte) in text.iter().enumerate() {
        let new_line = *byte == b'\n';
        // Only cut a long line where a UTF-8 character starts.
        if new_line || (at - start >= MAX_LINE && byte & 0xC0 != 0x80) {
            start = at + usize::from(new_line);
            lines.push(start as u32);
        }
    }
    lines.shrink_to_fit();
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_and_search() {
        let body = serde_json::to_vec(&(0..5000).map(|n| format!("Item {n}")).collect::<Vec<_>>()).unwrap();
        let mut view = BodyView::new(&body);
        assert_eq!((view.total_lines(), view.page_count()), (5002, 6));
        assert_eq!(view.line(&body, 1), "  \"Item 0\",");
        view.search("item 4321".into(), &body);
        assert_eq!((view.page, view.match_count().as_str()), (4, "1 of 1"));
        assert_eq!(view.content.as_ref().unwrap().selection().unwrap(), "Item 4321");
        view.set_raw(true, &body);
        assert_eq!(view.page_count(), 1);
    }

    #[test]
    fn long_lines_are_cut_between_characters() {
        let long = "é".repeat(MAX_LINE);
        let view = BodyView::new(long.as_bytes());
        let joined: String = (0..view.total_lines()).map(|at| view.line(long.as_bytes(), at).into_owned()).collect();
        assert_eq!((view.total_lines(), joined), (2, long));
    }

    #[test]
    fn colors_are_ordered_and_cut_between_characters() {
        let lines = [r#"{"a": [1, true, "x\"{{v}}"], "é": null}"#, r#""open"#, r#""end\"#, "\"\\é", "const é = `{{a}}é`; // é", "{{é", ""];
        for line in lines {
            for syntax in [Syntax::Plain, Syntax::Json, Syntax::JavaScript] {
                let mut last = 0;
                for (range, _) in colors(line, syntax, None) {
                    assert!(range.start >= last && line.get(range.clone()).is_some(), "{line} {range:?}");
                    last = range.end;
                }
            }
        }
        assert_eq!(colors(r#"{"a": {{v}}}"#, Syntax::Json, None), [(1..4, Tone::Blue), (6..11, Tone::Orange)]);
    }

    #[test]
    fn marks_matches_inside_and_across_colors() {
        let line = r#"{"name": "Name 12"}"#;
        let found = mark(line, "name", colors(line, Syntax::Json, None));
        let parts: Vec<_> = found.iter().map(|(range, tone)| (&line[range.clone()], *tone)).collect();
        let (blue, green, marked) = (Tone::Blue, Tone::Green, Tone::Match);
        assert_eq!(parts, [("\"", blue), ("name", marked), ("\"", blue), ("\"", green), ("Name", marked), (" 12\"", green)]);
        for find in ["e", "\": \"", "12", "{", "\"}", "a"] {
            let mut last = 0;
            for (range, _) in mark(line, find, colors(line, Syntax::Json, None)) {
                assert!(range.start >= last && range.end > range.start, "{find} {range:?}");
                last = range.end;
            }
            let count = mark(line, find, colors(line, Syntax::Json, None)).iter().filter(|(_, tone)| *tone == marked).count();
            assert_eq!(count, line.to_ascii_lowercase().matches(find).count(), "{find}");
        }
    }

    #[test]
    fn variables_without_a_value_are_red() {
        let known = ["base".to_string()];
        let line = "{{base}}/{{ id }}?t={{$guid}}";
        let tones: Vec<_> = colors(line, Syntax::Plain, Some(&known)).into_iter().map(|(_, tone)| tone).collect();
        assert_eq!(tones, [Tone::Orange, Tone::Red, Tone::Orange]);
        assert_eq!(variable_tone(line, Some(&known)), Some(Tone::Red));
        assert_eq!(variable_tone("{{base}}", Some(&known)), Some(Tone::Orange));
        assert_eq!(variable_tone("plain", Some(&known)), None);
    }

    #[test]
    fn splits_text_at_variables() {
        let split = |text| split_variables(text).collect::<Vec<_>>();
        assert_eq!(split("{{a}}/é?x={{ b }}&y"), ["", "{{a}}", "/é?x=", "{{ b }}", "&y", ""]);
        assert_eq!(split("a}}{{b"), ["a}}", "", "{{b", ""]);
        assert_eq!(split("{{a{{b}}"), ["{{a", "{{b}}"]);
    }

    #[test]
    fn undo_and_indent() {
        let mut editor = Editor::new("  a");
        editor.content.move_to(Cursor { position: Position { line: 0, column: 3 }, selection: None });
        assert!(editor.perform(Action::Edit(Edit::Enter)));
        editor.perform(Action::Edit(Edit::Insert('b')));
        assert_eq!(editor.content.text(), "  a\n  b");
        assert!(editor.undo(false));
        assert_eq!(editor.content.text(), "  a");
        assert!(editor.undo(true) && !editor.undo(true));
        assert_eq!(editor.content.text(), "  a\n  b");
    }
}
