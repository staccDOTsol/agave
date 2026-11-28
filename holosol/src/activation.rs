//! Observe Solana's signed feature account at finalized commitment. Producer
//! and replay enforcement use the Bank's feature set at their own slot.
use {
    crate::{rpc::call, site::Site},
    base64::Engine,
    serde_json::{json, Value},
};

pub const GATE: &str = "At8NA9X8k6bGp3PtHdhp1kMJKzia5wwK2DiCQKo1XdFr";
const FEATURE_PROGRAM: &str = "Feature111111111111111111111111111111111111";

#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    Inactive,
    Pending,
    Active(u64),
}

fn read_status(response: &Value) -> Result<(u64, Status), String> {
    let slot = response["context"]["slot"]
        .as_u64()
        .ok_or("missing finalized context slot")?;
    let account = response
        .get("value")
        .ok_or("missing feature account result")?;
    if account.is_null() {
        return Ok((slot, Status::Inactive));
    }
    if account["owner"].as_str() != Some(FEATURE_PROGRAM) {
        return Err("account is not owned by Solana's feature program".into());
    }
    let data = &account["data"];
    if data[1].as_str() != Some("base64") {
        return Err("missing base64 feature data".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data[0].as_str().ok_or("missing feature data")?)
        .map_err(|err| err.to_string())?;
    if bytes.len() < 9 {
        return Err("truncated feature state".into());
    }
    let status = match bytes[0] {
        0 => Status::Pending,
        1 => {
            let activated = u64::from_le_bytes(bytes[1..9].try_into().unwrap());
            if activated > slot {
                return Err("activation slot ahead of finalized bank".into());
            }
            Status::Active(activated)
        }
        _ => return Err("malformed feature state".into()),
    };
    Ok((slot, status))
}

pub fn query(rpc: &str, address: Site) -> Result<(u64, Status), String> {
    let value = call(
        rpc,
        "getAccountInfo",
        json!([address.to_string(),{"encoding":"base64","commitment":"finalized"}]),
    )
    .map_err(|err| err.to_string())?;
    read_status(&value)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks_finalized_account_state() {
        let mut v = json!({"context":{"slot":8},"value":null});
        assert_eq!(read_status(&v).unwrap(), (8, Status::Inactive));
        v["value"] = json!({"owner":FEATURE_PROGRAM, "data":["AAAAAAAAAAAA", "base64"]});
        assert_eq!(read_status(&v).unwrap(), (8, Status::Pending));
        v["value"]["data"][0] = "AQcAAAAAAAAA".into();
        assert_eq!(read_status(&v).unwrap(), (8, Status::Active(7)));
        v["context"]["slot"] = 6.into();
        assert!(read_status(&v).is_err());
        v["value"]["owner"] = "other".into();
        assert!(read_status(&v).is_err());
    }
}
