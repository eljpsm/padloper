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

// An entry can appear without a command. Only the newest one is taken for a
// command that ran, so what is known about the others stays.
#[test]
fn history_that_did_not_run_is_not_recorded() {
    let home = Home::new();
    home.write("histfile", "true old\ntrue older\ntrue x\ntrue y\ntrue z\n");
    let Some(mut bash) = home.open("bash", "") else {
        return;
    };
    bash.run("true a");
    // Bash puts the file after the command, so the newest entry is `true z`.
    bash.run("history -r");
    assert_eq!(home.commands(), ["true a", "true z"]);

    // What an older hook left behind, in a shell that sources the new one.
    let upgrade = "unset __padloper_ran; __padloper_last=3; . ./.bashrc";
    bash.run(upgrade);
    assert_eq!(home.commands(), ["true a", "true z", upgrade]);
}

#[test]
fn an_edit_that_was_dropped_changes_no_older_command() {
    let home = Home::new();
    let Some(mut bash) = home.open("bash", "") else {
        return;
    };
    bash.run("mkdir sub; true a");
    bash.run("false");
    bash.run("cd sub");
    bash.run("mkdir sub; true a");
    let before = home.rows();
    // Up, type, up again, Enter: this runs `cd sub`, and the edited entry above
    // it no longer matches what the hook saw last.
    bash.run("\x10 edited\x10");
    assert_eq!(home.rows()[..2], [before[0].clone(), before[2].clone()]);
    assert_eq!(home.rows()[2].cmd, "cd sub");
    assert_eq!(home.rows().len(), 3);
}

#[test]
fn a_paste_after_a_heredoc_is_complete() {
    let home = Home::new();
    let Some(mut bash) = home.open("bash", "") else {
        return;
    };
    bash.paste("cat <<X\na\nX");
    bash.paste("true a\ntrue b\ntrue c");
    assert_eq!(
        home.commands(),
        ["cat <<X\na\nX", "true a", "true b", "true c"]
    );
}

#[test]
fn entries_without_a_time_are_recorded() {
    for rc in ["histchars=", "history -s 'true from-rc'"] {
        let home = Home::new();
        let Some(mut bash) = home.open("bash", rc) else {
            return;
        };
        bash.run("true a");
        bash.paste("true b\ntrue c");
        assert_eq!(home.commands(), ["true a", "true b", "true c"], "{rc}");
    }
}

#[test]
fn a_nested_bash_starts_on_its_own_under_allexport() {
    let home = Home::new();
    home.write("histfile", "true old\ntrue older\n");
    let Some(mut bash) = home.open("bash", "") else {
        return;
    };
    bash.run("set -a");
    bash.run("true a");
    bash.run("set +a");
    assert!(!bash.run("env").contains("__padloper"));
    let before = home.commands();
    // `marks` is exported too, so the nested prompts count on from here.
    bash.run("export -n marks");
    bash.send("bash -i\r");
    bash.wait("<1>");
    bash.send("\r");
    bash.wait("<2>");
    assert_eq!(home.commands()[..before.len()], before);
    assert_eq!(home.commands().len(), before.len() + 1);
}

// Terminals and prompts set PS0, and bash 5.3 counts differently with it.
#[test]
fn the_first_paste_is_complete_with_ps0() {
    for rc in ["PS0=", "PS0='$(:)'", "PROMPT_COMMAND='mark; PS0=x'"] {
        let home = Home::new();
        let Some(mut bash) = home.open("bash", rc) else {
            return;
        };
        bash.paste("true a\ntrue b\ntrue c");
        assert_eq!(home.commands(), ["true a", "true b", "true c"], "{rc}");
        bash.run("true d");
        assert_eq!(home.commands().len(), 4, "{rc}");
    }
}

// Bash before 4.4 has no `${x@P}`. The version is faked, so this checks the
// branch and not the old bash.
#[test]
fn an_old_bash_records_the_newest_command() {
    let home = Home::new();
    let Some(mut bash) = home.open("bash", "BASH_VERSION='4.3.48(1)-release'") else {
        return;
    };
    bash.run("true a");
    bash.paste("true b\ntrue c");
    assert_eq!(home.commands(), ["true a", "true c"]);
}

