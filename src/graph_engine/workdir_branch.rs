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
