pub const NUM_SOURCES: usize = 4;

#[derive(Clone)]
pub struct SourceFrame {
    pub pixels: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Use this when crossing between top-down images and bottom-up textures.
pub(crate) fn flip_rows(pixels: &mut [u8], row_bytes: usize, height: usize) {
    for row in 0..height / 2 {
        let (top, bottom) = pixels.split_at_mut((height - 1 - row) * row_bytes);
        top[row * row_bytes..(row + 1) * row_bytes].swap_with_slice(&mut bottom[..row_bytes]);
    }
}

#[cfg(feature = "webcam")]
mod imp {
    use std::sync::Once;
    use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
    use std::thread;
    use std::time::Duration;

    use nokhwa::Camera;
    use nokhwa::pixel_format::RgbFormat;
    use nokhwa::utils::{ApiBackend, CameraIndex, RequestedFormat, RequestedFormatType};

    use super::SourceFrame;

    pub const NUM_SOURCES: usize = super::NUM_SOURCES;

    static INIT: Once = Once::new();

    fn request_permission() {
        INIT.call_once(|| {
            nokhwa::nokhwa_initialize(|granted| {
                if granted {
                    log::info!("camera permission granted");
                } else {
                    log::warn!("camera permission denied");
                }
            });
        });
    }

    #[derive(Debug, Clone, PartialEq)]
    pub enum CameraStatus {
        Idle,
        Opening {
            camera_index: u32,
        },
        Active {
            camera_index: u32,
            camera_name: String,
            width: u32,
            height: u32,
        },
        Error {
            camera_index: u32,
            message: String,
        },
    }

    pub struct CameraInfo {
        pub index: u32,
        pub name: String,
    }

    enum CameraCommand {
        Open(u32),
        Close,
        Shutdown,
    }

    struct CameraSlot {
        command_tx: mpsc::Sender<CameraCommand>,
        frame_rx: Receiver<SourceFrame>,
        status_rx: Receiver<CameraStatus>,
        status: CameraStatus,
        current_camera: Option<u32>,
    }

    impl CameraSlot {
        fn new(slot: usize) -> Self {
            let (cmd_tx, cmd_rx) = mpsc::channel();
            let (frame_tx, frame_rx) = mpsc::sync_channel(2);
            let (status_tx, status_rx) = mpsc::channel();

            thread::Builder::new()
                .name(format!("hydra-cam-{slot}"))
                .spawn(move || slot_thread(slot, cmd_rx, frame_tx, status_tx))
                .expect("spawn camera slot thread");

            Self {
                command_tx: cmd_tx,
                frame_rx,
                status_rx,
                status: CameraStatus::Idle,
                current_camera: None,
            }
        }
    }

    impl Drop for CameraSlot {
        fn drop(&mut self) {
            let _ = self.command_tx.send(CameraCommand::Shutdown);
        }
    }

    #[derive(Default)]
    pub struct SourceManager {
        slots: [Option<CameraSlot>; NUM_SOURCES],
        cached_cameras: Vec<CameraInfo>,
        errors: [Option<String>; NUM_SOURCES],
    }

    impl SourceManager {
        pub fn new() -> Self {
            request_permission();
            let mut mgr = Self::default();
            mgr.refresh_cameras();
            mgr
        }

        pub fn init_cam(&mut self, slot: usize, camera_index: u32) {
            if slot >= NUM_SOURCES {
                return;
            }

            let camera_slot = self.slots[slot].get_or_insert_with(|| CameraSlot::new(slot));

            if camera_slot.current_camera == Some(camera_index) {
                return;
            }

            if camera_slot
                .command_tx
                .send(CameraCommand::Open(camera_index))
                .is_ok()
            {
                camera_slot.current_camera = Some(camera_index);
                camera_slot.status = CameraStatus::Opening { camera_index };
            } else {
                self.slots[slot] = None;
                self.slots[slot] = Some(CameraSlot::new(slot));
                let s = self.slots[slot].as_mut().unwrap();
                let _ = s.command_tx.send(CameraCommand::Open(camera_index));
                s.current_camera = Some(camera_index);
                s.status = CameraStatus::Opening { camera_index };
            }
            self.errors[slot] = None;
        }

        pub fn close_cam(&mut self, slot: usize) {
            if slot >= NUM_SOURCES {
                return;
            }
            if let Some(s) = &mut self.slots[slot] {
                let _ = s.command_tx.send(CameraCommand::Close);
                s.current_camera = None;
            }
        }

