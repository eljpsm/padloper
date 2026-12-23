//! Fill the db from Atuin, Bash, Zsh, or Fish history.
//!
//! Each shell owns its own on-disk format, and none of them are documented
//! as an interchange format. Every parser here links the upstream reference
//! it was written against.
//!
//! Import refuses a file it cannot read fully rather than keeping the lines
//! it understood. A partial import looks like a complete one, and the
//! command that got dropped is the one you go looking for later.

use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use rusqlite::{Connection, OpenFlags};

use crate::db::{Db, Observation};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Format {
    /// Read the format off the file itself. What HISTFILE gets, since the
    /// variable says nothing about which shell wrote it.
    Detect,
    Bash,
    Zsh,
    Fish,
}

/// The timestamp of a command whose history has none. It sorts below every
/// command with one, and shows no age.
const NO_TIME: i64 = 0;

/// Where the history is coming from. Atuin is a sqlite db read directly;
/// everything else is a text file needing a parser.
enum Source {
    Atuin(PathBuf),
    Text { path: PathBuf, format: Format },
}

/// Import into `db` and report how many rows were written. Safe to run more
/// than once: [`crate::db::Db::observe_all`] merges rather than appends.
pub fn run(db: &mut Db) -> anyhow::Result<u64> {
    let Some(source) = locate_source() else {
        bail!(
            "nothing to import: no atuin db and no history file \
             (in zsh, run: HISTFILE=$HISTFILE padloper import)"
        );
    };
    let mut rows = match source {
        Source::Atuin(path) => read_atuin(&path)?,
        Source::Text { path, format } => read_text(&path, format)?,
    };
    // Apply oldest first so the id refresh in OBSERVE leaves same-second
    // commands in the order they were run. The stable sort preserves file
    // order when timestamps tie, which is the best evidence available for
    // history that carries no timestamps at all.
    rows.sort_by_key(|row| row.ts);
    db.observe_all(rows)
}

/// Pick where to import from, or `None` when there is no atuin db, no
/// HISTFILE, and no history file for $SHELL. Atuin wins, then HISTFILE, then
/// the default history file for $SHELL. The README states this order; keep
/// them in step.
///
/// The choice is final. Once a source is picked, failing to read it is an
/// error, not a reason to try the next one: importing some other shell's
/// history because the chosen file was missing would be worse than failing.
fn locate_source() -> Option<Source> {
    if let Ok(dir) = crate::db::data_dir() {
        let atuin = dir.join("atuin").join("history.db");
        if atuin.exists() {
            return Some(Source::Atuin(atuin));
        }
    }
    // Where a newer Atuin puts it on a machine that had none.
    if let Some(home) = nonempty_env("HOME") {
        let atuin = PathBuf::from(home).join(".atuin/data/history.db");
        if atuin.exists() {
            return Some(Source::Atuin(atuin));
        }
    }
    if let Some(histfile) = nonempty_env("HISTFILE") {
        return Some(Source::Text {
            path: histfile.into(),
            format: Format::Detect,
        });
    }

    match shell_name().as_deref() {
        Some("fish") => fish_source(),
        // Zsh has no default history path. Guessing one risks importing
        // some other shell's file, so ask for HISTFILE instead.
        Some("zsh") => None,
        // An unset or unrecognized SHELL is most often bash.
        _ => home_source(".bash_history", Format::Bash),
    }
}

/// The basename of $SHELL.
fn shell_name() -> Option<String> {
    let shell = nonempty_env("SHELL")?;
    Some(Path::new(&shell).file_name()?.to_str()?.to_string())
}

