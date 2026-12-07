# monk

monk is a local tool for CLI coding agents. It works as a valet: it saves the state of a working tree, and it restores that state later. It works as a concierge: it writes a resume brief, so the next session knows where the work stopped.

Rules:

- Events only. monk acts when a command runs.
- No polling. monk does not check state in a loop.
- No model calls. monk does not call a language model.
- Git and the ledger are the truth.
- Nothing sensitive in the repo. No keys, tokens, emails or personal paths.

Status: `snap`, `restore`, `log`, `hook` and `brief` work. `brief` does not link sessions yet.

## snap

`monk snap` saves the working tree as a commit under `refs/monk/<task>/<n>`.

What it does:

- It uses a temporary index (`GIT_INDEX_FILE`) and `git add -A`. So it obeys `.gitignore`.
- It makes the commit with `write-tree` and `commit-tree`. The parent is HEAD.
- It creates the ref only when the ref does not exist. Two snaps on one task get two numbers.
- It stores the raw bytes of each regular file (`git hash-object --no-filters`). No clean filter, `text=auto`, `eol` or `ident` rule changes the stored bytes. A symlink keeps its target text.
- It writes trailers: `Monk-Task`, `Monk-Event`, `Monk-Session`, `Monk-Next`, `Monk-Git-State`, `Monk-Skipped`, `Monk-Raw: 1` and one `Monk-Sha256: <hex> <path>` for each regular file. The sha256 sums sit in the commit message, not in the tree, so restore never writes them to a file.
- It saves the staged state (the index) like `git stash`. A commit `monk index` holds the index tree, with HEAD as its parent. That commit is the second parent of the snapshot. HEAD stays the first parent. Both parents are reachable from the ref, so `git gc` keeps them. Without a second parent (a conflicted merge, or no HEAD), the snapshot has no staged state. `restore --index` puts it back.
- It scans each staged blob that differs from its working file, as it scans the working files. A finding leaves the staged state out: no second parent, `"index":"skipped"`, `"index_skipped_reason":"secret"`, and the path in `skipped` with reason `secret (staged)`. The working-tree snapshot is still made.
- It makes no ref when the tree equals HEAD and the index equals HEAD (clean). It makes no ref when the tree and the index equal the newest ref of the task (unchanged). A staged change always makes a ref.
- It snaps during a merge, rebase or cherry-pick too. `Monk-Git-State` records the state.
- It makes no ref when the tree equals HEAD (clean). It makes no ref when the tree equals the newest ref of the task (unchanged).
- The file count is one rule, also used by restore: the number of changed paths from HEAD to the snapshot. A path that the snapshot removes counts too. A rename counts once, as its new path. A skipped file is not counted.
- It scans the new file content with `gitleaks dir`. It leaves out each file with a finding and names it.
- It leaves out each file whose name has a control character, for example a newline. The reason is `unsafe name`.
- It stops with no ref when a gitleaks finding matches no file.
- It leaves out the largest files when the new content is over 20 MB, and names them. A symlink counts as its own size, not the size of its target.
- It prints JSON: `{ref, sha, files, skipped, git_state}`. Use `--plain` for text.
- It prints `{"ref":null,"clean":true}` and makes no ref when the working tree equals HEAD.
- It prints `{"ref":"<newest ref>","unchanged":true}` and makes no ref when the tree equals the newest ref of the task.
- `git_state` is `none` (no rebase, merge or cherry-pick in progress), `merge`, `rebase`, `cherry-pick` or `detached`. Before 1.0, monk renamed the value `clean` to `none`, because `clean` read as "no changes". The JSON field stays `git_state`.

What it does not do:

- It does not change HEAD, the branch, the index or the working tree.
- It does not run hooks and does not make a branch commit.
- Without gitleaks, it stops with an error. Give `--allow-no-scan` to snap with no scan.
- A default `git push` does not send `refs/monk/*`.
- The task id is the `--task` value, else the branch name. Other bytes than `A-Z a-z 0-9 _ -` become `%XX` in the ref name.

## restore

`monk restore <ref> [--into-new-worktree <dir>] [-- <path>...]` applies a snapshot onto the current HEAD.

What it does:

- It applies the diff from the snapshot parent to the snapshot with `git apply --3way`. It works like `git stash apply`.
- It leaves restored changes unstaged.
- For a snapshot with `Monk-Raw: 1`, it writes each file's stored bytes. No smudge filter, `ident` or `eol` rule changes them. Then it checks each written file against its `Monk-Sha256` sum. "Hash-checked" means this check passed. A mismatch exits 5 and names the files. The written bytes stay on disk.
- JSON `verified` is `true` only after that check passed. An older snapshot without `Monk-Raw` has `verified: false`, because no sums exist.
- An LFS pointer file stays a pointer. monk does not download LFS content.
- With paths after `--`, it restores only those paths.
- With `--into-new-worktree <dir>`, it makes a new worktree at HEAD (detached) and restores there.
- It writes all files or none. On a conflict, it writes conflict markers only into the files that conflict and names them. It writes no other file. The exit code is 5.
- It prints JSON: `{sha, dir, files}`. `files` uses the same count rule as snap: changed paths, a rename once.

What it does not do:

- It restores only a ref under `refs/monk/`. A branch, a tag or a raw sha gives exit code 4.
- It does not overwrite an ignored file on disk that differs from the snapshot. It names the file and exits with code 4.
- It does not restore into a dirty tree. It names the dirty files and exits with code 4. Untracked files count as dirty.
- It does not run when `index.lock` exists. It names the lock, does not remove it, and exits with code 4.
- It does not overwrite newer work without a conflict marker.
- It does not move HEAD.
- Its conflict message is one line. git's own output goes to stderr only with `--verbose`.
- A path after `--` that matches no file in the snapshot or its parent exits 1 and names the path. Nothing is written.

