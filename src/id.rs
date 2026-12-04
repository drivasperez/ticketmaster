//! Ticket names.
//!
//! A ticket's name is its folder's prefix and four letters from jj's
//! alphabet, such as `DCV-kqzv`, or just the letters in a folder whose
//! prefix is empty. The letters are drawn at random when the
//! ticket is made, so no two writers need to agree on a counter, and they
//! never change. Older names with numbers, such as `DCV-42`, are read the
//! same way; jj's alphabet has no digits, so the two can't be confused.

/// jj's change-ID alphabet: the sixteen letters from k to z.
pub const ALPHABET: &[u8; 16] = b"klmnopqrstuvwxyz";

/// How many letters a name has.
pub const LETTERS: usize = 4;

/// Draws a fresh random name part.
pub fn draw() -> String {
    (0..LETTERS)
        .map(|_| ALPHABET[fastrand::usize(..ALPHABET.len())] as char)
        .collect()
}

/// The name made of a prefix and a name part: `DCV-kqzv`, or `kqzv` when
/// the prefix is empty.
pub fn join(prefix: &str, part: &str) -> String {
    if prefix.is_empty() {
        part.to_owned()
    } else {
        format!("{prefix}-{part}")
    }
}

/// The part of a name after its prefix, matching the prefix in any case:
/// `DCV-kqzv` and `dcv-kqzv` give `kqzv`. Anything else, and every name
/// when the prefix is empty, is returned as is.
pub fn suffix<'a>(prefix: &str, name: &'a str) -> &'a str {
    let n = prefix.len();
    if n > 0
        && name.len() > n + 1
        && name.is_char_boundary(n)
        && name[..n].eq_ignore_ascii_case(prefix)
        && name.as_bytes()[n] == b'-'
    {
        &name[n + 1..]
    } else {
        name
    }
}

/// Whether a word, such as the first of a note's file name, is a ticket's
/// name: the prefix and something after it, or with an empty prefix, four
/// lowercase letters of jj's alphabet, as tk draws them, so that a title
/// such as `Post mortem` isn't taken for one.
pub fn is_name(prefix: &str, word: &str) -> bool {
    if prefix.is_empty() {
        word.len() == LETTERS && word.bytes().all(|b| ALPHABET.contains(&b))
    } else {
        suffix(prefix, word) != word
    }
}

/// Whether a name part is an older number, such as `42`.
pub fn is_number(part: &str) -> bool {
    !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())
}

/// How a typed name part matches a ticket's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Match {
    /// The whole part, such as `kqzv` for `kqzv`.
    Whole,
    /// The start of a lettered part, such as `kq` for `kqzv`.
    Prefix,
    None,
}

/// How `want` matches a ticket's name part `have`, both lowercased. A
/// lettered part matches any prefix of it; a numbered part matches only
/// whole, since `4` is a different number from `42`, not part of it.
pub fn matches(want: &str, have: &str) -> Match {
    if want == have {
        Match::Whole
    } else if !want.is_empty() && !is_number(want) && !is_number(have) && have.starts_with(want) {
        Match::Prefix
    } else {
        Match::None
    }
}

/// For each lowercased name part, how much of it names it alone: the
/// shortest prefix, at least one letter, that `matches` no other part. A
/// numbered part, or one no prefix singles out (a duplicate), gets its
/// whole length.
pub fn shortest_unique(parts: &[&str]) -> Vec<usize> {
    parts
        .iter()
        .enumerate()
        .map(|(i, part)| {
            let others: Vec<&str> = parts
                .iter()
                .enumerate()
                .filter(|&(j, _)| j != i)
                .map(|(_, p)| *p)
                .collect();
            unique_len(part, &others)
        })
        .collect()
}

/// How much of the lowercased name part `part` names it apart from
/// `others`: the shortest prefix, at least one letter, that `matches` none
/// of them. A numbered part, or one no prefix singles out, gets its whole
/// length.
pub fn unique_len(part: &str, others: &[&str]) -> usize {
    if is_number(part) {
        return part.len();
    }
    (1..part.len())
        .filter(|&n| part.is_char_boundary(n))
        .find(|&n| {
            let want = &part[..n];
            others
                .iter()
                .all(|other| matches(want, other) == Match::None)
        })
        .unwrap_or(part.len())
}

/// A sort key that puts `DCV-9` before `DCV-10`, and letter names after
/// numbered ones.
pub fn natural(name: &str) -> (String, u64, String) {
    let digits = name.len() - name.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let (head, tail) = name.split_at(name.len() - digits);
    match tail.parse() {
        Ok(n) => (head.to_owned(), n, String::new()),
        Err(_) => (head.to_owned(), u64::MAX, name.to_owned()),
    }
}

