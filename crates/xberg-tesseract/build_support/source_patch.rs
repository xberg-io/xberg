//! Applies a unified diff to an extracted source tree without an external tool, so every build
//! host applies the same bytes and a hunk that no longer matches stops the build.

use std::{fs, path::Path};

struct Hunk<'a> {
    file: &'a str,
    before: String,
    after: String,
}

/// Apply `patch` to the tree at `root`. A hunk that is already applied is left alone, because the
/// extracted tree is reused between builds. Nothing is written unless every hunk of a file applies.
pub(crate) fn apply_patch(root: &Path, patch: &str) -> Result<(), String> {
    let hunks = parse(patch)?;
    let mut files: Vec<(&str, String)> = Vec::new();
    for hunk in &hunks {
        if files.last().is_none_or(|(file, _)| *file != hunk.file) {
            let path = root.join(hunk.file);
            let source =
                fs::read_to_string(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
            files.push((hunk.file, source));
        }
        let (file, source) = files.last_mut().expect("a file was just pushed");
        let found = source.matches(&hunk.before).count();
        if found == 0 && source.matches(&hunk.after).count() == 1 {
            continue;
        }
        if found != 1 {
            return Err(format!(
                "patch does not apply to {file}: {found} matches for the hunk starting {:?}",
                hunk.before.lines().next().unwrap_or_default()
            ));
        }
        *source = source.replacen(&hunk.before, &hunk.after, 1);
    }
    for (file, source) in files {
        let path = root.join(file);
        fs::write(&path, source).map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    }
    Ok(())
}

fn parse(patch: &str) -> Result<Vec<Hunk<'_>>, String> {
    let mut hunks = Vec::new();
    let mut file = None;
    let mut lines = patch.lines();
    while let Some(line) = lines.next() {
        if let Some(path) = line.strip_prefix("+++ b/") {
            file = Some(path);
        } else if let Some(header) = line.strip_prefix("@@ -") {
            let file = file.ok_or("patch hunk before its file header")?;
            let mut ranges = header.split(' ');
            let mut old_lines = range_length(ranges.next(), line)?;
            let mut new_lines = range_length(ranges.next(), line)?;
            let (mut before, mut after) = (String::new(), String::new());
            while old_lines > 0 || new_lines > 0 {
                let body = lines.next().ok_or_else(|| format!("truncated patch hunk {line:?}"))?;
                let (kind, text) = body.split_at_checked(1).unwrap_or((" ", ""));
                if kind != "+" {
                    old_lines = old_lines
                        .checked_sub(1)
                        .ok_or_else(|| format!("overlong patch hunk {line:?}"))?;
                    before.push_str(text);
                    before.push('\n');
                }
                if kind != "-" {
                    new_lines = new_lines
                        .checked_sub(1)
                        .ok_or_else(|| format!("overlong patch hunk {line:?}"))?;
                    after.push_str(text);
                    after.push('\n');
                }
            }
            hunks.push(Hunk { file, before, after });
        }
    }
    if hunks.is_empty() {
        return Err("patch holds no hunk".to_string());
    }
    Ok(hunks)
}

/// The line count of a `-12,7` or `+12` hunk range.
fn range_length(range: Option<&str>, header: &str) -> Result<usize, String> {
    range
        .and_then(|range| range.split_once(',').map_or(Some("1"), |(_, length)| Some(length)))
        .and_then(|length| length.parse().ok())
        .ok_or_else(|| format!("malformed patch hunk header {header:?}"))
}
