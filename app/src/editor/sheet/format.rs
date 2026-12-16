//! A workbook's number formats, enough of them to draw a cell as its sheet means it:
//! thousands, decimals, per cent, signs of money, brackets around what is owed, and dates.

use std::fmt::Write as _;

use chrono::{Datelike as _, NaiveDateTime, Timelike as _};

enum Piece {
    Text(String),
    /// The digits, as the format's `#,##0.00` lays them out.
    Digits(String),
    Date(DatePart),
}

#[derive(Clone, Copy, PartialEq)]
enum DatePart {
    Year(usize),
    /// A run of `m`, which is a month, or minutes beside hours or seconds.
    Month(usize),
    Minute(usize),
    Day(usize),
    Hour(usize),
    Second(usize),
    /// Morning or afternoon, in so many letters.
    Half(usize),
}

/// Writes `value` as the format `code` lays it out, and says whether it could: a format of
/// none, of fractions, of powers of ten or of dates is left to the caller.
pub(super) fn number(out: &mut String, value: f64, code: &str) -> bool {
    let sections = sections(code);
    let (section, signed) = match sections.as_slice() {
        [_, _, zero, ..] if value == 0. => (*zero, false),
        [_, negative, ..] if value < 0. => (*negative, false),
        [first, ..] => (*first, true),
        [] => return false,
    };
    let Some(pieces) = pieces(section) else {
        return false;
    };
    let mut digits = pieces.iter().filter_map(|piece| match piece {
        Piece::Digits(layout) => Some(layout.as_str()),
        _ => None,
    });
    let (Some(layout), None) = (digits.next(), digits.next()) else {
        return false;
    };
    if pieces.iter().any(|piece| matches!(piece, Piece::Date(_))) {
        return false;
    }
    let per_cent = pieces
        .iter()
        .filter(|piece| matches!(piece, Piece::Text(text) if text == "%"))
        .count();
    let shown = laid_out(value.abs() * 100f64.powi(per_cent as i32), layout);
    let start = out.len();
    if signed && value < 0. && shown.bytes().any(|digit| (b'1'..=b'9').contains(&digit)) {
        out.push('-');
    }
    for piece in &pieces {
        match piece {
            Piece::Text(text) => out.push_str(text),
            Piece::Digits(_) => out.push_str(&shown),
            Piece::Date(_) => {}
        }
    }
    let kept = out.get(start..).unwrap_or_default().trim().to_owned();
    out.truncate(start);
    out.push_str(&kept);
    true
}

/// Writes the date as the format `code` lays it out, and says whether the format is one of
/// dates.
pub(super) fn date(out: &mut String, at: NaiveDateTime, code: &str) -> bool {
    let Some(section) = sections(code).first().copied() else {
        return false;
    };
    let Some(pieces) = pieces(section) else {
        return false;
    };
    if !pieces.iter().any(|piece| matches!(piece, Piece::Date(_))) {
        return false;
    }
    let halves = pieces
        .iter()
        .any(|piece| matches!(piece, Piece::Date(DatePart::Half(_))));
    for piece in &pieces {
        let _ = match piece {
            Piece::Text(text) => write!(out, "{text}"),
            Piece::Digits(_) => Ok(()),
            Piece::Date(DatePart::Year(1..=2)) => write!(out, "{:02}", at.year() % 100),
            Piece::Date(DatePart::Year(_)) => write!(out, "{}", at.year()),
            Piece::Date(DatePart::Month(1)) => write!(out, "{}", at.month()),
            Piece::Date(DatePart::Month(2)) => write!(out, "{:02}", at.month()),
            Piece::Date(DatePart::Month(3)) => write!(out, "{}", at.format("%b")),
            Piece::Date(DatePart::Month(5)) => {
                write!(out, "{:.1}", at.format("%B").to_string())
            }
            Piece::Date(DatePart::Month(_)) => write!(out, "{}", at.format("%B")),
            Piece::Date(DatePart::Day(1)) => write!(out, "{}", at.day()),
            Piece::Date(DatePart::Day(2)) => write!(out, "{:02}", at.day()),
            Piece::Date(DatePart::Day(3)) => write!(out, "{}", at.format("%a")),
            Piece::Date(DatePart::Day(_)) => write!(out, "{}", at.format("%A")),
            Piece::Date(DatePart::Hour(width)) => {
                let hour = match halves {
                    true => (at.hour() + 11) % 12 + 1,
                    false => at.hour(),
                };
                write!(out, "{hour:0width$}", width = (*width).min(2))
            }
            Piece::Date(DatePart::Minute(width)) => {
                write!(out, "{:0width$}", at.minute(), width = (*width).min(2))
            }
            Piece::Date(DatePart::Second(width)) => {
                write!(out, "{:0width$}", at.second(), width = (*width).min(2))
            }
            Piece::Date(DatePart::Half(letters)) => {
                let half = if at.hour() < 12 { "AM" } else { "PM" };
                write!(out, "{}", half.get(..*letters).unwrap_or(half))
            }
        };
    }
    true
}

