//! Which releases this host follows, as its account hears it. The account decides by it whom a
//! feature in preview on nightly is open to.

use reqwest::Method;
use sikemux_view::prefs::UpdateChannel;

use super::account::api::host_request_on;
use super::remote_state::RemoteParts;
use super::updates::channel;
use super::{Core, CoreResult};
use crate::accounts::protocol::{FollowedChannel, FollowedReleases};

/// Tells every signed-in account server. If one cannot be reached it is told when its connection is next up.
pub(super) fn tell(core: &Core) {
    let servers: Vec<_> = core
        .servers()
        .list()
        .into_iter()
        .filter(|server| server.remote.owner().is_some())
        .collect();
    if servers.is_empty() {
        return;
    }
    let (Some(core), Ok(runtime)) = (core.arc(), tokio::runtime::Handle::try_current()) else {
        return;
    };
    runtime.spawn(async move {
        for server in servers {
            if let Err(error) = put(&core, &server).await {
                eprintln!(
                    "sikemux core: {} was not told which releases this computer follows: {error}",
                    server.server_id
                );
            }
        }
    });
}

async fn put(core: &Core, server: &super::registry::ServerContext) -> CoreResult<()> {
    let channel = match channel(core) {
        UpdateChannel::Stable => FollowedChannel::Stable,
        UpdateChannel::Nightly => FollowedChannel::Nightly,
        UpdateChannel::Staff => FollowedChannel::Staff,
    };
    let body = serde_json::to_value(FollowedReleases { channel })?;
    host_request_on(
        core,
        server,
        Method::PUT,
        "/v1/account/followed-releases",
        Some(body),
    )
    .await?;
    Ok(())
}
