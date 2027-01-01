//! `tests` tests (split from `src/daemon/handler.rs`, pure move).
use super::*;

use super::{
    active_graph_spec_context, build_ensemble_unit, build_get_tools_response,
    build_graph_completion_hook, build_graph_summary_json, build_graph_trigger,
    build_graph_update_response, build_id_result, build_json_result, build_spec_update_response,
    effective_member_prompt, find_in_flight_run, graph_details_json, graph_run_status_guard,
    graph_trigger_json, handle_retry_current_node, handle_skip_next_spec, header_str,
    in_flight_run_error, json_value_kind_name, member_node_config, missing_sync_identity_error,
    node_copy_note, node_name_for_error, perform_graph_reset, plan_ensemble_copy, plan_node_copy,
    queue_running_spec, rag_result_json, resolve_graph_target, resolve_node_kind_and_config,
    resolve_reported_run, spec_summary_json, unknown_config_keys, validate_absolute_dir,
    validate_at_least_one_bool, validate_edge_condition, validate_edge_condition_with_route,
    validate_ensemble_members, validate_node_config, validate_node_kind,
    validate_node_not_ensemble_owned, validate_non_empty, validate_queue_exists,
    validate_queue_member_removable, validate_queue_not_consumed, validate_queue_reorder,
    validate_queue_reorder_locking, validate_route_edge_target, validate_spec_deletable,
    validate_spec_exists, validate_spec_set_status_target, validate_spec_status,
    validate_spec_workdir, ActiveGraphSpec, BuiltEnsembleUnit, EnsembleMemberParams,
    EnsembleUnitSpec, HandlerDeps, TaskTriggerHandler, MISSING_SYNC_IDENTITY_MESSAGE,
};
use crate::daemon::params::{
    GraphCompletionHookParams, GraphCopyEnsembleParams, GraphCopyNodeParams,
    GraphScheduleAutorunParams, GraphScheduleContinueParams, GraphTriggerParams,
};
use crate::db::Database;
use crate::domain::graphs::{
    Ensemble, EnsembleKind, EnsembleMember, Graph, GraphEdge, GraphEdgeCondition, GraphNode,
    GraphNodeKind, GraphNodeRun, GraphRunStatus, GraphSpec, GraphSpecStatus, GraphStatus,
};
use crate::domain::models::Trigger;
use crate::domain::queues::Queue;
use crate::shared::sync_identity::CANOPY_AGENT_ID_HEADER;
use tempfile::tempdir;

fn ensemble_member_params(platform: &str) -> EnsembleMemberParams {
    EnsembleMemberParams {
        platform: platform.to_string(),
        model: None,
        prompt_override: None,
        timeout_minutes: None,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
    }
}

fn ensemble_member_params_with_prompt(
    platform: &str,
    prompt_override: &str,
) -> EnsembleMemberParams {
    EnsembleMemberParams {
        platform: platform.to_string(),
        model: None,
        prompt_override: Some(prompt_override.to_string()),
        timeout_minutes: None,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
    }
}

/// B7 A1 frozen inventory: sorted MCP tool names. Any added, removed, or
/// renamed tool fails `tool_inventory_is_byte_identical`.
const EXPECTED_TOOL_NAMES: &[&str] = &[
    "advisor_ask",
    "agent",
    "agent_edit",
    "agent_report",
    "approval",
    "calendar",
    "catalogue",
    "config",
    "crew",
    "get_tools",
    "graph",
    "graph_complete_node",
    "graph_control",
    "graph_edge",
    "graph_edit",
    "graph_enqueue_idea",
    "graph_ensemble",
    "graph_node",
    "graph_report_blocker",
    "handoff_get",
    "handoff_list",
    "handoff_mark_received",
    "handoff_save",
    "harness",
    "help",
    "intelligence_admin",
    "intelligence_get_context",
    "intelligence_search",
    "intelligence_upsert",
    "loop_complete_node",
    "loop_report_blocker",
    "node",
    "project",
    "queue",
    "rag",
    "remote",
    "scheduled_prompts",
    "session",
    "session_list",
    "session_list_files",
    "session_open",
    "session_read_file",
    "session_rename",
    "session_screen",
    "session_send_file",
    "session_set_conversation",
    "shelf",
    "spec",
    "spec_edit",
    "subagent",
];

