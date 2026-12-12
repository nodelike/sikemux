//! Every page an agent showed, findable again: one row per page, saying who showed it, in which
//! project, when, and the ask or call it went with. The same agent showing the same title again
//! makes a new version of that page. Pages expire on their own: a call's a day after the call
//! settles, any other a week after it was last shown. Pinned pages surface at the top of lists.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use sikemux_calls::harness::{
    ListedPage, PageLife, PageSender, PageShare, PageVersion, PageVersions,
};
use sikemux_process::clock::epoch_ms;
use sikemux_process::sync::Locked;

use crate::server::changed::{ChangedCore, Topic, What};
use crate::server::parts::Parts;

const DATABASE: &str = "pages.sqlite3";
const SCHEMA_VERSION: i64 = 2;
const BACKFILLED_VERSION: i64 = 3;
const PINNED_VERSION: i64 = 4;
const FROM_TEAMMATE_VERSION: i64 = 5;
const WAL_SIZE_LIMIT: i64 = 8 * 1024 * 1024;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const CALL_PAGE_STAYS_MS: u64 = DAY_MS;
const PAGE_STAYS_MS: u64 = 7 * DAY_MS;
const SWEEP_EVERY: Duration = Duration::from_secs(60 * 60);
/// How many pages an agent's page_list gives.
pub(crate) const MOST_LISTED: i64 = 50;
/// How many pages a project's library holds.
pub(crate) const LIBRARY_HOLDS: i64 = 1000;

#[derive(Clone, Debug, Default)]
pub(crate) struct Shown {
    pub id: String,
    pub title: String,
    pub project: String,
    pub agent: String,
    pub name: String,
    pub ask: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PageVersionInfo {
    pub id: String,
    pub title: String,
    pub version: u64,
    pub versions: u64,
    pub latest_id: String,
}

/// The link page `id` is shared through, while it works.
#[derive(Clone, Debug)]
pub(crate) struct Link {
    pub id: String,
    pub key: String,
    /// The `:root` rule of the theme the page was shared in, which each new version is sealed in.
    pub theme: String,
    /// Whether the page's title and the sharer's name go with it unsealed, for the link's preview.
    pub told: bool,
}

/// A shared page whose stored copy on the server is behind its latest version.
#[derive(Clone, Debug)]
pub(crate) struct PendingShare {
    pub link: Link,
    pub behind: i64,
    pub page_id: Option<String>,
    pub title: String,
}

pub(crate) struct PageIndex {
    path: Option<PathBuf>,
    connection: Mutex<Option<Connection>>,
}

impl PageIndex {
    pub(crate) fn new(data_dir: Option<&Path>) -> Self {
        Self {
            path: data_dir.map(|dir| dir.join(DATABASE)),
            connection: Mutex::new(None),
        }
    }