// PROMPT_COMMAND can hold the hook twice: when .bashrc is read twice, when the
// variable is exported, or when a prompt tool runs the old value itself.
#[test]
fn a_hook_that_runs_twice_loses_nothing() {
    let init = "eval \"$(padloper init bash)\"";
    for wrap in [
        "",
        "PROMPT_COMMAND=\"history -a; $PROMPT_COMMAND\"",
        "PROMPT_COMMAND=(true \"$PROMPT_COMMAND\")",
        "inner=$PROMPT_COMMAND; run_inner() { eval \"$inner\"; }; PROMPT_COMMAND=run_inner",
    ] {
        for ps0 in ["", "PS0=", "PROMPT_COMMAND+='; PS0=x'"] {
            let rc = format!("{ps0}\n{init}\n{wrap}");
            for (line, expected) in [
                ("true a\ntrue b\ntrue c", vec!["true a", "true b", "true c"]),
                ("true a )", vec!["true a )"]),
            ] {
                let home = Home::new();
                let Some(mut bash) = home.open("bash", &rc) else {
                    return;
                };
                bash.paste(line);
                assert_eq!(home.commands(), expected, "{rc}");
                bash.run("mkdir sub; cd sub; (exit 7)");
                let last = home.rows().pop().unwrap();
                assert_eq!((last.exit, last.cwd.as_str()), (7, ""), "{rc}");
            }
        }
    }
}

#[test]
fn a_nested_bash_with_an_inherited_hook_sees_the_exit_status() {
    let home = Home::new();
    let rc = "PS0=; PROMPT_COMMAND=\"history -a; ${outer-$PROMPT_COMMAND}\"";
    let Some(mut bash) = home.open("bash", rc) else {
        return;
    };
    // The .bashrc of the tests sets PROMPT_COMMAND, so pass it on by hand.
    bash.run("export outer=$PROMPT_COMMAND; mkdir sub");
    bash.send("bash -i\r");
    bash.wait("<1>");
    bash.send("\x1b[200~cd sub\ntrue a\n(exit 7)\x1b[201~\r");
    bash.wait("<2>");
    bash.send("(exit 8)\r");
    bash.wait("<3>");
    assert_eq!(
        home.rows()[1..],
        [
            row("cd sub", 7, ""),
            row("true a", 7, ""),
            row("(exit 7)", 7, ""),
            row("(exit 8)", 8, "sub"),
        ]
    );
}

#[test]
fn a_command_is_recorded_when_ps0_changes() {
    let home = Home::new();
    let Some(mut bash) = home.open("bash", "") else {
        return;
    };
    for line in ["PS0=x", "unset PS0", "true a", "PS0=", "true b )"] {
        bash.run(line);
        assert_eq!(home.commands().last().unwrap(), line);
    }
}

// Bash before 5.3 counts the same with and without PS0.
#[test]
fn a_first_history_r_records_one_entry_with_ps0() {
    let home = Home::new();
    home.write("histfile", "true x\ntrue y\ntrue z\n");
    let Some(mut bash) = home.open("bash", "PS0=") else {
        return;
    };
    bash.run("history -r");
    assert_eq!(home.commands(), ["true z"]);
}

#[test]
fn an_edited_entry_is_not_recorded_and_hides_nothing() {
    let home = Home::new();
    let Some(mut bash) = home.open("bash", "") else {
        return;
    };
    for line in ["true a", "true b", "true a"] {
        bash.run(line);
    }
    // Edit the entry above, then go back down and leave it.
    bash.send("\x10 edited\x0e");
    bash.run("# note");
    assert_eq!(home.commands(), ["true b", "true a", "# note"]);
    bash.send("\x10 edited\x0e");
    bash.paste("true c\ntrue d\ntrue e");
    assert_eq!(home.commands()[3..], ["true c", "true d", "true e"]);
}
