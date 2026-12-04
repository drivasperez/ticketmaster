//! Reading and editing a note's front matter without touching anything else
//! in the file.
//!
//! Front matter is the block between a `---` line at the very start and the
//! next `---` line. Only the shapes tickets use are understood: top-level
//! `key: value` scalars, and lists written either as indented `- item` lines
//! under `key:` or inline as `key: [a, b]`. Edits replace or insert whole
//! lines, so everything else (comments, other keys, the body) stays byte for
//! byte as it was, and Obsidian sees no churn. A note written with CRLF
//! line endings keeps them: the lines tk adds use the note's own ending.

use std::borrow::Cow;
use std::ops::Range;

/// A note split into its front matter and the rest.
struct Parts<'a> {
    /// The front matter's lines, without the `---` fences.
    front: &'a str,
    /// Where the front matter starts in the text (after the opening fence).
    start: usize,
}

/// The length of the opening `---` line, with its line ending, if the text
/// starts with one.
fn opening_fence(text: &str) -> Option<usize> {
    ["---\n", "---\r\n"]
        .into_iter()
        .find(|f| text.starts_with(f))
        .map(str::len)
}

fn parts(text: &str) -> Option<Parts<'_>> {
    let start = opening_fence(text)?;
    let rest = &text[start..];
    // The closing fence is a line of exactly `---`. An empty front matter
    // closes straight away.
    let end = if rest.starts_with("---") {
        0
    } else {
        rest.find("\n---")? + 1
    };
    Some(Parts {
        front: &rest[..end],
        start,
    })
}

/// Whether the note has front matter at all.
pub fn has_front(text: &str) -> bool {
    parts(text).is_some()
}

/// The text after the front matter's closing fence, or all of it when there
/// is no front matter.
pub fn body(text: &str) -> &str {
    let Some(p) = parts(text) else { return text };
    let fence = &text[p.start + p.front.len()..];
    fence.split_once('\n').map_or("", |(_, rest)| rest)
}

/// The line ending the note uses: CRLF if its first line ends so, else LF.
fn eol(text: &str) -> &'static str {
    match text.find('\n') {
        Some(i) if text[..i].ends_with('\r') => "\r\n",
        _ => "\n",
    }
}

/// `lines`, written with LF, with each line ending `eol` instead.
fn with_eol<'a>(lines: &'a str, eol: &str) -> Cow<'a, str> {
    if eol == "\n" {
        Cow::Borrowed(lines)
    } else {
        Cow::Owned(lines.replace('\n', eol))
    }
}

/// Whether the text ends in a blank line, with either line ending.
fn ends_blank(text: &str) -> bool {
    text.ends_with("\n\n") || text.ends_with("\n\r\n")
}

/// The lines of front matter belonging to `key`: its own line and any
/// indented list lines below it, as a byte range into `front`.
fn key_span(front: &str, key: &str) -> Option<(usize, usize)> {
    let mut offset = 0;
    let mut found: Option<usize> = None;
    for line in front.split_inclusive('\n') {
        let here = offset;
        offset += line.len();
        if let Some(start) = found {
            // A list under the key, indented or not.
            if line.starts_with([' ', '\t', '-']) {
                continue;
            }
            return Some((start, here));
        }
        if is_key_line(line, key) {
            found = Some(here);
        }
    }
    found.map(|start| (start, front.len()))
}

fn is_key_line(line: &str, key: &str) -> bool {
    line.strip_prefix(key)
        .is_some_and(|rest| rest.starts_with(':'))
}

/// A scalar field's value, unquoted. Empty values count as missing.
pub fn field(text: &str, key: &str) -> Option<String> {
    let p = parts(text)?;
    let (start, _) = key_span(p.front, key)?;
    let line = p.front[start..].lines().next()?;
    let value = line[key.len() + 1..].trim();
    let value = unquote(value);
    (!value.is_empty()).then(|| value.into_owned())
}

