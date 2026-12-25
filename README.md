# padloper

A minimalist sqlite-backed shell-history recorder and searcher. A tiny
[atuin](https://github.com/atuinsh/atuin), after
[stinkpot](https://tangled.org/oppi.li/stinkpot).

## Install

```bash
# Straight from GitHub:
cargo install --locked --git https://github.com/eljpsm/padloper

# With Nix:
nix profile add github:eljpsm/padloper

# From a clone (installs to ~/.cargo/bin):
make install
```

Prebuilt Linux binaries are on the [releases
page](https://github.com/eljpsm/padloper/releases).

## Usage

Add to your shell config:

```bash
# .bashrc
eval "$(padloper init bash)"

# .zshrc
eval "$(padloper init zsh)"

# config.fish
padloper init fish | source
```

Then:

```bash
# Bring over Atuin, Bash, Zsh, or Fish history. Atuin wins. HISTFILE wins
# next. Otherwise padloper uses the history for $SHELL.
HISTFILE="$HISTFILE" padloper import

# Press ctrl+r or the up arrow to search.

# The last 50 commands, tab separated.
padloper list

# What the hook calls. You never run this yourself.
padloper add --exit 0 -- ls
```

## Keybinds

| Context | Key                  | Action                                      |
| ------- | -------------------- | ------------------------------------------- |
| Prompt  | `ctrl+r`, up arrow   | Open the searcher                           |
| Search  | Type                 | Filter commands                             |
| Search  | Up arrow, `ctrl+p`   | Select an older command                     |
| Search  | Down arrow, `ctrl+n` | Select a newer command                      |
| Search  | `ctrl+r`             | Toggle commands from the current directory  |
| Search  | Backspace            | Delete one character                        |
| Search  | `ctrl+w`             | Delete one word                             |
| Search  | `ctrl+u`             | Clear the query                             |
| Search  | Enter, `ctrl+j`      | Run the selected command                    |
| Search  | Right arrow, Tab     | Put the selected command on the prompt line |
| Search  | Esc, `ctrl+c`        | Cancel                                      |

## What is recorded

A command is recorded when it finishes. One that is still running when its
terminal closes is not.

Start a command with a space to keep it out. In Zsh with `HIST_REDUCE_BLANKS`,
that also needs `HIST_IGNORE_SPACE`. In Bash, `set +o history` keeps the rest of
the session out.

An import takes everything in the shell's own history file, which can hold
commands that start with a space.

There is no delete command. Use sqlite3, with a space in front so the pattern is
not recorded too:

```bash
 sqlite3 ~/.local/share/padloper/history.db "delete from history where cmd like '%word%'"
```

## Bash notes

- With `ignoredups` or `ignoreboth` in `HISTCONTROL`, running the same command
  twice in a row keeps the first result and time.
- All terminals share one history already. Remove `history -n` and `history -r`
  from `PROMPT_COMMAND`, or a command from another terminal can be recorded as
  run here, in place of yours.
- For vi mode, put `set -o vi` above the padloper line. The keys work in insert
  mode.

## Import flow

The first selected source wins. A read or parse error stops the import instead
of falling through to another source.

```mermaid
flowchart LR
    Start["padloper import"] --> Atuin{"Atuin database exists?"}
    Atuin -- Yes --> ReadAtuin["Read Atuin database"]
    Atuin -- No --> Histfile{"HISTFILE is set?"}
    Histfile -- Yes --> ReadHistfile["Read HISTFILE"]
    Histfile -- No --> Shell{"SHELL basename"}
    Shell -- fish --> FishFile{"Fish history exists?"}
    FishFile -- Yes --> ReadFish["Read Fish history"]
    Shell -- "bash, unset, or other" --> BashFile{".bash_history exists?"}
    BashFile -- Yes --> ReadBash["Read .bash_history"]

    ReadAtuin --> Finish["Sort oldest first and merge into padloper"]
    ReadHistfile --> Finish
    ReadFish --> Finish
    ReadBash --> Finish

    Shell -- zsh --> NoSource["Stop: no source"]
    FishFile -- No --> NoSource
    BashFile -- No --> NoSource
```

A file picked from `SHELL` is parsed as that shell wrote it. HISTFILE says
nothing about which shell wrote it, so its format comes from its lines:

| Lines                                            | Parsed as |
| ------------------------------------------------ | --------- |
| The first nonblank one starts with ` - cmd:  `   | Fish      |
| The first nonblank one is a Bash timestamp       | Bash      |
| The first nonblank one has a Zsh extended header | Zsh       |
| Anything else in a file named `.bash_history`    | Bash      |
| Any one has a Zsh extended header                | Zsh       |
| Any, and `SHELL` is Zsh                          | Zsh       |
| Anything else                                    | Bash      |

A command with no recorded time sorts below the others and shows no age. In a Zsh
file, one that follows a command with a time takes that time.

History lives in `$XDG_DATA_HOME/padloper/history.db`, or
`~/.local/share/padloper/history.db`.

## Acknowledgements

padloper is inspired by:

- [atuin](https://github.com/atuinsh/atuin)
- [stinkpot](https://tangled.org/oppi.li/stinkpot)

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