fn nonempty_env(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

fn home_source(name: &str, format: Format) -> Option<Source> {
    let home = nonempty_env("HOME")?;
    existing_source(PathBuf::from(home).join(name), format)
}

fn fish_source() -> Option<Source> {
    // Default history location:
    // https://fishshell.com/docs/current/interactive.html#searchable-command-history
    let data = crate::db::data_dir().ok()?;
    existing_source(data.join("fish").join("fish_history"), Format::Fish)
}

fn existing_source(path: PathBuf, format: Format) -> Option<Source> {
    path.exists().then_some(Source::Text { path, format })
}

fn read_text(path: &Path, requested: Format) -> anyhow::Result<Vec<Observation>> {
    // Shell history files can hold arbitrary bytes, so decode lossily.
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    let format = match requested {
        Format::Detect => detect_format(&text, shell_name().as_deref() == Some("zsh")),
        format => format,
    };
    // Text that zsh escaped is never valid UTF-8, so valid text has nothing to
    // undo.
    if format == Format::Zsh && std::str::from_utf8(&bytes).is_err() {
        text = String::from_utf8_lossy(&unmetafy(&bytes)).into_owned();
    }
    parse_text(&text, format)
        .map_err(|message| anyhow!("cannot parse {}: {message}", path.display()))
}

/// Undo the escape zsh puts on some bytes: 0x83, then the byte xor 32.
fn unmetafy(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut bytes = bytes.iter();
    while let Some(&byte) = bytes.next() {
        if byte == 0x83 {
            out.extend(bytes.next().map(|byte| byte ^ 32));
        } else {
            out.push(byte);
        }
    }
    out
}

/// Guess a format. Fish and timed Bash show on the first non-blank line. Zsh
/// can switch between plain and extended lines in one file, so one header
/// anywhere is enough. A file of plain lines has no marker, and `zsh_user`
/// settles it unless Bash left a trace.
fn detect_format(text: &str, zsh_user: bool) -> Format {
    let first = text.lines().map(str::trim).find(|line| !line.is_empty());
    match first {
        Some(line) if line.starts_with("- cmd: ") => Format::Fish,
        Some(line) if timestamp_comment(line).is_some() => Format::Bash,
        Some(_) if text.lines().any(|line| zsh_header(line).is_some()) => Format::Zsh,
        Some(_) if zsh_user && !bash_wrote(text) => Format::Zsh,
        _ => Format::Bash,
    }
}

/// Whether a command starts the way no plain Zsh line does: with a Bash
/// timestamp, or with a colon that has no backslash before it. The later lines
/// of a multiline command can start with anything.
fn bash_wrote(text: &str) -> bool {
    let mut inside = false;
    text.lines().any(|line| {
        let found = !inside && (line.starts_with(": ") || timestamp_comment(line).is_some());
        inside = line.ends_with('\\');
        found
    })
}

fn parse_text(text: &str, format: Format) -> Result<Vec<Observation>, String> {
    match format {
        Format::Bash => Ok(parse_bash(text)),
        Format::Zsh => parse_zsh(text),
        Format::Fish => parse_fish(text),
        Format::Detect => unreachable!("format must be detected before parsing"),
    }
}

/// Parse Bash history. Cannot fail: any line is a valid command, so an
/// unrecognized file imports as one command per line.
///
/// With HISTTIMEFORMAT set, bash writes a `#<seconds>` line before each
/// entry, and those lines are the only delimiter a multiline command has.
/// Without it there is no timestamp at all and everything gets `NO_TIME`.
fn parse_bash(text: &str) -> Vec<Observation> {
    // Timestamp lines delimit multiline entries:
    // https://www.gnu.org/software/bash/manual/html_node/Bash-History-Facilities.html
    let mut out = Vec::new();
    // The entry being collected, if a timestamp line has opened one.
    let mut current: Option<(i64, Vec<&str>)> = None;
    // Before the first timestamp every line stands alone. A file can start
    // with untimed entries and pick up timestamps part way through.
    let mut saw_timestamp = false;

    for line in text.lines() {
        if let Some(ts) = timestamp_comment(line) {
            push_multiline(&mut out, current.take());
            current = Some((ts, Vec::new()));
            saw_timestamp = true;
        } else if saw_timestamp {
            if let Some((_, lines)) = &mut current {
                lines.push(line);
            }
        } else {
            push_observation(&mut out, line, NO_TIME);
        }
    }
    push_multiline(&mut out, current);
    out
}

/// A bash `#<seconds>` line. Digits only, so a comment someone typed at the
/// prompt stays a command.
fn timestamp_comment(line: &str) -> Option<i64> {
    let digits = line.strip_prefix('#')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn push_multiline(out: &mut Vec<Observation>, entry: Option<(i64, Vec<&str>)>) {
    if let Some((ts, lines)) = entry {
        push_observation(out, &lines.join("\n"), ts);
    }
}

/// Parse Zsh history: EXTENDED_HISTORY lines, `: <start>:<elapsed>;<command>`,
/// and the plain lines zsh writes without that option.
///
/// Strict about a broken header, unlike the bash parser. That is more likely a
/// mangled file than a shell padloper should guess at.
fn parse_zsh(text: &str) -> Result<Vec<Observation>, String> {
    // EXTENDED_HISTORY record format:
    // https://zsh.sourceforge.io/Doc/Release/Options.html#History
    let mut out = Vec::new();
    let mut current: Option<(i64, String)> = None;

    for (index, line) in text.lines().enumerate() {
        if let Some((_, cmd)) = current.as_mut().filter(|(_, cmd)| cmd.ends_with('\\')) {
            // Zsh writes a newline inside a command as a backslash and a
            // newline. It adds a space to a command that ends in a backslash.
            cmd.pop();
            cmd.push('\n');
            cmd.push_str(line);
        } else if let Some((ts, cmd)) = zsh_header(line) {
            push_zsh(&mut out, current.take());
            current = Some((ts, cmd.to_string()));
        } else if line.starts_with(": ") {
            // A plain command that starts with a colon has a backslash first.
            return Err(format!("line {} has an invalid Zsh record", index + 1));
        } else {
            // A plain line after a timed one ran no earlier than that.
            let ts = current.as_ref().map_or(NO_TIME, |(ts, _)| *ts);
            push_zsh(&mut out, current.take());
            let cmd = line.strip_prefix('\\').filter(|cmd| cmd.starts_with(':'));
            current = Some((ts, cmd.unwrap_or(line).to_string()));
        }
    }
    push_zsh(&mut out, current);
    Ok(out)
}

/// Split `: <start>:<elapsed>;<command>` into its start time and command.
/// Both numbers must be digits, which is what keeps a plain command
/// beginning with ": " from reading as a header. The elapsed time is negative
/// when the clock was set back meanwhile.
fn zsh_header(line: &str) -> Option<(i64, &str)> {
    let fields = line.strip_prefix(": ")?;
    let (timestamp, rest) = fields.split_once(':')?;
    let (duration, cmd) = rest.split_once(';')?;
    let duration = duration.strip_prefix('-').unwrap_or(duration);
    if timestamp.is_empty()
        || duration.is_empty()
        || !timestamp.bytes().all(|b| b.is_ascii_digit())
        || !duration.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some((timestamp.parse().ok()?, cmd))
}

fn push_zsh(out: &mut Vec<Observation>, entry: Option<(i64, String)>) {
    if let Some((ts, cmd)) = entry {
        push_observation(out, &cmd, ts);
    }
}

/// Parse Fish history. Strict, for the same reason as [`parse_zsh`].
///
/// The format looks like YAML but is not, so this reads it line by line the
/// way fish writes it. `when` is optional in principle, hence `NO_TIME`.
fn parse_fish(text: &str) -> Result<Vec<Observation>, String> {
    // Fish owns this YAML-like format and escape scheme:
    // https://github.com/fish-shell/fish-shell/blob/9654f5e4bd00066e8d0db7fdb66e7b12458f8f4e/src/history/yaml_backend.rs#L8-L70
    let mut out = Vec::new();
    let mut current: Option<(String, i64)> = None;

    for (index, line) in text.lines().enumerate() {
        if let Some(encoded) = line.strip_prefix("- cmd: ") {
            push_fish(&mut out, current.take());
            let cmd = unescape_fish(encoded)
                .map_err(|message| format!("line {} {message}", index + 1))?;
            current = Some((cmd, NO_TIME));
        } else if let Some(value) = line.strip_prefix("  when: ") {
            let Some((_, ts)) = &mut current else {
                return Err(format!("line {} has metadata before a command", index + 1));
            };
            *ts = value
                .parse()
                .map_err(|_| format!("line {} has an invalid Fish timestamp", index + 1))?;
        } else if line.trim().is_empty() || line.starts_with(' ') {
            // Other indented keys, `paths` and its list items. Fish records
            // which files a command touched; padloper has no use for it.
            continue;
        } else {
            return Err(format!("line {} has an invalid Fish record", index + 1));
        }
    }
    push_fish(&mut out, current);
    Ok(out)
}

/// Undo the two escapes fish writes, `\n` and `\\`. An unknown escape is an
/// error rather than a literal backslash, because guessing would silently
/// import a command that differs from the one that ran.
fn unescape_fish(text: &str) -> Result<String, &'static str> {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('\\') => out.push('\\'),
            Some(_) => return Err("has an unsupported Fish escape"),
            None => return Err("ends with an incomplete Fish escape"),
        }
    }
    Ok(out)
}