    fn with<T>(
        &self,
        work: impl FnOnce(&mut Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        let path = self
            .path
            .as_deref()
            .ok_or_else(|| "this core keeps no pages index".to_owned())?;
        let mut guard = self.connection.locked();
        if guard.is_none() {
            *guard = Some(open(path)?);
        }
        let Some(connection) = guard.as_mut() else {
            return Err("the pages index could not be opened".into());
        };
        work(connection)
    }

    /// Indexes a page just shown. A new version of a pinned page stays pinned.
    pub(crate) fn add(&self, shown: &Shown) -> Result<(), String> {
        let now = epoch_ms() as i64;
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            tx.execute(
                "INSERT OR REPLACE INTO pages (id, title, project, agent, name, at, ask, seen, pinned)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?6, COALESCE(
                    (SELECT MAX(pinned) FROM pages WHERE agent = ?4 AND title = ?2), 0))",
                params![
                    shown.id,
                    shown.title,
                    shown.project,
                    shown.agent,
                    shown.name,
                    now,
                    shown.ask.map(|ask| ask as i64),
                ],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "UPDATE page_shares
                 SET behind = behind + 1, problem = NULL
                 WHERE agent = ?1 AND title = ?2",
                params![shown.agent, shown.title],
            )
            .map_err(|error| error.to_string())?;
            tx.commit().map_err(|error| error.to_string())
        })
    }

    pub(crate) fn rename_project(
        &self,
        old_root: &Path,
        new_root: &Path,
        old_worktrees: &Path,
        new_worktrees: &Path,
    ) {
        if self.path.is_none() {
            return;
        }
        let old_str = old_root.to_string_lossy().into_owned();
        let new_str = new_root.to_string_lossy().into_owned();
        let old_prefix = format!("{old_str}/");
        let new_prefix = format!("{new_str}/");
        let old_wt_prefix = format!("{}/", old_worktrees.to_string_lossy());
        let new_wt_prefix = format!("{}/", new_worktrees.to_string_lossy());
        let _ = self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            tx.execute(
                "UPDATE pages SET project = ?2 WHERE project = ?1",
                params![old_str, new_str],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "UPDATE pages SET project = ?2 || substr(project, length(?1) + 1)
                 WHERE substr(project, 1, length(?1)) = ?1",
                params![old_prefix, new_prefix],
            )
            .map_err(|error| error.to_string())?;
            tx.execute(
                "UPDATE pages SET project = ?2 || substr(project, length(?1) + 1)
                 WHERE substr(project, 1, length(?1)) = ?1",
                params![old_wt_prefix, new_wt_prefix],
            )
            .map_err(|error| error.to_string())?;
            tx.commit().map_err(|error| error.to_string())
        });
    }

    /// Indexes an artifact, chat snapshot, or screenshot received from a teammate.
    pub(crate) fn add_received(&self, shown: &Shown, sender: &PageSender) -> Result<(), String> {
        let now = epoch_ms() as i64;
        let sender_json = serde_json::to_string(sender).map_err(|error| error.to_string())?;
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            tx.execute(
                "INSERT OR REPLACE INTO pages
                    (id, title, project, agent, name, at, ask, seen, pinned, from_teammate)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?6, 0, ?7)",
                params![
                    shown.id,
                    shown.title,
                    shown.project,
                    shown.agent,
                    shown.name,
                    now,
                    sender_json,
                ],
            )
            .map_err(|error| error.to_string())?;
            tx.commit().map_err(|error| error.to_string())
        })
    }

    /// Marks a received item as read (clears the unread dot) when opened.
    pub(crate) fn mark_received_read(&self, id: &str) -> Result<bool, String> {
        self.with(|connection| {
            let raw: Option<String> = connection
                .query_row(
                    "SELECT from_teammate FROM pages WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?
                .flatten();
            let Some(raw) = raw else {
                return Ok(false);
            };
            let Ok(mut sender) = serde_json::from_str::<PageSender>(&raw) else {
                return Ok(false);
            };
            if !sender.unread {
                return Ok(false);
            }
            sender.unread = false;
            let updated = serde_json::to_string(&sender).map_err(|error| error.to_string())?;
            connection
                .execute(
                    "UPDATE pages SET from_teammate = ?2 WHERE id = ?1",
                    params![id, updated],
                )
                .map_err(|error| error.to_string())?;
            Ok(true)
        })
    }

    /// Reads the `PageSender` metadata of a received page, if any.
    pub(crate) fn sender_of(&self, id: &str) -> Option<PageSender> {
        self.with(|connection| {
            let raw: Option<String> = connection
                .query_row(
                    "SELECT from_teammate FROM pages WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?
                .flatten();
            Ok(raw.and_then(|json| serde_json::from_str::<PageSender>(&json).ok()))
        })
        .ok()
        .flatten()
    }

    /// Removes a received page by id (used by 3s Undo), returning its sender metadata if present.
    pub(crate) fn remove_received(&self, id: &str) -> Result<Option<PageSender>, String> {
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let raw: Option<String> = tx
                .query_row(
                    "SELECT from_teammate FROM pages WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?
                .flatten();
            let Some(raw) = raw else {
                return Ok(None);
            };
            tx.execute("DELETE FROM pages WHERE id = ?1", [id])
                .map_err(|error| error.to_string())?;
            tx.commit().map_err(|error| error.to_string())?;
            Ok(serde_json::from_str::<PageSender>(&raw).ok())
        })
    }

    /// Page `id` was shown again: its week starts over, and it goes with `ask` too when it went
    /// with none. Its `at` moves on only when it is the latest version and what it holds `changed`.
    pub(crate) fn shown_again(
        &self,
        id: &str,
        ask: Option<u64>,
        changed: bool,
    ) -> Result<Option<String>, String> {
        let now = epoch_ms() as i64;
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let title: Option<String> = tx
                .query_row("SELECT title FROM pages WHERE id = ?1", [id], |row| {
                    row.get(0)
                })
                .optional()
                .map_err(|error| error.to_string())?;
            let latest_id: Option<String> = tx
                .query_row(
                    "SELECT latest.id
                     FROM pages AS target
                     JOIN pages AS latest
                         ON latest.agent = target.agent AND latest.title = target.title
                     WHERE target.id = ?1
                     ORDER BY latest.at DESC, latest.rowid DESC
                     LIMIT 1",
                    [id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?;
            let effective_changed =
                changed && latest_id.as_deref().is_none_or(|latest| latest == id);
            tx.execute(
                "UPDATE pages SET ask = COALESCE(ask, ?2), seen = ?3, at = IIF(?4, ?3, at)
                 WHERE id = ?1",
                params![id, ask.map(|ask| ask as i64), now, effective_changed],
            )
            .map_err(|error| error.to_string())?;
            if effective_changed {
                tx.execute(
                    "UPDATE page_shares
                     SET behind = behind + 1, problem = NULL
                     WHERE (agent, title) = (SELECT agent, title FROM pages WHERE id = ?1)",
                    params![id],
                )
                .map_err(|error| error.to_string())?;
            }
            tx.commit().map_err(|error| error.to_string())?;
            Ok(title)
        })
    }

    /// Whether `id` is the newest snapshot in its `(agent, title)` group (or unindexed).
    pub(crate) fn is_latest(&self, id: &str) -> Result<bool, String> {
        self.with(|connection| {
            let latest_id: Option<String> = connection
                .query_row(
                    "SELECT latest.id
                     FROM pages AS target
                     JOIN pages AS latest
                         ON latest.agent = target.agent AND latest.title = target.title
                     WHERE target.id = ?1
                     ORDER BY latest.at DESC, latest.rowid DESC
                     LIMIT 1",
                    [id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?;
            Ok(latest_id.as_deref().is_none_or(|latest| latest == id))
        })
    }

    /// Pins or unpins every version of page `id` so it surfaces at the top of lists.
    pub(crate) fn pin(&self, id: &str, pinned: bool) -> Result<(), String> {
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let changed = tx
                .execute(
                    "UPDATE pages SET pinned = ?2
                     WHERE (agent, title) = (SELECT agent, title FROM pages WHERE id = ?1)",
                    params![id, pinned],
                )
                .map_err(|error| error.to_string())?;
            if changed == 0 {
                return Err("that page is gone".into());
            }
            tx.commit().map_err(|error| error.to_string())
        })
    }

    pub(crate) fn link_calls(&self, ids: &[String], call: &str) {
        let _ = self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            {
                let mut stmt = tx
                    .prepare_cached("UPDATE pages SET call = ?2 WHERE id = ?1")
                    .map_err(|error| error.to_string())?;
                for id in ids {
                    let _ = stmt.execute(params![id, call]);
                }
            }
            tx.commit().map_err(|error| error.to_string())
        });
    }

    pub(crate) fn has_page(&self, id: &str) -> bool {
        self.with(|connection| {
            connection
                .query_row("SELECT 1 FROM pages WHERE id = ?1 LIMIT 1", [id], |row| {
                    row.get::<_, i64>(0)
                })
                .optional()
                .map_err(|error| error.to_string())
        })
        .ok()
        .flatten()
        .is_some()
    }

    pub(crate) fn title_of(&self, id: &str) -> Option<String> {
        self.with(|connection| {
            connection
                .query_row("SELECT title FROM pages WHERE id = ?1", [id], |row| {
                    row.get(0)
                })
                .optional()
                .map_err(|error| error.to_string())
        })
        .ok()
        .flatten()
    }

    /// The agent that showed page `id`, and the folder of its project.
    pub(crate) fn shown_by(&self, id: &str) -> Option<(String, String)> {
        self.with(|connection| {
            connection
                .query_row(
                    "SELECT agent, project FROM pages WHERE id = ?1",
                    [id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(|error| error.to_string())
        })
        .ok()
        .flatten()
    }

    /// The latest version of at most `most` pages whose title holds every one of `words`, newest
    /// first, from `project` alone when one is named. `open` names the calls still open.
    pub(crate) fn list(
        &self,
        words: &[String],
        project: Option<&str>,
        open_calls: &HashSet<String>,
        most: i64,
    ) -> Result<Vec<ListedPage>, String> {
        self.list_filtered(words, project, None, open_calls, most)
    }

    /// The latest version of at most `most` pages shown by any agent in `agents`, newest first.
    pub(crate) fn list_for_agents(
        &self,
        agents: &[String],
        words: &[String],
        open_calls: &HashSet<String>,
        most: i64,
    ) -> Result<Vec<ListedPage>, String> {
        if agents.is_empty() {
            return Ok(Vec::new());
        }
        self.list_filtered(words, None, Some(agents), open_calls, most)
    }

    fn list_filtered(
        &self,
        words: &[String],
        project: Option<&str>,
        agents: Option<&[String]>,
        open_calls: &HashSet<String>,
        most: i64,
    ) -> Result<Vec<ListedPage>, String> {
        self.with(|connection| {
            settle(connection, open_calls).map_err(|error| error.to_string())?;
            let mut sql = String::from(
                "SELECT p.id, p.title, p.project, p.name, p.at, p.versions, p.pinned, p.call, p.settled,
                    p.seen, s.id, s.key, s.problem, p.agent, p.from_teammate, p.versions, p.id FROM (
                    SELECT *, COUNT(*) OVER version AS versions,
                        ROW_NUMBER() OVER (version ORDER BY at DESC, rowid DESC) AS newest
                    FROM pages WINDOW version AS (PARTITION BY agent, title)
                ) AS p LEFT JOIN page_shares AS s
                    ON (s.agent, s.title) = (p.agent, p.title)
                WHERE p.newest = 1",
            );
            let mut values: Vec<String> = Vec::new();
            if let Some(project) = project {
                values.push(project.to_owned());
                sql.push_str(&format!(
                    " AND (p.project = ?{} OR (p.from_teammate IS NOT NULL AND p.project = ''))",
                    values.len()
                ));
            }
            if let Some(agents) = agents {
                let start = values.len() + 1;
                let placeholders: Vec<String> = (0..agents.len())
                    .map(|offset| format!("?{}", start + offset))
                    .collect();
                values.extend(agents.iter().cloned());
                sql.push_str(&format!(" AND p.agent IN ({})", placeholders.join(", ")));
            }
            for word in words {
                let escaped = word
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_");
                values.push(format!("%{escaped}%"));
                let like_param = values.len();
                if crate::pages::is_page_id(word) {
                    values.push(word.to_owned());
                    let id_param = values.len();
                    sql.push_str(&format!(
                        " AND (p.id = ?{id_param} OR p.title LIKE ?{like_param} ESCAPE '\\' OR EXISTS (SELECT 1 FROM pages AS v WHERE v.id = ?{id_param} AND v.agent = p.agent AND v.title = p.title))"
                    ));
                } else {
                    sql.push_str(&format!(" AND p.title LIKE ?{like_param} ESCAPE '\\'"));
                }
            }
            sql.push_str(&format!(" ORDER BY p.pinned DESC, p.at DESC LIMIT {most}"));
            let mut statement = connection
                .prepare(&sql)
                .map_err(|error| error.to_string())?;
            let rows = statement
                .query_map(rusqlite::params_from_iter(values), listed_row)
                .map_err(|error| error.to_string())?;
            rows.collect::<rusqlite::Result<_>>()
                .map_err(|error| error.to_string())
        })
    }

    pub(crate) fn get(
        &self,
        id: &str,
        open_calls: &HashSet<String>,
    ) -> Result<Option<ListedPage>, String> {
        self.with(|connection| {
            settle(connection, open_calls).map_err(|error| error.to_string())?;
            connection
                .query_row(
                    "SELECT p.id, p.title, p.project, p.name, p.at,
                        (SELECT COUNT(*) FROM pages AS v WHERE v.agent = p.agent AND v.title = p.title),
                        p.pinned, p.call, p.settled, p.seen,
                        s.id, s.key, s.problem, p.agent, p.from_teammate,
                        (SELECT COUNT(*) FROM pages AS v
                         WHERE v.agent = p.agent AND v.title = p.title
                           AND (v.at < p.at OR (v.at = p.at AND v.rowid <= p.rowid))),
                        (SELECT l.id FROM pages AS l
                         WHERE l.agent = p.agent AND l.title = p.title
                         ORDER BY l.at DESC, l.rowid DESC LIMIT 1)
                     FROM pages AS p
                     LEFT JOIN page_shares AS s
                         ON (s.agent, s.title) = (p.agent, p.title)
                     WHERE p.id = ?1",
                    params![id],
                    listed_row,
                )
                .optional()
                .map_err(|error| error.to_string())
        })
    }

    /// All versions in `id`'s `(agent, title)` group, ordered newest-first.
    pub(crate) fn versions(
        &self,
        id: &str,
        open_calls: &HashSet<String>,
    ) -> Result<Option<PageVersions>, String> {
        self.with(|connection| {
            settle(connection, open_calls).map_err(|error| error.to_string())?;
            let mut statement = connection
                .prepare(
                    "SELECT v.id, v.title, v.at, v.name, v.agent, v.pinned,
                        v.call, v.settled, v.seen,
                        ROW_NUMBER() OVER (ORDER BY v.at ASC, v.rowid ASC) AS ordinal
                     FROM pages AS target
                     JOIN pages AS v
                         ON v.agent = target.agent AND v.title = target.title
                     WHERE target.id = ?1
                     ORDER BY v.at DESC, v.rowid DESC",
                )
                .map_err(|error| error.to_string())?;
            let mut versions: Vec<PageVersion> = statement
                .query_map(params![id], |row| {
                    Ok(PageVersion {
                        id: row.get(0)?,
                        title: row.get(1)?,
                        created_at: row.get::<_, i64>(2)? as u64,
                        agent: row.get(3)?,
                        agent_id: row.get(4)?,
                        pinned: row.get(5)?,
                        life: life_of(row, 6)?,
                        version: row.get::<_, i64>(9)? as u64,
                        is_latest: false,
                    })
                })
                .map_err(|error| error.to_string())?
                .collect::<rusqlite::Result<_>>()
                .map_err(|error| error.to_string())?;
            let Some(first) = versions.first_mut() else {
                return Ok(None);
            };
            first.is_latest = true;
            let latest_id = first.id.clone();
            Ok(Some(PageVersions {
                latest_id,
                versions,
            }))
        })
    }

    /// Snapshot ordinal, group total, and latest id for `id`.
    pub(crate) fn version_info(&self, id: &str) -> Option<PageVersionInfo> {
        self.with(|connection| {
            connection
                .query_row(
                    "SELECT p.id, p.title,
                        (SELECT COUNT(*) FROM pages AS v
                         WHERE v.agent = p.agent AND v.title = p.title
                           AND (v.at < p.at OR (v.at = p.at AND v.rowid <= p.rowid))),
                        (SELECT COUNT(*) FROM pages AS v
                         WHERE v.agent = p.agent AND v.title = p.title),
                        (SELECT l.id FROM pages AS l
                         WHERE l.agent = p.agent AND l.title = p.title
                         ORDER BY l.at DESC, l.rowid DESC LIMIT 1)
                     FROM pages AS p
                     WHERE p.id = ?1",
                    params![id],
                    |row| {
                        Ok(PageVersionInfo {
                            id: row.get(0)?,
                            title: row.get(1)?,
                            version: row.get::<_, i64>(2)? as u64,
                            versions: row.get::<_, i64>(3)? as u64,
                            latest_id: row.get(4)?,
                        })
                    },
                )
                .optional()
                .map_err(|error| error.to_string())
        })
        .ok()
        .flatten()
    }

    pub(crate) fn share_of(&self, id: &str) -> Result<Option<Link>, String> {
        self.with(|connection| share_of_with(connection, id))
    }

    /// The latest version of page `id`, with its live share's `behind` counter if shared.
    pub(crate) fn latest_for_page(
        &self,
        id: &str,
    ) -> Result<Option<(String, String, Option<i64>)>, String> {
        self.with(|connection| {
            connection
                .query_row(
                    "SELECT latest.id, latest.title, s.behind
                     FROM pages AS target
                     JOIN pages AS latest
                         ON latest.agent = target.agent AND latest.title = target.title
                     LEFT JOIN page_shares AS s
                         ON s.agent = target.agent AND s.title = target.title
                     WHERE target.id = ?1
                     ORDER BY latest.at DESC, latest.rowid DESC
                     LIMIT 1",
                    params![id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(|error| error.to_string())
        })
    }

    /// Page `id` is shared through `link` now, which keeps it. Answers whether a newer version
    /// arrived while this upload was in flight and still needs to upload.
    pub(crate) fn shared(
        &self,
        id: &str,
        link: &Link,
        expected_behind: Option<i64>,
    ) -> Result<bool, String> {
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let changed = tx
                .execute(
                    "UPDATE pages SET seen = ?2,
                        settled = CASE WHEN settled IS NULL THEN NULL ELSE ?2 END
                     WHERE (agent, title) = (SELECT agent, title FROM pages WHERE id = ?1)",
                    params![id, epoch_ms() as i64],
                )
                .map_err(|error| error.to_string())?;
            if changed == 0 {
                return Err("that page is gone".into());
            }
            tx.execute(
                "INSERT INTO page_shares (agent, title, id, key, anyone, expires, theme, behind, problem, told)
                 SELECT agent, title, ?2, ?3, ?4, ?5, ?6, 0, NULL, ?8 FROM pages WHERE id = ?1
                 ON CONFLICT(agent, title) DO UPDATE SET
                     id = excluded.id,
                     key = excluded.key,
                     anyone = excluded.anyone,
                     expires = excluded.expires,
                     theme = excluded.theme,
                     told = excluded.told,
                     behind = CASE
                         WHEN page_shares.id = excluded.id AND page_shares.behind = ?7 THEN 0
                         WHEN page_shares.id != excluded.id THEN 0
                         ELSE page_shares.behind
                     END,
                     problem = NULL",
                params![
                    id,
                    link.id,
                    link.key,
                    true,
                    0_i64,
                    link.theme,
                    expected_behind.unwrap_or(0),
                    link.told
                ],
            )
            .map_err(|error| error.to_string())?;
            let behind: i64 = tx
                .query_row(
                    "SELECT behind FROM page_shares WHERE id = ?1",
                    [&link.id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?
                .unwrap_or(0);
            tx.commit().map_err(|error| error.to_string())?;
            Ok(behind > 0)
        })
    }

    /// Lists the link ids of live shares waiting to upload.
    pub(crate) fn pending_shares(&self) -> Result<Vec<String>, String> {
        self.with(|connection| {
            let mut statement = connection
                .prepare_cached("SELECT id FROM page_shares WHERE behind > 0 AND problem IS NULL")
                .map_err(|error| error.to_string())?;
            let ids = statement
                .query_map([], |row| row.get(0))
                .map_err(|error| error.to_string())?
                .collect::<rusqlite::Result<Vec<String>>>()
                .map_err(|error| error.to_string())?;
            Ok(ids)
        })
    }

    /// The share `link_id` if it is still behind and not refused, with its newest page version.
    pub(crate) fn pending_for(&self, link_id: &str) -> Result<Option<PendingShare>, String> {
        self.with(|connection| {
            connection
                .query_row(
                    "SELECT s.id, s.key, s.theme, s.behind, s.title, p.id, p.title, s.told
                     FROM page_shares AS s
                     LEFT JOIN pages AS p
                         ON p.agent = s.agent AND p.title = s.title
                     WHERE s.id = ?1 AND s.behind > 0 AND s.problem IS NULL
                     ORDER BY p.at DESC, p.rowid DESC
                     LIMIT 1",
                    [link_id],
                    |row| {
                        let page_title: Option<String> = row.get(6)?;
                        Ok(PendingShare {
                            link: Link {
                                id: row.get(0)?,
                                key: row.get(1)?,
                                theme: row.get(2)?,
                                told: row.get(7)?,
                            },
                            behind: row.get(3)?,
                            title: page_title.unwrap_or(row.get(4)?),
                            page_id: row.get(5)?,
                        })
                    },
                )
                .optional()
                .map_err(|error| error.to_string())
        })
    }

    /// Marks `link_id` caught up when no newer version arrived since `seen_behind`.
    /// Answers whether a newer version is still waiting.
    pub(crate) fn mark_synced(&self, link_id: &str, seen_behind: i64) -> Result<bool, String> {
        self.with(|connection| {
            connection
                .execute(
                    "UPDATE page_shares SET behind = 0, problem = NULL WHERE id = ?1 AND behind = ?2",
                    params![link_id, seen_behind],
                )
                .map_err(|error| error.to_string())?;
            let behind: i64 = connection
                .query_row(
                    "SELECT behind FROM page_shares WHERE id = ?1",
                    [link_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| error.to_string())?
                .unwrap_or(0);
            Ok(behind > 0)
        })
    }

    /// Records why `link_id` stopped retrying, if no newer version arrived since `seen_behind`.
    pub(crate) fn set_problem(
        &self,
        link_id: &str,
        seen_behind: i64,
        problem: &str,
    ) -> Result<bool, String> {
        self.with(|connection| {
            let changed = connection
                .execute(
                    "UPDATE page_shares SET problem = ?3 WHERE id = ?1 AND behind = ?2",
                    params![link_id, seen_behind, problem],
                )
                .map_err(|error| error.to_string())?;
            Ok(changed > 0)
        })
    }

    /// Clears `problem` on shares still behind so they retry again, such as after signing back in.
    pub(crate) fn clear_problem(&self, problem: &str) -> Result<usize, String> {
        self.with(|connection| {
            connection
                .execute(
                    "UPDATE page_shares SET problem = NULL WHERE problem = ?1 AND behind > 0",
                    [problem],
                )
                .map_err(|error| error.to_string())
        })
    }

    /// Drops a share by its link id, such as once it expired or ended on the server.
    pub(crate) fn drop_share(&self, link_id: &str) -> Result<bool, String> {
        self.with(|connection| {
            let dropped = connection
                .execute("DELETE FROM page_shares WHERE id = ?1", [link_id])
                .map_err(|error| error.to_string())?;
            Ok(dropped > 0)
        })
    }

    /// Page `id` is no longer shared. The link it was shared through, if it was.
    pub(crate) fn unshared(&self, id: &str) -> Result<Option<String>, String> {
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            let link = share_of_with(&tx, id)?;
            tx.execute(
                "DELETE FROM page_shares
                 WHERE (agent, title) = (SELECT agent, title FROM pages WHERE id = ?1)",
                [id],
            )
            .map_err(|error| error.to_string())?;
            tx.commit().map_err(|error| error.to_string())?;
            Ok(link.map(|link| link.id))
        })
    }

    /// Indexes the pages kept before there was an index, by their title and when they were written.
    fn backfill(&self, pages: &Path) -> Result<(), String> {
        self.with(|connection| {
            let filled: i64 = connection
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .map_err(|error| error.to_string())?;
            if filled >= BACKFILLED_VERSION {
                return Ok(());
            }
            let now = epoch_ms() as i64;
            let entries: Vec<(String, String, i64)> = std::fs::read_dir(pages)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| {
                    let path = entry.path();
                    let name = path.file_name()?.to_str()?;
                    let id = name
                        .strip_suffix(".html.zst")
                        .or_else(|| name.strip_suffix(".html"))
                        .filter(|id| crate::pages::is_page_id(id))?
                        .to_owned();
                    let title = crate::pages::title(pages, &id)?;
                    let at = (entry.metadata().ok())
                        .and_then(|metadata| metadata.modified().ok())
                        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
                        .map_or(0, |since| since.as_millis() as i64);
                    Some((id, title, at))
                })
                .collect();
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|error| error.to_string())?;
            {
                let mut insert = tx
                    .prepare(
                        "INSERT OR IGNORE INTO pages (id, title, at, seen) VALUES (?1, ?2, ?3, ?4)",
                    )
                    .map_err(|error| error.to_string())?;
                for (id, title, at) in entries {
                    let _ = insert.execute(params![id, title, at, now]);
                }
            }
            tx.execute_batch(&format!("PRAGMA user_version = {FROM_TEAMMATE_VERSION};"))
                .map_err(|error| error.to_string())?;
            tx.commit().map_err(|error| error.to_string())
        })
    }

    fn settle_and_sweep(
        &self,
        open_calls: &HashSet<String>,
        pages: &Path,
    ) -> Result<(bool, bool), String> {
        self.with(|connection| {
            let settled = settle(connection, open_calls).map_err(|error| error.to_string())?;
            let (swept, removed_files) = sweep(connection, pages)?;
            let _ = connection.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
            Ok((settled + swept > 0, removed_files))
        })
    }
}

