//! Receives a video stream from another hydra-rust instance for
//! `initStream()` (see eval.rs), delivering it through the same
//! texture-slot upload path webcam/image/GIF/video frames use
//! (`ShaderRenderer::upload_source`, see renderer.rs).
//!
//! This is **not** interoperable with real hydra.js's own `initStream`/
//! `pb.setName()` - that feature is itself currently broken in the live
//! hydra.js editor (its signaling server hasn't been touched since 2024),
//! its wire protocol (`socket.io` + `simple-peer`) is bespoke and
//! undocumented, and there is no real-world session to target even if it
//! weren't. This is a **hydra-rust-to-hydra-rust** feature instead: one
//! instance runs the `examples/webrtc_broadcast.rs` companion tool (not a
//! Rhai function - see that file), the other calls `s0.initStream("host:port")`
//! to receive it.
//!
//! Signaling is a single direct TCP connection rather than a relay server -
//! this instance connects to `addr` (the broadcaster must already be
//! listening there), reads one SDP offer, sends back one SDP answer once
//! its own ICE candidate gathering completes (non-trickle ICE - simpler
//! than juggling a live signaling channel for individual candidates), then
//! the TCP connection's job is done; actual media flows over the
//! separately-negotiated ICE/UDP path.
//!
//! **No STUN server** - deliberately, found via real end-to-end testing,
//! not just theory: a public STUN server makes the ICE agent gather a
//! server-reflexive candidate (this machine's public NAT address) alongside
//! its host candidates, and on this network that public candidate got
//! selected over the working host/loopback one, breaking the connection
//! outright (`Message too long`, since the write path to that address
//! wasn't actually usable here). This project's target use case - two
//! hydra-rust instances given each other's direct IP:port, typically on the
//! same LAN or even the same machine - never needs NAT traversal at all;
//! host candidates alone connect directly. Traversing separate NATs over
//! the open internet is out of scope for this direct-address design (it
//! would need a TURN relay, not just STUN, to be reliable anyway).
//!
//! Video is always VP8 (the only codec this module registers, since both
//! ends are always hydra-rust - there's no browser to inter-negotiate
//! with). `webrtc-rs` itself never decodes video to pixels (confirmed
//! against its own examples - it only handles ICE/DTLS/SRTP transport and
//! RTP relaying), so decoding reuses the same standalone `ffmpeg`
//! subprocess `video.rs` already depends on: incoming RTP packets are
//! relayed verbatim to a local UDP socket that `ffmpeg` listens on (told
//! the negotiated codec/payload type via a small generated SDP file), and
//! `ffmpeg`'s decoded `rawvideo` output is read exactly like
//! `VideoManager::init_video` already does. `ffmpeg` is always the codec
//! engine; `webrtc-rs` is always just the transport - this feature adds no
//! second video-codec library on top of the one hydra-rust already needs.

#[cfg(feature = "stream")]
mod imp {
    use std::future::{Future, poll_fn};
    use std::net::UdpSocket;
    use std::pin::pin;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::task::Poll;
    use std::thread;
    use std::time::{Duration, Instant};

    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpStream;

    use ffmpeg_sidecar::command::FfmpegCommand;
    use rtc::interceptor::Registry;
    use rtc::peer_connection::configuration::RTCConfigurationBuilder;
    use rtc::peer_connection::configuration::interceptor_registry::register_default_interceptors;
    use rtc::peer_connection::configuration::media_engine::{MIME_TYPE_VP8, MediaEngine};
    use rtc::peer_connection::sdp::RTCSessionDescription;
    use rtc::rtp_transceiver::rtp_sender::{RTCRtpCodec, RTCRtpCodecParameters, RtpCodecKind};
    use rtc::rtp_transceiver::{RTCRtpTransceiverDirection, RTCRtpTransceiverInit};
    use rtc::shared::marshal::Marshal;
    use webrtc::media_stream::track_remote::{TrackRemote, TrackRemoteEvent};
    use webrtc::peer_connection::{
        PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCIceGatheringState,
        RTCPeerConnectionState,
    };
    use webrtc::runtime::{AsyncUdpSocket, Runtime, Sender, channel};

