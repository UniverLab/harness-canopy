//! Registry-driven CLI configuration.
//!
//! All CLI definitions come from the canopy registry (`platforms.json`).
//! During setup, available CLIs are detected and saved to `~/.canopy/cli_config.json`.
//! The executor uses this saved config to build commands dynamically --
//! no hard-coded strategies needed.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// Complete CLI definition from the registry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CliConfig {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub binary: String,
    #[serde(default)]
    pub headless_mode: String,
    /// False marks a platform that can only host a live interactive session
    /// (no headless/print mode), e.g. freebuff v0.1.2. Such platforms stay
    /// available for interactive sessions but must never run a graph node or
    /// answer a probe. Defaults to true so every existing platform is
    /// unchanged.
    #[serde(default = "default_headless")]
    pub headless: bool,
    /// CT26: true marks a platform whose default keybinding exits the app on a
    /// SINGLE Ctrl+C (opencode; claude needs two). For such a platform the TUI
    /// swallows the first Ctrl+C of an interactive session and shows a confirm
    /// hint instead — see `tui::event::ctrl_c`. Defaults to false so every
    /// registry entry that never mentions it keeps today's forwarding.
    #[serde(default = "default_ctrl_c_exits")]
    pub ctrl_c_exits: bool,
    #[serde(default)]
    pub model_flag: Option<String>,
    #[serde(default)]
    pub supports_working_dir: bool,
    #[serde(default)]
    pub working_dir_flag: Option<String>,
    #[serde(default)]
    pub env_vars: std::collections::HashMap<String, String>,
    /// Arguments to pass when launching in interactive (TUI) mode.
    #[serde(default)]
    pub interactive_args: Option<String>,
    /// Fallback interactive args if the primary mode fails to start (e.g. `kiro-cli --tui` → `kiro-cli chat`).
    #[serde(default)]
    pub fallback_interactive_args: Option<String>,
    /// Arguments to pass when launching in resume mode (most recent session).
    #[serde(default)]
    pub resume_args: Option<String>,
    /// Subcommand/args to run to list sessions, e.g. `"session list"`.
    /// When set, the new-agent dialog shows a canopy-side session picker.
    #[serde(default)]
    pub session_list_cmd: Option<String>,
    /// Flag to resume a specific session by ID, e.g. `"--session"`.
    /// The session ID is appended as the next argument.
    #[serde(default)]
    pub session_resume_cmd: Option<String>,
    /// Flag that SETS the session id when spawning a NEW headless session,
    /// e.g. `"--session-id"` on claude/gemini/qwen/copilot. Canopy mints a
    /// UUID, passes it after this flag, and records it on the graph run so
    /// the session can be resumed later. Preferred capture strategy: the id
    /// is known before the process even starts, so nothing has to be parsed
    /// from output or session listings.
    #[serde(default)]
    pub session_id_set_flag: Option<String>,
    /// Extra args appended to [`session_list_cmd`] to make its output
    /// machine-readable and stable, e.g. `"--format json"` (opencode/mimo/
    /// kilo) or `"--json"` (cn). Used by the list-after-run session id
    /// capture (RS1 phase 2): platforms that cannot set the id at spawn but
    /// can list their sessions get their id diffed out of two list snapshots.
    /// Optional — capture only runs when this and [`session_id_pattern`] are
    /// both set (and [`session_id_set_flag`] is not, which takes precedence).
    ///
    /// [`session_list_cmd`]: Self::session_list_cmd
    /// [`session_id_pattern`]: Self::session_id_pattern
    /// [`session_id_set_flag`]: Self::session_id_set_flag
    #[serde(default)]
    pub session_list_format_args: Option<String>,
    /// Regex applied to the session-list command's stdout to extract session
    /// ids for list-after-run capture (RS1 phase 2). Capture group 1 is the
    /// id when the pattern has one; otherwise the whole match. Kept generic
    /// so nothing platform-specific leaks into Rust — every supported CLI
    /// emits JSON with an `"id"` key, so the shared value
    /// `"id"\s*:\s*"([^"]+)"` works for all of them. Optional; see
    /// [`session_list_format_args`] for when capture runs.
    ///
    /// [`session_list_format_args`]: Self::session_list_format_args
    #[serde(default)]
    pub session_id_pattern: Option<String>,
    /// Flag that sets the session's human-readable title when spawning a new
    /// headless session, e.g. `"--title"`. When present, the headless command
    /// gets `<flag> canopy-<run_id>` so the session can be found by title
    /// later (for platforms that don't record the session id at spawn).
    /// Optional — a platform without it keeps today's behaviour.
    #[serde(default)]
    pub session_title_flag: Option<String>,
    /// Subcommand/args that list this platform's sessions as a JSON array of
    /// objects with `id` and `title`, e.g. `["session", "list", "--format",
    /// `"json"]`. Used to find a session by title when the id was not
    /// captured at spawn. Optional.
    #[serde(default)]
    pub session_list_args: Option<Vec<String>>,
    /// Subcommand/args that interrupt/end a session by id, e.g.
    /// `["api", "session.interrupt", "--param", "sessionID={session_id}"]`.
    /// `{session_id}` is replaced with the session id. Optional — a platform
    /// without it keeps today's behaviour.
    #[serde(default)]
    pub session_end_args: Option<Vec<String>>,
    /// Subcommand/args that make this CLI print its own available model ids,
    /// one passable id per line (e.g. opencode's `models` → `opencode/big-pickle`,
    /// `opencode-go/glm-5.2`). When set, `harness models` uses this enumeration as
    /// the authoritative, guaranteed-passable catalog for the platform: each
    /// line is the literal string the model flag accepts, prefix and all —
    /// which models.dev cannot know for a universal gateway (it carries neither
    /// the `provider/model` form the CLI requires nor the gateway's private zen
    /// catalog). Registry-driven so nothing is inferred from the CLI name; the
    /// enumeration is cached like the models.dev catalog and never runs on the
    /// hot path.
    #[serde(default)]
    pub models_list_cmd: Option<String>,
    /// Command + expected substring that proves the resolved binary is this platform.
    /// When `None`, no verification is done (backward compatible).
    /// `cmd` is shell-words-split and appended to the resolved binary, e.g. `"--version"`.
    /// `contains` is matched case-insensitively against combined stdout+stderr.
    /// Example (registry): `identity_check = { cmd = "--version", contains = "blackbox" }`
    ///
    /// Diagnosis-only (probe/doctor, CB44) — never run on dispatch. CB85's
    /// `identity_args`/`identity_pattern` below are the dispatch-enforced pair.
    #[serde(default)]
    pub identity_check: Option<IdentityCheck>,
    /// CB85: argv that makes the resolved binary prove it is this platform,
    /// run as `<binary> <identity_args...>` (e.g. `["--version"]`). Paired
    /// with `identity_pattern`: both must be set (and non-empty) for the
    /// check to run.
    #[serde(default)]
    pub identity_args: Option<Vec<String>>,
    /// CB85: regex the combined stdout+stderr of
    /// `<binary> <identity_args>` must match (e.g.
    /// `(?i)blackbox ai|blackboxai`). A mismatch or a 5 s timeout makes the
    /// platform "not installed" — `<platform>: '<path>' is not
    /// <platform_display> (identity check failed: <first line of its
    /// output>)` — on every surface that resolves the platform's binary
    /// (probe, node dispatch, `agent_edit add` validation, doctor). The verdict
    /// is cached per resolved path + mtime for the daemon's lifetime.
    #[serde(default)]
    pub identity_pattern: Option<String>,
    /// RGB accent color for this CLI's agents in the TUI.
    #[serde(default)]
    pub accent_color: Option<[u8; 3]>,
    /// Substrings of the visible screen that mark a startup question the
    /// harness asks before it is ready for input (e.g. a folder-trust
    /// prompt). Matched case-insensitively against the plain screen text;
    /// an empty list means the harness declares no startup question and
    /// only the drawn-screen + quiet conditions gate the first prompt.
    #[serde(default)]
    pub startup_question_patterns: Vec<String>,
    /// Flag to pass to disable approval prompts (yolo/autonomous mode).
    #[serde(default)]
    pub yolo_flag: Option<String>,
    /// Flag that non-interactively trusts the run's working directory for
    /// this invocation, e.g. mistral's `--trust`. Some harnesses refuse to
    /// load project configuration (including MCP server declarations) from
    /// a directory they haven't been told to trust, and — critically — exit
    /// 0 with empty output instead of failing loudly when that happens
    /// (2026-08-13 `gitkit-composition` incident). `None` for harnesses with
    /// no such concept. Passing this flag is always opt-in per node
    /// (`node.config["trust_workdir"]`), never a default, since trusting a
    /// directory changes what the harness will execute there.
    #[serde(default)]
    pub trust_flag: Option<String>,
    /// Path to the custom instructions file (e.g. `.github/copilot-instructions.md`).
    #[serde(default)]
    pub instruction_file: Option<String>,
    /// When true, the composed prompt is written to a temp file and piped in
    /// via stdin instead of being passed as a command-line argument, keeping
    /// argv small and fixed-size regardless of prompt size. Only set this for
    /// CLIs that read the prompt from stdin when none is given as an argument
    /// (e.g. `claude -p`). Defaults to `false` (legacy argv behavior), since
    /// most CLIs require the prompt as a positional argument.
    #[serde(default)]
    pub prompt_via_stdin: bool,
    /// Milliseconds to wait after a prompt-builder paste completes before
    /// writing the submit keystroke. `None` uses the built-in default (see
    /// [`PasteSubmitSpec`]). Set this for harnesses whose bracketed-paste
    /// handling needs longer to settle before it will treat the next
    /// keypress as a distinct Enter rather than folding it into the pasted
    /// text.
    #[serde(default)]
    pub paste_submit_delay_ms: Option<u64>,
    /// Key written to submit a prompt-builder paste: `"cr"` (default) or
    /// `"lf"`.
    #[serde(default)]
    pub paste_submit_key: Option<String>,
    /// Number of times to write the submit keystroke, each after its own
    /// settle delay. Some composers need a second Enter to actually submit
    /// rather than just closing multi-line entry. Defaults to 1.
    #[serde(default = "default_paste_submit_presses")]
    pub paste_submit_presses: u8,
    /// Declarative template for argv assembly. Whitespace-separated tokens;
    /// each token may contain `{{marker}}` (required) or `{{marker?}}`
    /// (optional) placeholders. Markers: `{{prompt}}`, `{{model}}`,
    /// `{{effort}}`, `{{mcp_config}}`, `{{session_id}}`, `{{session_flag}}`,
    /// `{{workdir}}`. Headless mode flags (`headless_mode`) are always
    /// prepended before the template tokens; they are not part of the
    /// template. When `None`, falls back to the legacy fixed-order assembly
    /// (backward compat for platforms not yet migrated).
    ///
    /// Substitution rules:
    /// - A token containing any unavailable REQUIRED marker (`{{marker}}`)
    ///   is dropped entirely.
    /// - An unavailable OPTIONAL marker (`{{marker?}}`) is removed from its
    ///   token along with the literal text bound to it — the run of
    ///   non-marker characters immediately before it inside the token
    ///   (e.g. the `#` in `{{model}}#{{effort?}}`) — and the rest of the
    ///   token still renders from its remaining markers.
    /// - A token that renders empty (all its markers were optional and
    ///   unavailable) is dropped entirely, same as a required-marker drop.
    /// - A literal flag token (starts with `-`) immediately followed by a
    ///   dropped token is also dropped (prevents orphan flags).
    /// - A token like `--flag={{marker}}` is dropped as a unit if the marker
    ///   is unavailable (no orphan flag possible).
    /// - A token like `{{model}}[effort={{effort}}]` is dropped if either
    ///   marker is unavailable; if both are available, the result is one
    ///   argv word (no shell reinterpretation).
    /// - `{{model}}` must always stay required in a model-bearing token —
    ///   spelling it `{{model?}}` is rejected (see
    ///   `CliStrategy::unsafe_optional_model_token`): it would let the
    ///   model argument silently vanish when model is absent.
    #[serde(default)]
    pub invocation_template: Option<String>,
    /// Declarative effort support. See [`EffortDeclaration`].
    #[serde(default)]
    pub effort_declaration: Option<EffortDeclaration>,
    /// CM30: infra-retry budget for every agent node/member dispatched on
    /// this platform, absent a more specific override (node config, ensemble
    /// default, member override — see `graph_engine::resolve_node_infra_config`).
    /// `None` means "defer to the engine default" (`DEFAULT_INFRA_RETRY_LIMIT`
    /// = 2). Read fresh from `~/.canopy/config.toml` on every dispatch — no
    /// caching, no daemon restart needed to pick up an edit.
    #[serde(default)]
    pub infra_retry_limit: Option<u32>,
    /// CM30: see `infra_retry_limit`. `None` defers to
    /// `DEFAULT_INFRA_CRASH_MAX_SECONDS` (60).
    #[serde(default)]
    pub infra_crash_max_seconds: Option<u64>,
    /// CM30: see `infra_retry_limit`. `None` defers to
    /// `DEFAULT_INFRA_BACKOFF_SECONDS` (30).
    #[serde(default)]
    pub infra_backoff_seconds: Option<u64>,
    /// Extra headless flags for decision-model invocation (CB88), e.g. `"-p"`
    /// for commandcode (`cmd -p -m <model>`, request JSON on stdin). `None`
    /// means this platform offers no decision-model invocation; router nodes
    /// with `decision: true` on it are refused. Registry-driven, `#[serde(default)]`.
    #[serde(default)]
    pub decision_args: Option<String>,
    /// Human product identity from the registry (canopy-registry PR #2).
    /// Optional: hand-added or pre-PR#2 entries lack them and render as slug.
    /// Identity/matching/storage always use `name`; these are display-only.
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub tool_name: Option<String>,
}