## restore --index

`monk restore <ref> --index [-- <path>...]` puts back the staged changes of a snapshot. It keeps all other staged state.

- It takes the diff from the snapshot's first parent (HEAD at snap time) to its second parent (the staged state). It applies that diff to a copy of the index with `git apply --cached --3way`. Then it replaces the index with the copy. It never copies the snapshot's staged tree over the index.
- If the apply fails or leaves unmerged entries, monk leaves the index unchanged and exits 1.
- Before any write, monk checks that each blob of the staged tree exists. A missing blob exits 1, and monk writes nothing.
- It writes no working-tree file. A commit made after the snapshot stays committed.
- It does not check the working tree. A dirty tree does not stop it.
- A staged symlink is normal state. It keeps the symlink entry in the index, and it writes no file.
- A snapshot with no staged state (no second parent) exits 4. If the snapshot recorded why (for example, a staged secret), the message names the reason: `index: skipped, reason: secret`.
- It cannot be combined with `--into-new-worktree`. That exits 4.

## log

`monk log [--task <task>]` prints one JSON line for each snapshot: `{ref, n, sha, task, event, session, next, git_state, skipped}`.

- It reads `git for-each-ref refs/monk` and the trailers. A missing trailer is `null`.
- It sorts by task, then by `<n>` as a number. It never sorts by time, because a clock can be wrong.

No subcommand uses the network. A remote that cannot be reached does not stop `snap`, `restore` or `log`.

## hook

`monk hook` is a pre-tool hook. It reads one JSON object on stdin, from Hermes `pre_tool_call` or Claude Code `PreToolUse`. It snaps before a file write or a risky shell command. monk saves the old bytes before the tool runs.

What it does:

- It snaps on the write tools `write_file`, `patch` (Hermes) and `Write`, `Edit`, `MultiEdit`, `NotebookEdit` (Claude Code).
- It snaps on the shell tools `terminal` (Hermes) and `Bash` (Claude Code) when the command is risky. A risky command has one of these:
  - an output redirect, except `2>&1` and `>/dev/null`.
  - `rm`, `mv`, `cp`, `tee`, `dd`, `truncate`, `shred`, `unlink`, `rsync`, `install`, `ln` or `sed -i`.
  - `perl -i` (any flag with `i`), `find ... -delete`, an inline script (`python -c`, `python3 -c`, `node -e`, `ruby -e`), or `git commit --amend`.
  - a git command that can drop work: `checkout`, `restore`, `reset`, `clean`, `switch`, `rebase`, `merge`, `pull`, `stash`, `revert`, `cherry-pick`, `apply` or `am`.

  The match is plain text. No model call.
- It finds the repo from the target, not from `cwd`. For a write tool, the folder of the path. For a shell tool, `workdir`, else a leading `cd <dir> &&`, else `cwd`. A folder outside any git work tree is a no-op.
- It runs `monk snap --event pre-write` with the payload `session_id` in the repo. The default task is the branch name.
- It never blocks the tool. It always exits 0 and prints nothing on stdout. Exit code 2 is the only code that blocks a tool in these hosts, so monk never uses it here.
- It stops the snap after 5 seconds and logs the stop. It also prints one stderr line, `monk: snap timed out, nothing saved`. The limit is 5 seconds by default. `MONK_HOOK_TIMEOUT_SECS` sets it from 1 to 120. Any other value gives 5 seconds.
- An error becomes one line in `<git-common-dir>/monk/hook.log`: a time, the tool name, the event name and the error kind (`bad-json`, `snap-failed`, `timeout`, `spawn`, `wait`, `read`, `panic`). It never logs the command text or file content, because they can hold secrets. With no repo, the line goes to stderr.

What it does not do:

- monk does not install the hook. You add it to the host config. See [docs/hooks.md](docs/hooks.md).
- It needs gitleaks, like `snap`. Without gitleaks the snap fails and the hook logs `snap-failed`. The hook never adds `--allow-no-scan`.

## Exit codes

monk writes results to stdout. It writes each error message to stderr.

| Code | Meaning |
|------|---------|
| 0 | Success. The command printed its result. `--help` and `--version` also exit 0. `hook` always exits 0. |
| 1 | The command failed. The reason is on stderr. A failed `snap` saved nothing and made no ref. |
| 2 | Usage error from the argument parser, for example an unknown flag. |
| 3 | Not used now. It was the code for a subcommand that was not built. |
| 4 | `restore` refused and changed nothing: the tree is dirty, or `index.lock` exists. |
| 5 | `restore` stopped on a conflict, or a restored file does not match its hash. The files are on stderr. |
| 101 | A bug in monk (a Rust panic). Please file an issue. |

Other codes do not come from monk. These codes are stable.

## Limits

- Power loss: git writes the objects before the ref. A crash leaves no ref, not a broken ref. A loose object can stay, and `git gc` removes it.
- On a file system that ignores case, task `A` and task `a` share one ref folder. The numbers stay unique.

## Local checks

Run `mise install`, then `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked --features test-hooks` and `cargo deny check`.

The `test-hooks` feature is for tests only. It lets `MONK_GITLEAKS` name another gitleaks program. A release build does not read `MONK_GITLEAKS`.
