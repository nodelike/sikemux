use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::future::ready;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use sikemux_process::paths::home;

use super::recent::{Found, Hit, Listed, PageScan};
use super::{condense, AgentSession, FileStamp};
use crate::agent_accounts::defaults::clean_model;
use crate::agent_accounts::status::AgentStatus;
use crate::agent_ops::{AgentOps, Pending, SessionPlaces};
use crate::launch::tools::TerminalSetup;

fn empryo_root() -> Option<PathBuf> {
    Some(home()?.join(".empryo"))
}

fn threads_db() -> Option<Connection> {
    let db = empryo_root()?.join("threads.db");
    let conn = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    conn.busy_timeout(std::time::Duration::from_millis(100))
        .ok()?;
    Some(conn)
}

fn folders<'a>(projects: &[&'a str]) -> HashMap<String, &'a str> {
    let mut folders = HashMap::new();
    for project in projects {
        folders.insert((*project).to_owned(), *project);
        if let Ok(resolved) = sikemux_process::files::real_path(project) {
            folders
                .entry(resolved.to_string_lossy().into_owned())
                .or_insert(*project);
        }
    }
    folders
}

fn sessions_in(conn: &Connection, projects: Option<&[&str]>) -> Vec<(u64, Found)> {
    let folders = projects.map(folders);
    if folders.as_ref().is_some_and(HashMap::is_empty) {
        return Vec::new();
    }
    let Ok(mut stmt) = conn.prepare(
        "SELECT id, checkout, session_dir, COALESCE(title, ''), COALESCE(updated_at, 0) \
         FROM threads \
         WHERE state = 'present' AND message_count > 0 \
         ORDER BY updated_at DESC",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([], |row| {
        let id = row.get::<_, String>(0)?;
        let checkout = row.get::<_, String>(1)?;
        let session_dir = row.get::<_, String>(2)?;
        let title = row.get::<_, String>(3)?;
        let updated_at_ms = row.get::<_, i64>(4).unwrap_or(0).max(0) as u64;
        let title = condense(&title).unwrap_or_else(|| id.chars().take(13).collect());
        Ok((
            checkout,
            session_dir,
            updated_at_ms,
            AgentSession {
                id,
                title,
                mtime: updated_at_ms / 1000,
            },
        ))
    }) else {
        return Vec::new();
    };
    rows.filter_map(Result::ok)
        .filter_map(|(checkout, session_dir, updated_at_ms, session)| {
            if session_dir.is_empty() || !Path::new(&session_dir).exists() {
                return None;
            }
            let project = match &folders {
                Some(folders) => folders
                    .get(&checkout)
                    .copied()
                    .or_else(|| {
                        let resolved = sikemux_process::files::real_path(&checkout).ok()?;
                        folders.get(resolved.to_string_lossy().as_ref()).copied()
                    })?
                    .to_owned(),
                None => checkout,
            };
            Some((
                updated_at_ms,
                Found {
                    project,
                    session,
                    place: None,
                    stamp: None,
                },
            ))
        })
        .collect()
}

pub struct Empryo;

impl AgentOps for Empryo {
    fn home(&self) -> Option<PathBuf> {
        empryo_root()
    }

    fn sessions(&self, cwd: &str, _config_path: Option<&str>) -> Vec<AgentSession> {
        let Some(conn) = threads_db() else {
            return Vec::new();
        };
        sessions_in(&conn, Some(&[cwd]))
            .into_iter()
            .take(400)
            .map(|(_, found)| found.session)
            .collect()
    }

    fn recent(&self, scan: &PageScan<'_>, _config_path: Option<&str>) -> Vec<Hit> {
        let Some(conn) = threads_db() else {
            return Vec::new();
        };
        let projects: Option<Vec<&str>> = scan
            .projects()
            .map(|projects| projects.map(String::as_str).collect());
        let listed = sessions_in(&conn, projects.as_deref())
            .into_iter()
            .map(|(at_ms, found)| Listed {
                at_ms,
                key: found.session.id.clone(),
                item: found,
            })
            .collect();
        scan.collect(listed, |found| Some(found.clone()))
    }

    fn session_places(&self, _cwd: &str, _config_path: Option<&str>) -> SessionPlaces {
        SessionPlaces {
            sessions: Vec::new(),
            listings: empryo_root().into_iter().collect(),
        }
    }

    fn prose_stamp(&self, found: &Found) -> Option<FileStamp> {
        Some(FileStamp::at_secs(found.session.mtime))
    }

    fn terminal_tools<'a>(
        &'a self,
        _setup: &'a mut TerminalSetup<'_>,
    ) -> Pending<'a, Result<Vec<String>, String>> {
        Box::pin(ready(Ok(Vec::new())))
    }

    fn default_model(&self, _config_path: Option<&str>) -> Option<String> {
        let bytes = fs::read(empryo_root()?.join("config.json")).ok()?;
        let config: Value = serde_json::from_slice(&bytes).ok()?;
        clean_model(config.get("defaultModel")?.as_str()?)
    }

    fn skills_folder(&self) -> Option<PathBuf> {
        Some(empryo_root()?.join("skills"))
    }

    fn sign_in_status<'a>(
        &self,
        program: &'a Path,
        config_path: Option<&'a str>,
        providers: BTreeMap<String, String>,
    ) -> Pending<'a, AgentStatus> {
        Box::pin(crate::agent_accounts::status::empryo_sign_in(
            program,
            config_path,
            providers,
        ))
    }
}
