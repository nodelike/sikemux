//! How Rundeck's names read: folders from a job's group.

/// A job's group as its folders, top first, without empty ones.
pub fn group_segments(group: Option<&str>) -> Vec<&str> {
    group
        .unwrap_or_default()
        .split('/')
        .map(str::trim)
        .filter(|segment| !segment.is_empty())
        .collect()
}
