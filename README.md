# monk

monk is a local tool for CLI coding agents. It works as a valet: it saves the state of a working tree, and it restores that state later. It works as a concierge: it writes a resume brief, so the next session knows where the work stopped.

Rules:

- Events only. monk acts when a command runs.
- No polling. monk does not check state in a loop.
- No model calls. monk does not call a language model.
- Git and the ledger are the truth.
- Nothing sensitive in the repo. No keys, tokens, emails or personal paths.

Status: `snap` works. `restore`, `brief` and `log` are not built yet. They exit with code 3.

## snap

`monk snap` saves the working tree as a commit under `refs/monk/<task>/<n>`.

What it does:

- It uses a temporary index (`GIT_INDEX_FILE`) and `git add -A`. So it obeys `.gitignore`.
- It makes the commit with `write-tree` and `commit-tree`. The parent is HEAD.
- It creates the ref only when the ref does not exist. Two snaps on one task get two numbers.
- It writes trailers: `Monk-Task`, `Monk-Event`, `Monk-Session`, `Monk-Next`, `Monk-Git-State` and `Monk-Skipped`.
- It snaps during a merge, rebase or cherry-pick too. `Monk-Git-State` records the state.
- It scans the new file content with `gitleaks dir`. It leaves out each file with a finding and names it.
- It leaves out each file whose name has a control character, for example a newline. The reason is `unsafe name`.
- It stops with no ref when a gitleaks finding matches no file.
- It leaves out the largest files when the new content is over 20 MB, and names them.
- It prints JSON: `{ref, sha, files, skipped, git_state}`. Use `--plain` for text.

What it does not do:

- It does not change HEAD, the branch, the index or the working tree.
- It does not run hooks and does not make a branch commit.
- Without gitleaks, it stops with an error. Give `--allow-no-scan` to snap with no scan.
- A default `git push` does not send `refs/monk/*`.
- The task id is the `--task` value, else the branch name. Other bytes than `A-Z a-z 0-9 _ -` become `%XX` in the ref name.

## Exit codes

monk writes results to stdout. It writes each error message to stderr.

| Code | Meaning |
|------|---------|
| 0 | Success. `snap` printed its result. `--help` and `--version` also exit 0. |
| 1 | `snap` failed. monk saved nothing and made no ref. The reason is on stderr. |
| 2 | Usage error from the argument parser, for example an unknown flag. |
| 3 | The subcommand is not built yet (`restore`, `brief`, `log`). |
| 101 | A bug in monk (a Rust panic). Please file an issue. |

Other codes do not come from monk. These codes are stable.

## Limits

- Power loss: git writes the objects before the ref. A crash leaves no ref, not a broken ref. A loose object can stay, and `git gc` removes it.
- On a file system that ignores case, task `A` and task `a` share one ref folder. The numbers stay unique.

## Local checks

Run `mise install`, then `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked` and `cargo deny check`.