fn push_fish(out: &mut Vec<Observation>, entry: Option<(String, i64)>) {
    if let Some((cmd, ts)) = entry {
        push_observation(out, &cmd, ts);
    }
}

/// Append a command, dropping blanks. Imported history carries no cwd, exit
/// status, or session; those columns fill in once the command runs again.
fn push_observation(out: &mut Vec<Observation>, cmd: &str, ts: i64) {
    if !cmd.trim().is_empty() {
        out.push(Observation {
            cmd: cmd.to_string(),
            cwd: None,
            exit: None,
            ts,
            session: None,
        });
    }
}

/// Read an atuin history db. It is the richest source: cwd, exit status, and
/// session all come across.
///
/// Atuin stores nanoseconds and blanks deleted commands, so scale down and
/// skip tombstones. Opened read-only, since atuin may be running.
fn read_atuin(path: &Path) -> anyhow::Result<Vec<Observation>> {
    let atuin_context = || format!("cannot read the atuin db at {}", path.display());
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(atuin_context)?;
    let mut stmt = conn
        .prepare(
            "select command, cwd, exit, timestamp / 1000000000, session
             from history where deleted_at is null
             order by timestamp, id",
        )
        .with_context(atuin_context)?;
    let rows = stmt
        .query_map([], |r| {
            Ok(Observation {
                cmd: r.get(0)?,
                cwd: r.get(1)?,
                exit: r.get(2)?,
                ts: r.get(3)?,
                session: r.get(4)?,
            })
        })
        .with_context(atuin_context)?;
    rows.collect::<Result<Vec<_>, _>>()
        .with_context(atuin_context)
}

