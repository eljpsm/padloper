//! What every snippet has to do, in the real shell: record, run a pick, put a
//! pick on the prompt, and leave the prompt alone on a cancel.

mod pty;

use pty::{Home, row};

const CTRL_R: &str = "\x12";
const CTRL_U: &str = "\x15";
const UP: &str = "\x1b[A";
const RIGHT: &str = "\x1b[C";
const ESC: &str = "\x1b";

// The '' in a typed command keeps its echo from passing for its output.
fn round_trip(shell: &str) {
    let home = Home::new();
    let Some(mut term) = home.open(shell, "") else {
        return;
    };
    assert!(term.run("echo o''ne").contains("one\r\n"));
    term.run("false");

    // Enter runs the pick.
    term.open_picker(CTRL_R);
    term.send("echo o\r");
    assert!(term.prompt().contains("one\r\n"));

    // A cancel after a run must not run the line that is there.
    term.send("echo ca''ncelled");
    term.open_picker(UP);
    term.close_picker(ESC);
    term.send(CTRL_U);

    // Right leaves the pick on the prompt to edit.
    term.open_picker(CTRL_R);
    term.send("echo o");
    term.close_picker(RIGHT);
    assert!(term.run(" more").contains("one more\r\n"));

    assert_eq!(
        home.rows(),
        [
            row("false", 1, ""),
            row("echo o''ne", 0, ""),
            row("echo o''ne more", 0, "")
        ],
        "{shell}"
    );
}

#[test]
fn bash_round_trip() {
    round_trip("bash");
}

#[test]
fn zsh_round_trip() {
    round_trip("zsh");
}

#[test]
fn fish_round_trip() {
    round_trip("fish");
}
