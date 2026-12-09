use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub type Tree = BTreeMap<String, String>;
pub const DIR: &str = "directory";
#[derive(Debug, PartialEq, Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Upload,
    Download,
    DeleteLocal,
    DeleteRemote,
    Conflict,
    Equal,
}
pub fn plan(base: &Tree, local: &Tree, remote: &Tree) -> BTreeMap<String, Action> {
    let paths: BTreeSet<_> = local
        .keys()
        .chain(remote.keys())
        .chain(base.keys())
        .collect();
    paths
        .into_iter()
        .map(|p| {
            let (b, l, r) = (base.get(p), local.get(p), remote.get(p));
            let action = if l == r {
                Action::Equal
            } else if b == r {
                if l.is_some() {
                    Action::Upload
                } else {
                    Action::DeleteRemote
                }
            } else if b == l {
                if r.is_some() {
                    Action::Download
                } else {
                    Action::DeleteLocal
                }
            } else {
                Action::Conflict
            };
            (p.clone(), action)
        })
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    fn tree(body: &str) -> Tree {
        [("note.md".to_owned(), body.to_owned())].into()
    }
    #[test]
    fn nonempty_first_connection_never_deletes() {
        assert_eq!(
            plan(&Tree::new(), &Tree::new(), &tree("remote"))["note.md"],
            Action::Download
        );
    }
    #[test]
    fn offline_edits_and_delete_edit_conflict() {
        for local in [tree("local"), Tree::new()] {
            assert_eq!(
                plan(&tree("base"), &local, &tree("remote"))["note.md"],
                Action::Conflict
            );
        }
    }
    #[test]
    fn new_account_has_no_old_deletions() {
        assert_eq!(
            plan(&tree("A"), &Tree::new(), &tree("A"))["note.md"],
            Action::DeleteRemote
        );
        assert_eq!(
            plan(&Tree::new(), &Tree::new(), &tree("A"))["note.md"],
            Action::Download
        );
    }
}