/// A list field's items, in either block or inline form.
pub fn list(text: &str, key: &str) -> Vec<String> {
    let Some(p) = parts(text) else { return vec![] };
    let Some((start, end)) = key_span(p.front, key) else {
        return vec![];
    };
    let block = &p.front[start..end];
    let mut lines = block.lines();
    let first = lines.next().unwrap_or("")[key.len() + 1..].trim();
    if let Some(inline) = first.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return inline
            .split(',')
            .map(|s| unquote(s.trim()).into_owned())
            .filter(|s| !s.is_empty())
            .collect();
    }
    if !first.is_empty() {
        return vec![unquote(first).into_owned()];
    }
    lines
        .filter_map(|l| l.trim().strip_prefix("- "))
        .map(|s| unquote(s.trim()).into_owned())
        .collect()
}

/// A YAML scalar's string: a double-quoted one with its escapes undone, a
/// single-quoted one with `''` read as `'`, and a plain one as it is.
fn unquote(value: &str) -> Cow<'_, str> {
    let quoted = |q: char| {
        (value.len() >= 2)
            .then(|| value.strip_prefix(q).and_then(|v| v.strip_suffix(q)))
            .flatten()
    };
    if let Some(inner) = quoted('"') {
        return if inner.contains('\\') {
            Cow::Owned(unescape(inner))
        } else {
            Cow::Borrowed(inner)
        };
    }
    if let Some(inner) = quoted('\'') {
        return if inner.contains("''") {
            Cow::Owned(inner.replace("''", "'"))
        } else {
            Cow::Borrowed(inner)
        };
    }
    Cow::Borrowed(value)
}

/// The escapes of a double-quoted YAML scalar undone. An escape tk doesn't
/// know is kept as written.
fn unescape(inner: &str) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some(e) = chars.next() else {
            out.push('\\');
            break;
        };
        let hex = |chars: &mut std::str::Chars, n: usize| {
            let digits: String = chars.clone().take(n).collect();
            let c = (digits.len() == n)
                .then(|| u32::from_str_radix(&digits, 16).ok())
                .flatten()
                .and_then(char::from_u32)?;
            chars.nth(n - 1);
            Some(c)
        };
        let known = match e {
            '\\' => Some('\\'),
            '"' => Some('"'),
            '/' => Some('/'),
            ' ' => Some(' '),
            't' => Some('\t'),
            'n' => Some('\n'),
            'r' => Some('\r'),
            '0' => Some('\0'),
            'x' => hex(&mut chars, 2),
            'u' => hex(&mut chars, 4),
            'U' => hex(&mut chars, 8),
            _ => None,
        };
        match known {
            Some(c) => out.push(c),
            None => {
                out.push('\\');
                out.push(e);
            }
        }
    }
    out
}

/// Why a value can't go in front matter, if it can't: tk writes each value
/// on one line, so a line break would start a new key.
pub fn check_value(value: &str) -> Result<(), String> {
    if value.contains(['\n', '\r']) {
        Err(format!(
            "{value:?} has a line break; front-matter values are one line"
        ))
    } else {
        Ok(())
    }
}

/// A scalar written so YAML reads it back as the same string.
pub fn quote(value: &str) -> String {
    let plain = !value.is_empty()
        && !value.starts_with([
            '-', '?', ':', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"', '%', '@',
            '`', ',', ' ',
        ])
        && !value.ends_with(' ')
        && !value.contains(": ")
        && !value.contains(" #")
        && !value.contains(['\n', '\r', '\t']);
    if plain {
        value.to_owned()
    } else {
        // Callers refuse line breaks (see `check_value`), but escaping them
        // too means a stray one can never start a new key.
        let escaped = value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
            .replace('\t', "\\t");
        format!("\"{escaped}\"")
    }
}

/// The text with `key` set to `value`, replacing its line (and any list
/// under it) or adding it at the end of the front matter. A note without
/// front matter gets some.
pub fn set_field(text: &str, key: &str, value: &str) -> String {
    replace_key(text, key, &format!("{key}: {}\n", quote(value)))
}

/// The text with `key` set to a block list of `items`, or to `[]` when
/// there are none.
pub fn set_list(text: &str, key: &str, items: &[String]) -> String {
    if items.is_empty() {
        return replace_key(text, key, &format!("{key}: []\n"));
    }
    let mut lines = format!("{key}:\n");
    for item in items {
        lines.push_str(&format!("  - {}\n", quote(item)));
    }
    replace_key(text, key, &lines)
}