    use crate::source::{NUM_SOURCES, SourceFrame};

    pub const VP8_PAYLOAD_TYPE: u8 = 96;
    pub const VP8_CLOCK_RATE: u32 = 90000;

    pub fn vp8_media_engine() -> Result<(MediaEngine, Registry), String> {
        let mut media_engine = MediaEngine::default();
        let video_codec = RTCRtpCodecParameters {
            rtp_codec: RTCRtpCodec {
                mime_type: MIME_TYPE_VP8.to_owned(),
                clock_rate: VP8_CLOCK_RATE,
                channels: 0,
                sdp_fmtp_line: "".to_owned(),
                rtcp_feedback: vec![],
            },
            payload_type: VP8_PAYLOAD_TYPE,
        };
        media_engine
            .register_codec(video_codec, RtpCodecKind::Video)
            .map_err(|e| e.to_string())?;
        let registry = register_default_interceptors(Registry::new(), &mut media_engine)
            .map_err(|e| e.to_string())?;
        Ok((media_engine, registry))
    }

    /// No ICE (STUN/TURN) servers - see the module doc comment for why:
    /// this feature's direct-address design never needs NAT traversal, and
    /// a STUN server actively broke connectivity in real testing on this
    /// network (a server-reflexive candidate got selected over the working
    /// host one).
    pub fn ice_config() -> RTCConfigurationBuilder {
        RTCConfigurationBuilder::new()
    }

    /// A one-shot SDP file describing an incoming RTP/VP8 stream on
    /// `127.0.0.1:<port>`, for `ffmpeg` to listen on and decode - written
    /// once per `init_stream` call into the OS temp directory.
    pub(crate) fn write_rtp_sdp_file(port: u16) -> std::io::Result<std::path::PathBuf> {
        let path = std::env::temp_dir().join(format!("hydra-rust-stream-{port}.sdp"));
        let sdp = format!(
            "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=hydra-rust\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=video {port} RTP/AVP {VP8_PAYLOAD_TYPE}\r\na=rtpmap:{VP8_PAYLOAD_TYPE} VP8/{VP8_CLOCK_RATE}\r\n"
        );
        std::fs::write(&path, sdp)?;
        Ok(path)
    }

    struct StreamSlot {
        stop_tx: Option<tokio::sync::oneshot::Sender<()>>,
        latest: Arc<Mutex<Option<SourceFrame>>>,
        worker: Option<ReceiverWorker>,
    }

    struct ReceiverJob {
        addr: String,
        latest: Arc<Mutex<Option<SourceFrame>>>,
        stop_rx: tokio::sync::oneshot::Receiver<()>,
    }

    #[derive(Default)]
    struct ReceiverCommands {
        pending: Mutex<Option<ReceiverJob>>,
        wake: Condvar,
        stopped: AtomicBool,
    }

    struct ReceiverWorker {
        commands: Arc<ReceiverCommands>,
        thread: Option<thread::JoinHandle<()>>,
    }

    impl ReceiverWorker {
        fn new(slot: usize) -> Result<Self, String> {
            let commands = Arc::new(ReceiverCommands::default());
            let shared = commands.clone();
            let thread = thread::Builder::new()
                .name(format!("hydra-stream-{slot}"))
                .spawn(move || {
                    let Some(runtime) = webrtc::runtime::default_runtime() else {
                        log::warn!("initStream: no async runtime available");
                        return;
                    };
                    loop {
                        let mut pending = shared.pending.lock().unwrap();
                        while pending.is_none() && !shared.stopped.load(Ordering::Acquire) {
                            pending = shared.wake.wait(pending).unwrap();
                        }
                        if shared.stopped.load(Ordering::Acquire) {
                            break;
                        }
                        let job = pending.take().unwrap();
                        drop(pending);
                        run_receiver(job.addr, job.latest, job.stop_rx, runtime.clone());
                    }
                })
                .map_err(|error| format!("spawn stream worker: {error}"))?;
            Ok(Self {
                commands,
                thread: Some(thread),
            })
        }
    }

