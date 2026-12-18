//! The Manage Folders list's rules: the tree rows, what opens at the
//! start, and the subscription queue.

use std::collections::{HashMap, HashSet};

use mailrs_sync::services::imap::FolderSubscription;

/// What a row's check box can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// The person subscribes or not, and can change it.
    Toggle(bool),
    /// A role folder, which shows whatever its subscription.
    AlwaysShown,
    /// A parent that holds no mail, listed for the folders under it.
    None,
}

/// One row of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// The server's name, which SUBSCRIBE takes.
    pub id: String,
    /// The full path, for a screen reader and for a search's results.
    pub path: String,
    /// What the row shows: the last part of the path in the tree, the
    /// whole path in a search, where rows lose their place in the tree.
    pub label: String,
    pub depth: usize,
    pub check: Check,
    /// Other folders sit under it, so it can open and close. Never in a
    /// search, whose rows are flat.
    pub children: bool,
    /// Its children show.
    pub expanded: bool,
}

/// The paths above `name`, nearest last: `a` and `a/b` for `a/b/c`.
fn ancestors(name: &str) -> impl Iterator<Item = &str> {
    name.match_indices('/').map(move |(at, _)| &name[..at])
}

/// The rows for `folders`: the tree, Inbox first and then by name, each
/// folder showing while every folder above it is in `expanded`; or with
/// a `query`, every folder whose path holds it, flat.
pub fn lines(folders: &[FolderSubscription], query: &str, expanded: &HashSet<String>) -> Vec<Line> {
    let names: HashSet<&str> = folders.iter().map(|f| f.name.as_str()).collect();
    let parents: HashSet<&str> = folders.iter().flat_map(|f| ancestors(&f.name)).collect();
    let mut sorted: Vec<&FolderSubscription> = folders.iter().collect();
    // By each part of the path, so a subtree stays together: as one
    // string, `a-b` would sort between `a` and `a/b`.
    sorted.sort_by_cached_key(|f| {
        let parts: Vec<String> = f.name.split('/').map(str::to_lowercase).collect();
        (!f.id.eq_ignore_ascii_case("INBOX"), parts)
    });
    let query = query.trim().to_lowercase();
    sorted
        .into_iter()
        .filter(|f| match query.is_empty() {
            true => ancestors(&f.name)
                .filter(|above| names.contains(above))
                .all(|above| expanded.contains(above)),
            false => f.name.to_lowercase().contains(&query),
        })
        .map(|f| {
            let (label, depth) = match query.is_empty() {
                true => (
                    f.name.rsplit('/').next().unwrap_or(&f.name).to_string(),
                    f.name.matches('/').count(),
                ),
                false => (f.name.clone(), 0),
            };
            let check = if f.parent_only {
                Check::None
            } else if f.always_shown {
                Check::AlwaysShown
            } else {
                Check::Toggle(f.subscribed)
            };
            let children = query.is_empty() && parents.contains(f.name.as_str());
            Line {
                id: f.id.clone(),
                path: f.name.clone(),
                label,
                depth,
                check,
                children,
                expanded: children && expanded.contains(&f.name),
            }
        })
        .collect()
}

/// The folders open when the dialog starts: every one above a folder the
/// person subscribes to, so the list opens on what they chose.
pub fn opened_for(folders: &[FolderSubscription]) -> HashSet<String> {
    folders
        .iter()
        .filter(|f| f.subscribed && !f.always_shown)
        .flat_map(|f| ancestors(&f.name).map(str::to_string))
        .collect()
}

/// Turns the subscription to `id` on or off in `folders`, as the server
/// now has it.
pub fn set(folders: &mut [FolderSubscription], id: &str, on: bool) {
    if let Some(folder) = folders.iter_mut().find(|f| f.id == id) {
        folder.subscribed = on;
    }
}

/// Subscription changes on their way to the server, one folder at a
/// time. The client spreads requests over several connections, so two
/// changes to one folder sent at once could arrive in either order: tick
/// then untick could leave the server subscribed under an unticked box.
/// Each folder has at most one request out; a change made meanwhile is
/// kept, and goes once that request ends if it still differs from what
/// the server has.
#[derive(Default)]
pub struct Sends {
    /// Each folder with a request out, and the newest change made since.
    out: HashMap<String, Option<bool>>,
}

impl Sends {
    /// The person set `id` to `on`: the value to send now, or `None`
    /// while a request for it is out, which then keeps `on` for later.
    pub fn want(&mut self, id: &str, on: bool) -> Option<bool> {
        match self.out.get_mut(id) {
            Some(next) => {
                *next = Some(on);
                None
            }
            None => {
                self.out.insert(id.to_string(), None);
                Some(on)
            }
        }
    }

    /// The request for `id` ended and the server now has `server`: the
    /// value to send next, or `None` when nothing differs and the folder
    /// is settled.
    pub fn done(&mut self, id: &str, server: bool) -> Option<bool> {
        match self.out.get_mut(id).and_then(Option::take) {
            Some(next) if next != server => Some(next),
            _ => {
                self.out.remove(id);
                None
            }
        }
    }
}
