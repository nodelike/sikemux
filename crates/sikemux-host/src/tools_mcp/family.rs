//! Tools whose names start with a family's, such as browser_click and browser_type,
//! offered to agents as one tool, `browser`, that takes the rest of the name as its
//! `action`. Each keeps its own schema, method and name inside Sikemux, so a call is
//! checked against the action it names, and only the list agents read is merged.

use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::manifest::{spelled, Tool};

pub const ACTION: &str = "action";

#[derive(Clone, Deserialize, PartialEq)]
pub struct Family {
    pub name: String,
    pub(super) description: String,
}

impl Family {
    /// Whether `name` is this family's or one of its members'.
    pub fn owns(&self, name: &str) -> bool {
        name == self.name || self.action(name).is_some()
    }

    fn action<'a>(&self, tool: &'a str) -> Option<&'a str> {
        tool.strip_prefix(self.name.as_str())?.strip_prefix('_')
    }

    pub(super) fn members<'a>(&self, tools: &[&'a Tool]) -> Vec<(&'a str, &'a Tool)> {
        tools
            .iter()
            .filter_map(|tool| Some((self.action(&tool.name)?, *tool)))
            .collect()
    }
}

/// What `tools/list` offers: each family as one tool, where its first member stood,
/// and every other tool as it is.
pub fn declarations(families: &[Family], tools: &[&Tool]) -> Vec<Value> {
    let mut listed: Vec<Value> = Vec::new();
    let mut merged: Vec<&str> = Vec::new();
    for tool in tools {
        match families
            .iter()
            .find(|family| family.action(&tool.name).is_some())
        {
            Some(family) if merged.contains(&family.name.as_str()) => {}
            Some(family) => {
                merged.push(&family.name);
                listed.push(declaration(family, &family.members(tools)));
            }
            None => listed.push(tool.declaration()),
        }
    }
    listed
}

fn declaration(family: &Family, members: &[(&str, &Tool)]) -> Value {
    let declared: Vec<(&str, Value)> = members
        .iter()
        .map(|(action, tool)| (*action, tool.declaration()))
        .collect();
    let mut description = family.description.clone();
    for (action, tool) in &declared {
        description.push_str(&format!("\n{action}: {}", text(tool, "description")));
    }
    let mut properties = Map::new();
    properties.insert(
        ACTION.into(),
        json!({ "enum": members.iter().map(|(action, _)| *action).collect::<Vec<_>>() }),
    );
    let mut names: Vec<&str> = Vec::new();
    for (_, tool) in &declared {
        for name in schema(tool, "properties")
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, _)| name)
        {
            if !names.contains(&name.as_str()) {
                names.push(name);
            }
        }
    }
    for name in names {
        let given: Vec<(&str, &Value)> = declared
            .iter()
            .filter_map(|(action, tool)| Some((*action, schema(tool, "properties").get(name)?)))
            .collect();
        properties.insert(
            name.to_owned(),
            combined(&given, given.len() == declared.len()),
        );
    }
    let mut required = vec![ACTION.to_owned()];
    if let Some(((_, first), rest)) = declared.split_first() {
        for name in schema(first, "required").as_array().into_iter().flatten() {
            if rest.iter().all(|(_, tool)| {
                schema(tool, "required")
                    .as_array()
                    .is_some_and(|all| all.contains(name))
            }) {
                required.extend(name.as_str().map(str::to_owned));
            }
        }
    }
    json!({
        "name": family.name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        },
    })
}

fn text<'a>(declared: &'a Value, key: &str) -> &'a str {
    declared[key].as_str().unwrap_or_default()
}

fn schema<'a>(declared: &'a Value, key: &str) -> &'a Value {
    declared
        .get("inputSchema")
        .and_then(|schema| schema.get(key))
        .unwrap_or(&Value::Null)
}

