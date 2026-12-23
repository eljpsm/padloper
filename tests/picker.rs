//! Pasting into the picker, as each shell opens it.

mod pty;

use pty::{Home, row};

#[test]
fn a_paste_into_the_picker_is_text() {
    for shell in ["bash", "zsh", "fish"] {
        let home = Home::new();
        let Some(mut term) = home.open(shell, "") else {
            continue;
        };
        term.run("true first");
        term.run("true second");
        term.open_picker("\x12");
        // The newline is not Enter, so the picker is still open for the Esc.
        term.send("\x1b[200~true first\n\x1b[201~");
        term.wait("> true first");
        term.close_picker("\x1b");
        assert!(
            term.paste("echo pa''sted").contains("pasted\r\n"),
            "{shell}"
        );

        term.open_picker("\x12");
        term.send("\x1b[200~true first\n\x1b[201~\r");
        term.prompt();
        assert_eq!(
            home.rows().last(),
            Some(&row("true first", 0, "")),
            "{shell}"
        );
    }
}
