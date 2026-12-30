//! Carries a board file an earlier core wrote over to how this one keeps it,
//! before it is read. Version 1: Auto's runs once named in their stage that
//! the person was to review or that they were handed back, which the run's
//! own stage and `held` say now; a run that was finished goes, leaving the
//! card as it is. Version 2: where Auto finished, merging or stopping at a
//! pull request, became who passes Landed, Sikemux or the person. Version 3
//! changes nothing here: `lease::clear_old_stalls` clears stalls once the core
//! knows which chats are open, which a file can't say. Version 4: Looks
//! right left every slice's ladder for one look at each goal, which counts
//! as already taken of every slice built so far but those that waited for it.
//! Version 5: a slice's notes became changes its owner ticks off; those
//! written before were handled as messages, so they count as ticked.
//! Version 6: environments became places, and the environments an earlier core kept for
//! folders each project under that folder now keeps as its own.
//! Version 7: each goal card kept its own decisions; the project keeps them all in one list
//! now, each tagged with its goal and keeping its id, and new ids start above every old one.
//! Version 8: a card nobody touched for a week, once put aside in Later, is dropped by the board,
//! and the cards already done count as opened by the person.
//! Version 9: a person's message became a task only once an agent handed it on as work, and landed
//! only with a commit of its holder's own. Those an earlier core made of every message an agent
//! passed on in its turn, which no start named, go; a commit pinned from a holder's checkout head,
//! kept in full where its own commits are short, comes off, and its task goes once nobody holds it.
//! Version 10: earlier broadcast/re-hand duplicates of the same named ask (sharing an owner/worker
//! or the same landed commit) collapse into one canonical card so persisted duplicates vanish on
//! upgrade without losing messages, attachments, or landed commits.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{json, Value};
use sikemux_process::clock::epoch_ms;

pub fn carry_over(mut board: Value) -> Value {
    let version = board.get("version").and_then(Value::as_u64).unwrap_or(0);
    if version < 1 {
        runs_off_their_stage(&mut board);
    }
    if version < 2 {
        finish_to_landing(&mut board);
    }
    if version < 4 {
        looks_right_to_goals(&mut board);
    }
    if version < 5 {
        notes_to_changes(&mut board);
    }
    if version < 7 {
        decisions_to_one_list(&mut board);
    }
    if version < 8 {
        later_to_dropped(&mut board);
    }
    if version < 9 {
        asks_to_marked_work(&mut board);
    }
    if version < 10 {
        dedup_asked_cards(&mut board);
    }
    board
}

fn normalized_asked_name(card: &Value) -> Option<String> {
    let name = card.pointer("/asked/name").and_then(Value::as_str)?;
    let norm = name
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    (!norm.is_empty()).then_some(norm)
}

fn asked_agents(card: &Value) -> HashSet<String> {
    let mut agents = HashSet::new();
    let Some(asked) = card.get("asked").and_then(Value::as_object) else {
        return agents;
    };
    if let Some(owners) = asked.get("owners").and_then(Value::as_array) {
        for holder in owners {
            if let Some(id) = holder.get("agent").and_then(Value::as_str) {
                if !id.is_empty() {
                    agents.insert(id.to_owned());
                }
            }
        }
    }
    if let Some(last) = asked.get("lastOwners").and_then(Value::as_array) {
        for id in last.iter().filter_map(Value::as_str) {
            if !id.is_empty() {
                agents.insert(id.to_owned());
            }
        }
    }
    for key in ["landedBy", "completedBy"] {
        if let Some(id) = asked.get(key).and_then(Value::as_str) {
            if !id.is_empty() {
                agents.insert(id.to_owned());
            }
        }
    }
    agents
}

fn same_commit(a: &str, b: &str) -> bool {
    let a = a.trim().to_ascii_lowercase();
    let b = b.trim().to_ascii_lowercase();
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    let min_len = a.len().min(b.len());
    min_len >= 7 && (a.starts_with(&b) || b.starts_with(&a))
}

fn commits_conflict(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(ca), Some(cb)) => !same_commit(ca, cb),
        _ => false,
    }
}

fn commits_match(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(ca), Some(cb)) => same_commit(ca, cb),
        _ => false,
    }
}

