//! The agent catalog clients read, built from the core's own list.

use sikemux_view::catalog::{CatalogAgent, ChatDriver as Driver};

use crate::agent_catalog::ChatDriver;

pub fn view() -> Vec<CatalogAgent> {
    crate::agent_catalog::all()
        .into_iter()
        .map(|agent| CatalogAgent {
            kind: agent.kind.to_owned(),
            label: agent.label.to_owned(),
            about: agent.about.to_owned(),
            command: agent.command.to_owned(),
            brand: agent.brand.to_owned(),
            maker: agent.maker.map(str::to_owned),
            featured: agent.featured,
            accounts: agent.accounts,
            accounts_by_hand: agent.accounts_by_hand,
            account_variable: agent
                .accounts
                .then(|| agent.home.as_ref().map(|home| home.variable.to_owned()))
                .flatten(),
            usage: agent.usage,
            free_models: agent.free_models,
            deletable_chats: agent.deletable_chats,
            resumes_by_path: agent.resumes_by_path,
            relocatable_sessions: agent.relocatable_sessions,
            bypass: agent.bypass,
            terminal_bypass: agent.terminal.bypass.is_some(),
            auto: agent.auto,
            commit_models: agent
                .commit_models
                .iter()
                .map(|model| (*model).to_owned())
                .collect(),
            efforts: agent
                .efforts
                .iter()
                .map(|effort| (*effort).to_owned())
                .collect(),
            install: agent.install_command().map(str::to_owned),
            login: agent
                .login
                .map(|login| login.iter().map(|arg| (*arg).to_owned()).collect()),
            chat: agent.chat.as_ref().map(|chat| match chat {
                ChatDriver::Claude => Driver::Claude,
                ChatDriver::Codex => Driver::Codex,
                ChatDriver::Muse => Driver::Muse,
                ChatDriver::Pi => Driver::Pi,
                ChatDriver::Opencode => Driver::Opencode,
                ChatDriver::Acp { .. } => Driver::Acp,
            }),
            custom: sikemux_agents::custom_agents::is_custom(agent.kind),
            args: match &agent.chat {
                Some(ChatDriver::Acp { args, .. })
                    if sikemux_agents::custom_agents::is_custom(agent.kind) =>
                {
                    args.iter().map(|arg| (*arg).to_owned()).collect()
                }
                _ => Vec::new(),
            },
        })
        .collect()
}
