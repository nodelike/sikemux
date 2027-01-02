//! What a tool call did, read once from what the agent handed it and handed
//! back, so the chat keeps the change, the output and the failure rather than
//! the payloads they came from.

use std::borrow::Cow;

use serde_json::{Map, Value};

use sikemux_view::chat::{
    DeliverableSet, DiffLine, DiffSummary, McpAppRef, OutputImage, OutputPage, OutputSummary,
    PageRef, PartTree, RememberedDetail, RememberedKind, TeammateAskDetail, TeammateAskStatus,
    ToolCall, ToolDetail, ToolDiff, ToolOutput,
};

use super::tool_rows::FAMILIES;

/// Past this the transcript is the wrong place to read the change: the row
/// still names the file, and the diff pane shows the whole thing.
const MAX_DIFF_LINES: usize = 1200;
/// A finished call is kept for as long as the session is open, so what it
/// printed is kept only up to what a reader would scroll through under a row.
const MAX_OUTPUT_CHARS: usize = 16_000;
const MAX_OUTPUT_LINES: usize = 400;
const MAX_IMAGE_CHARS: usize = 1024 * 1024;
const MAX_FAILURE_CHARS: usize = 400;
/// What of an argument a row can name: its first line, this long.
const MAX_ARGUMENT_CHARS: usize = 240;
const MAX_ARGUMENTS: usize = 24;

fn text(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str)
}

pub(super) fn running(status: Option<&str>) -> bool {
    !matches!(status, Some("completed" | "failed" | "cancelled"))
}

/// The server and tool named by a raw `call_mcp_tool` / wrapped MCP payload.
pub(super) fn proxied_mcp_target(raw_input: Option<&Value>) -> Option<(&str, &str)> {
    let input = raw_input?.as_object()?;
    let server = text(input.get("ServerName"))
        .or_else(|| text(input.get("server")))
        .map(str::trim)
        .filter(|server| !server.is_empty())?;
    let tool = text(input.get("ToolName"))
        .or_else(|| text(input.get("tool")))
        .map(str::trim)
        .filter(|tool| !tool.is_empty())?;
    Some((server, tool))
}

fn gateway_inner_name(raw_input: Option<&Value>) -> Option<&str> {
    let input = raw_input?.as_object()?;
    text(input.get("name"))
        .or_else(|| {
            input
                .get("Arguments")
                .or_else(|| input.get("arguments"))
                .and_then(Value::as_object)
                .and_then(|nested| text(nested.get("name")))
        })
        .map(str::trim)
        .filter(|inner| !inner.is_empty() && *inner != "call")
}

/// Maps pre-Phase-4 built-in names saved in historical transcripts onto the
/// canonical 6-verb spec names so old chats still fold cleanly.
fn canonical_transcript_tool(name: &str, action: Option<&str>) -> Option<&'static str> {
    match (name, action) {
        ("events_wait", _) => Some("wait_on"),
        ("task", Some("add")) | ("task_add", _) => Some("work_create"),
        ("task", Some("list") | None) | ("task_list", _) => Some("work_read"),
        ("task", Some("claim")) | ("task_claim", _) => Some("work_claim"),
        ("task", Some("update")) | ("task_update", _) => Some("work_update"),
        ("agent", Some("list")) | ("agent_list", _) => Some("worker_list"),
        ("agent", Some("send")) | ("agent_send", _) => Some("message"),
        ("agent", Some("spawn")) | ("agent_spawn", _) => Some("worker_spawn"),
        ("agent", Some("read")) | ("agent_read", _) => Some("worker_read"),
        ("agent", Some("wait")) | ("agent_wait", _) => Some("wait_on"),
        ("agent", Some("close")) | ("agent_close", _) => Some("worker_close"),
        ("agent", Some("stop")) | ("agent_stop", _) => Some("worker_stop"),
        ("agent", Some("account")) | ("agent_account", _) => Some("worker_account"),
        ("agent", Some("sessions")) | ("agent_sessions", _) => Some("worker_sessions"),
        ("agent", Some("hire")) | ("agent_hire", _) => Some("worker_hire"),
        ("trigger", Some("add")) | ("trigger_add", _) => Some("wait_schedule"),
        ("trigger", Some("list") | None) | ("trigger_list", _) => Some("wait_list"),
        ("trigger", Some("remove")) | ("trigger_remove", _) => Some("wait_cancel"),
        _ => None,
    }
}

/// The tool of ours a call ran: a gateway `call` by the tool it names, a family's by the action
/// it names, as `browser` with `action: "click"` runs browser_click, else the one it names.
pub(super) fn sikemux_tool_of<'a>(
    title: &'a str,
    raw_input: Option<&'a Value>,
    args: &Map<String, Value>,
) -> Cow<'a, str> {
    let mut base = sikemux_tool_name(title);
    let mut ours = base != title.trim();
    if !ours {
        if let Some(("sikemux-tools", tool)) = proxied_mcp_target(raw_input) {
            base = tool;
            ours = true;
        }
    }
    let name = if ours && base == "call" {
        gateway_inner_name(raw_input).unwrap_or(base)
    } else {
        base
    };
    let action = text(args.get("action"));
    if ours {
        if let Some(mapped) = canonical_transcript_tool(name, action) {
            return Cow::Borrowed(mapped);
        }
    }
    match action {
        Some(action) if ours && FAMILIES.contains(&name) => Cow::Owned(format!("{name}_{action}")),
        _ => Cow::Borrowed(name),
    }
}