/// B7 A1 frozen snapshot: per-tool `name|sha256(description)|sha256(input_schema JSON)`.
/// Any byte drift in a description or schema fails `tool_inventory_is_byte_identical`.
/// The schema hashes were re-pinned for rmcp 2.x, whose `validate_and_strip` drops the
/// root `title`/`description` of each input schema (rmcp 1.6 kept them). Properties,
/// required fields and tool descriptions are unchanged by that. The `node` and
/// `graph_edit` rows were re-pinned again when their `install` actions gained
/// the optional `as`/`replace` params. The `graph_ensemble` row was re-pinned
/// when its description and the `kind`/`members` field docs began listing the
/// `random` ensemble kind (field docs are part of the input schema). The
/// `graph_edit` row was re-pinned when `create`/`update` gained the optional
/// `spec_review_mode` param (field docs are part of the input schema). The
/// `graph_node` row was re-pinned when the `kind` field docs began listing
/// the `deliver` node kind. The `graph_edit` row was re-pinned when hooks
/// gained the optional `raw` param for interactive slash-command sends
/// (field docs are part of the input schema). The `graph_edit` row was
/// re-pinned when `create`/`update` gained the optional
/// `enabled`/`enable_at`/`expires_at`
/// params (field docs are part of the input schema). The `graph` row was
/// re-pinned when it gained the `metrics` read action. The
/// `session_send_file` row was re-pinned when source paths were confined to
/// the caller workdir/shelf dir with the `forbidden` code, and re-pinned
/// again when the explicit target session's workdir joined the allowed
/// roots (description + `paths` field docs changed, so both hashes moved).
/// The `subagent`
/// row was re-pinned when `spawn` gained the optional `notify_session`
/// param (field docs are part of the input schema). The `crew` row was
/// re-pinned when the `assignments` action documented `crew_pending`. The
/// `crew` row was re-pinned again when `model_set`/`model_list`/`model_delete`
/// actions were added and the tool description began listing them (the
/// description hash changed; the schema hash moved with the new actions). The
/// `crew` and `graph` rows were re-pinned when `crew assignments` gained the
/// optional `unbound` param (field doc + description changed) and `graph audit`
/// documented `unbound_to_crew`/`unbound_to_crew_total`. The `graph` and
/// `graph_control` rows were re-pinned when `graph` gained the `ideas` read
/// action and `graph_control` gained `enqueue_idea`/`skip_idea`/`remove_idea`
/// (descriptions + action specs changed). The `calendar` row was
/// re-pinned when it gained the `export_ics` action and `include_milestones`
/// parameter. The `config` row was re-pinned when its description began listing
/// `spec_review.timeout_seconds`. The `graph_control` row was re-pinned when it
/// gained the `approve`/`reject` actions for `awaiting_approval` graphs
/// (description + action specs changed); the `graph_node` and `graph_edit`
/// rows were re-pinned when their `kind`/`hooks` field docs began listing
/// `approval` and `on_approval_requested` (field docs are part of the input
/// schema). The resource-tool rows were re-pinned
/// when a parameter only some actions declare gained a `null` alternative
/// in the flat input schema, so strict clients can send every property. The
/// `graph_ensemble` row was re-pinned when `add` gained the optional `route`
/// param and `update` gained `route`/`add_entry_route` for router-route entry
/// wiring (description + action specs changed). The `graph_node` row was
/// re-pinned when its description began listing the `join` kind and the
/// router `decider`/`fanout` keys and its `kind` field docs listed `join`
/// (description + field docs changed). The `crew` row was re-pinned when
/// `create`/`update` gained the optional `includes` param and `get`/`list`
/// gained `own_members`/`includes` with `from` on every effective member
/// (description + schema changed). The `graph_control` row was re-pinned when
/// it gained the `cancel_idea`/`edit_idea` actions for a running or pending
/// idea (description + action specs changed). The `spec_edit` row was
/// re-pinned when it gained the `approve_review` action (description +
/// action specs changed). The `graph_edit` and `node` rows were re-pinned
/// when catalogue `ref` field docs dropped the `draft:<id>` alternative
/// (field docs are part of the input schema). The `graph_edit` row was
/// re-pinned when the `trigger_prompt` field docs began allowing a cron
/// schedule change (field docs are part of the input schema). The
/// `session_open` row was re-pinned when it gained the optional
/// `yolo`/`conversation_id` params and the description began documenting
/// yolo mode and resume (description + schema changed). The `advisor_ask`
/// row was added for the read-only A2A lab advisor (new tool + schema).
/// The `help` row was added for the single read-only help tool (docs and
/// experience lanes). The `get_tools` row was re-pinned when its description
/// began pointing judgment and concept questions at `help` (description changed).
/// The consolidated surface re-pinned every row: `session` and `shelf` were
/// added, the session/shelf/handoff/advisor/enqueue names became deprecated
/// aliases (descriptions now carry the "Deprecated alias" prefix), `sandbox`
/// was removed, and `help` gained `project_hash` (schema changed).
/// The `intelligence_admin` row was re-pinned when its description and action
/// specs gained `maintenance_proposals`, `maintenance_confirm` and
/// `maintenance_dismiss` (description + action specs changed).
/// The `handoff_save`
/// row was added for the model-invoked handoff tool (new tool + schema). The
/// `sandbox` row was re-pinned when sandbox mode was removed and every action
/// began returning the global-instruction redirect (description changed),
/// and re-pinned again when its param field docs began saying the params
/// are ignored (schema changed, params unchanged). The
/// `graph_control` row was re-pinned when the `sandbox` field docs on `run`
/// began documenting the removal redirect (field docs are part of the input
/// schema). The `crew` row was re-pinned when it gained the `resolve`
/// action showing one consumer's effective crew with `base`/`override`/
/// `default` provenance (description + action specs changed). The `crew`
/// row was re-pinned again when the `resolve` params struct joined the
/// merged input schema so `consumer` is declared (schema changed). The
/// `project` row was re-pinned when it gained the `list`/`unregister`
/// actions (description + action specs changed). The `project` row was
/// re-pinned when it gained the `check_health` action (description +
/// action specs changed).
/// The `handoff_save` row was re-pinned when it gained `transfer_graph_hooks`
/// and the one-to-five steps bound (description + schema changed), and the
/// `handoff_get`, `handoff_list` and `handoff_mark_received` rows were added
/// for the receiver side of the relay. The `shelf` row was re-pinned when
/// its description began documenting `canopy shelf delete` (description
/// changed; schema unchanged). The `shelf` row was re-pinned when it
/// gained the `delete` action removing the caller's own file for good
/// (description + schema changed). The `shelf` row was re-pinned when it
/// gained the `seen`/`comment`/`decide` review actions (description +
/// schema changed).
const EXPECTED_TOOL_ROWS: &[&str] = &[
    "advisor_ask|39066a269cf03a4c497665a7a0226851d0220415343b5f910cc221b664a1b264|b7c2e6fffd54cffddff5ce99d1fb15040788640aeb2b0501cd50be6d51bc7adb",
    "agent|d8f9c6d2e27d78721e0e68301793b430eb079a49d68e003c0a36062ade4326c2|381ef2db3d433b5fab56193a363b0299256d4428ec4456736a9455f74b75c4b1",
    "agent_edit|9f9d97739be8934e8023b86d6ed35d9acf9209d18d42a8cafd8ffc99154965cf|22538e67a66e525e8bcc4f9f593c1148ca7253585ca93538b386506a6b825a9c",
    "agent_report|998eb6d649fe53809656f0a4db81248aa0feb0b045f957686d917fbcfe289224|f40f986d373435cf862cf0e260812d92f78eaf4bfcfbe98ffce5d724a1685d54",
    "approval|3ad0651282cee74541b8264e787df17cba76f5fe079b5b842df7ab01374b7d20|23fe4be4882fd82f34eb91602572468a5c9b754f8bbe0cff7c4f7a8e49c12587",
    "calendar|267254ac76076a261ae214e394315b3c5396f84b017234febcd3771b2ba22906|3005101b1660efc1e56516e088e0571c41cb1f9e9a1df635b0397328367ac60f",
    "catalogue|5084e83660b0e00c3592158b31c8407706d10cbd8a3387e08c927a7536f98712|54b0d07012084989914328de42d7bddc35ad16ebe2f14dec04aecbdaa7292a51",
    "config|f0619829eab5bcbc69c6494540772fdfe1299dcb1895157ecc7be016ffb67a9b|06f30f23ffb8816807eb7f95996c0763cdd10a5242ae5ebd030ec39a817a8b04",
    "crew|f34d6f922c4d500b8a66073b57086b9aa9855a14db999b39c0bc59f5d445d01e|46ab7d121d89df1ce4d5b0a09e7a1a12dff71da051a8e47c9c46049bca950d97",
    "get_tools|7af63ca06f1b8eb06dec76ca21b4bf1f894b0f5744362a8c254072cdb052ea8e|8d1085667f9f7b280bc979a52911ce87934bee573c8dd9a35175afad22365c8f",
    "graph|4b00ac8bac7cbf5073c9c1ea15be786d96c3cc49cbb9d1ef0336601c25075159|551767d827611b5e6bda964db8194f0ebb45541bfbc820e85a58550d4a8f029b",
    "graph_complete_node|cd65852e0bb702902c8fc61858fb514f0f75d749de39d9014f2ae037d39a5a24|174f4383731a376d4ffd07080c26cbc61bd66839093939ea3f6defaebd64cd5e",
    "graph_control|9fbe4b2e131a498fb455b2571de2bd8f58380004d6005b71db4f364279de4de2|619f356c65993ca13fa4f180a5c3acbc4aa4776691493913862208a29b6696f6",
    "graph_edge|dc837b1ca327d911a1f60b27d4546747dcb70411b35c7a51d4954256e73987de|726bec72fa10dbb9173f180202cec84965c94b85c54639f21fafa66457beef1f",
    "graph_edit|8249beac55595850ee6e3331bfe612da04fcd03e6b367a2e0606e3ce5d416ee9|fa63e7f2ad4a44fb81851a75a564e62cc447851228adea4fa6a2a76ecdfa15ea",
    "graph_enqueue_idea|d366a515169ec98ca6135d51c44b4b81d302284a979387c9ea3039b9ac3ef8ca|15f7f3dad7a0f557dc3220a530189eee81f3b48bf86dd3cd40889306593a89eb",
    "graph_ensemble|37df53df29a35fbecb10bb0fcc0764b2ae29a1a8d887035022e45878d8ae49fc|bd9f817fea97501d9996d061d65a34439e2340a072181d74e8042a83432eee78",
    "graph_node|a0015606086f7cac6541ce0707c99bd5c221820f86616c3b18adcb2f5ec96a5e|1cb57b1391d8761d576af4fa97615d441a5c4b2bcb985bfd61233fe70c19ab37",
    "graph_report_blocker|0af53e5791486ff4aacdfd49ff7e2a12171ff71ba4825fe03147683c8bea8d95|55366b14da2aae0cf6af2fb6f92900d8db343c7051e7d01dc025f8196b8bf599",
    "handoff_get|ff52101769b542b3e2601b29c237ef3468d91fba221663592e88a3ca359f77fa|1a1b7f5a67d18573f5e48474287f4fc5d0b03f467159d4b8f0363285335bfe89",
    "handoff_list|34bc2150058053cfeb267d51bde1b70c28501911c0a8b5222392b1618d0eee42|b680261f60d2201cef4a625d461b9d3a2cd7e38aeac7999136bf5e20832d369b",
    "handoff_mark_received|1e4a73db9c615fbc0f858589ea0a680a13e7ad5f7d599c5bcf5701c609d08d60|1a1b7f5a67d18573f5e48474287f4fc5d0b03f467159d4b8f0363285335bfe89",
    "handoff_save|e557348a8fc3c8b16ed12b665d57a1ea6b9b6f45758e044b36a535fa8d4c939b|70540dbf07e87f7ce5640c45c1667b095863255cff1e969a04c52ba41300190e",
    "harness|059ab2d487f4740c696909f05886053ef5816f6c49458ce59f8d0362fff7e278|a2875ead8e8040dad93a198a2d145c6fc2da1797e5f1574c0ace7d46f0923c02",
    "help|16b2ec2660c889c43b994a93736e67b5a50dc85c1f1b1336c2e8b0b975378cd9|7206e70952496d01e6a8bc3ad21e57b6a32d9818fa2073a594cb15097c85674f",
    "intelligence_admin|324db98ded288e894c9a8ea5019f308ced952007cd23174556c18e3ad699637c|99f27485c1341b875dff7b021e9c3d16e27e8fc144d8d4fc9ab78da7db42ed80",
    "intelligence_get_context|9c8be989ddd087ddd5afacc928a60f9f7387609356d0c8b921f64ba51829fb02|a850adb97d3e15af1d159060446eb0ee75226f7bcad37c2c993430c9c3adf7b1",
    "intelligence_search|a91c69fe51924face0f4a2a6c4777b9dde708606f68cc44c7c46d16719d3f67c|fd79c1b344098cd433d7e1e518180554a0389aa0ba8fce621308453b5eee0683",
    "intelligence_upsert|164de5427fff75a57508a5da581435374ebd7176ced490cf2e21577294d1aa01|7f55a980873729de4e6ae987d684496da34ac296de5d6d75603bf72dc039db1d",
    "loop_complete_node|a3a48975f0dafdc50569ac00a150cb091479281e7339f112708580a1764f95e8|174f4383731a376d4ffd07080c26cbc61bd66839093939ea3f6defaebd64cd5e",
    "loop_report_blocker|9fb9038c5d224015aa25b157730b99339dd91372deb3c1460abb1e5e4fad2081|55366b14da2aae0cf6af2fb6f92900d8db343c7051e7d01dc025f8196b8bf599",
    "node|284184e4529388dd15b0175f6f2634fb4ea525ab2de26cb99886300eb5cc8867|48e3f24f4e8b1e1a9b94c5540c308c1d16e1cbe3bfda426059d4bb44980c2c84",
    "project|b597739e672c023380401c293493a26d26d0edc0bc33c1fb85eb8f71d237e5c0|95e230254adde9c5651ac853227ba7ca5a28c1774c0a5930e031e9f430321e3c",
    "queue|c9468c5708f09f8830ada49db64c145bc9dce653035ebc56499df454fc82143f|879766cedb6ac1c9f2f098c539930d11f89f69f1ae1da48c94f72707df77a83b",
    "rag|9e6c40757677f90c354176984896506760fe8b81b8102b4f277c9228e4add4a8|7c0d05f1bc861fb667ffe9e1ea64681d4495f39df2c1b25394fe258274f62feb",
    "remote|e0d1441f12793e4385b76b347d9196dc8a62c2de1722064502ce0f91d7eb2982|d7bc8b5999b3d8dc36f8fd69e380b0aed90cf870d220d5ac39439f1a3e2d9b76",
    "scheduled_prompts|886b65f70d55528f4541fd1389480f9684712fe552b28cadcc5f83375617d5e5|70356b2d804c2bbd08ba8fb1ad68d583cb6cb689369f3d25cae26cd38a90d725",
    "session|e88a4b00e9c39a4ce495abddddb6b5f1a1cdfe1e7ce5e153bb5168f9fc40d26f|366e368a5b9ca0c7813d0a7b499837fb8a23ab9709fd1fa32e6550cf5b22963e",
    "session_list|b34f1ba4411cd561a10fd7d0a60ec05bc93782e5449216caac6b8e2b27fca3a3|adae59573f649012ccb3856be07ea7740581587cfeb6e9caba07ab66ca88ec84",
    "session_list_files|ceb1a1c5b1d55ea8c4745e87d55a76903ebfe8c7d4431776a79e1b1c73c15d22|695a0cd5630c395f2a30cb253d744d41ac3ac0088d6fcf049d5761efce710c0d",
    "session_open|ba60ef3d55013e413f1b5373efce16478a6343d379337143590084dc4e4f59d9|f404e8140c36c60a00c1b67e46a9286b0e0204fefcff0e6e85e14dbeba36f2e8",
    "session_read_file|0d8260b783c3c67ce8780c3c777ffb5f558597750a45f47ad9bc32bf3c11514b|30f081eb596d628c81069adfe68f04e23f4f4e70efba62750eb138516727a7a3",
    "session_rename|a4752aceab02d7505d8fe9b82721ef5c499634abd179e31d67dee448d17d5f88|543ed2e5f0abb0a68b50ae7366a55bce4d55ef14f0bf104d0bee26c7abdf341c",
    "session_screen|c39884ebc73529cb29665ead0d815c580c2438311cd8f2775ff61ec5ac36eb63|b42584abfd81e4ee430596b5f0f48f1475834d8d148ccbfc05d863afc883bf5c",
    "session_send_file|cbe4bf9c626871c7840bc8efc467b5f2ee8725ac66f770f000a88f84d0104f78|5847ce929eef50fec10757bee0bad1656e9679b6b03188a869966f6a0f8c5c05",
    "session_set_conversation|7a436c567d0e4eec64c105a4e2c5dc6ec34355462ab7ffd365a76de48a46413d|bd9d0eb3be328be9efa321c9cfa564fb42f638a191c1827493afa86917b428db",
    "shelf|1e73ae5563137594c4cb71427728e113a6b3fe65d42fcab5ae1da701682e5ccd|ba1bfed94fc9dbc8c47474768ffda4f9d102264da2a008fa57779fa64a475db6",
    "spec|3a76fcb9ac04bc4e33bf9e92b34c5a16ab77d4f9fd73e8411eba177341ab04ea|b2988ed3918d1033f0eedda1ed1bdb0a587e0e6d72f47e1873603e1eb0b437b4",
    "spec_edit|fec05e6cd96c215d197e18b06bd08a69b24ce803ecada765ba7c3ef93426a075|21969bbfc706682968de95f96685c8f7a7b98d4279ee12f193a0ddea9021098f",
    "subagent|5e0c38144198037deab293244b2839d8b17dad4cd1afc1f9ea76952712e95657|be550368f0130b0a430b9456bb6f2c1eb6a2a0ab6c58a6aac4a8ab1f2bafb146",
];

