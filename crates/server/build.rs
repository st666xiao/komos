use std::path::PathBuf;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?.trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

fn utc_now_iso() -> Option<String> {
    let output = Command::new("date")
        .args(["-u", "+%Y-%m-%dT%H:%M:%SZ"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?.trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

fn main() {
    for var in [
        "KOMGA_RS_GIT_COMMIT",
        "KOMGA_RS_GIT_COMMIT_TIME",
        "KOMGA_RS_GIT_BRANCH",
        "KOMGA_RS_BUILD_TIME",
    ] {
        println!("cargo:rerun-if-env-changed={var}");
    }

    // Ask git for the paths so worktrees (where `.git` is a file) also rebuild on new commits.
    for path in [
        git(&["rev-parse", "--path-format=absolute", "--git-path", "HEAD"]),
        git(&[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "logs/HEAD",
        ]),
    ]
    .into_iter()
    .flatten()
    {
        if PathBuf::from(&path).exists() {
            println!("cargo:rerun-if-changed={path}");
        }
    }

    let commit = std::env::var("KOMGA_RS_GIT_COMMIT")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| git(&["rev-parse", "--short=7", "HEAD"]));
    if let Some(ref commit) = commit {
        println!("cargo:rustc-env=KOMGA_RS_GIT_COMMIT={commit}");
    }

    let commit_time = std::env::var("KOMGA_RS_GIT_COMMIT_TIME")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| git(&["log", "-1", "--format=%cI"]));
    if let Some(ref commit_time) = commit_time {
        println!("cargo:rustc-env=KOMGA_RS_GIT_COMMIT_TIME={commit_time}");
    }

    let branch = std::env::var("KOMGA_RS_GIT_BRANCH")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| git(&["rev-parse", "--abbrev-ref", "HEAD"]));
    if let Some(ref branch) = branch {
        println!("cargo:rustc-env=KOMGA_RS_GIT_BRANCH={branch}");
    }

    let build_time = std::env::var("KOMGA_RS_BUILD_TIME")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(utc_now_iso)
        .or(commit_time);
    if let Some(ref build_time) = build_time {
        println!("cargo:rustc-env=KOMGA_RS_BUILD_TIME={build_time}");
    }
}
