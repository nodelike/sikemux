use git2::{DiffFormat, DiffLineType, DiffOptions};

use super::{open_repo, run_blocking};

fn write_diff_to_string(diff: &git2::Diff) -> Result<String, String> {
    let mut out = String::new();
    diff.print(DiffFormat::Patch, |_d, _h, line| {
        match line.origin_value() {
            DiffLineType::Context => out.push(' '),
            DiffLineType::Addition => out.push('+'),
            DiffLineType::Deletion => out.push('-'),
            DiffLineType::Binary => {
                if !out.ends_with('\n') && !out.is_empty() {
                    out.push('\n');
                }
                out.push_str("[binary file changed]\n");
                return true;
            }
            DiffLineType::FileHeader | DiffLineType::HunkHeader => {}
            _ => {}
        }
        out.push_str(std::str::from_utf8(line.content()).unwrap_or(""));
        true
    })
    .map_err(|e| e.message().to_string())?;
    Ok(out)
}

fn git_diff_sync(repo: String, path: String, staged: bool) -> Result<String, String> {
    let r = open_repo(&repo)?;
    let mut opts = DiffOptions::new();
    opts.pathspec(&path)
        .map_err(|e| e.message().to_string())?
        .context_lines(3);

    if staged {
        let head_tree = r.head().ok().and_then(|h| h.peel_to_tree().ok());
        let diff = r
            .diff_tree_to_index(head_tree.as_ref(), None, Some(&mut opts))
            .map_err(|e| e.message().to_string())?;
        return write_diff_to_string(&diff);
    }

    let diff = r
        .diff_index_to_workdir(None, Some(&mut opts))
        .map_err(|e| e.message().to_string())?;
    let s = write_diff_to_string(&diff)?;
    if !s.trim().is_empty() {
        return Ok(s);
    }

    let mut untracked = DiffOptions::new();
    untracked
        .pathspec(&path)
        .map_err(|e| e.message().to_string())?
        .context_lines(3)
        .include_untracked(true)
        .recurse_untracked_dirs(true)
        .show_untracked_content(true)
        .include_ignored(true)
        .recurse_ignored_dirs(true);
    let diff = r
        .diff_index_to_workdir(None, Some(&mut untracked))
        .map_err(|e| e.message().to_string())?;
    write_diff_to_string(&diff)
}

pub async fn git_diff(repo: String, path: String, staged: bool) -> Result<String, String> {
    run_blocking(move || git_diff_sync(repo, path, staged)).await
}