fn open(path: &Path) -> Result<Connection, String> {
    let failed = |error: rusqlite::Error| format!("the pages index could not be read: {error}");
    let _ = sikemux_process::files::private_database(path);
    let mut connection = Connection::open(path).map_err(failed)?;
    connection
        .busy_timeout(Duration::from_secs(5))
        .map_err(failed)?;
    connection
        .execute_batch(&format!(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA journal_size_limit = {WAL_SIZE_LIMIT};"
        ))
        .map_err(failed)?;
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(failed)?;
    if version < SCHEMA_VERSION {
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS pages (
                    id TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    project TEXT NOT NULL DEFAULT '',
                    agent TEXT NOT NULL DEFAULT '',
                    name TEXT NOT NULL DEFAULT '',
                    at INTEGER NOT NULL,
                    ask INTEGER,
                    call TEXT,
                    kept INTEGER NOT NULL DEFAULT 0,
                    pinned INTEGER NOT NULL DEFAULT 0,
                    settled INTEGER,
                    seen INTEGER NOT NULL DEFAULT 0,
                    from_teammate TEXT
                );
                CREATE INDEX IF NOT EXISTS pages_version ON pages(agent, title, at);
                CREATE TABLE IF NOT EXISTS page_shares (
                    agent TEXT NOT NULL,
                    title TEXT NOT NULL,
                    id TEXT NOT NULL,
                    key TEXT NOT NULL,
                    anyone INTEGER NOT NULL,
                    expires INTEGER NOT NULL,
                    theme TEXT NOT NULL,
                    behind INTEGER NOT NULL DEFAULT 0,
                    problem TEXT,
                    told INTEGER NOT NULL DEFAULT 0,
                    PRIMARY KEY (agent, title)
                );
                CREATE INDEX IF NOT EXISTS page_shares_by_id ON page_shares(id);",
            )
            .map_err(failed)?;
        add_lifetimes(&mut connection).map_err(failed)?;
        add_share_sync(&mut connection).map_err(failed)?;
        add_told(&mut connection).map_err(failed)?;
        add_pinned(&mut connection).map_err(failed)?;
        add_from_teammate(&mut connection).map_err(failed)?;
        let next = if version == 1 {
            FROM_TEAMMATE_VERSION
        } else {
            SCHEMA_VERSION
        };
        connection
            .execute_batch(&format!("PRAGMA user_version = {next};"))
            .map_err(failed)?;
    } else if version < FROM_TEAMMATE_VERSION {
        if version < PINNED_VERSION {
            add_pinned(&mut connection).map_err(failed)?;
        }
        add_from_teammate(&mut connection).map_err(failed)?;
        if version >= BACKFILLED_VERSION {
            connection
                .execute_batch(&format!("PRAGMA user_version = {FROM_TEAMMATE_VERSION};"))
                .map_err(failed)?;
        }
    }
    Ok(connection)
}