        pub fn poll(&mut self, slot: usize) -> Option<SourceFrame> {
            let s = self.slots[slot].as_mut()?;
            let mut latest_frame = None;

            while let Ok(status) = s.status_rx.try_recv() {
                if let CameraStatus::Active { camera_index, .. } = &status {
                    s.current_camera = Some(*camera_index);
                }
                if let CameraStatus::Error {
                    camera_index,
                    message,
                } = &status
                {
                    self.errors[slot] =
                        Some(format!("initCam: s{slot} camera {camera_index}: {message}"));
                    s.current_camera = None;
                }
                s.status = status;
            }
            while let Ok(frame) = s.frame_rx.try_recv() {
                latest_frame = Some(frame);
            }
            latest_frame
        }

        pub fn take_error(&mut self) -> Option<String> {
            self.errors.iter_mut().find_map(Option::take)
        }

        pub fn status(&self, slot: usize) -> &CameraStatus {
            static IDLE: CameraStatus = CameraStatus::Idle;
            if slot >= NUM_SOURCES {
                return &IDLE;
            }
            self.slots[slot].as_ref().map_or(&IDLE, |s| &s.status)
        }

        pub fn refresh_cameras(&mut self) {
            self.cached_cameras = nokhwa::query(ApiBackend::Auto)
                .unwrap_or_default()
                .into_iter()
                .map(|info| {
                    let index = match info.index() {
                        CameraIndex::Index(i) => *i,
                        CameraIndex::String(s) => s.parse().unwrap_or(0),
                    };
                    CameraInfo {
                        index,
                        name: info.human_name().to_string(),
                    }
                })
                .collect();
        }

        pub fn cameras(&self) -> &[CameraInfo] {
            &self.cached_cameras
        }

        pub fn stop(&mut self, slot: usize) {
            if slot < NUM_SOURCES {
                self.slots[slot] = None;
                self.errors[slot] = None;
            }
        }

        pub fn stop_all(&mut self) {
            for i in 0..NUM_SOURCES {
                self.stop(i);
            }
        }
    }

    fn slot_thread(
        slot: usize,
        command_rx: mpsc::Receiver<CameraCommand>,
        frame_tx: SyncSender<SourceFrame>,
        status_tx: mpsc::Sender<CameraStatus>,
    ) {
        let mut camera: Option<Camera> = None;
        let mut active_index: u32 = 0;

        loop {
            let cmd = if camera.is_some() {
                command_rx.try_recv().ok()
            } else {
                match command_rx.recv() {
                    Ok(cmd) => Some(cmd),
                    Err(_) => break,
                }
            };

            match cmd {
                Some(CameraCommand::Open(idx)) => {
                    active_index = idx;
                    if let Some(mut cam) = camera.take() {
                        let _ = cam.stop_stream();
                        drop(cam);
                        thread::sleep(Duration::from_millis(50));
                    }
                    let _ = status_tx.send(CameraStatus::Opening { camera_index: idx });
                    camera = open_camera(slot, idx, &status_tx);
                }
                Some(CameraCommand::Close) => {
                    if let Some(mut cam) = camera.take() {
                        let _ = cam.stop_stream();
                    }
                    let _ = status_tx.send(CameraStatus::Idle);
                }
                Some(CameraCommand::Shutdown) => {
                    if let Some(mut cam) = camera.take() {
                        let _ = cam.stop_stream();
                    }
                    break;
                }
                None => {}
            }

            if let Some(ref mut cam) = camera {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cam.frame()));

                match result {
                    Ok(Ok(buf)) => match buf.decode_image::<RgbFormat>() {
                        Ok(img) => {
                            let width = img.width();
                            let height = img.height();
                            let mut pixels = img.into_raw();
                            // `image::decode_image::<RgbFormat>()` hands back rows in
                            // top-down order on every nokhwa backend we've tested
                            // (confirmed on both macOS/AVFoundation and Linux/V4L2 -
                            // an earlier version of this fix assumed V4L2 didn't need
                            // it, but that was never actually verified and turned out
                            // to be wrong), while the downstream shader's source-
                            // sampling Y-flip (eval.rs, `1.0 - st.y`) expects
                            // bottom-up rows - so without this, the image renders
                            // upside down. Flip the raw rows here to match.
                            flip_rows_vertically(&mut pixels, width, height, 3);
                            let frame = SourceFrame {
                                width,
                                height,
                                pixels,
                            };
                            match frame_tx.try_send(frame) {
                                Ok(()) | Err(TrySendError::Full(_)) => {}
                                Err(TrySendError::Disconnected(_)) => break,
                            }
                        }
                        Err(e) => {
                            log::warn!("slot {slot} decode error: {e}");
                            let _ = status_tx.send(CameraStatus::Error {
                                camera_index: active_index,
                                message: format!("decode error: {e}"),
                            });
                            camera = None;
                        }
                    },
                    Ok(Err(e)) => {
                        let msg = e.to_string();
                        log::warn!("slot {slot} frame error: {msg}");
                        let _ = status_tx.send(CameraStatus::Error {
                            camera_index: active_index,
                            message: msg,
                        });
                        camera = None;
                    }
                    Err(_) => {
                        log::warn!("slot {slot} camera crashed (caught panic)");
                        let _ = status_tx.send(CameraStatus::Error {
                            camera_index: active_index,
                            message: "camera crashed".into(),
                        });
                        camera = None;
                    }
                }

                thread::sleep(Duration::from_millis(16));
            }
        }