/// Hand-written (not derived) so [`CliConfig::headless`] defaults to `true`,
/// matching its serde default: a default-constructed `CliConfig` means an
/// ordinary headless-capable platform, exactly like one deserialized from a
/// registry entry that never mentions the field. Leaving the derived
/// `Default` (which would give `headless = false`) would make every
/// test/fixture that builds a platform with `..Default::default()` look
/// interactive-only. Every other field keeps the derived default —
/// including `paste_submit_presses = 0` (the serde default is 1, applied
/// only on deserialization).
impl Default for CliConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            binary: String::new(),
            headless_mode: String::new(),
            headless: true,
            ctrl_c_exits: false,
            model_flag: None,
            supports_working_dir: false,
            working_dir_flag: None,
            env_vars: std::collections::HashMap::new(),
            interactive_args: None,
            fallback_interactive_args: None,
            resume_args: None,
            session_list_cmd: None,
            session_resume_cmd: None,
            session_id_set_flag: None,
            session_list_format_args: None,
            session_id_pattern: None,
            session_title_flag: None,
            session_list_args: None,
            session_end_args: None,
            models_list_cmd: None,
            identity_check: None,
            identity_args: None,
            identity_pattern: None,
            accent_color: None,
            startup_question_patterns: Vec::new(),
            yolo_flag: None,
            trust_flag: None,
            instruction_file: None,
            prompt_via_stdin: false,
            paste_submit_delay_ms: None,
            paste_submit_key: None,
            paste_submit_presses: 0,
            invocation_template: None,
            effort_declaration: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
            decision_args: None,
            provider: None,
            tool_name: None,
        }
    }
}

