//! Runs an interactive shell in a terminal, with `script` as the terminal.
//!
//! The environment is cleared and every path a shell or padloper writes to is
//! in a temp directory, so no test can reach real history.
//!
//! A test never sleeps to let the shell catch up. It waits for output.

// Each test file compiles its own copy and uses a part of it.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use tempfile::TempDir;

const PROMPT: &str = "ready> ";
/// Text only the open picker shows.
const PICKER: &str = "esc cancel";
const LEFT_PICKER: &str = "\x1b[?1049l";

/// A home directory that shells opened by one test share.
pub struct Home {
    root: TempDir,
}

/// One recorded command, with its directory relative to the home.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub cmd: String,
    pub exit: i64,
    pub cwd: String,
}

pub fn row(cmd: &str, exit: i64, cwd: &str) -> Row {
    Row {
        cmd: cmd.into(),
        exit,
        cwd: cwd.into(),
    }
}

impl Home {
    pub fn new() -> Home {
        let root = tempfile::Builder::new()
            .prefix("padloper-shell-")
            .tempdir()
            .unwrap();
        Home { root }
    }

    pub fn path(&self) -> &Path {
        self.root.path()
    }

    pub fn write(&self, rel: &str, text: &str) {
        let path = self.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// Start a shell that runs `rc` and then the padloper snippet. None, with
    /// a line on stderr, when this machine cannot run it. The nix build on
    /// Linux sets PADLOPER_REQUIRE_SHELLS, so CI cannot pass by skipping.
    pub fn open(&self, shell: &str, rc: &str) -> Option<Term> {
        // `type bind` fails in a bash built without line editing.
        let probe = if shell == "bash" { "type bind" } else { "true" };
        let missing = self
            .try_run(shell, &["-c", probe])
            .and_then(|()| self.try_run("script", &["-qec", "true", "/dev/null"]));
        if let Err(reason) = missing {
            let message = format!("skipped {shell}: {reason}");
            assert!(
                std::env::var_os("PADLOPER_REQUIRE_SHELLS").is_none(),
                "{message}"
            );
            // The handle, not eprintln, so it shows when the test passes.
            let _ = writeln!(std::io::stderr(), "{message}");
            return None;
        }

        // Each prompt is numbered, so a redrawn one is not taken for a new one.
        let start = match shell {
            "bash" => {
                let mark =
                    "marks=${marks-0}; mark() { printf '<%d>' $((++marks)); }\nPROMPT_COMMAND=mark";
                let init = "eval \"$(padloper init bash)\"";
                self.write(
                    ".bashrc",
                    &format!("PS1='{PROMPT}'\n{mark}\n{rc}\n{init}\n"),
                );
                "bash -i"
            }
            "zsh" => {
                let mark = "marks=${marks-0}; mark() { printf '<%d>' $((++marks)); }\nprecmd_functions=(mark)";
                let init = "eval \"$(padloper init zsh)\"";
                self.write(".zshrc", &format!("PS1='{PROMPT}'\n{mark}\n{rc}\n{init}\n"));
                "zsh -d -i"
            }
            "fish" => {
                let mark = "function mark --on-event fish_prompt
                    set -g marks (math 0$marks + 1); printf '<%d>' $marks; end";
                let prompt = format!("function fish_prompt; printf '{PROMPT}'; end");
                let init = "padloper init fish | source";
                self.write(
                    "config/fish/config.fish",
                    &format!("set -g fish_greeting\n{prompt}\n{mark}\n{rc}\n{init}\n"),
                );
                "fish -i"
            }
            _ => panic!("no such shell: {shell}"),
        };
        let mut term = Term::start(self.command("script").args([
            "-qec",
            &format!("stty rows 24 cols 80; exec {start}"),
            "/dev/null",
        ]));
        term.prompt();
        Some(term)
    }

    /// What padloper recorded, oldest first.
    pub fn rows(&self) -> Vec<Row> {
        let path = self.path().join("data/padloper/history.db");
        if !path.exists() {
            return Vec::new();
        }
        // Resolved, because the temp directory can sit below a symlink.
        let home = self.path().canonicalize().unwrap();
        let conn = rusqlite::Connection::open(path).unwrap();
        let mut stmt = conn
            .prepare("select cmd, exit, cwd from history order by ts, id")
            .unwrap();
        stmt.query_map([], |r| {
            let cwd: String = r.get(2)?;
            let cwd = Path::new(&cwd).strip_prefix(&home).unwrap();
            Ok(row(
                &r.get::<_, String>(0)?,
                r.get(1)?,
                cwd.to_str().unwrap(),
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
    }

    pub fn commands(&self) -> Vec<String> {
        self.rows().into_iter().map(|row| row.cmd).collect()
    }

    fn try_run(&self, program: &str, args: &[&str]) -> Result<(), String> {
        let output = self
            .command(program)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|err| format!("cannot run {program}: {err}"))?;
        if output.status.success() {
            return Ok(());
        }
        let error = [output.stdout, output.stderr].concat();
        let error = String::from_utf8_lossy(&error).trim().to_string();
        Err(format!("{program} failed, {}: {error}", output.status))
    }

    fn command(&self, program: &str) -> Command {
        let bin = Path::new(env!("CARGO_BIN_EXE_padloper")).parent().unwrap();
        let path = std::env::var("PATH").unwrap();
        // `script` runs its command with $SHELL. Its default can be missing.
        let sh = std::env::split_paths(&path)
            .map(|dir| dir.join("sh"))
            .find(|sh| sh.exists())
            .expect("sh on PATH");
        let mut command = Command::new(program);
        command
            .env_clear()
            .current_dir(self.path())
            .env("PATH", format!("{}:{path}", bin.display()))
            .env("SHELL", sh)
            .env("HOME", self.path())
            .env("ZDOTDIR", self.path())
            .env("HISTFILE", self.path().join("histfile"))
            .env("TMPDIR", self.path())
            .env("XDG_DATA_HOME", self.path().join("data"))
            .env("XDG_CONFIG_HOME", self.path().join("config"))
            .env("XDG_CACHE_HOME", self.path().join("cache"))
            .env("LANG", "C.UTF-8")
            .env("TERM", "xterm-256color");
        command
    }
}

pub struct Term {
    child: Child,
    keys: ChildStdin,
    output: Receiver<String>,
    /// Output not yet waited for.
    seen: String,
    /// Output not yet searched for terminal queries.
    unanswered: String,
    prompts: usize,
}

impl Term {
    fn start(command: &mut Command) -> Term {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = child.stdout.take().unwrap();
        let (send, output) = channel();
        std::thread::spawn(move || {
            let mut buf = [0; 4096];
            while let Ok(n @ 1..) = out.read(&mut buf) {
                let _ = send.send(String::from_utf8_lossy(&buf[..n]).into_owned());
            }
        });
        let keys = child.stdin.take().unwrap();
        Term {
            child,
            keys,
            output,
            seen: String::new(),
            unanswered: String::new(),
            prompts: 0,
        }
    }

    pub fn send(&mut self, keys: &str) {
        self.keys.write_all(keys.as_bytes()).unwrap();
        self.keys.flush().unwrap();
    }

    /// Wait for `text`, then forget everything up to it.
    pub fn wait(&mut self, text: &str) -> String {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(at) = self.seen.find(text) {
                return self.seen.drain(..at + text.len()).collect();
            }
            let left = end.saturating_duration_since(Instant::now());
            let Ok(more) = self.output.recv_timeout(left) else {
                panic!("no {text:?} in {:?}", self.seen);
            };
            self.seen.push_str(&more);
            self.unanswered.push_str(&more);
            self.answer();
        }
    }

    /// Fish asks what the terminal is and waits for the answer.
    fn answer(&mut self) {
        for query in ["\x1b[c", "\x1b[0c"] {
            while let Some(at) = self.unanswered.find(query) {
                self.unanswered.drain(..at + query.len());
                self.send("\x1b[?62c");
            }
        }
    }

    /// Wait for the next prompt. Returns the output before it.
    pub fn prompt(&mut self) -> String {
        self.prompts += 1;
        let output = self.wait(&format!("<{}>", self.prompts));
        self.wait(PROMPT);
        output
    }

    /// Type a line, press Enter, wait for the next prompt.
    pub fn run(&mut self, line: &str) -> String {
        self.send(line);
        self.send("\r");
        self.prompt()
    }

    /// Paste text at the prompt, then press Enter.
    pub fn paste(&mut self, text: &str) -> String {
        self.run(&format!("\x1b[200~{text}\x1b[201~"))
    }

    /// Press a key that opens the picker. Returns the output up to there.
    pub fn open_picker(&mut self, key: &str) -> String {
        self.send(key);
        self.wait(PICKER)
    }

    /// Press a key that closes the picker and leaves the prompt line to edit.
    pub fn close_picker(&mut self, key: &str) {
        self.send(key);
        self.wait(LEFT_PICKER);
        self.wait(PROMPT);
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
