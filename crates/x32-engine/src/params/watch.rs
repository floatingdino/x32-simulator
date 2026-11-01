//! Off-RT "parameter changed" notification for control-side consumers (X025: refresh routing
//! tables when a routing parameter changes; anything else that derives state from the store).
//!
//! The RT pipeline owns the store's single [`x32_model::RtConsumer`]; control-side consumers use
//! a store [`x32_model::Hook`] instead. [`ChangeWatch::hook`] builds a hook that bumps a
//! lock-free generation counter when a change matches a predicate (allocation- and lock-free in
//! the setting thread), and a [`ChangeWatch`] the consumer's own thread polls:
//!
//! ```
//! # use x32_engine::params::watch::ChangeWatch;
//! # use x32_model::ParamStore;
//! let mut store = ParamStore::new();
//! let s = store.schema();
//! let routing: Vec<bool> = (0..s.param_count()).map(|i| i % 2 == 0).collect(); // e.g. RoutingControl::affects
//! let (mut watch, hook) = ChangeWatch::hook(move |c| routing[c.param as usize]);
//! store.add_hook(hook); // before sharing the store
//! store.set_raw(x32_model::ParamId(0), 1, 0).unwrap();
//! assert!(watch.take()); // control loop: if watch.take() { routing.refresh(&store); }
//! assert!(!watch.take());
//! ```

use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::Arc;

use x32_model::{Change, Hook};

/// Polled end of a change watch (see the module docs).
pub struct ChangeWatch {
    gen: Arc<AtomicU64>,
    seen: u64,
}

impl ChangeWatch {
    /// A watch plus the store hook feeding it: changes for which `pred` is true bump the
    /// generation. `pred` runs synchronously on whatever thread sets the store: keep it O(1).
    pub fn hook(pred: impl Fn(&Change) -> bool + Send + Sync + 'static) -> (Self, Hook) {
        Self::hook_then(pred, || {})
    }

    /// [`ChangeWatch::hook`] that also calls `wake` after each generation bump (e.g.
    /// `Thread::unpark` of the consumer's thread, so it can wait instead of poll). `wake` runs
    /// on the setting thread, after the bump: a consumer woken by it always sees the change.
    pub fn hook_then(
        pred: impl Fn(&Change) -> bool + Send + Sync + 'static,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> (Self, Hook) {
        let gen = Arc::new(AtomicU64::new(0));
        let g = gen.clone();
        let hook: Hook = Box::new(move |c| {
            if pred(c) {
                g.fetch_add(1, Release);
                wake();
            }
        });
        (Self { gen, seen: 0 }, hook)
    }

    /// Number of matching changes so far.
    pub fn generation(&self) -> u64 {
        self.gen.load(Acquire)
    }

    /// Whether a matching change happened since the last `take` (coalesces any number of them).
    pub fn take(&mut self) -> bool {
        let g = self.generation();
        std::mem::replace(&mut self.seen, g) != g
    }
}