/// The text without `key`'s line (and any list under it). Everything else
/// stays as it was; a note without the key comes back unchanged.
pub fn remove_field(text: &str, key: &str) -> String {
    let Some(p) = parts(text) else {
        return text.to_owned();
    };
    match key_span(p.front, key) {
        Some((start, end)) => format!("{}{}", &text[..p.start + start], &text[p.start + end..]),
        None => text.to_owned(),
    }
}

fn replace_key(text: &str, key: &str, lines: &str) -> String {
    let nl = eol(text);
    let lines = with_eol(lines, nl);
    let Some(p) = parts(text) else {
        return format!("---{nl}{lines}---{nl}{text}");
    };
    let at = |i: usize| p.start + i;
    match key_span(p.front, key) {
        Some((start, end)) => format!("{}{lines}{}", &text[..at(start)], &text[at(end)..]),
        None => {
            let end = at(p.front.len());
            format!("{}{lines}{}", &text[..end], &text[end..])
        }
    }
}

/// The `[[target]]` links in a note, with any `|alias` or `#heading` taken
/// off, so each is the name of the note it points at. Links inside fenced
/// code blocks and `code spans` are examples, not links, and are left out.
pub fn links(text: &str) -> Vec<&str> {
    prose(text)
        .into_iter()
        .flat_map(|r| links_in(&text[r]))
        .collect()
}

/// The byte ranges of the text outside fenced code blocks and `code spans`,
/// where a `[[link]]` is a link rather than an example of one.
fn prose(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut fence: Option<&str> = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let here = offset;
        offset += line.len();
        let trimmed = line.trim_start();
        if let Some(f) = fence {
            if trimmed.starts_with(f) {
                fence = None;
            }
            continue;
        }
        if let Some(f) = ["```", "~~~"].into_iter().find(|f| trimmed.starts_with(f)) {
            fence = Some(f);
            continue;
        }
        // Outside code spans: the even-numbered pieces between backticks.
        let mut at = here;
        for (i, piece) in line.split('`').enumerate() {
            if i % 2 == 0 {
                out.push(at..at + piece.len());
            }
            at += piece.len() + 1;
        }
    }
    out
}

fn links_in(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find("[[") {
        rest = &rest[open + 2..];
        let Some(close) = rest.find("]]") else { break };
        let inner = &rest[..close];
        let target = inner.split(['|', '#']).next().unwrap_or("").trim();
        if !target.is_empty() {
            out.push(target);
        }
        rest = &rest[close + 2..];
    }
    out
}

/// The text with every link to `from` pointing at `to` instead, keeping any
/// alias or heading. As in Obsidian, `from` matches in any case. Links in
/// code, which `links` leaves out, stay as they are.
pub fn rewrite_links(text: &str, from: &str, to: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for r in prose(text) {
        out.push_str(&text[last..r.start]);
        out.push_str(&rewrite_links_in(&text[r.clone()], from, to));
        last = r.end;
    }
    out.push_str(&text[last..]);
    out
}

fn rewrite_links_in(text: &str, from: &str, to: &str) -> String {
    let from = from.to_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find("[[") {
        out.push_str(&rest[..open + 2]);
        rest = &rest[open + 2..];
        let Some(close) = rest.find("]]") else { break };
        let inner = &rest[..close];
        let split = inner.find(['|', '#']).unwrap_or(inner.len());
        if inner[..split].trim().to_lowercase() == from {
            out.push_str(to);
            out.push_str(&inner[split..]);
        } else {
            out.push_str(inner);
        }
        rest = &rest[close..];
    }
    out.push_str(rest);
    out
}

/// The heading of the section notes are kept under.
pub const NOTES: &str = "## Notes";

/// One note as a list item: `- 2026-12-04 15:20Z claude-2: text`. Further
/// lines of a long note are indented so they stay in the item.
pub fn note_entry(stamp: &str, author: &str, text: &str) -> String {
    let mut lines = text.trim().lines();
    let first = lines.next().unwrap_or("");
    let mut entry = format!("- {stamp} {}: {first}\n", author.trim());
    for line in lines {
        let line = line.trim_end();
        if line.is_empty() {
            entry.push('\n');
        } else {
            entry.push_str(&format!("  {line}\n"));
        }
    }
    entry
}