// The parsers run against real history files exactly once per machine, and
// a bad one loses history quietly. These fix each format on samples small
// enough to read, plus the malformed input each parser must reject.
#[cfg(test)]
mod tests {
    use super::*;

    fn commands(rows: &[Observation]) -> Vec<(&str, i64)> {
        rows.iter().map(|row| (row.cmd.as_str(), row.ts)).collect()
    }

    #[test]
    fn detects_structured_history_formats() {
        for zsh_user in [false, true] {
            let detect = |text| detect_format(text, zsh_user);
            assert_eq!(detect("#100\nls\n"), Format::Bash);
            assert_eq!(detect(": 100:0;ls\n"), Format::Zsh);
            assert_eq!(detect("plain\n: 100:0;ls\n"), Format::Zsh);
            assert_eq!(detect("- cmd: ls\n  when: 100\n"), Format::Fish);
            assert_eq!(detect("\n  \n"), Format::Bash);
        }
        // An unmarked line lands on Bash, the only parser that accepts
        // anything, unless the user runs Zsh.
        assert_eq!(detect_format("plain\n", false), Format::Bash);
        assert_eq!(detect_format("plain\n", true), Format::Zsh);
        // Unless Bash wrote it. The lines of one command do not count.
        assert_eq!(detect_format("ls\n: > log\n", true), Format::Bash);
        assert_eq!(detect_format("ls\n#100\npwd\n", true), Format::Bash);
        assert_eq!(detect_format("a\\\n: b\\\n#100\n", true), Format::Zsh);
    }

    // "plain" precedes the first timestamp and stands alone; the two lines
    // after #100 are one command, because only a timestamp ends an entry.
    #[test]
    fn bash_timestamps_delimit_multiline_commands() {
        let rows = parse_bash("plain\n#100\nprintf foo\nbar\n#200\npwd\n");
        assert_eq!(
            commands(&rows),
            [("plain", NO_TIME), ("printf foo\nbar", 100), ("pwd", 200)]
        );
    }