fn add_from_teammate(connection: &mut Connection) -> rusqlite::Result<()> {
    let has = |connection: &Connection| {
        connection.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('pages') WHERE name = 'from_teammate'",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    if has(connection)? > 0 {
        return Ok(());
    }
    let adding = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if has(&adding)? == 0 {
        adding.execute_batch("ALTER TABLE pages ADD COLUMN from_teammate TEXT;")?;
    }
    adding.commit()
}

fn add_pinned(connection: &mut Connection) -> rusqlite::Result<()> {
    let has = |connection: &Connection| {
        connection.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('pages') WHERE name = 'pinned'",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    if has(connection)? > 0 {
        return Ok(());
    }
    let adding = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if has(&adding)? == 0 {
        adding.execute_batch("ALTER TABLE pages ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;")?;
    }
    adding.commit()
}

fn add_share_sync(connection: &mut Connection) -> rusqlite::Result<()> {
    let has = |connection: &Connection| {
        connection.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('page_shares') WHERE name = 'behind'",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    if has(connection)? > 0 {
        return Ok(());
    }
    let adding = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if has(&adding)? == 0 {
        adding.execute_batch(
            "ALTER TABLE page_shares ADD COLUMN behind INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE page_shares ADD COLUMN problem TEXT;",
        )?;
    }
    adding.commit()
}