/// Our own tools, under whatever server name a host put in front of them.
pub(super) fn sikemux_tool_name(title: &str) -> &str {
    let named = title.find("sikemux-tools").and_then(|at| {
        let before = title.get(..at)?;
        if before.ends_with('/') || before.ends_with('\\') {
            return None;
        }
        let rest = title.get(at + "sikemux-tools".len()..)?;
        let rest = match rest.strip_prefix("__") {
            Some(rest) => rest,
            None => rest.strip_prefix(['.', '/', ':', '_'])?.trim_start(),
        };
        let end = rest
            .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
            .unwrap_or(rest.len());
        rest.starts_with(|c: char| c.is_ascii_lowercase())
            .then(|| rest.get(..end))
            .flatten()
    });
    named.unwrap_or_else(|| title.trim())
}

fn lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.len() > 1 && lines.last() == Some(&"") {
        lines.pop();
    }
    lines
}

/// Where a single deleted line and the added line after it differ, so the
/// row shows the changed words rather than asking the reader to compare.
fn mark_pair(deleted: &mut DiffLine, added: &mut DiffLine) {
    let a: Vec<u16> = deleted.text.encode_utf16().collect();
    let b: Vec<u16> = added.text.encode_utf16().collect();
    if a.len() > 200 || b.len() > 200 {
        return;
    }
    let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let end = (a.iter().rev())
        .zip(b.iter().rev())
        .take(a.len().min(b.len()) - start)
        .take_while(|(x, y)| x == y)
        .count();
    // Two lines that merely end in the same bracket are not an edit of one
    // another; a span is only worth marking when most of the line survived.
    let shared = start + end;
    if shared < 3 || (shared as f64) < a.len().min(b.len()) as f64 * 0.25 {
        return;
    }
    deleted.mark = Some(vec![start as u64, (a.len() - end) as u64]);
    added.mark = Some(vec![start as u64, (b.len() - end) as u64]);
}

fn mark_pairs(lines: &mut [DiffLine]) {
    for index in 1..lines.len() {
        let (left, right) = lines.split_at_mut(index);
        let ([before @ .., deleted], [added, after @ ..]) = (left, right) else {
            continue;
        };
        if deleted.sign != "-" || added.sign != "+" {
            continue;
        }
        if before.last().is_some_and(|line| line.sign == "-") {
            continue;
        }
        if after.first().is_some_and(|line| line.sign == "+") {
            continue;
        }
        mark_pair(deleted, added);
    }
}

fn line(sign: &str, text: &str, old_line: Option<u64>, new_line: Option<u64>) -> DiffLine {
    DiffLine {
        sign: sign.to_owned(),
        text: text.to_owned(),
        old_line,
        new_line,
        mark: None,
    }
}