        if let Some(mut cam) = camera.take() {
            let _ = cam.stop_stream();
        }
        log::info!("slot {slot} thread exited");
    }

    /// Reverses row order in-place for a tightly-packed `width x height` image
    /// buffer with `channels` bytes per pixel (no padding/stride).
    fn flip_rows_vertically(pixels: &mut [u8], width: u32, height: u32, channels: u32) {
        super::flip_rows(pixels, (width * channels) as usize, height as usize);
    }

    fn try_open(
        index: u32,
        format_type: RequestedFormatType,
    ) -> Result<Camera, nokhwa::NokhwaError> {
        Camera::new(
            CameraIndex::Index(index),
            RequestedFormat::new::<RgbFormat>(format_type),
        )
    }

    fn open_camera(slot: usize, index: u32, tx: &mpsc::Sender<CameraStatus>) -> Option<Camera> {
        let mut camera = match try_open(index, RequestedFormatType::None)
            .or_else(|_| try_open(index, RequestedFormatType::AbsoluteHighestFrameRate))
            .or_else(|_| try_open(index, RequestedFormatType::AbsoluteHighestResolution))
        {
            Ok(c) => c,
            Err(e) => {
                log::warn!("slot {slot}: failed to open camera {index}: {e}");
                let _ = tx.send(CameraStatus::Error {
                    camera_index: index,
                    message: format!("failed to open: {e}"),
                });
                return None;
            }
        };

        if let Err(e) = camera.open_stream() {
            log::warn!("slot {slot}: failed to start camera {index}: {e}");
            let _ = tx.send(CameraStatus::Error {
                camera_index: index,
                message: format!("failed to start stream: {e}"),
            });
            return None;
        }

        let name = camera.info().human_name().to_string();
        let res = camera.resolution();
        log::info!(
            "slot {slot}: camera {index} ({name}) started at {}x{}",
            res.width(),
            res.height()
        );

        let _ = tx.send(CameraStatus::Active {
            camera_index: index,
            camera_name: name,
            width: res.width(),
            height: res.height(),
        });

        Some(camera)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn camera_errors_survive_a_full_frame_queue_and_allow_retry() {
            let (command_tx, command_rx) = mpsc::channel();
            let (frame_tx, frame_rx) = mpsc::sync_channel(2);
            let (status_tx, status_rx) = mpsc::channel();
            let mut manager = SourceManager::default();
            manager.slots[0] = Some(CameraSlot {
                command_tx,
                frame_rx,
                status_rx,
                status: CameraStatus::Opening { camera_index: 0 },
                current_camera: Some(0),
            });
            for _ in 0..2 {
                frame_tx
                    .try_send(SourceFrame {
                        pixels: vec![0; 3],
                        width: 1,
                        height: 1,
                    })
                    .ok()
                    .unwrap();
            }
            status_tx
                .send(CameraStatus::Error {
                    camera_index: 0,
                    message: "camera unavailable".into(),
                })
                .unwrap();
            manager.poll(0);
            assert!(matches!(manager.status(0), CameraStatus::Error { .. }));
            assert_eq!(
                manager.take_error().as_deref(),
                Some("initCam: s0 camera 0: camera unavailable")
            );
            assert!(manager.take_error().is_none());
            manager.init_cam(0, 0);
            assert!(matches!(command_rx.try_recv(), Ok(CameraCommand::Open(0))));
            assert!(matches!(manager.status(0), CameraStatus::Opening { .. }));
        }
    }
}

#[cfg(feature = "webcam")]
pub use imp::*;

#[cfg(test)]
mod row_tests {
    use super::flip_rows;

    #[test]
    fn row_reversal_preserves_rgb_rgba_and_odd_middle_rows() {
        for (row_bytes, height, mut pixels, expected) in [
            (
                6,
                3,
                (1..=18).collect::<Vec<u8>>(),
                (13..=18).chain(7..=12).chain(1..=6).collect(),
            ),
            (8, 2, (1..=16).collect(), (9..=16).chain(1..=8).collect()),
            (3, 1, vec![1, 2, 3], vec![1, 2, 3]),
            (0, 0, vec![], vec![]),
        ] {
            flip_rows(&mut pixels, row_bytes, height);
            assert_eq!(pixels, expected);
        }
    }
}