fn spec_with_status(graph_id: &str, id: &str, position: i64, status: GraphSpecStatus) -> GraphSpec {
    GraphSpec {
        intent: None,
        id: id.to_string(),
        graph_id: Some(graph_id.to_string()),
        name: id.to_string(),
        description: None,
        position,
        parallelizable: false,
        status,
        started_at: None,
        completed_at: Some(chrono::Utc::now()),
        spec_start_head: None,
        spec_start_dirty: None,
        spec_end_dirty: None,
        spec_end_dirty_paths: None,
        spec_committed_head: None,
        workdir: None,
        completed_via: None,
        completed_via_reason: None,
        completed_via_at: None,
        spec_type: None,
        spec_scope: None,
        spec_code: None,
        review_state: crate::domain::graphs::SpecReviewState::Approved,
        review_findings: None,
        created_by_session: None,
    }
}

fn graph_reset_fixture(status: GraphStatus) -> (tempfile::TempDir, Database, String) {
    let dir = tempdir().unwrap();
    let db = Database::new(&dir.path().join("test.db")).unwrap();
    let graph_id = "graph-reset-test".to_string();
    db.insert_graph(&Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        require_spec_type: false,
        spec_review_mode: Default::default(),
        infra_node_id: None,
        id: graph_id.clone(),
        name: "Graph".to_string(),
        description: None,
        workdir: dir.path().to_string_lossy().to_string(),
        status,
        trigger: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        completed_at: Some(chrono::Utc::now()),
        autorun_at: None,
        auto_continue_at: None,
        auto_continue_action: None,
        active_run_queue_id: None,
        hooks: std::collections::BTreeMap::new(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    })
    .unwrap();
    (dir, db, graph_id)
}