fn dedup_asked_cards(board: &mut Value) {
    let Some(cards) = board.get_mut("cards").and_then(Value::as_array_mut) else {
        return;
    };

    // Group non-dropped named Asked card indices by normalized asked.name.
    let mut by_name: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, card) in cards.iter().enumerate() {
        if card.get("dropped").is_some_and(|v| !v.is_null()) {
            continue;
        }
        if let Some(norm) = normalized_asked_name(card) {
            by_name.entry(norm).or_default().push(idx);
        }
    }

    let mut drop_indices: HashSet<usize> = HashSet::new();
    let mut id_remap: HashMap<u64, u64> = HashMap::new();

    for indices in by_name.into_values() {
        if indices.len() < 2 {
            continue;
        }
        let n = indices.len();
        let mut parent: Vec<usize> = (0..n).collect();
        let find = |parent: &mut [usize], mut x: usize| -> usize {
            while let Some(&px) = parent.get(x) {
                if px == x {
                    break;
                }
                if let Some(&ppx) = parent.get(px) {
                    if let Some(slot) = parent.get_mut(x) {
                        *slot = ppx;
                    }
                    x = ppx;
                } else {
                    break;
                }
            }
            x
        };

        let commits: Vec<Option<String>> = indices
            .iter()
            .map(|&idx| {
                cards
                    .get(idx)
                    .and_then(|c| c.pointer("/asked/commit"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
            })
            .collect();
        let agents: Vec<HashSet<String>> = indices
            .iter()
            .map(|&idx| cards.get(idx).map_or_else(HashSet::new, asked_agents))
            .collect();

        for i in 0..n {
            for j in (i + 1)..n {
                let ci_ref = commits.get(i).and_then(Option::as_deref);
                let cj_ref = commits.get(j).and_then(Option::as_deref);
                if commits_conflict(ci_ref, cj_ref) {
                    continue;
                }
                let share_agent = agents
                    .get(i)
                    .zip(agents.get(j))
                    .is_some_and(|(a, b)| !a.is_disjoint(b));
                let share_commit = commits_match(ci_ref, cj_ref);
                if share_agent || share_commit {
                    let ri = find(&mut parent, i);
                    let rj = find(&mut parent, j);
                    if ri != rj {
                        // Never merge two components whose landed commits would conflict.
                        let comp_i: Vec<Option<&str>> = (0..n)
                            .filter(|&k| find(&mut parent, k) == ri)
                            .map(|k| commits.get(k).and_then(Option::as_deref))
                            .collect();
                        let comp_j: Vec<Option<&str>> = (0..n)
                            .filter(|&k| find(&mut parent, k) == rj)
                            .map(|k| commits.get(k).and_then(Option::as_deref))
                            .collect();
                        let conflict = comp_i
                            .iter()
                            .any(|&a| comp_j.iter().any(|&b| commits_conflict(a, b)));
                        if !conflict {
                            if let Some(slot) = parent.get_mut(rj) {
                                *slot = ri;
                            }
                        }
                    }
                }
            }
        }

        let mut clusters: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (i, &card_idx) in indices.iter().enumerate() {
            let root = find(&mut parent, i);
            clusters.entry(root).or_default().push(card_idx);
        }

        for cluster in clusters.into_values() {
            if cluster.len() < 2 {
                continue;
            }
            // Pick canonical card: prefer one with a landed commit (longer SHA), else completed,
            // else done status, tie-broken by earliest id.
            let Some(&canonical_idx) = cluster.iter().min_by_key(|&&idx| {
                let card = cards.get(idx);
                let commit_len = card
                    .and_then(|c| c.pointer("/asked/commit"))
                    .and_then(Value::as_str)
                    .map_or(0usize, str::len);
                let has_commit = commit_len > 0;
                let completed = has_commit
                    || card
                        .and_then(|c| c.pointer("/asked/completedAt"))
                        .is_some_and(|v| !v.is_null())
                    || card.and_then(|c| c.get("status")).and_then(Value::as_str) == Some("done");
                let id = card
                    .and_then(|c| c.get("id"))
                    .and_then(Value::as_u64)
                    .unwrap_or(u64::MAX);
                (!has_commit, std::cmp::Reverse(commit_len), !completed, id)
            }) else {
                continue;
            };

            let canonical_id = cards
                .get(canonical_idx)
                .and_then(|c| c.get("id"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let siblings: Vec<Value> = cluster
                .iter()
                .copied()
                .filter(|&idx| idx != canonical_idx)
                .filter_map(|idx| {
                    let sib = cards.get(idx)?.clone();
                    if let Some(id) = sib.get("id").and_then(Value::as_u64) {
                        if canonical_id != 0 {
                            id_remap.insert(id, canonical_id);
                        }
                    }
                    drop_indices.insert(idx);
                    Some(sib)
                })
                .collect();

            if let Some(canonical_card) = cards.get_mut(canonical_idx) {
                merge_asked_siblings(canonical_card, &siblings);
            }
        }
    }

    if drop_indices.is_empty() {
        return;
    }

    let mut idx = 0usize;
    cards.retain(|_| {
        let keep = !drop_indices.contains(&idx);
        idx += 1;
        keep
    });

    if id_remap.is_empty() {
        return;
    }

    for card in cards.iter_mut().filter_map(Value::as_object_mut) {
        let card_id = card.get("id").and_then(Value::as_u64).unwrap_or(0);
        if let Some(parent_id) = card.get("parent").and_then(Value::as_u64) {
            if let Some(&mapped) = id_remap.get(&parent_id) {
                if mapped == card_id {
                    card.remove("parent");
                } else {
                    card.insert("parent".into(), json!(mapped));
                }
            }
        }
        if let Some(deps) = card.get_mut("dependsOn").and_then(Value::as_array_mut) {
            let mut seen = HashSet::new();
            let mut next = Vec::with_capacity(deps.len());
            for dep in deps.iter() {
                if let Some(dep_id) = dep.as_u64() {
                    let mapped = id_remap.get(&dep_id).copied().unwrap_or(dep_id);
                    if mapped != card_id && seen.insert(mapped) {
                        next.push(json!(mapped));
                    }
                }
            }
            *deps = next;
        }
    }
}

fn merge_asked_siblings(canonical: &mut Value, siblings: &[Value]) {
    let Some(canon_obj) = canonical.as_object_mut() else {
        return;
    };
    let mut min_at = canon_obj
        .get("at")
        .and_then(Value::as_u64)
        .unwrap_or(u64::MAX);
    let mut max_updated = canon_obj
        .get("updatedAt")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut max_acted = canon_obj
        .get("actedAt")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    for sib in siblings {
        if let Some(at) = sib.get("at").and_then(Value::as_u64) {
            min_at = min_at.min(at);
        }
        if let Some(u) = sib.get("updatedAt").and_then(Value::as_u64) {
            max_updated = max_updated.max(u);
        }
        if let Some(a) = sib.get("actedAt").and_then(Value::as_u64) {
            max_acted = max_acted.max(a);
        }
        merge_string_array_field(canon_obj, sib, "subjectKeys");
        merge_string_array_field(canon_obj, sib, "activeAsks");
    }
    if min_at != u64::MAX {
        canon_obj.insert("at".into(), json!(min_at));
    }
    if max_updated > 0 {
        canon_obj.insert("updatedAt".into(), json!(max_updated));
    }
    if max_acted > 0 {
        canon_obj.insert("actedAt".into(), json!(max_acted));
    }

    let canon_status_done = canon_obj.get("status").and_then(Value::as_str) == Some("done");
    let Some(canon_asked) = canon_obj.get_mut("asked").and_then(Value::as_object_mut) else {
        return;
    };
    let canon_completed = canon_status_done
        || canon_asked
            .get("commit")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
        || canon_asked.get("completedAt").is_some_and(|v| !v.is_null());

    // Merge said entries, deduped by (at, text), sorted by at, capped at 24 keeping first + latest.
    let mut said: Vec<Value> = canon_asked
        .get("said")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut seen_said: HashSet<(u64, String)> = said
        .iter()
        .map(|entry| {
            (
                entry.get("at").and_then(Value::as_u64).unwrap_or(0),
                entry
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            )
        })
        .collect();
    for sib in siblings {
        if let Some(entries) = sib.pointer("/asked/said").and_then(Value::as_array) {
            for entry in entries {
                let key = (
                    entry.get("at").and_then(Value::as_u64).unwrap_or(0),
                    entry
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                );
                if seen_said.insert(key) {
                    said.push(entry.clone());
                }
            }
        }
    }
    sikemux_base::sort::by_key(&mut said, |entry| {
        entry.get("at").and_then(Value::as_u64).unwrap_or(0)
    });
    while said.len() > 24 && said.len() > 1 {
        said.remove(1);
    }
    if !said.is_empty() {
        canon_asked.insert("said".into(), Value::Array(said));
    }

    // Merge images, files, pages, owners/lastOwners.
    for sib in siblings {
        let Some(sib_asked) = sib.get("asked").and_then(Value::as_object) else {
            continue;
        };
        merge_string_array_field(canon_asked, &Value::Object(sib_asked.clone()), "images");
        merge_string_array_field(canon_asked, &Value::Object(sib_asked.clone()), "files");

        if let Some(sib_pages) = sib_asked.get("pages").and_then(Value::as_array) {
            let pages = canon_asked
                .entry("pages")
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(arr) = pages.as_array_mut() {
                for page in sib_pages {
                    let pid = page.get("id").and_then(Value::as_str);
                    if pid.is_none_or(|id| {
                        !arr.iter()
                            .any(|kept| kept.get("id").and_then(Value::as_str) == Some(id))
                    }) {
                        arr.push(page.clone());
                    }
                }
                let over = arr.len().saturating_sub(24);
                if over > 0 {
                    arr.drain(..over);
                }
            }
        }

        if let Some(sib_owners) = sib_asked.get("owners").and_then(Value::as_array) {
            if canon_completed {
                let last = canon_asked
                    .entry("lastOwners")
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let Some(arr) = last.as_array_mut() {
                    for holder in sib_owners {
                        if let Some(agent) = holder.get("agent").and_then(Value::as_str) {
                            if !arr.iter().any(|v| v.as_str() == Some(agent)) {
                                arr.push(json!(agent));
                            }
                        }
                    }
                }
            } else {
                let owners = canon_asked
                    .entry("owners")
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let Some(arr) = owners.as_array_mut() {
                    for holder in sib_owners {
                        let Some(agent) = holder.get("agent").and_then(Value::as_str) else {
                            continue;
                        };
                        if !arr
                            .iter()
                            .any(|kept| kept.get("agent").and_then(Value::as_str) == Some(agent))
                        {
                            arr.push(holder.clone());
                        }
                    }
                }
            }
        }
        merge_string_array_field(canon_asked, &Value::Object(sib_asked.clone()), "lastOwners");
        for field in [
            "landedAt",
            "inBuildAt",
            "completedAt",
            "completedBy",
            "landedBy",
            "outcome",
        ] {
            if canon_asked.get(field).is_none_or(Value::is_null) {
                if let Some(val) = sib_asked.get(field).filter(|v| !v.is_null()) {
                    canon_asked.insert(field.into(), val.clone());
                }
            }
        }
    }
    if canon_completed {
        canon_asked.remove("owners");
        canon_asked.remove("nobodySince");
        canon_asked.insert("inTurn".into(), json!(false));
    }
}

fn merge_string_array_field(
    target: &mut serde_json::Map<String, Value>,
    source: &Value,
    field: &str,
) {
    let Some(src) = source.get(field).and_then(Value::as_array) else {
        return;
    };
    if src.is_empty() {
        return;
    }
    let entry = target
        .entry(field)
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Some(arr) = entry.as_array_mut() {
        for item in src {
            if let Some(s) = item.as_str() {
                if !arr.iter().any(|v| v.as_str() == Some(s)) {
                    arr.push(json!(s));
                }
            }
        }
    }
}

fn asks_to_marked_work(board: &mut Value) {
    let Some(cards) = board.get_mut("cards").and_then(Value::as_array_mut) else {
        return;
    };
    cards.retain_mut(|card| {
        let Some(asked) = card.get_mut("asked").and_then(Value::as_object_mut) else {
            return true;
        };
        if asked.get("name").is_none_or(Value::is_null) {
            return false;
        }
        let head_pin =
            (asked.get("commit").and_then(Value::as_str)).is_some_and(|it| it.len() == 40);
        if !head_pin {
            return true;
        }
        let held = (asked.get("owners").and_then(Value::as_array)).is_some_and(|it| !it.is_empty());
        for pinned in ["commit", "landedAt", "inBuildAt"] {
            asked.remove(pinned);
        }
        card["status"] = json!("progress");
        held
    });
}

fn later_to_dropped(board: &mut Value) {
    let cards = board.get_mut("cards").and_then(Value::as_array_mut);
    for card in cards.into_iter().flatten().filter_map(Value::as_object_mut) {
        if let Some(at) = card.remove("asideAt").filter(|at| !at.is_null()) {
            card.insert(
                "dropped".into(),
                json!({ "at": at, "by": { "kind": "board" }, "why": "nobody touched it for a week" }),
            );
        }
        if card.get("status").and_then(Value::as_str) == Some("done") {
            let at = card.get("updatedAt").cloned().unwrap_or(Value::Null);
            card.insert("openedAt".into(), at);
        }
    }
}

fn decisions_to_one_list(board: &mut Value) {
    let mut last = board
        .pointer("/decided/last")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut decisions: Vec<Value> = (board.pointer_mut("/decided/decisions"))
        .and_then(Value::as_array_mut)
        .map(std::mem::take)
        .unwrap_or_default();
    let cards = board.get_mut("cards").and_then(Value::as_array_mut);
    for card in cards.into_iter().flatten() {
        let id = card.get("id").cloned().unwrap_or(Value::Null);
        let Some(goal) = card.get_mut("goal").and_then(Value::as_object_mut) else {
            continue;
        };
        last = last.max(goal.get("last").and_then(Value::as_u64).unwrap_or(0));
        let kept = goal.remove("decisions");
        for mut decision in kept
            .and_then(|kept| kept.as_array().cloned())
            .unwrap_or_default()
        {
            if let Some(fields) = decision.as_object_mut() {
                fields.insert("goal".into(), id.clone());
            }
            decisions.push(decision);
        }
    }
    let at = |decision: &Value| decision.pointer("/learned/at").and_then(Value::as_u64);
    sikemux_base::sort::by_key(&mut decisions, |decision| at(decision).unwrap_or(0));
    if last > 0 || !decisions.is_empty() {
        board["decided"] = json!({ "last": last, "decisions": decisions });
    }
}

fn notes_to_changes(board: &mut Value) {
    let Some(cards) = board.get_mut("cards").and_then(Value::as_array_mut) else {
        return;
    };
    for card in cards {
        let Some(slice) = card.get_mut("slice").and_then(Value::as_object_mut) else {
            continue;
        };
        let Some(notes) = slice.get_mut("notes").and_then(Value::as_array_mut) else {
            continue;
        };
        let mut id = 0;
        for note in notes.iter_mut() {
            id += 1;
            note["id"] = json!(id);
            note["ticked"] = json!({ "by": "", "at": note["at"], "proof": "" });
        }
        slice.insert("nextNote".to_owned(), json!(id + 1));
    }
}

fn looks_right_to_goals(board: &mut Value) {
    let Some(cards) = board.get_mut("cards").and_then(Value::as_array_mut) else {
        return;
    };
    let is_looks_right = |step: &Value| step.as_str() == Some("looksRight");
    let mut waited = Vec::new();
    for card in cards.iter_mut() {
        let done = card["status"].as_str() == Some("done");
        let Some(slice) = card.get_mut("slice").and_then(Value::as_object_mut) else {
            continue;
        };
        let ladder = slice.get_mut("ladder").and_then(Value::as_array_mut);
        let had = ladder.is_some_and(|ladder| {
            let had = ladder.iter().any(is_looks_right);
            ladder.retain(|step| !is_looks_right(step));
            had
        });
        let passes = slice.get_mut("passes").and_then(Value::as_array_mut);
        let passed = passes.is_some_and(|passes| {
            let passed = passes.iter().any(|pass| is_looks_right(&pass["gate"]));
            passes.retain(|pass| !is_looks_right(&pass["gate"]));
            passed
        });
        if had && !passed && !done {
            waited.extend(card["id"].as_u64());
        }
    }
    let parent = |card: &Value| card["parent"].as_u64();
    let ids: Vec<(u64, Option<u64>)> = (cards.iter())
        .filter_map(|card| Some((card["id"].as_u64()?, parent(card))))
        .collect();
    let at = epoch_ms();
    for card in cards.iter_mut().filter(|card| parent(card).is_none()) {
        let Some(goal) = card["id"].as_u64() else {
            continue;
        };
        let covered: Vec<u64> = (ids.iter())
            .filter(|(id, parent)| *id == goal || *parent == Some(goal))
            .map(|(id, _)| *id)
            .filter(|id| !waited.contains(id))
            .collect();
        card["looked"] = json!({ "at": at, "covered": covered });
    }
}

fn finish_to_landing(board: &mut Value) {
    let Some(settings) = board.get_mut("settings").and_then(Value::as_object_mut) else {
        return;
    };
    let landing = match settings.remove("finish").as_ref().and_then(Value::as_str) {
        Some("pr") => "person",
        _ => "core",
    };
    settings.insert("landing".into(), landing.into());
}

fn runs_off_their_stage(board: &mut Value) {
    let Some(cards) = board.get_mut("cards").and_then(Value::as_array_mut) else {
        return;
    };
    for card in cards.iter_mut().filter_map(Value::as_object_mut) {
        let Some(auto) = card.get_mut("auto").and_then(Value::as_object_mut) else {
            continue;
        };
        let stage = auto.get("stage").and_then(Value::as_str).map(str::to_owned);
        match stage.as_deref() {
            Some("review") => {
                auto.insert("stage".into(), "watching".into());
            }
            Some("held") => {
                auto.insert("stage".into(), "working".into());
                auto.insert("held".into(), "fix".into());
            }
            Some("merged" | "closed") => {
                card.remove("auto");
            }
            _ => {}
        }
    }
}