/// The lines of `old` and `new` with what was taken out and put in, or none
/// when there are too many to show.
#[expect(
    clippy::indexing_slicing,
    reason = "head and tail are counted within both lists, and the walk keeps i and j below rows and cols"
)]
pub(super) fn diff_lines(old: &str, new: &str) -> Option<Vec<DiffLine>> {
    let before = lines(old);
    let after = lines(new);
    if before.len() + after.len() > MAX_DIFF_LINES {
        return None;
    }
    let mut out = Vec::new();
    let (mut old_line, mut new_line) = (1u64, 1u64);
    let head = before
        .iter()
        .zip(&after)
        .take_while(|(a, b)| a == b)
        .count();
    let tail = before[head..]
        .iter()
        .rev()
        .zip(after[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    for text in &before[..head] {
        out.push(line(" ", text, Some(old_line), Some(new_line)));
        old_line += 1;
        new_line += 1;
    }
    let middle_before = &before[head..before.len() - tail];
    let middle_after = &after[head..after.len() - tail];
    let (rows, cols) = (middle_before.len(), middle_after.len());
    let mut grid = vec![0u32; (rows + 1) * (cols + 1)];
    let at = |i: usize, j: usize| i * (cols + 1) + j;
    for i in (0..rows).rev() {
        for j in (0..cols).rev() {
            grid[at(i, j)] = if middle_before[i] == middle_after[j] {
                grid[at(i + 1, j + 1)] + 1
            } else {
                grid[at(i + 1, j)].max(grid[at(i, j + 1)])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < rows && j < cols {
        if middle_before[i] == middle_after[j] {
            out.push(line(" ", middle_before[i], Some(old_line), Some(new_line)));
            old_line += 1;
            new_line += 1;
            i += 1;
            j += 1;
        } else if grid[at(i + 1, j)] >= grid[at(i, j + 1)] {
            out.push(line("-", middle_before[i], Some(old_line), None));
            old_line += 1;
            i += 1;
        } else {
            out.push(line("+", middle_after[j], None, Some(new_line)));
            new_line += 1;
            j += 1;
        }
    }
    for text in &middle_before[i..] {
        out.push(line("-", text, Some(old_line), None));
        old_line += 1;
    }
    for text in &middle_after[j..] {
        out.push(line("+", text, None, Some(new_line)));
        new_line += 1;
    }
    for text in &before[before.len() - tail..] {
        out.push(line(" ", text, Some(old_line), Some(new_line)));
        old_line += 1;
        new_line += 1;
    }
    mark_pairs(&mut out);
    Some(out)
}

struct Change<'a> {
    path: &'a str,
    old: &'a str,
    new: &'a str,
}

/// An adapter that follows the ACP spec hands over the change itself.
fn from_content(content: Option<&Value>) -> Option<Change<'_>> {
    for item in content?.as_array()? {
        let inner = item
            .get("content")
            .filter(|inner| inner.is_object())
            .unwrap_or(item);
        if text(inner.get("type")) != Some("diff") {
            continue;
        }
        let (Some(path), Some(new)) = (text(inner.get("path")), text(inner.get("newText"))) else {
            continue;
        };
        return Some(Change {
            path,
            old: text(inner.get("oldText")).unwrap_or_default(),
            new,
        });
    }
    None
}

/// One that does not still says what it was asked to write.
fn from_input(input: Option<&Value>) -> Option<Change<'_>> {
    let input = input?.as_object()?;
    let field = |names: &[&str]| names.iter().find_map(|name| text(input.get(*name)));
    Some(Change {
        path: field(&["file_path", "path", "filePath"])?,
        old: field(&["old_string", "oldText"]).unwrap_or_default(),
        new: field(&["new_string", "newText", "content"])?,
    })
}

/// A path the agent named relative to the folder it works in, made whole, so every
/// client opens the same file; a whole path, a home path or an address stays as it is.
pub(super) fn rooted(folder: Option<&std::path::Path>, path: String) -> String {
    match folder {
        Some(folder)
            if std::path::Path::new(&path).is_relative()
                && !path.is_empty()
                && !path.starts_with('~')
                && !path.contains("://") =>
        {
            folder.join(&path).to_string_lossy().into_owned()
        }
        _ => path,
    }
}

pub(super) fn root_call(folder: Option<&std::path::Path>, mut call: ToolCall) -> ToolCall {
    call.path = call.path.map(|path| rooted(folder, path));
    call.row.path = call.row.path.take().map(|path| rooted(folder, path));
    call
}

/// Gives the diff's lines the file's own numbers, counted from where its new text sits
/// in the file now. Lines counted within an edit's text alone would point at the wrong
/// place, so they go unnumbered when the text is not found.
pub(super) fn place(diff: &mut ToolDiff, raw: &Map<String, Value>, place: &super::Place) {
    let change = from_content(raw.get("content")).or_else(|| from_input(raw.get("rawInput")));
    let start = change.and_then(|change| place(change.path, change.new));
    let shift = |number: Option<u64>| Some(number? + start? - 1);
    for line in &mut diff.lines {
        line.old_line = shift(line.old_line);
        line.new_line = shift(line.new_line);
    }
}

pub(super) fn tool_diff(content: Option<&Value>, input: Option<&Value>) -> Option<ToolDiff> {
    let change = from_content(content).or_else(|| from_input(input))?;
    let lines = diff_lines(change.old, change.new)?;
    let adds = lines.iter().filter(|line| line.sign == "+").count() as u64;
    let dels = lines.iter().filter(|line| line.sign == "-").count() as u64;
    if adds == 0 && dels == 0 {
        return None;
    }
    Some(ToolDiff {
        path: change.path.to_owned(),
        adds,
        dels,
        lines,
    })
}

fn block_texts(blocks: &Value) -> Option<String> {
    let texts: Vec<&str> = blocks
        .as_array()?
        .iter()
        .filter_map(|block| text(block.get("text")))
        .collect();
    (!texts.is_empty()).then(|| texts.join("\n"))
}

/// Claude hands back the tool's own result, a string or a list of blocks.
/// Codex wraps a command's in `formatted_output`, and an MCP call's in `result`.
pub(super) fn output_text(raw: &Value) -> Option<String> {
    if let Some(text) = raw.as_str() {
        return Some(text.to_owned());
    }
    if let Some(blocks) = block_texts(raw) {
        return Some(blocks);
    }
    let record = raw.as_object()?;
    let direct = text(record.get("formatted_output"))
        .or_else(|| text(record.get("output")))
        .map(str::to_owned)
        .or_else(|| {
            record
                .get("result")
                .and_then(|result| result.get("content"))
                .and_then(block_texts)
        });
    if direct.is_some() {
        return direct;
    }
    let streams: Vec<&str> = [text(record.get("stdout")), text(record.get("stderr"))]
        .into_iter()
        .flatten()
        .filter(|stream| !stream.is_empty())
        .collect();
    if !streams.is_empty() {
        return Some(streams.join("\n"));
    }
    text(record.get("error"))
        .or_else(|| {
            record
                .get("error")
                .and_then(|error| text(error.get("message")))
        })
        .map(str::to_owned)
}

fn output_image(content: Option<&Value>) -> Option<OutputImage> {
    content?.as_array()?.iter().find_map(|entry| {
        let block = entry.get("content")?;
        let data = text(block.get("data"))?;
        let mime_type = text(block.get("mimeType"))?;
        (text(block.get("type")) == Some("image")
            && !data.is_empty()
            && data.len() <= MAX_IMAGE_CHARS
            && mime_type.starts_with("image/"))
        .then(|| OutputImage {
            data: data.to_owned(),
            mime_type: mime_type.to_owned(),
        })
    })
}

fn capped(text: &str) -> (String, bool) {
    let mut kept = text.trim_end();
    let mut cut = false;
    if let Some((at, _)) = kept.match_indices('\n').nth(MAX_OUTPUT_LINES - 1) {
        kept = kept.get(..at).unwrap_or(kept);
        cut = true;
    }
    let mut units = 0;
    for (at, char) in kept.char_indices() {
        units += char.len_utf16();
        if units > MAX_OUTPUT_CHARS {
            kept = kept.get(..at).unwrap_or(kept);
            cut = true;
            break;
        }
    }
    (kept.to_owned(), cut)
}

/// What a finished command or MCP call printed. Reads and edits already show
/// what they touched.
pub(super) fn tool_output(
    title: &str,
    kind: Option<&str>,
    raw_output: Option<&Value>,
    content: Option<&Value>,
) -> Option<ToolOutput> {
    if kind != Some("execute") && !title.starts_with("mcp__") {
        return None;
    }
    let raw = raw_output.and_then(output_text);
    let image = output_image(content);
    if raw.is_none() && image.is_none() {
        return None;
    }
    let raw = raw.unwrap_or_default();
    let (page, rest) = match image {
        Some(_) => shot_caption(&raw),
        None => (None, raw),
    };
    let (text, cut) = capped(&rest);
    Some(ToolOutput {
        text,
        cut,
        exit_code: raw_output
            .and_then(|raw| raw.get("exit_code"))
            .and_then(Value::as_i64),
        image,
        page,
    })
}

/// A picture's caption split into the page it shows, from a "title url" line, and the rest.
/// The agent's own "[Image: source: …]" note of where it saved the picture is dropped.
fn shot_caption(text: &str) -> (Option<OutputPage>, String) {
    let mut page = None;
    let mut rest = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("[Image: source:")
            || trimmed.starts_with("[image:")
            || trimmed == "screenshot"
        {
            continue;
        }
        if page.is_none() {
            if let Some((title, url)) = trimmed
                .rsplit_once(' ')
                .filter(|(_, url)| url.starts_with("https://") || url.starts_with("http://"))
            {
                page = Some(OutputPage {
                    title: title.trim().to_owned(),
                    url: url.to_owned(),
                });
                continue;
            }
            if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
                page = Some(OutputPage {
                    title: String::new(),
                    url: trimmed.to_owned(),
                });
                continue;
            }
        }
        rest.push(line);
    }
    (page, rest.join("\n").trim().to_owned())
}

