//! Pick the new commands out of a stretch of bash history.
//!
//! The bash hook sends the entry it saw last, then the tail of `history` with
//! `HISTTIMEFORMAT` set to `SEP`. That puts one `SEP` between an entry's
//! number and its text, which is what tells the next entry from the next line
//! of a multiline command. An entry without a time has `??` there instead.

const SEP: u8 = 0x1e;

#[derive(Debug, PartialEq)]
struct Entry<'a> {
    num: u64,
    /// Empty for an entry that was edited and left, because that never ran.
    text: &'a [u8],
}

/// The commands that ran since the hook last looked, oldest first. `max` is how
/// many ran, by bash's own count.
///
/// Skips a command that starts with a space, the shell convention for keeping
/// it out of history, and one that is not UTF-8, which the db cannot hold.
pub fn new_commands(input: &[u8], max: usize) -> Vec<String> {
    // The last seen entry is an empty line when history was empty.
    let (last, entries) = match input.strip_prefix(b"\n") {
        Some(rest) => (None, parse(rest)),
        None => {
            let mut entries = parse(input).into_iter();
            (entries.next(), entries.collect())
        }
    };
    let new = &entries[first_new(last.as_ref(), &entries)..];
    new[first_run(new, max)..]
        .iter()
        .filter_map(|entry| std::str::from_utf8(entry.text).ok())
        .filter(|cmd| !cmd.starts_with(' ') && !cmd.trim().is_empty())
        .map(|cmd| crate::db::trim(cmd).to_string())
        .collect()
}

/// Index of the first entry after `last`.
fn first_new(last: Option<&Entry>, entries: &[Entry]) -> usize {
    let (Some(last), Some(first)) = (last, entries.first()) else {
        return 0;
    };
    let is_last = |entry: &Entry| entry.num == last.num && [last.text, b""].contains(&entry.text);
    if let Some(i) = entries.iter().position(is_last) {
        return i + 1;
    }
    // A paste longer than HISTSIZE pushed `last` out.
    if first.num > last.num {
        return 0;
    }
    // Bash renumbers entries when erasedups drops one or the list is
    // reloaded. If the text is gone too, only the newest is sure to be new.
    let newest = entries.len() - 1;
    entries[..newest]
        .iter()
        .rposition(|entry| entry.text == last.text)
        .map_or(newest, |i| i + 1)
}

/// Index of the oldest of the `max` newest entries. Bash does not count a
/// comment or a blank line, so neither does this.
fn first_run(new: &[Entry], max: usize) -> usize {
    let mut left = max.max(1);
    for (i, entry) in new.iter().enumerate().rev() {
        let text = entry.text.trim_ascii_start();
        if text.is_empty() || text.starts_with(b"#") {
            continue;
        }
        if left == 0 {
            return i + 1;
        }
        left -= 1;
    }
    0
}

fn parse(input: &[u8]) -> Vec<Entry<'_>> {
    let mut out: Vec<Entry> = Vec::new();
    // The entry being read, with where its text starts.
    let mut open: Option<(u64, bool, usize)> = None;
    let entry = |(num, edited, start): (u64, bool, usize), end| Entry {
        num,
        text: if edited {
            b""
        } else {
            trim_newlines(&input[start..end])
        },
    };
    for at in 0..input.len() {
        let sep = match &input[at..] {
            [SEP, ..] => 1,
            [b'?', b'?', ..] => 2,
            _ => continue,
        };
        let line = input[..at]
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |i| i + 1);
        // A separator inside a command has no number in front of it.
        let Some((num, edited)) = number(&input[line..at]) else {
            continue;
        };
        out.extend(open.map(|open| entry(open, line)));
        open = Some((num, edited, at + sep));
    }
    out.extend(open.map(|open| entry(open, input.len())));
    out
}

/// A heredoc ends in a newline of its own, which the hook's `$(...)` drops from
/// the last seen entry.
fn trim_newlines(text: &[u8]) -> &[u8] {
    let end = text.iter().rposition(|b| *b != b'\n').map_or(0, |i| i + 1);
    &text[..end]
}

