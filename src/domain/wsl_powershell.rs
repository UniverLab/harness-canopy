//! Finding Windows PowerShell from WSL.
//!
//! The daemon runs as a systemd user service whose PATH has no Windows
//! folders, so a bare `powershell.exe` cannot start there. On WSL the Windows
//! drives are mounted, usually under `/mnt` but not always, and each mount
//! shows up in `/proc/mounts` as a `X:\` source. This module finds the
//! PowerShell binary under one of those mounts.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const BARE_NAME: &str = "powershell.exe";
const RELATIVE_PATH: &str = "Windows/System32/WindowsPowerShell/v1.0/powershell.exe";

/// The program to start for Windows PowerShell: the bare name when it is on
/// PATH or this is not WSL, otherwise the full path under a mounted Windows
/// drive. Resolved once per process.
pub(crate) fn powershell_program() -> OsString {
    static PROGRAM: OnceLock<OsString> = OnceLock::new();
    PROGRAM.get_or_init(resolve_program).clone()
}

fn resolve_program() -> OsString {
    powershell_program_for_path(&std::env::var_os("PATH").unwrap_or_default())
}

/// The program the sender would start when `path` is its `PATH`: doctor uses
/// the daemon's captured PATH so it checks the same choice the daemon makes,
/// not the interactive shell's.
pub(crate) fn powershell_program_for_path(path: &OsStr) -> OsString {
    let wsl = is_wsl();
    let on_path = wsl && on_path_in(path, BARE_NAME);
    let mounts = if wsl && !on_path {
        std::fs::read_to_string("/proc/mounts").unwrap_or_default()
    } else {
        String::new()
    };
    resolve_program_with(wsl, on_path, &mounts, |candidate| candidate.is_file())
}

/// Pure form of [`powershell_program`]'s choice: the bare name off WSL or when
/// it is on PATH, otherwise the mounted PowerShell or the bare name again.
/// `mounts` and `exists` are injected so tests never touch the disk.
pub(crate) fn resolve_program_with(
    wsl: bool,
    on_path: bool,
    mounts: &str,
    exists: impl Fn(&Path) -> bool,
) -> OsString {
    if !wsl || on_path {
        return BARE_NAME.into();
    }
    pick_powershell(mounts, exists).map_or_else(|| BARE_NAME.into(), PathBuf::into_os_string)
}

fn is_wsl() -> bool {
    std::fs::read_to_string("/proc/version")
        .is_ok_and(|version| version.to_lowercase().contains("microsoft"))
}

fn on_path_in(path: &OsStr, name: &str) -> bool {
    !path.is_empty() && std::env::split_paths(path).any(|dir| dir.join(name).is_file())
}

/// Pick the PowerShell binary from a mount table: the first Windows drive
/// (a `X:\` source on a `9p` or `drvfs` mount) whose PowerShell exists under
/// its mount point. `exists` is injected so tests never touch the disk.
pub(crate) fn pick_powershell(mounts: &str, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    mounts
        .lines()
        .filter_map(parse_drive_mount)
        .find_map(|mountpoint| {
            let candidate = mountpoint.join(RELATIVE_PATH);
            exists(&candidate).then_some(candidate)
        })
}

/// The decoded mount point of a Windows drive row such as
/// `D:\ /mnt/d drvfs rw,... 0 0`; `None` for every other mount. The kernel
/// escapes the backslash, so the source reads `D:\134` in the real table.
fn parse_drive_mount(line: &str) -> Option<PathBuf> {
    let mut fields = line.split_whitespace();
    let source = unescape_mount_field(fields.next()?);
    let mountpoint = fields.next()?;
    let fstype = fields.next()?;
    let is_drive = source.len() == 3
        && source.as_bytes()[0].is_ascii_alphabetic()
        && source.as_bytes()[1] == b':'
        && source.ends_with('\\');
    let is_windows_fs = matches!(fstype, "9p" | "drvfs");
    (is_drive && is_windows_fs).then(|| PathBuf::from(unescape_mount_field(mountpoint)))
}

/// Undo the kernel's octal escaping in `/proc/mounts` fields: `\040` is a
/// space, `\011` a tab, `\012` a newline and `\134` a backslash.
fn unescape_mount_field(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match octal_escape(&bytes[i..]) {
            Some(byte) => {
                out.push(byte);
                i += 4;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The byte encoded by a leading `\ooo` escape, when one starts `bytes`.
fn octal_escape(bytes: &[u8]) -> Option<u8> {
    let digits = bytes.get(1..4)?;
    if bytes[0] != b'\\' || !digits.iter().all(|d| (b'0'..=b'7').contains(d)) {
        return None;
    }
    digits
        .iter()
        .try_fold(0u16, |acc, d| Some(acc * 8 + u16::from(d - b'0')))
        .and_then(|value| u8::try_from(value).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    const D_DRIVE: &str = "/mnt/d/Windows/System32/WindowsPowerShell/v1.0/powershell.exe";

    #[test]
    fn finds_powershell_on_a_drive_mounted_outside_mnt_c() {
        let mounts = "C:\\ /mnt/c 9p rw 0 0\nD:\\ /mnt/d drvfs rw,noatime 0 0\n";
        let found = pick_powershell(mounts, |path| path == Path::new(D_DRIVE));
        assert_eq!(found, Some(PathBuf::from(D_DRIVE)));
    }

    /// The row WSL2 really prints: the kernel escapes the drive's backslash
    /// and an unrelated 9p mount comes first.
    #[test]
    fn finds_powershell_in_the_row_the_kernel_prints() {
        let mounts = "drivers /usr/lib/wsl/drivers 9p ro,nosuid 0 0\n\
                      C:\\134 /mnt/c 9p rw,noatime,aname=drvfs;path=C:\\;uid=1000 0 0\n";
        let expected = "/mnt/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe";
        let found = pick_powershell(mounts, |path| path == Path::new(expected));
        assert_eq!(found, Some(PathBuf::from(expected)));
    }

    #[test]
    fn decodes_an_octal_space_in_the_mount_point() {
        let mounts = "E:\\ /mnt/my\\040drive 9p rw 0 0\n";
        let expected = "/mnt/my drive/Windows/System32/WindowsPowerShell/v1.0/powershell.exe";
        let found = pick_powershell(mounts, |path| path == Path::new(expected));
        assert_eq!(found, Some(PathBuf::from(expected)));
    }

    #[test]
    fn ignores_mounts_that_are_not_windows_drives() {
        let mounts = "/dev/sdb /mnt/d ext4 rw 0 0\n\
                       tmpfs /mnt/d tmpfs rw 0 0\n\
                       D:\\ /mnt/d/nested other rw 0 0\n";
        assert_eq!(pick_powershell(mounts, |_| true), None);
    }

    #[test]
    fn returns_none_when_no_drive_holds_powershell() {
        let mounts = "C:\\ /mnt/c 9p rw 0 0\nD:\\ /mnt/d drvfs rw 0 0\n";
        assert_eq!(pick_powershell(mounts, |_| false), None);
    }

    #[test]
    fn octal_escape_decodes_only_complete_octal_sequences() {
        assert_eq!(octal_escape(b"\\040x"), Some(b' '));
        assert_eq!(octal_escape(b"\\134"), Some(b'\\'));
        assert_eq!(octal_escape(b"\\09x"), None);
        assert_eq!(octal_escape(b"\\40"), None);
        assert_eq!(octal_escape(b"x040"), None);
    }
}
