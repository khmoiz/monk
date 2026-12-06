//! `monk log`: one JSON line per snapshot, from `git for-each-ref refs/monk`.
//! Order: task, then `<n>` as a number. Never by time: clocks can be wrong.
use std::path::Path;

use crate::git::{git, js, run};
use crate::snap::encode_task;

pub fn log(top: &Path, task: Option<&str>) -> Result<Vec<String>, String> {
    let prefix = match task {
        Some(t) => format!("refs/monk/{}/", encode_task(t)),
        None => "refs/monk/".into(),
    };
    let mut c = git(top);
    c.args(["for-each-ref", "--format=%(refname)%00%(objectname)%00%(trailers:unfold)%00", &prefix]);
    let out = String::from_utf8_lossy(&run(c)?).into_owned();
    let parts: Vec<&str> = out.split('\0').collect();
    let mut rows = Vec::new();
    for p in parts.as_chunks::<3>().0 {
        let name = p[0].trim_start_matches('\n');
        let Some((t, n)) = name.strip_prefix("refs/monk/").and_then(|s| s.rsplit_once('/')) else { continue };
        let Ok(n) = n.parse::<u64>() else { continue };
        rows.push((t.to_string(), n, row(name, n, p[1], p[2])));
    }
    rows.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
    Ok(rows.into_iter().map(|r| r.2).collect())
}

fn row(name: &str, n: u64, sha: &str, trailers: &str) -> String {
    let get =
        |k: &str| trailers.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix(": ")).map_or("null".to_string(), js);
    let skipped: Vec<String> = trailers.lines().filter_map(|l| l.strip_prefix("Monk-Skipped: ")).map(js).collect();
    format!(
        "{{\"ref\":{},\"n\":{n},\"sha\":{},\"task\":{},\"event\":{},\"session\":{},\"next\":{},\"git_state\":{},\"skipped\":[{}]}}",
        js(name),
        js(sha),
        get("Monk-Task"),
        get("Monk-Event"),
        get("Monk-Session"),
        get("Monk-Next"),
        get("Monk-Git-State"),
        skipped.join(",")
    )
}
