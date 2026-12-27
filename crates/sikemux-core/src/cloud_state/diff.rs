//! A unified diff with three lines of context, from a tool's before and after texts.

#![expect(
    clippy::indexing_slicing,
    reason = "every index is bounded by the lengths its table or range is built from"
)]

use std::fmt::Write as _;

const CONTEXT: usize = 3;
/// Past this many line pairs the changed middle is written as removed then added.
const MAX_CELLS: usize = 4_000_000;

#[derive(Clone, Copy)]
enum Op<'a> {
    Same(&'a str),
    Del(&'a str),
    Add(&'a str),
}

fn ops<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<Op<'a>> {
    let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (a, b) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    let mut out: Vec<Op> = old[..head].iter().map(|line| Op::Same(line)).collect();
    if a.len().saturating_mul(b.len()) > MAX_CELLS {
        out.extend(a.iter().map(|line| Op::Del(line)));
        out.extend(b.iter().map(|line| Op::Add(line)));
    } else {
        // Longest common subsequence of what is left, filled from the end.
        let width = b.len() + 1;
        let mut lengths = vec![0u32; (a.len() + 1) * width];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                lengths[i * width + j] = if a[i] == b[j] {
                    lengths[(i + 1) * width + j + 1] + 1
                } else {
                    lengths[(i + 1) * width + j].max(lengths[i * width + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                out.push(Op::Same(a[i]));
                i += 1;
                j += 1;
            } else if i < a.len()
                && (j == b.len() || lengths[(i + 1) * width + j] >= lengths[i * width + j + 1])
            {
                out.push(Op::Del(a[i]));
                i += 1;
            } else {
                out.push(Op::Add(b[j]));
                j += 1;
            }
        }
    }
    out.extend(old[old.len() - tail..].iter().map(|line| Op::Same(line)));
    out
}

/// Hunks only, with no file headers. Line numbers count within the two texts given.
pub(super) fn unified(old: &str, new: &str) -> String {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let ops = ops(&old, &new);
    let changed: Vec<usize> = (ops.iter().enumerate())
        .filter(|(_, op)| !matches!(op, Op::Same(_)))
        .map(|(at, _)| at)
        .collect();
    let mut out = String::new();
    let (mut next, mut at, mut old_line, mut new_line) = (0, 0, 1usize, 1usize);
    while next < changed.len() {
        let start = changed[next].saturating_sub(CONTEXT);
        let mut last = changed[next];
        while next + 1 < changed.len() && changed[next + 1] - last <= 2 * CONTEXT + 1 {
            next += 1;
            last = changed[next];
        }
        next += 1;
        let end = (last + CONTEXT + 1).min(ops.len());
        // Every line skipped between hunks is one both texts share.
        old_line += start - at;
        new_line += start - at;
        let hunk = &ops[start..end];
        let dels = hunk.iter().filter(|op| !matches!(op, Op::Add(_))).count();
        let adds = hunk.iter().filter(|op| !matches!(op, Op::Del(_))).count();
        let _ = writeln!(out, "@@ -{old_line},{dels} +{new_line},{adds} @@");
        for op in hunk {
            let _ = match op {
                Op::Same(line) => writeln!(out, " {line}"),
                Op::Del(line) => writeln!(out, "-{line}"),
                Op::Add(line) => writeln!(out, "+{line}"),
            };
        }
        old_line += dels;
        new_line += adds;
        at = end;
    }
    out
}