pub(super) fn output_summary(output: &ToolOutput) -> OutputSummary {
    OutputSummary {
        lines: if output.text.is_empty() {
            0
        } else {
            output.text.split('\n').count() as u64
        },
        cut: output.cut,
        exit_code: output.exit_code,
        image: output.image.is_some(),
    }
}

/// What a failed call left behind, short enough to sit under it. Anything
/// longer belongs in the terminal the call came from.
pub(super) fn tool_failure(status: Option<&str>, raw_output: Option<&Value>) -> Option<String> {
    if status != Some("failed") {
        return None;
    }
    let raw = raw_output?;
    let said = raw.as_str().or_else(|| {
        let record = raw.as_object()?;
        text(record.get("output"))
            .or_else(|| text(record.get("stderr")))
            .or_else(|| text(record.get("error")))
    })?;
    let trimmed = said.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut chars = trimmed.char_indices();
    Some(match chars.nth(MAX_FAILURE_CHARS) {
        Some((at, _)) => format!("{}…", trimmed.get(..at).unwrap_or(trimmed)),
        None => trimmed.to_owned(),
    })
}

/// The JSON one of our tools answered with.
pub(super) fn printed(raw_output: Option<&Value>, content: Option<&Value>) -> Option<Value> {
    serde_json::from_str(&said(raw_output, content)?).ok()
}

fn said(raw_output: Option<&Value>, content: Option<&Value>) -> Option<String> {
    raw_output.and_then(output_text).or_else(|| {
        let inner: Vec<Value> = content?
            .as_array()?
            .iter()
            .map(|entry| entry.get("content").cloned().unwrap_or(Value::Null))
            .collect();
        output_text(&Value::Array(inner))
    })
}

