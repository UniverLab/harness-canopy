//! Tests for [`reinterpreting_construct`](super::reinterpreting_construct)
//! and its use by [`quoted_marker_error`](crate::graph_engine::quoted_marker_error):
//! the constructs that hand a marker's value back to a shell, the ordinary
//! commands that must keep working, and the refusal text.

use super::reinterpreting_construct;
use crate::graph_engine::check_render::CHECK_COMMAND_QUOTED_MARKERS;
use crate::graph_engine::quoted_marker_error;

const REFUSED: &[(&str, &str)] = &[
    ("sh -c {{spec_name}}", "`sh -c`"),
    ("sh -c \"echo {{spec_name}}\"", "`sh -c`"),
    ("sh -c 'echo {{spec_name}}'", "`sh -c`"),
    ("eval echo {{spec_name}}", "`eval`"),
    ("sh -c \"echo $(printf %s {{spec_name}})\"", "`sh -c`"),
    ("echo \"$(sh -c {{spec_name}})\"", "`sh -c`"),
    ("/bin/bash -lc {{spec_name}}", "`sh -c`"),
    ("ssh host {{spec_name}}", "`ssh`"),
    ("printf %s {{spec_name}} | sh", "a shell fed by a pipe"),
    ("env FOO=1 timeout 5 sh -c {{spec_name}}", "`sh -c`"),
    ("true && eval {{spec_name}}", "`eval`"),
    ("if sh -c {{spec_name}}; then true; fi", "`sh -c`"),
    ("! eval {{spec_name}}", "`eval`"),
    ("{ eval {{spec_name}}; }", "`eval`"),
    ("find . -exec sh -c {{spec_name}} \\;", "`sh -c`"),
    ("find . -execdir eval {{spec_name}} \\;", "`eval`"),
];

const VALID: &[&str] = &[
    "grep -r \"eval\\|ssh\" {{spec_name}}",
    "cat {{spec_name}}",
    "sh script.sh {{spec_name}}",
    "echo \"a; eval x\" {{spec_name}}",
    "echo {{spec_name}} | wc -l",
    "echo {{spec_name}} | grep sh",
    "grep -c {{spec_name}} file",
    "shasum {{spec_name}}",
    "grep -c sh {{spec_name}}",
    "if grep -q eval {{spec_name}}; then true; fi",
    "find . -name {{spec_name}} -exec cat {} \\;",
];

#[test]
fn refused_constructs_are_named() {
    for (command, construct) in REFUSED {
        assert_eq!(
            reinterpreting_construct(command),
            Some(*construct),
            "{command} must name its construct"
        );
    }
}

#[test]
fn ordinary_commands_are_not_constructs() {
    for command in VALID {
        assert_eq!(
            reinterpreting_construct(command),
            None,
            "{command} must not be a construct"
        );
    }
}

#[test]
fn refused_commands_fail_the_quote_check() {
    for (command, _) in REFUSED {
        let message =
            quoted_marker_error(command).unwrap_or_else(|| panic!("{command} must be refused"));
        assert!(
            message.contains("is handed to"),
            "{command} refused with the wrong message: {message}"
        );
    }
}

#[test]
fn valid_commands_pass_the_quote_check() {
    for command in VALID {
        assert_eq!(quoted_marker_error(command), None, "{command} must pass");
    }
}

#[test]
fn raw_marker_handed_to_sh_is_not_a_quoted_marker() {
    assert_eq!(quoted_marker_error("sh -c {{spec_start_head}}"), None);
}

#[test]
fn refusal_names_construct_and_env_variable() {
    assert_eq!(
        quoted_marker_error("sh -c {{spec_name}}"),
        Some(
            "marker {{spec_name}} is handed to `sh -c`, which runs the value as shell text; \
             read $CANOPY_SPEC_NAME as data instead"
                .to_string()
        )
    );
}

#[test]
fn pipe_refusal_names_the_pipe() {
    assert_eq!(
        quoted_marker_error("printf %s {{spec_name}} | sh"),
        Some(
            "marker {{spec_name}} is handed to a shell fed by a pipe, which runs the value \
             as shell text; read $CANOPY_SPEC_NAME as data instead"
                .to_string()
        )
    );
}

#[test]
fn workdir_refusal_has_no_env_variable() {
    assert_eq!(
        quoted_marker_error("eval cd {{workdir}}"),
        Some(
            "marker {{workdir}} is handed to `eval`, which runs the value as shell text; \
             the command already runs in the workdir"
                .to_string()
        )
    );
}

#[test]
fn every_quoted_marker_refused_handed_to_sh() {
    for name in CHECK_COMMAND_QUOTED_MARKERS {
        let command = format!("sh -c {{{{{name}}}}}");
        assert!(
            quoted_marker_error(&command)
                .is_some_and(|message| message.contains("is handed to `sh -c`")),
            "{name} handed to sh -c must be refused"
        );
    }
}

#[test]
fn quoted_marker_without_construct_keeps_old_refusal() {
    assert_eq!(
        quoted_marker_error("echo \"{{spec_name}}\""),
        Some(
            "marker {{spec_name}} sits inside double quotes; markers expand to single-quoted \
             words, so write it bare as its own word or read $CANOPY_SPEC_NAME instead"
                .to_string()
        )
    );
}

#[test]
fn escaped_separator_does_not_split_segments() {
    assert_eq!(
        reinterpreting_construct("echo \\; sh -c {{spec_name}}"),
        None
    );
}
