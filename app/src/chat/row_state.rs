use gpui_transcript::{Markdown, Row};
use serde_json::{json, Value};
use sikemux_view::chat::{
    ChatMessage, ChatPart, ChatRole, LetterKind, PartTree, RestoredPart, TeamFold, WorkFold,
};

use super::changes;

pub struct ChatRow {
    pub(super) message: ChatMessage,
    /// Built lazily on first render/measurement so attaching long chats never blocks the UI thread.
    docs: std::cell::OnceCell<Vec<Doc>>,
    pub(super) restored: Vec<Doc>,
    pub(super) left_out_shown: std::cell::Cell<bool>,
    pub(super) leaving: Vec<String>,
    folds: Option<Folds>,
}

#[derive(Clone)]
struct Folds {
    work: Option<WorkFold>,
    team: Option<TeamFold>,
}

pub(super) struct Doc {
    pub(super) part: String,
    pub(super) markdown: Markdown,
    pub(super) units: usize,
}

impl Doc {
    fn new(part: &str, text: &str, md: Option<&PartTree>) -> Doc {
        let units = text.encode_utf16().count();
        let markdown = match md {
            Some(tree) => Markdown::new(&tree.blocks, units_of(tree.n)),
            None => Markdown::new(&paragraphs(text), units),
        };
        Doc {
            part: part.to_owned(),
            markdown,
            units,
        }
    }

    fn of_tree(part: &str, md: &PartTree) -> Doc {
        let units = units_of(md.n);
        Doc {
            part: part.to_owned(),
            markdown: Markdown::new(&md.blocks, units),
            units,
        }
    }

    fn from_markdown(part: &str, text: &str) -> Doc {
        Doc {
            part: part.to_owned(),
            markdown: crate::reading::render(text),
            units: text.encode_utf16().count(),
        }
    }
}

fn units_of(n: u64) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

fn paragraphs(text: &str) -> Value {
    let lines = |paragraph: &str| -> Vec<Value> {
        let mut nodes = Vec::new();
        for (ix, line) in paragraph.lines().enumerate() {
            if ix > 0 {
                nodes.push(json!({ "t": "br" }));
            }
            nodes.push(json!(line));
        }
        nodes
    };
    Value::Array(
        text.split("\n\n")
            .filter(|paragraph| !paragraph.trim().is_empty())
            .map(|paragraph| json!({ "t": "p", "c": lines(paragraph) }))
            .collect(),
    )
}

pub(super) fn text_of(part: &ChatPart) -> Option<(&str, Option<&PartTree>)> {
    match part {
        ChatPart::Text { text, md, .. } | ChatPart::Thought { text, md, .. } => {
            Some((text, md.as_ref()))
        }
        _ => None,
    }
}

fn has_doc(part: &ChatPart) -> bool {
    matches!(
        part,
        ChatPart::Tool { sent: Some(_), .. } | ChatPart::Text { .. } | ChatPart::Thought { .. }
    )
}

fn doc_of(part: &ChatPart) -> Option<Doc> {
    if let ChatPart::Tool {
        sent: Some(sent), ..
    } = part
    {
        return Some(Doc::of_tree(part.id(), sent));
    }
    text_of(part).map(|(text, md)| Doc::new(part.id(), text, md))
}

impl ChatRow {
    pub(super) fn first_event(&self) -> Option<u64> {
        self.message.from_event
    }

    pub(super) fn opens_turn(&self) -> bool {
        self.message.role == ChatRole::User
    }

    pub(super) fn new(message: ChatMessage) -> ChatRow {
        ChatRow {
            message,
            docs: std::cell::OnceCell::new(),
            restored: Vec::new(),
            left_out_shown: std::cell::Cell::new(false),
            leaving: Vec::new(),
            folds: None,
        }
    }