fn router_config(routes: &serde_json::Value, fallback: &str) -> serde_json::Value {
    serde_json::json!({ "routes": routes, "fallback": fallback })
}

fn two_routes_json() -> serde_json::Value {
    serde_json::json!([
        { "label": "retry", "description": "Retry the current step." },
        { "label": "escalate", "description": "Hand off to a human." },
    ])
}

fn standalone_spec(id: &str) -> GraphSpec {
    GraphSpec {
        intent: None,
        id: id.to_string(),
        graph_id: None,
        name: id.to_string(),
        description: None,
        position: 0,
        parallelizable: false,
        status: GraphSpecStatus::Pending,
        started_at: None,
        completed_at: None,
        spec_start_head: None,
        spec_start_dirty: None,
        spec_end_dirty: None,
        spec_end_dirty_paths: None,
        spec_committed_head: None,
        workdir: None,
        completed_via: None,
        completed_via_reason: None,
        completed_via_at: None,
        spec_type: None,
        spec_scope: None,
        spec_code: None,
        review_state: crate::domain::graphs::SpecReviewState::Approved,
        review_findings: None,
        created_by_session: None,
    }
}

fn queue_test_db() -> (tempfile::TempDir, Database) {
    let dir = tempdir().unwrap();
    let db = Database::new(&dir.path().join("test.db")).unwrap();
    (dir, db)
}

