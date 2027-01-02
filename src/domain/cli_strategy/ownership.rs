//! Harness ownership of a binary (FR2): a harness counts as installed only
//! when the command found is its own. A command that really belongs to
//! another harness of the registry does not count — `agent` linked into
//! Grok's install resolves to Grok's binary, so Cursor is not installed
//! while Grok is.
//!
//! Judged over the whole set at once: a binary is "another harness's" only
//! when a peer's own command name matches it and the peer resolves to the
//! same real file. Two harnesses that share a path and whose command names
//! both match that file stay installed; nothing is ever judged alone.

use std::path::{Path, PathBuf};

use crate::domain::cli_config::{is_executable_file, CliConfig};

/// The installed verdict for each harness, in input order.
pub fn installed_flags(clis: &[CliConfig]) -> Vec<bool> {
    let resolved: Vec<Option<PathBuf>> = clis.iter().map(installed_path).collect();
    let claims: Vec<Claim<'_>> = clis
        .iter()
        .zip(&resolved)
        .map(|(cli, path)| Claim {
            name: &cli.name,
            binary: &cli.binary,
            path: path.as_deref(),
        })
        .collect();
    owned_flags(&claims)
}

/// One harness's claim on a resolved binary, for [`owned_flags`]: its name,
/// its registry command (`cli.binary`), and the real path it resolved to
/// (`None` when nothing executable was found).
#[derive(Debug, Clone, Copy)]
pub struct Claim<'a> {
    pub name: &'a str,
    pub binary: &'a str,
    pub path: Option<&'a Path>,
}

/// Per claim, whether the harness counts as installed: it resolved to a
/// file and that file is not another harness's own binary.
pub fn owned_flags(claims: &[Claim<'_>]) -> Vec<bool> {
    claims
        .iter()
        .map(|claim| match claim.path {
            None => false,
            Some(_) => !is_peer_binary(claim, claims),
        })
        .collect()
}

/// The names of the harnesses [`installed_flags`] counts as installed.
pub fn installed_names(clis: &[CliConfig]) -> std::collections::HashSet<String> {
    clis.iter()
        .zip(installed_flags(clis))
        .filter(|(_, installed)| *installed)
        .map(|(cli, _)| cli.name.clone())
        .collect()
}

/// The real (canonical) path of this harness's executable binary, if it has
/// one. A stale absolute path resolves `Ok` but names no file, so it is
/// `None` here.
fn installed_path(cli: &CliConfig) -> Option<PathBuf> {
    let (path, _) = cli.resolve().ok()?;
    if !is_executable_file(&path) {
        return None;
    }
    Some(std::fs::canonicalize(&path).unwrap_or(path))
}

/// True when `path` is the binary of a peer harness rather than of `cli`:
/// the file's name is a peer's own command name, `cli` does not own that
/// name, and that peer resolves to the same real file.
fn is_peer_binary(claim: &Claim<'_>, claims: &[Claim<'_>]) -> bool {
    let (Some(path), Some(file_name)) = (
        claim.path,
        claim
            .path
            .and_then(Path::file_name)
            .and_then(|n| n.to_str()),
    ) else {
        return false;
    };
    if bare_name(claim.binary) == file_name {
        return false;
    }
    claims.iter().any(|peer| {
        peer.name != claim.name && bare_name(peer.binary) == file_name && peer.path == Some(path)
    })
}

/// The command name of a harness binary: `/opt/grok/bin/grok` → `grok`.
fn bare_name(binary: &str) -> &str {
    Path::new(binary)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(binary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cli(name: &str, binary: &Path) -> CliConfig {
        serde_json::from_value(serde_json::json!({
            "name": name,
            "binary": binary.display().to_string(),
        }))
        .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn agent_linked_into_grok_is_not_installed_but_grok_is() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let grok = dir.path().join("grok");
        std::fs::write(&grok, "#!/bin/sh\necho grok 1.0\n").unwrap();
        make_executable(&grok);
        let agent = dir.path().join("agent");
        symlink(&grok, &agent).unwrap();

        let clis = vec![cli("cursor", &agent), cli("grok", &grok)];
        assert_eq!(installed_flags(&clis), vec![false, true]);
    }

    #[cfg(unix)]
    #[test]
    fn two_harnesses_sharing_a_file_named_after_neither_both_stay_installed() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("shared-bin");
        std::fs::write(&shared, "#!/bin/sh\n").unwrap();
        make_executable(&shared);
        let one = dir.path().join("one");
        let two = dir.path().join("two");
        symlink(&shared, &one).unwrap();
        symlink(&shared, &two).unwrap();

        let clis = vec![cli("one", &one), cli("two", &two)];
        assert_eq!(installed_flags(&clis), vec![true, true]);
    }

    #[test]
    fn missing_binary_is_not_installed() {
        let dir = tempfile::tempdir().unwrap();
        let clis = vec![cli("ghost", &dir.path().join("ghost"))];
        assert_eq!(installed_flags(&clis), vec![false]);
    }

    #[cfg(unix)]
    fn make_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}