/// Gives an index made before links sent a title what says which may.
fn add_told(connection: &mut Connection) -> rusqlite::Result<()> {
    let has = |connection: &Connection| {
        connection.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('page_shares') WHERE name = 'told'",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    if has(connection)? > 0 {
        return Ok(());
    }
    let adding = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if has(&adding)? == 0 {
        adding
            .execute_batch("ALTER TABLE page_shares ADD COLUMN told INTEGER NOT NULL DEFAULT 0;")?;
    }
    adding.commit()
}

/// Gives an index made before pages were thrown away what says how long each stays, starting
/// every page's week now.
fn add_lifetimes(connection: &mut Connection) -> rusqlite::Result<()> {
    let has = |connection: &Connection| {
        connection.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('pages') WHERE name = 'seen'",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    if has(connection)? > 0 {
        return Ok(());
    }
    let adding = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if has(&adding)? == 0 {
        adding.execute_batch(
            "ALTER TABLE pages ADD COLUMN kept INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE pages ADD COLUMN settled INTEGER;
             ALTER TABLE pages ADD COLUMN seen INTEGER NOT NULL DEFAULT 0;",
        )?;
        adding.execute("UPDATE pages SET seen = ?1", [epoch_ms() as i64])?;
    }
    adding.commit()
}