    impl Drop for ReceiverWorker {
        fn drop(&mut self) {
            let mut pending = self.commands.pending.lock().unwrap();
            self.commands.stopped.store(true, Ordering::Release);
            *pending = None;
            self.commands.wake.notify_one();
            drop(pending);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    impl StreamSlot {
        fn stop(&mut self) {
            if let Some(tx) = self.stop_tx.take() {
                let _ = tx.send(());
            }
            if let Some(worker) = &self.worker {
                *worker.commands.pending.lock().unwrap() = None;
            }
            self.latest = Arc::new(Mutex::new(None));
        }
    }

    impl Drop for StreamSlot {
        fn drop(&mut self) {
            self.stop();
        }
    }

    #[derive(Default)]
    pub struct StreamManager {
        slots: [Option<StreamSlot>; NUM_SOURCES],
        warned_missing_ffmpeg: bool,
    }

    impl StreamManager {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn init_stream(&mut self, slot: usize, addr: String) {
            if slot >= NUM_SOURCES {
                return;
            }
            if !ffmpeg_sidecar::command::ffmpeg_is_installed() {
                if !self.warned_missing_ffmpeg {
                    self.warned_missing_ffmpeg = true;
                    log::warn!(
                        "initStream: `ffmpeg` was not found on PATH - install it \
                         (e.g. `brew install ffmpeg`, `apt install ffmpeg`) to decode incoming streams"
                    );
                }
                return;
            }

            self.queue_stream(slot, addr);
        }

        fn queue_stream(&mut self, slot: usize, addr: String) {
            // Each slot keeps one worker and replaces only its pending request.
            self.stop(slot);
            if self.slots[slot].is_none() {
                let worker = match ReceiverWorker::new(slot) {
                    Ok(worker) => worker,
                    Err(error) => {
                        log::warn!("initStream: {error}");
                        return;
                    }
                };
                self.slots[slot] = Some(StreamSlot {
                    stop_tx: None,
                    latest: Arc::new(Mutex::new(None)),
                    worker: Some(worker),
                });
            }
            let latest = Arc::new(Mutex::new(None));
            let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
            let stream = self.slots[slot].as_mut().unwrap();
            stream.stop_tx = Some(stop_tx);
            stream.latest = latest.clone();
            let worker = stream.worker.as_ref().unwrap();
            *worker.commands.pending.lock().unwrap() = Some(ReceiverJob {
                addr,
                latest,
                stop_rx,
            });
            worker.commands.wake.notify_one();
        }

        /// Returns the newest decoded frame for `slot`, if the background
        /// decode pipeline has produced one since the last call.
        pub fn poll(&mut self, slot: usize) -> Option<SourceFrame> {
            self.slots
                .get(slot)?
                .as_ref()?
                .latest
                .lock()
                .unwrap()
                .take()
        }

        pub fn stop(&mut self, slot: usize) {
            if let Some(Some(stream)) = self.slots.get_mut(slot) {
                stream.stop();
            }
        }

        /// Stops every active stream - called on app exit, mirroring
        /// `VideoManager::stop_all`.
        pub fn stop_all(&mut self) {
            for slot in self.slots.iter_mut().flatten() {
                slot.stop();
            }
        }
    }

    struct Handler {
        runtime: Arc<dyn Runtime>,
        gather_complete_tx: Sender<()>,
        connected_tx: Sender<()>,
        rtp_forward_addr: std::net::SocketAddr,
        stopped: Arc<AtomicBool>,
    }

    #[async_trait::async_trait]
    impl PeerConnectionEventHandler for Handler {
        async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
            if state == RTCIceGatheringState::Complete {
                let _ = self.gather_complete_tx.try_send(());
            }
        }

        async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
            log::info!("initStream: connection state {state}");
            if state == RTCPeerConnectionState::Connected {
                let _ = self.connected_tx.try_send(());
            }
        }

