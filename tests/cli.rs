//! End-to-end tests of the binary: exit codes, db handling, import sources.
//! Each test points XDG_DATA_HOME at its own temp tree so the real db is
//! never touched.
//!
//! These cover what the shell snippets depend on and the unit tests cannot
//! reach: the exit status of a real process, and the source that import
//! picks given a particular environment.
//!
//! `search` is only tested for its no-terminal failure. Driving the picker
//! would need a pty.

use std::path::PathBuf;
use std::process::{Command, Output};
use tempfile::TempDir;

/// An isolated HOME-shaped directory: the db, any history file the test
/// writes, and the process cwd all live under it.
struct TempTree {
    root: TempDir,
}

impl TempTree {
    /// `name` only labels the temp directory, to make a leaked one on a
    /// failing run traceable back to its test.
    fn new(name: &str) -> Self {
        let root = tempfile::Builder::new()
            .prefix(&format!("padloper-cli-{name}-"))
            .tempdir()
            .unwrap();
        TempTree { root }
    }

    fn write(&self, rel: &str, contents: &str) -> PathBuf {
        let path = self.root.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        path
    }

    /// The binary under test, with the environment stripped to nothing the
    /// developer's machine can influence. Without the removals, import would
    /// find the real HISTFILE and the tests would depend on whose shell ran
    /// them. Returns the Command so a test can add back one variable.
    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_padloper"));
        cmd.args(args)
            .current_dir(self.root.path())
            .env("XDG_DATA_HOME", self.root.path().join("data"))
            .env_remove("HOME")
            .env_remove("HISTFILE")
            .env_remove("PADLOPER_SESSION");
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).output().unwrap()
    }
}

