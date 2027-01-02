//! Resolution of one internal capability's model target.
//!
//! Each field merges, in order: the capability's exception
//! (`[internal_model.overrides.<cap>]`), `[internal_model.default]`, the
//! legacy keys, then the built-in. A field empty in one layer falls to the
//! next. The legacy layer is `[spec_review]` for `spec_review`,
//! `gardener_review` and `help`, and `[gardener]` then `[spec_review]` for
//! `gardener`.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use super::internal_model::{
    canonical_capability, InternalModelOverride, Resolved, Source, Sources, CAP_GARDENER,
    CAP_GARDENER_REVIEW, CAP_HELP, CAP_SPEC_REVIEW, HELP_DEFAULT_TIMEOUT_SECS, MODE_ROTATE,
    PRUNER_DEFAULT_TIMEOUT_SECS, REVIEWER_DEFAULT_TIMEOUT_SECS,
};
use super::CanopyConfig;
use crate::domain::crews::CrewOverride;
use crate::domain::settings;

/// One layer of a merge: a candidate value (`None` when absent) and where it
/// came from.
type Layer<'a> = (Option<&'a str>, Source);

/// A legacy timeout and the dotted key that carries it.
struct LegacyTimeout {
    value: u64,
    key: &'static str,
}

/// The legacy keys one capability falls back to.
struct Legacy<'a> {
    harness: Vec<Layer<'a>>,
    model: Vec<Layer<'a>>,
    crew: Vec<Layer<'a>>,
    crew_override: (&'a CrewOverride, &'static str),
    timeout: Option<LegacyTimeout>,
}

fn layer<'a>(value: &'a str, key: &'static str) -> Layer<'a> {
    (Some(value), Source::Legacy(key))
}

fn legacy_for<'a>(cfg: &'a CanopyConfig, cap: &str) -> Legacy<'a> {
    let spec = &cfg.spec_review;
    if cap == CAP_GARDENER {
        let gardener = &cfg.gardener;
        return Legacy {
            harness: vec![
                layer(&gardener.platform, "gardener.platform"),
                layer(&spec.platform, "spec_review.platform"),
            ],
            model: vec![
                layer(&gardener.model, "gardener.model"),
                layer(&spec.model, "spec_review.model"),
            ],
            crew: vec![
                layer(&gardener.crew, "gardener.crew"),
                layer(&spec.crew, "spec_review.crew"),
            ],
            crew_override: (&gardener.crew_override, "gardener.crew_override"),
            timeout: Some(LegacyTimeout {
                value: gardener.timeout_seconds,
                key: "gardener.timeout_seconds",
            }),
        };
    }
    Legacy {
        harness: vec![layer(&spec.platform, "spec_review.platform")],
        model: vec![layer(&spec.model, "spec_review.model")],
        crew: vec![layer(&spec.crew, "spec_review.crew")],
        crew_override: (&spec.crew_override, "spec_review.crew_override"),
        timeout: (cap == CAP_SPEC_REVIEW).then_some(LegacyTimeout {
            value: spec.timeout_seconds,
            key: "spec_review.timeout_seconds",
        }),
    }
}

/// The first layer with a non-blank value, and its source.
fn first_set(layers: &[Layer<'_>]) -> Option<(String, Source)> {
    layers.iter().find_map(|&(value, source)| {
        value
            .filter(|text| !text.trim().is_empty())
            .map(|text| (text.to_string(), source))
    })
}

/// The exception, the default, then the legacy layers, for one text field.
fn text_layers<'a>(
    exception: Option<&'a str>,
    default: &'a str,
    legacy: Vec<Layer<'a>>,
) -> Vec<Layer<'a>> {
    let mut layers = vec![
        (exception, Source::Exception),
        (Some(default), Source::Default),
    ];
    layers.extend(legacy);
    layers
}

/// The built-in timeout for a capability with nothing else set.
fn builtin_timeout(cap: &str) -> u64 {
    match cap {
        CAP_HELP => HELP_DEFAULT_TIMEOUT_SECS,
        CAP_GARDENER => PRUNER_DEFAULT_TIMEOUT_SECS,
        _ => REVIEWER_DEFAULT_TIMEOUT_SECS,
    }
}

/// Whether the capability's own switch is on. `help` has none; the
/// maintenance planner follows [`CanopyConfig::maintenance_pass_enabled`] and
/// the reviewer `[maintenance].enabled`; an unknown name is off.
fn own_switch(cfg: &CanopyConfig, cap: &str) -> bool {
    match cap {
        CAP_SPEC_REVIEW => cfg.spec_review.enabled,
        CAP_GARDENER => cfg.maintenance_pass_enabled(),
        CAP_GARDENER_REVIEW => cfg.maintenance.enabled,
        CAP_HELP => true,
        _ => false,
    }
}

/// Records a legacy key as in effect in `keys` when its source is that key.
fn push_legacy(keys: &mut Vec<&'static str>, source: Source) {
    if let Source::Legacy(key) = source {
        keys.push(key);
    }
}