    #[test]
    fn bash_without_timestamps_keeps_one_command_per_line() {
        let rows = parse_bash("ls\npwd\n");
        assert_eq!(commands(&rows), [("ls", NO_TIME), ("pwd", NO_TIME)]);
    }

    // Three near misses that all stay commands: a bare "#", a comment, and
    // a number one past i64. The last is why the parse result is checked
    // rather than the digits alone. The two real timestamps open entries
    // that never get a command, and empty entries are dropped.
    #[test]
    fn bash_rejects_timestamp_lookalikes_and_drops_empty_entries() {
        let rows = parse_bash("#\n#nope\n#9223372036854775808\n#100\n#200\npwd\n");
        assert_eq!(
            commands(&rows),
            [
                ("#", NO_TIME),
                ("#nope", NO_TIME),
                ("#9223372036854775808", NO_TIME),
                ("pwd", 200)
            ]
        );
    }

    // The trailing backslash is zsh's own escape for the newline. The second
    // command has a line continuation of its own, and keeps that one. A line
    // inside a command can look like a broken header.
    #[test]
    fn zsh_extended_history_keeps_metadata_and_continuations() {
        let rows =
            parse_zsh(": 100:2;printf foo\\\nbar\n: 200:-1;ls \\\\\n-l\n: 300:0;pwd\\\n: \"$x\"\n")
                .expect("parse");
        assert_eq!(
            commands(&rows),
            [
                ("printf foo\nbar", 100),
                ("ls \\\n-l", 200),
                ("pwd\n: \"$x\"", 300)
            ]
        );
    }

    // Turning EXTENDED_HISTORY on or off leaves both kinds in the file. A plain
    // line after a timed one takes its time.
    #[test]
    fn zsh_plain_lines_are_commands() {
        let rows = parse_zsh("a\\\nb\n\\: c\n: 100:0;ls\npwd\n").expect("parse");
        assert_eq!(
            commands(&rows),
            [
                ("a\nb", NO_TIME),
                (": c", NO_TIME),
                ("ls", 100),
                ("pwd", 100)
            ]
        );
    }

    #[test]
    fn zsh_rejects_malformed_records() {
        // Header shape with a non-numeric timestamp.
        assert!(parse_zsh(": nope:0;ls\n").is_err());
        // Non-numeric duration.
        assert!(parse_zsh(": 100:nope;ls\n").is_err());
        // No semicolon, so there is no command field at all.
        assert!(parse_zsh(": 100:0ls\n").is_err());
        // A blank leading line is not a mixed-format file. Zsh writes one
        // after a partial write, and it must not fail the import.
        assert_eq!(
            commands(&parse_zsh("\n: 100:0;ls\n").expect("blank prefix")),
            [("ls", 100)]
        );
    }

    // Both escapes in one command, followed by the `paths` block that has
    // to be skipped without ending the entry.
    #[test]
    fn fish_history_decodes_commands_and_ignores_metadata() {
        let rows =
            parse_fish("- cmd: printf foo\\nbar\\\\baz\n  when: 100\n  paths:\n    - /tmp\n")
                .expect("parse");
        assert_eq!(commands(&rows), [("printf foo\nbar\\baz", 100)]);
    }

    #[test]
    fn fish_rejects_malformed_records() {
        // Metadata with no command to attach it to.
        assert!(parse_fish("  when: 100\n").is_err());
        // An escape fish does not write. Treating it as a literal would
        // import a command that differs from the one that ran.
        assert!(parse_fish("- cmd: bad\\q\n").is_err());
        // A backslash at end of line, so the escape has nothing to escape.
        assert!(parse_fish("- cmd: bad\\\n").is_err());
        // A `when` that is not a number.
        assert!(parse_fish("- cmd: ls\n  when: nope\n").is_err());
        // Not fish history at all.
        assert!(parse_fish("plain\n").is_err());
    }

    // A record whose `when` is missing still imports.
    #[test]
    fn fish_keeps_a_record_without_a_time() {
        let rows = parse_fish("- cmd: first\n- cmd: second\n  when: 200\n").expect("parse");
        assert_eq!(commands(&rows), [("first", NO_TIME), ("second", 200)]);
    }

