# Canopy patch vs upstream rtc-ice 0.21.1

Upstream `ControlledSelector::handle_binding_request` selects a nominated
pair only while no pair is selected (`if self.get_selected_pair().is_none()`):
every later nomination is acknowledged and ignored. All outgoing data uses
the selected pair, so when the controlling side (e.g. Chromium) switches its
selected connection and renominates with USE-CANDIDATE, the host keeps
sending through the old path.

The patch makes the latest nomination stand on the controlled agent:

- `src/agent/mod.rs` — `Agent` gains `pub(crate) pending_nomination:
  Option<usize>` (`None` at construction; cleared in `apply_restart`,
  `delete_all_candidates`, and `switch_role`, so an ICE restart, failure,
  close, or role switch forgets remembered nominations and never leaves a
  dangling pair index).
- `src/agent/agent_selector.rs`, controlled `handle_binding_request` —
  USE-CANDIDATE on a pair whose check has succeeded selects that pair even
  when another pair is already selected; renominating the pair already
  selected replies without changing state or emitting an event. USE-CANDIDATE
  on a pair whose check has not succeeded yet is remembered in
  `pending_nomination` (a later nomination overwrites it) instead of only
  triggering a check, and the request is still answered.
- `src/agent/agent_selector.rs`, controlled `handle_success_response` —
  after marking a pair `Succeeded`, a matching `pending_nomination` selects
  that pair and is cleared. The controlling selector is byte-identical to
  upstream; its behaviour does not change.

Everything else is upstream 0.21.1. This vendored copy, and the
`[patch.crates-io]` entry that wires it, are removed once rtc-ice ships the
fix upstream.
