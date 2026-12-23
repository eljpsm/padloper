//! Pick the new commands out of a stretch of bash history.
//!
//! The bash hook sends the entry it saw last, then the tail of `history` with
//! `HISTTIMEFORMAT` set to `SEP`. That puts one `SEP` between an entry's
//! number and its text, which is what tells the next entry from the next line
//! of a multiline command.

const SEP: u8 = 0x1e;

#[derive(Debug, PartialEq)]
struct Entry<'a> {
    num: u64,
    text: &'a [u8],
}

/// The commands that ran since the hook last looked, oldest first.
///
/// Skips a command that starts with a space, the shell convention for keeping
/// it out of history, and one that is not UTF-8, which the db cannot hold.
pub fn new_commands(input: &[u8]) -> Vec<String> {
    // The last seen entry is an empty line when history was empty.
    let (last, entries) = match input.strip_prefix(b"\n") {
        Some(rest) => (None, parse(rest)),
        None => {
            let mut entries = parse(input).into_iter();
            (entries.next(), entries.collect())
        }
    };
    entries[first_new(last.as_ref(), &entries)..]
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
    if let Some(i) = entries.iter().position(|entry| entry == last) {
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

fn parse(input: &[u8]) -> Vec<Entry<'_>> {
    let mut out: Vec<Entry> = Vec::new();
    // Where the text of the entry being read starts.
    let mut open: Option<(u64, usize)> = None;
    for (at, _) in input.iter().enumerate().filter(|(_, b)| **b == SEP) {
        let line = input[..at]
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |i| i + 1);
        // A separator inside a command has no number in front of it.
        let Some(num) = number(&input[line..at]) else {
            continue;
        };
        if let Some((num, start)) = open {
            out.push(Entry {
                num,
                text: &input[start..line - 1],
            });
        }
        open = Some((num, at + 1));
    }
    if let Some((num, start)) = open {
        let text = &input[start..];
        out.push(Entry {
            num,
            text: text.strip_suffix(b"\n").unwrap_or(text),
        });
    }
    out
}

/// The number in `  501  `, or `  501* ` for an edited entry.
fn number(head: &[u8]) -> Option<u64> {
    let head = std::str::from_utf8(head).ok()?;
    let digits = head.strip_suffix("  ").or(head.strip_suffix("* "))?;
    digits.trim_start_matches(' ').parse().ok()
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
        new_commands(input.as_bytes())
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
        let tail = [(1, "make"), (2, "ls"), (3, "cd")];
        assert_eq!(new(Some((3, "make")), &tail), ["ls", "cd"]);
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
            new_commands(b"\n    1  \x1ecat \xff\n    2  \x1els\n"),
            ["ls"]
        );
        assert!(new_commands(b"").is_empty());
        assert!(new_commands(b"\n").is_empty());
    }
}
