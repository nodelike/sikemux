//! Asking an ACP agent what it offers to pick, through a session nothing is said in.

use std::time::Duration;

use agent_client_protocol::schema::v1::{NewSessionRequest, AGENT_METHOD_NAMES};
use serde_json::{json, Value};
use sikemux_wire::protocol::ChatLaunch;

use crate::acp::native;
use crate::agent_accounts::antigravity as accounts;

use super::super::pending::STOPPED_BEFORE_ANSWERING;
use super::super::process::{Reading, Reads};
use super::super::rpc::{Incoming, Rpc};
use super::helpers::{account_of, call, initialize, is_antigravity, spawn};

const LOOKUP_TIMEOUT: Duration = Duration::from_secs(60);

struct Answers(Rpc);

impl Reads for Answers {
    type Message = Value;
    type Nudge = ();

    fn message(&mut self, message: Value) {
        if let Some(Incoming::Request { id, method, .. }) = self.0.read(message) {
            self.0
                .refuse(id, &format!("Sikemux does not handle {method}"));
        }
    }

    fn closed(&mut self) {
        self.0.close();
    }
}

/// The models and efforts `launch`'s agent offers on its account.
pub async fn read_options(launch: &ChatLaunch) -> Result<Value, String> {
    tokio::time::timeout(LOOKUP_TIMEOUT, read(launch))
        .await
        .map_err(|_| "It took too long to answer".to_owned())?
}

async fn read(launch: &ChatLaunch) -> Result<Value, String> {
    let account = account_of(launch)?;
    let (process, writer, lines) = spawn(launch, account.as_ref(), None)?;
    let rpc = Rpc::new(writer, true);
    let (_reading, _) = Reading::start(Answers(rpc.clone()), lines);
    let answer = async {
        call(
            &rpc,
            AGENT_METHOD_NAMES.initialize,
            initialize(is_antigravity(launch)),
            None,
        )
        .await?;
        let session = NewSessionRequest::new(&launch.cwd);
        call(&rpc, AGENT_METHOD_NAMES.session_new, session, None).await
    };
    let setup = tokio::select! {
        biased;
        result = answer => match result {
            Err(error) if rpc.is_closed() && error.contains(STOPPED_BEFORE_ANSWERING) => {
                Err(process.exit_or(error).await)
            }
            other => other,
        },
        ended = process.exited() => Err(ended),
    }
    .map_err(|error| process.start_error(error));
    let confirmed = match account {
        Some(account) if setup.is_ok() => account.confirmed().await,
        _ => true,
    };
    process.stop().await;
    if !confirmed {
        return Err(accounts::WRONG_STORE.to_owned());
    }
    let options = native::with_model_config(setup?)
        .get_mut("configOptions")
        .map_or_else(|| json!([]), Value::take);
    if !crate::acp::pickers::options_offer_any(&options, "model") {
        return Err("The agent returned no models".to_owned());
    }
    Ok(options)
}
