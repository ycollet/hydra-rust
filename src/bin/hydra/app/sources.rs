use hydra_rust::eval::SourceRequest;

pub(super) fn apply_request(
    request: &SourceRequest,
    #[cfg(feature = "webcam")] cameras: &mut hydra_rust::source::SourceManager,
    #[cfg(feature = "image_url")] images: &mut hydra_rust::imageload::ImageManager,
    #[cfg(feature = "video")] videos: &mut hydra_rust::video::VideoManager,
    #[cfg(feature = "stream")] streams: &mut hydra_rust::stream::StreamManager,
    #[cfg(feature = "screen")] screens: &mut hydra_rust::screen::ScreenManager,
) -> Option<usize> {
    let slot = match request {
        #[cfg(feature = "screen")]
        SourceRequest::InitScreen { slot, .. } => *slot,
        #[cfg(feature = "webcam")]
        SourceRequest::InitCam { slot, .. } => *slot,
        #[cfg(feature = "image_url")]
        SourceRequest::InitImage { slot, .. } | SourceRequest::InitGif { slot, .. } => *slot,
        #[cfg(feature = "video")]
        SourceRequest::InitVideo { slot, .. } => *slot,
        #[cfg(feature = "stream")]
        SourceRequest::InitStream { slot, .. } => *slot,
    };
    #[cfg(feature = "image_url")]
    let defer_replacement = matches!(
        request,
        SourceRequest::InitImage { .. } | SourceRequest::InitGif { .. }
    );
    #[cfg(not(feature = "image_url"))]
    let defer_replacement = false;
    if !defer_replacement {
        #[cfg(feature = "webcam")]
        if !matches!(request, SourceRequest::InitCam { .. }) {
            cameras.stop(slot);
        }
        #[cfg(feature = "image_url")]
        images.stop(slot);
        #[cfg(feature = "video")]
        if !matches!(request, SourceRequest::InitVideo { .. }) {
            videos.stop(slot);
        }
        #[cfg(feature = "stream")]
        if !matches!(request, SourceRequest::InitStream { .. }) {
            streams.stop(slot);
        }
        #[cfg(feature = "screen")]
        if !matches!(request, SourceRequest::InitScreen { .. }) {
            screens.stop(slot);
        }
    }
    match request {
        #[cfg(feature = "screen")]
        SourceRequest::InitScreen { screen_index, .. } => screens.init_screen(slot, *screen_index),
        #[cfg(feature = "webcam")]
        SourceRequest::InitCam { camera_index, .. } => cameras.init_cam(slot, *camera_index),
        #[cfg(feature = "image_url")]
        SourceRequest::InitImage { url, .. } => images.init_image(slot, url.clone()),
        #[cfg(feature = "image_url")]
        SourceRequest::InitGif { url, .. } => images.init_gif(slot, url.clone()),
        #[cfg(feature = "video")]
        SourceRequest::InitVideo { url, .. } => videos.init_video(slot, url.clone()),
        #[cfg(feature = "stream")]
        SourceRequest::InitStream { addr, .. } => streams.init_stream(slot, addr.clone()),
    }
    (!defer_replacement).then_some(slot)
}

#[cfg(feature = "image_url")]
pub(super) fn poll_image<T>(
    images: &mut hydra_rust::imageload::ImageManager,
    slot: usize,
    consume: impl FnOnce(&hydra_rust::source::SourceFrame) -> T,
    #[cfg(feature = "webcam")] cameras: &mut hydra_rust::source::SourceManager,
    #[cfg(feature = "video")] videos: &mut hydra_rust::video::VideoManager,
    #[cfg(feature = "stream")] streams: &mut hydra_rust::stream::StreamManager,
    #[cfg(feature = "screen")] screens: &mut hydra_rust::screen::ScreenManager,
) -> Option<T> {
    // Failed downloads must not interrupt the source currently feeding this slot.
    images.poll_with(slot, |frame| {
        #[cfg(feature = "webcam")]
        cameras.stop(slot);
        #[cfg(feature = "video")]
        videos.stop(slot);
        #[cfg(feature = "stream")]
        streams.stop(slot);
        #[cfg(feature = "screen")]
        screens.stop(slot);
        consume(frame)
    })
}

#[cfg(all(test, feature = "image_url", feature = "video"))]
mod tests {
    use super::*;
    use std::io::{BufRead, Write};
    use std::net::{SocketAddr, TcpListener};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    #[derive(Default)]
    struct Inputs {
        #[cfg(feature = "screen")]
        screens: hydra_rust::screen::ScreenManager,
        #[cfg(feature = "webcam")]
        cameras: hydra_rust::source::SourceManager,
        images: hydra_rust::imageload::ImageManager,
        videos: hydra_rust::video::VideoManager,
        #[cfg(feature = "stream")]
        streams: hydra_rust::stream::StreamManager,
    }

    impl Inputs {
        fn apply(&mut self, request: SourceRequest) {
            apply_request(
                &request,
                #[cfg(feature = "webcam")]
                &mut self.cameras,
                &mut self.images,
                &mut self.videos,
                #[cfg(feature = "stream")]
                &mut self.streams,
                #[cfg(feature = "screen")]
                &mut self.screens,
            );
        }

        fn poll_image(&mut self, slot: usize) -> Option<hydra_rust::source::SourceFrame> {
            poll_image(
                &mut self.images,
                slot,
                Clone::clone,
                #[cfg(feature = "webcam")]
                &mut self.cameras,
                &mut self.videos,
                #[cfg(feature = "stream")]
                &mut self.streams,
                #[cfg(feature = "screen")]
                &mut self.screens,
            )
        }
    }