/// A title made safe for a file name and an Obsidian link: no characters
/// that are invalid in either, colons turned into dashes, runs of spaces
/// collapsed, and long titles cut at a word.
pub fn file_title(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars() {
        match c {
            ':' => out.push_str(" -"),
            '/' | '\\' => out.push('-'),
            '*' | '"' | '<' | '>' | '|' | '?' | '#' | '^' | '[' | ']' => {}
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    let mut out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    const MAX: usize = 100;
    if out.chars().count() > MAX {
        let cut: String = out.chars().take(MAX).collect();
        out = match cut.rfind(' ') {
            Some(i) if i > MAX / 2 => cut[..i].to_owned(),
            _ => cut,
        };
    }
    out.trim_matches(|c: char| c == '.' || c == ' ').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drawn_name_is_four_letters_of_jjs_alphabet() {
        for _ in 0..100 {
            let name = draw();
            assert_eq!(name.len(), LETTERS);
            assert!(name.bytes().all(|b| ALPHABET.contains(&b)), "{name}");
        }
    }

    #[test]
    fn the_suffix_follows_the_prefix_in_any_case() {
        assert_eq!(suffix("DCV", "DCV-kqzv"), "kqzv");
        assert_eq!(suffix("DCV", "dcv-42"), "42");
        assert_eq!(suffix("DCV", "kqzv"), "kqzv");
        assert_eq!(suffix("DCV", "DCV-"), "DCV-");
        assert_eq!(suffix("DCV", "DCVX-1"), "DCVX-1");
    }

    #[test]
    fn an_empty_prefix_leaves_names_as_they_are() {
        assert_eq!(join("DCV", "kqzv"), "DCV-kqzv");
        assert_eq!(join("", "kqzv"), "kqzv");
        assert_eq!(suffix("", "kqzv"), "kqzv");
        assert_eq!(suffix("", "-kqzv"), "-kqzv");
        assert_eq!(suffix("", "DCV-kqzv"), "DCV-kqzv");
    }

    #[test]
    fn a_name_is_the_prefix_and_more_or_bare_letters_without_one() {
        assert!(is_name("DCV", "DCV-kqzv"));
        assert!(is_name("DCV", "dcv-42"));
        assert!(!is_name("DCV", "kqzv"));
        assert!(!is_name("DCV", "Notes"));
        assert!(is_name("", "kqzv"));
        assert!(!is_name("", "Post"));
        assert!(!is_name("", "Note"));
        assert!(!is_name("", "kqz"));
        assert!(!is_name("", "42"));
    }

    #[test]
    fn a_prefix_matches_letters_but_not_numbers() {
        assert_eq!(matches("kqzv", "kqzv"), Match::Whole);
        assert_eq!(matches("kq", "kqzv"), Match::Prefix);
        assert_eq!(matches("kz", "kqzv"), Match::None);
        assert_eq!(matches("", "kqzv"), Match::None);
        assert_eq!(matches("42", "42"), Match::Whole);
        assert_eq!(matches("4", "42"), Match::None);
    }

    #[test]
    fn the_shortest_unique_prefix_goes_past_shared_letters() {
        assert_eq!(
            shortest_unique(&["kqzv", "kqzw", "kxyz", "lmno"]),
            [4, 4, 2, 1]
        );
        assert_eq!(shortest_unique(&["kqzv", "kqab"]), [3, 3]);
    }

    #[test]
    fn a_lone_ticket_needs_one_letter() {
        assert_eq!(shortest_unique(&["kqzv"]), [1]);
    }

    #[test]
    fn numbers_and_duplicates_need_their_whole_part() {
        assert_eq!(shortest_unique(&["42", "kqzv", "kqzv", "4"]), [2, 4, 4, 1]);
    }

    #[test]
    fn numbers_sort_naturally_and_before_letters() {
        let mut names = ["DCV-kqzv", "DCV-10", "DCV-9", "DCV-klmn"];
        names.sort_by_key(|n| natural(n));
        assert_eq!(names, ["DCV-9", "DCV-10", "DCV-klmn", "DCV-kqzv"]);
    }

    #[test]
    fn titles_are_made_safe_for_file_names() {
        assert_eq!(
            file_title("Fix: the [thing]/other?"),
            "Fix - the thing-other"
        );
        assert_eq!(file_title("  many   spaces\n"), "many spaces");
        assert_eq!(file_title("Ends with a dot."), "Ends with a dot");
        let long = "word ".repeat(40);
        assert!(file_title(&long).len() <= 100);
        assert!(file_title(&long).ends_with("word"));
    }
}
