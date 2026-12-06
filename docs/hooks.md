# monk hook: setup

`monk hook` snaps the repo before a file write or a risky shell command. monk does not install it. You add the config below yourself.

The hook reads one JSON object on stdin. It always exits 0 and prints nothing on stdout, so it never blocks a tool. Errors go to `<git-common-dir>/monk/hook.log`, one line each.

Prerequisites:

- `monk` on your PATH. Build with `cargo install --path .` in the monk repo.
- gitleaks on your PATH. The hook needs gitleaks. Without it, the hook logs `snap-failed` and snaps nothing.
- Time limit: the snap stops after 5 seconds by default, and it logs `timeout`. It also prints one line on stderr, `monk: snap timed out, nothing saved`, and still exits 0 with nothing on stdout. Set `MONK_HOOK_TIMEOUT_SECS` to a whole number from 1 to 120 (for example `MONK_HOOK_TIMEOUT_SECS=30`) to change the limit. Any other value gives 5 seconds.
- Clean-blob cache: after a clean scan, monk records each blob id it scanned in `<git-common-dir>/monk/scanned`. A later snap scans only the blobs that are not in that file, so a large change that is already scanned costs little. A blob with a finding is never recorded. The file starts with a fingerprint (the `gitleaks version` output and the sha256 of `.gitleaks.toml`, or `none`). A new fingerprint starts a new cache. When the file passes 200,000 ids, monk keeps the newest 100,000.
- On a timeout, Unix stops the whole snap process group (TERM, then KILL after 100 ms), so a gitleaks child stops too. Windows stops only the snap process: a gitleaks child can keep running there.

## Hermes

Hermes runs shell hooks from the `hooks:` block of the profile config, `~/.hermes/profiles/<name>/config.yaml` (or `~/.hermes/config.yaml` for the default profile). Each hook command must be approved in the profile allowlist. See the Hermes hooks docs: https://hermes-agent.nousresearch.com/docs/user-guide/features/hooks

```yaml
hooks:
  pre_tool_call:
    - matcher: write_file|patch|terminal
      command: monk hook
      timeout: 10
```

- `matcher` takes the Hermes tool names: `write_file` and `patch` for file writes, `terminal` for shell commands.
- `timeout` is the host limit. monk stops its own snap at 5 seconds, so 10 is safe.
- Do not set `fail_closed: true`. A hook failure must not block the tool.
- Hermes sends `cwd` for the folder Hermes started in. monk finds the repo from the target path (or from `workdir`, or from a leading `cd` in the command). So a subagent with another `cwd` still snaps its own worktree.

## Claude Code

Claude Code reads hooks from `settings.json`: the user file `~/.claude/settings.json`, or a project file `.claude/settings.json`. See the Claude Code hooks docs: https://docs.claude.com/en/docs/claude-code/hooks

```json
{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Write|Edit|MultiEdit|Bash",
        "hooks": [
          { "type": "command", "command": "monk hook", "timeout": 5 }
        ]
      }
    ]
  }
}
```

- monk handles `NotebookEdit` too. Add it to the matcher (`Write|Edit|MultiEdit|NotebookEdit|Bash`) if you edit notebooks.
- Claude Code exit code 2 blocks a tool. monk never exits 2.

## What gets snapped

- Write tools: `write_file`, `patch`, `Write`, `Edit`, `MultiEdit`, `NotebookEdit`.
- Shell tools with a risky command: `terminal`, `Bash`. Risky means an output redirect (not `2>&1` or `>/dev/null`), `rm`, `mv`, `cp`, `tee`, `dd`, `truncate`, `shred`, `unlink`, `rsync`, `install`, `ln`, `sed -i`, `perl -i` (any flag with `i`, such as `-pi`), `find ... -delete`, an inline script (`python[0-9.]* -c`, `node` with `-e`, `--eval`, `-p` or `--print`, `ruby -e`), `git commit --amend`, or a git command that can drop work (`checkout`, `restore`, `reset`, `clean`, `switch`, `rebase`, `merge`, `pull`, `stash`, `revert`, `cherry-pick`, `apply`, `am`).
- `git branch -D` is not risky. monk saves the working tree, not branches, so a deleted branch is not in a snapshot.
- A `cd` folder comes from `~` or `~/x` (expanded from HOME). `cd -` and a folder that does not exist fall back to the payload `cwd`.
- Two hooks that run at once on one state can make two refs for it. This is a known follow-up.
- Other tools (reads, searches, `ls`, `cargo test`) make no snap.

Each snap is `monk snap --event pre-write --session=<session_id>` in the repo. The task is the branch name. A clean tree or an unchanged tree makes no ref.

## Check it works

Feed a payload by hand. The hook must exit 0 and print nothing:

```sh
cd /path/to/a/repo
printf '%s' '{"hook_event_name":"pre_tool_call","tool_name":"write_file","tool_input":{"path":"/path/to/a/repo/a.txt"},"session_id":"test","cwd":"/tmp"}' | monk hook; echo "exit $?"
monk log
```

Use a scratch repo, not your real work. monk writes refs under `refs/monk/`, and the hook never changes HEAD, the branch or the working tree.

## Log

`<git-common-dir>/monk/hook.log` holds one line per error: `<unix time> tool=<tool> event=<event> error=<kind>`. The kinds are `bad-json`, `read`, `no-cwd`, `snap-failed`, `timeout`, `spawn`, `wait` and `panic`. The command text and file content are never logged. With no repo, the line goes to stderr.
