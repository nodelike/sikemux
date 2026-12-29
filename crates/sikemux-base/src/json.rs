//! Cold-path JSON helpers that route through `serde_json::Value` so callers share
//! one JSON lexer and formatter instead of monomorphizing `SliceRead`, `StrRead`,
//! and `PrettyFormatter` for every type. Keep `serde_json` directly on hot paths
//! and for types containing `u128`/`i128` or borrowed lifetimes.

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

pub fn from_slice<T: DeserializeOwned>(bytes: &[u8]) -> serde_json::Result<T> {
    let value: Value = serde_json::from_slice(bytes)?;
    serde_json::from_value(value)
}

pub fn from_str<T: DeserializeOwned>(text: &str) -> serde_json::Result<T> {
    let value: Value = serde_json::from_slice(text.as_bytes())?;
    serde_json::from_value(value)
}

pub fn to_vec_pretty<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<Vec<u8>> {
    let compact = serde_json::to_vec(value)?;
    let json: Value = serde_json::from_slice(&compact)?;
    serde_json::to_vec_pretty(&json)
}

pub fn to_string_pretty<T: Serialize + ?Sized>(value: &T) -> serde_json::Result<String> {
    let compact = serde_json::to_vec(value)?;
    let json: Value = serde_json::from_slice(&compact)?;
    serde_json::to_string_pretty(&json)
}

async fn response_value(response: reqwest::Response) -> Result<Value, String> {
    let bytes = response.bytes().await.map_err(|error| error.to_string())?;
    serde_json::from_slice(&bytes).map_err(|error| error.to_string())
}

pub async fn response_json<T: DeserializeOwned>(response: reqwest::Response) -> Result<T, String> {
    let value = response_value(response).await?;
    serde_json::from_value(value).map_err(|error| error.to_string())
}