/// Agent names reached by a settled `agent_spawn` or `agent_send` call, bare and without any
/// `" on <host>"` suffix.
pub(super) fn reached_agent_names(raw: &Map<String, Value>) -> Vec<String> {
    let Some(title) = text(raw.get("title")) else {
        return Vec::new();
    };
    let args = super::row::arguments(raw.get("rawInput"));
    let tool = sikemux_tool_of(title, raw.get("rawInput"), &args);
    if !matches!(
        tool.as_ref(),
        "worker_spawn" | "message" | "worker_steer" | "agent_spawn" | "agent_send"
    ) {
        return Vec::new();
    }
    let Some(answer) = printed(raw.get("rawOutput"), raw.get("content")) else {
        return Vec::new();
    };
    let clean = |value: &str| {
        let stripped = value.trim().trim_start_matches('@');
        let name = stripped
            .split_once(" on ")
            .map_or(stripped, |(name, _)| name);
        (!name.is_empty() && !name.starts_with("agent-")).then(|| name.to_owned())
    };
    let mut names = Vec::new();
    if let Some(name) = text(answer.get("name")).and_then(clean) {
        names.push(name);
    }
    if let Some(to) = text(answer.get("to")).and_then(clean) {
        names.push(to);
    }
    if let Some(sent) = answer.get("sent").and_then(Value::as_array) {
        for item in sent {
            if let Some(to) = text(item.get("to")).and_then(clean) {
                names.push(to);
            }
        }
    }
    names
}

/// What a finished call started running, by the id or output file later calls name it
/// by, with the words a row shows for it: a process's label, or a background command's
/// description.
pub(super) fn started_run(raw: &Map<String, Value>) -> Option<(String, String)> {
    let title = text(raw.get("title"))?;
    if matches!(
        sikemux_tool_name(title),
        "process_start" | "process_restart"
    ) {
        let run = printed(raw.get("rawOutput"), raw.get("content"))?;
        let id = text(run.get("executionId"))?;
        let label = text(run.get("label")).or_else(|| text(run.get("processId")))?;
        return Some((id.to_owned(), label.to_owned()));
    }
    let output = said(raw.get("rawOutput"), raw.get("content"))?;
    let file = output
        .split_once("Output is being written to: ")?
        .1
        .split_whitespace()
        .next()?
        .trim_end_matches('.');
    let input = raw.get("rawInput");
    let name = text(input.and_then(|input| input.get("description")))
        .or_else(|| {
            text(input.and_then(|input| input.get("command")))?
                .lines()
                .next()
        })?
        .trim();
    (!name.is_empty()).then(|| (file.to_owned(), name.to_owned()))
}

/// The page a finished `page_show` call opened, read from what it printed.
pub(super) fn tool_page(
    title: &str,
    status: Option<&str>,
    raw_output: Option<&Value>,
    content: Option<&Value>,
) -> Option<PageRef> {
    if sikemux_tool_name(title) != "page_show" || status != Some("completed") {
        return None;
    }
    let page = printed(raw_output, content)?.get("page")?.clone();
    let id = text(page.get("id"))?;
    let title = text(page.get("title"))?;
    if id.len() != 32
        || !id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    Some(PageRef {
        id: id.to_owned(),
        title: title.to_owned(),
    })
}

/// Deliverable files handed over by a finished `page_show` call, read from what it printed.
pub(super) fn tool_deliverables(
    title: &str,
    status: Option<&str>,
    raw_output: Option<&Value>,
    content: Option<&Value>,
) -> Option<DeliverableSet> {
    if sikemux_tool_name(title) != "page_show" || status != Some("completed") {
        return None;
    }
    let raw = printed(raw_output, content)?.get("deliverables")?.clone();
    let set: DeliverableSet = serde_json::from_value(raw).ok()?;
    (!set.items.is_empty()).then_some(set)
}

/// The line Claude writes beside a shell command to say what it is for.
fn description(kind: Option<&str>, input: Option<&Value>) -> Option<String> {
    if kind != Some("execute") {
        return None;
    }
    let said = text(input?.get("description"))?.trim();
    (!said.is_empty()).then(|| said.to_owned())
}

/// The first place a call reported touching, with its line when it gave one.
fn location(locations: Option<&Value>) -> Option<String> {
    let first = locations?.as_array()?.first()?;
    let path = text(first.get("path")).filter(|path| !path.is_empty())?;
    Some(match first.get("line").and_then(Value::as_u64) {
        Some(line) => format!("{path}:{line}"),
        None => path.to_owned(),
    })
}

fn first_line(text: &str) -> String {
    let line = text.split('\n').next().unwrap_or_default().trim();
    match line.char_indices().nth(MAX_ARGUMENT_CHARS) {
        Some((at, _)) => format!("{}…", line.get(..at).unwrap_or(line)),
        None => line.to_owned(),
    }
}