/// One property as the actions that take it describe it: a sound superset schema so
/// every action's valid values pass MCP client validation. Unless `everyone` takes it,
/// its description starts with the actions that do, so an agent does not hand it to others.
fn combined(given: &[(&str, &Value)], everyone: bool) -> Value {
    let Some(((_, first), _)) = given.split_first() else {
        return json!({});
    };
    if everyone && given.iter().all(|(_, schema)| schema == first) {
        return (*first).clone();
    }
    let schemas: Vec<&Value> = given.iter().map(|(_, schema)| *schema).collect();
    let mut merged = merge_schemas(&schemas);
    let Some(fields) = merged.as_object_mut() else {
        return merged;
    };
    fields.remove("description");
    let enum_dropped = !fields.contains_key("enum")
        && given
            .iter()
            .any(|(_, schema)| schema.as_object().and_then(enum_values).is_some());
    let mut said: Vec<(Option<String>, Vec<&str>)> = Vec::new();
    for (action, schema) in given {
        let description = action_description(schema, enum_dropped);
        if everyone && description.is_none() {
            continue;
        }
        match said.iter_mut().find(|(text, _)| *text == description) {
            Some((_, actions)) => actions.push(action),
            None => said.push((description, vec![action])),
        }
    }
    let parts: Vec<String> = match said.as_slice() {
        [(Some(description), _)] if everyone => vec![description.clone()],
        many => many
            .iter()
            .map(|(description, actions)| match description {
                Some(description) => format!("{}: {description}", actions.join(", ")),
                None => actions.join(", "),
            })
            .collect(),
    };
    if !parts.is_empty() {
        fields.insert("description".into(), json!(parts.join("; ")));
    }
    merged
}

fn action_description(schema: &Value, enum_dropped: bool) -> Option<String> {
    let raw = schema.get("description").and_then(Value::as_str);
    if !enum_dropped {
        return raw.map(str::to_owned);
    }
    let choices = schema
        .as_object()
        .and_then(enum_values)
        .filter(|list| !list.is_empty());
    let Some(choices) = choices else {
        return raw.map(str::to_owned);
    };
    let listed = choices
        .iter()
        .map(format_enum_choice)
        .collect::<Vec<_>>()
        .join("|");
    Some(match raw {
        Some(desc) => format!("{listed} ({desc})"),
        None => listed,
    })
}

fn format_enum_choice(value: &Value) -> String {
    match value.as_str() {
        Some(text) => text.to_owned(),
        None => value.to_string(),
    }
}

/// Sound superset merge of one or more JSON Schemas: any value valid under any input
/// schema remains valid under the merged schema.
fn merge_schemas(schemas: &[&Value]) -> Value {
    let Some((first, rest)) = schemas.split_first() else {
        return json!({});
    };
    if rest.is_empty() || rest.iter().all(|schema| schema == first) {
        return (*first).clone();
    }
    let Some(objs) = schemas
        .iter()
        .map(|schema| schema.as_object())
        .collect::<Option<Vec<&Map<String, Value>>>>()
    else {
        return json!({});
    };
    let Some((first_obj, rest_objs)) = objs.split_first() else {
        return json!({});
    };
    if rest_objs
        .iter()
        .all(|obj| equal_ignoring_description(first_obj, obj))
    {
        let mut cloned = (*first_obj).clone();
        cloned.remove("description");
        return Value::Object(cloned);
    }
    Value::Object(merge_object_schemas(&objs))
}

fn equal_ignoring_description(a: &Map<String, Value>, b: &Map<String, Value>) -> bool {
    let count = |map: &Map<String, Value>| {
        map.keys()
            .filter(|key| key.as_str() != "description")
            .count()
    };
    count(a) == count(b)
        && a.iter()
            .filter(|(key, _)| key.as_str() != "description")
            .all(|(key, value)| b.get(key) == Some(value))
}