fn code(output: &Output) -> i32 {
    output.status.code().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

// A fresh db, one add, one list. Also the check that the db is created on
// first use rather than needing a setup step.
#[test]
fn add_then_list_round_trips_a_command() {
    let tree = TempTree::new("round-trip");
    assert_eq!(
        code(&tree.run(&["add", "--exit", "2", "--", "cargo build"])),
        0
    );

    let list = tree.run(&["list"]);

    assert_eq!(code(&list), 0);
    let line = stdout(&list);
    let fields: Vec<&str> = line.trim_end().split('\t').collect();
    assert_eq!(fields[0], "now");
    assert_eq!(fields[1], "2");
    assert_eq!(fields[2], "cargo build");
}

#[test]
fn adding_the_same_command_twice_keeps_one_row() {
    let tree = TempTree::new("dedup");
    tree.run(&["add", "--exit", "1", "--", "ls"]);
    tree.run(&["add", "--exit", "0", "--", "ls"]);

    let list = tree.run(&["list"]);

    let out = stdout(&list);
    assert_eq!(out.lines().count(), 1);
    assert!(out.contains("\t0\tls"));
}

// Without the space, the backslash would continue the line.
#[test]
fn a_trailing_escaped_space_is_kept() {
    let tree = TempTree::new("escaped-space");
    tree.run(&["add", "--exit", "0", "--", "cut -d\\ "]);
    let histfile = tree.write("hist", "tr -d \\ \n");
    let mut cmd = tree.cmd(&["import"]);
    cmd.env("HISTFILE", &histfile);
    cmd.output().unwrap();
    assert_eq!(
        stdout(&tree.run(&["list"])),
        "now\t0\tcut -d\\ \n\t\ttr -d \\ \n"
    );
}

// Several shells can reach their first prompt together. The hook hides an
// error, so a command that fails here is lost.
#[test]
fn first_commands_on_a_new_db_are_all_kept() {
    for round in 0..8 {
        let tree = TempTree::new("first-use");
        let adds: Vec<_> = (0..20)
            .map(|i| {
                tree.cmd(&["add", "--exit", "0", "--", &format!("cmd {i}")])
                    .spawn()
                    .unwrap()
            })
            .collect();
        for mut add in adds {
            assert!(add.wait().unwrap().success(), "round {round}");
        }
        assert_eq!(stdout(&tree.run(&["list"])).lines().count(), 20);
    }
}

// A bare Enter at the prompt reaches the hook as whitespace. It has to
// record nothing and still exit 0, since the hook passes $? through.
#[test]
fn an_empty_command_records_nothing() {
    let tree = TempTree::new("empty-add");
    assert_eq!(code(&tree.run(&["add", "--exit", "0", "--", "  "])), 0);
    assert_eq!(stdout(&tree.run(&["list"])), "");
}

// What a hook relies on: the file, the time in seconds, and the directory the
// command started in rather than the one it ended in.
#[test]
fn add_records_the_time_and_the_starting_directory() {
    let tree = TempTree::new("add-metadata");
    let sub = tree.root.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    tree.run(&["add", "--exit", "0", "--", "here"]);
    tree.run(&["add", "--exit=-1", "--cwd", "sub", "--", "started in sub"]);
    tree.run(&[
        "add",
        "--exit",
        "0",
        "--cwd",
        "gone",
        "--",
        "started in gone",
    ]);

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let db = tree.root.path().join("data/padloper/history.db");
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut stmt = conn
        .prepare("select cmd, cwd, exit, ts from history order by id")
        .unwrap();
    let rows: Vec<(String, String, i64, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let root = tree.root.path().canonicalize().unwrap();
    let (root, sub) = (root.to_str().unwrap(), sub.canonicalize().unwrap());
    let expected = [
        ("here", root, 0),
        ("started in sub", sub.to_str().unwrap(), -1),
        ("started in gone", root, 0),
    ];
    for (row, (cmd, cwd, exit)) in rows.iter().zip(expected) {
        assert_eq!((row.0.as_str(), row.1.as_str(), row.2), (cmd, cwd, exit));
        assert!((now - 60..=now).contains(&row.3), "ts was {}", row.3);
    }
    assert_eq!(rows.len(), 3);
}

#[test]
fn list_on_a_fresh_db_prints_nothing_and_exits_zero() {
    let tree = TempTree::new("fresh-list");
    let list = tree.run(&["list"]);
    assert_eq!(code(&list), 0);
    assert_eq!(stdout(&list), "");
}

// A full disk must not pass for a complete listing.
#[test]
fn list_fails_when_it_cannot_write() {
    let Ok(full) = std::fs::OpenOptions::new().write(true).open("/dev/full") else {
        return;
    };
    let tree = TempTree::new("list-full");
    tree.run(&["add", "--exit", "0", "--", "ls"]);
    let status = tree.cmd(&["list"]).stdout(full).status().unwrap();
    assert_eq!(status.code(), Some(1));
}

#[test]
fn init_prints_the_snippet_for_each_shell() {
    let tree = TempTree::new("init");
    for shell in ["bash", "zsh", "fish"] {
        let init = tree.run(&["init", shell]);
        assert_eq!(code(&init), 0, "{shell}");
        assert!(stdout(&init).contains("padloper add"), "{shell}");
        assert!(stdout(&init).contains("padloper search"), "{shell}");
    }
}

// 2 is clap's usage error, not padloper's failure exit of 1.
#[test]
fn init_rejects_an_unknown_shell_with_a_usage_error() {
    let tree = TempTree::new("init-unknown");
    assert_eq!(code(&tree.run(&["init", "tcsh"])), 2);
}

#[test]
fn import_reads_the_histfile_and_is_idempotent() {
    let tree = TempTree::new("import-histfile");
    let histfile = tree.write("hist", "#100\nls -la\n#200\npwd\n");

    let mut cmd = tree.cmd(&["import"]);
    cmd.env("HISTFILE", &histfile);
    let import = cmd.output().unwrap();

    assert_eq!(code(&import), 0);
    assert_eq!(stdout(&import), "imported 2 commands\n");

    // Importing the same file again must merge onto the same two rows.
    // Nothing stops a user from running import twice.
    let mut cmd = tree.cmd(&["import"]);
    cmd.env("HISTFILE", &histfile);
    cmd.output().unwrap();

    assert_eq!(stdout(&tree.run(&["list"])).lines().count(), 2);
    // Newest first, so the file's own order survives the import and the
    // second pass does not shuffle it.
    let list = stdout(&tree.run(&["list"]));
    let commands: Vec<&str> = list
        .lines()
        .map(|line| line.rsplit('\t').next().unwrap())
        .collect();
    assert_eq!(commands, ["pwd", "ls -la"]);
}

// HISTFILE says nothing about which shell wrote the file, so the format has
// to come from the contents.
#[test]
fn import_detects_zsh_extended_history() {
    let tree = TempTree::new("import-zsh");
    let histfile = tree.write("hist", ": 100:2;printf foo\\\nbar\n: 200:0;pwd\n");
    let mut cmd = tree.cmd(&["import"]);
    cmd.env("HISTFILE", &histfile);

    let import = cmd.output().unwrap();

    assert_eq!(code(&import), 0, "{}", stderr(&import));
    let list = stdout(&tree.run(&["list"]));
    assert!(list.contains("printf foo\nbar"));
    assert!(list.contains("pwd"));
}

// Zsh writes no header without EXTENDED_HISTORY, so only $SHELL tells.
#[test]
fn import_reads_plain_zsh_history_for_a_zsh_user() {
    let tree = TempTree::new("import-plain-zsh");
    let histfile = tree.write("hist", "printf foo\\\nbar\npwd\n");
    let mut cmd = tree.cmd(&["import"]);
    cmd.env("HISTFILE", &histfile).env("SHELL", "/bin/zsh");

    assert_eq!(stdout(&cmd.output().unwrap()), "imported 2 commands\n");
    assert!(stdout(&tree.run(&["list"])).contains("printf foo\nbar\n"));
}

// Bash ends a command at the newline, also after a backslash.
#[test]
fn import_reads_a_bash_history_file_as_bash_for_a_zsh_user() {
    let tree = TempTree::new("import-bash-for-zsh");
    let histfile = tree.write(".bash_history", "echo C:\\\\\n: > log\npwd\n");
    let mut cmd = tree.cmd(&["import"]);
    cmd.env("HISTFILE", &histfile).env("SHELL", "/bin/zsh");

    assert_eq!(stdout(&cmd.output().unwrap()), "imported 3 commands\n");
    assert!(stdout(&tree.run(&["list"])).contains("echo C:\\\\\n"));
}

// With no HISTFILE, $SHELL picks the source. Fish is the only shell with a
// default path padloper will guess.
#[test]
fn import_discovers_fish_history_for_the_current_shell() {
    let tree = TempTree::new("import-fish");
    tree.write(
        "data/fish/fish_history",
        "- cmd: printf foo\\nbar\\\\baz\n  when: 100\n",
    );
    let mut cmd = tree.cmd(&["import"]);
    cmd.env("SHELL", "/bin/fish");

    let import = cmd.output().unwrap();

    assert_eq!(code(&import), 0, "{}", stderr(&import));
    assert_eq!(stdout(&import), "imported 1 commands\n");
    let list = stdout(&tree.run(&["list"]));
    assert!(list.contains("printf foo"));
}

// All or nothing. A partial import would look like a complete one, so the
// db must be untouched after the failure.
#[test]
fn malformed_history_imports_nothing() {
    let tree = TempTree::new("import-malformed");
    let histfile = tree.write("hist", "- cmd: bad\\q\n  when: 100\n");
    let mut cmd = tree.cmd(&["import"]);
    cmd.env("HISTFILE", &histfile);

    let import = cmd.output().unwrap();

    assert_eq!(code(&import), 1);
    assert!(stderr(&import).contains("cannot parse"));
    assert_eq!(stdout(&tree.run(&["list"])), "");
}

// Builds a real atuin db, since padloper reads its schema directly. The
// timestamps are nanoseconds, and row 'b' is a tombstone: atuin keeps
// deleted commands with deleted_at set, and importing one would resurrect
// something the user deleted on purpose.
#[test]
fn import_prefers_the_atuin_db_and_skips_tombstones() {
    let tree = TempTree::new("import-atuin");
    // Present only to be ignored: atuin outranks HISTFILE.
    let histfile = tree.write("hist", "from histfile\n");
    let atuin = tree
        .root
        .path()
        .join("data")
        .join("atuin")
        .join("history.db");
    std::fs::create_dir_all(atuin.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&atuin).unwrap();
    conn.execute_batch(
        "create table history (
           id text primary key, timestamp integer not null,
           duration integer not null, exit integer not null,
           command text not null, cwd text not null, session text not null,
           hostname text not null, deleted_at integer
         );
         insert into history values
           ('a', 1700000000000000000, 0, 0, 'cargo test', '/x', 's', 'h', null),
           ('b', 1700000001000000000, 0, 1, 'gone', '/x', 's', 'h', 1),
           ('c', 1700000002000000000, 0, 0, 'git log', '/x', 's', 'h', null);",
    )
    .unwrap();
    drop(conn);

    let mut command = tree.cmd(&["import"]);
    command.env("HISTFILE", histfile);
    let import = command.output().unwrap();

    assert_eq!(code(&import), 0);
    assert_eq!(stdout(&import), "imported 2 commands\n");
    let list = stdout(&tree.run(&["list"]));
    assert!(list.contains("git log"));
    assert!(list.contains("cargo test"));
    assert!(!list.contains("gone"));
    assert!(!list.contains("from histfile"));
}

// Stock Bash writes no times. An import after the hook has recorded something
// must leave that alone and put the old lines below it, every time it runs.
#[test]
fn importing_untimed_history_again_changes_nothing_live() {
    let tree = TempTree::new("import-untimed");
    tree.run(&["add", "--exit", "3", "--", "make"]);
    let histfile = tree.write("hist", "old one\nmake\nold two\n");
    for _ in 0..2 {
        let mut cmd = tree.cmd(&["import"]);
        cmd.env("HISTFILE", &histfile).env("SHELL", "/bin/bash");
        assert_eq!(code(&cmd.output().unwrap()), 0);
        assert_eq!(
            stdout(&tree.run(&["list"])),
            "now\t3\tmake\n\t\told two\n\t\told one\n"
        );
    }
}

// A newer Atuin keeps its db below HOME, outside the XDG tree.
#[test]
fn import_finds_a_newer_atuin_db() {
    let tree = TempTree::new("import-new-atuin");
    let histfile = tree.write("hist", "from histfile\n");
    let atuin = tree.write("home/.atuin/data/history.db", "");
    rusqlite::Connection::open(&atuin)
        .unwrap()
        .execute_batch(
            "create table history (
               id text primary key, timestamp integer, exit integer,
               command text, cwd text, session text, deleted_at integer
             );
             insert into history values
               ('a', 1700000000000000000, 0, 'from atuin', '/x', 's', null);",
        )
        .unwrap();
    let mut command = tree.cmd(&["import"]);
    command
        .env("HOME", tree.root.path().join("home"))
        .env("HISTFILE", histfile);

    assert_eq!(code(&command.output().unwrap()), 0);
    let list = stdout(&tree.run(&["list"]));
    assert!(list.contains("from atuin") && !list.contains("from histfile"));
}

