use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use lilt_audio::{AudioCallback, CallbackCommand, CHANNELS};
use ringbuf::traits::{Producer, Split};
use ringbuf::HeapRb;

struct CountingAllocator;

static TRACKING: AtomicBool = AtomicBool::new(false);
static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
static DEALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if TRACKING.load(Ordering::Relaxed) {
            ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if TRACKING.load(Ordering::Relaxed) {
            DEALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn assert_zero_alloc<F: FnOnce()>(label: &str, f: F) {
    ALLOC_COUNT.store(0, Ordering::SeqCst);
    DEALLOC_COUNT.store(0, Ordering::SeqCst);
    TRACKING.store(true, Ordering::SeqCst);
    f();
    TRACKING.store(false, Ordering::SeqCst);
    let allocs = ALLOC_COUNT.load(Ordering::SeqCst);
    let deallocs = DEALLOC_COUNT.load(Ordering::SeqCst);
    assert_eq!(
        (allocs, deallocs),
        (0, 0),
        "{label}: audio callback performed heap allocs={allocs}, deallocs={deallocs}"
    );
}

#[test]
fn audio_callback_render_is_strictly_zero_alloc_and_zero_dealloc() {
    let rate = 48_000u32;
    let (mut cb, mut handle) = AudioCallback::new_pair(rate);

    let rb1 = std::sync::Arc::new(HeapRb::<f32>::new(rate as usize * 2));
    let (mut prod1, cons1) = rb1.split();
    let rb2 = std::sync::Arc::new(HeapRb::<f32>::new(rate as usize * 2));
    let (mut prod2, cons2) = rb2.split();

    let samples: Vec<f32> = (0..rate as usize * 2)
        .map(|i| if i % 2 == 0 { 0.4 } else { -0.4 })
        .collect();
    prod1.push_slice(&samples);
    prod2.push_slice(&samples);

    handle
        .try_send(CallbackCommand::SwitchStream {
            consumer: cons1,
            generation: 1,
            source_rate: rate,
            start_source_frame: 0,
            preroll_frames: 480,
            play_immediately: true,
            fade_in_frames: rate * 3 / 4, // 750ms
            gain: 0.8,
        })
        .ok()
        .unwrap();

    let mut out = vec![0.0f32; 480 * CHANNELS];

    // 1. Pre-roll + 750ms cosine fade-in
    assert_zero_alloc("preroll_and_fade_in", || {
        for _ in 0..80 {
            cb.render(&mut out);
        }
    });

    // 2. Gain ramp (late loudness)
    handle
        .try_send(CallbackCommand::SetGain {
            target_gain: 0.5,
            ramp_frames: rate / 5,
        })
        .ok()
        .unwrap();
    assert_zero_alloc("gain_ramp", || {
        for _ in 0..25 {
            cb.render(&mut out);
        }
    });

    // 3. Track switch isolation (must not drop old consumer Arc on audio thread)
    handle
        .try_send(CallbackCommand::SwitchStream {
            consumer: cons2,
            generation: 2,
            source_rate: 96_000,
            start_source_frame: 0,
            preroll_frames: 0,
            play_immediately: true,
            fade_in_frames: 0,
            gain: 1.0,
        })
        .ok()
        .unwrap();
    assert_zero_alloc("track_switch", || {
        for _ in 0..10 {
            cb.render(&mut out);
        }
    });
    // Collect retired stream on control thread after callback returned it.
    handle.collect_retired();

    // 4. Seek flush + 5ms anti-pop tail
    handle
        .try_send(CallbackCommand::SeekFlush {
            new_source_frame: 1000,
            resume_after: true,
            fade_in_frames: 0,
            seq: 1,
        })
        .ok()
        .unwrap();
    assert_zero_alloc("seek_flush", || {
        cb.render(&mut out);
    });

    // 5. 750ms fade-out to pause + shutdown fade
    prod2.push_slice(&samples[..rate as usize]);
    handle
        .try_send(CallbackCommand::Pause {
            fade_out_frames: rate * 3 / 4,
        })
        .ok()
        .unwrap();
    assert_zero_alloc("fade_out_pause", || {
        for _ in 0..80 {
            cb.render(&mut out);
        }
    });

    handle
        .try_send(CallbackCommand::BeginShutdown {
            fade_out_frames: rate * 3 / 4,
        })
        .ok()
        .unwrap();
    assert_zero_alloc("shutdown", || {
        for _ in 0..80 {
            cb.render(&mut out);
        }
    });
}
