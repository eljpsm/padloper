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
        let opening = term.open_picker("\x12");
        // Fish has pastes off in a widget, so its snippet has to ask.
        if shell == "fish" {
            assert!(
                opening.rfind("\x1b[?2004h") > opening.rfind("\x1b[?2004l"),
                "{opening:?}"
            );
        }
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

// The next program would read the paste marks as text.
#[test]
fn the_picker_leaves_pastes_off_where_they_were_off() {
    for (shell, off) in [
        ("bash", "bind 'set enable-bracketed-paste off'"),
        ("zsh", "unset zle_bracketed_paste"),
    ] {
        let home = Home::new();
        let Some(mut term) = home.open(shell, "") else {
            continue;
        };
        term.run(off);
        term.run("true a");
        let mut output = term.open_picker("\x12");
        term.send("\r");
        output += &term.prompt();
        assert!(!output.contains("\x1b[?2004h"), "{shell}: {output:?}");
    }
}