/// An argument as short as a row can name it.
fn short(value: &Value) -> Option<Value> {
    match value {
        Value::String(text) => {
            let files = super::row::patch_files(text);
            if !files.is_empty() {
                let named: Vec<String> = files
                    .iter()
                    .take(MAX_ARGUMENTS)
                    .map(|file| format!("*** Update File: {}", first_line(file)))
                    .collect();
                return Some(Value::String(named.join("\n")));
            }
            let line = first_line(text);
            (!line.is_empty()).then(|| Value::String(line))
        }
        Value::Number(_) | Value::Bool(_) => Some(value.clone()),
        Value::Array(items) if items.iter().all(Value::is_string) => Some(Value::Array(
            items.iter().take(MAX_ARGUMENTS).filter_map(short).collect(),
        )),
        Value::Array(items) => Some(Value::from(items.len())),
        _ => None,
    }
}

const MAX_JSON_ARGUMENTS_BYTES: usize = 65_536;
const MAX_SHORT_INPUT_DEPTH: u8 = 2;

/// The arguments a call was handed, each cut to what a row can name. Some
/// agents put the server and tool beside them, under `arguments`.
pub(super) fn short_input(input: Option<&Value>) -> Option<Value> {
    short_input_at(input, 0)
}

fn short_input_at(input: Option<&Value>, depth: u8) -> Option<Value> {
    let input = input?.as_object()?;
    let mut kept = Map::new();
    for (key, value) in input.iter().take(MAX_ARGUMENTS) {
        let value = match (key.as_str(), value) {
            ("arguments" | "Arguments", Value::Object(_)) if depth < MAX_SHORT_INPUT_DEPTH => {
                short_input_at(Some(value), depth + 1)
            }
            ("arguments" | "Arguments", Value::String(raw))
                if depth < MAX_SHORT_INPUT_DEPTH
                    && raw.len() <= MAX_JSON_ARGUMENTS_BYTES
                    && raw.trim_start().starts_with('{') =>
            {
                serde_json::from_str::<Value>(raw)
                    .ok()
                    .filter(Value::is_object)
                    .and_then(|parsed| short_input_at(Some(&parsed), depth + 1))
                    .or_else(|| short(value))
            }
            _ => short(value),
        };
        if let Some(value) = value {
            kept.insert(key.clone(), value);
        }
    }
    (!kept.is_empty()).then_some(Value::Object(kept))
}

/// Parses a tool call's fields without computing its folded row yet.
pub(super) fn call_fields(raw: &Map<String, Value>) -> ToolCall {
    let kind = text(raw.get("kind")).map(str::to_owned);
    let title = text(raw.get("title")).unwrap_or_default().to_owned();
    let mut input = short_input(raw.get("rawInput"));
    if let Some((key, sent)) = message_field(&title, raw.get("rawInput")) {
        let kept = input.as_mut().and_then(|input| {
            if input.get("arguments").is_some_and(Value::is_object) {
                input
                    .get_mut("arguments")
                    .and_then(|args| args.get_mut(key))
            } else {
                input.get_mut(key)
            }
        });
        if let Some(kept) = kept {
            *kept = Value::from(super::first_words(sent));
        }
    }
    ToolCall {
        tool_call_id: text(raw.get("toolCallId")).unwrap_or_default().to_owned(),
        title,
        status: raw
            .get("status")
            .and_then(|status| serde_json::from_value(status.clone()).ok()),
        raw_input: input,
        path: location(raw.get("locations")),
        description: description(kind.as_deref(), raw.get("rawInput")),
        kind,
        name: text(raw.get("name")).map(str::to_owned),
        row: Default::default(),
    }
}

/// A call as the transcript keeps it, from the latest of everything the agent
/// said of it.
pub(super) fn call(raw: &Map<String, Value>) -> ToolCall {
    call_fields(raw).with_row_from(raw.get("rawInput"), raw.get("rawOutput"))
}

pub(super) trait WithRow {
    #[cfg(test)]
    fn with_row(self) -> Self;
    fn with_row_from(self, full_input: Option<&Value>, raw_output: Option<&Value>) -> Self;
}

impl WithRow for ToolCall {
    #[cfg(test)]
    fn with_row(self) -> Self {
        self.with_row_from(None, None)
    }

    fn with_row_from(mut self, full_input: Option<&Value>, raw_output: Option<&Value>) -> Self {
        self.row = Box::new(super::row::row(&self, full_input, raw_output));
        self
    }
}

/// What a finished call shows, read once.
pub(super) struct Settled {
    pub diff: Option<ToolDiff>,
    pub output: Option<ToolOutput>,
    pub teammate_ask: Option<TeammateAskDetail>,
    pub remembered: Option<RememberedDetail>,
    pub page: Option<PageRef>,
    pub deliverables: Option<DeliverableSet>,
    pub app: Option<McpAppRef>,
    pub sent: Option<PartTree>,
    pub failure: Option<String>,
}

