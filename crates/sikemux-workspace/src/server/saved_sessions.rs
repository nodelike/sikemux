//! Renaming or deleting a recent conversation in its CLI's own history.

use crate::server::workspace_state::WorkspaceParts;
pub use sikemux_calls::saved_sessions::{RecentChat, RecentRenamed};
use std::sync::Arc;

use crate::sessions;

use super::{Core, CoreResult};

/// Renames a recent chat in its CLI's own history, as the launcher that found it signs in.
pub async fn rename_recent(core: &Arc<Core>, renamed: RecentRenamed) -> CoreResult<()> {
    let session = core
        .workspaces()
        .recent_session(&renamed.recent, renamed.cwd)?;
    sessions::rename::rename(session, renamed.title).await?;
    core.workspaces().recent_stale();
    Ok(())
}

/// Deletes a recent chat from its CLI's own history, for good.
pub async fn delete_recent(core: &Arc<Core>, chat: RecentChat) -> CoreResult<()> {
    let session = core.workspaces().recent_session(&chat.recent, chat.cwd)?;
    sessions::delete::delete(session).await?;
    core.workspaces().recent_stale();
    Ok(())
}
