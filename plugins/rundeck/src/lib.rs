// Rundeck integration: projects, jobs, running jobs and following them, as agent
// tools. Rundeck speaks bearer-token REST, so we call the API directly with reqwest.

mod agent;
mod auth;
mod client;
mod config;
mod definition;
mod error;
mod executions;
mod jobs;
mod logs;
mod plan;
mod projects;
mod shape;
mod watch;

use serde::Deserialize;
use serde_json::Value;
use sikemux_plugin_api::{
    boxed_answer, params, reply, Plugin, PluginContext, PluginError, PluginFuture,
};

use crate::client::Session;
use crate::config::Saved;
use crate::error::RundeckResult;

sikemux_plugin_api::plugin!(Rundeck);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExecutionParams {
    #[serde(deserialize_with = "executions::id_from_string_or_number")]
    execution_id: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FindJobsParams {
    project: Option<String>,
    filter: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OutcomeParams {
    #[serde(deserialize_with = "executions::id_from_string_or_number")]
    execution_id: u64,
    #[serde(default)]
    wait: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExcerptParams {
    #[serde(deserialize_with = "executions::id_from_string_or_number")]
    execution_id: u64,
    tail: Option<usize>,
    grep: Option<String>,
}

async fn signed_in(ctx: &PluginContext) -> RundeckResult<(Session, Saved)> {
    let saved = config::load(ctx.data_dir()).await?;
    Ok((Session::of(&saved)?, saved))
}

async fn dispatch_signed_in(
    session: &Session,
    saved: &Saved,
    method: &str,
    input: Value,
) -> sikemux_plugin_api::PluginResult<Value> {
    let branch_options = &saved.settings.branch_options;
    let work: PluginFuture<'_, Value> = match method {
        "projects" => boxed_answer(projects::projects(session)),
        "abort" => {
            let ExecutionParams { execution_id } = params(input)?;
            boxed_answer(executions::abort(session, execution_id))
        }
        "agentJobs" => {
            let FindJobsParams { project, filter } = params(input)?;
            boxed_answer(agent::find_jobs(session, project, filter))
        }
        "agentRun" => boxed_answer(agent::run(session, params(input)?)),
        "agentExport" => boxed_answer(definition::export(session, params(input)?)),
        "agentImport" => boxed_answer(definition::import(session, params(input)?)),
        "agentCreate" => boxed_answer(definition::create(session, params(input)?)),
        "agentEdit" => boxed_answer(definition::edit(session, params(input)?)),
        "agentDelete" => boxed_answer(definition::delete(session, params(input)?)),
        "agentExecutions" => boxed_answer(agent::history(session, params(input)?, branch_options)),
        "agentExecution" => {
            let OutcomeParams { execution_id, wait } = params(input)?;
            boxed_answer(agent::execution(session, execution_id, wait))
        }
        "agentLogs" => {
            let ExcerptParams {
                execution_id,
                tail,
                grep,
            } = params(input)?;
            Box::pin(async move {
                sikemux_plugin_api::answer(logs::excerpt(
                    session,
                    execution_id,
                    tail.unwrap_or(100),
                    grep.as_deref(),
                ))
                .await
            })
        }
        "agentPlan" => boxed_answer(agent::plan(session, params(input)?, branch_options)),
        _ => return Err(PluginError::unknown_method(method)),
    };
    work.await
}

impl Plugin for Rundeck {
    fn vault(&self) -> Option<&'static dyn sikemux_plugin_api::vault::Book> {
        Some(&config::BOOK)
    }

    fn call<'a>(
        &'a self,
        ctx: &'a PluginContext,
        method: &'a str,
        input: Value,
    ) -> PluginFuture<'a, Value> {
        Box::pin(async move {
            let data_dir = ctx.data_dir();
            let work: PluginFuture<'_, Value> = match method {
                "status" => Box::pin(async move { reply(auth::status(data_dir).await) }),
                "login" => boxed_answer(auth::login(data_dir, params(input)?)),
                "signInWithToken" => boxed_answer(auth::login_with_token(data_dir, params(input)?)),
                "signOut" => boxed_answer(auth::logout(data_dir)),
                "lists" => boxed_answer(auth::lists(data_dir)),
                "setLists" => boxed_answer(auth::set_lists(data_dir, params(input)?)),
                _ => Box::pin(async move {
                    let (session, saved) = signed_in(ctx).await?;
                    dispatch_signed_in(&session, &saved, method, input).await
                }),
            };
            work.await
        })
    }

    fn offers_agent_tools<'a>(
        &'a self,
        ctx: &'a PluginContext,
        _remotes: &'a [String],
    ) -> PluginFuture<'a, bool> {
        Box::pin(async move {
            Ok(config::load(ctx.data_dir())
                .await
                .is_ok_and(|saved| saved.is_signed_in()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn execution_ids_may_be_strings() {
        let p: ExecutionParams = params(serde_json::json!({"executionId": "42"})).unwrap();
        assert_eq!(p.execution_id, 42);
    }
}