/// Display string for a platform slug: "Provider · Tool" when both known,
/// "Tool" when only tool known, slug otherwise. Pure; never used for matching.
pub fn platform_display_name(
    slug: &str,
    provider: Option<&str>,
    tool_name: Option<&str>,
) -> String {
    let provider = provider.map(str::trim).filter(|s| !s.is_empty());
    let tool_name = tool_name.map(str::trim).filter(|s| !s.is_empty());
    match (provider, tool_name) {
        (Some(p), Some(t)) => format!("{p} · {t}"),
        (None, Some(t)) => t.to_string(),
        _ => {
            if slug.is_empty() {
                tool_name.or(provider).unwrap_or("unknown").to_string()
            } else {
                slug.to_string()
            }
        }
    }
}

/// Identity check proving the resolved binary is the intended AI CLI.
///
/// `cmd` is shell-words-split and appended to the resolved binary path
/// (e.g. `"--version"`); `contains` must appear (case-insensitively) in the
/// combined stdout+stderr for the binary to be accepted. Diagnosis-only
/// (probe/doctor, CB44) — never run on dispatch.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IdentityCheck {
    pub cmd: String,
    pub contains: String,
}

/// How this CLI exposes reasoning-effort control.
/// `None` = not yet declared (legacy compat); `Some` with empty `values`
/// = explicitly not supported; `Some` with values = supported.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct EffortDeclaration {
    /// The flag/form used to pass effort. Examples:
    /// - `"--effort"` (claude) — simple flag, value as next arg
    /// - `"-c"` (codex) — value is `'model_reasoning_effort="{{effort}}"'`
    /// - `""` (platforms that don't support effort)
    #[serde(default)]
    pub form: Option<String>,
    /// The values this CLI accepts, e.g. `["low", "medium", "high"]`.
    /// Empty = not supported.
    #[serde(default)]
    pub values: Vec<String>,
}

/// The one place the "why `effort = value` won't apply on `platform`" wording
/// is produced. `None` means it WILL apply. Every surface that reports
/// non-application — the graph run record, `graph_control`, the background
/// agent log — goes through this so the message can never drift between them
/// (the CM7 pre-mortem: a notice that says one thing here and another there
/// is a notice someone stops trusting).
pub fn effort_rejection_reason(
    declaration: Option<&EffortDeclaration>,
    platform: &str,
    value: &str,
) -> Option<String> {
    match declaration {
        None => Some(format!("platform '{platform}' does not support effort")),
        Some(d) if d.values.is_empty() => {
            Some(format!("platform '{platform}' does not support effort"))
        }
        Some(d) if d.values.iter().any(|v| v == value) => None,
        Some(d) => Some(format!(
            "value '{value}' not in platform's accepted values: [{}]",
            d.values.join(", ")
        )),
    }
}

/// Whether `model_flag` names a real model-selection flag. `None` (the
/// platform never declared one) and a blank string (CB34 — antigravity's
/// `model_flag = ""`, which was being emitted as a stray empty argv word the
/// CLI rejects before the run starts) both mean "this platform cannot select
/// a model explicitly". The invocation path, the probe and `graph_control`
/// all read this one function so they can never disagree.
pub fn model_flag_selects_model(model_flag: Option<&str>) -> bool {
    matches!(model_flag, Some(f) if !f.trim().is_empty())
}