fn insert_queue(db: &Database, id: &str) {
    db.insert_queue(&Queue {
        id: id.to_string(),
        name: format!("{id}-name"),
        created_at: chrono::Utc::now(),
    })
    .unwrap();
}

/// Build a fully-wired `TaskTriggerHandler` over an in-memory-ish temp DB
/// so the queue `#[tool]` methods (and their shared `do_queue_*` helpers)
/// can be exercised end-to-end.
fn queue_test_handler() -> (
    tempfile::TempDir,
    std::sync::Arc<Database>,
    TaskTriggerHandler,
) {
    crate::shared::sync_identity::clear_identity_env_for_tests();
    use crate::application::notification_service::{
        DefaultNotificationService, NotificationService,
    };
    use crate::executor::Executor;
    use crate::graph_engine::GraphEngine;
    use crate::rag::ingestion::IngestionManager;
    use crate::watchers::WatcherEngine;
    use std::sync::Arc;
    use tokio::sync::Notify;

    let dir = tempdir().unwrap();
    let db = Arc::new(Database::new(&dir.path().join("test.db")).unwrap());
    let notif: Arc<dyn NotificationService> = Arc::new(DefaultNotificationService);
    let executor = Arc::new(Executor::new(Arc::clone(&db), Arc::clone(&notif)));
    let graph_engine = Arc::new(GraphEngine::new(Arc::clone(&db), Arc::clone(&notif)));
    let watcher_engine = Arc::new(WatcherEngine::new(
        Arc::clone(&db),
        Arc::clone(&executor),
        Arc::clone(&graph_engine),
    ));
    let ingestion = Arc::new(IngestionManager::new(
        Arc::clone(&db),
        dir.path().to_path_buf(),
    ));
    let dynamic_skills = Arc::new(crate::dynamic_skills::SkillStore::new(
        dir.path().join("skills"),
        Vec::new(),
        15,
    ));
    let handler = TaskTriggerHandler::with_deps(HandlerDeps {
        db: Arc::clone(&db),
        executor,
        watcher_engine,
        scheduler_notify: Arc::new(Notify::new()),
        scheduled_prompt_notify: Arc::new(Notify::new()),
        graph_engine,
        notification_service: notif,
        ingestion,
        dynamic_skills,
        shelf: crate::sessions::shelf::ShelfStore::for_test(&db),
        hub: None,
        held_sends: None,
        start_time: std::time::Instant::now(),
        port: 0,
    });
    (dir, db, handler)
}

