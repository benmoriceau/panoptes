//! The JSON-RPC 2.0 messages of a request and its answer. The parameters and results they carry
//! have types of their own, in the modules of what they are about.

use serde::{Deserialize, Serialize};

/// JSON-RPC 2.0 request sent from the dashboard core to a stdio plugin.
///
/// ```
/// use panoptes_dash_protocol::{JsonRpcRequest, methods};
///
/// let params = serde_json::json!({ "session_id": "s-1" });
/// let request = JsonRpcRequest::new(7, methods::GET_CONVERSATION, Some(params));
/// let line = serde_json::to_string(&request).unwrap();
/// assert_eq!(
///     serde_json::from_str::<serde_json::Value>(&line).unwrap(),
///     serde_json::json!({
///         "jsonrpc": "2.0",
///         "id": 7,
///         "method": "agent.get_conversation",
///         "params": { "session_id": "s-1" },
///     }),
/// );
/// assert_eq!(serde_json::from_str::<JsonRpcRequest>(&line).unwrap(), request);
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    /// Always `"2.0"`.
    pub jsonrpc: String,
    /// Request identifier, echoed in the response.
    pub id: u64,
    /// Method name; one of the request constants in [`methods`](crate::methods).
    pub method: String,
    /// Method parameters, if the method takes any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<serde_json::Value>,
}

impl JsonRpcRequest {
    /// Builds a JSON-RPC 2.0 request.
    pub fn new(id: u64, method: impl Into<String>, params: Option<serde_json::Value>) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            method: method.into(),
            params,
        }
    }
}

/// JSON-RPC 2.0 error payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonRpcError {
    /// Error code; see [`error_codes`](crate::error_codes).
    pub code: i64,
    /// Human-readable description.
    pub message: String,
    /// Optional structured detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

impl JsonRpcError {
    /// Builds an error payload without `data`.
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }
}

/// JSON-RPC 2.0 response returned by a stdio plugin.
///
/// Exactly one of `result` and `error` is set. `id` echoes the request's id; it is `None`
/// (serialized as `null`) only when the request's id could not be read, as JSON-RPC 2.0
/// requires for parse errors and invalid requests.
///
/// ```
/// use panoptes_dash_protocol::{JsonRpcResponse, error_codes};
///
/// let ok = JsonRpcResponse::ok(7, serde_json::json!({ "ok": true }));
/// assert_eq!(
///     serde_json::to_string(&ok).unwrap(),
///     r#"{"jsonrpc":"2.0","id":7,"result":{"ok":true}}"#,
/// );
///
/// let err = JsonRpcResponse::err(8, error_codes::METHOD_NOT_FOUND, "Method not found");
/// assert_eq!(
///     serde_json::to_value(&err).unwrap(),
///     serde_json::json!({
///         "jsonrpc": "2.0",
///         "id": 8,
///         "error": { "code": -32601, "message": "Method not found" },
///     }),
/// );
///
/// let parse_error: JsonRpcResponse = serde_json::from_str(
///     r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}"#,
/// )
/// .unwrap();
/// assert_eq!(parse_error.id, None);
/// ```
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    /// Always `"2.0"`.
    pub jsonrpc: String,
    /// The request's id, or `None` when it could not be read.
    pub id: Option<u64>,
    /// The method's result, on success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    /// The failure, on error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    /// Builds a success response for request `id`.
    pub fn ok(id: u64, result: serde_json::Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id: Some(id),
            result: Some(result),
            error: None,
        }
    }

    /// Builds an error response for request `id`, without `data`.
    pub fn err(id: u64, code: i64, message: impl Into<String>) -> Self {
        Self::from_error(Some(id), JsonRpcError::new(code, message))
    }

    /// Builds an error response; pass `None` when the request's id could not be read.
    pub fn from_error(id: Option<u64>, error: JsonRpcError) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id,
            result: None,
            error: Some(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::round_trip;
    use crate::{error_codes, methods};
    use serde_json::json;

    #[test]
    fn json_rpc_request_without_params_omits_the_field() {
        let raw = serde_json::to_value(JsonRpcRequest::new(1, methods::HANDSHAKE, None)).unwrap();
        assert_eq!(
            raw,
            json!({ "jsonrpc": "2.0", "id": 1, "method": "agent.handshake" })
        );
    }

    #[test]
    fn json_rpc_request_with_params_round_trips() {
        let request =
            JsonRpcRequest::new(2, methods::LIST_SESSIONS, Some(json!({"recent_hours": 5})));
        assert_eq!(round_trip(&request), request);
    }

    #[test]
    fn json_rpc_ok_response_has_result_and_no_error() {
        let raw = serde_json::to_value(JsonRpcResponse::ok(10, json!({"ok": true}))).unwrap();
        assert_eq!(
            raw,
            json!({ "jsonrpc": "2.0", "id": 10, "result": { "ok": true } })
        );
    }

    #[test]
    fn json_rpc_err_response_has_error_without_data() {
        let response = JsonRpcResponse::err(11, error_codes::METHOD_NOT_FOUND, "Method not found");
        let raw = serde_json::to_value(&response).unwrap();
        assert_eq!(
            raw,
            json!({
                "jsonrpc": "2.0",
                "id": 11,
                "error": { "code": -32601, "message": "Method not found" }
            })
        );
    }

    #[test]
    fn json_rpc_response_without_id_serializes_null_id() {
        let response = JsonRpcResponse::from_error(
            None,
            JsonRpcError::new(error_codes::PARSE_ERROR, "Parse error"),
        );
        let raw = serde_json::to_value(&response).unwrap();
        assert_eq!(raw["id"], serde_json::Value::Null);
        assert_eq!(round_trip(&response), response);
    }

    #[test]
    fn json_rpc_error_data_round_trips() {
        let error = JsonRpcError {
            data: Some(json!({ "retry_after_ms": 500 })),
            ..JsonRpcError::new(error_codes::SERVER_ERROR, "busy")
        };
        assert_eq!(round_trip(&error), error);
    }
}
