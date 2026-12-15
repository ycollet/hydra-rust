//! Native screen capture starts only after an explicit source request.

#[cfg(feature = "screen")]
mod imp {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::thread::{self, JoinHandle};
    #[cfg(target_os = "linux")]
    use std::time::Duration;

    use crate::source::{NUM_SOURCES, SourceFrame};

    #[cfg(target_os = "linux")]
    mod linux;
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    mod native;

    const FPS: u32 = 30;
    const MAX_WIDTH: u32 = 1280;
    const MAX_HEIGHT: u32 = 720;
    const MAX_INPUT_BYTES: usize = 128 * 1024 * 1024;

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub enum ScreenStatus {
        #[default]
        Idle,
        Starting,
        Active {
            width: u32,
            height: u32,
        },
        Error(String),
    }

    #[derive(Default)]
    struct State {
        pending: Option<(u64, u32)>,
        index: Option<u32>,
        frame: Option<SourceFrame>,
        status: ScreenStatus,
        error: Option<String>,
    }

    #[derive(Default)]
    struct Shared {
        state: Mutex<State>,
        changed: Condvar,
        generation: AtomicU64,
        shutdown: AtomicBool,
    }

    struct ScreenSlot {
        shared: Arc<Shared>,
        worker: Option<JoinHandle<()>>,
    }

    impl ScreenSlot {
        fn new(slot: usize) -> Result<Self, String> {
            let shared = Arc::new(Shared::default());
            let input = shared.clone();
            let worker = thread::Builder::new()
                .name(format!("hydra-screen-{slot}"))
                .spawn(move || {
                    loop {
                        let mut state = input.state.lock().unwrap();
                        while state.pending.is_none() && !input.shutdown.load(Ordering::Acquire) {
                            state = input.changed.wait(state).unwrap();
                        }
                        if input.shutdown.load(Ordering::Acquire) {
                            return;
                        }
                        let (generation, index) = state.pending.take().unwrap();
                        drop(state);
                        let context = CaptureContext {
                            shared: input.clone(),
                            generation,
                        };
                        let result = capture(&context, index);
                        let mut state = input.state.lock().unwrap();
                        if !context.cancelled() {
                            let error = result
                                .err()
                                .unwrap_or_else(|| "Screen capture ended".into());
                            let error = format!("initScreen(s{slot}): {error}");
                            log::warn!("{error}");
                            state.frame = None;
                            state.status = ScreenStatus::Error(error.clone());
                            state.error = Some(error);
                        }
                    }
                })
                .map_err(|error| format!("Cannot start screen capture worker: {error}"))?;
            Ok(Self {
                shared,
                worker: Some(worker),
            })
        }

        fn start(&mut self, index: u32, restart: bool) {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if !restart
                && state.index == Some(index)
                && matches!(
                    state.status,
                    ScreenStatus::Starting | ScreenStatus::Active { .. }
                )
            {
                return;
            }
            let generation = self.shared.generation.fetch_add(1, Ordering::AcqRel) + 1;
            state.pending = Some((generation, index));
            state.index = Some(index);
            state.frame = None;
            state.error = None;
            state.status = ScreenStatus::Starting;
            self.shared.changed.notify_one();
        }

        fn stop(&mut self) {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            self.shared.generation.fetch_add(1, Ordering::AcqRel);
            *state = State::default();
            self.shared.changed.notify_one();
        }
    }

    impl Drop for ScreenSlot {
        fn drop(&mut self) {
            self.stop();
            {
                let _state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                self.shared.shutdown.store(true, Ordering::Release);
                self.shared.changed.notify_one();
            }
            if let Some(worker) = self.worker.take()
                && worker.is_finished()
                && worker.join().is_err()
            {
                log::warn!("Screen capture worker panicked");
            }
        }
    }

    #[derive(Default)]
    pub struct ScreenManager {
        slots: [Option<ScreenSlot>; NUM_SOURCES],
        error: Option<String>,
    }

    impl ScreenManager {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn init_screen(&mut self, slot: usize, index: u32) {
            self.request_screen(slot, index, false);
        }

