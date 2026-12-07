//! `monk brief`: the newest snapshot of each task as markdown, the task with the newest snapshot first.
//! Sessions are not linked yet.
use std::collections::BTreeMap;
use std::path::Path;

use crate::git::{git, rev, run, EMPTY_TREE};
use crate::snap::changed_paths;

pub fn brief(top: &Path) -> Result<String, String> {
    let mut c = git(top);
    c.args([
        "for-each-ref",
        "--format=%(refname)%00%(objectname)%00%(committerdate:unix)%00%(trailers:unfold)%00",
        "refs/monk/",
    ]);
    let out = String::from_utf8_lossy(&run(c)?).into_owned();
    let parts: Vec<&str> = out.split('\0').collect();
    // task dir -> (n, time, ref, sha, trailers) of its highest <n>
    let mut newest: BTreeMap<String, (u64, i64, String, String, String)> = BTreeMap::new();
    for p in parts.as_chunks::<4>().0 {
        let name = p[0].trim_start_matches('\n');
        let Some((t, n)) = name.strip_prefix("refs/monk/").and_then(|s| s.rsplit_once('/')) else { continue };
        let Ok(n) = n.parse::<u64>() else { continue };
        let time = p[2].trim().parse().unwrap_or(0);
        if newest.get(t).is_none_or(|e| n > e.0) {
            newest.insert(t.to_string(), (n, time, name.to_string(), p[1].to_string(), p[3].to_string()));
        }
    }
    if newest.is_empty() {
        return Ok("no snapshots".into());
    }
    let mut rows: Vec<_> = newest.into_iter().collect();
    rows.sort_by(|a, b| b.1 .1.cmp(&a.1 .1).then(a.0.cmp(&b.0)));
    let mut blocks = Vec::new();
    for (dir, (_, _, r, sha, trailers)) in rows {
        let get = |k: &str| trailers.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix(": ")).map(str::to_string);
        let base = rev(top, &format!("{sha}^")).unwrap_or_else(|| EMPTY_TREE.into());
        let files = changed_paths(top, &base, &sha, &[])?;
        let mut b = format!("## {}\n\n- ref: `{r}`\n", get("Monk-Task").unwrap_or(dir));
        b += &format!("- git state: {}\n", get("Monk-Git-State").unwrap_or_else(|| "unknown".into()));
        if let Some(next) = get("Monk-Next") {
            b += &format!("- next: {next}\n");
        }
        b += &format!("- changed files ({}):\n", files.len());
        files.iter().for_each(|f| b += &format!("  - `{f}`\n"));
        blocks.push(b);
    }
    Ok(blocks.join("\n").trim_end().to_string())
}