/// The number in `  501  `, or in `  501* ` for an edited entry, and whether it
/// was edited.
fn number(head: &[u8]) -> Option<(u64, bool)> {
    let head = std::str::from_utf8(head).ok()?;
    let edited = head.ends_with("* ");
    let digits = head.strip_suffix(if edited { "* " } else { "  " })?;
    Some((digits.trim_start_matches(' ').parse().ok()?, edited))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(num: u64, text: &str) -> String {
        format!("{num:5}  \x1e{text}\n")
    }

    // `last` first, then the history tail, as the hook sends them.
    fn new(last: Option<(u64, &str)>, tail: &[(u64, &str)]) -> Vec<String> {
        let mut input = last.map_or("\n".into(), |(num, text)| entry(num, text));
        for (num, text) in tail {
            input += &entry(*num, text);
        }
        new_commands(input.as_bytes(), 99)
    }

    #[test]
    fn everything_after_the_last_seen_entry_is_new() {
        let tail = [(7, "ls"), (8, "make"), (9, "ls")];
        assert_eq!(new(Some((7, "ls")), &tail), ["make", "ls"]);
        assert_eq!(new(Some((8, "make")), &tail), ["ls"]);
        assert_eq!(new(None, &tail), ["ls", "make", "ls"]);
    }

    // The second line of the heredoc looks like an entry of its own.
    #[test]
    fn a_multiline_command_stays_whole() {
        let text = "cat <<X\n    9  ls\nX";
        assert_eq!(
            new(Some((7, "a")), &[(7, "a"), (8, text), (9, "b\x1ec")]),
            [text, "b\x1ec"]
        );
    }

    // erasedups dropped the old `ls`, so `make` moved from 3 to 2.
    #[test]
    fn renumbered_entries_are_found_by_text() {
        let tail = [(1, "cd"), (2, "make"), (3, "ls")];
        assert_eq!(new(Some((3, "make")), &tail), ["ls"]);
        // The nearest one, when the text is there twice.
        let tail = [(1, "make"), (2, "old"), (3, "make"), (4, "ls"), (5, "cd")];
        assert_eq!(new(Some((5, "make")), &tail), ["ls", "cd"]);
    }

    #[test]
    fn an_unknown_last_entry_leaves_only_the_newest() {
        let tail = [(1, "cd"), (2, "ls")];
        assert_eq!(new(Some((5, "gone")), &tail), ["ls"]);
    }

    #[test]
    fn a_paste_longer_than_the_history_list_is_all_new() {
        assert_eq!(new(Some((5, "a")), &[(8, "b"), (9, "c")]), ["b", "c"]);
    }

    #[test]
    fn hidden_blank_and_undecodable_commands_are_skipped() {
        assert_eq!(new(None, &[(1, " secret"), (2, ""), (3, "ls ")]), ["ls"]);
        assert_eq!(
            new_commands(b"\n    1  \x1ecat \xff\n    2  \x1els\n", 99),
            ["ls"]
        );
        assert!(new_commands(b"", 1).is_empty());
        assert!(new_commands(b"\n", 1).is_empty());
    }

    #[test]
    fn an_escaped_trailing_space_is_kept() {
        assert_eq!(new(None, &[(1, "cut -d\\ ")]), ["cut -d\\ "]);
    }

    #[test]
    fn no_more_entries_than_commands_that_ran() {
        let input = b"\n    1  \x1eold\n    2  \x1els\n    3  \x1e# note\n    4  \x1ecd\n";
        assert_eq!(new_commands(input, 2), ["ls", "# note", "cd"]);
        assert_eq!(new_commands(input, 1), ["# note", "cd"]);
        // A syntax error is an entry and runs nothing.
        assert_eq!(new_commands(input, 0), ["# note", "cd"]);
        let input = b"\n    1  \x1eold\n    2  \x1els\n    3  \x1e\t\n    4  \x1ecd\n";
        assert_eq!(new_commands(input, 2), ["ls", "cd"]);
    }

    #[test]
    fn an_edited_entry_did_not_run() {
        let input =
            b"    2  \x1els\n    1  \x1els -l\n    2* \x1els -l\n    3  \x1ecd\n    4  \x1emake\n";
        assert_eq!(new_commands(input, 99), ["cd", "make"]);
    }

    #[test]
    fn an_entry_without_a_time_counts() {
        let input = b"    1  ??a\n    1  ??a\n    2  \x1els ??\n    3  ??make\n";
        assert_eq!(new_commands(input, 99), ["ls ??", "make"]);
    }
}