        async fn on_track(&self, track: Arc<dyn TrackRemote>) {
            if self.stopped.load(Ordering::Acquire) {
                return;
            }
            let forward_addr = self.rtp_forward_addr;
            let std_sock = match UdpSocket::bind("127.0.0.1:0") {
                Ok(s) => s,
                Err(e) => {
                    log::warn!("initStream: failed to bind RTP-forward socket: {e}");
                    return;
                }
            };
            let sock: Arc<dyn AsyncUdpSocket> = match self.runtime.wrap_udp_socket(std_sock) {
                Ok(s) => s,
                Err(e) => {
                    log::warn!("initStream: failed to wrap RTP-forward socket: {e}");
                    return;
                }
            };
            let stopped = self.stopped.clone();
            let runtime = self.runtime.clone();
            self.runtime.spawn(Box::pin(async move {
                let _ = race_cancel(
                    async {
                        let mut buf = vec![0u8; 1500];
                        while let Some(evt) = track.poll().await {
                            if let TrackRemoteEvent::OnRtpPacket(packet) = evt
                                && let Ok(n) = packet.marshal_to(&mut buf)
                                && sock.send_to(&buf[..n], forward_addr).await.is_err()
                            {
                                break;
                            }
                        }
                    },
                    runtime.as_ref(),
                    || stopped.load(Ordering::Acquire),
                    None,
                )
                .await;
            }));
        }
    }

    /// Runs on its own dedicated OS thread (one per active slot) - owns a
    /// `webrtc-rs` runtime for as long as the stream is active, mirroring
    /// the "one thread owns one continuous resource" shape already used
    /// for the camera/audio/MIDI/video managers.
    fn run_receiver(
        addr: String,
        latest: Arc<Mutex<Option<SourceFrame>>>,
        stop_rx: tokio::sync::oneshot::Receiver<()>,
        runtime: Arc<dyn Runtime>,
    ) {
        let runtime_for_session = runtime.clone();
        runtime.block_on(Box::pin(async move {
            if let Err(e) = receive_session(addr, latest, runtime_for_session, stop_rx).await {
                log::warn!("initStream: session ended: {e}");
            }
        }));
    }