pub(super) fn settle(raw: &Map<String, Value>) -> Settled {
    let title = text(raw.get("title")).unwrap_or_default();
    let kind = text(raw.get("kind"));
    let status = text(raw.get("status"));
    let (content, raw_input, raw_output) = (
        raw.get("content"),
        raw.get("rawInput"),
        raw.get("rawOutput"),
    );
    let remembered = tool_remembered(title, status, raw_input, raw_output, content);
    let output = remembered
        .as_ref()
        .map(remembered_output)
        .or_else(|| tool_output(title, kind, raw_output, content));
    let teammate_ask = tool_teammate_ask(title, raw_input, raw_output, content);
    let page = tool_page(title, status, raw_output, content);
    let deliverables = tool_deliverables(title, status, raw_output, content);
    Settled {
        diff: tool_diff(content, raw_input),
        failure: output
            .is_none()
            .then(|| tool_failure(status, raw_output))
            .flatten(),
        output: (page.is_none() && deliverables.is_none())
            .then_some(output)
            .flatten(),
        teammate_ask,
        remembered,
        page,
        deliverables,
        app: tool_app(raw),
        sent: (!matches!(status, Some("failed")))
            .then(|| sent(title, raw_input))
            .flatten(),
    }
}

fn parse_hash_id(text: &str) -> Option<u64> {
    let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
    (!digits.is_empty()).then(|| digits.parse().ok()).flatten()
}

fn remembered_id_from_note(note: &str) -> Option<u64> {
    for prefix in ["Kept as #", "Decision #", "Rule #", "decision #", "rule #"] {
        if let Some((_, rest)) = note.split_once(prefix) {
            if let Some(id) = parse_hash_id(rest) {
                return Some(id);
            }
        }
    }
    None
}

fn goal_id_from_note(note: &str) -> Option<u64> {
    for prefix in ["on goal #", "Goal #"] {
        if let Some((_, rest)) = note.split_once(prefix) {
            if let Some(id) = parse_hash_id(rest) {
                return Some(id);
            }
        }
    }
    None
}

