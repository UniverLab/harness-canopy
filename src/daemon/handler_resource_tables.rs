//! The `config` and `crew` action tables, split out of
//! `handler_resource_tools` to keep that file under the repo's
//! 800-code-line budget. Re-exported from there so every caller keeps its
//! path.

use crate::daemon::actions::{ActionSpec, ToolSpec};

pub(crate) static CONFIG: ToolSpec = ToolSpec {
    name: "config",
    actions: &[
        ActionSpec {
            name: "get",
            required: &["key"],
            optional: &[],
        },
        ActionSpec {
            name: "list",
            required: &[],
            optional: &["group"],
        },
        ActionSpec {
            name: "set",
            required: &["key", "value"],
            optional: &[],
        },
        ActionSpec {
            name: "reset",
            required: &["key"],
            optional: &[],
        },
    ],
};

pub(crate) static CREW: ToolSpec = ToolSpec {
    name: "crew",
    actions: &[
        ActionSpec {
            name: "list",
            required: &[],
            optional: &[],
        },
        ActionSpec {
            name: "get",
            required: &["name"],
            optional: &[],
        },
        ActionSpec {
            name: "create",
            required: &["name"],
            optional: &["description", "members", "from_ensemble", "includes"],
        },
        ActionSpec {
            name: "update",
            required: &["name"],
            optional: &["members", "description", "rename", "includes"],
        },
        ActionSpec {
            name: "delete",
            required: &["name"],
            optional: &[],
        },
        ActionSpec {
            name: "resolve",
            required: &["consumer"],
            optional: &[],
        },
        ActionSpec {
            name: "model_set",
            required: &["name", "platform"],
            optional: &["model"],
        },
        ActionSpec {
            name: "model_list",
            required: &[],
            optional: &[],
        },
        ActionSpec {
            name: "model_delete",
            required: &["name"],
            optional: &[],
        },
        ActionSpec {
            name: "assignments",
            required: &[],
            optional: &[
                "graph_id",
                "platform",
                "model",
                "include_archived",
                "group_by",
                "unbound",
            ],
        },
    ],
};