        pub fn restart_screen(&mut self, slot: usize, index: u32) {
            self.request_screen(slot, index, true);
        }

        pub fn uses_desktop_picker() -> bool {
            #[cfg(target_os = "linux")]
            {
                std::env::var_os("WAYLAND_DISPLAY").is_some_and(|display| !display.is_empty())
                    || std::env::var("XDG_SESSION_TYPE").is_ok_and(|session| session == "wayland")
            }
            #[cfg(not(target_os = "linux"))]
            {
                false
            }
        }

        pub fn screen_index(&self, slot: usize) -> Option<u32> {
            self.slots
                .get(slot)?
                .as_ref()?
                .shared
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .index
        }

        fn request_screen(&mut self, slot: usize, index: u32, restart: bool) {
            let Some(entry) = self.slots.get_mut(slot) else {
                let error = format!("initScreen: source slot {slot} is out of range");
                log::warn!("{error}");
                self.error = Some(error);
                return;
            };
            if entry
                .as_ref()
                .is_none_or(|entry| entry.worker.as_ref().is_none_or(JoinHandle::is_finished))
            {
                match ScreenSlot::new(slot) {
                    Ok(worker) => *entry = Some(worker),
                    Err(error) => {
                        log::warn!("{error}");
                        self.error = Some(error);
                        return;
                    }
                }
            }
            entry.as_mut().unwrap().start(index, restart);
        }

        pub fn poll(&mut self, slot: usize) -> Option<SourceFrame> {
            let entry = self.slots.get_mut(slot)?.as_mut()?;
            if entry.worker.as_ref().is_some_and(JoinHandle::is_finished) {
                let worker = entry.worker.take().unwrap();
                if worker.join().is_err() {
                    let error = format!("initScreen(s{slot}): capture worker panicked");
                    log::warn!("{error}");
                    let mut state = entry.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.status = ScreenStatus::Error(error.clone());
                    state.error = Some(error);
                    state.frame = None;
                }
            }
            entry
                .shared
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .frame
                .take()
        }

        pub fn status(&self, slot: usize) -> ScreenStatus {
            self.slots
                .get(slot)
                .and_then(Option::as_ref)
                .map(|entry| {
                    entry
                        .shared
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .status
                        .clone()
                })
                .unwrap_or_default()
        }

        pub fn take_error(&mut self) -> Option<String> {
            self.error.take().or_else(|| {
                self.slots.iter().flatten().find_map(|entry| {
                    entry
                        .shared
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .error
                        .take()
                })
            })
        }

        pub fn stop(&mut self, slot: usize) {
            if let Some(Some(entry)) = self.slots.get_mut(slot) {
                entry.stop();
            }
        }

        pub fn stop_all(&mut self) {
            for entry in self.slots.iter_mut().flatten() {
                entry.stop();
            }
        }
    }

    #[derive(Clone)]
    struct CaptureContext {
        shared: Arc<Shared>,
        generation: u64,
    }

    impl CaptureContext {
        fn cancelled(&self) -> bool {
            self.shared.shutdown.load(Ordering::Acquire)
                || self.generation != self.shared.generation.load(Ordering::Acquire)
        }

        fn publish(&self, frame: SourceFrame) {
            let mut state = self.shared.state.lock().unwrap();
            if !self.cancelled() {
                state.status = ScreenStatus::Active {
                    width: frame.width,
                    height: frame.height,
                };
                state.frame = Some(frame);
            }
        }

        #[cfg(target_os = "linux")]
        fn wait(&self, duration: Duration) {
            let state = self.shared.state.lock().unwrap();
            if !self.cancelled() {
                let _ = self.shared.changed.wait_timeout(state, duration).unwrap();
            }
        }
    }

