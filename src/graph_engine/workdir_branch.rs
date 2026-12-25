/// The branch checked out in `workdir`: the short branch name, or
/// `detached@<sha>` for a detached HEAD (the short hash, so an unchanged
/// detached checkout compares equal while a moved one still blocks). `None`
/// when it isn't a git repo (or git otherwise fails) — never errors the
/// caller. Synchronous (`std::process`) so the sync run-workdir resolve in
/// `lifecycle.rs` can call it without going async; git is a fast local call.
pub(crate) fn capture_workdir_branch(workdir: &str) -> Option<String> {
    let named = std::process::Command::new("git")
        .args(["symbolic-ref", "--short", "-q", "HEAD"])
        .current_dir(workdir)
        .output()
        .ok()?;
    if named.status.success() {
        let branch = String::from_utf8_lossy(&named.stdout).trim().to_string();
        if !branch.is_empty() {
            return Some(branch);
        }
    }
    let sha = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(workdir)
        .output()
        .ok()?;
    if !sha.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&sha.stdout).trim().to_string();
    (!sha.is_empty()).then_some(format!("detached@{sha}"))
}

/// Runs `git <args>` in `workdir` and returns its trimmed stdout, or `None`
/// when git fails or prints nothing (detached HEAD, non-git directory).
fn git_line(workdir: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(workdir)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!line.is_empty()).then_some(line)
}

/// The short name of the branch checked out in `workdir`, or `None` when
/// HEAD is detached or `workdir` is not a readable git repository.
fn current_branch_name(workdir: &str) -> Option<String> {
    git_line(workdir, &["symbolic-ref", "--short", "-q", "HEAD"])
}

/// The remote's default branch (`refs/remotes/origin/HEAD` without the
/// `origin/` prefix), or `None` when the remote default is not known.
fn remote_default_branch(workdir: &str) -> Option<String> {
    let full = git_line(
        workdir,
        &["symbolic-ref", "--short", "-q", "refs/remotes/origin/HEAD"],
    )?;
    Some(full.strip_prefix("origin/").unwrap_or(&full).to_string())
}

/// Whether `branch` is the repository's default: the remote's default when
/// known, otherwise `main` or `master`.
fn is_default_branch(branch: &str, remote_default: Option<&str>) -> bool {
    match remote_default {
        Some(default) => branch == default,
        None => branch == "main" || branch == "master",
    }
}

/// Preflight warning for a working copy sitting on the default branch, where
/// commit nodes push. `None` for any other branch, a detached HEAD, a non-git
/// directory or an unreadable repository. Advisory only: never blocks a run.
pub(crate) fn default_branch_warning(workdir: &str) -> Option<serde_json::Value> {
    let branch = current_branch_name(workdir)?;
    let remote = remote_default_branch(workdir);
    if !is_default_branch(&branch, remote.as_deref()) {
        return None;
    }
    Some(serde_json::json!({
        "branch": branch,
        "workdir": workdir,
        "warning": format!(
            "Workdir '{workdir}' is on the default branch '{branch}'; commit nodes push to it. The run is not blocked."
        ),
    }))
}

#[cfg(test)]
mod default_branch_tests {
    use super::*;

    fn git(dir: &std::path::Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "canopy-test")
            .env("GIT_AUTHOR_EMAIL", "canopy-test@example.invalid")
            .env("GIT_COMMITTER_NAME", "canopy-test")
            .env("GIT_COMMITTER_EMAIL", "canopy-test@example.invalid")
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?} failed");
    }

    fn repo_on(branch: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        git(dir.path(), &["init", "-q", "-b", "main"]);
        git(dir.path(), &["commit", "-q", "--allow-empty", "-m", "init"]);
        if branch != "main" {
            git(
                dir.path(),
                &["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")],
            );
        }
        dir
    }

    fn path_str(dir: &tempfile::TempDir) -> &str {
        dir.path().to_str().expect("utf-8 path")
    }

    #[test]
    fn default_branch_main_is_detected_without_remote() {
        let dir = repo_on("main");
        assert_eq!(current_branch_name(path_str(&dir)).as_deref(), Some("main"));
        let warning = default_branch_warning(path_str(&dir)).expect("warning on main");
        assert_eq!(warning["branch"], "main");
        assert_eq!(warning["workdir"], path_str(&dir));
        assert!(warning["warning"]
            .as_str()
            .unwrap()
            .contains("default branch 'main'"));
    }

    #[test]
    fn default_branch_master_is_detected_without_remote() {
        let dir = repo_on("master");
        assert_eq!(
            current_branch_name(path_str(&dir)).as_deref(),
            Some("master")
        );
        let warning = default_branch_warning(path_str(&dir)).expect("warning on master");
        assert_eq!(warning["branch"], "master");
    }

    #[test]
    fn feature_branch_produces_no_warning() {
        let dir = repo_on("feat");
        assert_eq!(current_branch_name(path_str(&dir)).as_deref(), Some("feat"));
        assert!(default_branch_warning(path_str(&dir)).is_none());
    }

    #[test]
    fn detached_head_produces_no_warning() {
        let dir = repo_on("main");
        git(dir.path(), &["checkout", "-q", "--detach"]);
        assert!(current_branch_name(path_str(&dir)).is_none());
        assert!(default_branch_warning(path_str(&dir)).is_none());
    }

    #[test]
    fn non_git_directory_produces_no_warning() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(current_branch_name(path_str(&dir)).is_none());
        assert!(default_branch_warning(path_str(&dir)).is_none());
    }

    #[test]
    fn remote_default_overrides_main_and_master_names() {
        let dir = repo_on("main");
        git(
            dir.path(),
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/develop",
            ],
        );
        assert_eq!(
            remote_default_branch(path_str(&dir)).as_deref(),
            Some("develop")
        );
        assert!(default_branch_warning(path_str(&dir)).is_none());

        git(dir.path(), &["symbolic-ref", "HEAD", "refs/heads/develop"]);
        let warning = default_branch_warning(path_str(&dir)).expect("warning on develop");
        assert_eq!(warning["branch"], "develop");
    }
}
