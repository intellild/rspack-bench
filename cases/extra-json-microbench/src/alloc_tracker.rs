use serde::Serialize;

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct AllocSnapshot {
  pub allocs: u64,
  pub reallocs: u64,
  pub deallocs: u64,
  pub alloc_bytes: u64,
  pub live_bytes: u64,
  pub peak_live_bytes: u64,
}

#[cfg(feature = "counting-alloc")]
mod inner {
  use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicI64, AtomicU64, Ordering},
  };

  use super::AllocSnapshot;

  pub struct CountingAlloc;

  static ALLOCS: AtomicU64 = AtomicU64::new(0);
  static REALLOCS: AtomicU64 = AtomicU64::new(0);
  static DEALLOCS: AtomicU64 = AtomicU64::new(0);
  static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
  static LIVE_BYTES: AtomicI64 = AtomicI64::new(0);
  static PEAK_LIVE_BYTES: AtomicI64 = AtomicI64::new(0);

  #[inline]
  fn update_peak(cur: i64) {
    let mut prev = PEAK_LIVE_BYTES.load(Ordering::Relaxed);
    while cur > prev {
      match PEAK_LIVE_BYTES.compare_exchange_weak(
        prev,
        cur,
        Ordering::Relaxed,
        Ordering::Relaxed,
      ) {
        Ok(_) => break,
        Err(actual) => prev = actual,
      }
    }
  }

  unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
      let ptr = unsafe { System.alloc(layout) };
      if !ptr.is_null() {
        let size = layout.size() as u64;
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(size, Ordering::Relaxed);
        let cur = LIVE_BYTES.fetch_add(size as i64, Ordering::Relaxed) + size as i64;
        update_peak(cur);
      }
      ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
      DEALLOCS.fetch_add(1, Ordering::Relaxed);
      LIVE_BYTES.fetch_sub(layout.size() as i64, Ordering::Relaxed);
      unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
      let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
      if !new_ptr.is_null() {
        let old_size = layout.size() as i64;
        let new_sz = new_size as i64;
        REALLOCS.fetch_add(1, Ordering::Relaxed);
        if new_sz > old_size {
          ALLOC_BYTES.fetch_add((new_sz - old_size) as u64, Ordering::Relaxed);
        }
        let delta = new_sz - old_size;
        let cur = LIVE_BYTES.fetch_add(delta, Ordering::Relaxed) + delta;
        update_peak(cur);
      }
      new_ptr
    }
  }

  #[global_allocator]
  static GLOBAL: CountingAlloc = CountingAlloc;

  pub fn reset() {
    ALLOCS.store(0, Ordering::SeqCst);
    REALLOCS.store(0, Ordering::SeqCst);
    DEALLOCS.store(0, Ordering::SeqCst);
    ALLOC_BYTES.store(0, Ordering::SeqCst);
    LIVE_BYTES.store(0, Ordering::SeqCst);
    PEAK_LIVE_BYTES.store(0, Ordering::SeqCst);
  }

  pub fn snapshot() -> AllocSnapshot {
    AllocSnapshot {
      allocs: ALLOCS.load(Ordering::SeqCst),
      reallocs: REALLOCS.load(Ordering::SeqCst),
      deallocs: DEALLOCS.load(Ordering::SeqCst),
      alloc_bytes: ALLOC_BYTES.load(Ordering::SeqCst),
      live_bytes: LIVE_BYTES.load(Ordering::SeqCst).max(0) as u64,
      peak_live_bytes: PEAK_LIVE_BYTES.load(Ordering::SeqCst).max(0) as u64,
    }
  }

  pub const ALLOCATOR_NAME: &str = "system-counting";
  pub const IS_COUNTING: bool = true;
}

#[cfg(all(feature = "mimalloc-alloc", not(feature = "counting-alloc")))]
mod inner {
  use mimalloc::MiMalloc;

  use super::AllocSnapshot;

  #[global_allocator]
  static GLOBAL: MiMalloc = MiMalloc;

  pub fn reset() {}
  pub fn snapshot() -> AllocSnapshot {
    AllocSnapshot::default()
  }

  pub const ALLOCATOR_NAME: &str = "mimalloc";
  pub const IS_COUNTING: bool = false;
}

#[cfg(all(not(feature = "mimalloc-alloc"), not(feature = "counting-alloc")))]
mod inner {
  use super::AllocSnapshot;

  pub fn reset() {}
  pub fn snapshot() -> AllocSnapshot {
    AllocSnapshot::default()
  }

  pub const ALLOCATOR_NAME: &str = "system";
  pub const IS_COUNTING: bool = false;
}

pub use inner::{ALLOCATOR_NAME, IS_COUNTING, reset, snapshot};