/// The format's parts for more than nothing, less than nothing, nothing, and text.
fn sections(code: &str) -> Vec<&str> {
    let (mut sections, mut start) = (Vec::new(), 0);
    let (mut quoted, mut bracketed) = (false, false);
    for (at, character) in code.char_indices() {
        match character {
            '"' if !bracketed => quoted = !quoted,
            '[' if !quoted => bracketed = true,
            ']' if !quoted => bracketed = false,
            ';' if !quoted && !bracketed => {
                sections.push(code.get(start..at).unwrap_or_default());
                start = at + 1;
            }
            _ => {}
        }
    }
    sections.push(code.get(start..).unwrap_or_default());
    sections
}

/// One part of a format as what it writes in order; none for a format this does not draw.
fn pieces(section: &str) -> Option<Vec<Piece>> {
    if section.trim().eq_ignore_ascii_case("general") || section.contains('@') {
        return None;
    }
    let mut pieces: Vec<Piece> = Vec::new();
    let mut rest = section.chars().peekable();
    while let Some(character) = rest.next() {
        match character {
            '"' => {
                let quoted: String = rest.by_ref().take_while(|next| *next != '"').collect();
                text(&mut pieces, &quoted);
            }
            '\\' => {
                if let Some(next) = rest.next() {
                    text(&mut pieces, next.encode_utf8(&mut [0; 4]));
                }
            }
            '_' => {
                rest.next();
                text(&mut pieces, " ");
            }
            '*' => {
                rest.next();
            }
            '[' => {
                let inside: String = rest.by_ref().take_while(|next| *next != ']').collect();
                if let Some(money) = inside.strip_prefix('$') {
                    text(&mut pieces, money.split('-').next().unwrap_or_default());
                } else if inside.eq_ignore_ascii_case("h")
                    || inside.eq_ignore_ascii_case("m")
                    || inside.eq_ignore_ascii_case("s")
                {
                    return None;
                }
            }
            '0' | '#' | '?' | '.' | ',' => {
                let mut layout = String::from(character);
                while let Some(next) =
                    rest.next_if(|next| matches!(next, '0' | '#' | '?' | '.' | ','))
                {
                    layout.push(next);
                }
                pieces.push(Piece::Digits(layout));
            }
            'E' | 'e' if matches!(rest.peek(), Some('+' | '-')) => return None,
            '/' if pieces.iter().any(|piece| matches!(piece, Piece::Digits(_))) => return None,
            'A' | 'a' if matches!(rest.peek(), Some('M' | 'm' | '/')) => {
                let mut letters = 1;
                while rest
                    .next_if(|next| matches!(next, 'A' | 'a' | 'M' | 'm' | 'P' | 'p' | '/'))
                    .is_some()
                {
                    letters += 1;
                }
                pieces.push(Piece::Date(DatePart::Half(if letters >= 5 {
                    2
                } else {
                    1
                })));
            }
            'y' | 'Y' | 'm' | 'M' | 'd' | 'D' | 'h' | 'H' | 's' | 'S' => {
                let letter = character.to_ascii_lowercase();
                let mut run = 1;
                while rest
                    .next_if(|next| next.to_ascii_lowercase() == letter)
                    .is_some()
                {
                    run += 1;
                }
                pieces.push(Piece::Date(match letter {
                    'y' => DatePart::Year(run),
                    'm' => DatePart::Month(run),
                    'd' => DatePart::Day(run),
                    'h' => DatePart::Hour(run),
                    _ => DatePart::Second(run),
                }));
            }
            '%' => text(&mut pieces, "%"),
            other => text(&mut pieces, other.encode_utf8(&mut [0; 4])),
        }
    }
    minutes(&mut pieces);
    Some(pieces)
}

