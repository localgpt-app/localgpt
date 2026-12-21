//! How many entities each version of a world holds, for every entry at once.
//!
//! The number is the one `localgpt world show --at <entry>` prints first: the
//! length of the folded document's entity list ([`WorldDoc::len`]), creation
//! parts not counted. Folding each entry from the base would cost the sum of
//! every path's length — quadratic on a long linear log. This walks the tree
//! once instead: one document applied in place down each line of history,
//! cloned only where a line forks, so every entry is applied exactly once.
//!
//! What it holds at most is the working document plus one clone per fork
//! point on the current path that still has a branch to visit: one document
//! on a linear log, more only where forks sit inside forks.
//!
//! What it costs is the entries, once each, plus a copy of the world at each
//! fork for every branch but one. A copy costs in proportion to the world's
//! size, so on a large world a history with many forks costs more in copies
//! than in entries; a linear log costs its entries alone, whatever the size.
//!
//! An entry that no longer applies has no count, and neither has anything
//! built on it. Each branch off a fork point starts from its own copy, taken
//! before any branch is walked, so a branch that stops leaves its siblings
//! counted.

use openworldformat::doc::WorldDoc;

use crate::history::History;

/// Every entry's count, in the log's file order, and what the walk did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Walk {
    /// The entity count at each entry; `None` where the fold stops.
    pub counts: Vec<Option<usize>>,
    /// Entries applied — exactly one per entry the walk reached.
    pub applied: u64,
    /// Documents cloned at fork points.
    pub clones: u64,
    /// The most documents held at once.
    pub peak_documents: usize,
}

