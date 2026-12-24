//! What the signed-in account's plan allows, kept on disk so a host that cannot reach the
//! account still knows. The account says plan.changed when it changes, and the host reads it
//! again then and each time its live connection comes back.

use std::path::Path;

use super::kept;
use crate::accounts::protocol::Allowance;
use crate::server::registry::ServerContext;
use crate::server::remote_state::RemoteParts;
use crate::server::Core;

const FILE: &str = "allowance.json";
const PATH: &str = "/v1/account/allowance";

/// What `user_id`'s plan allows, or nothing while the account has not said.
pub async fn read(dir: &Path, user_id: &str) -> Option<Allowance> {
    kept::read(dir, FILE, user_id).await
}

/// Asks the primary account what its plan allows and shows the answer.
pub async fn refresh(core: &Core) {
    let primary = core.servers().primary();
    refresh_on(core, &primary).await;
}

/// Asks `server` what its plan allows and shows the answer.
pub async fn refresh_on(core: &Core, server: &ServerContext) {
    kept::refresh_on::<Allowance>(core, server, PATH, FILE).await;
}