/// Adds text to write as it is; a per cent sign stays a piece of its own, to be counted.
fn text(pieces: &mut Vec<Piece>, added: &str) {
    match pieces.last_mut() {
        Some(Piece::Text(text)) if text != "%" && added != "%" => text.push_str(added),
        _ => pieces.push(Piece::Text(added.to_owned())),
    }
}

/// Reads a run of `m` as minutes where hours come before it or seconds after it.
fn minutes(pieces: &mut [Piece]) {
    let dates: Vec<usize> = (pieces.iter().enumerate())
        .filter(|(_, piece)| matches!(piece, Piece::Date(_)))
        .map(|(ix, _)| ix)
        .collect();
    let part = |pieces: &[Piece], ix: Option<&usize>| match ix.and_then(|ix| pieces.get(*ix)) {
        Some(Piece::Date(part)) => Some(*part),
        _ => None,
    };
    for (nth, &ix) in dates.iter().enumerate() {
        let Some(DatePart::Month(run)) = part(pieces, Some(&ix)) else {
            continue;
        };
        let before = nth.checked_sub(1).and_then(|before| dates.get(before));
        let after_hours = matches!(part(pieces, before), Some(DatePart::Hour(_)));
        let before_seconds = matches!(part(pieces, dates.get(nth + 1)), Some(DatePart::Second(_)));
        if run <= 2 && (after_hours || before_seconds) {
            if let Some(piece) = pieces.get_mut(ix) {
                *piece = Piece::Date(DatePart::Minute(run));
            }
        }
    }
}

/// The digits of `value`, which is not below nothing, as `layout` asks: so many after the
/// point, commas between thousands, and commas after the last digit each dividing by a
/// thousand.
fn laid_out(value: f64, layout: &str) -> String {
    let kept = layout.trim_end_matches(',');
    let thousands = layout.len() - kept.len();
    let (whole, fraction) = kept.split_once('.').unwrap_or((kept, ""));
    let grouped = whole.contains(',');
    let least_whole = whole.matches('0').count();
    let least = fraction.matches('0').count();
    let most = fraction
        .chars()
        .filter(|character| matches!(character, '0' | '#' | '?'))
        .count();
    let value = value / 1000f64.powi(thousands as i32);
    let written = format!("{value:.most$}");
    let (digits, decimals) = written.split_once('.').unwrap_or((&written, ""));
    let decimals = match decimals.trim_end_matches('0') {
        trimmed if trimmed.len() < least => decimals.get(..least).unwrap_or(decimals),
        trimmed => trimmed,
    };
    let digits = match digits {
        "0" if least_whole == 0 => "",
        digits => digits,
    };
    let mut shown = String::new();
    for _ in digits.len()..least_whole {
        shown.push('0');
    }
    for (ix, digit) in digits.chars().enumerate() {
        if grouped && ix > 0 && (digits.len() - ix) % 3 == 0 {
            shown.push(',');
        }
        shown.push(digit);
    }
    if !decimals.is_empty() {
        shown.push('.');
        shown.push_str(decimals);
    }
    shown
}
