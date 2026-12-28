use super::super::{Session, native_gl::NativeContext};
use super::*;
use glow::HasContext;
use hydra_rust::control::{Endpoint, Reply, Server, WireRequest};
use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

struct Harness {
    app: HydraApp,
    ctx: egui::Context,
    _context: NativeContext,
    directory: std::path::PathBuf,
}

impl Harness {
    fn new() -> Self {
        let context = NativeContext::new().unwrap();
        let gl = context.gl_with_loader(|_| None);
        let ctx = egui::Context::default();
        let mut app = HydraApp::from_session(
            &ctx,
            Some(gl),
            crate::CliArgs::default(),
            Session::default(),
            #[cfg(feature = "nsm")]
            None,
        );
        app.renderer
            .as_mut()
            .unwrap()
            .ensure_resolution_checked(32, 24)
            .unwrap();
        app.control = Some(Server::bind(([127, 0, 0, 1], 0).into(), Arc::new(|| {})).unwrap());
        let port = app.control.as_ref().unwrap().endpoint.address.port();
        let directory =
            std::env::temp_dir().join(format!("hydra-control-{}-{port}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        std::fs::write(directory.join("base.hydra"), "solid(0.2,0.3,0.4).out()").unwrap();
        std::fs::write(directory.join("child.hydra"), "osc().out()").unwrap();
        std::fs::write(directory.join("child.json"), r#"{"parent":"base"}"#).unwrap();
        app.gallery = gallery::Gallery::control_fixture(&directory);
        Self {
            app,
            ctx,
            _context: context,
            directory,
        }
    }

    fn client(&self, command: Command) -> std::thread::JoinHandle<Reply> {
        let Endpoint { address, token } = self.app.control.as_ref().unwrap().endpoint.clone();
        std::thread::spawn(move || {
            let mut stream = std::net::TcpStream::connect(address).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut bytes = serde_json::to_vec(&WireRequest { token, command }).unwrap();
            bytes.push(b'\n');
            stream.write_all(&bytes).unwrap();
            let mut line = String::new();
            std::io::BufReader::new(stream)
                .read_line(&mut line)
                .unwrap();
            serde_json::from_str(&line).unwrap()
        })
    }

    fn call(&mut self, command: Command) -> Reply {
        let client = self.client(command);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !client.is_finished() {
            self.app.poll_control(&self.ctx);
            self.app.poll_evaluation();
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        client.join().unwrap()
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.directory).unwrap();
    }
}

#[test]
fn cancelled_control_evaluations_preserve_the_accepted_graph() {
    let mut host = Harness::new();
    host.call(Command::SetScript {
        code: "osc(parameter(\"Original\",10,1,30)).out()".into(),
        language: Some(Language::Rhai),
        module: false,
    });
    assert!(
        host.call(Command::Evaluate {
            reset_buffers: false
        })
        .error
        .is_none()
    );
    host.call(Command::SetScript {
        code: "osc(parameter(\"Cancelled\",20,1,30)).out()".into(),
        language: Some(Language::Rhai),
        module: false,
    });
    let endpoint = host.app.control.as_ref().unwrap().endpoint.clone();
    let mut stream = std::net::TcpStream::connect(endpoint.address).unwrap();
    let mut bytes = serde_json::to_vec(&WireRequest {
        token: endpoint.token,
        command: Command::Evaluate {
            reset_buffers: false,
        },
    })
    .unwrap();
    bytes.push(b'\n');
    stream.write_all(&bytes).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while host.app.control_evaluation.is_none() {
        host.app.poll_control(&host.ctx);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    drop(stream);
    while host.app.control_evaluation.is_some() {
        host.app.poll_control(&host.ctx);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    host.app.poll_evaluation();
    assert_eq!(host.app.parameters[0].name, "Original");
    assert!(
        host.call(Command::Evaluate {
            reset_buffers: false
        })
        .error
        .is_none()
    );
    assert_eq!(host.app.parameters[0].name, "Cancelled");
}

#[test]
fn control_stages_evaluates_updates_parameters_and_preserves_working_graphs_on_errors() {
    let mut host = Harness::new();
    let staged = host.call(Command::SetScript {
        code: "osc(parameter(\"Frequency\",10,1,30)).out()".into(),
        language: Some(Language::Rhai),
        module: false,
    });
    assert_eq!(staged.result.unwrap()["evaluated"], false);
    assert_eq!(host.app.evaluation_id, 0);
    assert!(
        host.call(Command::Evaluate {
            reset_buffers: false
        })
        .error
        .is_none()
    );
    assert_eq!(host.app.parameters[0].name, "Frequency");
    assert!(
        host.call(Command::SetParameter {
            name: "Frequency".into(),
            value: 12.0
        })
        .error
        .is_none()
    );
    assert_eq!(host.app.parameter_values.get("Frequency"), Some(12.0));
    assert!(
        host.call(Command::SetParameter {
            name: "Frequency".into(),
            value: 100.0
        })
        .error
        .is_some()
    );
    assert_eq!(host.app.parameter_values.get("Frequency"), Some(12.0));
    host.call(Command::SetScript {
        code: "unknown().out()".into(),
        language: None,
        module: false,
    });
    assert!(
        host.call(Command::Evaluate {
            reset_buffers: false
        })
        .error
        .is_some()
    );
    assert_eq!(host.app.parameters[0].name, "Frequency");
    assert!(
        host.call(Command::SetPlayback {
            speed: Some(0.0),
            tempo: Some(60.0)
        })
        .error
        .is_none()
    );
    let status = host.call(Command::GetStatus).result.unwrap();
    assert_eq!(status["speed"], 0.0);
    assert_eq!(status["tempo"], 60.0);
    assert_eq!(status["control_evaluation_pending"], false);
}

#[test]
fn control_recalls_scenes_and_reads_gallery_ancestry_without_implicit_evaluation() {
    let mut host = Harness::new();
    host.app.banks[1].slots[2] = Some(storage::Scene {
        code: "solid(0.1,0.2,0.3).out()".into(),
        language: Some(ScriptLanguage::Rhai),
        module: false,
        parameters: Default::default(),
    });
    assert_eq!(
        host.call(Command::ListScenes).result.unwrap()["scenes"][0]["bank"],
        2
    );
    assert!(
        host.call(Command::RecallScene { bank: 0, slot: 1 })
            .error
            .is_some()
    );
    assert!(
        host.call(Command::RecallScene { bank: 2, slot: 3 })
            .error
            .is_none()
    );
    assert_eq!(host.app.current_bank, 1);
    assert_eq!(host.app.active_slot, Some(2));
    let list = host
        .call(Command::ListGallery {
            query: "child".into(),
            offset: 0,
            limit: 20,
        })
        .result
        .unwrap();
    assert_eq!(list["total"], 1);
    let script = host
        .call(Command::GetGalleryScript { id: "child".into() })
        .result
        .unwrap();
    assert_eq!(script["parents"][0]["id"], "base");
    assert_eq!(script["parents"][0]["available"], true);
    let evaluation = host.app.evaluation_id;
    assert!(
        host.call(Command::LoadGalleryScript { id: "child".into() })
            .error
            .is_none()
    );
    assert_eq!(host.app.code, "osc().out()");
    assert_eq!(host.app.evaluation_id, evaluation);
    assert!(host.app.pending_confirmation);
    assert!(
        host.call(Command::GetGalleryScript {
            id: "../outside".into()
        })
        .error
        .is_some()
    );
}

#[test]
fn control_capture_is_independent_from_broadcast_capture() {
    let mut host = Harness::new();
    host.call(Command::SetScript {
        code: "gradient().out()".into(),
        language: Some(Language::Rhai),
        module: false,
    });
    assert!(
        host.call(Command::Evaluate {
            reset_buffers: false
        })
        .error
        .is_none()
    );
    host.app.render_resolution_override = Some((64, 48));
    host.app
        .renderer
        .as_mut()
        .unwrap()
        .ensure_resolution_checked(64, 48)
        .unwrap();
    let client = host.client(Command::CaptureFrame { max_size: 16 });
    let deadline = Instant::now() + Duration::from_secs(5);
    while host.app.control_capture.is_none() {
        host.app.poll_control(&host.ctx);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let renderer = host.app.renderer.as_mut().unwrap();
    renderer.prepare_capture([24, 24]).unwrap();
    let gl = host._context.gl_with_loader(|_| None);
    let mut painter = eframe::egui_glow::Painter::new(gl.clone(), "", None, false).unwrap();
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(32.0, 24.0));
    let output = host.ctx.run(
        egui::RawInput {
            screen_rect: Some(rect),
            ..Default::default()
        },
        |ctx| host.app.paint_background(ctx),
    );
    let primitives = host.ctx.tessellate(output.shapes, 1.0);
    unsafe {
        let texture = gl.create_texture().unwrap();
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            32,
            24,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(None),
        );
        let target = gl.create_framebuffer().unwrap();
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(texture),
            0,
        );
        gl.viewport(0, 0, 32, 24);
        for _ in 0..8 {
            painter.paint_primitives([32, 24], 1.0, &primitives);
            if host
                .app
                .control_capture
                .as_ref()
                .unwrap()
                .result
                .lock()
                .unwrap()
                .is_some()
            {
                break;
            }
            gl.finish();
        }
        let result = host
            .app
            .control_capture
            .as_ref()
            .unwrap()
            .result
            .lock()
            .unwrap();
        let frame = result.as_ref().unwrap().as_ref().unwrap();
        assert_eq!((frame.width, frame.height), (16, 12));
        assert!(
            frame
                .pixels
                .as_chunks::<3>()
                .0
                .iter()
                .enumerate()
                .all(
                    |(index, pixel)| (pixel[0] as i16 - ((index % 16) as i16 * 16 + 8)).abs() <= 1
                )
        );
        gl.delete_framebuffer(target);
        gl.delete_texture(texture);
        assert_eq!(gl.get_error(), glow::NO_ERROR);
    }
    painter.destroy();
    while !client.is_finished() {
        host.app.poll_control(&host.ctx);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let frame = client.join().unwrap().frame.unwrap();
    assert_eq!((frame.width, frame.height), (16, 12));
}
