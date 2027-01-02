//! The sync server's calls for a chat bridge (docs/CHAT-BRIDGE.md → Sync server).

use std::time::Duration;

use reqwest::Method;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};

use super::client::{CallError, CallResult, Client};

/// For what's up to 4 MB, on a slow connection.
const LARGE: Duration = Duration::from_secs(180);

/// What gets a container in as a bridge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeToken {
    /// The bridge's, when it was just made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub device_id: i64,
    pub token: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bridge {
    pub id: String,
    /// The chat keys, encrypted.
    pub keys: Option<String>,
    pub version: i64,
    pub created_at: String,
    pub devices: Vec<BridgeDevice>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeDevice {
    pub id: i64,
    pub connected: bool,
    pub created_at: String,
    pub last_seen_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum ChatKeysResult {
    Ok { version: i64 },
    Conflict { version: i64, keys: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogInfo {
    pub id: String,
    pub bridge: String,
    pub device: i64,
    /// "bridge" or "pc".
    pub writer: String,
    pub hello: Option<String>,
    pub head: u64,
}

/// `entries` are for the protocol's library to understand.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogPage<E> {
    pub entries: Vec<E>,
    pub head: u64,
    pub more: bool,
}

impl Client<'_> {
    pub async fn bridges(&self) -> CallResult<Vec<Bridge>> {
        self.call(Method::GET, "v1/bridges", &[], None::<&()>).await
    }

    pub async fn create_bridge(&self) -> CallResult<BridgeToken> {
        self.call(Method::POST, "v1/bridges", &[], None::<&()>).await
    }

    /// Another container for a bridge, to pair it again.
    pub async fn add_container(&self, bridge: &str) -> CallResult<BridgeToken> {
        self.call(Method::POST, &format!("v1/bridges/{bridge}/containers"), &[], None::<&()>).await
    }

    pub async fn remove_bridge(&self, bridge: &str) -> CallResult<()> {
        self.call(Method::DELETE, &format!("v1/bridges/{bridge}"), &[], None::<&()>).await
    }

    /// `version`: the one these keys were made from.
    pub async fn set_chat_keys(&self, bridge: &str, keys: &str, version: i64) -> CallResult<ChatKeysResult> {
        self.call(Method::PUT, &format!("v1/bridges/{bridge}/keys"), &[], Some(&json!({ "keys": keys, "version": version }))).await
    }

    /// Something for the bridge. `bridge_away` when it isn't connected.
    pub async fn say_to_bridge(&self, bridge: &str, word: &str) -> CallResult<()> {
        self.call(Method::POST, &format!("v1/bridges/{bridge}/say"), &[], Some(&json!({ "word": word }))).await
    }

    pub async fn logs(&self) -> CallResult<Vec<LogInfo>> {
        self.call(Method::GET, "v1/logs", &[], None::<&()>).await
    }

    /// What follows `since` in a log: as many as `limit`, or about 3 MB.
    pub async fn log<E: DeserializeOwned>(&self, log: &str, since: u64, limit: usize) -> CallResult<LogPage<E>> {
        let req = self.http.get(self.url(&format!("v1/logs/{log}"))).query(&[("since", since.to_string()), ("limit", limit.to_string())]).timeout(LARGE);
        let text = self.send(req).await?.text().await.map_err(|e| CallError::Other(e.into()))?;
        serde_json::from_str(&text).map_err(|e| CallError::Other(e.into()))
    }

    /// Adds records to a log of this PC's own, and starts it with the first. `bridge`: whose keys it's for.
    pub async fn append<E: Serialize>(&self, log: &str, bridge: &str, entries: &[E]) -> CallResult<()> {
        let body = serde_json::to_vec(&json!({ "bridge": bridge, "entries": entries })).map_err(|e| CallError::Other(e.into()))?;
        let req = self.http.put(self.url(&format!("v1/logs/{log}"))).header("content-type", "application/json").body(body).timeout(LARGE);
        self.send(req).await.map(drop)
    }

    /// Puts proofs in the place of records, and deletes the files that go with them.
    pub async fn remove_records(&self, log: &str, entries: &[Value], files: &[String]) -> CallResult<()> {
        self.call(Method::POST, &format!("v1/logs/{log}/remove"), &[], Some(&json!({ "entries": entries, "files": files }))).await
    }

    /// A piece of a file: on its way to the bridge, or for good if it belongs to a log of this PC's.
    pub async fn put_piece(&self, file: &str, n: u64, data: Vec<u8>, log: Option<&str>) -> CallResult<()> {
        let req = self.http.put(self.url(&format!("v1/files/{file}/{n}"))).query(&log.map(|l| [("log", l)]).unwrap_or_default()).header("content-type", "application/octet-stream").body(data).timeout(LARGE);
        self.send(req).await.map(drop)
    }

    pub async fn piece(&self, file: &str, n: u64) -> CallResult<Vec<u8>> {
        let res = self.send(self.http.get(self.url(&format!("v1/files/{file}/{n}"))).timeout(LARGE)).await?;
        Ok(res.bytes().await.map_err(|e| CallError::Other(e.into()))?.to_vec())
    }

    pub async fn delete_file(&self, file: &str) -> CallResult<()> {
        self.call(Method::DELETE, &format!("v1/files/{file}"), &[], None::<&()>).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::client::tests::round_trips;

    #[test]
    fn reads_and_writes_the_servers_examples() {
        round_trips::<BridgeToken>("bridges.create.response");
        round_trips::<BridgeToken>("bridges.container.response");
        round_trips::<Vec<Bridge>>("bridges.response");
        round_trips::<ChatKeysResult>("bridges.keys.ok.response");
        round_trips::<ChatKeysResult>("bridges.keys.conflict.response");
        round_trips::<Vec<LogInfo>>("logs.response");
        round_trips::<LogPage<Value>>("logs.read.response");
    }
}