    fn build_docs(&self) -> Vec<Doc> {
        let parts = self.message.parts.iter().filter_map(doc_of);
        let letters = self
            .message
            .letters
            .iter()
            .enumerate()
            .filter(|(_, letter)| letter.kind != LetterKind::Answer);
        let questions = self
            .message
            .letters
            .iter()
            .enumerate()
            .filter(|(_, letter)| letter.kind == LetterKind::Answer && !letter.question.is_empty())
            .map(|(ix, letter)| match &letter.question_tree {
                Some(tree) => Doc::of_tree(&question_doc(ix), tree),
                None => Doc::from_markdown(&question_doc(ix), &letter.question),
            });
        let bodies = self
            .message
            .letters
            .iter()
            .enumerate()
            .filter_map(|(ix, letter)| {
                let request = letter.trigger.as_ref()?.request.as_ref()?;
                Some(Doc::new(
                    &request_doc(ix),
                    &request.body,
                    Some(request.body_tree.as_ref()?),
                ))
            });
        parts
            .chain(
                letters.map(|(ix, letter)| {
                    Doc::new(&letter_doc(ix), &letter.text, letter.tree.as_ref())
                }),
            )
            .chain(questions)
            .chain(bodies)
            .collect()
    }

    fn docs_slice(&self) -> &[Doc] {
        self.docs.get_or_init(|| self.build_docs()).as_slice()
    }

    pub(super) fn doc(&self, part: &str) -> Option<&Doc> {
        self.docs_slice().iter().find(|doc| doc.part == part)
    }

    pub(super) fn shown_doc(&self, part: &str) -> Option<&Doc> {
        match self.left_out_shown.get() {
            true => self.restored(part).or_else(|| self.doc(part)),
            false => self.doc(part),
        }
    }

    pub(super) fn restored(&self, part: &str) -> Option<&Doc> {
        self.restored.iter().find(|doc| doc.part == part)
    }

    pub(super) fn set_restored(&mut self, parts: &[RestoredPart]) {
        self.restored = parts
            .iter()
            .map(|part| Doc::of_tree(&part.part, &part.md))
            .collect();
    }

    pub(super) fn put_part(&mut self, mut part: ChatPart) {
        if let Some(docs) = self.docs.get_mut() {
            if let Some(doc) = doc_of(&part) {
                match docs.iter_mut().find(|held| held.part == doc.part) {
                    Some(held) => *held = doc,
                    None => docs.push(doc),
                }
            }
        }
        self.sent_folds();
        match self
            .message
            .parts
            .iter_mut()
            .find(|held| held.id() == part.id())
        {
            Some(held) => {
                self.leaving.retain(|left| left != part.id());
                if keeps_card(held, &mut part) {
                    self.leaving.push(part.id().to_owned());
                }
                *held = part;
            }
            None => self.message.parts.push(part),
        }
        self.keep_folds();
    }

    pub(super) fn write(&mut self, part: &str, more: &str, md: Option<&Value>) {
        let has_target = self.message.parts.iter().any(|held| {
            held.id() == part && matches!(held, ChatPart::Text { .. } | ChatPart::Thought { .. })
        });
        if !has_target {
            return;
        }
        // Build initial markdown from arrival state before applying the first incremental patch.
        if self.docs.get().is_none() {
            let _ = self.docs_slice();
        }
        let Some(ChatPart::Text { text, .. } | ChatPart::Thought { text, .. }) =
            self.message.parts.iter_mut().find(|held| held.id() == part)
        else {
            return;
        };
        text.push_str(more);
        if let Some(doc) = self
            .docs
            .get_mut()
            .and_then(|docs| docs.iter_mut().find(|doc| doc.part == part))
        {
            doc.units += more.encode_utf16().count();
            if let Some(md) = md {
                doc.markdown.write(md, doc.units);
            }
        }
    }

    fn keep_leaving(&mut self, was: Vec<ChatPart>) {
        self.leaving.clear();
        let mut before: Option<String> = None;
        for mut part in was {
            let id = part.id().to_owned();
            let parts = &mut self.message.parts;
            match parts.iter_mut().find(|held| held.id() == id) {
                Some(held) => {
                    if keeps_card(&mut part, held) {
                        self.leaving.push(id.clone());
                    }
                }
                None => {
                    let at = (before.as_ref())
                        .and_then(|before| parts.iter().position(|held| held.id() == before));
                    parts.insert(at.map_or(0, |at| at + 1), part);
                    self.leaving.push(id.clone());
                }
            }
            before = Some(id);
        }
    }

    fn sent_folds(&mut self) {
        if let Some(folds) = self.folds.take() {
            self.message.fold = folds.work;
            self.message.team = folds.team;
        }
    }