fn share_of_with(connection: &Connection, id: &str) -> Result<Option<Link>, String> {
    connection
        .query_row(
            "SELECT s.id, s.key, s.theme, s.told FROM page_shares AS s
             JOIN pages AS p ON (s.agent, s.title) = (p.agent, p.title)
             WHERE p.id = ?1",
            params![id],
            |row| {
                Ok(Link {
                    id: row.get(0)?,
                    key: row.get(1)?,
                    theme: row.get(2)?,
                    told: row.get(3)?,
                })
            },
        )
        .optional()
        .map_err(|error| error.to_string())
}

fn listed_row(row: &rusqlite::Row) -> rusqlite::Result<ListedPage> {
    let from_teammate = row
        .get::<_, Option<String>>(14)?
        .and_then(|json| serde_json::from_str::<PageSender>(&json).ok());
    Ok(ListedPage {
        id: row.get(0)?,
        title: row.get(1)?,
        project: row.get(2)?,
        agent: row.get(3)?,
        agent_id: row.get(13)?,
        shown_at: row.get::<_, i64>(4)? as u64,
        version: row.get::<_, i64>(15)? as u64,
        versions: row.get::<_, i64>(5)? as u64,
        latest_id: row.get(16)?,
        pinned: row.get(6)?,
        life: life_of(row, 7)?,
        shared: match row.get::<_, Option<String>>(10)? {
            Some(link) => Some(PageShare {
                url: crate::server::share::page::url(&link, &row.get::<_, String>(11)?),
                anyone: true,
                expires_at: 0,
                problem: row.get(12)?,
            }),
            None => None,
        },
        from_teammate,
    })
}

/// How long the page in `row` stays, from its `call`, `settled` and `seen` columns,
/// which start at column `from`.
fn life_of(row: &rusqlite::Row, from: usize) -> rusqlite::Result<PageLife> {
    let call: Option<String> = row.get(from)?;
    let settled: Option<i64> = row.get(from + 1)?;
    let seen: i64 = row.get(from + 2)?;
    Ok(match (call, settled) {
        (Some(_), None) => PageLife::WithCall,
        (Some(_), Some(settled)) => PageLife::Goes {
            at: settled as u64 + CALL_PAGE_STAYS_MS,
        },
        (None, _) => PageLife::Goes {
            at: seen as u64 + PAGE_STAYS_MS,
        },
    })
}