    async fn receive_session(
        addr: String,
        latest: Arc<Mutex<Option<SourceFrame>>>,
        runtime: Arc<dyn Runtime>,
        mut stop_rx: tokio::sync::oneshot::Receiver<()>,
    ) -> Result<(), String> {
        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        let stream = cancellable(
            TcpStream::connect(&addr),
            runtime.as_ref(),
            &mut stop_rx,
            Some(deadline),
        )
        .await?
        .map_err(|error| format!("connect to {addr}: {error}"))?;
        let mut reader = BufReader::new(stream);
        let mut offer_line = String::new();
        cancellable(
            (&mut reader)
                .take(MAX_SDP_BYTES + 1)
                .read_line(&mut offer_line),
            runtime.as_ref(),
            &mut stop_rx,
            Some(deadline),
        )
        .await?
        .map_err(|error| format!("read offer: {error}"))?;
        if offer_line.len() as u64 > MAX_SDP_BYTES || !offer_line.ends_with('\n') {
            return Err("Invalid or oversized stream offer".into());
        }
        let offer: RTCSessionDescription = serde_json::from_str(offer_line.trim())
            .map_err(|error| format!("parse offer: {error}"))?;

        let (media_engine, registry) = vp8_media_engine()?;
        let config = ice_config().build();

        let (gather_complete_tx, mut gather_complete_rx) = channel::<()>(1);
        let (connected_tx, mut connected_rx) = channel::<()>(1);

        // The RTP-forwarding port is chosen up front so the ffmpeg SDP file
        // (below) can name it before any packets arrive.
        let rtp_port = pick_udp_port().map_err(|e| format!("pick RTP port: {e}"))?;
        let rtp_forward_addr: std::net::SocketAddr = format!("127.0.0.1:{rtp_port}")
            .parse()
            .map_err(|e: std::net::AddrParseError| e.to_string())?;

        let handler = Arc::new(Handler {
            runtime: runtime.clone(),
            gather_complete_tx,
            connected_tx,
            rtp_forward_addr,
            stopped: Arc::new(AtomicBool::new(false)),
        });

        let peer_connection = cancellable(
            PeerConnectionBuilder::new()
                .with_configuration(config)
                .with_media_engine(media_engine)
                .with_interceptor_registry(registry)
                .with_handler(Arc::clone(&handler) as Arc<dyn PeerConnectionEventHandler>)
                .with_runtime(runtime.clone())
                .with_udp_addrs(vec!["0.0.0.0:0".to_string()])
                .build(),
            runtime.as_ref(),
            &mut stop_rx,
            Some(deadline),
        )
        .await?
        .map_err(|e| format!("build peer connection: {e}"))?;

        let setup = cancellable(
            async {
                peer_connection
                    .add_transceiver_from_kind(
                        RtpCodecKind::Video,
                        Some(RTCRtpTransceiverInit {
                            direction: RTCRtpTransceiverDirection::Recvonly,
                            ..Default::default()
                        }),
                    )
                    .await
                    .map_err(|e| format!("add recvonly transceiver: {e}"))?;

                peer_connection
                    .set_remote_description(offer)
                    .await
                    .map_err(|e| format!("set remote description: {e}"))?;
                let answer = peer_connection
                    .create_answer(None)
                    .await
                    .map_err(|e| format!("create answer: {e}"))?;
                peer_connection
                    .set_local_description(answer)
                    .await
                    .map_err(|e| format!("set local description: {e}"))?;

                gather_complete_rx
                    .recv()
                    .await
                    .ok_or("ICE gathering channel closed")?;
                let local_desc = peer_connection
                    .local_description()
                    .await
                    .ok_or_else(|| "no local description after ICE gathering".to_string())?;
                let answer_json = serde_json::to_string(&local_desc).map_err(|e| e.to_string())?;
                reader
                    .get_mut()
                    .write_all(format!("{answer_json}\n").as_bytes())
                    .await
                    .map_err(|error| format!("write answer: {error}"))?;

                // Only spin up ffmpeg once the connection actually comes up - no
                // point decoding a stream that never arrives.
                connected_rx
                    .recv()
                    .await
                    .ok_or("Connection channel closed")?;
                Ok::<(), String>(())
            },
            runtime.as_ref(),
            &mut stop_rx,
            Some(deadline),
        )
        .await
        .and_then(|result| result);
        let result = match setup {
            Ok(()) => match spawn_ffmpeg_decoder(rtp_port, latest) {
                Ok(ffmpeg_child) => {
                    let _ = stop_rx.await;
                    drop(ffmpeg_child);
                    Ok(())
                }
                Err(error) => Err(error),
            },
            Err(error) => Err(error),
        };
        handler.stopped.store(true, Ordering::Release);
        let _ = webrtc::runtime::timeout(runtime.as_ref(), CLOSE_TIMEOUT, peer_connection.close())
            .await;
        result
    }

    const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
    const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
    const MAX_SDP_BYTES: u64 = 1024 * 1024;

    async fn cancellable<T>(
        operation: impl Future<Output = T>,
        runtime: &dyn Runtime,
        stop_rx: &mut tokio::sync::oneshot::Receiver<()>,
        deadline: Option<Instant>,
    ) -> Result<T, String> {
        race_cancel(
            operation,
            runtime,
            || match stop_rx.try_recv() {
                Ok(()) | Err(tokio::sync::oneshot::error::TryRecvError::Closed) => true,
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => false,
            },
            deadline,
        )
        .await
    }