/// The body's lines outside front matter and fenced code blocks, each with
/// its byte offset in the text.
fn body_lines(text: &str) -> Vec<(usize, &str)> {
    let mut offset = 0;
    let mut lines = text.split_inclusive('\n').peekable();
    if opening_fence(text).is_some() {
        // Skip the opening fence, the front matter and the closing fence.
        offset += lines.next().map_or(0, str::len);
        for line in lines.by_ref() {
            offset += line.len();
            if line.trim_end() == "---" {
                break;
            }
        }
    }
    let mut out = Vec::new();
    let mut fence: Option<&str> = None;
    for line in lines {
        let here = offset;
        offset += line.len();
        let trimmed = line.trim_start();
        if let Some(f) = fence {
            if trimmed.starts_with(f) {
                fence = None;
            }
            continue;
        }
        if let Some(f) = ["```", "~~~"].into_iter().find(|f| trimmed.starts_with(f)) {
            fence = Some(f);
            continue;
        }
        out.push((here, line));
    }
    out
}

/// How deep a heading line is (`## X` is 2), or None for other lines.
fn heading_level(line: &str) -> Option<usize> {
    let hashes = line.chars().take_while(|&c| c == '#').count();
    (hashes > 0 && line[hashes..].starts_with([' ', '\n', '\r'])).then_some(hashes)
}

/// The last item under `## Notes`, without its `- `, such as
/// `2026-12-04 15:20 claude-2: Found it.` Only its first line is given.
pub fn last_note(text: &str) -> Option<String> {
    let lines = body_lines(text);
    let i = lines.iter().position(|(_, l)| l.trim_end() == NOTES)?;
    lines[i + 1..]
        .iter()
        .map(|(_, l)| *l)
        .take_while(|l| heading_level(l).is_none_or(|level| level > 2))
        .filter_map(|l| l.strip_prefix("- "))
        .last()
        .map(|l| l.trim_end().to_owned())
}

