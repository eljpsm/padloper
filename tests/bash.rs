//! What the bash hook records, in a real bash.

mod pty;

use pty::{Home, row};

#[test]
fn a_new_shell_does_not_record_old_history() {
    for old in [None, Some(""), Some("make old\nexit\n")] {
        let home = Home::new();
        if let Some(old) = old {
            home.write("histfile", old);
        }
        let Some(mut bash) = home.open("bash", "") else {
            return;
        };
        bash.run("");
        assert!(home.rows().is_empty(), "{old:?}");
        bash.run("true first");
        // A nested shell loads the same file and starts from there.
        bash.send("bash -i\r");
        bash.wait("<1>");
        bash.send("true nested\r");
        bash.wait("<2>");
        bash.send("exit\r");
        bash.prompt();
        assert_eq!(
            home.commands(),
            ["true first", "true nested", "bash -i"],
            "{old:?}"
        );
    }
}

#[test]
fn a_paste_records_every_command() {
    let home = Home::new();
    let Some(mut bash) = home.open("bash", "") else {
        return;
    };
    bash.run("mkdir sub");
    bash.paste(
        "cd sub\ntrue one\n# note\nfor i in 1 2; do\n  true $i\ndone\ncat <<X\n   9  a\nX\nfalse",
    );
    // They share the last one's status and the first one's directory.
    assert_eq!(
        home.rows(),
        [
            row("mkdir sub", 0, ""),
            row("cd sub", 1, ""),
            row("true one", 1, ""),
            row("# note", 1, ""),
            row("for i in 1 2; do   true $i; done", 1, ""),
            row("cat <<X\n   9  a\nX", 1, ""),
            row("false", 1, ""),
        ]
    );
    bash.run("");
    bash.run("true two");
    assert_eq!(home.rows()[7..], [row("true two", 0, "sub")]);
}

#[test]
fn history_settings_do_not_lose_commands() {
    for rc in [
        "HISTCONTROL=ignoreboth:erasedups",
        "HISTSIZE=5",
        "HISTSIZE=5 HISTCONTROL=erasedups",
        "PROMPT_COMMAND='history -n; history -w; history -c; history -r; mark'; HISTSIZE=5",
        "HISTTIMEFORMAT='%F %T '",
        "set -u; shopt -s histverify lithist",
    ] {
        let home = Home::new();
        home.write("histfile", "true a\ntrue b\ntrue c\ntrue d\ntrue e\n");
        let Some(mut bash) = home.open("bash", rc) else {
            return;
        };
        bash.run("true a");
        assert_eq!(home.commands(), ["true a"], "{rc}");
        bash.run("true x");
        bash.run("true b");
        bash.run("true a");
        assert_eq!(home.commands(), ["true x", "true b", "true a"], "{rc}");
        // `true c` and `true x` can move from old places in the list.
        bash.paste("true c\ntrue y\ntrue x");
        assert_eq!(
            home.commands(),
            ["true b", "true a", "true c", "true y", "true x"],
            "{rc}"
        );
    }
}

#[test]
fn clearing_history_does_not_lose_the_next_command() {
    let home = Home::new();
    let Some(mut bash) = home.open("bash", "") else {
        return;
    };
    bash.run("true a");
    bash.run("history -c");
    bash.run("true a; true b");
    bash.run("history -c");
    bash.paste("true c\ntrue d");
    assert_eq!(
        home.commands(),
        ["true a", "true a; true b", "true c", "true d"]
    );
}

#[test]
fn hidden_and_edited_entries_are_not_recorded() {
    let home = Home::new();
    let Some(mut bash) = home.open("bash", "HISTCONTROL=ignorespace HISTIGNORE='true ign*'") else {
        return;
    };
    bash.run("true a");
    bash.run(" true hidden");
    bash.run("true ignored");
    // Bash keeps this one, as it does when another tool drops ignorespace.
    bash.run("HISTCONTROL=");
    bash.run(" true kept");
    bash.run("true b");
    // Edit the entry above, go back down, press Enter on the empty line.
    bash.send("\x10 edited\x0e");
    bash.run("");
    bash.run("true c");
    assert_eq!(
        home.commands(),
        ["true a", "HISTCONTROL=", "true b", "true c"]
    );
}

#[test]
fn sourcing_the_bashrc_again_is_recorded_once() {
    let home = Home::new();
    let Some(mut bash) = home.open("bash", "") else {
        return;
    };
    bash.run("true a");
    // The mark runs once more for each time the file was read.
    bash.send("PROMPT_COMMAND=mark; . ./.bashrc\r");
    bash.prompt();
    bash.run("false");
    assert_eq!(
        home.rows(),
        [
            row("true a", 0, ""),
            row("PROMPT_COMMAND=mark; . ./.bashrc", 0, ""),
            row("false", 1, "")
        ]
    );
}

#[test]
fn a_command_is_filed_where_it_started() {
    let home = Home::new();
    let Some(mut bash) = home.open("bash", "") else {
        return;
    };
    bash.run("mkdir sub && ln -s sub link");
    bash.run("cd link && true a");
    bash.run("true b");
    bash.run(" cd ..");
    bash.run("true c");
    assert_eq!(
        home.rows()[1..],
        [
            row("cd link && true a", 0, ""),
            // Resolved, because that is what the picker compares with.
            row("true b", 0, "sub"),
            row("true c", 0, "")
        ]
    );
}

#[test]
fn the_hook_changes_nothing_the_user_can_see() {
    let home = Home::new();
    let Some(mut bash) = home.open("bash", "") else {
        return;
    };
    bash.run("true a | (exit 3) | (exit 4)");
    let output = bash.run("echo \"$? ${PIPESTATUS[*]}\"");
    assert!(output.contains("4 0 3 4\r\n"), "{output:?}");
    bash.run("true last-word");
    assert!(bash.run("echo \"[$_]\"").contains("[last-word]\r\n"));

    // With no padloper to run, and no other tool either, it stays silent.
    bash.run("PATH=/nowhere");
    let output = bash.run("echo quiet");
    assert!(!output.contains("not found"), "{output:?}");
}

#[test]
fn a_cancel_does_not_end_a_shell_with_errexit() {
    let home = Home::new();
    let Some(mut bash) = home.open("bash", "") else {
        return;
    };
    bash.run("set -e");
    for key in ["\x1b", "\x1b[C"] {
        bash.open_picker("\x12");
        bash.close_picker(key);
        bash.send("\x15");
    }
    assert!(bash.run("echo al''ive").contains("alive\r\n"));
}