fn extra_remembered_note(note: &str) -> Option<String> {
    let trimmed = note.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rest = if let Some((first, tail)) = trimmed.split_once('.') {
        let boilerplate = first.starts_with("Kept as #")
            || first.starts_with("Decision #")
            || first.starts_with("Rule #")
            || first.ends_with("is corrected")
            || first.ends_with("is retired");
        if boilerplate {
            tail.trim()
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    (!rest.is_empty()).then(|| rest.to_owned())
}

fn tool_remembered(
    title: &str,
    status: Option<&str>,
    raw_input: Option<&Value>,
    raw_output: Option<&Value>,
    content: Option<&Value>,
) -> Option<RememberedDetail> {
    if status == Some("failed") {
        return None;
    }
    let args = super::row::arguments(raw_input);
    let tool = sikemux_tool_of(title, raw_input, &args);
    let (is_decide, is_add) = match tool.as_ref() {
        "memory_add" => (false, true),
        "memory_update" => (false, false),
        "decide" => (true, false),
        _ => return None,
    };
    let answer = printed(raw_output, content);
    let answer_note = answer
        .as_ref()
        .and_then(|ans| text(ans.get("note")))
        .map(str::trim)
        .filter(|note| !note.is_empty());

    let trimmed = |key: &str| {
        text(args.get(key))
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let id = answer
        .as_ref()
        .and_then(|ans| ans.get("id").and_then(Value::as_u64))
        .or_else(|| args.get("id").and_then(Value::as_u64))
        .or_else(|| args.get("decision").and_then(Value::as_u64))
        .or_else(|| answer_note.and_then(remembered_id_from_note));
    let kind = if is_decide {
        Some(RememberedKind::Decision)
    } else {
        match text(args.get("kind")) {
            Some("rule") => Some(RememberedKind::Rule),
            Some("knowledge") => Some(RememberedKind::Knowledge),
            _ => None,
        }
    };
    let text_val = trimmed("text");
    let why = is_decide.then(|| trimmed("why")).flatten();
    let wrong = (!is_decide).then(|| trimmed("wrong")).flatten();
    let retired = args.get("retire").and_then(Value::as_bool).unwrap_or(false);
    let pinned = args
        .get("pinned")
        .and_then(Value::as_bool)
        .filter(|&pin| pin || (!is_add && (!is_decide || args.get("decision").is_some())));
    let scope = trimmed("scope").filter(|scope| scope != "project");
    let goal = answer
        .as_ref()
        .and_then(|ans| ans.get("goal").and_then(Value::as_u64))
        .or_else(|| answer_note.and_then(goal_id_from_note));
    let goal_scoped = goal.is_none() && args.get("goal").and_then(Value::as_bool).unwrap_or(false);
    let supersedes = args.get("supersedes").and_then(Value::as_u64);
    let about: Vec<String> = args
        .get("about")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let note = answer_note.and_then(extra_remembered_note);

    if id.is_none()
        && text_val.is_none()
        && why.is_none()
        && wrong.is_none()
        && !retired
        && pinned.is_none()
        && about.is_empty()
        && note.is_none()
    {
        return None;
    }

    Some(RememberedDetail {
        id,
        kind,
        text: text_val,
        why,
        wrong,
        retired,
        pinned,
        scope,
        goal,
        goal_scoped,
        supersedes,
        about,
        note,
    })
}

fn remembered_output(rem: &RememberedDetail) -> ToolOutput {
    let mut meta = Vec::new();
    if let Some(id) = rem.id {
        meta.push(format!("#{id}"));
    }
    if let Some(kind) = rem.kind {
        meta.push(
            match kind {
                RememberedKind::Rule => "rule",
                RememberedKind::Knowledge => "knowledge",
                RememberedKind::Decision => "decision",
            }
            .to_owned(),
        );
    }
    match rem.pinned {
        Some(true) => meta.push("pinned".to_owned()),
        Some(false) => meta.push("unpinned".to_owned()),
        None => {}
    }
    if rem.retired {
        meta.push("retired".to_owned());
    }
    if let Some(scope) = rem.scope.as_deref() {
        meta.push(scope.to_owned());
    }
    if let Some(goal) = rem.goal {
        meta.push(format!("goal #{goal}"));
    } else if rem.goal_scoped {
        meta.push("goal".to_owned());
    }
    if let Some(supersedes) = rem.supersedes {
        meta.push(format!("supersedes #{supersedes}"));
    }

    let mut sections = Vec::new();
    if !meta.is_empty() {
        sections.push(meta.join(" · "));
    }
    if let Some(body) = rem.text.as_deref() {
        sections.push(body.to_owned());
    }
    let mut extras = Vec::new();
    if let Some(why) = rem.why.as_deref() {
        extras.push(format!("Why: {why}"));
    }
    if let Some(wrong) = rem.wrong.as_deref() {
        extras.push(format!("Why wrong: {wrong}"));
    }
    if !rem.about.is_empty() {
        extras.push(format!("About: {}", rem.about.join(", ")));
    }
    if let Some(note) = rem.note.as_deref() {
        extras.push(format!("Note: {note}"));
    }
    if !extras.is_empty() {
        sections.push(extras.join("\n"));
    }

    let (text, cut) = capped(&sections.join("\n\n"));
    ToolOutput {
        text,
        cut,
        exit_code: None,
        image: None,
        page: None,
    }
}

fn tool_teammate_ask(
    title: &str,
    raw_input: Option<&Value>,
    raw_output: Option<&Value>,
    content: Option<&Value>,
) -> Option<TeammateAskDetail> {
    let args = super::row::arguments(raw_input);
    if !matches!(
        sikemux_tool_of(title, raw_input, &args).as_ref(),
        "worker_read" | "agent_read"
    ) {
        return None;
    }
    let answer_json = printed(raw_output, content)?;
    let meta = answer_json.get("teammateAsk")?;
    let person: sikemux_view::teammates::Teammate =
        serde_json::from_value(meta.get("person")?.clone()).ok()?;
    let agent = meta
        .get("agent")
        .and_then(Value::as_str)
        .map(|s| s.trim().trim_start_matches('@').to_owned())
        .filter(|s| !s.is_empty());
    let agent_cli = meta
        .get("agentCli")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let target = meta
        .get("target")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let status = meta
        .get("status")
        .and_then(|v| serde_json::from_value::<TeammateAskStatus>(v.clone()).ok())
        .unwrap_or(TeammateAskStatus::Answered);
    let paths: Vec<String> = meta
        .get("paths")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let question = args
        .get("question")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    let answer = answer_json
        .get("answer")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let note = answer_json
        .get("note")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(TeammateAskDetail {
        person,
        agent,
        agent_cli,
        target,
        question,
        answer,
        note,
        status,
        paths,
    })
}

fn sent(title: &str, input: Option<&Value>) -> Option<PartTree> {
    message_field(title, input).map(|(_, text)| super::send::read(text))
}

/// What an agent sends another with this call, with the argument key that carried it.
fn message_field<'a>(title: &str, input: Option<&'a Value>) -> Option<(&'a str, &'a str)> {
    let args = super::row::arguments_in(input)?;
    if !matches!(
        sikemux_tool_of(title, input, args).as_ref(),
        "message" | "worker_steer" | "agent_send"
    ) {
        return None;
    }
    ["text", "message", "content", "body", "value"]
        .into_iter()
        .find_map(|key| {
            let (found_key, value) = args.get_key_value(key)?;
            let message = text(Some(value)).filter(|message| !message.trim().is_empty())?;
            Some((found_key.as_str(), message))
        })
}

/// The MCP app the core kept for a finished call, which it names on the call's last update.
fn tool_app(raw: &Map<String, Value>) -> Option<McpAppRef> {
    let id = text(raw.get("_meta")?.get("sikemuxMcpApp")?.get("id"))?;
    Some(McpAppRef { id: id.to_owned() })
}

pub(super) fn summary(diff: &ToolDiff) -> DiffSummary {
    DiffSummary {
        path: diff.path.clone(),
        adds: diff.adds,
        dels: diff.dels,
    }
}

pub(super) fn detail(settled: &Settled) -> ToolDetail {
    ToolDetail {
        diff: settled.diff.clone(),
        output: settled.output.clone(),
        teammate_ask: settled.teammate_ask.clone().map(Box::new),
        remembered: settled.remembered.clone().map(Box::new),
    }
}
