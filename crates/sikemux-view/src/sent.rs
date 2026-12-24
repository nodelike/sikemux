use std::ops::Range;

use crate::chat::{
    reply_openings, reply_written, tracked_title, SentChip, SentChipKind, SentContext, SentSpan,
    TrackedKind, AGENT_URI, EARLIER_URI, SKILL_URI, TERMINAL_URI, WOKEN_URI,
};

const IMAGE_EXTENSIONS: [&str; 13] = [
    "png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "ico", "avif", "tif", "tiff", "heic", "heif",
];

fn is_image_path(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, extension)| {
        IMAGE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
    })
}

/// An explicit UTF-8 byte range in a sent message bound to a carried mention URI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentSpanAnchor {
    pub start: usize,
    pub end: usize,
    pub uri: String,
}

#[derive(Default)]
pub struct SentNames<'a> {
    pub attachments: &'a [String],
    pub folders: &'a [String],
    pub context: &'a [SentContext],
    pub agents: &'a [(String, String)],
    pub commands: &'a [String],
    pub anchors: &'a [SentSpanAnchor],
}

/// Whether `text[start..end]` sits on clean mention/token boundaries (not embedded inside
/// an email, identifier, domain, or path segment), while allowing surrounding punctuation.
pub fn is_token_boundary(text: &str, start: usize, end: usize) -> bool {
    is_token_boundary_with(text, start, end, false)
}

fn is_token_boundary_with(
    text: &str,
    start: usize,
    end: usize,
    slash_follows_mention: bool,
) -> bool {
    if start >= end {
        return false;
    }
    let Some((before, rest)) = text.split_at_checked(start) else {
        return false;
    };
    let Some((written, after)) = rest.split_at_checked(end - start) else {
        return false;
    };
    let bare_mention = written.starts_with('@');
    let left_ok = match before.chars().next_back() {
        None => true,
        Some('/') => bare_mention && (slash_follows_mention || mention_before_slash(before)),
        Some(ch @ ('_' | '-')) => before
            .get(..before.len() - ch.len_utf8())
            .and_then(|head| head.chars().next_back())
            .is_none_or(|prev| !prev.is_alphanumeric()),
        Some(ch) => !ch.is_alphanumeric(),
    };
    if !left_ok {
        return false;
    }
    match after.chars().next() {
        None => true,
        Some('/') => bare_mention && after.get(1..).is_some_and(|rest| rest.starts_with('@')),
        Some(ch @ ('_' | '-' | '.')) => after
            .get(ch.len_utf8()..)
            .and_then(|tail| tail.chars().next())
            .is_none_or(|next| !next.is_alphanumeric()),
        Some(ch) => !ch.is_alphanumeric(),
    }
}

/// Whether `text`, which ends on `/`, closes a run of mentions such as `@Azuma/@Sweyn/`.
fn mention_before_slash(text: &str) -> bool {
    let word = text.rsplit(char::is_whitespace).next().unwrap_or(text);
    word.trim_start_matches(|letter: char| !letter.is_alphanumeric() && letter != '@')
        .starts_with('@')
}

/// Whether `text` contains at least one occurrence of `written` on clean token boundaries.
pub fn contains_token(text: &str, written: &str) -> bool {
    if written.is_empty() {
        return false;
    }
    let mut cursor = 0;
    while let Some(offset) = text.get(cursor..).and_then(|rest| rest.find(written)) {
        let start = cursor + offset;
        let end = start + written.len();
        if is_token_boundary(text, start, end) {
            return true;
        }
        let Some(ch) = text.get(start..).and_then(|rest| rest.chars().next()) else {
            break;
        };
        cursor = start + ch.len_utf8();
    }
    false
}

