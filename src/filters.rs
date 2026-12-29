//! Keeps the HRTF filters in step with *Ears*, *Cue Contrast* and *Ear Size*. They take about 0.1 s to compute, which
//! happens on a thread of its own, so that the audio thread neither waits nor allocates while it plays.
//!
//! nice-plug has a background thread for such work, but all instances share it, and in 0.4.2 it ends for good when an
//! instance is deleted while its work is still in the queue. The other instances then never get their filters, and
//! deleting the last one aborts the host. Here every instance has its own thread, which ends with the instance.

use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

use nice_plug::util::permit_alloc;
use parking_lot::{Condvar, Mutex, MutexGuard};
use spatializer_engine::{Engine, HrtfOptions, HrtfSet};

use crate::params::SpatializerParams;

/// What a set of filters is built for.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub struct HrtfKey {
    pub sample_rate: f32,
    pub options: HrtfOptions,
}

impl HrtfKey {
    pub fn build(&self) -> Arc<HrtfSet> {
        Arc::new(HrtfSet::build(self.sample_rate, Engine::fft_len(self.sample_rate), &self.options))
    }
}

/// Tells the thread that a parameter has changed. Any thread may do that, the audio thread included.
#[derive(Default)]
pub struct Waker(OnceLock<Thread>);

impl Waker {
    pub fn wake(&self) {
        if let Some(thread) = self.0.get() {
            thread.unpark();
        }
    }

    /// A parameter callback.
    pub fn on_change<T>(self: &Arc<Self>) -> Arc<dyn Fn(T) + Send + Sync> {
        let waker = self.clone();
        Arc::new(move |_| waker.wake())
    }
}

/// Where the threads leave things for each other. While playing, the audio thread only tries the lock.
#[derive(Default)]
struct Slots {
    /// The filters the engine has. There is nothing to do before they have a sample rate.
    in_use: HrtfKey,
    fresh: Option<(HrtfKey, Arc<HrtfSet>)>,
    retired: Option<Arc<HrtfSet>>,
    closing: bool,
}

#[derive(Default)]
struct Shared {
    slots: Mutex<Slots>,
    /// Something has become ready or free.
    news: Condvar,
}

pub struct FilterThread {
    shared: Arc<Shared>,
    waker: Arc<Waker>,
    thread: Option<JoinHandle<()>>,
}

impl FilterThread {
    pub fn new(params: Arc<SpatializerParams>) -> Self {
        let shared = Arc::new(Shared::default());
        let waker = params.filter_waker.clone();
        let theirs = shared.clone();
        let thread = thread::Builder::new()
            .name("spatializer-filters".to_owned())
            .spawn(move || work(&theirs, &params))
            .expect("could not start a thread");
        let _ = waker.0.set(thread.thread().clone());
        Self { shared, waker, thread: Some(thread) }
    }

    /// While the audio stands still: the engine has been set up with these filters.
    pub fn starts_with(&self, key: HrtfKey) {
        let mut slots = self.shared.slots.lock();
        slots.in_use = key;
        slots.fresh = None;
        drop(slots);
        self.waker.wake();
    }

    /// The audio thread: hands over new filters if there are any. `swap` gets them and returns the old ones.
    pub fn collect(&self, swap: impl FnOnce(HrtfKey, Arc<HrtfSet>) -> Arc<HrtfSet>) -> bool {
        let Some(mut slots) = self.shared.slots.try_lock() else { return false };
        if slots.retired.is_some() {
            return false; // The last ones have not been freed yet.
        }
        let Some((key, set)) = slots.fresh.take() else { return false };
        slots.in_use = key;
        slots.retired = Some(swap(key, set));
        drop(slots);
        self.waker.wake();
        true
    }

    /// The audio thread, if it has time to spare: waits until there is something to collect. False if there was not.
    pub fn wait(&self, until: Instant) -> bool {
        permit_alloc(|| {
            let mut slots = self.shared.slots.lock();
            while slots.fresh.is_none() || slots.retired.is_some() {
                if self.shared.news.wait_until(&mut slots, until).timed_out() {
                    return false;
                }
            }
            true
        })
    }
}