// The next rung down: with no atuin db, an explicit HISTFILE wins over the
// history the shell would have been asked for.
#[test]
fn histfile_beats_the_shell_default() {
    let tree = TempTree::new("histfile-precedence");
    let histfile = tree.write("chosen", "from histfile\n");
    tree.write("data/fish/fish_history", "- cmd: from fish\n");
    let mut command = tree.cmd(&["import"]);
    command.env("HISTFILE", histfile).env("SHELL", "/bin/fish");

    let import = command.output().unwrap();

    assert_eq!(code(&import), 0, "{}", stderr(&import));
    let list = stdout(&tree.run(&["list"]));
    assert!(list.contains("from histfile"));
    assert!(!list.contains("from fish"));
}

// HISTFILE set to "" counts as unset, which is how an exported but empty
// variable behaves. The bash default takes over from there.
#[test]
fn bash_uses_its_default_history_when_histfile_is_empty() {
    let tree = TempTree::new("bash-default");
    let home = tree.root.path().join("home");
    tree.write("home/.bash_history", "from bash\n");
    let mut command = tree.cmd(&["import"]);
    command
        .env("HOME", &home)
        .env("HISTFILE", "")
        .env("SHELL", "/bin/bash");

    let import = command.output().unwrap();

    assert_eq!(code(&import), 0, "{}", stderr(&import));
    assert!(stdout(&tree.run(&["list"])).contains("from bash"));
}

