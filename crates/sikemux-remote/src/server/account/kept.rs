//! An answer the account gave about itself, kept in the per-server account folder with the
//! account it is for, so a host that cannot reach the account still knows it after a restart.

use std::path::Path;

use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::api::host_send_any_on;
use super::{folder_for, show_on};
use crate::server::registry::ServerContext;
use crate::server::Core;

#[derive(Serialize, Deserialize)]
struct Kept<T> {
    user_id: String,
    answer: T,
}

/// What the account last answered in `file`, or nothing while `user_id` has not been answered.
pub async fn read<T: DeserializeOwned>(dir: &Path, file: &str, user_id: &str) -> Option<T> {
    let text = tokio::fs::read(dir.join(file)).await.ok()?;
    let kept: Kept<T> = serde_json::from_slice::<serde_json::Value>(&text)
        .and_then(serde_json::from_value)
        .ok()?;
    (kept.user_id == user_id).then_some(kept.answer)
}

/// Asks `server` `path`, keeps the answer in `server`'s isolated account folder `file`, shows it
/// and answers it.
pub async fn refresh_on<T: Serialize + DeserializeOwned>(
    core: &Core,
    server: &ServerContext,
    path: &str,
    file: &str,
) -> Option<T> {
    let (Some(user_id), Some(dir)) = (server.remote.owner(), folder_for(core, server)) else {
        return None;
    };
    let Ok(answer) = host_send_any_on(server, Method::GET, path, None).await else {
        return None;
    };
    let kept_at = dir.join(file);
    let (written, fresh) = match answer.status() {
        StatusCode::NOT_FOUND => match tokio::fs::remove_file(&kept_at).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => (Err(error), None),
            _ => (Ok(()), None),
        },
        status if status.is_success() => {
            if server.account.pending_approval_reason().is_some() {
                server.account.clear_pending_approval();
            }
            let raw = answer.bytes().await.ok()?;
            let answer: T = serde_json::from_slice::<serde_json::Value>(&raw)
                .and_then(serde_json::from_value)
                .ok()?;
            let kept = Kept { user_id, answer };
            let bytes = serde_json::to_value(&kept)
                .and_then(|value| serde_json::to_vec(&value))
                .ok()?;
            let written = sikemux_base::runtime::spawn_blocking(move || {
                std::fs::create_dir_all(kept_at.parent().unwrap_or(&kept_at))?;
                sikemux_process::files::write_atomic(&kept_at, &bytes, true)
            })
            .await
            .unwrap_or_else(|error| Err(std::io::Error::other(error)));
            (written, Some(kept.answer))
        }
        status => {
            let said = answer.text().await.unwrap_or_default();
            if let Some(reason) =
                crate::accounts::auth_config::device_pending_approval_reason(status.as_u16(), &said)
            {
                server.account.set_pending_approval(Some(reason.clone()));
                server.set_reach(
                    sikemux_view::device::ServerReach::PendingApproval,
                    Some(reason),
                );
                show_on(core, server).await;
            }
            return None;
        }
    };
    if let Err(error) = written {
        eprintln!("sikemux core: could not keep the account's answer to {path}: {error}");
    }
    show_on(core, server).await;
    fresh
}