    // Zsh writes c3 a0 as c3 83 80, and e2 80 93 as e2 80 83 b3. The Japanese
    // text holds an 83 too, and is valid as it is.
    #[test]
    fn zsh_escaped_bytes_are_decoded() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("histfile");
        std::fs::write(&path, b": 100:0;echo \xc3\x83\x80 \xe2\x80\x83\xb3\n").expect("write");
        let rows = read_text(&path, Format::Detect).expect("read");
        assert_eq!(commands(&rows), [("echo \u{e0} \u{2013}", 100)]);

        std::fs::write(&path, "echo \u{30c6}\u{30b9}\u{30c8}\n").expect("write");
        let rows = read_text(&path, Format::Bash).expect("read");
        assert_eq!(commands(&rows)[0].0, "echo \u{30c6}\u{30b9}\u{30c8}");

        // Bash escapes nothing, also next to a byte that is not UTF-8.
        std::fs::write(&path, b"cat \xe9\necho \xc4\x83\nls\n").expect("write");
        let rows = read_text(&path, Format::Bash).expect("read");
        assert_eq!(
            commands(&rows),
            [("cat \u{fffd}", 0), ("echo \u{103}", 0), ("ls", 0)]
        );
    }

    // Import failures point at a file the user can go look at, so every
    // message has to carry its path. These rendered strings are the
    // user-facing surface: app prints them verbatim after "padloper: ".
    // The 0xff byte is not valid UTF-8: history files hold arbitrary bytes,
    // and the lossy decode has to get past it and leave the parser to
    // reject the record on its own terms.
    #[test]
    fn text_reader_reports_read_and_format_errors() {
        let dir = tempfile::tempdir().expect("temp dir");
        let missing = dir.path().join("missing");
        let error = read_text(&missing, Format::Detect)
            .err()
            .expect("missing must fail");
        let rendered = format!("{error:#}");
        assert!(
            rendered.starts_with(&format!("cannot read {}: ", missing.display())),
            "rendered was: {rendered}"
        );

        let malformed = dir.path().join("fish_history");
        std::fs::write(&malformed, b"- cmd: bad\\q\xff\n").expect("write history");
        let error = read_text(&malformed, Format::Fish)
            .err()
            .expect("malformed must fail");
        assert_eq!(
            error.to_string(),
            format!(
                "cannot parse {}: line 1 has an unsupported Fish escape",
                malformed.display()
            )
        );
    }

    // Rows are inserted out of order to prove the query sorts by timestamp,
    // and the nanosecond timestamps come back as 1 and 2 seconds. The empty
    // db at the end has no history table: a file that is not an atuin db
    // has to fail, not import as nothing.
    #[test]
    fn atuin_reader_preserves_metadata_and_reports_bad_databases() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("atuin.db");
        let conn = Connection::open(&path).expect("open atuin");
        conn.execute_batch(
            "create table history (
               id text primary key, timestamp integer, exit integer,
               command text, cwd text, session text, deleted_at integer
             );
             insert into history values
               ('b', 2000000000, 2, 'second', '/b', 's2', null),
               ('a', 1000000000, 1, 'first', '/a', 's1', null),
               ('x', 3000000000, 0, 'deleted', '/x', 'sx', 1);",
        )
        .expect("seed atuin");
        drop(conn);

        let rows = read_atuin(&path).expect("read atuin");
        assert_eq!(commands(&rows), [("first", 1), ("second", 2)]);
        assert_eq!(rows[0].cwd.as_deref(), Some("/a"));
        assert_eq!(rows[0].exit, Some(1));
        assert_eq!(rows[0].session.as_deref(), Some("s1"));

        let malformed = dir.path().join("malformed.db");
        Connection::open(&malformed).expect("open malformed");
        let error = read_atuin(&malformed).err().expect("malformed must fail");
        let rendered = format!("{error:#}");
        assert!(
            rendered.starts_with(&format!(
                "cannot read the atuin db at {}: ",
                malformed.display()
            )),
            "rendered was: {rendered}"
        );
    }
}
