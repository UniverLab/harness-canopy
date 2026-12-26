//! Glibc 2.35 floor gate: `scripts/check-linux-glibc.sh` rejects a Linux
//! binary that needs a newer glibc or that does not run under Debian 12
//! (bookworm), and `release.yml` wires it in before anything is published.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn script() -> PathBuf {
    repo_root().join("scripts/check-linux-glibc.sh")
}

/// Temp dir with `objdump`/`docker` shims first on PATH plus a fake binary.
/// The shims never touch the network: `objdump` prints `FIXTURE_OBJDUMP`,
/// `docker` logs its args to `FIXTURE_LOG` and passes or fails on
/// `FIXTURE_DOCKER`.
struct Fixture {
    dir: PathBuf,
}

fn make_executable(path: &Path) {
    let mut perms = std::fs::metadata(path)
        .expect("fixture file must exist")
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).expect("fixture file must be chmoddable");
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("glibc-gate-{}-{tag}", std::process::id()));
        let bin = dir.join("bin");
        let pkg = dir.join("pkg");
        std::fs::create_dir_all(&bin).expect("fixture bin/ must be creatable");
        std::fs::create_dir_all(&pkg).expect("fixture pkg/ must be creatable");
        std::fs::write(
            bin.join("objdump"),
            "#!/bin/sh\nprintf '%s' \"${FIXTURE_OBJDUMP:-}\"\n",
        )
        .expect("objdump shim must be writable");
        std::fs::write(
            bin.join("docker"),
            "#!/bin/sh\necho \"$@\" >> \"$FIXTURE_LOG\"\nif [ \"${FIXTURE_DOCKER:-pass}\" = pass ]; then exit 0; fi\necho 'GLIBC_2.38 not found' >&2\nexit 1\n",
        )
        .expect("docker shim must be writable");
        let target = pkg.join("canopy");
        std::fs::write(&target, "fake binary\n").expect("fake binary must be writable");
        make_executable(&target);
        make_executable(&bin.join("objdump"));
        make_executable(&bin.join("docker"));
        // Start the docker-call log empty: the dir name reuses the process
        // id, so a previous crashed run could otherwise leave stale lines
        // behind and the --version/--help assertion would prove nothing.
        std::fs::write(dir.join("docker.log"), "").expect("docker log must be writable");
        Self { dir }
    }

    fn binary(&self) -> PathBuf {
        self.dir.join("pkg/canopy")
    }

    fn docker_log(&self) -> String {
        std::fs::read_to_string(self.dir.join("docker.log")).unwrap_or_default()
    }

    fn run(&self, objdump_out: &str, docker_mode: &str) -> std::process::Output {
        self.run_on(&self.binary(), objdump_out, docker_mode)
    }

    fn run_on(&self, arg: &Path, objdump_out: &str, docker_mode: &str) -> std::process::Output {
        let path = format!(
            "{}:{}",
            self.dir.join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        Command::new("bash")
            .arg(script())
            .arg(arg)
            .env("PATH", path)
            .env("FIXTURE_OBJDUMP", objdump_out)
            .env("FIXTURE_DOCKER", docker_mode)
            .env("FIXTURE_LOG", self.dir.join("docker.log"))
            .output()
            .expect("the glibc gate script must run under bash")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

#[test]
fn passes_on_floor_with_bookworm_ok() {
    let fixture = Fixture::new("pass");
    let out = fixture.run("GLIBC_2.2.5\nGLIBC_2.35\n", "pass");
    assert!(
        out.status.success(),
        "2.35 with a working bookworm run must pass:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let log = fixture.docker_log();
    assert!(
        log.contains("--version") && log.contains("--help"),
        "the script must try both --version and --help under bookworm, got:\n{log}"
    );
}

#[test]
fn fails_above_floor() {
    let fixture = Fixture::new("high");
    let out = fixture.run("GLIBC_2.2.5\nGLIBC_2.38\n", "pass");
    assert!(
        !out.status.success(),
        "a binary needing GLIBC_2.38 must fail the gate"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("GLIBC_2.38"),
        "the failure must name the offending version, got:\n{stderr}"
    );
}

#[test]
fn fails_when_glibc_unreadable() {
    let fixture = Fixture::new("empty");
    let out = fixture.run("", "pass");
    assert!(
        !out.status.success(),
        "a binary with no readable GLIBC requirement must fail the gate"
    );
}

#[test]
fn fails_on_missing_binary() {
    let fixture = Fixture::new("missing");
    let out = fixture.run_on(&fixture.dir.join("pkg/absent"), "GLIBC_2.35\n", "pass");
    assert!(!out.status.success(), "a missing binary must fail the gate");
}

#[test]
fn fails_when_bookworm_run_fails() {
    let fixture = Fixture::new("bookworm");
    let out = fixture.run("GLIBC_2.35\n", "fail");
    assert!(
        !out.status.success(),
        "a binary that does not run under bookworm must fail the gate"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("bookworm"),
        "the failure must name bookworm, got:\n{stderr}"
    );
}

#[test]
fn release_workflow_gates_glibc_floor() {
    let text = std::fs::read_to_string(repo_root().join(".github/workflows/release.yml"))
        .expect("release.yml must exist");
    for needle in [
        "df7118726454f49e135bbbaa0341322440b5ce25",
        "linux-runner: ubuntu-22.04",
        "linux-verify-script: scripts/check-linux-glibc.sh",
        "linux-glibc-smoke",
        "needs: [release, linux-glibc-smoke]",
        "scripts/check-linux-glibc.sh",
    ] {
        assert!(text.contains(needle), "release.yml must contain `{needle}`");
    }
}

#[test]
fn verify_script_checks_floor_and_bookworm() {
    let text = std::fs::read_to_string(repo_root().join("scripts/check-linux-glibc.sh"))
        .expect("scripts/check-linux-glibc.sh must exist");
    for needle in ["GLIBC_2.35", "debian:bookworm-slim", "--version", "--help"] {
        assert!(
            text.contains(needle),
            "check script must contain `{needle}`"
        );
    }
}

#[test]
fn docs_state_glibc_floor() {
    let text = std::fs::read_to_string(repo_root().join("docs/installation.md"))
        .expect("docs/installation.md must exist");
    for needle in ["glibc 2.35", "Debian 12", "Ubuntu 22.04"] {
        assert!(
            text.contains(needle),
            "installation.md must state `{needle}`"
        );
    }
    assert!(
        !text.contains("glibc 2.39"),
        "installation.md must no longer claim a 2.39 floor"
    );
}