fn result_text(result: &rmcp::model::CallToolResult) -> String {
    format!("{:?}", result.content)
}

fn queue_raw_text(result: &rmcp::model::CallToolResult) -> String {
    result.content[0].as_text().unwrap().text.clone()
}

fn queue_is_err(result: &rmcp::model::CallToolResult) -> bool {
    result.is_error == Some(true)
}

fn running_spec(id: &str) -> GraphSpec {
    let mut spec = standalone_spec(id);
    spec.status = GraphSpecStatus::Running;
    spec.review_state = crate::domain::graphs::SpecReviewState::Approved;
    spec.review_findings = None;
    spec
}

fn interrupted_spec(id: &str) -> GraphSpec {
    let mut spec = standalone_spec(id);
    spec.status = GraphSpecStatus::Interrupted;
    spec.review_state = crate::domain::graphs::SpecReviewState::Approved;
    spec.review_findings = None;
    spec
}

/// A minimal graph row, needed only to satisfy `graph_runs.graph_id`'s FK.
fn insert_test_graph(db: &Database, id: &str) {
    db.insert_graph(&Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        require_spec_type: false,
        spec_review_mode: Default::default(),
        infra_node_id: None,
        id: id.to_string(),
        name: id.to_string(),
        description: None,
        workdir: "/tmp".to_string(),
        status: GraphStatus::Running,
        trigger: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        completed_at: None,
        autorun_at: None,
        auto_continue_at: None,
        auto_continue_action: None,
        active_run_queue_id: None,
        hooks: std::collections::BTreeMap::new(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    })
    .unwrap();
}

