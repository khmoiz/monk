# monk

monk is a local tool for CLI coding agents. It works as a valet: it saves the state of a working tree, and it restores that state later. It works as a concierge: it writes a resume brief, so the next session knows where the work stopped.

Rules:

- Events only. monk acts when a command runs.
- No polling. monk does not check state in a loop.
- No model calls. monk does not call a language model.
- Git and the ledger are the truth.
- Nothing sensitive in the repo. No keys, tokens, emails or personal paths.

Status: the crate and its checks exist. `snap`, `restore`, `brief` and `log` are not built yet. They exit with code 2.

## Local checks

Run `mise install`, then `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked` and `cargo deny check`.