/// Logs the deprecation warning for `key` at most once per process. Returns
/// `true` when this call logged it.
pub(crate) fn note_legacy_key(key: &'static str) -> bool {
    static NOTED: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let noted = NOTED.get_or_init(|| Mutex::new(HashSet::new()));
    let Ok(mut noted) = noted.lock() else {
        return false;
    };
    if !noted.insert(key) {
        return false;
    }
    tracing::warn!(
        "{key} is deprecated; set internal_model.default.* or internal_model.overrides.<capability>.* instead"
    );
    true
}

impl CanopyConfig {
    /// The override entry for a capability, under its canonical name or an alias.
    pub(crate) fn override_for(&self, cap: &str) -> Option<&InternalModelOverride> {
        self.internal_model
            .overrides
            .iter()
            .find(|(name, _)| canonical_capability(name) == cap)
            .map(|(_, over)| over)
    }

    /// Resolve the effective target for one capability. `capability` may be
    /// an alias. A capability is active when its own switch is on, its
    /// exception is not `enabled = false`, and it carries a harness or a crew.
    pub fn resolve_internal_model(&self, capability: &str) -> Resolved {
        let cap = canonical_capability(capability);
        let over = self.override_for(cap);
        let default = &self.internal_model.default;
        let legacy = legacy_for(self, cap);

        let harness_layers = text_layers(
            over.and_then(|o| o.harness.as_deref()),
            &default.harness,
            legacy.harness,
        );
        let model_layers = text_layers(
            over.and_then(|o| o.model.as_deref()),
            &default.model,
            legacy.model,
        );
        let crew_layers = text_layers(
            over.and_then(|o| o.crew.as_deref()),
            &default.crew,
            legacy.crew,
        );
        let (mut harness, harness_src) =
            first_set(&harness_layers).unwrap_or((String::new(), Source::Builtin));
        let (mut model, model_src) =
            first_set(&model_layers).unwrap_or((String::new(), Source::Builtin));
        let (crew, crew_src) = first_set(&crew_layers).unwrap_or((String::new(), Source::Builtin));
        let crew_set = !crew.trim().is_empty();

        let mode_layers: [Layer<'_>; 2] = [
            (over.map(|o| o.mode.as_str()), Source::Exception),
            (Some(default.mode.as_str()), Source::Default),
        ];
        let (mode, mode_src) =
            first_set(&mode_layers).unwrap_or_else(|| (MODE_ROTATE.to_string(), Source::Builtin));
        let (min_pass, min_pass_src) = over
            .and_then(|o| o.min_pass)
            .map(|n| (Some(n), Source::Exception))
            .or(default.min_pass.map(|n| (Some(n), Source::Default)))
            .unwrap_or((None, Source::Builtin));

        let (timeout, timeout_src) = over
            .and_then(|o| o.timeout_secs)
            .map(|t| (t, Source::Exception))
            .or(default.timeout_secs.map(|t| (t, Source::Default)))
            .or(legacy
                .timeout
                .as_ref()
                .map(|t| (t.value, Source::Legacy(t.key))))
            .unwrap_or((builtin_timeout(cap), Source::Builtin));

        let (crew_override, crew_override_src) = {
            let (value, key) = legacy.crew_override;
            if *value == CrewOverride::default() {
                (CrewOverride::default(), Source::Builtin)
            } else {
                (value.clone(), Source::Legacy(key))
            }
        };

        let enabled = own_switch(self, cap) && over.and_then(|o| o.enabled) != Some(false);
        let enabled_src = if over.and_then(|o| o.enabled).is_some() {
            Source::Exception
        } else {
            Source::Builtin
        };
        let active = enabled && (crew_set || !harness.trim().is_empty());

        if crew_set {
            harness.clear();
            model.clear();
        }

        let resolved = Resolved {
            harness,
            model,
            crew,
            crew_override,
            mode,
            min_pass,
            timeout,
            active,
            enabled,
            sources: Sources {
                harness: harness_src,
                model: model_src,
                crew: crew_src,
                crew_override: crew_override_src,
                mode: mode_src,
                min_pass: min_pass_src,
                timeout: timeout_src,
                enabled: enabled_src,
            },
        };
        for key in resolved.legacy_keys_in_effect() {
            note_legacy_key(key);
        }
        resolved
    }
}

impl Resolved {
    /// The legacy keys that supply a field of this target: the ones whose
    /// value survived the merge. A legacy harness or model is skipped when a
    /// crew replaced it. An empty legacy crew override carries nothing, so it
    /// is not reported.
    pub(crate) fn legacy_keys_in_effect(&self) -> Vec<&'static str> {
        let sources = &self.sources;
        let mut keys = Vec::new();
        if self.crew.trim().is_empty() {
            push_legacy(&mut keys, sources.harness);
            push_legacy(&mut keys, sources.model);
        }
        push_legacy(&mut keys, sources.crew);
        push_legacy(&mut keys, sources.crew_override);
        // A legacy timeout still supplies the value at its serde default
        // (300 s, behaviour kept), but only a changed value counts as a key
        // the user set, so the warning does not fire for untouched configs.
        if let Source::Legacy(key) = sources.timeout {
            if self.timeout != settings::default_int(key) as u64 {
                keys.push(key);
            }
        }
        keys
    }
}