/// A minimal node row, needed only to satisfy `graph_runs.node_id`'s FK.
fn insert_test_node(db: &Database, id: &str, spec_id: &str) {
    db.insert_graph_node(&GraphNode {
        id: id.to_string(),
        spec_id: Some(spec_id.to_string()),
        graph_id: None,
        name: id.to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({"command": "true"}),
        position: 1,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
}

fn graph_run_row(id: &str, graph_id: &str, spec_id: &str, status: GraphRunStatus) -> GraphNodeRun {
    GraphNodeRun {
        id: id.to_string(),
        graph_id: graph_id.to_string(),
        spec_id: spec_id.to_string(),
        node_id: "node-1".to_string(),
        status,
        input: None,
        output: None,
        started_at: chrono::Utc::now(),
        completed_at: (status != GraphRunStatus::Running).then(chrono::Utc::now),
        iteration: 1,
        pid: None,
        boot_id: None,
        session_id: None,
        executed_platform: None,
        executed_model: None,
    }
}

// ── B12: stale graph_complete_node/graph_report_blocker reports ─────

fn reported_run_fixture() -> (tempfile::TempDir, Database) {
    let dir = tempdir().unwrap();
    let db = Database::new(&dir.path().join("test.db")).unwrap();
    insert_test_graph(&db, "graph-1");
    db.insert_graph_spec(&standalone_spec("spec-a")).unwrap();
    insert_test_node(&db, "node-1", "spec-a");
    (dir, db)
}

/// CB30 test helpers: a blank-name placeholder bound to a graph (engine
/// bookkeeping for spec-less dispatches) and a named spec bound to a
/// graph or standing alone as a queue member.
fn cb30_test_graph(id: &str, status: GraphStatus) -> Graph {
    Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        require_spec_type: false,
        spec_review_mode: Default::default(),
        infra_node_id: None,
        id: id.to_string(),
        name: id.to_string(),
        description: None,
        workdir: "/tmp".to_string(),
        status,
        trigger: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        completed_at: None,
        autorun_at: None,
        auto_continue_at: None,
        auto_continue_action: None,
        active_run_queue_id: None,
        hooks: std::collections::BTreeMap::new(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    }
}

fn placeholder_spec(id: &str, graph_id: &str, status: GraphSpecStatus) -> GraphSpec {
    let mut spec = standalone_spec(id);
    spec.graph_id = Some(graph_id.to_string());
    spec.name = String::new();
    spec.status = status;
    spec.review_state = crate::domain::graphs::SpecReviewState::Approved;
    spec.review_findings = None;
    spec
}

fn named_spec(
    id: &str,
    graph_id: Option<&str>,
    name: &str,
    position: i64,
    status: GraphSpecStatus,
) -> GraphSpec {
    let mut spec = standalone_spec(id);
    spec.graph_id = graph_id.map(str::to_string);
    spec.name = name.to_string();
    spec.position = position;
    spec.status = status;
    spec.review_state = crate::domain::graphs::SpecReviewState::Approved;
    spec.review_findings = None;
    spec
}

fn queue_driven_test_db() -> (tempfile::TempDir, Database) {
    // A running graph drawing from a queue with two named members, plus
    // the blank-name placeholder the engine binds to the graph itself.
    let dir = tempdir().unwrap();
    let db = Database::new(&dir.path().join("test.db")).unwrap();
    let mut lp = cb30_test_graph("graph-q", GraphStatus::Running);
    lp.active_run_queue_id = Some("q1".to_string());
    db.insert_graph(&lp).unwrap();
    insert_queue(&db, "q1");
    db.insert_graph_spec(&placeholder_spec("ph", "graph-q", GraphSpecStatus::Running))
        .unwrap();
    db.insert_graph_spec(&named_spec(
        "spec-a",
        None,
        "CM4 — queue work",
        0,
        GraphSpecStatus::Running,
    ))
    .unwrap();
    db.append_queue_member("q1", "spec-a", None).unwrap();
    db.insert_graph_spec(&named_spec(
        "spec-b",
        None,
        "CM6 — next work",
        0,
        GraphSpecStatus::Pending,
    ))
    .unwrap();
    db.append_queue_member("q1", "spec-b", None).unwrap();
    (dir, db)
}

// ── B41: cancel a scheduled autorun via graph_control(at=None) ──

fn autorun_test_graph(graph_id: &str, workdir: &str, status: GraphStatus) -> Graph {
    Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        require_spec_type: false,
        spec_review_mode: Default::default(),
        infra_node_id: None,
        id: graph_id.to_string(),
        name: graph_id.to_string(),
        description: None,
        workdir: workdir.to_string(),
        status,
        trigger: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        completed_at: None,
        autorun_at: None,
        auto_continue_at: None,
        auto_continue_action: None,
        active_run_queue_id: None,
        hooks: std::collections::BTreeMap::new(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    }
}

// ── U10: copy nodes and ensembles ────────────────────────────────

fn u10_check(id: &str, spec_id: Option<&str>, graph_id: Option<&str>, position: i64) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: spec_id.map(str::to_string),
        graph_id: graph_id.map(str::to_string),
        name: id.to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({"command": "true"}),
        position,
        created_at: chrono::Utc::now(),
    }
}

