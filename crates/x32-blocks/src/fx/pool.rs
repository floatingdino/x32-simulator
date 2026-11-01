//! Per-slot sample arena (X041b): one block of `f32` memory per FX slot, shared by every stereo
//! instance the slot preallocates, so a slot costs the memory of its *largest* offered model
//! instead of the sum (6 reverbs + delays + pitch would otherwise each carry their worst-case
//! lines in every FX 1-4 slot).
//!
//! Why it is sound: a slot runs one type at a time (docs/research/fx-framework.md section 6: the
//! running type fades out completely before the service swaps the next one in and resets it, and
//! two models never run at once). Only the running instance touches the arena; every other
//! instance only stages parameters. An instance that becomes the running one is `reset` first,
//! which clears the part of the arena it uses.
//!
//! API (deliberately small):
//!
//! * [`SlotArena`]: the shared block (cheap `Clone`, `Send`). The rack creates one per slot,
//!   sized by the largest [`crate::fx::FxModel::arena_len`] of the slot's stereo instances, and
//!   hands a clone to each through [`crate::fx::FxModel::attach_arena`] (control thread, at
//!   construction). Dual halves and wrapped models (`Dual`, `MidSide`) never get one: their parts
//!   run concurrently.
//! * [`ArenaStorage`]: what a model holds. It starts with its own zeroed memory (standalone use:
//!   harness, benches, offline renders), drops it on [`ArenaStorage::attach`] and from then on
//!   borrows the arena. [`ArenaStorage::claim`] tells the model when the arena changed hands
//!   since it last used it (its contents are then someone else's): the model must clear its state
//!   (the reverbs simply `reset`). This makes the scheme self-healing even if a host processes an
//!   instance without resetting it first.
//!
//! A model adopts it in three lines: `arena_len() -> self.store.len()`, `attach_arena(a) ->
//! self.store.attach(a)`, and `let mem = self.store.slice()` (after `claim`) in `process`.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

struct Inner {
    buf: UnsafeCell<Box<[f32]>>,
    len: usize,
    /// Id of the [`ArenaStorage`] that used the arena last.
    owner: AtomicU64,
}

// SAFETY: the buffer is only accessed through `ArenaStorage`, whose `attach` contract (one user at
// a time, ordered by the engine's phase barriers) the caller guarantees.
unsafe impl Sync for Inner {}
unsafe impl Send for Inner {}

/// One FX slot's shared sample memory (see the module docs).
#[derive(Clone)]
pub struct SlotArena {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for SlotArena {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlotArena")
            .field("len", &self.len())
            .finish()
    }
}

impl SlotArena {
    /// A zeroed arena of `len` samples. Allocates (control thread).
    pub fn new(len: usize) -> Self {
        Self {
            inner: Arc::new(Inner {
                buf: UnsafeCell::new(vec![0.0; len].into_boxed_slice()),
                len,
                owner: AtomicU64::new(0),
            }),
        }
    }

    /// Length in samples.
    pub fn len(&self) -> usize {
        self.inner.len
    }

    /// True for a zero-length arena.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Number of holders (the rack's instances plus any extra clones).
    pub fn holders(&self) -> usize {
        Arc::strong_count(&self.inner)
    }
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// A model's large buffers: its own memory until [`ArenaStorage::attach`], then a prefix of a
/// shared [`SlotArena`]. RT-safe after construction.
pub struct ArenaStorage {
    own: Box<[f32]>,
    shared: Option<SlotArena>,
    len: usize,
    id: u64,
}

impl std::fmt::Debug for ArenaStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArenaStorage")
            .field("len", &self.len)
            .field("shared", &self.shared.is_some())
            .finish()
    }
}

impl ArenaStorage {
    /// `len` zeroed samples of own memory. Allocates (control thread).
    pub fn new(len: usize) -> Self {
        Self {
            own: vec![0.0; len].into_boxed_slice(),
            shared: None,
            len,
            id: NEXT_ID.fetch_add(1, Relaxed),
        }
    }

    /// Samples this storage needs (what [`crate::fx::FxModel::arena_len`] reports).
    pub fn len(&self) -> usize {
        self.len
    }

    /// True for a zero-length storage.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// True once attached to a shared arena.
    pub fn is_shared(&self) -> bool {
        self.shared.is_some()
    }

    /// Switch to `arena` (dropping the own memory); ignored when the arena is too small.
    /// Control thread (frees).
    ///
    /// # Safety
    ///
    /// No two storages attached to the same arena may be used ([`ArenaStorage::slice`],
    /// [`ArenaStorage::clear`]) at the same time: the FX rack guarantees it by running one type per
    /// slot (module docs).
    pub unsafe fn attach(&mut self, arena: SlotArena) {
        if arena.len() >= self.len && self.len > 0 {
            self.own = Box::new([]);
            self.shared = Some(arena);
        }
    }

    /// Make this storage the arena's user. Returns true when the arena was used by another
    /// storage since this one last claimed it: its contents are not ours, the caller must clear
    /// its state ([`ArenaStorage::clear`]). Always false for own memory.
    #[inline]
    pub fn claim(&mut self) -> bool {
        match &self.shared {
            Some(a) => a.inner.owner.swap(self.id, Relaxed) != self.id,
            None => false,
        }
    }

    /// Zero the samples this storage uses (and claim the arena). RT-safe (`O(len)`).
    pub fn clear(&mut self) {
        self.claim();
        self.slice().fill(0.0);
    }

    /// The `len` samples (call [`ArenaStorage::claim`] first in `process`).
    #[inline]
    pub fn slice(&mut self) -> &mut [f32] {
        match &self.shared {
            // SAFETY: `attach`'s contract: this storage is the arena's only user right now.
            Some(a) => unsafe { &mut (&mut *a.inner.buf.get())[..self.len] },
            None => &mut self.own[..],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_memory_until_attached_then_shared() {
        let mut a = ArenaStorage::new(8);
        let mut b = ArenaStorage::new(4);
        assert!(!a.is_shared() && !a.claim());
        a.slice()[3] = 1.0;
        let arena = SlotArena::new(8);
        // SAFETY: the test uses one storage at a time.
        unsafe {
            a.attach(arena.clone());
            b.attach(arena.clone());
        }
        assert!(a.is_shared() && b.is_shared());
        assert_eq!(arena.holders(), 3);
        assert_eq!(a.slice()[3], 0.0, "attached storage sees the arena");
        assert!(a.claim(), "first claim changes hands");
        a.slice()[1] = 5.0;
        assert!(!a.claim(), "same user again");
        assert!(b.claim(), "b takes over");
        assert_eq!(b.slice()[1], 5.0, "b sees a's garbage until it clears");
        b.clear();
        assert_eq!(b.slice(), &[0.0; 4]);
        assert!(a.claim());
    }

    #[test]
    fn too_small_arena_is_ignored() {
        let mut a = ArenaStorage::new(16);
        // SAFETY: single user.
        unsafe { a.attach(SlotArena::new(8)) };
        assert!(!a.is_shared());
        assert_eq!(a.slice().len(), 16);
    }
}
