use std::collections::HashMap;

use sikemux_core::server::mcp_discovery::{ExternalMcpSearchIndex, ExternalMcpToolDoc};

use super::family::Family;
use super::manifest::Tool;

const MAX_RESULTS: usize = 10;

pub struct SearchHit<'a> {
    pub call_name: String,
    pub action: Option<String>,
    pub tool: &'a Tool,
}

pub fn search_tools<'a>(
    families: &[Family],
    tools: &[&'a Tool],
    query: &str,
) -> Vec<SearchHit<'a>> {
    if query.trim().is_empty() || tools.is_empty() {
        return Vec::new();
    }

    let mut index = ExternalMcpSearchIndex::new();
    let mut by_name: HashMap<String, (String, Option<String>, &'a Tool)> =
        HashMap::with_capacity(tools.len());
    let mut grouped: HashMap<String, Vec<ExternalMcpToolDoc>> = HashMap::new();

    for &tool in tools {
        let (call_name, action, server_name) = families
            .iter()
            .find_map(|family| {
                let act = tool
                    .name
                    .strip_prefix(family.name.as_str())?
                    .strip_prefix('_')?;
                Some((
                    family.name.clone(),
                    Some(act.to_owned()),
                    family.description.clone(),
                ))
            })
            .unwrap_or_else(|| (tool.name.clone(), None, tool.name.clone()));

        let raw_tool_name = tool
            .method
            .strip_prefix("run:")
            .map(str::to_owned)
            .or_else(|| action.clone())
            .unwrap_or_else(|| tool.name.clone());

        let doc = ExternalMcpToolDoc {
            server_id: call_name.clone(),
            server_name,
            server_slug: call_name.clone(),
            tool_name: tool.name.clone(),
            raw_tool_name,
            description: tool.description().to_owned(),
            parameter_names: tool.property_names().map(str::to_owned).collect(),
            read_only: false,
            schema_hash: String::new(),
        };
        grouped.entry(call_name.clone()).or_default().push(doc);
        by_name.insert(tool.name.clone(), (call_name, action, tool));
    }

    index.sync_servers(grouped);
    index
        .search(query, MAX_RESULTS)
        .into_iter()
        .filter_map(|hit| {
            let (call_name, action, tool) = by_name.get(&hit.tool_name)?;
            Some(SearchHit {
                call_name: call_name.clone(),
                action: action.clone(),
                tool,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ranks_matching_tool_and_family_highest() -> Result<(), serde_json::Error> {
        let notion_search: Tool = serde_json::from_value(json!({
            "name": "notion_search_pages",
            "method": "run:search_pages",
            "description": "Search pages and databases in Notion",
            "properties": { "query": { "type": "string" } },
            "required": ["query"],
            "family": { "name": "notion", "description": "Notion docs" }
        }))?;
        let sentry_issues: Tool = serde_json::from_value(json!({
            "name": "sentry_list_issues",
            "method": "run:list_issues",
            "description": "List crash issues and stack traces in Sentry",
            "properties": { "project": { "type": "string" } },
            "required": [],
            "family": { "name": "sentry", "description": "Sentry errors" }
        }))?;

        let families = vec![
            Family {
                name: "notion".into(),
                description: "Notion docs".into(),
            },
            Family {
                name: "sentry".into(),
                description: "Sentry errors".into(),
            },
        ];
        let tools = [&notion_search, &sentry_issues];
        let hits = search_tools(&families, &tools, "stack traces crash");
        assert_eq!(hits.first().map(|h| h.call_name.as_str()), Some("sentry"));
        assert_eq!(
            hits.first().and_then(|h| h.action.as_deref()),
            Some("list_issues")
        );

        let exact = search_tools(&families, &tools, "notion_search_pages");
        assert_eq!(
            exact.first().map(|h| h.tool.name.as_str()),
            Some("notion_search_pages")
        );

        let empty = search_tools(&families, &tools, "   ");
        assert!(empty.is_empty());
        Ok(())
    }
}