    async fn race_cancel<T>(
        operation: impl Future<Output = T>,
        runtime: &dyn Runtime,
        mut cancelled: impl FnMut() -> bool,
        deadline: Option<Instant>,
    ) -> Result<T, String> {
        let mut operation = pin!(operation);
        let mut cancellation = pin!(async {
            loop {
                if cancelled() {
                    return "Stream cancelled";
                }
                if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                    return "Stream handshake timed out";
                }
                runtime.sleep(Duration::from_millis(20)).await;
            }
        });
        poll_fn(|cx| {
            if let Poll::Ready(reason) = cancellation.as_mut().poll(cx) {
                return Poll::Ready(Err(reason.to_string()));
            }
            operation.as_mut().poll(cx).map(Ok)
        })
        .await
    }

    fn pick_udp_port() -> std::io::Result<u16> {
        Ok(UdpSocket::bind("127.0.0.1:0")?.local_addr()?.port())
    }

    struct Decoder {
        child: ffmpeg_sidecar::child::FfmpegChild,
        thread: Option<thread::JoinHandle<()>>,
        sdp_path: std::path::PathBuf,
    }

    impl Drop for Decoder {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
            let _ = std::fs::remove_file(&self.sdp_path);
        }
    }

    fn spawn_ffmpeg_decoder(
        rtp_port: u16,
        latest: Arc<Mutex<Option<SourceFrame>>>,
    ) -> Result<Decoder, String> {
        let sdp_path = write_rtp_sdp_file(rtp_port).map_err(|e| format!("write SDP file: {e}"))?;

        let mut command = FfmpegCommand::new();
        command
            .args(["-protocol_whitelist", "file,udp,rtp"])
            .input(sdp_path.to_string_lossy().as_ref())
            .rawvideo();

        let child = command.spawn().map_err(|error| {
            let _ = std::fs::remove_file(&sdp_path);
            format!("spawn ffmpeg: {error}")
        })?;
        let mut decoder = Decoder {
            child,
            thread: None,
            sdp_path,
        };
        let iter = decoder
            .child
            .iter()
            .map_err(|error| format!("read ffmpeg output: {error}"))?;

        decoder.thread = Some(
            thread::Builder::new()
                .name(format!("hydra-stream-decode-{rtp_port}"))
                .spawn(move || {
                    for frame in iter.filter_frames() {
                        let source_frame = SourceFrame {
                            pixels: frame.data,
                            width: frame.width,
                            height: frame.height,
                        };
                        *latest.lock().unwrap() = Some(source_frame);
                    }
                })
                .map_err(|error| format!("spawn stream-decode thread: {error}"))?,
        );

        Ok(decoder)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn setup_waits_observe_cancellation_closed_senders_and_deadlines() {
            let runtime = webrtc::runtime::default_runtime().unwrap();
            let session_runtime = runtime.clone();
            runtime.block_on(Box::pin(async move {
                let (sender, mut receiver) = tokio::sync::oneshot::channel();
                sender.send(()).unwrap();
                assert!(
                    cancellable(
                        std::future::pending::<()>(),
                        session_runtime.as_ref(),
                        &mut receiver,
                        None
                    )
                    .await
                    .unwrap_err()
                    .contains("cancelled")
                );
                let (sender, mut receiver) = tokio::sync::oneshot::channel();
                assert!(
                    cancellable(
                        std::future::pending::<()>(),
                        session_runtime.as_ref(),
                        &mut receiver,
                        Some(Instant::now())
                    )
                    .await
                    .unwrap_err()
                    .contains("timed out")
                );
                assert_eq!(
                    cancellable(
                        std::future::ready(42),
                        session_runtime.as_ref(),
                        &mut receiver,
                        None
                    )
                    .await
                    .unwrap(),
                    42
                );
                drop(sender);
                assert!(
                    cancellable(
                        std::future::pending::<()>(),
                        session_runtime.as_ref(),
                        &mut receiver,
                        None
                    )
                    .await
                    .unwrap_err()
                    .contains("cancelled")
                );
            }));
        }

        #[test]
        fn replacement_and_stop_reuse_one_worker_and_isolate_frame_slots() {
            let mut manager = StreamManager::new();
            manager.queue_stream(0, "127.0.0.1:1".into());
            let slot = manager.slots[0].as_ref().unwrap();
            let worker = slot.worker.as_ref().unwrap().commands.clone();
            let old_frames = slot.latest.clone();
            manager.stop(0);
            manager.queue_stream(0, "127.0.0.1:1".into());
            assert!(Arc::ptr_eq(
                &worker,
                &manager.slots[0]
                    .as_ref()
                    .unwrap()
                    .worker
                    .as_ref()
                    .unwrap()
                    .commands
            ));
            *old_frames.lock().unwrap() = Some(SourceFrame {
                pixels: vec![255; 3],
                width: 1,
                height: 1,
            });
            assert!(manager.poll(0).is_none());
            manager.stop_all();
            assert!(manager.poll(0).is_none());
        }

        #[test]
        fn cancellation_interrupts_a_stalled_tcp_offer() {
            let runtime = webrtc::runtime::default_runtime().unwrap();
            let session_runtime = runtime.clone();
            runtime.block_on(Box::pin(async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let address = listener.local_addr().unwrap().to_string();
                let (sender, receiver) = tokio::sync::oneshot::channel();
                let server_runtime = session_runtime.clone();
                let server = session_runtime.spawn(Box::pin(async move {
                    let (_socket, _) = listener.accept().await.unwrap();
                    sender.send(()).unwrap();
                    server_runtime.sleep(Duration::from_millis(100)).await;
                }));
                let error = receive_session(
                    address,
                    Arc::new(Mutex::new(None)),
                    session_runtime.clone(),
                    receiver,
                )
                .await
                .unwrap_err();
                assert!(error.contains("cancelled"), "{error}");
                let deadline = Instant::now() + Duration::from_secs(2);
                while !server.is_finished() {
                    assert!(Instant::now() < deadline);
                    session_runtime.sleep(Duration::from_millis(1)).await;
                }
            }));
        }

        #[test]
        fn init_stream_on_an_out_of_range_slot_does_not_panic() {
            let mut mgr = StreamManager::new();
            mgr.init_stream(NUM_SOURCES, "127.0.0.1:1".into());
            assert!(mgr.poll(0).is_none());
        }

        #[test]
        fn poll_on_a_never_used_slot_is_none() {
            let mut mgr = StreamManager::new();
            assert!(mgr.poll(0).is_none());
        }

        #[test]
        fn stopping_one_slot_closes_its_session_and_discards_pending_frames() {
            let mut manager = StreamManager::new();
            let mut receivers = Vec::new();
            for (slot, entry) in manager.slots.iter_mut().enumerate().take(2) {
                let (sender, receiver) = tokio::sync::oneshot::channel();
                receivers.push(receiver);
                *entry = Some(StreamSlot {
                    stop_tx: Some(sender),
                    latest: Arc::new(Mutex::new(Some(SourceFrame {
                        pixels: vec![slot as u8; 3],
                        width: 1,
                        height: 1,
                    }))),
                    worker: None,
                });
            }
            manager.stop(0);
            assert_eq!(receivers[0].try_recv(), Ok(()));
            assert!(manager.poll(0).is_none());
            assert!(matches!(
                receivers[1].try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            ));
            assert_eq!(manager.poll(1).unwrap().pixels, [1; 3]);
        }

        #[test]
        fn stop_all_clears_every_slot() {
            let mut mgr = StreamManager::new();
            mgr.init_stream(0, "127.0.0.1:1".into());
            mgr.stop_all();
            assert!(mgr.poll(0).is_none());
        }

        #[test]
        fn init_stream_with_an_unreachable_address_never_panics() {
            let mut mgr = StreamManager::new();
            // Port 1 is a reserved/unlikely-to-be-listening port - the
            // background thread's TCP connect should just fail and log,
            // never panic, regardless of whether ffmpeg is installed.
            mgr.init_stream(0, "127.0.0.1:1".into());
            std::thread::sleep(std::time::Duration::from_millis(200));
            assert!(mgr.poll(0).is_none());
        }

        #[test]
        fn vp8_media_engine_registers_without_error() {
            assert!(vp8_media_engine().is_ok());
        }

        #[test]
        fn rtp_sdp_file_contains_the_chosen_port_and_payload_type() {
            let path = write_rtp_sdp_file(54321).expect("write sdp file");
            let contents = std::fs::read_to_string(&path).expect("read sdp file");
            assert!(contents.contains("m=video 54321 RTP/AVP 96"));
            assert!(contents.contains("a=rtpmap:96 VP8/90000"));
            let _ = std::fs::remove_file(&path);
        }
    }
}

#[cfg(feature = "stream")]
pub use imp::*;
