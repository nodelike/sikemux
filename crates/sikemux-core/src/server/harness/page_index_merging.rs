//! A project's pages joining another's as two projects merge, and leaving again.

use super::*;
use crate::server::project_move::{Items, ProjectMove};

/// Sent pages belong to who sent them, whatever project they were opened in.
const HELD: &str = "project = ?1 AND from_teammate IS NULL";

impl PageIndex {
    pub(crate) fn held_by(&self, project: &str, items: &mut Items) -> Result<(), String> {
        if self.path.is_none() {
            return Ok(());
        }
        self.with(|connection| {
            let ids = (connection
                .prepare(&format!("SELECT id FROM pages WHERE {HELD}"))
                .map_err(failed)?)
            .query_map([project], |row| row.get::<_, String>(0))
            .and_then(Iterator::collect::<rusqlite::Result<Vec<_>>>)
            .map_err(failed)?;
            items.ids.extend(ids);
            Ok(())
        })
    }

    /// Moves a merging project's pages. A title both projects use gets the project's name, so
    /// neither page reads as a version of the other. How each page was stays noted, to put back.
    pub(crate) fn move_project(&self, moving: &ProjectMove) -> Result<(), String> {
        if self.path.is_none() {
            return Ok(());
        }
        self.with(|connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(failed)?;
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS merged_pages (
                     id TEXT NOT NULL,
                     project TEXT NOT NULL,
                     title TEXT NOT NULL,
                     work_id INTEGER,
                     version_group TEXT,
                     PRIMARY KEY (id, project)
                 );",
            )
            .map_err(failed)?;
            if moving.back {
                put_back(&tx, moving).map_err(failed)?;
            } else {
                bring(&tx, moving).map_err(failed)?;
            }
            tx.commit().map_err(failed)
        })
    }

    /// Lets go of how the pages were, once the merge of `project` can no longer be undone.
    pub(crate) fn forget_merge(&self, project: &str) {
        if self.path.is_some() {
            let _ = self.with(|connection| {
                connection
                    .execute("DELETE FROM merged_pages WHERE project = ?1", [project])
                    .map_err(failed)
            });
        }
    }
}

fn bring(tx: &Connection, moving: &ProjectMove) -> rusqlite::Result<()> {
    let (from, into) = (&moving.from.folder, &moving.into.folder);
    let (from_scope, into_scope) = (format!("project:{from}"), format!("project:{into}"));
    tx.execute(
        &format!(
            "INSERT OR REPLACE INTO merged_pages
             SELECT id, project, title, work_id, version_group FROM pages WHERE {HELD}"
        ),
        [from],
    )?;
    let titles = |project: &str| -> rusqlite::Result<HashSet<String>> {
        tx.prepare(&format!("SELECT DISTINCT title FROM pages WHERE {HELD}"))?
            .query_map([project], |row| row.get(0))?
            .collect()
    };
    let mut taken = titles(into)?;
    for title in titles(from)? {
        let named = format!("{title} (from {})", moving.from.name);
        let new = std::iter::once(title.clone())
            .chain(std::iter::once(named.clone()))
            .chain((2..).map(|nth| format!("{named} {nth}")))
            .find(|new| !taken.contains(new))
            .unwrap_or(named);
        tx.execute(
            &format!(
                "UPDATE pages SET project = ?2, title = ?4, version_group = ?5
                 WHERE {HELD} AND title = ?3"
            ),
            params![from, into, title, new, format!("{into_scope}::{new}")],
        )?;
        tx.execute(
            "UPDATE OR IGNORE page_shares SET scope = ?2, title = ?4
             WHERE scope = ?1 AND title = ?3",
            params![from_scope, into_scope, title, new],
        )?;
        taken.insert(new);
    }
    let by = moving.cards.by as i64;
    if by > 0 {
        tx.execute(
            "UPDATE pages SET work_id = work_id + ?2
             WHERE id IN (SELECT id FROM merged_pages WHERE project = ?1)",
            params![from, by],
        )?;
        tx.execute(
            "UPDATE anchor_threads SET work_id = work_id + ?2
             WHERE asset_id IN (SELECT id FROM merged_pages WHERE project = ?1)",
            params![from, by],
        )?;
    }
    Ok(())
}

fn put_back(tx: &Connection, moving: &ProjectMove) -> rusqlite::Result<()> {
    let (project, held_by) = (&moving.into.folder, &moving.from.folder);
    let (scope, held_scope) = (format!("project:{project}"), format!("project:{held_by}"));
    tx.execute(
        "UPDATE anchor_threads SET work_id = work_id - ?2
         WHERE work_id > ?2 AND asset_id IN (SELECT id FROM merged_pages WHERE project = ?1)",
        params![project, moving.cards.by as i64],
    )?;
    tx.execute(
        "UPDATE OR IGNORE page_shares SET scope = ?1, title =
             (SELECT m.title FROM merged_pages AS m JOIN pages AS p ON p.id = m.id
              WHERE m.project = ?3 AND p.title = page_shares.title LIMIT 1)
         WHERE scope = ?2 AND title IN
             (SELECT p.title FROM merged_pages AS m JOIN pages AS p ON p.id = m.id
              WHERE m.project = ?3)",
        params![scope, held_scope, project],
    )?;
    tx.execute(
        "UPDATE pages SET (project, title, work_id, version_group) =
             (SELECT m.project, m.title, m.work_id, m.version_group
              FROM merged_pages AS m WHERE m.id = pages.id AND m.project = ?1)
         WHERE id IN (SELECT id FROM merged_pages WHERE project = ?1)",
        [project],
    )?;
    tx.execute("DELETE FROM merged_pages WHERE project = ?1", [project])?;
    Ok(())
}

fn failed(error: rusqlite::Error) -> String {
    error.to_string()
}