fn merge_object_schemas(objs: &[&Map<String, Value>]) -> Map<String, Value> {
    let mut out = Map::new();

    if let Some(types) = merge_types(objs) {
        match types.as_slice() {
            [only] => {
                out.insert("type".into(), json!(only));
            }
            many if !many.is_empty() => {
                out.insert("type".into(), json!(many));
            }
            _ => {}
        }
    }

    if let Some(choices) = merge_enums(objs) {
        if !choices.is_empty() {
            out.insert("enum".into(), Value::Array(choices));
        }
    }

    let numeric: Vec<&Map<String, Value>> = objs
        .iter()
        .copied()
        .filter(|obj| accepts_any(obj, &["number", "integer"]))
        .collect();
    if let Some(bound) = common_number_bound(&numeric, "minimum", false) {
        out.insert("minimum".into(), bound);
    }
    if let Some(bound) = common_number_bound(&numeric, "maximum", true) {
        out.insert("maximum".into(), bound);
    }
    if let Some(bound) = common_number_bound(&numeric, "exclusiveMinimum", false) {
        out.insert("exclusiveMinimum".into(), bound);
    }
    if let Some(bound) = common_number_bound(&numeric, "exclusiveMaximum", true) {
        out.insert("exclusiveMaximum".into(), bound);
    }
    if let Some(val) = common_exact_value(&numeric, "multipleOf") {
        out.insert("multipleOf".into(), val);
    }

    let strings: Vec<&Map<String, Value>> = objs
        .iter()
        .copied()
        .filter(|obj| accepts_any(obj, &["string"]))
        .collect();
    if let Some(bound) = common_u64_bound(&strings, "minLength", false) {
        out.insert("minLength".into(), json!(bound));
    }
    if let Some(bound) = common_u64_bound(&strings, "maxLength", true) {
        out.insert("maxLength".into(), json!(bound));
    }
    if let Some(val) = common_exact_value(&strings, "pattern") {
        out.insert("pattern".into(), val);
    }
    if let Some(val) = common_exact_value(&strings, "format") {
        out.insert("format".into(), val);
    }

    let arrays: Vec<&Map<String, Value>> = objs
        .iter()
        .copied()
        .filter(|obj| accepts_any(obj, &["array"]))
        .collect();
    if let Some(bound) = common_u64_bound(&arrays, "minItems", false) {
        out.insert("minItems".into(), json!(bound));
    }
    if let Some(bound) = common_u64_bound(&arrays, "maxItems", true) {
        out.insert("maxItems".into(), json!(bound));
    }
    if !arrays.is_empty()
        && arrays
            .iter()
            .all(|obj| obj.get("uniqueItems") == Some(&Value::Bool(true)))
    {
        out.insert("uniqueItems".into(), Value::Bool(true));
    }
    if !arrays.is_empty() {
        if let Some(items) = arrays
            .iter()
            .map(|obj| obj.get("items").filter(|item| item.is_object()))
            .collect::<Option<Vec<&Value>>>()
        {
            let merged_items = merge_schemas(&items);
            if merged_items != json!({}) {
                out.insert("items".into(), merged_items);
            }
        }
    }

    let objects: Vec<&Map<String, Value>> = objs
        .iter()
        .copied()
        .filter(|obj| accepts_any(obj, &["object"]))
        .collect();
    if !objects.is_empty() {
        let mut prop_names: Vec<&str> = Vec::new();
        for obj in &objects {
            for name in obj
                .get("properties")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .map(|(name, _)| name.as_str())
            {
                if !prop_names.contains(&name) {
                    prop_names.push(name);
                }
            }
        }
        if !prop_names.is_empty() {
            let unconstrained = json!({});
            let mut merged_props = Map::new();
            for name in prop_names {
                let mut key_schemas: Vec<&Value> = Vec::new();
                for obj in &objects {
                    if let Some(prop) = obj
                        .get("properties")
                        .and_then(Value::as_object)
                        .and_then(|props| props.get(name))
                    {
                        key_schemas.push(prop);
                    } else {
                        match obj.get("additionalProperties") {
                            Some(Value::Bool(false)) => {}
                            Some(ap) if ap.is_object() => key_schemas.push(ap),
                            _ => key_schemas.push(&unconstrained),
                        }
                    }
                }
                merged_props.insert(name.to_owned(), merge_schemas(&key_schemas));
            }
            out.insert("properties".into(), Value::Object(merged_props));
        }

        if let Some((first_obj, rest_objs)) = objects.split_first() {
            let mut req: Vec<Value> = Vec::new();
            for name in first_obj
                .get("required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if rest_objs.iter().all(|other| {
                    other
                        .get("required")
                        .and_then(Value::as_array)
                        .is_some_and(|all| all.contains(name))
                }) && !req.contains(name)
                {
                    req.push(name.clone());
                }
            }
            if !req.is_empty() {
                out.insert("required".into(), Value::Array(req));
            }
        }

        if objects
            .iter()
            .all(|obj| obj.get("additionalProperties") == Some(&Value::Bool(false)))
        {
            out.insert("additionalProperties".into(), Value::Bool(false));
        } else if objects.iter().all(|obj| {
            matches!(
                obj.get("additionalProperties"),
                Some(Value::Bool(false)) | Some(Value::Object(_))
            )
        }) {
            let ap_schemas: Vec<&Value> = objects
                .iter()
                .filter_map(|obj| obj.get("additionalProperties").filter(|v| v.is_object()))
                .collect();
            if !ap_schemas.is_empty() {
                out.insert("additionalProperties".into(), merge_schemas(&ap_schemas));
            }
        }

        if let Some(bound) = common_u64_bound(&objects, "minProperties", false) {
            out.insert("minProperties".into(), json!(bound));
        }
        if let Some(bound) = common_u64_bound(&objects, "maxProperties", true) {
            out.insert("maxProperties".into(), json!(bound));
        }
    }

    out
}