/// The one place the "why `model = value` won't apply on `platform`" wording
/// is produced, mirroring [`effort_rejection_reason`]. `None` means the model
/// WILL be applied. `Some(msg)` names both the platform and the model that
/// was asked for and could not be honoured — never a silent drop, never a
/// silent fallback to a default.
pub fn model_rejection_reason(
    model_flag: Option<&str>,
    platform: &str,
    model: &str,
) -> Option<String> {
    if model_flag_selects_model(model_flag) {
        None
    } else {
        Some(format!(
            "platform '{platform}' cannot select a model; requested model '{model}' was not applied"
        ))
    }
}

/// The single wording every interactive-only rejection uses — a platform
/// whose registry entry sets `headless = false` (freebuff v0.1.2). Produced
/// here so `graph_node`/`graph_node`, the ensemble handlers,
/// `agent_edit add`, `harness probe` and `graph_control` can never drift apart on
/// the message a caller sees (CM35).
pub fn interactive_only_reason(platform: &str) -> String {
    format!("platform '{platform}' is interactive-only (no headless mode)")
}

/// serde default for [`CliConfig::headless`]: a platform is headless-capable
/// unless its registry entry explicitly says otherwise, so the field's
/// absence leaves every existing platform's behaviour unchanged.
fn default_headless() -> bool {
    true
}

/// serde default for [`CliConfig::ctrl_c_exits`]: a platform exits on a single
/// Ctrl+C only when its registry entry says so, so the field's absence leaves
/// every existing platform's forwarding unchanged.
fn default_ctrl_c_exits() -> bool {
    false
}

fn default_paste_submit_presses() -> u8 {
    1
}

/// Registry-driven paste+submit behavior for delivering a prompt-builder
/// prompt to an interactive session as a SUBMITTED message, not just pending
/// input sitting in the target's input box. Resolved from [`CliConfig`]
/// metadata — add fields there for a harness that needs different behavior;
/// never hardcode a CLI name at a call site to pick this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteSubmitSpec {
    pub settle: std::time::Duration,
    pub submit_key: &'static [u8],
    pub presses: u8,
}

/// Small, constant settle delay between the pasted block and the submit
/// keystroke: long enough that a TUI's bracketed-paste handling has closed
/// out the paste event before the next keypress arrives (so it can't be
/// folded into the pasted text), short enough that sending still feels
/// instant.
const DEFAULT_PASTE_SUBMIT_DELAY_MS: u64 = 30;

impl Default for PasteSubmitSpec {
    fn default() -> Self {
        Self {
            settle: std::time::Duration::from_millis(DEFAULT_PASTE_SUBMIT_DELAY_MS),
            submit_key: b"\r",
            presses: 1,
        }
    }
}

impl PasteSubmitSpec {
    /// Resolve from registry metadata, falling back to the default for any
    /// unset field (and for CLIs with no registry entry at all).
    pub fn from_cli_config(config: Option<&CliConfig>) -> Self {
        let default = Self::default();
        let Some(config) = config else {
            return default;
        };
        Self {
            settle: config
                .paste_submit_delay_ms
                .map(std::time::Duration::from_millis)
                .unwrap_or(default.settle),
            submit_key: match config.paste_submit_key.as_deref() {
                Some("lf") => b"\n",
                _ => default.submit_key,
            },
            presses: config.paste_submit_presses.max(1),
        }
    }
}

/// Persisted CLI configuration for available CLIs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CliRegistry {
    /// Version of the config format
    pub version: u32,
    /// Available CLIs detected during setup
    pub available_clis: Vec<CliConfig>,
}

/// Does `path` name an existing file with an execute bit? The shared
/// existence check for "is this harness's binary really there": doctor's
/// service-unit probe already gates on exactly this, so prune/doctor can
/// never disagree about what counts as installed.
#[cfg(unix)]
pub fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Non-unix fallback: no execute-bit concept, so existence is the check.
#[cfg(not(unix))]
pub fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

impl CliConfig {
    /// Startup-question patterns this harness entry declares, `[]` when it
    /// declares none — the caller then gates the first prompt on the
    /// drawn-screen + quiet conditions only.
    pub fn startup_question_patterns(&self) -> &[String] {
        &self.startup_question_patterns
    }

    /// Display string for this platform; see [`platform_display_name`].
    pub fn display_name(&self) -> String {
        platform_display_name(
            &self.name,
            self.provider.as_deref(),
            self.tool_name.as_deref(),
        )
    }

    /// Is this harness's binary really on disk? `resolve()` alone is not
    /// enough: its absolute-path step accepts the string as-is without
    /// checking the file exists, so a stale absolute path in config.toml
    /// would otherwise resolve `Ok`. Gating the resolved path on
    /// [`is_executable_file`] closes that gap the way doctor's service-unit
    /// check already does.
    pub fn is_installed(&self) -> bool {
        self.resolve()
            .is_ok_and(|(path, _)| is_executable_file(&path))
    }

    /// Resolve this CLI's binary using the shared resolver, returning the
    /// absolute path and which step of the resolution order matched.
    ///
    /// This is the single resolution primitive for detection; it delegates
    /// to [`super::cli_strategy::resolve_binary_in`] so setup/doctor and the
    /// spawner can never disagree (B40).
    pub fn resolve(
        &self,
    ) -> std::result::Result<
        (std::path::PathBuf, super::cli_strategy::ResolutionStep),
        super::cli_strategy::BinaryResolutionError,
    > {
        let path_value = std::env::var("PATH").unwrap_or_default();
        super::cli_strategy::resolve_binary_in(&self.binary, &path_value)
    }

    /// Resolve this CLI's binary against an explicit PATH string.
    ///
    /// Use this to test resolution under a different PATH (e.g. the
    /// daemon's captured PATH) without mutating the process environment.
    pub fn resolve_against(
        &self,
        path: &str,
    ) -> std::result::Result<
        (std::path::PathBuf, super::cli_strategy::ResolutionStep),
        super::cli_strategy::BinaryResolutionError,
    > {
        super::cli_strategy::resolve_binary_in(&self.binary, path)
    }
}

impl CliRegistry {
    /// Create a new registry with the current config version.
    pub fn new() -> Self {
        Self {
            version: 2,
            available_clis: Vec::new(),
        }
    }

