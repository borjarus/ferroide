//! The parts of the Debug Adapter Protocol FerroIDE reads, as typed
//! bodies. Requests are built as JSON where they are sent; responses and
//! events are decoded leniently (every field defaults), because adapters
//! leave out fields the specification marks as required.

use serde::Deserialize;
use serde_json::Value;

/// Decode `value`, falling back to the default on a shape mismatch.
pub fn decode<T: for<'de> Deserialize<'de> + Default>(value: Value) -> T {
    serde_json::from_value(value).unwrap_or_else(|err| {
        tracing::debug!("cannot decode a DAP body: {err}");
        T::default()
    })
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Capabilities {
    pub supports_configuration_done_request: bool,
    pub supports_function_breakpoints: bool,
    pub supports_conditional_breakpoints: bool,
    pub supports_hit_conditional_breakpoints: bool,
    pub supports_evaluate_for_hovers: bool,
    pub exception_breakpoint_filters: Vec<ExceptionFilter>,
    pub supports_step_back: bool,
    pub supports_set_variable: bool,
    pub supports_restart_frame: bool,
    pub supports_goto_targets_request: bool,
    pub supports_step_in_targets_request: bool,
    pub supports_completions_request: bool,
    pub supports_terminate_request: bool,
    pub supports_log_points: bool,
    pub supports_terminate_threads_request: bool,
    pub supports_set_expression: bool,
    pub supports_single_thread_execution_requests: bool,
    pub support_terminate_debuggee: bool,
}

impl Capabilities {
    /// Merge a `capabilities` event (only the fields it sets change).
    pub fn merge(&mut self, update: &Value) {
        let mut current = serde_json::to_value(CapabilitiesView(self)).unwrap_or_default();
        if let (Some(current), Some(update)) = (current.as_object_mut(), update.as_object()) {
            for (k, v) in update {
                current.insert(k.clone(), v.clone());
            }
        }
        *self = decode(current);
    }
}

/// Serialization of [`Capabilities`] for [`Capabilities::merge`].
struct CapabilitiesView<'a>(&'a Capabilities);