fn value_json_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn effective_types(obj: &Map<String, Value>) -> Option<Vec<&str>> {
    match obj.get("type") {
        Some(Value::String(kind)) => Some(vec![kind.as_str()]),
        Some(Value::Array(kinds)) => {
            let mut out = Vec::new();
            for kind in kinds.iter().filter_map(Value::as_str) {
                if !out.contains(&kind) {
                    out.push(kind);
                }
            }
            (!out.is_empty()).then_some(out)
        }
        None => {
            if let Some(choices) = obj.get("enum").and_then(Value::as_array) {
                let mut out = Vec::new();
                for choice in choices {
                    let kind = value_json_type(choice);
                    if !out.contains(&kind) {
                        out.push(kind);
                    }
                }
                (!out.is_empty()).then_some(out)
            } else if let Some(val) = obj.get("const") {
                Some(vec![value_json_type(val)])
            } else {
                None
            }
        }
        _ => None,
    }
}

fn merge_types<'a>(objs: &[&'a Map<String, Value>]) -> Option<Vec<&'a str>> {
    let mut union: Vec<&'a str> = Vec::new();
    for obj in objs {
        for kind in effective_types(obj)? {
            if !union.contains(&kind) {
                union.push(kind);
            }
        }
    }
    if union.contains(&"number") {
        union.retain(|kind| *kind != "integer");
    }
    Some(union)
}

fn enum_values(obj: &Map<String, Value>) -> Option<Vec<Value>> {
    if let Some(choices) = obj.get("enum").and_then(Value::as_array) {
        Some(choices.clone())
    } else {
        obj.get("const").map(|val| vec![val.clone()])
    }
}

fn merge_enums(objs: &[&Map<String, Value>]) -> Option<Vec<Value>> {
    let mut choices: Vec<Value> = Vec::new();
    for obj in objs {
        for choice in enum_values(obj)? {
            if !choices.contains(&choice) {
                choices.push(choice);
            }
        }
    }
    Some(choices)
}

fn accepts_any(obj: &Map<String, Value>, targets: &[&str]) -> bool {
    match effective_types(obj) {
        None => true,
        Some(types) => types.iter().any(|kind| targets.contains(kind)),
    }
}

fn common_number_bound(objs: &[&Map<String, Value>], key: &str, take_max: bool) -> Option<Value> {
    if objs.is_empty() {
        return None;
    }
    let mut best: Option<(f64, &Value)> = None;
    for obj in objs {
        let value = obj.get(key)?;
        let number = value.as_f64()?;
        let replace = match best {
            None => true,
            Some((current, _)) if take_max => number > current,
            Some((current, _)) => number < current,
        };
        if replace {
            best = Some((number, value));
        }
    }
    best.map(|(_, value)| value.clone())
}

fn common_u64_bound(objs: &[&Map<String, Value>], key: &str, take_max: bool) -> Option<u64> {
    if objs.is_empty() {
        return None;
    }
    let mut best: Option<u64> = None;
    for obj in objs {
        let number = obj.get(key)?.as_u64()?;
        best = Some(match best {
            None => number,
            Some(current) if take_max => current.max(number),
            Some(current) => current.min(number),
        });
    }
    best
}

fn common_exact_value(objs: &[&Map<String, Value>], key: &str) -> Option<Value> {
    let (first, rest) = objs.split_first()?;
    let expected = first.get(key)?;
    rest.iter()
        .all(|obj| obj.get(key) == Some(expected))
        .then(|| expected.clone())
}

/// A call of a family's tool, as the member its action names takes it.
pub struct Chosen<'a> {
    pub tool: &'a Tool,
    pub arguments: Value,
}