/// The text with `entry` added as the last item under `## Notes`. Without
/// that section, one is made just above the `footer` heading (such as
/// `## Related`), or at the end if there's no footer. Nothing else in the
/// text changes.
pub fn add_note(text: &str, entry: &str, footer: &str) -> String {
    let nl = eol(text);
    let entry = with_eol(entry, nl);
    let lines = body_lines(text);
    let notes = lines.iter().position(|(_, l)| l.trim_end() == NOTES);
    if let Some(i) = notes {
        // The section runs to the next heading at its level or above. The
        // entry goes after its last line that isn't blank.
        let mut at = lines[i].0 + lines[i].1.len();
        for (offset, line) in &lines[i + 1..] {
            if heading_level(line).is_some_and(|l| l <= 2) {
                break;
            }
            if !line.trim().is_empty() {
                at = offset + line.len();
            }
        }
        let (before, after) = text.split_at(at);
        let gap = if at == lines[i].0 + lines[i].1.len() {
            nl
        } else {
            ""
        };
        let newline = if before.ends_with('\n') { "" } else { nl };
        return format!("{before}{newline}{gap}{entry}{after}");
    }
    let section = format!("{NOTES}{nl}{nl}{entry}");
    let footer = footer.trim();
    let at = lines
        .iter()
        .find(|(_, l)| !footer.is_empty() && l.trim_end() == footer)
        .map(|(offset, _)| *offset);
    match at {
        Some(at) => {
            let (before, after) = text.split_at(at);
            let gap = if ends_blank(before) || before.trim().is_empty() {
                ""
            } else {
                nl
            };
            format!("{before}{gap}{section}{nl}{after}")
        }
        None => {
            let gap = if text.is_empty() || ends_blank(text) {
                ""
            } else if text.ends_with('\n') {
                nl
            } else {
                &format!("{nl}{nl}")
            };
            format!("{text}{gap}{section}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTE: &str = "---\nid: DCV-16\nstatus: done\nkind: feature\nthreads: t12, t16\ntags:\n  - dcv/ticket\n  - ai-written\n---\nAgents thank each other.\n\n## Related\n\n- [[dcv]]\n";

    #[test]
    fn reads_scalars_and_lists() {
        assert_eq!(field(NOTE, "id").as_deref(), Some("DCV-16"));
        assert_eq!(field(NOTE, "threads").as_deref(), Some("t12, t16"));
        assert_eq!(field(NOTE, "missing"), None);
        assert_eq!(list(NOTE, "tags"), ["dcv/ticket", "ai-written"]);
        assert_eq!(list("---\ntags: [a, \"b c\"]\n---\n", "tags"), ["a", "b c"]);
        assert_eq!(
            field("---\nid: \"X-1\"\n---\n", "id").as_deref(),
            Some("X-1")
        );
        // An empty value is missing, and so is a key that only starts the same.
        assert_eq!(field("---\nid:\nidx: 3\n---\n", "id"), None);
        assert_eq!(field("No front matter\n", "id"), None);
    }

    #[test]
    fn setting_a_field_changes_only_its_line() {
        let done = set_field(NOTE, "status", "todo");
        assert_eq!(done, NOTE.replace("status: done", "status: todo"));
        // A new key goes at the end of the front matter.
        let added = set_field(NOTE, "created", "2026-12-03T10:00:00Z");
        assert!(added.contains("  - ai-written\ncreated: 2026-12-03T10:00:00Z\n---\nAgents"));
        // A note with no front matter gets some, and keeps its text.
        assert_eq!(
            set_field("Text\n", "id", "X-1"),
            "---\nid: X-1\n---\nText\n"
        );
    }

    #[test]
    fn setting_a_list_replaces_its_items() {
        let tags = set_list(NOTE, "tags", &["one".into()]);
        assert!(tags.contains("tags:\n  - one\n---\n"));
        assert!(!tags.contains("ai-written"));
        assert_eq!(list(&tags, "tags"), ["one"]);
        // Replacing a scalar that sits above a list leaves the list alone.
        let kind = set_field(NOTE, "kind", "bug");
        assert_eq!(list(&kind, "tags"), ["dcv/ticket", "ai-written"]);
    }

    #[test]
    fn values_that_yaml_would_misread_are_quoted() {
        assert_eq!(quote("todo"), "todo");
        assert_eq!(quote("a: b"), "\"a: b\"");
        assert_eq!(quote("- x"), "\"- x\"");
        assert_eq!(quote("say \"hi\": now"), "\"say \\\"hi\\\": now\"");
        let text = set_field(NOTE, "title", "Fix: the thing");
        assert_eq!(field(&text, "title").as_deref(), Some("Fix: the thing"));
    }

    #[test]
    fn finds_and_rewrites_links() {
        let text = "See [[DCV-42 Export]] and [[DCV-42 Export|the export]], [[dcv#Tickets]].";
        assert_eq!(links(text), ["DCV-42 Export", "DCV-42 Export", "dcv"]);
        assert_eq!(
            rewrite_links(text, "DCV-42 Export", "DCV-kqzv Export"),
            "See [[DCV-kqzv Export]] and [[DCV-kqzv Export|the export]], [[dcv#Tickets]]."
        );
    }

    #[test]
    fn links_in_code_are_examples_not_links() {
        let text = "Real [[A]].\n\n```yaml\nblocked_by: \"[[B]]\"\n```\n\nInline `[[C]]` and [[D]].\n~~~\n[[E]]\n~~~\n";
        assert_eq!(links(text), ["A", "D"]);
        // Front matter links are real.
        assert_eq!(links("---\nparent: \"[[P]]\"\n---\nBody\n"), ["P"]);
    }

    #[test]
    fn an_empty_front_matter_is_still_front_matter() {
        assert!(has_front("---\n---\nText\n"));
        assert_eq!(
            set_field("---\n---\nText\n", "id", "X-1"),
            "---\nid: X-1\n---\nText\n"
        );
    }
    const TICKET: &str = "---\nid: TM-zust\nstatus: doing\n---\nWhat we want.\n\n```markdown\n## Notes\n\n## Related\n```\n\n## Related\n\n- [[ticketmaster]]\n";

    #[test]
    fn a_note_entry_names_its_time_and_author() {
        assert_eq!(
            note_entry("2026-12-04 15:20Z", "claude-2", "  Reproduced it.\n"),
            "- 2026-12-04 15:20Z claude-2: Reproduced it.\n"
        );
        // Later lines stay inside the list item.
        assert_eq!(
            note_entry("T", "a", "One.\n\nTwo.\n"),
            "- T a: One.\n\n  Two.\n"
        );
    }

    #[test]
    fn the_first_note_makes_the_section_above_related() {
        let one = add_note(TICKET, "- one\n", "## Related");
        // The headings inside the code block are prose, not sections.
        assert_eq!(
            one,
            TICKET.replace(
                "```\n\n## Related",
                "```\n\n## Notes\n\n- one\n\n## Related"
            )
        );
    }

    #[test]
    fn later_notes_append_in_order() {
        let one = add_note(TICKET, "- one\n", "## Related");
        let two = add_note(&one, "- two\n", "## Related");
        assert!(two.contains("## Notes\n\n- one\n- two\n\n## Related\n\n- [[ticketmaster]]\n"));
        // A section with an empty line before Related, and one at the end.
        let end = "Text.\n\n## Notes\n\n- one\n";
        assert_eq!(
            add_note(end, "- two\n", "## Related"),
            "Text.\n\n## Notes\n\n- one\n- two\n"
        );
        let bare = "Text.\n\n## Notes\n";
        assert_eq!(
            add_note(bare, "- one\n", ""),
            "Text.\n\n## Notes\n\n- one\n"
        );
        let unterminated = "## Notes\n\n- one";
        assert_eq!(
            add_note(unterminated, "- two\n", ""),
            "## Notes\n\n- one\n- two\n"
        );
    }

    #[test]
    fn a_ticket_with_no_footer_gets_the_section_at_the_end() {
        let text = "---\nid: X-1\n---\nJust prose.\n";
        assert_eq!(
            add_note(text, "- one\n", "## Related"),
            "---\nid: X-1\n---\nJust prose.\n\n## Notes\n\n- one\n"
        );
        assert_eq!(
            add_note("Prose", "- one\n", ""),
            "Prose\n\n## Notes\n\n- one\n"
        );
        assert_eq!(
            add_note("---\nid: X-1\n---\n", "- one\n", "## Related"),
            "---\nid: X-1\n---\n\n## Notes\n\n- one\n"
        );
    }

    #[test]
    fn a_note_leaves_the_rest_of_the_text_alone() {
        let text = "---\nid: X-1\n---\nProse  with odd   spacing\r\n\n## Related\n\n- [[a]]\n\n## Later\n\ntail";
        let noted = add_note(text, "- one\n", "## Related");
        let section = "## Notes\n\n- one\n\n";
        let at = text.find("## Related").unwrap();
        assert_eq!(noted, format!("{}{section}{}", &text[..at], &text[at..]));
        // A Notes section in the front matter's place is not the section.
        let front = "---\nsummary: x\n---\nBody\n";
        assert!(add_note(front, "- one\n", "").ends_with("Body\n\n## Notes\n\n- one\n"));
    }

    #[test]
    fn removing_a_field_takes_only_its_lines() {
        let gone = remove_field(NOTE, "tags");
        assert_eq!(
            gone,
            NOTE.replace("tags:\n  - dcv/ticket\n  - ai-written\n", "")
        );
        assert_eq!(
            remove_field(NOTE, "status"),
            NOTE.replace("status: done\n", "")
        );
        assert_eq!(remove_field(NOTE, "missing"), NOTE);
        assert_eq!(remove_field("No front\n", "id"), "No front\n");
    }

    #[test]
    fn the_last_note_is_the_last_item_in_the_section() {
        let one = add_note(TICKET, "- 2026-12-04 15:20 a: One.\n", "## Related");
        let two = add_note(
            &one,
            "- 2026-12-04 15:25 b: Two.\n\n  More.\n",
            "## Related",
        );
        assert_eq!(last_note(&two).as_deref(), Some("2026-12-04 15:25 b: Two."));
        // The list under Related isn't a note, and nor is a code example.
        assert_eq!(last_note(TICKET), None);
    }

    #[test]
    fn quoted_values_read_back_as_written() {
        // Regression: escapes were written but never undone.
        let title = "say \"hi\": now";
        let text = set_field(NOTE, "title", title);
        assert!(text.contains("title: \"say \\\"hi\\\": now\"\n"));
        assert_eq!(field(&text, "title").as_deref(), Some(title));
        let path = r"C:\dir: x";
        assert_eq!(
            field(&set_field(NOTE, "path", path), "path").as_deref(),
            Some(path)
        );
        // Hand-written YAML: escapes in double quotes, '' in single quotes.
        assert_eq!(
            field("---\na: \"tab\\there \\u00e9 \\q\"\n---\n", "a").as_deref(),
            Some("tab\there é \\q")
        );
        assert_eq!(
            field("---\na: 'it''s'\n---\n", "a").as_deref(),
            Some("it's")
        );
        assert_eq!(field("---\na: \"\n---\n", "a").as_deref(), Some("\""));
    }

    #[test]
    fn rewriting_a_list_does_not_add_escapes() {
        // Regression: each rewrite added a layer of backslashes.
        let items = vec!["a \"b\": c".to_owned(), "- d".to_owned()];
        let once = set_list(NOTE, "tags", &items);
        let twice = set_list(&once, "tags", &list(&once, "tags"));
        assert_eq!(once, twice);
        assert_eq!(list(&twice, "tags"), items);
    }

    #[test]
    fn a_line_break_never_starts_a_new_key() {
        assert!(check_value("one\ntwo").is_err());
        assert!(check_value("one\r").is_err());
        assert!(check_value("one two").is_ok());
        // Even if a caller doesn't check, the break is escaped.
        let text = set_field(NOTE, "title", "one\ntwo: x");
        assert_eq!(field(&text, "two"), None);
        assert_eq!(field(&text, "title").as_deref(), Some("one\ntwo: x"));
    }

    #[test]
    fn rewriting_links_leaves_code_alone_and_ignores_case() {
        // Regression: links in code were rewritten, and case had to match.
        let text = "[[a-1 x]] and `[[A-1 X]]`\n```\n[[A-1 X]]\n```\n[[A-1 X|alias]] [[b]]\n";
        assert_eq!(
            rewrite_links(text, "A-1 X", "A-2 X"),
            "[[A-2 X]] and `[[A-1 X]]`\n```\n[[A-1 X]]\n```\n[[A-2 X|alias]] [[b]]\n"
        );
    }

    const CRLF: &str = "---\r\nid: X-1\r\nstatus: todo\r\ntags:\r\n  - a\r\n---\r\nBody.\r\n\r\n## Related\r\n\r\n- [[x]]\r\n";

    #[test]
    fn crlf_notes_have_front_matter_and_keep_their_endings() {
        // Regression: `---\r\n` wasn't seen as front matter at all.
        assert!(has_front(CRLF));
        assert_eq!(field(CRLF, "id").as_deref(), Some("X-1"));
        assert_eq!(list(CRLF, "tags"), ["a"]);
        assert_eq!(body(CRLF), "Body.\r\n\r\n## Related\r\n\r\n- [[x]]\r\n");
        assert_eq!(
            set_field(CRLF, "status", "doing"),
            CRLF.replace("status: todo", "status: doing")
        );
        assert_eq!(
            set_field(CRLF, "kind", "bug"),
            CRLF.replace("  - a\r\n---", "  - a\r\nkind: bug\r\n---")
        );
        assert_eq!(
            set_list(CRLF, "tags", &["b".into()]),
            CRLF.replace("  - a\r\n", "  - b\r\n")
        );
        assert_eq!(
            remove_field(CRLF, "status"),
            CRLF.replace("status: todo\r\n", "")
        );
        assert_eq!(
            set_field("Text\r\n", "id", "X-1"),
            "---\r\nid: X-1\r\n---\r\nText\r\n"
        );
        let one = add_note(CRLF, "- one\n", "## Related");
        assert_eq!(
            one,
            CRLF.replace("## Related", "## Notes\r\n\r\n- one\r\n\r\n## Related")
        );
        let two = add_note(&one, "- two\n", "## Related");
        assert!(two.contains("- one\r\n- two\r\n\r\n## Related"));
        assert_eq!(last_note(&two).as_deref(), Some("two"));
    }

    #[test]
    fn the_body_is_what_follows_the_front_matter() {
        assert_eq!(
            body(NOTE),
            "Agents thank each other.\n\n## Related\n\n- [[dcv]]\n"
        );
        assert_eq!(body("---\n---\nText\n"), "Text\n");
        assert_eq!(body("No front\n"), "No front\n");
    }
}