/// Waits for the thread: a host may unload the plugin's code right after it has deleted the last instance.
impl Drop for FilterThread {
    fn drop(&mut self) {
        self.shared.slots.lock().closing = true;
        self.waker.wake();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn work(shared: &Shared, params: &SpatializerParams) {
    let mut slots = shared.slots.lock();
    while !slots.closing {
        if let Some(retired) = slots.retired.take() {
            MutexGuard::unlocked(&mut slots, || drop(retired));
            shared.news.notify_all();
            continue;
        }
        let wanted = HrtfKey { options: params.hrtf_options(), ..slots.in_use };
        let latest = slots.fresh.as_ref().map_or(slots.in_use, |fresh| fresh.0);
        if wanted == latest || wanted.sample_rate == 0.0 {
            MutexGuard::unlocked(&mut slots, thread::park);
            continue;
        }
        let set = MutexGuard::unlocked(&mut slots, || wanted.build());
        // The host may have changed the sample rate in the meantime.
        let outdated = if wanted.sample_rate == slots.in_use.sample_rate {
            slots.fresh.replace((wanted, set)).map(|fresh| fresh.1)
        } else {
            Some(set)
        };
        shared.news.notify_all();
        MutexGuard::unlocked(&mut slots, || drop(outdated));
    }
}

/// Tells an export from playing, whatever the host says about it: by how much it is ahead of real time.
pub struct Pace {
    last: Instant,
    lead: f64,
}

impl Pace {
    pub fn new() -> Self {
        Self { last: Instant::now(), lead: 0.0 }
    }

    /// As in the middle of an export.
    #[cfg(test)]
    pub fn ahead_by(seconds: f64) -> Self {
        Self { last: Instant::now(), lead: seconds }
    }

    /// Call for every block with its length. Returns how long the audio thread can wait without holding anybody up.
    pub fn advance(&mut self, seconds: f64) -> Duration {
        // Some hosts prepare this much in advance while they play.
        const HEADSTART: f64 = 0.3;
        // Forgets within 20 s, so that the difference between two clocks does not add up.
        const FORGET: f64 = 1.0 / 20.0;
        let now = Instant::now();
        let passed = (now - self.last).as_secs_f64();
        self.last = now;
        self.lead = (self.lead * (1.0 - seconds * FORGET).max(0.0) + seconds - passed).max(0.0);
        Duration::from_secs_f64((self.lead - HEADSTART).max(0.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nice_plug::prelude::Params;

    fn set(params: &SpatializerParams, id: &str, normalized: f32) {
        let param = params.param_map().into_iter().find(|p| p.0 == id).unwrap().1;
        unsafe { param._internal_set_normalized_value(normalized) };
    }

    fn start() -> (Arc<SpatializerParams>, FilterThread) {
        let params = Arc::new(SpatializerParams::default());
        let filters = FilterThread::new(params.clone());
        filters.starts_with(HrtfKey { sample_rate: 48_000.0, options: params.hrtf_options() });
        (params, filters)
    }

    /// Collects like the audio thread until the filters fit the parameters.
    fn settle(params: &SpatializerParams, filters: &FilterThread, old: &Arc<HrtfSet>) {
        let until = Instant::now() + Duration::from_secs(20);
        let mut got = HrtfKey::default();
        while got.options != params.hrtf_options() || got.sample_rate == 0.0 {
            assert!(filters.wait(until), "no filters");
            filters.collect(|key, _| {
                got = key;
                old.clone()
            });
        }
    }

    #[test]
    fn deleting_an_instance_leaves_the_others_working() {
        let old = HrtfKey { sample_rate: 48_000.0, options: HrtfOptions::default() }.build();
        let mut all: Vec<_> = (0..3).map(|_| start()).collect();
        all.iter().for_each(|(params, _)| set(params, "contrast", 0.9));
        // All three are busy now.
        drop(all.remove(0));
        for (params, filters) in &all {
            settle(params, filters, &old);
            set(params, "ears", 1.0);
            settle(params, filters, &old);
        }
        drop(all);
        assert_eq!(Arc::strong_count(&old), 1, "old filters were not freed");
    }

    #[test]
    fn nothing_runs_on_after_deleting() {
        for wait in [0, 1, 20] {
            let (params, filters) = start();
            set(&params, "ear_size", 0.9);
            thread::sleep(Duration::from_millis(wait));
            let shared = filters.shared.clone();
            drop(filters);
            assert_eq!(Arc::strong_count(&shared), 1, "the thread still holds on");
            set(&params, "ear_size", 0.1); // The window may outlive the plugin.
        }
    }

    #[test]
    fn exports_have_time_and_playing_has_not() {
        let mut pace = Pace::new();
        let spare = (0..100).map(|_| pace.advance(0.01)).last().unwrap();
        assert!(spare > Duration::from_millis(500), "exporting 1 s at once left {spare:?}");

        // Ten hours of playing with a sound card that is 0.01 % faster than the computer's clock.
        let mut pace = Pace::new();
        for _ in 0..3_600_000 {
            pace.last = Instant::now() - Duration::from_micros(9_999);
            assert_eq!(pace.advance(0.01), Duration::ZERO);
        }
    }
}