/// The member a call of `name` means, with its arguments settled and checked, when
/// `name` is a family; an error names the action, so the agent knows whose field it lacks.
pub fn choose<'a>(
    families: &[Family],
    tools: &[&'a Tool],
    name: &str,
    arguments: &Value,
) -> Option<Result<Chosen<'a>, String>> {
    let family = families.iter().find(|family| family.name == name)?;
    Some(chosen(family, &family.members(tools), arguments))
}

/// The member a call names, without checking its arguments, so a call can be put in
/// line with others on its tab before it runs.
pub fn member<'a>(
    families: &[Family],
    tools: &[&'a Tool],
    name: &str,
    arguments: &Value,
) -> Option<&'a Tool> {
    let family = families.iter().find(|family| family.name == name)?;
    let asked = arguments.get(ACTION)?.as_str()?;
    named(&family.name, &family.members(tools), asked).map(|(_, tool)| tool)
}

pub(super) fn named<'a>(
    family: &str,
    members: &[(&'a str, &'a Tool)],
    asked: &str,
) -> Option<(&'a str, &'a Tool)> {
    let asked = asked
        .strip_prefix(family)
        .and_then(|rest| rest.strip_prefix('_'))
        .unwrap_or(asked);
    members
        .iter()
        .find(|(action, _)| *action == asked)
        .or_else(|| {
            members
                .iter()
                .find(|(action, _)| spelled(action) == spelled(asked))
        })
        .copied()
}

pub(super) fn infer_action<'a>(
    members: &[(&'a str, &'a Tool)],
    object: &serde_json::Map<String, Value>,
) -> Option<(&'a str, &'a Tool)> {
    if members.len() == 1 {
        return members.first().copied();
    }
    if object.is_empty() {
        return None;
    }
    let mut matched = None;
    for &(action, tool) in members {
        let settled = tool.settle(Value::Object(object.clone()));
        if elsewhere(members, action, tool, &settled).is_none() && tool.validate(&settled).is_ok() {
            if matched.is_some() {
                return None;
            }
            matched = Some((action, tool));
        }
    }
    matched
}

fn chosen<'a>(
    family: &Family,
    members: &[(&'a str, &'a Tool)],
    arguments: &Value,
) -> Result<Chosen<'a>, String> {
    let actions: Vec<String> = members
        .iter()
        .map(|(action, _)| format!("'{action}'"))
        .collect();
    let Value::Object(object) = arguments else {
        return Err(format!("{arguments} is not of type 'object'"));
    };
    let mut object = object.clone();
    let asked = match object.remove(ACTION) {
        Some(Value::String(asked)) => asked,
        Some(other) => {
            return Err(format!(
                "'{ACTION}' is {other}, not one of [{}]",
                actions.join(", ")
            ))
        }
        None => match members {
            [(only, _)] => (*only).to_owned(),
            _ => {
                return Err(format!(
                    "'{ACTION}' is a required property: one of [{}]",
                    actions.join(", ")
                ))
            }
        },
    };
    let Some((action, tool)) = named(&family.name, members, &asked) else {
        return Err(format!("'{asked}' is not one of [{}]", actions.join(", ")));
    };
    let arguments = tool.settle(Value::Object(object));
    let failed = |message: String| format!("{} {action}: {message}", family.name);
    if let Some(misplaced) = elsewhere(members, action, tool, &arguments) {
        return Err(failed(misplaced));
    }
    tool.validate(&arguments).map_err(failed)?;
    Ok(Chosen { tool, arguments })
}

/// The fields of other actions a call gave this one, with the actions that take them.
fn elsewhere(
    members: &[(&str, &Tool)],
    action: &str,
    tool: &Tool,
    arguments: &Value,
) -> Option<String> {
    let notes: Vec<String> = arguments
        .as_object()
        .into_iter()
        .flatten()
        .map(|(name, _)| name)
        .filter(|name| !tool.takes(name))
        .filter_map(|name| {
            let takers: Vec<&str> = members
                .iter()
                .filter(|(_, other)| other.takes(name))
                .map(|(action, _)| *action)
                .collect();
            (!takers.is_empty())
                .then(|| format!("'{name}' goes with {}, not {action}", takers.join(", ")))
        })
        .collect();
    (!notes.is_empty()).then(|| notes.join("; "))
}
