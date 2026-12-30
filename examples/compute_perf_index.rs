#[cfg(target_os = "macos")]
#[path = "../tests/support/native_gl.rs"]
mod native_gl;
#[path = "../src/bin/hydra/perf_index.rs"]
mod perf_index;

#[cfg(target_os = "macos")]
fn run(config: perf_index::Config) -> Result<(), String> {
    use std::sync::Arc;
    use std::time::Instant;

    use glow::HasContext;
    use hydra_rust::renderer::{RenderUniforms, ShaderRenderer, render_multipass};

    struct Target {
        gl: Arc<glow::Context>,
        texture: glow::Texture,
        framebuffer: glow::Framebuffer,
    }
    impl Drop for Target {
        fn drop(&mut self) {
            unsafe {
                self.gl.delete_framebuffer(self.framebuffer);
                self.gl.delete_texture(self.texture);
            }
        }
    }

    let context = native_gl::NativeContext::new()?;
    let gl = context.gl_with_loader(|_| None);
    let mut renderer = ShaderRenderer::new(gl.clone());
    #[cfg(feature = "javascript")]
    let mut javascript = if config.javascript {
        {
            Some(hydra_rust::javascript::JavascriptRuntime::new(
                std::env::current_dir().unwrap(),
            )?)
        }
    } else {
        None
    };
    #[cfg(feature = "javascript")]
    let graph = if let Some(runtime) = &mut javascript {
        runtime.eval(config.script()?)?
    } else {
        hydra_rust::eval(config.script()?)?
    };
    #[cfg(not(feature = "javascript"))]
    let graph = hydra_rust::eval(config.script()?)?;
    let errors = renderer.compile_result_atomic(&graph);
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    let [width, height] = config.size;
    renderer.ensure_resolution_checked(width, height)?;
    let target = unsafe {
        let texture = gl.create_texture()?;
        let framebuffer = match gl.create_framebuffer() {
            Ok(framebuffer) => framebuffer,
            Err(error) => {
                gl.delete_texture(texture);
                return Err(error);
            }
        };
        let target = Target {
            gl: gl.clone(),
            texture,
            framebuffer,
        };
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            width as i32,
            height as i32,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(None),
        );
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(texture),
            0,
        );
        if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
            return Err("Offscreen framebuffer is incomplete".into());
        }
        gl.viewport(0, 0, width as i32, height as i32);
        target
    };
    let snapshot = renderer.snapshot();
    let graphics = unsafe {
        serde_json::json!({
            "vendor": gl.get_parameter_string(glow::VENDOR),
            "renderer": gl.get_parameter_string(glow::RENDERER),
            "version": gl.get_parameter_string(glow::VERSION),
        })
    };
    unsafe { gl.finish() };
    let mut recorder = perf_index::Recorder::new(config);
    recorder.activate();
    let start = Instant::now();
    while !recorder.complete() {
        let time = start.elapsed().as_secs_f32();
        #[cfg(feature = "javascript")]
        let values = if let Some(runtime) = &mut javascript {
            runtime.frame(hydra_rust::javascript::JavascriptFrame {
                time,
                tempo: 120.0,
                resolution: [width as f32, height as f32],
                ..Default::default()
            })?
        } else {
            [0.0; 128]
        };
        #[cfg(not(feature = "javascript"))]
        let values = [0.0; 128];
        let uniforms = RenderUniforms {
            time,
            resolution: [width as f32, height as f32],
            tempo: 120.0,
            beat: time * 2.0,
            phase: 0.0,
            mouse: [0.0; 2],
            fft: [0.0; 8],
            audio: Default::default(),
            region_values: [0.0; hydra_rust::extended::MAX_REGIONS],
            javascript_values: values,
            midi_note: [0.0; 128],
            midi_velocity: [0.0; 128],
            midi_cc: [0.0; 128],
            midi_cc_smoothed: [0.0; 128],
            midi_envelope: [0.0; 16],
            midi_aftertouch: [0.0; 128],
            midi_channel_aftertouch: 0.0,
            midi_values: [0.0; hydra_rust::midi::NUM_MIDI_VALUES],
            osc: [0.0; hydra_rust::osc::NUM_OSC_SLOTS],
        };
        render_multipass(&gl, &snapshot, renderer.ping(), uniforms);
        unsafe {
            gl.finish();
            let error = gl.get_error();
            if error != glow::NO_ERROR {
                return Err(format!("Offscreen rendering failed: {error:#x}"));
            }
        }
        recorder.observe(Instant::now());
    }
    recorder.write("offscreen_serialized", graphics, None)?;
    drop(target);
    Ok(())
}

fn main() -> std::process::ExitCode {
    let result = (|| {
        if cfg!(debug_assertions) {
            return Err("Performance measurements require a release build".to_string());
        }
        let path = std::env::args_os()
            .nth(1)
            .ok_or("Pass a measurement configuration file")?;
        let config = perf_index::Config::load(std::path::Path::new(&path))?;
        #[cfg(target_os = "macos")]
        {
            run(config)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = config;
            Err("Offscreen measurements currently require macOS".into())
        }
    })();
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("compute-perf-index: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
