//! What the zsh and fish hooks record, and where their keys work, in the real
//! shells.

mod pty;

use pty::{Home, row};

const CTRL_R: &str = "\x12";
const CTRL_U: &str = "\x15";
const UP: &str = "\x1b[A";
const ESC: &str = "\x1b";

#[test]
fn a_leading_space_keeps_a_command_out() {
    for shell in ["zsh", "fish"] {
        let home = Home::new();
        let Some(mut term) = home.open(shell, "") else {
            continue;
        };
        term.run("true a");
        term.run(" true hidden");
        term.run("");
        term.run("true b");
        assert_eq!(home.commands(), ["true a", "true b"], "{shell}");
    }
}

#[test]
fn a_command_is_filed_where_it_started() {
    for shell in ["zsh", "fish"] {
        let home = Home::new();
        let Some(mut term) = home.open(shell, "") else {
            continue;
        };
        term.run("mkdir sub; ln -s sub link");
        term.run("cd link; true a");
        term.run("true b");
        term.run(" cd ..");
        term.run("true c");
        assert_eq!(
            home.rows()[1..],
            [
                row("cd link; true a", 0, ""),
                // Resolved, because that is what the picker compares with.
                row("true b", 0, "sub"),
                row("true c", 0, "")
            ],
            "{shell}"
        );
    }
}

#[test]
fn zsh_records_a_negative_status() {
    let home = Home::new();
    let Some(mut zsh) = home.open("zsh", "minus() { return -1 }") else {
        return;
    };
    zsh.run("minus");
    assert_eq!(home.rows(), [row("minus", -1, "")]);
}

#[test]
fn zsh_stays_quiet_under_strict_options() {
    let home = Home::new();
    let Some(mut zsh) = home.open("zsh", "setopt nounset warn_create_global") else {
        return;
    };
    let output = zsh.run("true a") + &zsh.run("true b");
    assert!(!output.contains("__padloper"), "{output:?}");
    zsh.run("source ./.zshrc 2>/dev/null");
    assert_eq!(
        home.commands(),
        ["true a", "true b", "source ./.zshrc 2>/dev/null"]
    );
}

#[test]
fn zsh_prompts_do_not_show_the_hook_as_a_directory() {
    let home = Home::new();
    let Some(mut zsh) = home.open("zsh", "setopt auto_name_dirs") else {
        return;
    };
    zsh.run("mkdir -p projects/company/api-server");
    zsh.run("cd projects/company/api-server");
    zsh.run("true a");
    let output = zsh.run("print -rP '[%~]'");
    assert!(
        output.contains("[~/projects/company/api-server]"),
        "{output:?}"
    );
}

// Ctrl+c in another prompt hook leaves a command that padloper's hook has not
// seen. The key stands in for that.
#[test]
fn a_hidden_zsh_command_does_not_stand_in_for_the_one_before() {
    let home = Home::new();
    let rc = "pend() { __padloper_cmd=pending }; zle -N pend; bindkey '^T' pend";
    let Some(mut zsh) = home.open("zsh", rc) else {
        return;
    };
    zsh.run("\x14 false");
    zsh.run("true a");
    assert_eq!(home.commands(), ["true a"]);
}

// Stands in for zsh-autosuggestions, which shows its suggestion this way.
#[test]
fn a_zsh_pick_drops_the_old_suggestion() {
    let home = Home::new();
    let rc = "suggest() { POSTDISPLAY=' stale' }; zle -N suggest; bindkey '^T' suggest
        show() { print -r -- \"[$BUFFER|$POSTDISPLAY]\" }; zle -N show; bindkey '^Y' show";
    let Some(mut zsh) = home.open("zsh", rc) else {
        return;
    };
    zsh.run("true a");
    zsh.send("tr\x14");
    zsh.wait(" stale");
    zsh.open_picker(CTRL_R);
    zsh.close_picker("\t");
    zsh.send("\x19");
    zsh.wait("[true a|]");
}

#[test]
fn a_private_fish_records_nothing() {
    let home = Home::new();
    let Some(mut fish) = home.open("fish", "") else {
        return;
    };
    fish.run("true a");
    fish.send("fish --private\r");
    fish.wait("<1>");
    fish.send("true secret\r");
    fish.wait("<2>");
    fish.send("exit\r");
    fish.prompt();
    assert_eq!(home.commands(), ["true a", "fish --private"]);
}

#[test]
fn fish_stays_quiet_without_padloper() {
    let home = Home::new();
    let Some(mut fish) = home.open("fish", "") else {
        return;
    };
    fish.run("set PATH /nowhere");
    let output = fish.run("true a");
    assert!(!output.contains("padloper"), "{output:?}");
}

#[test]
fn fish_records_through_an_alias() {
    let home = Home::new();
    let Some(mut fish) = home.open("fish", "") else {
        return;
    };
    fish.run(" alias padloper (command -s padloper)");
    fish.run(" set PATH /nowhere");
    fish.run("true a");
    assert_eq!(home.commands(), ["true a"]);
}

#[test]
fn fish_keys_work_in_vi_mode() {
    let home = Home::new();
    let Some(mut fish) = home.open("fish", "fish_vi_key_bindings") else {
        return;
    };
    fish.run("true a");
    for key in [CTRL_R, UP, "\x1bOA"] {
        fish.open_picker(key);
        fish.close_picker(ESC);
    }
    // Typing the name of a key is only text.
    assert!(fish.run("echo u''p").contains("up\r\n"));
}

#[test]
fn fish_keys_leave_a_question_alone() {
    let home = Home::new();
    let Some(mut fish) = home.open("fish", "") else {
        return;
    };
    // Fish 3 has no way to ask.
    if fish.run("status is-interactive-read").contains("invalid") {
        return;
    }
    fish.run("true a");
    fish.send("read -P 'sure? ' answer; echo \"[$answer]\"\r");
    fish.wait("sure? ");
    fish.send(&format!("{UP}{CTRL_R}{CTRL_U}no\r"));
    let output = fish.prompt();
    assert!(output.contains("[no]"), "{output:?}");
}