/// Marks settled now the pages whose call is no longer among `open_calls`. How many it marked.
fn settle(connection: &mut Connection, open_calls: &HashSet<String>) -> rusqlite::Result<usize> {
    let to_mark: Vec<String> = connection
        .prepare_cached("SELECT id, call FROM pages WHERE call IS NOT NULL AND settled IS NULL")?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|(id, call)| (!open_calls.contains(&call)).then_some(id))
        .collect();
    if to_mark.is_empty() {
        return Ok(0);
    }
    let now = epoch_ms() as i64;
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut marked = 0;
    {
        let mut update = tx.prepare_cached("UPDATE pages SET settled = ?2 WHERE id = ?1")?;
        for id in &to_mark {
            marked += update.execute(params![id, now])?;
        }
    }
    tx.commit()?;
    Ok(marked)
}

struct SweepRow {
    id: String,
    life: PageLife,
    is_shared: bool,
    is_pinned: bool,
}

/// Throws away artifact version groups whose time is up, with their files, and drops rows whose
/// file is gone. Older versions stay alive while any version in their `(agent, title)` group is
/// still active. Answers how many rows went and whether any page files were removed.
fn sweep(connection: &mut Connection, pages: &Path) -> Result<(usize, bool), String> {
    let now = epoch_ms();
    let rows: Vec<(String, String, SweepRow)> = connection
        .prepare_cached(
            "SELECT p.id, p.agent, p.title, p.call, p.settled, p.seen,
                EXISTS(SELECT 1 FROM page_shares AS s
                       WHERE s.agent = p.agent AND s.title = p.title),
                p.pinned
             FROM pages AS p",
        )
        .and_then(|mut statement| {
            statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        SweepRow {
                            id: row.get::<_, String>(0)?,
                            life: life_of(row, 3)?,
                            is_shared: row.get::<_, bool>(6)?,
                            is_pinned: row.get::<_, bool>(7)?,
                        },
                    ))
                })?
                .collect::<rusqlite::Result<_>>()
        })
        .map_err(|error| error.to_string())?;
    let mut groups: HashMap<(String, String), Vec<SweepRow>> = HashMap::new();
    for (agent, title, row) in rows {
        groups.entry((agent, title)).or_default().push(row);
    }
    let mut gone = Vec::new();
    let mut removed_files = false;
    for group in groups.into_values() {
        let alive = group.iter().any(|row| {
            row.is_shared
                || row.is_pinned
                || !matches!(row.life, PageLife::Goes { at } if at <= now)
        });
        for row in group {
            if !alive {
                crate::pages::remove_page_files(pages, &row.id);
                removed_files = true;
                gone.push(row.id);
            } else if crate::pages::page_file(pages, &row.id).is_none() {
                gone.push(row.id);
            }
        }
    }
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| error.to_string())?;
    {
        let mut remove = tx
            .prepare_cached("DELETE FROM pages WHERE id = ?1")
            .map_err(|error| error.to_string())?;
        for id in &gone {
            let _ = remove.execute([id]);
        }
    }
    tx.commit().map_err(|error| error.to_string())?;
    Ok((gone.len(), removed_files))
}

