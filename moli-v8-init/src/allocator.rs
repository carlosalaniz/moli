//! Acquire and maintain the PartitionAlloc thread cache in a desktop executable.

use std::time::Duration;

use anyhow::Result;
pub use v8::partition_alloc::Allocator;
use v8::partition_alloc::{EnableError, ThreadCache, enable_thread_cache};

pub struct Maintenance {
    cache: ThreadCache,
    delay: Duration,
}

impl Maintenance {
    fn new(cache: ThreadCache) -> Self {
        // Chromium's kFirstPAPurgeOrReclaimDelay.
        let delay = cache.next_purge_delay().max(Duration::from_secs(60));
        Self { cache, delay }
    }

    pub fn delay(&self) -> Duration {
        self.delay
    }

    pub fn purge(&mut self) {
        self.cache.run_periodic_purge();
        self.delay = self.cache.next_purge_delay().max(Duration::from_secs(1));
    }

    /// The GUI process can outlive individual Tokio runtimes.
    pub fn start_background(mut self) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name("moli-pa-purge".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(self.delay);
                    self.purge();
                }
            })?;
        Ok(())
    }
}

/// Acquire the purge schedule for a standalone executable.
///
/// # Safety
///
/// Call once on the startup thread before any worker, V8 platform or other
/// allocator configurator. The process must own its linked PA instance.
pub unsafe fn acquire_at_startup() -> Result<Option<Maintenance>> {
    use std::ffi::OsStr;

    let policy = std::env::var_os("MOLI_PA_THREAD_CACHE");
    if policy.as_deref() == Some(OsStr::new("0")) {
        return Ok(None);
    }
    // SAFETY: the executable guarantees single-threaded ownership at startup.
    match unsafe { enable_thread_cache() } {
        Ok(cache) => Ok(Some(Maintenance::new(cache))),
        Err(EnableError::Unavailable) if policy.as_deref() != Some(OsStr::new("1")) => Ok(None),
        Err(why) => anyhow::bail!("Cannot acquire the PA thread cache ({why:?})"),
    }
}