    struct Fixture {
        directory: PathBuf,
        address: SocketAddr,
        stopped: Arc<AtomicBool>,
        server: Option<std::thread::JoinHandle<()>>,
    }

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let directory = std::env::temp_dir().join(format!(
                "hydra-source-replacement-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&directory).unwrap();
            image::RgbImage::from_pixel(16, 16, image::Rgb([0, 0, 255]))
                .save(directory.join("image.png"))
                .unwrap();
            {
                let file = std::fs::File::create(directory.join("video.gif")).unwrap();
                let mut encoder = image::codecs::gif::GifEncoder::new(file);
                encoder
                    .set_repeat(image::codecs::gif::Repeat::Infinite)
                    .unwrap();
                for red in [128, 255] {
                    encoder
                        .encode_frame(image::Frame::from_parts(
                            image::RgbaImage::from_pixel(16, 16, image::Rgba([red, 0, 0, 255])),
                            0,
                            0,
                            image::Delay::from_numer_denom_ms(100, 1),
                        ))
                        .unwrap();
                }
            }
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let address = listener.local_addr().unwrap();
            let stopped = Arc::new(AtomicBool::new(false));
            let stop = stopped.clone();
            let root = directory.clone();
            let server = std::thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    let (mut socket, _) = match listener.accept() {
                        Ok(connection) => connection,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(10));
                            continue;
                        }
                        Err(error) => panic!("test HTTP listener failed: {error}"),
                    };
                    socket
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    socket
                        .set_write_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut request = String::new();
                    std::io::BufReader::new(&socket)
                        .read_line(&mut request)
                        .unwrap();
                    let name = match request.split_whitespace().nth(1).unwrap() {
                        "/image.png" => "image.png",
                        "/video.gif" => "video.gif",
                        "/missing.png" => {
                            socket
                                .write_all(
                                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                )
                                .unwrap();
                            continue;
                        }
                        other => panic!("unexpected test HTTP path: {other}"),
                    };
                    let bytes = std::fs::read(root.join(name)).unwrap();
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        bytes.len()
                    )
                    .unwrap();
                    socket.write_all(&bytes).unwrap();
                }
            });
            Self {
                directory,
                address,
                stopped,
                server: Some(server),
            }
        }

        fn url(&self, name: &str) -> String {
            self.directory.join(name).to_str().unwrap().to_owned()
        }

        fn image_url(&self, name: &str) -> String {
            format!("http://{}/{name}", self.address)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.stopped.store(true, Ordering::Release);
            self.server.take().unwrap().join().unwrap();
            std::fs::remove_file(self.directory.join("video.gif")).unwrap();
            std::fs::remove_file(self.directory.join("image.png")).unwrap();
            std::fs::remove_dir(&self.directory).unwrap();
        }
    }

    fn wait_frame(
        mut poll: impl FnMut() -> Option<hydra_rust::source::SourceFrame>,
    ) -> hydra_rust::source::SourceFrame {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(frame) = poll() {
                return frame;
            }
            assert!(Instant::now() < deadline, "source did not produce a frame");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn replacing_video_with_image_stops_only_that_slots_decoder() {
        if !ffmpeg_sidecar::command::ffmpeg_is_installed() {
            eprintln!("Skipping video replacement regression: ffmpeg is unavailable");
            return;
        }
        let fixture = Fixture::new();
        let mut inputs = Inputs::default();
        for slot in [0, 1] {
            inputs.apply(SourceRequest::InitVideo {
                slot,
                url: fixture.url("video.gif"),
            });
            wait_frame(|| inputs.videos.poll(slot));
        }
        inputs.apply(SourceRequest::InitImage {
            slot: 0,
            url: fixture.image_url("image.png"),
        });
        wait_frame(|| inputs.videos.poll(0));
        let image = wait_frame(|| {
            assert!(inputs.images.take_error().is_none());
            inputs.poll_image(0)
        });
        assert_eq!(&image.pixels[..3], &[0, 0, 255]);
        wait_frame(|| inputs.videos.poll(1));
        assert!(inputs.videos.poll(0).is_none());

        inputs.apply(SourceRequest::InitGif {
            slot: 0,
            url: fixture.image_url("video.gif"),
        });
        wait_frame(|| inputs.poll_image(0));
        inputs.apply(SourceRequest::InitVideo {
            slot: 0,
            url: fixture.url("video.gif"),
        });
        wait_frame(|| {
            assert!(inputs.images.poll(0).is_none());
            inputs.videos.poll(0)
        });
    }

    #[test]
    fn failed_image_download_preserves_live_source_and_reports_error() {
        if !ffmpeg_sidecar::command::ffmpeg_is_installed() {
            eprintln!("Skipping video replacement regression: ffmpeg is unavailable");
            return;
        }
        let fixture = Fixture::new();
        let mut inputs = Inputs::default();
        inputs.apply(SourceRequest::InitVideo {
            slot: 0,
            url: fixture.url("video.gif"),
        });
        wait_frame(|| inputs.videos.poll(0));
        inputs.apply(SourceRequest::InitImage {
            slot: 0,
            url: fixture.image_url("missing.png"),
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let error = loop {
            assert!(inputs.poll_image(0).is_none());
            if let Some(error) = inputs.images.take_error() {
                break error;
            }
            assert!(Instant::now() < deadline, "download error was not reported");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(
            error.contains("initImage") && error.contains("404"),
            "{error}"
        );
        wait_frame(|| inputs.videos.poll(0));
        assert!(inputs.images.take_error().is_none());
    }
}
