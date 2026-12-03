//! Ticket names.
//!
//! A ticket's name is its folder's prefix and four letters from jj's
//! alphabet, such as `DCV-kqzv`. The letters are drawn at random when the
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

/// The part of a name after its prefix, matching the prefix in any case:
/// `DCV-kqzv` and `dcv-kqzv` give `kqzv`. Anything else is returned as is.
pub fn suffix<'a>(prefix: &str, name: &'a str) -> &'a str {
    let n = prefix.len();
    if name.len() > n + 1
        && name.is_char_boundary(n)
        && name[..n].eq_ignore_ascii_case(prefix)
        && name.as_bytes()[n] == b'-'
    {
        &name[n + 1..]
    } else {
        name
    }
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