/// Count the entities at every entry of `history`, folding from `base`.
pub fn entity_counts(base: &WorldDoc, history: &History) -> Walk {
    let mut walk = Walk {
        counts: vec![None; history.len()],
        ..Walk::default()
    };
    // Only the first entry builds on the base: an entry with no parent
    // builds on the one before it (the format's rule, which `History` keeps).
    let Some(root) = history.id_at(0) else {
        return walk;
    };
    // Documents waiting to be applied an entry each. The one pushed last is
    // walked next, so a line is followed in place and a linear log holds a
    // single document.
    let mut pending: Vec<(WorldDoc, &str)> = vec![(base.clone(), root)];
    walk.peak_documents = 1;
    while let Some((mut doc, id)) = pending.pop() {
        let Some(entry) = history.get(id) else {
            continue;
        };
        walk.applied += 1;
        // In place: on an error the document is dropped with everything
        // built on this entry, which keeps no count.
        if doc.apply_entry_in_place(&entry.entry.edit_ops()).is_err() {
            continue;
        }
        walk.counts[entry.index] = Some(doc.len());
        let children = history.children_of(id);
        if let Some((last, rest)) = children.split_last() {
            for child in rest {
                walk.clones += 1;
                pending.push((doc.clone(), child.as_str()));
            }
            pending.push((doc, last.as_str()));
        }
        walk.peak_documents = walk.peak_documents.max(pending.len());
    }
    walk
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{move_entry, spawn_entry, world_with_cube};
    use openworldformat::oplog::OpLogEntry;

    fn fold_len(base: &WorldDoc, entries: &[OpLogEntry], id: &str) -> Option<usize> {
        openworldformat::session::fold_path(base, entries, Some(id))
            .ok()
            .map(|(doc, _)| doc.len())
    }

    /// e1 → e2 → e3, and e2 → e4 → e5, and e1 → e6 whose move names an
    /// entity nobody has, then e7 on e6.
    fn branched() -> Vec<OpLogEntry> {
        let mut broken = move_entry(9_999, Some("e6"), 6);
        broken.parent = Some("e1".into());
        let mut after = spawn_entry("e7", Some("e6"), 7);
        after.parent = Some("e6".into());
        vec![
            spawn_entry("e1", None, 1),
            spawn_entry("e2", Some("e1"), 2),
            spawn_entry("e3", Some("e2"), 3),
            spawn_entry("e4", Some("e2"), 4),
            spawn_entry("e5", Some("e4"), 5),
            broken,
            after,
        ]
    }

    #[test]
    fn each_count_is_the_fold_of_that_entrys_path() {
        let base = world_with_cube();
        let entries = branched();
        let history = History::open(entries.clone()).unwrap();
        let walk = entity_counts(&base, &history);
        for (n, id) in ["e1", "e2", "e3", "e4", "e5"].iter().enumerate() {
            assert_eq!(
                walk.counts[n],
                fold_len(&base, &entries, id),
                "{id}: the walk and the fold disagree"
            );
        }
        // Base 1, e1 +1, e2 +1, e3 +1 on one branch; e4 +1, e5 +1 on the other.
        assert_eq!(
            walk.counts[..5],
            [Some(2), Some(3), Some(4), Some(4), Some(5)]
        );
    }

    #[test]
    fn a_branch_that_stops_folding_has_no_counts_and_its_siblings_keep_theirs() {
        let base = world_with_cube();
        let history = History::open(branched()).unwrap();
        let walk = entity_counts(&base, &history);
        assert_eq!(walk.counts[5], None, "e6's move applies to nothing");
        assert_eq!(walk.counts[6], None, "e7 builds on an entry that stops");
        // e6 is e1's second child: e2's line, walked from a copy taken
        // before it, is counted whatever order the branches are walked in.
        assert_eq!(walk.counts[1], Some(3));
        assert_eq!(walk.counts[4], Some(5));
        assert_eq!(walk.applied, 6, "e7 is never applied");
    }

    #[test]
    fn a_long_linear_log_applies_each_entry_once_and_holds_one_document() {
        let base = WorldDoc::new("linear");
        let entries: Vec<OpLogEntry> = (1..=10_000u64)
            .map(|n| {
                let parent = (n > 1).then(|| format!("e{}", n - 1));
                spawn_entry(&format!("e{n}"), parent.as_deref(), n)
            })
            .collect();
        let history = History::open(entries).unwrap();
        let walk = entity_counts(&base, &history);
        assert_eq!(walk.applied, 10_000);
        assert_eq!(walk.clones, 0);
        assert_eq!(walk.peak_documents, 1);
        assert_eq!(walk.counts.last(), Some(&Some(10_000)));
    }

    #[test]
    fn forks_inside_forks_hold_a_copy_per_branch_still_to_walk() {
        // e1 has three children; its first, f1, has two.
        let base = WorldDoc::new("forks");
        let entries = vec![
            spawn_entry("e1", None, 1),
            spawn_entry("f1", Some("e1"), 2),
            spawn_entry("f2", Some("e1"), 3),
            spawn_entry("f3", Some("e1"), 4),
            spawn_entry("g1", Some("f1"), 5),
            spawn_entry("g2", Some("f1"), 6),
        ];
        let history = History::open(entries.clone()).unwrap();
        let walk = entity_counts(&base, &history);
        assert_eq!(walk.applied, 6);
        assert_eq!(walk.clones, 3, "two at e1, one at f1");
        for (n, id) in ["e1", "f1", "f2", "f3", "g1", "g2"].iter().enumerate() {
            assert_eq!(walk.counts[n], fold_len(&base, &entries, id), "{id}");
        }
        // `peak_documents` is the longest the walk's list of documents still
        // to apply grows, measured after each entry pushes its children (the
        // walk's own count, not every document alive). Depth first, the most
        // is f1, f2 and f3 waiting after e1: 3; g1 and g2 wait only once f3
        // and f2 are walked, two at once. Breadth first, g1 and g2 would
        // join f2 and f3 before either is walked: 4.
        assert_eq!(walk.peak_documents, 3, "{walk:?}");
    }

    #[test]
    fn an_empty_log_has_nothing_to_count() {
        let walk = entity_counts(&world_with_cube(), &History::default());
        assert!(walk.counts.is_empty());
        assert_eq!(walk.applied, 0);
    }
}
