use super::*;

/// What an agent was called, where, and by whom it was led, before a merge changed any of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct NamedBefore {
    project: String,
    #[serde(default)]
    name: Option<String>,
    chosen: bool,
    lead: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ClosedLineageBefore {
    project: Option<String>,
    lead: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamesBefore {
    agents: HashMap<String, NamedBefore>,
    closed: HashMap<String, NamedBefore>,
    closed_leads: HashMap<String, String>,
    #[serde(default)]
    closed_lineage: HashMap<String, ClosedLineageBefore>,
}

impl Names {
    /// What a merge of the projects in `sources` would change: their agents, and everyone led
    /// by one of `chiefs`.
    pub fn before_merge(&self, sources: &[String], chiefs: &HashSet<String>) -> NamesBefore {
        let book = self.book.locked();
        let led = |lead: &Option<String>| lead.as_ref().is_some_and(|lead| chiefs.contains(lead));
        NamesBefore {
            agents: (book.agents.iter())
                .filter(|entry| sources.contains(&entry.project) || led(&entry.parent))
                .map(|entry| {
                    let before = NamedBefore {
                        project: entry.project.clone(),
                        name: Some(entry.name.clone()),
                        chosen: entry.chosen,
                        lead: entry.parent.clone(),
                    };
                    (entry.agent_id.clone(), before)
                })
                .collect(),
            closed: (book.closed_sessions.iter())
                .filter(|closed| sources.contains(&closed.ran.project) || led(&closed.lead))
                .map(|closed| {
                    let before = NamedBefore {
                        project: closed.ran.project.clone(),
                        name: closed.name.clone(),
                        chosen: closed.chosen,
                        lead: closed.lead.clone(),
                    };
                    (closed.agent_id.clone(), before)
                })
                .collect(),
            closed_leads: (book.closed_leads.iter())
                .filter(|(_, lead)| chiefs.contains(*lead))
                .map(|(agent, lead)| (agent.clone(), lead.clone()))
                .collect(),
            closed_lineage: (book.closed_lineage.iter())
                .filter(|closed| {
                    closed
                        .project
                        .as_ref()
                        .is_some_and(|project| sources.contains(project))
                        || led(&closed.lead)
                })
                .map(|closed| {
                    let before = ClosedLineageBefore {
                        project: closed.project.clone(),
                        lead: closed.lead.clone(),
                    };
                    (closed.agent_id.clone(), before)
                })
                .collect(),
        }
    }

    /// Moves the agents of `sources` to the project at `into`, giving a new name to each one
    /// whose name is taken there. The chiefs in `stood_down` get an agent's name, and those
    /// they led report to `chief`.
    pub fn merge_projects(
        &self,
        sources: &[String],
        into: &str,
        stood_down: &HashSet<String>,
        chief: Option<&str>,
        open: HashSet<String>,
    ) {
        let mut book = self.book.locked();
        let open = self.open_with(open);
        let moving: Vec<(String, String)> = (book.agents.iter())
            .filter(|entry| sources.contains(&entry.project))
            .map(|entry| (entry.agent_id.clone(), entry.name.clone()))
            .collect();
        for (agent, name) in moving {
            let stands_down = stood_down.contains(&agent);
            let fresh = (stands_down || book.taken(into, &name, &agent))
                .then(|| book.fresh(into, &agent, &open));
            if let Some(entry) = book.entry_mut(&agent) {
                into.clone_into(&mut entry.project);
                if let Some(name) = fresh {
                    entry.name = name;
                    entry.chosen = false;
                }
            }
        }
        for closed in &mut book.closed_sessions {
            if sources.contains(&closed.ran.project) {
                into.clone_into(&mut closed.ran.project);
            }
        }
        for closed in &mut book.closed_lineage {
            if closed
                .project
                .as_ref()
                .is_some_and(|project| sources.contains(project))
            {
                closed.project = Some(into.to_owned());
            }
        }
        if let Some(chief) = chief {
            book.follow(chief, stood_down);
        }
        self.save(&book);
    }

    pub fn unmerge_projects(&self, before: &NamesBefore, into: &str) {
        let mut book = self.book.locked();
        for entry in &mut book.agents {
            // One that was open as the merge began may have closed since, or the reverse.
            let id = &entry.agent_id;
            let Some(old) = before.agents.get(id).or_else(|| before.closed.get(id)) else {
                continue;
            };
            entry.parent.clone_from(&old.lead);
            if old.project != into && entry.project == into {
                entry.project.clone_from(&old.project);
                if let Some(name) = &old.name {
                    entry.name.clone_from(name);
                    entry.chosen = old.chosen;
                }
            }
        }
        for closed in &mut book.closed_sessions {
            let id = &closed.agent_id;
            let Some(old) = before.closed.get(id).or_else(|| before.agents.get(id)) else {
                continue;
            };
            closed.lead.clone_from(&old.lead);
            if old.project != into && closed.ran.project == into {
                closed.ran.project.clone_from(&old.project);
                if closed.name.is_some() {
                    closed.name.clone_from(&old.name);
                    closed.chosen = old.chosen;
                }
            }
        }
        for (agent, lead) in &before.closed_leads {
            if let Some(now) = book.closed_leads.get_mut(agent) {
                now.clone_from(lead);
            }
        }
        for closed in &mut book.closed_lineage {
            let id = &closed.agent_id;
            if let Some(old) = before.closed_lineage.get(id) {
                closed.lead.clone_from(&old.lead);
                if old.project.as_deref() != Some(into) && closed.project.as_deref() == Some(into) {
                    closed.project.clone_from(&old.project);
                }
            } else if let Some(old) = before.agents.get(id).or_else(|| before.closed.get(id)) {
                closed.lead.clone_from(&old.lead);
                if old.project != into && closed.project.as_deref() == Some(into) {
                    closed.project = Some(old.project.clone());
                }
            }
        }
        self.save(&book);
    }
}

impl Book {
    /// Has everyone led by one of `leads` report to `chief` from now on.
    fn follow(&mut self, chief: &str, leads: &HashSet<String>) {
        for entry in &mut self.agents {
            if let Some(lead) = entry.parent.as_mut() {
                if entry.agent_id != chief && leads.contains(lead) {
                    chief.clone_into(lead);
                }
            }
        }
        for closed in &mut self.closed_sessions {
            if let Some(lead) = closed.lead.as_mut() {
                if closed.agent_id != chief && leads.contains(lead) {
                    chief.clone_into(lead);
                }
            }
        }
        for closed in &mut self.closed_lineage {
            if let Some(lead) = closed.lead.as_mut() {
                if closed.agent_id != chief && leads.contains(lead) {
                    chief.clone_into(lead);
                }
            }
        }
        for (agent, lead) in &mut self.closed_leads {
            if agent != chief && leads.contains(lead) {
                chief.clone_into(lead);
            }
        }
    }
}