/// All non-overlapping occurrences of `written` in `text` that sit on clean token boundaries.
pub fn find_token_ranges(text: &str, written: &str) -> Vec<Range<usize>> {
    if written.is_empty() {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let mut cursor = 0;
    while let Some(offset) = text.get(cursor..).and_then(|rest| rest.find(written)) {
        let start = cursor + offset;
        let end = start + written.len();
        if is_token_boundary(text, start, end) {
            ranges.push(start..end);
            cursor = end;
        } else if let Some(ch) = text.get(start..).and_then(|rest| rest.chars().next()) {
            cursor = start + ch.len_utf8();
        } else {
            break;
        }
    }
    ranges
}

fn needs_boundary(kind: SentChipKind) -> bool {
    !matches!(kind, SentChipKind::Image | SentChipKind::Reply)
}

/// Extracts the full `@Display Name` written in chat from an agent or woken-chat title without
/// truncating multi-word names at whitespace.
fn agent_written(title: &str) -> Option<&str> {
    let trimmed = title.trim();
    if !trimmed.starts_with('@') {
        return None;
    }
    let written = trimmed
        .split(" · ")
        .next()
        .and_then(|head| head.split(" is another agent ").next())
        .and_then(|head| head.split(" is an agent ").next())
        .map(str::trim_end)
        .unwrap_or_default();
    (written.len() > 1).then_some(written)
}

fn chip_for_anchor(
    anchor: &SentSpanAnchor,
    slice: &str,
    names: &SentNames<'_>,
) -> Option<SentChip> {
    let make = |kind, label: &str, carried: Option<&str>| SentChip {
        kind,
        label: label.to_owned(),
        carried: carried.map(str::to_owned),
    };
    if let Some(item) = names.context.iter().find(|item| item.uri == anchor.uri) {
        if item.uri.starts_with(AGENT_URI) || item.uri.starts_with(WOKEN_URI) {
            return Some(make(SentChipKind::Agent, slice, Some(&item.uri)));
        }
        if item.uri.starts_with(EARLIER_URI) {
            return Some(make(SentChipKind::Chat, slice, Some(&item.uri)));
        }
        if item.uri.starts_with(SKILL_URI) {
            return Some(make(SentChipKind::Skill, slice, Some(&item.uri)));
        }
        if item.quote.is_some() {
            let label = slice.trim_matches(['“', '”']);
            return Some(make(SentChipKind::Reply, label, Some(&item.uri)));
        }
        if let Some(tracked) = &item.tracked {
            let kind = match tracked.kind {
                TrackedKind::Pull => SentChipKind::Pull,
                TrackedKind::Issue => SentChipKind::Issue,
            };
            let label = format!(
                "#{} {}",
                tracked.number,
                tracked_title(&item.title, &tracked.number)
            );
            return Some(make(kind, &label, Some(&item.uri)));
        }
    }
    if let Some((index, path)) = names
        .attachments
        .iter()
        .enumerate()
        .find(|(_, path)| path.as_str() == anchor.uri)
    {
        if is_image_path(path) {
            let label = format!("Image #{}", index + 1);
            return Some(make(SentChipKind::Image, &label, Some(path)));
        }
        let kind = match names.folders.contains(path) {
            true => SentChipKind::Folder,
            false => SentChipKind::File,
        };
        return Some(make(kind, slice, Some(path)));
    }
    if let Some(id) = anchor.uri.strip_prefix(AGENT_URI) {
        if names.agents.iter().any(|(_, agent_id)| agent_id == id) {
            return Some(make(SentChipKind::Agent, slice, Some(&anchor.uri)));
        }
    }
    if let Some(command) = anchor.uri.strip_prefix("command:") {
        if names.commands.iter().any(|name| name == command) {
            return Some(make(SentChipKind::Command, slice, None));
        }
    }
    None
}

fn find_next_bounded(
    text: &str,
    from: usize,
    limit: usize,
    written: &str,
    kind: SentChipKind,
    placed: &[(Range<usize>, SentChip)],
) -> Option<usize> {
    if written.is_empty() || from >= limit {
        return None;
    }
    let slice = text.get(from..limit)?;
    let check_boundary = needs_boundary(kind);
    let mut offset = 0;
    while let Some(rel) = slice.get(offset..)?.find(written) {
        let start = from + offset + rel;
        let end = start + written.len();
        if !check_boundary {
            return Some(start);
        }
        let slash_follows_mention = start > 0
            && text.as_bytes().get(start - 1) == Some(&b'/')
            && placed.iter().any(|(range, chip)| {
                matches!(chip.kind, SentChipKind::Agent | SentChipKind::Chat)
                    && range.end + 1 == start
            });
        if is_token_boundary_with(text, start, end, slash_follows_mention) {
            return Some(start);
        }
        let ch = slice.get(offset + rel..)?.chars().next()?;
        offset += rel + ch.len_utf8();
    }
    None
}

pub fn sent_spans(text: &str, names: SentNames<'_>) -> Vec<SentSpan> {
    let mut placed: Vec<(Range<usize>, SentChip)> = Vec::new();
    if !names.anchors.is_empty() {
        let mut order: Vec<&SentSpanAnchor> = names.anchors.iter().collect();
        order.sort_by_key(|anchor| (anchor.start, std::cmp::Reverse(anchor.end)));
        for anchor in order {
            if anchor.start >= anchor.end || anchor.end > text.len() {
                continue;
            }
            let Some(slice) = text.get(anchor.start..anchor.end) else {
                continue;
            };
            let range = anchor.start..anchor.end;
            if placed
                .iter()
                .any(|(held, _)| held.start < range.end && range.start < held.end)
            {
                continue;
            }
            if let Some(chip) = chip_for_anchor(anchor, slice, &names) {
                placed.push((range, chip));
            }
        }
    }

    let found = sent_chips(text, &names);
    if !found.is_empty() {
        placed.sort_by_key(|(range, _)| range.start);
        let mut gaps: Vec<Range<usize>> = Vec::new();
        let mut gap_start = 0;
        for (range, _) in &placed {
            if gap_start < range.start {
                gaps.push(gap_start..range.start);
            }
            gap_start = range.end;
        }
        if gap_start < text.len() {
            gaps.push(gap_start..text.len());
        }

        for gap in gaps {
            let mut cursor = gap.start;
            while cursor < gap.end {
                let next = (found.iter())
                    .filter_map(|(written, chip)| {
                        let at =
                            find_next_bounded(text, cursor, gap.end, written, chip.kind, &placed)?;
                        Some((at, written, chip))
                    })
                    .min_by_key(|(at, written, _)| (*at, std::cmp::Reverse(written.len())));
                let Some((at, written, chip)) = next else {
                    break;
                };
                let end = at + written.len();
                placed.push((at..end, chip.clone()));
                cursor = end;
            }
        }
    }

    if placed.is_empty() {
        return Vec::new();
    }
    placed.sort_by_key(|(range, _)| range.start);

    let mut spans = Vec::with_capacity(placed.len() * 2 + 1);
    let mut cursor = 0;
    for (range, chip) in placed {
        if let Some(before) = text.get(cursor..range.start).filter(|s| !s.is_empty()) {
            spans.push(SentSpan {
                text: before.to_owned(),
                chip: None,
            });
        }
        if let Some(written) = text.get(range.clone()) {
            spans.push(SentSpan {
                text: written.to_owned(),
                chip: Some(chip),
            });
        }
        cursor = range.end;
    }
    if let Some(after) = text.get(cursor..).filter(|s| !s.is_empty()) {
        spans.push(SentSpan {
            text: after.to_owned(),
            chip: None,
        });
    }
    spans
}

fn sent_chips(text: &str, names: &SentNames<'_>) -> Vec<(String, SentChip)> {
    let chip = |kind, label: &str, carried: Option<&str>| SentChip {
        kind,
        label: label.to_owned(),
        carried: carried.map(str::to_owned),
    };
    let mut found: Vec<(String, SentChip)> = Vec::new();
    // Explicit carried context goes before ambient agents so colliding worker names cannot shadow it.
    for item in names.context {
        if item.uri.starts_with(AGENT_URI) || item.uri.starts_with(WOKEN_URI) {
            if let Some(written) = agent_written(&item.title) {
                let agent = chip(SentChipKind::Agent, written, Some(&item.uri));
                found.push((written.to_owned(), agent));
            }
        } else if item.uri.starts_with(EARLIER_URI)
            && item.title.starts_with('@')
            && item.title.len() > 1
        {
            let earlier = chip(SentChipKind::Chat, &item.title, Some(&item.uri));
            found.push((item.title.clone(), earlier));
        } else if item.uri.starts_with(TERMINAL_URI) && item.title.starts_with('@') {
            let terminal = chip(SentChipKind::Other, &item.title, Some(&item.uri));
            found.push((item.title.clone(), terminal));
        } else if let Some(name) = item.uri.strip_prefix(SKILL_URI) {
            let written = format!("${name}");
            let skill = chip(SentChipKind::Skill, &written, Some(&item.uri));
            found.push((written, skill));
        } else if let Some(quote) = &item.quote {
            let opening = reply_openings(&item.uri, quote)
                .into_iter()
                .rev()
                .find(|opening| text.contains(&reply_written(opening)));
            if let Some(opening) = opening {
                let reply = chip(SentChipKind::Reply, &opening, Some(&item.uri));
                found.push((reply_written(&opening), reply));
            }
        } else if let Some(tracked) = &item.tracked {
            let (sign, kind) = match tracked.kind {
                TrackedKind::Pull => ('!', SentChipKind::Pull),
                TrackedKind::Issue => ('#', SentChipKind::Issue),
            };
            let number = &tracked.number;
            let label = format!("#{number} {}", tracked_title(&item.title, number));
            let named = chip(kind, &label, Some(&item.uri));
            found.push((format!("{sign}{number}"), named));
        }
    }
    for (index, path) in names.attachments.iter().enumerate() {
        if is_image_path(path) {
            let number = index + 1;
            let label = format!("Image #{number}");
            let tag = format!("[Image #{number}]");
            if text.contains(&tag) {
                found.push((tag, chip(SentChipKind::Image, &label, Some(path))));
                continue;
            }
        }
        let parts: Vec<&str> = path
            .split(['/', '\\'])
            .filter(|part| !part.is_empty())
            .collect();
        let tag = (0..parts.len())
            .filter_map(|from| parts.get(from..))
            .map(|tail| format!("+{}", tail.join("/")))
            .find(|tag| text.contains(tag.as_str()));
        if let Some(tag) = tag {
            let kind = match names.folders.contains(path) {
                true => SentChipKind::Folder,
                false => SentChipKind::File,
            };
            let file = chip(kind, &tag, Some(path));
            found.push((tag, file));
        }
    }
    for name in names.commands {
        let written = format!("/{name}");
        let command = chip(SentChipKind::Command, &written, None);
        found.push((written, command));
    }
    for (name, id) in names.agents {
        let written = format!("@{name}");
        let carried = format!("{AGENT_URI}{id}");
        let agent = chip(SentChipKind::Agent, &written, Some(&carried));
        found.push((written, agent));
    }
    found.retain(|(written, _)| text.contains(written.as_str()));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{is_media_reply_uri, media_reply_quote, REPLY_URI};

    fn chip_texts(spans: &[SentSpan]) -> Vec<(&str, Option<&str>)> {
        spans
            .iter()
            .map(|span| {
                (
                    span.text.as_str(),
                    span.chip.as_ref().and_then(|c| c.carried.as_deref()),
                )
            })
            .collect()
    }

    #[test]
    fn preserves_multi_word_agent_names_without_whitespace_truncation() {
        let context = [
            SentContext::new(format!("{AGENT_URI}chief-1"), "@Chief on throne".to_owned()),
            SentContext::new(
                format!("{WOKEN_URI}eng-2"),
                "@Platform Eng · Release checklist".to_owned(),
            ),
            SentContext::new(
                format!("{AGENT_URI}priya-3"),
                "@Priya Nair is another agent in this project, not the person.".to_owned(),
            ),
        ];
        let text = "Ask @Chief on throne, (@Platform Eng), and @Priya Nair's review.";
        let spans = sent_spans(
            text,
            SentNames {
                context: &context,
                ..Default::default()
            },
        );
        assert_eq!(
            chip_texts(&spans),
            vec![
                ("Ask ", None),
                ("@Chief on throne", Some("sikemux://agent/chief-1")),
                (", (", None),
                ("@Platform Eng", Some("sikemux://woken/eng-2")),
                ("), and ", None),
                ("@Priya Nair", Some("sikemux://agent/priya-3")),
                ("'s review.", None),
            ]
        );
    }

    #[test]
    fn rejects_embedded_emails_prefixes_and_identifier_collisions() {
        let agents = [
            ("Robin".to_owned(), "nature-robin".to_owned()),
            ("Platform Eng".to_owned(), "agent-eng".to_owned()),
        ];
        let text = "email@Robin.com @Robin.com @Robinson @Robin2 @Robin_2 @Robin-bot user_@Robin foo-@Robin @Robin/pkg node_modules/@Robin @Platform Engineer";
        let spans = sent_spans(
            text,
            SentNames {
                agents: &agents,
                ..Default::default()
            },
        );
        assert!(spans.is_empty(), "expected no false matches, got {spans:?}");
    }

    #[test]
    fn explicit_context_and_anchors_beat_colliding_ambient_workers() {
        let agents = [
            ("Robin".to_owned(), "nature-robin".to_owned()),
            ("Chief".to_owned(), "short-chief".to_owned()),
        ];
        let context = [
            SentContext::new(format!("{AGENT_URI}explicit-robin"), "@Robin".to_owned()),
            SentContext::new(
                format!("{AGENT_URI}full-chief"),
                "@Chief on throne".to_owned(),
            ),
        ];
        let text = "Ping @Robin and @Chief on throne.";
        let spans = sent_spans(
            text,
            SentNames {
                context: &context,
                agents: &agents,
                ..Default::default()
            },
        );
        assert_eq!(
            chip_texts(&spans),
            vec![
                ("Ping ", None),
                ("@Robin", Some("sikemux://agent/explicit-robin")),
                (" and ", None),
                ("@Chief on throne", Some("sikemux://agent/full-chief")),
                (".", None),
            ]
        );

        let anchor_text = "Compare @Robin vs @Robin!";
        let anchors = [SentSpanAnchor {
            start: 8,
            end: 14,
            uri: format!("{AGENT_URI}explicit-robin"),
        }];
        let anchored = sent_spans(
            anchor_text,
            SentNames {
                context: &[SentContext::new(
                    format!("{AGENT_URI}explicit-robin"),
                    "@Robin".to_owned(),
                )],
                agents: &[("Robin".to_owned(), "nature-robin".to_owned())],
                anchors: &anchors,
                ..Default::default()
            },
        );
        assert_eq!(
            chip_texts(&anchored),
            vec![
                ("Compare ", None),
                ("@Robin", Some("sikemux://agent/explicit-robin")),
                (" vs ", None),
                ("@Robin", Some("sikemux://agent/explicit-robin")),
                ("!", None),
            ]
        );
    }

    #[test]
    fn handles_trailing_punctuation_italics_and_chained_multi_word_mentions() {
        let agents = [
            ("Chief on throne".to_owned(), "a1".to_owned()),
            ("Robin".to_owned(), "a2".to_owned()),
        ];
        let text = "Check _@Chief on throne_ and @Chief on throne/@Robin! Also @Robin...";
        let spans = sent_spans(
            text,
            SentNames {
                agents: &agents,
                ..Default::default()
            },
        );
        assert_eq!(
            chip_texts(&spans),
            vec![
                ("Check _", None),
                ("@Chief on throne", Some("sikemux://agent/a1")),
                ("_ and ", None),
                ("@Chief on throne", Some("sikemux://agent/a1")),
                ("/", None),
                ("@Robin", Some("sikemux://agent/a2")),
                ("! Also ", None),
                ("@Robin", Some("sikemux://agent/a2")),
                ("...", None),
            ]
        );
    }

    #[test]
    fn inline_media_reply_chip_uses_summary_line_and_ignores_metadata() {
        let uri = format!("{REPLY_URI}msg-1#media:part-1:img.b0.0");
        assert!(is_media_reply_uri(&uri));
        assert!(!is_media_reply_uri(&format!("{REPLY_URI}msg-1#part-1.0")));
        assert!(!is_media_reply_uri(&format!("{REPLY_URI}msg-1")));

        let quote = media_reply_quote(
            "Image: Hero layout",
            &[
                ("Caption", "Hero layout"),
                ("Source", "/abs/shots/hero.png"),
            ],
        );
        let openings = reply_openings(&uri, &quote);
        assert_eq!(openings[0], "Image: Hero layout");
        assert!(!openings[0].contains("Source:"));

        // Simulate core enrichment appending a resolved local file path after the user sent the message.
        let enriched = format!("{quote}\nFile: /abs/shots/hero.png");
        let ctx = SentContext::new(uri.clone(), "Inline media".into()).with_text(&enriched);
        let text = format!("{} tighten the left padding", reply_written(&openings[0]));
        let spans = sent_spans(
            &text,
            SentNames {
                context: &[ctx],
                ..SentNames::default()
            },
        );
        assert_eq!(spans.len(), 2);
        let chip = spans[0].chip.as_ref().expect("media reply chip");
        assert_eq!(chip.kind, SentChipKind::Reply);
        assert_eq!(chip.label, "Image: Hero layout");
        assert_eq!(chip.carried.as_deref(), Some(uri.as_str()));
        assert_eq!(spans[1].text, " tighten the left padding");
    }
}
