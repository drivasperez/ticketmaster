//! Reading and editing a note's front matter without touching anything else
//! in the file.
//!
//! Front matter is the block between a `---` line at the very start and the
//! next `---` line. Only the shapes tickets use are understood: top-level
//! `key: value` scalars, and lists written either as indented `- item` lines
//! under `key:` or inline as `key: [a, b]`. Edits replace or insert whole
//! lines, so everything else (comments, other keys, the body) stays byte for
//! byte as it was, and Obsidian sees no churn.

/// A note split into its front matter and the rest.
struct Parts<'a> {
    /// The front matter's lines, without the `---` fences.
    front: &'a str,
    /// Where the front matter starts in the text (after the opening fence).
    start: usize,
}

fn parts(text: &str) -> Option<Parts<'_>> {
    let rest = text.strip_prefix("---\n")?;
    let start = 4;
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
    (!value.is_empty()).then(|| value.to_owned())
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
            .map(|s| unquote(s.trim()).to_owned())
            .filter(|s| !s.is_empty())
            .collect();
    }
    if !first.is_empty() {
        return vec![unquote(first).to_owned()];
    }
    lines
        .filter_map(|l| l.trim().strip_prefix("- "))
        .map(|s| unquote(s.trim()).to_owned())
        .collect()
}

fn unquote(value: &str) -> &str {
    for q in ['"', '\''] {
        if let Some(inner) = value.strip_prefix(q).and_then(|v| v.strip_suffix(q)) {
            return inner;
        }
    }
    value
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
        && !value.contains('\n');
    if plain {
        value.to_owned()
    } else {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

/// The text with `key` set to `value`, replacing its line (and any list
/// under it) or adding it at the end of the front matter. A note without
/// front matter gets some.
pub fn set_field(text: &str, key: &str, value: &str) -> String {
    replace_key(text, key, &format!("{key}: {}\n", quote(value)))
}

/// The text with `key` set to a block list of `items`.
pub fn set_list(text: &str, key: &str, items: &[String]) -> String {
    let mut lines = format!("{key}:\n");
    for item in items {
        lines.push_str(&format!("  - {}\n", quote(item)));
    }
    replace_key(text, key, &lines)
}

fn replace_key(text: &str, key: &str, lines: &str) -> String {
    let Some(p) = parts(text) else {
        return format!("---\n{lines}---\n{text}");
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
    let mut out = Vec::new();
    let mut fence: Option<&str> = None;
    for line in text.lines() {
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
        for (i, piece) in line.split('`').enumerate() {
            if i % 2 == 0 {
                out.extend(links_in(piece));
            }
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
/// alias or heading.
pub fn rewrite_links(text: &str, from: &str, to: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find("[[") {
        out.push_str(&rest[..open + 2]);
        rest = &rest[open + 2..];
        let Some(close) = rest.find("]]") else { break };
        let inner = &rest[..close];
        let split = inner.find(['|', '#']).unwrap_or(inner.len());
        if inner[..split].trim() == from {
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
}
