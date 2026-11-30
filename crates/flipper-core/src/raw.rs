//! `flipper raw`: one protobuf request assembled from JSON, responses as JSON.
//! Uses the committed descriptor set, so the JSON follows proto3 JSON mapping
//! (`bytes` are base64, enums by name), like the iOS app's `rpc_raw`.

use std::sync::OnceLock;
use std::time::Duration;

use prost_reflect::{DescriptorPool, DynamicMessage, MessageDescriptor};

use crate::client::Client;
use crate::error::{Error, Result};
use crate::pb::main::Content;
use crate::pb::Main;

const DESCRIPTOR: &[u8] = include_bytes!("pb/descriptor.bin");
const MAX_REQUEST_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_PARTS: usize = 50;
const RESERVED_ENVELOPE_KEYS: [&str; 6] = [
    "command_id",
    "commandId",
    "command_status",
    "commandStatus",
    "has_next",
    "hasNext",
];

fn main_descriptor() -> &'static MessageDescriptor {
    static POOL: OnceLock<MessageDescriptor> = OnceLock::new();
    POOL.get_or_init(|| {
        DescriptorPool::decode(DESCRIPTOR)
            .expect("committed descriptor set must decode")
            .get_message_by_name("PB.Main")
            .expect("PB.Main must exist in the descriptor set")
    })
}

pub(crate) fn parse_raw_request(json_request: &str) -> Result<Content> {
    let trimmed = json_request.trim();
    if trimmed.len() > MAX_REQUEST_BYTES {
        return Err(Error::Rpc("request larger than 16 KB".into()));
    }

    // The request is proto3 JSON against PB.Main. In proto3 JSON the
    // oneof's members sit at the top level ("systemPingRequest": {...});
    // an iOS-style {"content": {...}} wrapper is unwrapped when sole key.
    let json: serde_json::Value = serde_json::from_str(trimmed)
        .map_err(|error| Error::Rpc(format!("invalid request JSON: {error}")))?;
    let mut map = match json {
        serde_json::Value::Object(map) => map,
        _ => return Err(Error::Rpc("request JSON must be an object".into())),
    };
    if map.contains_key("content") {
        if map.len() != 1 {
            return Err(Error::Rpc(
                "'content' wrapper cannot be combined with sibling fields".into(),
            ));
        }
        map = match map.remove("content") {
            Some(serde_json::Value::Object(inner)) => inner,
            _ => return Err(Error::Rpc("'content' must be a JSON object".into())),
        };
    }
    for key in RESERVED_ENVELOPE_KEYS {
        map.remove(key);
    }

    let envelope =
        DynamicMessage::deserialize(main_descriptor().clone(), serde_json::Value::Object(map))
            .map_err(|error| Error::Rpc(format!("invalid request JSON: {error}")))?;
    let request: Main = envelope
        .transcode_to()
        .map_err(|error| Error::Rpc(format!("request does not fit PB.Main: {error}")))?;
    request.content.ok_or_else(|| {
        Error::Rpc(
            "request must set a 'content' field, e.g. {\"content\":{\"systemPingRequest\":{}}}"
                .into(),
        )
    })
}

impl<T: crate::client::Transport> Client<T> {
    /// Sends one request assembled from JSON and returns the responses as
    /// JSON lines. Only the `content` field is taken from the request; command
    /// id and framing stay ours.
    pub async fn raw_json(&self, json_request: &str) -> Result<String> {
        self.raw_json_with(json_request, Duration::from_secs(20))
            .await
    }

    pub async fn raw_json_with(&self, json_request: &str, timeout: Duration) -> Result<String> {
        let content = parse_raw_request(json_request)?;
        let parts = self.call_with(vec![content], Some(timeout), None).await?;

        let mut out = String::new();
        for part in parts.iter().take(MAX_RESPONSE_PARTS) {
            let mut dynamic = DynamicMessage::new(main_descriptor().clone());
            dynamic
                .transcode_from(part)
                .map_err(|error| Error::Rpc(format!("response transcode failed: {error}")))?;
            // The serde impl on DynamicMessage follows the proto3 JSON mapping.
            let line = serde_json::to_string(&dynamic)
                .map_err(|error| Error::Rpc(format!("response JSON failed: {error}")))?;
            let sep_len = usize::from(!out.is_empty());
            if out.len() + sep_len + line.len() > MAX_RESPONSE_BYTES {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str("[truncated]");
                break;
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&line);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unwrapped_and_wrapped_and_strips_reserved_keys() {
        assert!(matches!(
            parse_raw_request(r#"{"systemPingRequest":{"data":"AQID"}}"#).unwrap(),
            Content::SystemPingRequest(_)
        ));
        assert!(matches!(
            parse_raw_request(
                r#"{"content":{"command_id":99,"commandStatus":"ERROR","hasNext":true,"systemPingRequest":{"data":"AQID"}}}"#
            )
            .unwrap(),
            Content::SystemPingRequest(_)
        ));
        assert!(matches!(
            parse_raw_request(r#"{"commandId":42,"systemDeviceInfoRequest":{}}"#).unwrap(),
            Content::SystemDeviceInfoRequest(_)
        ));
    }

    #[test]
    fn rejects_mixed_content_wrapper_and_non_objects() {
        assert!(matches!(
            parse_raw_request(r#"{"content":{"systemPingRequest":{}},"extra":1}"#),
            Err(Error::Rpc(_))
        ));
        assert!(matches!(parse_raw_request("[]"), Err(Error::Rpc(_))));
        assert!(matches!(
            parse_raw_request(r#"{"content":123}"#),
            Err(Error::Rpc(_))
        ));
    }
}