impl serde::Serialize for CapabilitiesView<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let c = self.0;
        let mut map = s.serialize_map(None)?;
        let flags = [
            (
                "supportsConfigurationDoneRequest",
                c.supports_configuration_done_request,
            ),
            (
                "supportsFunctionBreakpoints",
                c.supports_function_breakpoints,
            ),
            (
                "supportsConditionalBreakpoints",
                c.supports_conditional_breakpoints,
            ),
            (
                "supportsHitConditionalBreakpoints",
                c.supports_hit_conditional_breakpoints,
            ),
            ("supportsEvaluateForHovers", c.supports_evaluate_for_hovers),
            ("supportsStepBack", c.supports_step_back),
            ("supportsSetVariable", c.supports_set_variable),
            ("supportsRestartFrame", c.supports_restart_frame),
            (
                "supportsGotoTargetsRequest",
                c.supports_goto_targets_request,
            ),
            (
                "supportsStepInTargetsRequest",
                c.supports_step_in_targets_request,
            ),
            ("supportsCompletionsRequest", c.supports_completions_request),
            ("supportsTerminateRequest", c.supports_terminate_request),
            ("supportsLogPoints", c.supports_log_points),
            (
                "supportsTerminateThreadsRequest",
                c.supports_terminate_threads_request,
            ),
            ("supportsSetExpression", c.supports_set_expression),
            (
                "supportsSingleThreadExecutionRequests",
                c.supports_single_thread_execution_requests,
            ),
            ("supportTerminateDebuggee", c.support_terminate_debuggee),
        ];
        for (k, v) in flags {
            map.serialize_entry(k, &v)?;
        }
        let filters: Vec<Value> = c
            .exception_breakpoint_filters
            .iter()
            .map(|f| {
                serde_json::json!({
                    "filter": f.filter, "label": f.label,
                    "description": f.description, "default": f.default,
                })
            })
            .collect();
        map.serialize_entry("exceptionBreakpointFilters", &filters)?;
        map.end()
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExceptionFilter {
    pub filter: String,
    pub label: String,
    pub description: Option<String>,
    pub default: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Source {
    pub name: Option<String>,
    pub path: Option<String>,
    pub source_reference: Option<i64>,
    /// `normal`, `emphasize` or `deemphasize` (library code).
    pub presentation_hint: Option<String>,
    pub origin: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Breakpoint {
    pub id: Option<i64>,
    pub verified: bool,
    pub message: Option<String>,
    pub source: Option<Source>,
    pub line: Option<u32>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SetBreakpointsResponse {
    pub breakpoints: Vec<Breakpoint>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Thread {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ThreadsResponse {
    pub threads: Vec<Thread>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StackFrame {
    pub id: i64,
    pub name: String,
    pub source: Option<Source>,
    pub line: u32,
    pub column: u32,
    /// `normal`, `label` or `subtle`.
    pub presentation_hint: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StackTraceResponse {
    pub stack_frames: Vec<StackFrame>,
    pub total_frames: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Scope {
    pub name: String,
    pub variables_reference: i64,
    pub expensive: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ScopesResponse {
    pub scopes: Vec<Scope>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Variable {
    pub name: String,
    pub value: String,
    #[serde(rename = "type")]
    pub type_name: Option<String>,
    pub variables_reference: i64,
    pub evaluate_name: Option<String>,
    pub presentation_hint: Option<VariablePresentationHint>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct VariablePresentationHint {
    pub kind: Option<String>,
    pub attributes: Vec<String>,
    pub visibility: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct VariablesResponse {
    pub variables: Vec<Variable>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EvaluateResponse {
    pub result: String,
    #[serde(rename = "type")]
    pub type_name: Option<String>,
    pub variables_reference: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SetVariableResponse {
    pub value: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StoppedEvent {
    pub reason: String,
    pub description: Option<String>,
    pub thread_id: Option<i64>,
    pub all_threads_stopped: bool,
    pub text: Option<String>,
    pub hit_breakpoint_ids: Vec<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ContinuedEvent {
    pub thread_id: i64,
    /// Absent means all threads (the specification's default is true).
    pub all_threads_continued: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ThreadEvent {
    pub reason: String,
    pub thread_id: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OutputEvent {
    /// `console`, `important`, `stdout`, `stderr`, `telemetry`.
    pub category: Option<String>,
    pub output: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExitedEvent {
    pub exit_code: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct BreakpointEvent {
    pub reason: String,
    pub breakpoint: Breakpoint,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunInTerminalRequest {
    pub kind: Option<String>,
    pub title: Option<String>,
    pub cwd: String,
    pub args: Vec<String>,
    pub env: Option<serde_json::Map<String, Value>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct StartDebuggingRequest {
    pub configuration: Value,
    /// `launch` or `attach`.
    pub request: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn capabilities_merge_keeps_unmentioned_fields() {
        let mut caps: Capabilities = decode(json!({
            "supportsConditionalBreakpoints": true,
            "exceptionBreakpointFilters": [{"filter": "raised", "label": "Raised"}],
        }));
        caps.merge(&json!({"supportsLogPoints": true}));
        assert!(caps.supports_conditional_breakpoints && caps.supports_log_points);
        assert_eq!(caps.exception_breakpoint_filters[0].filter, "raised");
    }

    #[test]
    fn lenient_decoding() {
        let frames: StackTraceResponse =
            decode(json!({"stackFrames": [{"id": 1, "name": "main", "line": 3}]}));
        assert_eq!(frames.stack_frames[0].line, 3);
        let broken: StackTraceResponse = decode(json!({"stackFrames": 7}));
        assert!(broken.stack_frames.is_empty());
    }
}