// Zsh has no default history path. A ~/.bash_history sitting there is not
// this user's zsh history, so import asks for HISTFILE instead of taking it.
#[test]
fn zsh_does_not_guess_a_default_history_file() {
    let tree = TempTree::new("zsh-no-default");
    let home = tree.root.path().join("home");
    tree.write("home/.bash_history", "not zsh\n");
    let mut command = tree.cmd(&["import"]);
    command.env("HOME", home).env("SHELL", "/bin/zsh");

    let import = command.output().unwrap();

    assert_eq!(code(&import), 1);
    assert!(stderr(&import).contains("nothing to import"));
    assert!(stderr(&import).contains("HISTFILE=$HISTFILE padloper import"));
}

// Precedence picks a source once. After that a failure is reported, not
// worked around: silently importing ~/.bash_history because the file you
// named was missing would put the wrong history in the db.
#[test]
fn a_selected_missing_histfile_does_not_fall_back() {
    let tree = TempTree::new("missing-histfile");
    let home = tree.root.path().join("home");
    tree.write("home/.bash_history", "fallback\n");
    let mut command = tree.cmd(&["import"]);
    command
        .env("HOME", home)
        .env("SHELL", "/bin/bash")
        .env("HISTFILE", tree.root.path().join("missing"));

    let import = command.output().unwrap();

    assert_eq!(code(&import), 1);
    assert!(stderr(&import).contains("cannot read"));
    assert_eq!(stdout(&tree.run(&["list"])), "");
}

