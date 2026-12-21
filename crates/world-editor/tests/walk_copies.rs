//! What the entity-count walk copies, seen from outside its own counters.
//!
//! `Walk::clones` and `Walk::peak_documents` are what the walk says about
//! itself; a copy it takes without counting would leave both as they are and
//! cost a copy of the world at every entry. This file counts the allocations
//! the walk makes instead, with a counting allocator of its own (one test per
//! binary, so nothing else allocates while it counts): on a linear log they
//! grow with the entries, and a copy per entry would make them grow with the
//! square of the entries, since each copy is as large as the world so far.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use localgpt_world_editor::History;
use localgpt_world_editor::counts::entity_counts;
use openworldformat::author::Author;
use openworldformat::doc::WorldDoc;
use openworldformat::entity::WorldEntity;
use openworldformat::history::EditOp;
use openworldformat::oplog::OpLogEntry;
use openworldformat::session::SessionOp;

struct Counting;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// A spawn per entry, each the child of the one before.
fn linear(n: u64) -> Vec<OpLogEntry> {
    (1..=n)
        .map(|i| OpLogEntry {
            revision: i,
            author: Author {
                peer: None,
                name: "copies".into(),
                source: None,
            },
            ops: vec![SessionOp::Edit(Box::new(EditOp::SpawnEntity {
                entity: WorldEntity::new(i, format!("entity-{i}")),
            }))],
            timestamp_ms: 0,
            id: Some(format!("e{i}")),
            parent: (i > 1).then(|| format!("e{}", i - 1)),
            message: None,
        })
        .collect()
}

/// The allocations one walk over a linear log of `n` entries makes.
fn allocations_walking(n: u64) -> usize {
    let base = WorldDoc::new("copies");
    let history = History::open(linear(n)).expect("a linear log opens");
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    let walk = entity_counts(&base, &history);
    let after = ALLOCATIONS.load(Ordering::Relaxed);
    assert_eq!(walk.counts.last(), Some(&Some(n as usize)));
    assert_eq!(walk.clones, 0);
    after - before
}

#[test]
fn a_linear_log_is_walked_without_a_copy_of_the_world_per_entry() {
    let one = allocations_walking(1_000);
    let two = allocations_walking(2_000);
    // Twice the entries: about twice the allocations for a walk that applies
    // in place, about four times for one that copies the world at each entry.
    assert!(
        two < one * 3,
        "1,000 entries took {one} allocations and 2,000 took {two}: \
         the walk allocates faster than its entries grow"
    );
}