/// Indexes the pages kept before the index, then each hour marks the pages whose call settled,
/// throws away those whose time is up, and reclaims unreferenced deduplicated assets. On startup,
/// legacy uncompressed `.html` pages are compacted on a background thread.
pub(crate) async fn serve(core: std::sync::Arc<super::Core>, data_dir: PathBuf) {
    let pages = data_dir.join(crate::pages::FOLDER);
    let mut ticker = tokio::time::interval(SWEEP_EVERY);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut filled = false;
    let mut compacted = false;
    loop {
        ticker.tick().await;
        let open_calls = core.harness().questions.open_ids();
        let index = core.harness().page_index.clone();
        let pages_dir = pages.clone();
        let swept = super::blocking(move || {
            let pass = || -> Result<(bool, bool), String> {
                if !filled {
                    index.backfill(&pages_dir)?;
                }
                let (changed, removed_files) = index.settle_and_sweep(&open_calls, &pages_dir)?;
                if removed_files {
                    crate::pages::gc_blobs(&pages_dir);
                }
                Ok((changed, removed_files))
            };
            Ok(pass())
        })
        .await
        .map_err(|error| error.to_string())
        .and_then(|swept| swept);
        filled = true;
        if !compacted {
            compacted = true;
            let pages_dir = pages.clone();
            let _ = std::thread::Builder::new()
                .name("pages-compact".into())
                .spawn(move || {
                    let count = crate::pages::compact_dir(&pages_dir);
                    if count > 0 {
                        crate::pages::gc_blobs(&pages_dir);
                    }
                });
        }
        match swept {
            Ok((true, _)) => core.changed(What::Read(Topic::Pages)),
            Ok((false, _)) => {}
            Err(error) => eprintln!("sikemux core: the pages were not swept: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compressed_pages_index_backfill_and_sweep_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let pages = dir.path().join(crate::pages::FOLDER);
        let source = dir.path().join("report.html");
        std::fs::write(&source, "<!doctype html><p>hello compressed world</p>").unwrap();

        let published = crate::pages::publish(&pages, &source, "Compressed").unwrap();
        assert!(crate::pages::compressed_file(&pages, &published.id).is_file());

        let index = PageIndex::new(Some(dir.path()));
        index.backfill(&pages).unwrap();
        let listed = index.list(&[], None, &HashSet::new(), 10).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, published.id);
        assert_eq!(listed[0].title, "Compressed");

        // Age the page past PAGE_STAYS_MS and sweep it away.
        index
            .with(|conn| {
                conn.execute("UPDATE pages SET seen = 0 WHERE id = ?1", [&published.id])
                    .map_err(|e| e.to_string())
            })
            .unwrap();
        let (changed, removed_files) = index.settle_and_sweep(&HashSet::new(), &pages).unwrap();
        assert!(changed);
        assert!(removed_files);
        assert!(crate::pages::page_file(&pages, &published.id).is_none());
        assert!(index
            .list(&[], None, &HashSet::new(), 10)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn page_list_finds_pinned_page_by_id_and_preserves_latest_version() {
        let dir = tempfile::tempdir().unwrap();
        let index = PageIndex::new(Some(dir.path()));
        let v1_id = "11111111111111111111111111111111".to_owned();
        let v2_id = "3626a1c01bc04badb3b02e69eb3af812".to_owned();
        let other_id = "22222222222222222222222222222222".to_owned();

        index
            .add(&Shown {
                id: v1_id.clone(),
                title: "Multiplayer Multi-Agent Scale Benchmark".into(),
                project: "/proj/sikemux".into(),
                agent: "agent-higuchi".into(),
                name: "Higuchi".into(),
                ask: None,
            })
            .unwrap();
        index.pin(&v1_id, true).unwrap();
        index
            .add(&Shown {
                id: v2_id.clone(),
                title: "Multiplayer Multi-Agent Scale Benchmark".into(),
                project: "/proj/sikemux".into(),
                agent: "agent-higuchi".into(),
                name: "Higuchi".into(),
                ask: None,
            })
            .unwrap();
        index
            .add(&Shown {
                id: other_id,
                title: "Digest 30 Nov".into(),
                project: "/proj/sikemux".into(),
                agent: "agent-mami".into(),
                name: "Mami".into(),
                ask: None,
            })
            .unwrap();

        let by_latest_id = index
            .list(
                std::slice::from_ref(&v2_id),
                Some("/proj/sikemux"),
                &HashSet::new(),
                10,
            )
            .unwrap();
        assert_eq!(by_latest_id.len(), 1);
        assert_eq!(by_latest_id[0].id, v2_id);
        assert!(by_latest_id[0].pinned);
        assert_eq!(by_latest_id[0].versions, 2);

        let by_older_id = index
            .list(&[v1_id], Some("/proj/sikemux"), &HashSet::new(), 10)
            .unwrap();
        assert_eq!(by_older_id.len(), 1);
        assert_eq!(by_older_id[0].id, v2_id);
    }

    #[test]
    fn version_ordinals_and_versions_list_track_each_snapshot_accurately() {
        let dir = tempfile::tempdir().unwrap();
        let index = PageIndex::new(Some(dir.path()));
        let v1_id = "11111111111111111111111111111111".to_owned();
        let v2_id = "22222222222222222222222222222222".to_owned();
        let v3_id = "33333333333333333333333333333333".to_owned();
        let other_id = "44444444444444444444444444444444".to_owned();

        for (id, title) in [
            (&v1_id, "Architecture Plan"),
            (&v2_id, "Architecture Plan"),
            (&v3_id, "Architecture Plan"),
            (&other_id, "Unrelated Spec"),
        ] {
            index
                .add(&Shown {
                    id: id.clone(),
                    title: title.into(),
                    project: "/proj/sikemux".into(),
                    agent: "agent-pairin".into(),
                    name: "Pairin".into(),
                    ask: None,
                })
                .unwrap();
        }

        let open = HashSet::new();
        let p1 = index.get(&v1_id, &open).unwrap().unwrap();
        let p2 = index.get(&v2_id, &open).unwrap().unwrap();
        let p3 = index.get(&v3_id, &open).unwrap().unwrap();
        assert_eq!(
            (p1.version, p1.versions, p1.latest_id.as_str()),
            (1, 3, v3_id.as_str())
        );
        assert_eq!(
            (p2.version, p2.versions, p2.latest_id.as_str()),
            (2, 3, v3_id.as_str())
        );
        assert_eq!(
            (p3.version, p3.versions, p3.latest_id.as_str()),
            (3, 3, v3_id.as_str())
        );

        let listed = index
            .list(&["Architecture".into()], Some("/proj/sikemux"), &open, 10)
            .unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, v3_id);
        assert_eq!(listed[0].version, 3);
        assert_eq!(listed[0].versions, 3);
        assert_eq!(listed[0].latest_id, v3_id);

        let group_from_v1 = index.versions(&v1_id, &open).unwrap().unwrap();
        let group_from_v3 = index.versions(&v3_id, &open).unwrap().unwrap();
        assert_eq!(group_from_v1, group_from_v3);
        assert_eq!(group_from_v1.latest_id, v3_id);
        let summary: Vec<(&str, u64, bool)> = group_from_v1
            .versions
            .iter()
            .map(|entry| (entry.id.as_str(), entry.version, entry.is_latest))
            .collect();
        assert_eq!(
            summary,
            vec![
                (v3_id.as_str(), 3, true),
                (v2_id.as_str(), 2, false),
                (v1_id.as_str(), 1, false),
            ]
        );
    }

    #[test]
    fn group_linked_retention_keeps_old_versions_while_latest_lives_and_purges_group_together() {
        let dir = tempfile::tempdir().unwrap();
        let pages = dir.path().join(crate::pages::FOLDER);
        let src = dir.path().join("plan.html");
        std::fs::write(&src, "<p>v1 body</p>").unwrap();
        let v1 = crate::pages::publish(&pages, &src, "Release Plan").unwrap();
        std::fs::write(&src, "<p>v2 body</p>").unwrap();
        let v2 = crate::pages::publish(&pages, &src, "Release Plan").unwrap();

        let index = PageIndex::new(Some(dir.path()));
        for id in [&v1.id, &v2.id] {
            index
                .add(&Shown {
                    id: id.clone(),
                    title: "Release Plan".into(),
                    project: "/proj/sikemux".into(),
                    agent: "agent-pairin".into(),
                    name: "Pairin".into(),
                    ask: None,
                })
                .unwrap();
        }

        // Expire v1 only while v2 is still active: v1 must stay alive with its group.
        index
            .with(|conn| {
                conn.execute("UPDATE pages SET seen = 0 WHERE id = ?1", [&v1.id])
                    .map_err(|e| e.to_string())
            })
            .unwrap();
        let (changed, removed_files) = index.settle_and_sweep(&HashSet::new(), &pages).unwrap();
        assert!(!changed);
        assert!(!removed_files);
        assert!(crate::pages::page_file(&pages, &v1.id).is_some());
        assert!(crate::pages::page_file(&pages, &v2.id).is_some());
        assert_eq!(
            index
                .versions(&v2.id, &HashSet::new())
                .unwrap()
                .unwrap()
                .versions
                .len(),
            2
        );

        // Once v2 also expires, the whole group is purged together.
        index
            .with(|conn| {
                conn.execute("UPDATE pages SET seen = 0 WHERE id = ?1", [&v2.id])
                    .map_err(|e| e.to_string())
            })
            .unwrap();
        let (changed, removed_files) = index.settle_and_sweep(&HashSet::new(), &pages).unwrap();
        assert!(changed);
        assert!(removed_files);
        assert!(crate::pages::page_file(&pages, &v1.id).is_none());
        assert!(crate::pages::page_file(&pages, &v2.id).is_none());
        assert!(index.versions(&v2.id, &HashSet::new()).unwrap().is_none());
    }
}