fn u10_agent(
    id: &str,
    spec_id: Option<&str>,
    graph_id: Option<&str>,
    position: i64,
    config: serde_json::Value,
) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: spec_id.map(str::to_string),
        graph_id: graph_id.map(str::to_string),
        name: id.to_string(),
        kind: GraphNodeKind::Agent,
        config,
        position,
        created_at: chrono::Utc::now(),
    }
}

/// A persisted source ensemble ("proposers"): two members (claude, codex/o1),
/// wired `from` → members → join → `to`.
fn u10_source_ensemble(
    db: &Database,
    spec_id: Option<&str>,
    graph_id: Option<&str>,
    from: &str,
    to: &str,
) -> BuiltEnsembleUnit {
    let members = [
        ("claude".to_string(), None, None, None, None, None, None),
        (
            "codex".to_string(),
            Some("o1".to_string()),
            None,
            None,
            None,
            None,
            None,
        ),
    ];
    let built = build_ensemble_unit(&EnsembleUnitSpec {
        mutex: Vec::new(),
        spec_id: spec_id.map(str::to_string),
        graph_id: graph_id.map(str::to_string),
        name: "proposers",
        prompt_template: "propose a solution",
        members: &members,
        entry_from_node: from,
        entry_condition: GraphEdgeCondition::Always,
        on_pass_to: to,
        on_pass_fan_out: None,
        on_fail_to: None,
        on_fail_fan_out: None,
        min_pass: 2,
        timeout_minutes: 30,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        start_position: 10,
        kind: EnsembleKind::Parallel,
        commit_rights: false,
        read_only: false,
    });
    db.insert_ensemble_unit(
        &built.ensemble,
        &built.members,
        &built.member_nodes,
        &built.join_node,
        &built.edges,
    )
    .unwrap();
    built
}

/// Insert a standalone spec (no owning graph) so a test can hang nodes
/// off it without needing a full `Graph` row too.
fn insert_standalone_spec(db: &Database, id: &str) {
    db.insert_graph_spec(&GraphSpec {
        intent: None,
        id: id.to_string(),
        graph_id: None,
        name: id.to_string(),
        description: None,
        position: 1,
        parallelizable: false,
        status: GraphSpecStatus::Pending,
        started_at: None,
        completed_at: None,
        spec_start_head: None,
        spec_start_dirty: None,
        spec_end_dirty: None,
        spec_end_dirty_paths: None,
        spec_committed_head: None,
        workdir: None,
        completed_via: None,
        completed_via_reason: None,
        completed_via_at: None,
        spec_type: None,
        spec_scope: None,
        spec_code: None,
        review_state: crate::domain::graphs::SpecReviewState::Approved,
        review_findings: None,
        created_by_session: None,
    })
    .unwrap();
}

// ── graph_trigger_json ───────────────────────────────────────────

fn make_graph_with_trigger(trigger: Option<Trigger>) -> Graph {
    Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        require_spec_type: false,
        spec_review_mode: Default::default(),
        infra_node_id: None,
        id: "graph-1".to_string(),
        name: "Test Graph".to_string(),
        description: None,
        workdir: "/tmp".to_string(),
        status: GraphStatus::Draft,
        trigger,
        created_at: chrono::Utc::now(),
        started_at: None,
        completed_at: None,
        autorun_at: None,
        auto_continue_at: None,
        auto_continue_action: None,
        active_run_queue_id: None,
        hooks: std::collections::BTreeMap::new(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    }
}

mod part01_tests;
mod part02_tests;
mod part03_tests;
mod part04_tests;
mod part05_tests;
mod part06_tests;
mod part07_tests;
mod part08_tests;
mod pause_reason_tests;
