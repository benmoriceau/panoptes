//! JSON-RPC 2.0 error codes used on the wire.
//!
//! The `-32700..=-32600` range is defined by the JSON-RPC 2.0 specification. Plugins report
//! their own failures with [`SERVER_ERROR`] or another code in `-32099..=-32000`.

/// The request line is not valid JSON.
pub const PARSE_ERROR: i64 = -32700;
/// The JSON is not a valid request object (missing `method`, bad `id`, wrong `jsonrpc`).
pub const INVALID_REQUEST: i64 = -32600;
/// The plugin does not implement the requested method.
///
/// The dashboard treats this code as "feature not available" rather than as a failure.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// The request's `params` are missing or do not match the method's parameter type.
pub const INVALID_PARAMS: i64 = -32602;
/// The plugin failed internally, for example while encoding its result.
pub const INTERNAL_ERROR: i64 = -32603;
/// A generic, implementation-defined failure reported by a plugin handler.
pub const SERVER_ERROR: i64 = -32000;

#[cfg(test)]
mod tests {
    use crate::error_codes;
    use rstest::rstest;

    #[rstest]
    #[case(-32700, error_codes::PARSE_ERROR)]
    #[case(-32600, error_codes::INVALID_REQUEST)]
    #[case(-32601, error_codes::METHOD_NOT_FOUND)]
    #[case(-32602, error_codes::INVALID_PARAMS)]
    #[case(-32603, error_codes::INTERNAL_ERROR)]
    #[case(-32000, error_codes::SERVER_ERROR)]
    fn error_codes_match_the_json_rpc_specification(#[case] wire: i64, #[case] constant: i64) {
        assert_eq!(constant, wire);
    }
}
