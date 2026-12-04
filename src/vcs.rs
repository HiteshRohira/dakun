//! Domain 10: Git & GitHub Release Compound Helpers.
//! Single-call JSON repository/worktree summary and release download with automatic SHA-256 verification.

use crate::cli::{Args, print_json, run_cmd_capture};
use crate::crypto::{sha256, to_hex};
use crate::envmgr::resolve_tool;
use crate::json::Value;

pub fn dispatch(sub: &str, args: &Args) -> Result<(), String> {
    match sub {
        "summary" => cmd_summary(args),
        "release-download" => cmd_release_download(args),
        "help" | "--help" | "-h" => {
            println!(
                "dakun git <subcommand>
  summary [repo_dir]                Single-JSON snapshot: branch, HEAD, dirty count, ahead/behind, worktrees, remotes
  release-download <owner/repo> <tag> [--pattern glob] [--out dir]
                                    Download GitHub release assets via gh and auto-verify SHA256SUMS if present"
            );
            Ok(())
        }
        other => Err(format!("unknown git subcommand '{other}' (try 'dakun git help')")),
    }
}

fn cmd_summary(args: &Args) -> Result<(), String> {
    let dir = args.pos(0).unwrap_or(".");
    let git = resolve_tool("git").ok_or_else(|| "git not found on PATH".to_string())?;

    let run_git = |extra: &[&str]| -> Result<String, String> {
        let mut all = vec!["-C", dir];
        all.extend_from_slice(extra);
        let (code, out, err) = run_cmd_capture(&git, &all)?;
        if code != 0 {
            return Err(err.trim().to_string());
        }
        Ok(out.trim().to_string())
    };

    let root = run_git(&["rev-parse", "--show-toplevel"])?;
    let branch = run_git(&["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    let head_sha = run_git(&["rev-parse", "--short", "HEAD"]).unwrap_or_default();
    let status_out = run_git(&["status", "--porcelain"]).unwrap_or_default();
    let dirty_files: Vec<Value> = status_out
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(Value::str_val)
        .collect();

    let ahead_behind = run_git(&["rev-list", "--left-right", "--count", "HEAD...@{upstream}"])
        .ok()
        .and_then(|s| {
            let mut it = s.split_whitespace();
            let a = it.next()?.parse::<u64>().ok()?;
            let b = it.next()?.parse::<u64>().ok()?;
            Some(Value::obj(vec![("ahead", Value::uint(a)), ("behind", Value::uint(b))]))
        })
        .unwrap_or(Value::Null);

    let mut worktrees = Vec::new();
    if let Ok(wt_out) = run_git(&["worktree", "list", "--porcelain"]) {
        for block in wt_out.split("\n\n") {
            let mut path = "";
            let mut wt_branch = "";
            for line in block.lines() {
                if let Some(p) = line.strip_prefix("worktree ") {
                    path = p;
                } else if let Some(b) = line.strip_prefix("branch refs/heads/") {
                    wt_branch = b;
                }
            }
            if !path.is_empty() {
                worktrees.push(Value::obj(vec![
                    ("path", Value::str_val(path)),
                    ("branch", Value::str_val(wt_branch)),
                ]));
            }
        }
    }

    let remotes: Vec<Value> = run_git(&["remote", "-v"])
        .unwrap_or_default()
        .lines()
        .filter(|l| l.ends_with("(fetch)"))
        .map(|l| {
            let mut parts = l.split_whitespace();
            Value::obj(vec![
                ("name", Value::str_val(parts.next().unwrap_or(""))),
                ("url", Value::str_val(parts.next().unwrap_or(""))),
            ])
        })
        .collect();

    print_json(
        &Value::obj(vec![
            ("root", Value::str_val(root)),
            ("branch", Value::str_val(branch)),
            ("head", Value::str_val(head_sha)),
            ("clean", Value::Bool(dirty_files.is_empty())),
            ("dirty_count", Value::uint(dirty_files.len() as u64)),
            ("dirty_files", Value::Array(dirty_files)),
            ("upstream", ahead_behind),
            ("worktrees", Value::Array(worktrees)),
            ("remotes", Value::Array(remotes)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}

fn cmd_release_download(args: &Args) -> Result<(), String> {
    let repo = args.req_pos(0, "owner/repo")?;
    let tag = args.req_pos(1, "tag")?;
    let out_dir = args.opt("out").unwrap_or(".");
    let gh = resolve_tool("gh").ok_or_else(|| "gh CLI not found (run 'dakun env ensure gh')".to_string())?;
    std::fs::create_dir_all(out_dir).map_err(|e| format!("cannot create out dir: {e}"))?;

    let mut gh_args = vec!["release", "download", tag, "-R", repo, "-D", out_dir, "--clobber"];
    if let Some(pat) = args.opt("pattern") {
        gh_args.push("-p");
        gh_args.push(pat);
    }
    let (code, _, stderr) = run_cmd_capture(&gh, &gh_args)?;
    if code != 0 {
        return Err(format!("gh release download failed: {}", stderr.trim()));
    }

    // Auto-verify SHA256SUMS if downloaded
    let mut verified = Vec::new();
    let sums_path = std::path::Path::new(out_dir).join("SHA256SUMS");
    if let Ok(sums) = std::fs::read_to_string(&sums_path) {
        for line in sums.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 2 {
                let expected = parts[0].to_ascii_lowercase();
                let fname = parts[1].trim_start_matches('*');
                let fpath = std::path::Path::new(out_dir).join(fname);
                if let Ok(bytes) = std::fs::read(&fpath) {
                    let actual = to_hex(&sha256(&bytes));
                    verified.push(Value::obj(vec![
                        ("file", Value::str_val(fname)),
                        ("ok", Value::Bool(actual == expected)),
                        ("sha256", Value::str_val(actual)),
                    ]));
                }
            }
        }
    }

    print_json(
        &Value::obj(vec![
            ("ok", Value::Bool(true)),
            ("repo", Value::str_val(repo)),
            ("tag", Value::str_val(tag)),
            ("out", Value::str_val(out_dir)),
            ("checksum_verifications", Value::Array(verified)),
        ]),
        !args.has("minify"),
    );
    Ok(())
}