    fn keep_folds(&mut self) {
        if self.leaving.is_empty() {
            return;
        }
        let ChatMessage {
            parts, fold, team, ..
        } = &mut self.message;
        self.folds = Some(Folds {
            work: fold.clone(),
            team: team.clone(),
        });
        let leaves = |part: &ChatPart| self.leaving.iter().any(|left| left == part.id());
        let sent: Vec<u64> = (0..)
            .zip(&*parts)
            .filter(|(_, part)| !leaves(part) || matches!(part, ChatPart::Tool { .. }))
            .map(|(at, _)| at)
            .collect();
        let place = |at: u64| {
            let held = usize::try_from(at).ok().and_then(|at| sent.get(at));
            held.copied().unwrap_or(parts.len() as u64)
        };
        let in_view = |shown: &[u64]| -> Vec<u64> {
            let shown: Vec<u64> = shown.iter().map(|at| place(*at)).collect();
            (0..)
                .zip(&*parts)
                .filter(|(at, part)| shown.contains(at) || leaves(part))
                .map(|(at, _)| at)
                .collect()
        };
        if let Some(fold) = fold {
            fold.from = place(fold.from);
            fold.shown = in_view(&fold.shown);
        }
        if let Some(team) = team {
            team.shown = in_view(&team.shown);
        }
    }

    pub(super) fn set(&mut self, fields: changes::Fields<ChatMessage>, docs: bool) {
        self.sent_folds();
        let was = docs.then(|| self.message.parts.clone());
        let had_left_out = self.message.left_out.clone();
        for field in fields {
            field(&mut self.message);
        }
        if let Some(was) = was {
            self.keep_leaving(was);
        }
        self.keep_folds();
        // Part trees only reflect arrival state; incremental patches live in docs, so rebuild only when parts change.
        if docs {
            self.docs = std::cell::OnceCell::new();
        }
        if docs || self.message.left_out != had_left_out {
            self.restored.clear();
        }
    }

    fn doc_parts(&self) -> impl Iterator<Item = &str> {
        let parts = match self.message.letters.is_empty() {
            true => self.message.parts.as_slice(),
            false => &[],
        };
        parts.iter().filter(|part| has_doc(part)).map(ChatPart::id)
    }
}

impl Row for ChatRow {
    fn id(&self) -> &str {
        &self.message.id
    }

    fn docs(&self) -> Vec<&Markdown> {
        if !self.message.letters.is_empty() {
            return (0..self.message.letters.len())
                .filter_map(|ix| {
                    self.doc(&letter_doc(ix))
                        .or_else(|| self.doc(&question_doc(ix)))
                })
                .map(|doc| &doc.markdown)
                .collect();
        }
        self.message
            .parts
            .iter()
            .filter_map(|part| self.shown_doc(part.id()))
            .map(|doc| &doc.markdown)
            .collect()
    }

    fn findable(&self, doc: usize) -> bool {
        self.message.letters.is_empty()
            && self
                .message
                .parts
                .iter()
                .filter(|part| has_doc(part))
                .nth(doc)
                .is_some_and(|part| matches!(part, ChatPart::Text { .. }))
    }

    fn doc_name(&self, doc: usize) -> Option<&str> {
        self.doc_parts().nth(doc)
    }

    fn doc_named(&self, name: &str) -> Option<usize> {
        self.doc_parts().position(|part| part == name)
    }

    fn letting_go(&self) -> bool {
        !self.leaving.is_empty()
    }

    fn let_go(&mut self) {
        self.sent_folds();
        let leaving = std::mem::take(&mut self.leaving);
        self.message.parts.retain_mut(|part| {
            if !leaving.iter().any(|left| left == part.id()) {
                return true;
            }
            match part {
                ChatPart::Tool { page, .. } => {
                    *page = None;
                    true
                }
                _ => false,
            }
        });
        self.docs = std::cell::OnceCell::new();
    }
}

fn keeps_card(held: &mut ChatPart, part: &mut ChatPart) -> bool {
    let (ChatPart::Tool { page: held, .. }, ChatPart::Tool { page, .. }) = (held, part) else {
        return false;
    };
    let leaves = held.is_some() && page.is_none();
    if leaves {
        *page = held.take();
    }
    leaves
}

pub(super) fn letter_doc(ix: usize) -> String {
    format!("letter-{ix}")
}

pub(super) fn question_doc(ix: usize) -> String {
    format!("letter-{ix}-question")
}

pub(super) fn request_doc(ix: usize) -> String {
    format!("letter-{ix}-request")
}
