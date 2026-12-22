//! The inputs the Host freezes for one attempt, and gives the driver when it
//! opens the session. The driver never chooses any of them.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::canon::{CanonError, payload_hash};

/// Everything frozen for the attempt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Frozen {
    pub mission_id: String,
    pub attempt_id: String,
    pub session_id: String,
    /// The synthetic mission prompt.
    pub prompt: String,
    #[serde(default)]
    pub preamble: Option<String>,
    /// Rig's total model-call budget for the run.
    pub max_turns: u64,
    /// The closed tool catalog. Nothing outside it is advertised or executed.
    pub tools: Vec<ToolSpec>,
    pub model: ModelSpec,
    pub limits: Limits,
    #[serde(default)]
    pub policy: Policy,
}

/// One tool of the frozen catalog and the Host effect it maps to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolSpec {
    /// The name advertised to the model.
    pub name: String,
    pub description: String,
    /// JSON Schema of the arguments.
    pub parameters: Value,
    /// The Host execution method the tool maps to.
    pub method: String,
    /// The semantic effect key within one tool task.
    pub effect_key: String,
    /// The capability scope the effect is confined to.
    pub scope: String,
    pub deadline_ms: u64,
    /// Further effects of the same tool task. A tool with one entry here
    /// makes two effects per call: `effectKey` writes the argument `line`,
    /// each of these writes the argument it names. All share the method,
    /// scope and deadline above and the call's one tool-task identity; the
    /// effect key is what tells them apart.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub more_effects: Vec<EffectSlot>,
}

/// One further effect slot of a tool task.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EffectSlot {
    pub effect_key: String,
    /// The tool argument whose string value this effect appends.
    pub line_argument: String,
}

impl ToolSpec {
    /// Every effect slot of one call of this tool, in dispatch order, as
    /// `(effect key, argument that holds its line)`.
    pub fn effects(&self) -> Vec<(String, String)> {
        std::iter::once((self.effect_key.clone(), "line".to_owned()))
            .chain(
                self.more_effects
                    .iter()
                    .map(|slot| (slot.effect_key.clone(), slot.line_argument.clone())),
            )
            .collect()
    }

    /// The argument that holds the line of the effect `effect_key`, if this
    /// tool has such an effect.
    pub fn line_argument(&self, effect_key: &str) -> Option<String> {
        self.effects()
            .into_iter()
            .find(|(key, _)| key == effect_key)
            .map(|(_, argument)| argument)
    }
}

/// The one model route the attempt may use.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelSpec {
    /// A synthetic route identifier. Nothing in the prototype resolves or
    /// connects to it.
    pub route: String,
    pub label: String,
}

/// Frozen bounds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Limits {
    /// Physical model requests the attempt may send, uncertain ones included.
    pub max_model_requests: u64,
    /// The largest checkpoint the driver may persist.
    pub max_checkpoint_bytes: u64,
    /// How long the Host waits for the driver to settle an abort.
    pub abort_deadline_ms: u64,
}

/// Frozen Host policy choices the experiments vary.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Policy {
    /// Whether a model request whose earlier physical attempt has an unknown
    /// outcome may be sent again, counted against the budget. Off by default:
    /// the uncertainty is surfaced and nothing is re-sent.
    #[serde(default)]
    pub resend_uncertain_model_requests: bool,
}

impl Frozen {
    /// `sha256:<hex>` over the canonical frozen inputs.
    pub fn digest(&self) -> Result<String, CanonError> {
        payload_hash(&serde_json::to_value(self).unwrap_or(Value::Null))
    }

    /// `sha256:<hex>` over the tool catalog alone.
    pub fn catalog_digest(&self) -> Result<String, CanonError> {
        payload_hash(&serde_json::to_value(&self.tools).unwrap_or(Value::Null))
    }

    pub fn tool(&self, name: &str) -> Option<&ToolSpec> {
        self.tools.iter().find(|tool| tool.name == name)
    }
}

/// The canonical payload of one effect request: everything immutable about
/// it. Its hash is bound to the operation id; a different payload under the
/// same identity is `operation_conflict`.
pub fn effect_payload(method: &str, arguments: &Value, scope: &str, deadline_ms: u64) -> Value {
    serde_json::json!({
        "method": method,
        "arguments": arguments,
        "scope": scope,
        "deadlineMs": deadline_ms,
    })
}
