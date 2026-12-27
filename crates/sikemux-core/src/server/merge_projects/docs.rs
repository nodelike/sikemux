use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::server::mods::data::{self, Change, Write};
use crate::server::parts::Parts;
use crate::server::{space, Core, CoreResult};

const LONGEST_ID: usize = 64;

/// The documents of a project's shared space, copied into the other's beside its own.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Docs {
    pub from: String,
    pub into: String,
    host: String,
    copies: Vec<Copied>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Copied {
    collection: String,
    id: String,
    doc: Map<String, Value>,
    by: String,
}

/// Where the shared space of the project at `folder` is kept.
pub(super) fn place(core: &Core, folder: &str) -> String {
    let repo_key = space::repo_key_for_project(core, folder);
    space::Scope::Project { repo_key }.namespace()
}

impl Docs {
    pub fn between(from: String, into: String) -> Self {
        Self {
            from,
            into,
            ..Self::default()
        }
    }

    /// Lists what is to be copied, a document whose id is taken under a new one.
    pub fn plan(&mut self, core: &Core, source: &str) -> CoreResult<()> {
        if self.from == self.into {
            return Ok(());
        }
        let store = core.mods().data();
        for collection in store.counts(&self.from)?.into_keys() {
            let mut taken: HashMap<String, Value> = (store
                .list(&self.into, &collection, None, None, &|_| None)?
                .into_iter())
            .map(|own| (own.id, own.doc))
            .collect();
            for listed in store.list(&self.from, &collection, None, None, &|_| None)? {
                let Value::Object(doc) = listed.doc else {
                    continue;
                };
                let id = match taken.get(&listed.id) {
                    Some(own) if own.as_object() == Some(&doc) => continue,
                    Some(_) => beside(source, &listed.id, &taken),
                    None => listed.id,
                };
                taken.insert(id.clone(), Value::Null);
                self.copies.push(Copied {
                    collection: collection.clone(),
                    id,
                    doc,
                    by: listed.by,
                });
            }
        }
        if !self.copies.is_empty() {
            self.host = data::host_key(core)?;
        }
        Ok(())
    }

    pub fn write(&self, core: &Core) -> CoreResult<()> {
        self.change(core, &self.copies, |copied| Change::Set(copied.doc.clone()))
    }

    /// Takes the copies out again, all but those changed since.
    pub fn take_back(&self, core: &Core) -> CoreResult<()> {
        let store = core.mods().data();
        let mut ours = Vec::new();
        for copied in &self.copies {
            let now = store.one(&self.into, &copied.collection, &copied.id, &|_| None)?;
            if now.is_some_and(|now| now.doc.as_object() == Some(&copied.doc)) {
                ours.push(copied.clone());
            }
        }
        self.change(core, &ours, |_| Change::Remove)
    }

    fn change(
        &self,
        core: &Core,
        copies: &[Copied],
        change: impl Fn(&Copied) -> Change,
    ) -> CoreResult<()> {
        let mut by: BTreeMap<&str, Vec<Write>> = BTreeMap::new();
        for copied in copies {
            by.entry(&copied.by).or_default().push(Write {
                collection: copied.collection.clone(),
                id: copied.id.clone(),
                change: change(copied),
            });
        }
        if by.is_empty() {
            return Ok(());
        }
        for (author, writes) in by {
            let as_them = (self.host.as_str(), author);
            (core.mods().data()).write(&self.into, writes, &BTreeMap::new(), as_them)?;
        }
        core.mods().personal_changed();
        Ok(())
    }
}

fn beside(source: &str, id: &str, taken: &HashMap<String, Value>) -> String {
    let slug: String = (source.chars())
        .map(|letter| match letter {
            letter if letter.is_ascii_alphanumeric() => letter.to_ascii_lowercase(),
            _ => '-',
        })
        .take(20)
        .collect();
    (1_usize..)
        .map(|count| {
            let again = match count {
                1 => String::new(),
                count => format!("-{count}"),
            };
            let from = format!("-from-{slug}{again}");
            let kept: String = id.chars().take(LONGEST_ID - from.len()).collect();
            format!("{kept}{from}")
        })
        .find(|fresh| !taken.contains_key(fresh))
        .unwrap_or_default()
}
