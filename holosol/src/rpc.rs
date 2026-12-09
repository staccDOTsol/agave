//! JSON-RPC to a cluster's public API.

use {
    crate::Slot,
    serde_json::{json, Value},
    std::{fmt, thread::sleep, time::Duration},
};

/// An RPC failure. The code is the server's JSON-RPC error code (negative),
/// the HTTP status when the request was refused before that (positive), or 0
/// when the server could not be reached or did not answer in JSON.
#[derive(Debug)]
pub struct RpcError(pub i64, pub String);

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.0, self.1)
    }
}

/// Attempts before a rate limit, a server error or a dropped connection is
/// reported to the caller.
const ATTEMPTS: u32 = 6;

fn call_once(rpc: &str, request: &Value) -> Result<Value, RpcError> {
    let response = match ureq::post(rpc)
        .timeout(Duration::from_secs(60))
        .send_json(request)
    {
        Ok(response) => response,
        Err(ureq::Error::Status(status, _)) => {
            return Err(RpcError(status.into(), format!("HTTP {status}")))
        }
        Err(err) => return Err(RpcError(0, err.to_string())),
    };
    let mut response: Value = response
        .into_json()
        .map_err(|err| RpcError(0, err.to_string()))?;
    if response["jsonrpc"] != "2.0" || response["id"] != request["id"] {
        return Err(RpcError(
            0,
            "unexpected JSON-RPC version or response id".into(),
        ));
    }
    if let Some(error) = response.get("error") {
        return Err(RpcError(
            error["code"].as_i64().unwrap_or(0),
            error["message"].as_str().unwrap_or("").to_string(),
        ));
    }
    response
        .get_mut("result")
        .map(Value::take)
        .ok_or_else(|| RpcError(0, "missing JSON-RPC result".into()))
}

/// Calls `method`. A busy or unreachable server is waited on and asked again,
/// with the wait doubling each time; any other failure is returned at once.
pub fn call(rpc: &str, method: &str, params: Value) -> Result<Value, RpcError> {
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let mut wait = Duration::from_millis(500);
    let mut attempt = 1;
    loop {
        match call_once(rpc, &request) {
            Err(RpcError(0 | 429 | 500..=599, _)) if attempt < ATTEMPTS => {
                sleep(wait);
                wait *= 2;
                attempt += 1;
            }
            result => return result,
        }
    }
}

/// The cluster's latest slot at `commitment`.
pub fn slot_at(rpc: &str, commitment: &str) -> Result<Slot, String> {
    call(rpc, "getSlot", json!([{ "commitment": commitment }]))
        .map_err(|err| format!("getSlot: {err}"))?
        .as_u64()
        .ok_or_else(|| "getSlot: not a number".to_string())
}