    fn capture(context: &CaptureContext, index: u32) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        return linux::capture(context, index);
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        return native::capture(context, index);
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            let _ = (context, index);
            Err("Screen capture is unsupported on this operating system".into())
        }
    }

    #[derive(Clone, Copy)]
    struct PixelFormat {
        bytes: usize,
        red: u32,
        green: u32,
        blue: u32,
        little_endian: bool,
    }

    impl PixelFormat {
        const RGBA: Self = Self {
            bytes: 4,
            red: 0xff,
            green: 0xff00,
            blue: 0xff0000,
            little_endian: true,
        };
    }

    fn rgb_frame(
        width: u32,
        height: u32,
        stride: usize,
        data: &[u8],
        format: PixelFormat,
    ) -> Result<SourceFrame, String> {
        let row = (width as usize).checked_mul(format.bytes);
        let length = stride
            .checked_mul(height.saturating_sub(1) as usize)
            .and_then(|length| row.and_then(|row| length.checked_add(row)));
        if width == 0
            || height == 0
            || !(1..=4).contains(&format.bytes)
            || row.is_none_or(|row| row > stride)
            || length.is_none_or(|length| length > data.len() || length > MAX_INPUT_BYTES)
            || [format.red, format.green, format.blue].contains(&0)
        {
            return Err("Invalid or oversized screen frame".into());
        }
        let scale = (MAX_WIDTH as f64 / width as f64)
            .min(MAX_HEIGHT as f64 / height as f64)
            .min(1.0);
        let out_width = (width as f64 * scale).floor().max(1.0) as u32;
        let out_height = (height as f64 * scale).floor().max(1.0) as u32;
        let mut pixels = vec![0; out_width as usize * out_height as usize * 3];
        let channels = [format.red, format.green, format.blue].map(|mask| {
            let shift = mask.trailing_zeros();
            (mask, shift, mask >> shift)
        });
        for y in 0..out_height as usize {
            // The display pass expects source textures in bottom-up row order.
            let source_y = (out_height as usize - 1 - y) * height as usize / out_height as usize;
            for x in 0..out_width as usize {
                let source_x = x * width as usize / out_width as usize;
                let offset = source_y * stride + source_x * format.bytes;
                let mut bytes = [0; 4];
                let pixel = if format.little_endian {
                    bytes[..format.bytes].copy_from_slice(&data[offset..offset + format.bytes]);
                    u32::from_le_bytes(bytes)
                } else {
                    bytes[4 - format.bytes..].copy_from_slice(&data[offset..offset + format.bytes]);
                    u32::from_be_bytes(bytes)
                };
                let output = (y * out_width as usize + x) * 3;
                for (channel, (mask, shift, maximum)) in channels.into_iter().enumerate() {
                    let value = (pixel & mask) >> shift;
                    pixels[output + channel] = if maximum == 255 {
                        value as u8
                    } else {
                        ((value as u64 * 255) / maximum as u64) as u8
                    };
                }
            }
        }
        Ok(SourceFrame {
            pixels,
            width: out_width,
            height: out_height,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn frame_conversion_handles_padding_channels_and_row_order() {
            let frame = rgb_frame(
                1,
                2,
                8,
                &[255, 0, 0, 255, 7, 7, 7, 7, 0, 0, 255, 255, 8, 8, 8, 8],
                PixelFormat::RGBA,
            )
            .unwrap();
            assert_eq!(frame.pixels, [0, 0, 255, 255, 0, 0]);
            let frame = rgb_frame(
                1,
                1,
                4,
                &[255, 0, 0, 0],
                PixelFormat {
                    red: 0xff0000,
                    blue: 0xff,
                    ..PixelFormat::RGBA
                },
            )
            .unwrap();
            assert_eq!(frame.pixels, [0, 0, 255]);
            assert!(rgb_frame(2, 2, 8, &[0; 8], PixelFormat::RGBA).is_err());
            assert!(rgb_frame(0, 2, 0, &[], PixelFormat::RGBA).is_err());
            assert_eq!(
                rgb_frame(1, 2, 8, &[255; 12], PixelFormat::RGBA)
                    .unwrap()
                    .pixels,
                [255; 6]
            );
            let frame = rgb_frame(
                1,
                1,
                2,
                &[0xf8, 0],
                PixelFormat {
                    bytes: 2,
                    red: 0xf800,
                    green: 0x7e0,
                    blue: 0x1f,
                    little_endian: false,
                },
            )
            .unwrap();
            assert_eq!(frame.pixels, [255, 0, 0]);
        }

        #[test]
        fn frames_stay_within_capture_size_limits() {
            let frame = rgb_frame(
                2560,
                1440,
                2560 * 4,
                &vec![255; 2560 * 1440 * 4],
                PixelFormat::RGBA,
            )
            .unwrap();
            assert_eq!((frame.width, frame.height), (1280, 720));
            assert!(frame.pixels.iter().all(|pixel| *pixel == 255));
        }

        #[test]
        fn replacement_and_stop_discard_stale_frames_without_touching_other_slots() {
            let mut manager = ScreenManager::new();
            for slot in 0..2 {
                manager.slots[slot] = Some(ScreenSlot {
                    shared: Arc::new(Shared::default()),
                    worker: None,
                });
            }
            let input = manager.slots[0].as_ref().unwrap().shared.clone();
            let old = CaptureContext {
                shared: input.clone(),
                generation: 0,
            };
            let frame = || SourceFrame {
                pixels: vec![1, 2, 3],
                width: 1,
                height: 1,
            };
            old.publish(frame());
            manager.slots[0].as_mut().unwrap().start(1, false);
            old.publish(frame());
            assert!(manager.poll(0).is_none());
            let current = CaptureContext {
                shared: input,
                generation: 1,
            };
            current.publish(frame());
            current.publish(SourceFrame {
                pixels: vec![4, 5, 6],
                ..frame()
            });
            assert_eq!(manager.poll(0).unwrap().pixels, [4, 5, 6]);
            assert!(manager.poll(0).is_none());
            let other = CaptureContext {
                shared: manager.slots[1].as_ref().unwrap().shared.clone(),
                generation: 0,
            };
            other.publish(frame());
            manager.stop(0);
            current.publish(frame());
            assert!(manager.poll(0).is_none());
            assert_eq!(manager.status(0), ScreenStatus::Idle);
            assert!(manager.poll(1).is_some());
        }

        #[test]
        fn a_worker_panic_does_not_make_stop_or_restart_panic() {
            let shared = Arc::new(Shared::default());
            let input = shared.clone();
            let worker = thread::spawn(move || {
                let _state = input.state.lock().unwrap();
                panic!("simulated capture worker failure");
            });
            assert!(worker.join().is_err());
            let mut slot = ScreenSlot {
                shared,
                worker: None,
            };
            slot.stop();
            slot.start(0, false);
            slot.stop();
        }

        #[test]
        fn explicit_reselection_restarts_pending_and_active_captures_of_the_same_screen() {
            let shared = Arc::new(Shared::default());
            let (done, waiting) = std::sync::mpsc::channel::<()>();
            let worker = thread::spawn(move || {
                let _ = waiting.recv();
            });
            let mut manager = ScreenManager::new();
            manager.slots[0] = Some(ScreenSlot {
                shared: shared.clone(),
                worker: Some(worker),
            });
            manager.init_screen(0, 0);
            manager.init_screen(0, 0);
            assert_eq!(shared.generation.load(Ordering::Acquire), 1);
            let pending = CaptureContext {
                shared: shared.clone(),
                generation: 1,
            };
            manager.restart_screen(0, 0);
            assert!(pending.cancelled());
            assert_eq!(shared.generation.load(Ordering::Acquire), 2);
            let active = CaptureContext {
                shared: shared.clone(),
                generation: 2,
            };
            let frame = || SourceFrame {
                pixels: vec![1, 2, 3],
                width: 1,
                height: 1,
            };
            active.publish(frame());
            manager.init_screen(0, 0);
            assert_eq!(shared.generation.load(Ordering::Acquire), 2);
            assert!(shared.state.lock().unwrap().frame.is_some());
            manager.restart_screen(0, 0);
            active.publish(frame());
            assert!(active.cancelled());
            let state = shared.state.lock().unwrap();
            assert_eq!(state.pending, Some((3, 0)));
            assert_eq!(state.status, ScreenStatus::Starting);
            assert!(state.frame.is_none());
            drop(state);
            done.send(()).unwrap();
            manager.slots[0]
                .as_mut()
                .unwrap()
                .worker
                .take()
                .unwrap()
                .join()
                .unwrap();
        }
    }
}

#[cfg(feature = "screen")]
pub use imp::*;
