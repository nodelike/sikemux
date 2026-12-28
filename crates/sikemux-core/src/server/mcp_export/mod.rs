//! ACL-enforced External MCP Export (`POST /mcp/research` and `Bearer skx_mcp_*` on `POST /mcp`).
//!
//! External MCP clients (Claude Desktop, Cursor, ChatGPT, internal agents) authenticate with a
//! hashed, scoped, revocable read-only bearer token (`skx_mcp_...`) and query Sikemux's cited
//! research brain with strict fail-closed principal & scope isolation.

use std::path::Path;
use std::sync::Arc;

use serde_json::Value;
use sikemux_process::sync::Locked;

use crate::server::parts::Parts;
use crate::server::Core;

pub(crate) mod acl;
pub(crate) mod rpc;
pub(crate) mod tokens;

#[cfg(test)]
mod tests;

pub(crate) use tokens::{
    AuthenticatedExportCaller, McpExportTokenView, McpExportTokens, MintExportTokenRequest,
    MintExportTokenResponse, EXPORT_TOKEN_PREFIX,
};

pub(crate) struct McpExport {
    tokens: McpExportTokens,
}

impl McpExport {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        Self {
            tokens: McpExportTokens::new(data_dir),
        }
    }

    pub(crate) fn mint_token(
        &self,
        req: MintExportTokenRequest,
    ) -> Result<MintExportTokenResponse, String> {
        self.tokens.mint(req)
    }

    pub(crate) fn list_tokens(&self) -> Vec<McpExportTokenView> {
        self.tokens.list()
    }

    pub(crate) fn revoke_token(&self, id: &str) -> Result<McpExportTokenView, String> {
        self.tokens.revoke(id)
    }

    pub(crate) fn authenticate(&self, bearer: &str) -> Option<AuthenticatedExportCaller> {
        self.tokens.authenticate(bearer)
    }

    pub(crate) async fn handle_jsonrpc(
        &self,
        core: &Arc<Core>,
        caller: AuthenticatedExportCaller,
        message: Value,
    ) -> Option<Value> {
        let core_clone = Arc::clone(core);
        let version = core.config().build.version.clone();
        tokio::task::spawn_blocking(move || {
            let db = core_clone.memory().db().locked();
            rpc::handle_jsonrpc_conn(db.connection(), &caller, &version, &message)
        })
        .await
        .ok()
        .flatten()
    }
}