// The same rule one rung up. The atuin file exists but holds no history
// table, and HISTFILE is set: the error wins over the alternative.
#[test]
fn a_selected_broken_atuin_db_does_not_fall_back() {
    let tree = TempTree::new("broken-atuin");
    let histfile = tree.write("hist", "fallback\n");
    let atuin = tree
        .root
        .path()
        .join("data")
        .join("atuin")
        .join("history.db");
    std::fs::create_dir_all(atuin.parent().unwrap()).unwrap();
    rusqlite::Connection::open(&atuin).unwrap();
    let mut command = tree.cmd(&["import"]);
    command.env("HISTFILE", histfile);

    let import = command.output().unwrap();

    assert_eq!(code(&import), 1);
    assert!(stderr(&import).contains("cannot read the atuin db"));
    assert_eq!(stdout(&tree.run(&["list"])), "");
}

#[test]
fn import_with_no_source_fails_with_a_message() {
    let tree = TempTree::new("import-none");
    let import = tree.run(&["import"]);
    assert_eq!(code(&import), 1);
    assert!(stderr(&import).contains("padloper: nothing to import"));
}

// Under a test harness or a pipe there is no terminal. Failing beats
// writing escape sequences into whatever is reading.
#[test]
fn search_without_a_terminal_fails_with_a_message() {
    let tree = TempTree::new("search-notty");
    let search = tree.run(&["search"]);
    assert_eq!(code(&search), 1);
    assert!(stderr(&search).contains("padloper: search needs a terminal"));
}