    /// Detect which CLIs from a list are really installed: the binary
    /// resolves and names an executable file, so a stale absolute path in
    /// the registry can never come back as "available" (see
    /// [`CliConfig::is_installed`]).
    pub fn detect_available(platforms: &[crate::setup_module::PlatformWithCli]) -> Self {
        let mut registry = Self::new();

        for platform in platforms {
            if let Some(ref cli) = platform.cli {
                if cli.is_installed() {
                    registry.available_clis.push(cli.clone());
                }
            }
        }

        registry
    }

    /// Save this configuration to a file.
    #[allow(dead_code)]
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let content = serde_json::to_string_pretty(self)?;
        std::fs::write(path, content)
    }

    /// Load configuration from a file.
    #[allow(dead_code)]
    pub fn load(path: &Path) -> Option<Self> {
        let content = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&content).ok()
    }

    /// Get a CLI config by name.
    pub fn get(&self, name: &str) -> Option<&CliConfig> {
        self.available_clis.iter().find(|c| c.name == name)
    }

    /// Get all available CLI names.
    #[allow(dead_code)]
    pub fn names(&self) -> Vec<&str> {
        self.available_clis
            .iter()
            .map(|c| c.name.as_str())
            .collect()
    }
}

impl Default for CliRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn sample_cli_config() -> CliConfig {
        CliConfig {
            name: "opencode".to_string(),
            binary: "opencode".to_string(),
            headless_mode: "--headless".to_string(),
            headless: true,
            ctrl_c_exits: false,
            model_flag: Some("--model".to_string()),
            supports_working_dir: true,
            working_dir_flag: Some("--dir".to_string()),
            env_vars: std::collections::HashMap::new(),
            interactive_args: None,
            fallback_interactive_args: None,
            resume_args: None,
            session_list_cmd: None,
            session_resume_cmd: None,
            session_id_set_flag: None,
            session_list_format_args: None,
            session_id_pattern: None,
            session_title_flag: None,
            session_list_args: None,
            session_end_args: None,
            models_list_cmd: None,
            identity_check: None,
            identity_args: None,
            identity_pattern: None,
            accent_color: None,
            startup_question_patterns: Vec::new(),
            yolo_flag: None,
            trust_flag: None,
            instruction_file: None,
            prompt_via_stdin: false,
            paste_submit_delay_ms: None,
            paste_submit_key: None,
            paste_submit_presses: 1,
            invocation_template: None,
            effort_declaration: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
            decision_args: None,
            provider: None,
            tool_name: None,
        }
    }

    #[test]
    fn test_cli_registry_new_sets_version() {
        let registry = CliRegistry::new();
        assert_eq!(registry.version, 2);
        assert!(registry.available_clis.is_empty());
    }

    #[test]
    fn test_cli_registry_default() {
        let registry = CliRegistry::default();
        assert_eq!(registry.version, 2);
        assert!(registry.available_clis.is_empty());
    }

    #[test]
    fn test_cli_registry_get_found() {
        let mut registry = CliRegistry::new();
        registry.available_clis.push(sample_cli_config());
        let config = registry.get("opencode");
        assert!(config.is_some());
        assert_eq!(config.unwrap().binary, "opencode");
    }

    #[test]
    fn test_cli_registry_get_not_found() {
        let registry = CliRegistry::new();
        let config = registry.get("nonexistent");
        assert!(config.is_none());
    }

    #[test]
    fn resolve_against_finds_binary_on_injected_path() {
        // B40: setup/doctor detection must use the same resolver the
        // spawner uses. Point PATH at a temp dir containing a fake
        // executable and confirm resolve_against finds it there, with no
        // dependency on the developer's real PATH.
        let dir = TempDir::new().unwrap();
        let bin_path = dir.path().join("opencode");
        std::fs::write(&bin_path, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bin_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let config = sample_cli_config();
        let (resolved, step) = config
            .resolve_against(dir.path().to_str().unwrap())
            .unwrap();
        assert_eq!(resolved, bin_path);
        assert_eq!(step, super::super::cli_strategy::ResolutionStep::Path);
    }

    #[test]
    fn resolve_against_reports_every_location_searched_on_failure() {
        let mut config = sample_cli_config();
        config.binary = "canopy-test-fixture-cli-missing".to_string();
        let err = config.resolve_against("/usr/bin:/bin").unwrap_err();
        assert!(err.to_string().contains("canopy-test-fixture-cli-missing"));
        assert!(err.to_string().contains("/usr/bin:/bin"));
    }

    #[test]
    fn resolve_against_absolute_binary_skips_path_search() {
        let mut config = sample_cli_config();
        config.binary = "/nonexistent/somewhere/opencode".to_string();
        let (resolved, step) = config.resolve_against("").unwrap();
        assert_eq!(
            resolved,
            std::path::PathBuf::from("/nonexistent/somewhere/opencode")
        );
        assert_eq!(
            step,
            super::super::cli_strategy::ResolutionStep::AbsolutePath
        );
    }

    #[test]
    fn detect_available_rejects_a_stale_absolute_path() {
        // The absolute-path resolver step accepts the string as-is without
        // checking the file exists, so detection must gate on the executable
        // bit (is_installed): a stale absolute path from the registry must
        // never come back as "available" and resurrect a pruned entry.
        let mut stale = sample_cli_config();
        stale.name = "stale".to_string();
        stale.binary = "/nonexistent/somewhere/opencode".to_string();
        assert!(stale.resolve().is_ok());
        assert!(!stale.is_installed());
        let registry = CliRegistry::detect_available(&[crate::setup_module::PlatformWithCli {
            name: "stale".to_string(),
            config_path: "stale.marker".to_string(),
            cli: Some(stale),
        }]);
        assert!(registry.available_clis.is_empty());
    }

    #[test]
    fn test_cli_registry_names() {
        let mut registry = CliRegistry::new();
        let mut cli1 = sample_cli_config();
        cli1.name = "opencode".to_string();
        let mut cli2 = sample_cli_config();
        cli2.name = "kiro".to_string();
        registry.available_clis.push(cli1);
        registry.available_clis.push(cli2);

        let names = registry.names();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"opencode"));
        assert!(names.contains(&"kiro"));
    }

    #[test]
    fn test_cli_registry_save_and_load() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("cli_config.json");

        let mut registry = CliRegistry::new();
        registry.available_clis.push(sample_cli_config());

        registry.save(&path).unwrap();

        let loaded = CliRegistry::load(&path).unwrap();
        assert_eq!(loaded.version, 2);
        assert_eq!(loaded.available_clis.len(), 1);
        assert_eq!(loaded.available_clis[0].name, "opencode");
    }

    #[test]
    fn test_cli_registry_load_nonexistent() {
        let path = std::path::Path::new("/nonexistent/path/config.json");
        let loaded = CliRegistry::load(path);
        assert!(loaded.is_none());
    }

    #[test]
    fn test_cli_registry_save_creates_parent_dirs() {
        let dir = TempDir::new().unwrap();
        let path = dir
            .path()
            .join("nested")
            .join("dir")
            .join("cli_config.json");

        let registry = CliRegistry::new();
        registry.save(&path).unwrap();

        assert!(path.exists());
    }

    #[test]
    fn paste_submit_spec_defaults_when_no_registry_entry() {
        let spec = PasteSubmitSpec::from_cli_config(None);
        assert_eq!(spec, PasteSubmitSpec::default());
        assert_eq!(spec.submit_key, b"\r");
        assert_eq!(spec.presses, 1);
    }

    #[test]
    fn paste_submit_spec_defaults_when_fields_unset() {
        let config = sample_cli_config();
        let spec = PasteSubmitSpec::from_cli_config(Some(&config));
        assert_eq!(spec, PasteSubmitSpec::default());
    }

    #[test]
    fn paste_submit_spec_honors_delay_override() {
        let mut config = sample_cli_config();
        config.paste_submit_delay_ms = Some(80);
        let spec = PasteSubmitSpec::from_cli_config(Some(&config));
        assert_eq!(spec.settle, std::time::Duration::from_millis(80));
    }

    #[test]
    fn paste_submit_spec_honors_lf_key_override() {
        let mut config = sample_cli_config();
        config.paste_submit_key = Some("lf".to_string());
        let spec = PasteSubmitSpec::from_cli_config(Some(&config));
        assert_eq!(spec.submit_key, b"\n");
    }

    #[test]
    fn paste_submit_spec_unrecognized_key_falls_back_to_cr() {
        let mut config = sample_cli_config();
        config.paste_submit_key = Some("bogus".to_string());
        let spec = PasteSubmitSpec::from_cli_config(Some(&config));
        assert_eq!(spec.submit_key, b"\r");
    }

    #[test]
    fn paste_submit_spec_honors_double_enter_override() {
        let mut config = sample_cli_config();
        config.paste_submit_presses = 2;
        let spec = PasteSubmitSpec::from_cli_config(Some(&config));
        assert_eq!(spec.presses, 2);
    }

    #[test]
    fn paste_submit_spec_clamps_zero_presses_to_one() {
        let mut config = sample_cli_config();
        config.paste_submit_presses = 0;
        let spec = PasteSubmitSpec::from_cli_config(Some(&config));
        assert_eq!(spec.presses, 1);
    }

    #[test]
    fn default_paste_submit_presses_is_one() {
        assert_eq!(default_paste_submit_presses(), 1);
    }

    #[test]
    fn session_end_fields_serde_roundtrip() {
        let mut config = sample_cli_config();
        config.session_title_flag = Some("--title".to_string());
        config.session_list_args = Some(vec![
            "session".to_string(),
            "list".to_string(),
            "--format".to_string(),
            "json".to_string(),
        ]);
        config.session_end_args = Some(vec![
            "api".to_string(),
            "session.interrupt".to_string(),
            "--param".to_string(),
            "sessionID={session_id}".to_string(),
        ]);
        let json = serde_json::to_string(&config).unwrap();
        let deserialized: CliConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.session_title_flag.as_deref(), Some("--title"));
        assert_eq!(
            deserialized.session_list_args,
            Some(vec![
                "session".to_string(),
                "list".to_string(),
                "--format".to_string(),
                "json".to_string(),
            ])
        );
        assert_eq!(
            deserialized.session_end_args,
            Some(vec![
                "api".to_string(),
                "session.interrupt".to_string(),
                "--param".to_string(),
                "sessionID={session_id}".to_string(),
            ])
        );
    }

    #[test]
    fn session_end_fields_absent_from_json_default_to_none() {
        let config: CliConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(config.session_title_flag, None);
        assert_eq!(config.session_list_args, None);
        assert_eq!(config.session_end_args, None);
    }

    #[test]
    fn cli_config_default_construction() {
        let config = CliConfig::default();
        assert!(config.name.is_empty());
        assert!(config.binary.is_empty());
        assert!(config.headless_mode.is_empty());
        // Hand-written `Default` matches the serde default here so a
        // default-built platform is never mistaken for interactive-only.
        assert!(config.headless);
        assert!(config.model_flag.is_none());
        assert!(!config.supports_working_dir);
        assert!(config.working_dir_flag.is_none());
        assert!(config.env_vars.is_empty());
        assert!(config.interactive_args.is_none());
        assert!(config.fallback_interactive_args.is_none());
        assert!(config.resume_args.is_none());
        assert!(config.session_list_cmd.is_none());
        assert!(config.session_resume_cmd.is_none());
        assert!(config.session_id_set_flag.is_none());
        assert!(config.session_list_format_args.is_none());
        assert!(config.session_id_pattern.is_none());
        assert!(config.models_list_cmd.is_none());
        assert!(config.accent_color.is_none());
        assert!(config.yolo_flag.is_none());
        assert!(config.trust_flag.is_none());
        assert!(config.instruction_file.is_none());
        assert!(!config.prompt_via_stdin);
        assert!(config.paste_submit_delay_ms.is_none());
        assert!(config.paste_submit_key.is_none());
        // Default derive uses u8::default() = 0, not the serde default fn
        assert_eq!(config.paste_submit_presses, 0);
        assert!(config.invocation_template.is_none());
        assert!(config.effort_declaration.is_none());
        assert!(config.infra_retry_limit.is_none());
        assert!(config.infra_crash_max_seconds.is_none());
        assert!(config.infra_backoff_seconds.is_none());
    }

    #[test]
    fn cli_config_serde_roundtrip() {
        let config = sample_cli_config();
        let json = serde_json::to_string(&config).unwrap();
        let deserialized: CliConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.name, "opencode");
        assert_eq!(deserialized.binary, "opencode");
        assert!(deserialized.supports_working_dir);
        assert_eq!(deserialized.model_flag.as_deref(), Some("--model"));
    }

    #[test]
    fn cli_config_deserialize_from_minimal_json() {
        let json = r#"{"name":"test"}"#;
        let config: CliConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.name, "test");
        assert!(config.binary.is_empty());
        assert!(!config.prompt_via_stdin);
        assert_eq!(config.paste_submit_presses, 1);
    }

    #[test]
    fn cli_config_deserialize_from_empty_object() {
        let config: CliConfig = serde_json::from_str("{}").unwrap();
        assert!(config.name.is_empty());
        assert!(config.binary.is_empty());
    }

    /// CM35: a registry entry that never mentions `headless` (every platform
    /// but freebuff) is headless-capable. The serde default is what the
    /// registry TOML path (`Platform::to_platform_with_cli`) exercises, so
    /// this is the guarantee that the new field changes nothing for the
    /// platforms that already exist.
    #[test]
    fn headless_defaults_to_true_when_absent() {
        let config: CliConfig = serde_json::from_value(serde_json::json!({
            "binary": "x",
        }))
        .unwrap();
        assert!(config.headless);
    }

    /// CM35: `headless = false` parses to `false` — the field the freebuff
    /// registry entry sets to mark itself interactive-only.
    #[test]
    fn headless_false_parses() {
        let config: CliConfig = serde_json::from_value(serde_json::json!({
            "binary": "x",
            "headless": false,
        }))
        .unwrap();
        assert!(!config.headless);
    }

    /// CM35: the exact wording every interactive-only rejection must carry,
    /// byte-for-byte, as the spec mandates. Every call site routes through
    /// [`interactive_only_reason`], so this pins the one string they share.
    #[test]
    fn interactive_only_reason_matches_spec_wording() {
        assert_eq!(
            interactive_only_reason("freebuff"),
            "platform 'freebuff' is interactive-only (no headless mode)"
        );
    }

    #[test]
    fn cli_registry_serde_roundtrip() {
        let mut registry = CliRegistry::new();
        registry.available_clis.push(sample_cli_config());
        let json = serde_json::to_string(&registry).unwrap();
        let deserialized: CliRegistry = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.version, 2);
        assert_eq!(deserialized.available_clis.len(), 1);
        assert_eq!(deserialized.available_clis[0].name, "opencode");
    }

    #[test]
    fn cli_registry_get_returns_none_for_missing() {
        let registry = CliRegistry::new();
        assert!(registry.get("anything").is_none());
    }

    #[test]
    fn cli_registry_names_empty() {
        let registry = CliRegistry::new();
        assert!(registry.names().is_empty());
    }

    #[test]
    fn paste_submit_spec_default_values() {
        let spec = PasteSubmitSpec::default();
        assert_eq!(spec.settle, std::time::Duration::from_millis(30));
        assert_eq!(spec.submit_key, b"\r");
        assert_eq!(spec.presses, 1);
    }

    #[test]
    fn paste_submit_spec_from_cli_config_all_overrides() {
        let mut config = sample_cli_config();
        config.paste_submit_delay_ms = Some(100);
        config.paste_submit_key = Some("lf".to_string());
        config.paste_submit_presses = 3;
        let spec = PasteSubmitSpec::from_cli_config(Some(&config));
        assert_eq!(spec.settle, std::time::Duration::from_millis(100));
        assert_eq!(spec.submit_key, b"\n");
        assert_eq!(spec.presses, 3);
    }

    #[test]
    fn cli_config_accent_color_serde_roundtrip() {
        let mut config = sample_cli_config();
        config.accent_color = Some([255, 128, 0]);
        let json = serde_json::to_string(&config).unwrap();
        let deserialized: CliConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.accent_color, Some([255, 128, 0]));
    }

    #[test]
    fn cli_config_accent_color_none_by_default() {
        let config = sample_cli_config();
        assert!(config.accent_color.is_none());
        let json = serde_json::to_string(&config).unwrap();
        let deserialized: CliConfig = serde_json::from_str(&json).unwrap();
        assert!(deserialized.accent_color.is_none());
    }

    #[test]
    fn effort_declaration_deserialize_supported() {
        let json =
            r#"{"effort_declaration": {"form": "--effort", "values": ["low", "medium", "high"]}}"#;
        let config: CliConfig = serde_json::from_str(json).unwrap();
        assert!(config.effort_declaration.is_some());
        let decl = config.effort_declaration.unwrap();
        assert_eq!(decl.form, Some("--effort".to_string()));
        assert_eq!(decl.values, vec!["low", "medium", "high"]);
    }

    #[test]
    fn effort_declaration_deserialize_not_supported() {
        let json = r#"{"effort_declaration": {"form": "", "values": []}}"#;
        let config: CliConfig = serde_json::from_str(json).unwrap();
        assert!(config.effort_declaration.is_some());
        let decl = config.effort_declaration.unwrap();
        assert_eq!(decl.form, Some(String::new()));
        assert!(decl.values.is_empty());
    }

    #[test]
    fn effort_declaration_absent_when_not_in_json() {
        let json = r#"{}"#;
        let config: CliConfig = serde_json::from_str(json).unwrap();
        assert!(config.effort_declaration.is_none());
    }

    #[test]
    fn effort_declaration_serde_roundtrip() {
        let mut config = sample_cli_config();
        config.effort_declaration = Some(EffortDeclaration {
            form: Some("--variant".to_string()),
            values: vec!["high".to_string(), "max".to_string()],
        });
        let json = serde_json::to_string(&config).unwrap();
        let deserialized: CliConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.effort_declaration, config.effort_declaration);
    }

    #[test]
    fn infra_retry_fields_serde_roundtrip() {
        let mut config = sample_cli_config();
        config.infra_retry_limit = Some(0);
        config.infra_crash_max_seconds = Some(120);
        config.infra_backoff_seconds = Some(15);
        let json = serde_json::to_string(&config).unwrap();
        let deserialized: CliConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.infra_retry_limit, Some(0));
        assert_eq!(deserialized.infra_crash_max_seconds, Some(120));
        assert_eq!(deserialized.infra_backoff_seconds, Some(15));
    }

    #[test]
    fn effort_rejection_reason_none_declaration_is_unsupported() {
        let r = effort_rejection_reason(None, "opencode", "high");
        assert_eq!(
            r.as_deref(),
            Some("platform 'opencode' does not support effort")
        );
    }

    #[test]
    fn effort_rejection_reason_empty_values_is_unsupported() {
        let decl = EffortDeclaration {
            form: Some(String::new()),
            values: vec![],
        };
        let r = effort_rejection_reason(Some(&decl), "cline", "high");
        assert_eq!(
            r.as_deref(),
            Some("platform 'cline' does not support effort")
        );
    }

    #[test]
    fn effort_rejection_reason_none_when_value_accepted() {
        let decl = EffortDeclaration {
            form: Some("--effort".to_string()),
            values: vec!["low".to_string(), "medium".to_string(), "high".to_string()],
        };
        assert_eq!(effort_rejection_reason(Some(&decl), "claude", "high"), None);
    }

    #[test]
    fn effort_rejection_reason_lists_accepted_values_when_value_rejected() {
        let decl = EffortDeclaration {
            form: Some("--effort".to_string()),
            values: vec!["low".to_string(), "high".to_string()],
        };
        let r = effort_rejection_reason(Some(&decl), "claude", "ultra");
        assert_eq!(
            r.as_deref(),
            Some("value 'ultra' not in platform's accepted values: [low, high]")
        );
    }

    #[test]
    fn model_flag_selects_model_true_only_for_nonblank() {
        assert!(model_flag_selects_model(Some("--model")));
        assert!(!model_flag_selects_model(Some("")));
        assert!(!model_flag_selects_model(Some("   ")));
        assert!(!model_flag_selects_model(None));
    }

    #[test]
    fn model_rejection_reason_none_when_flag_is_real() {
        assert_eq!(
            model_rejection_reason(Some("--model"), "codex", "gpt-5"),
            None
        );
    }

    #[test]
    fn model_rejection_reason_names_platform_and_model_when_flag_blank() {
        let r = model_rejection_reason(Some(""), "antigravity", "claude-opus-4-8")
            .expect("blank model_flag must produce a reason");
        assert!(r.contains("antigravity"), "must name the platform: {r}");
        assert!(r.contains("claude-opus-4-8"), "must name the model: {r}");
    }

    #[test]
    fn model_rejection_reason_names_platform_and_model_when_flag_absent() {
        let r = model_rejection_reason(None, "mistral", "mistral-medium-latest")
            .expect("absent model_flag must produce a reason");
        assert!(r.contains("mistral"));
        assert!(r.contains("mistral-medium-latest"));
    }

    #[test]
    fn display_both_known_uses_middle_dot() {
        assert_eq!(
            platform_display_name("mistral", Some("Mistral AI"), Some("Vibe")),
            "Mistral AI · Vibe"
        );
    }

    #[test]
    fn display_tool_only() {
        assert_eq!(
            platform_display_name("mimo", None, Some("MiMo Code CLI")),
            "MiMo Code CLI"
        );
    }

    #[test]
    fn display_none_falls_back_to_slug() {
        assert_eq!(platform_display_name("mistral", None, None), "mistral");
    }

    #[test]
    fn display_provider_only_falls_back_to_slug() {
        assert_eq!(platform_display_name("x", Some("Google"), None), "x");
    }

    #[test]
    fn display_trims_and_treats_blank_as_absent() {
        assert_eq!(
            platform_display_name("x", Some("  "), Some(" Vibe ")),
            "Vibe"
        );
    }

    #[test]
    fn serde_absent_fields_default_to_none() {
        let config: CliConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(config.provider, None);
        assert_eq!(config.tool_name, None);
    }

    #[test]
    fn serde_roundtrip_carries_new_fields() {
        let mut config = sample_cli_config();
        config.provider = Some("Mistral AI".to_string());
        config.tool_name = Some("Vibe".to_string());
        let json = serde_json::to_string(&config).unwrap();
        let back: CliConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.provider.as_deref(), Some("Mistral AI"));
        assert_eq!(back.tool_name.as_deref(), Some("Vibe"));
    }

    #[test]
    fn identity_args_and_pattern_default_to_none() {
        let config: CliConfig = serde_json::from_str(r#"{"name":"x"}"#).unwrap();
        assert_eq!(config.identity_args, None);
        assert_eq!(config.identity_pattern, None);
    }

    #[test]
    fn identity_args_and_pattern_parse_and_roundtrip() {
        let json = r#"{"name":"blackbox","binary":"blackbox","identity_args":["--version"],"identity_pattern":"(?i)blackbox ai|blackboxai"}"#;
        let config: CliConfig = serde_json::from_str(json).unwrap();
        assert_eq!(
            config.identity_args.as_deref(),
            Some(&["--version".to_string()][..])
        );
        assert_eq!(
            config.identity_pattern.as_deref(),
            Some("(?i)blackbox ai|blackboxai")
        );

        let roundtrip = serde_json::to_string(&config).unwrap();
        let back: CliConfig = serde_json::from_str(&roundtrip).unwrap();
        assert_eq!(
            back.identity_args.as_deref(),
            Some(&["--version".to_string()][..])
        );
        assert_eq!(
            back.identity_pattern.as_deref(),
            Some("(?i)blackbox ai|blackboxai")
        );
    }

    /// CT26: the field's absence is the common case and must mean "keep
    /// forwarding Ctrl+C", so a registry entry that never mentions it cannot
    /// change any existing platform's behaviour.
    #[test]
    fn ctrl_c_exits_defaults_to_false_when_absent() {
        let config: CliConfig = serde_json::from_value(serde_json::json!({"binary": "x"})).unwrap();
        assert!(!config.ctrl_c_exits);
    }

    /// CT26: `ctrl_c_exits = true` parses and round-trips — the value the
    /// opencode registry entry (canopy-registry ad52a0c) sets.
    #[test]
    fn ctrl_c_exits_true_parses_and_roundtrips() {
        let config: CliConfig = serde_json::from_value(serde_json::json!({
            "binary": "x",
            "ctrl_c_exits": true,
        }))
        .unwrap();
        assert!(config.ctrl_c_exits);
        let json = serde_json::to_string(&config).unwrap();
        let back: CliConfig = serde_json::from_str(&json).unwrap();
        assert!(back.ctrl_c_exits);
    }

    /// CT26: the hand-written `Default` must agree with the serde default, so a
    /// default-built platform is never mistaken for one that exits on a single
    /// Ctrl+C (same rule as `headless`).
    #[test]
    fn ctrl_c_exits_default_matches_serde_default() {
        assert!(!CliConfig::default().ctrl_c_exits);
    }
}
