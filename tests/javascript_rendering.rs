#![cfg(all(feature = "javascript", target_os = "macos"))]

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;

use glow::HasContext;
use hydra_rust::javascript::{JavascriptFrame, JavascriptRuntime, JavascriptSettings};
use hydra_rust::renderer::{RenderUniforms, ShaderRenderer, render_multipass};

#[path = "support/native_gl.rs"]
mod native_gl;
use native_gl::NativeContext;

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, name: *const std::ffi::c_char) -> *mut c_void;
}

#[derive(Default, Clone)]
struct GlCalls {
    programs: Vec<u32>,
    textures: usize,
    texture_sizes: Vec<(i32, i32)>,
    draws: usize,
    buffer_reads: usize,
    buffers: usize,
    readbacks: usize,
    force_pending: bool,
    fence_waits: Vec<(u32, u64)>,
}

thread_local! {
    static GL_CALLS: RefCell<GlCalls> = RefCell::default();
}

unsafe extern "C" fn counted_create_program() -> u32 {
    let create: unsafe extern "C" fn() -> u32 = unsafe {
        std::mem::transmute(dlsym(
            (-2_isize) as *mut c_void,
            c"glCreateProgram".as_ptr(),
        ))
    };
    let program = unsafe { create() };
    GL_CALLS.with_borrow_mut(|calls| calls.programs.push(program));
    program
}

unsafe extern "C" fn counted_gen_textures(count: i32, textures: *mut u32) {
    let generate: unsafe extern "C" fn(i32, *mut u32) =
        unsafe { std::mem::transmute(dlsym((-2_isize) as *mut c_void, c"glGenTextures".as_ptr())) };
    GL_CALLS.with_borrow_mut(|calls| calls.textures += count as usize);
    unsafe { generate(count, textures) };
}

unsafe extern "C" fn counted_gen_buffers(count: i32, buffers: *mut u32) {
    let generate: unsafe extern "C" fn(i32, *mut u32) =
        unsafe { std::mem::transmute(dlsym((-2_isize) as *mut c_void, c"glGenBuffers".as_ptr())) };
    GL_CALLS.with_borrow_mut(|calls| calls.buffers += count as usize);
    unsafe { generate(count, buffers) };
}

unsafe extern "C" fn counted_read_pixels(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    format: u32,
    kind: u32,
    pixels: *mut c_void,
) {
    let read: unsafe extern "C" fn(i32, i32, i32, i32, u32, u32, *mut c_void) =
        unsafe { std::mem::transmute(dlsym((-2_isize) as *mut c_void, c"glReadPixels".as_ptr())) };
    GL_CALLS.with_borrow_mut(|calls| calls.readbacks += 1);
    unsafe { read(x, y, width, height, format, kind, pixels) };
}

unsafe extern "C" fn counted_tex_image_2d(
    target: u32,
    level: i32,
    internal: i32,
    width: i32,
    height: i32,
    border: i32,
    format: u32,
    kind: u32,
    pixels: *const c_void,
) {
    let allocate: unsafe extern "C" fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void) =
        unsafe { std::mem::transmute(dlsym((-2_isize) as *mut c_void, c"glTexImage2D".as_ptr())) };
    GL_CALLS.with_borrow_mut(|calls| calls.texture_sizes.push((width, height)));
    unsafe {
        allocate(
            target, level, internal, width, height, border, format, kind, pixels,
        )
    };
}

unsafe extern "C" fn counted_draw_arrays(mode: u32, first: i32, count: i32) {
    let draw: unsafe extern "C" fn(u32, i32, i32) =
        unsafe { std::mem::transmute(dlsym((-2_isize) as *mut c_void, c"glDrawArrays".as_ptr())) };
    GL_CALLS.with_borrow_mut(|calls| calls.draws += 1);
    unsafe { draw(mode, first, count) };
}

unsafe extern "C" fn counted_get_buffer_sub_data(
    target: u32,
    offset: isize,
    size: isize,
    data: *mut c_void,
) {
    let read: unsafe extern "C" fn(u32, isize, isize, *mut c_void) = unsafe {
        std::mem::transmute(dlsym(
            (-2_isize) as *mut c_void,
            c"glGetBufferSubData".as_ptr(),
        ))
    };
    GL_CALLS.with_borrow_mut(|calls| calls.buffer_reads += 1);
    unsafe { read(target, offset, size, data) };
}

unsafe extern "C" fn counted_client_wait_sync(fence: *mut c_void, flags: u32, timeout: u64) -> u32 {
    let pending = GL_CALLS.with_borrow_mut(|calls| {
        calls.fence_waits.push((flags, timeout));
        calls.force_pending
    });
    if pending {
        return glow::TIMEOUT_EXPIRED;
    }
    let wait: unsafe extern "C" fn(*mut c_void, u32, u64) -> u32 = unsafe {
        std::mem::transmute(dlsym(
            (-2_isize) as *mut c_void,
            c"glClientWaitSync".as_ptr(),
        ))
    };
    unsafe { wait(fence, flags, timeout) }
}

impl NativeContext {
    fn gl(&self) -> Arc<glow::Context> {
        self.gl_with_loader(|symbol| {
            Some(match symbol {
                "glCreateProgram" => counted_create_program as *const () as *const c_void,
                "glGenTextures" => counted_gen_textures as *const () as *const c_void,
                "glGenBuffers" => counted_gen_buffers as *const () as *const c_void,
                "glReadPixels" => counted_read_pixels as *const () as *const c_void,
                "glTexImage2D" => counted_tex_image_2d as *const () as *const c_void,
                "glDrawArrays" => counted_draw_arrays as *const () as *const c_void,
                "glGetBufferSubData" => counted_get_buffer_sub_data as *const () as *const c_void,
                "glClientWaitSync" => counted_client_wait_sync as *const () as *const c_void,
                _ => return None,
            })
        })
    }
}

fn uniforms(values: [f32; 128]) -> RenderUniforms {
    RenderUniforms {
        region_values: [0.0; hydra_rust::extended::MAX_REGIONS],
        time: 0.0,
        resolution: [8.0; 2],
        mouse: [0.0; 2],
        beat: 0.0,
        tempo: 120.0,
        phase: 0.0,
        fft: [0.0; 8],
        javascript_values: values,
        audio: Default::default(),
        midi_note: std::array::from_fn(|_| 0.0),
        midi_velocity: std::array::from_fn(|_| 0.0),
        midi_cc: std::array::from_fn(|_| 0.0),
        midi_cc_smoothed: std::array::from_fn(|_| 0.0),
        midi_envelope: std::array::from_fn(|_| 0.0),
        midi_aftertouch: std::array::from_fn(|_| 0.0),
        midi_channel_aftertouch: 0.0,
        midi_values: std::array::from_fn(|_| 0.0),
        osc: std::array::from_fn(|_| 0.0),
    }
}

#[test]
fn rhai_custom_shaders_support_hydra_argument_names_and_local_coordinates() {
    let context = NativeContext::new().unwrap();
    let gl = context.gl();
    let mut renderer = ShaderRenderer::new(gl.clone());
    for (kind, body, invocation) in [
        ("src", "return vec4(_st, 0.0, 1.0);", "customAlias()"),
        (
            "src",
            "vec2 st = _st * 2.0; return vec4(st, 0.0, 1.0);",
            "customAlias()",
        ),
        ("coord", "return _st * 0.5;", "osc().customAlias()"),
        ("color", "return _c0;", "osc().customAlias()"),
        (
            "color",
            "vec4 c0 = _c0 * 0.5; return c0;",
            "osc().customAlias()",
        ),
        (
            "combine",
            "return mix(_c0, _c1, 0.5);",
            "osc().customAlias(noise())",
        ),
        (
            "combineCoord",
            "return _st + _c0.xy * 0.1;",
            "osc().customAlias(noise())",
        ),
        ("src", "return vec4(st, 0.0, 1.0);", "customAlias()"),
    ] {
        let script = format!(
            "setFunction({{name:'customAlias',type:'{kind}',inputs:[],glsl:`{body}`}});\
             {invocation}.out()"
        );
        let result = hydra_rust::eval(&script).unwrap();
        let errors = renderer.compile_result_atomic(&result);
        assert!(errors.is_empty(), "{script}: {errors:?}");
    }
    assert_eq!(unsafe { gl.get_error() }, glow::NO_ERROR);
}

#[test]
fn feedback_sketches_match_hydra_coordinate_order_and_wrapping() {
    let context = NativeContext::new().unwrap();
    let gl = context.gl();
    let script = include_str!("../examples/gallery/a9yWinCuZRaYxP8C.hydra");
    let mut js = JavascriptRuntime::new(PathBuf::from(env!("CARGO_MANIFEST_DIR"))).unwrap();
    let reference_shader = r#"
void mainImage(out vec4 c, in vec2 st) {
    vec2 scaled = scale(st, 0.72, 1.0, 1.0, 0.5, 0.5);
    vec4 rotated = osc(rotate(scaled, 10.0, 0.0), 60.0, 0.1, 0.0);
    vec4 scrolling = osc(modulate(scaled, rotated, 0.11), 2.671, 0.1, 0.0);
    vec2 scrolled = modulateScrollY(scaled, scrolling, 0.5, 0.0);
    vec2 distorted = modulate(scrolled, noise(scrolled, 6.0, 0.1), 0.22);
    vec4 foreground = osc(distorted, 5.0, 0.1, 0.0);
    vec4 combined = diff(foreground, texture(iBuffer0, fract(scrolled)));
    c = color(combined, 0.99, 1.014, 1.673, 1.0);
}
"#;
    let cases = [
        ("disintegration", script, reference_shader),
        (
            "sumet",
            r#"
osc(0.5, 1.25).mult(shape(1, 0.09).rotate(1.5))
  .diff(gradient())
  .add(shape(2, 2).blend(gradient(1)))
  .modulate(noise().modulate(noise().scrollY(1, 0.0625)))
  .blend(o0)
  .color(1, -0.5, -0.75)
  .out()
"#,
            r#"
void mainImage(out vec4 c, in vec2 st) {
    vec4 inner = noise(scrollY(st, 1.0, 0.0625), 10.0, 0.1);
    vec4 outer = noise(modulate(st, inner, 0.1), 10.0, 0.1);
    vec2 distorted = modulate(st, outer, 0.1);
    vec4 foreground = mult(osc(distorted, 0.5, 1.25, 0.0),
        shape(rotate(distorted, 1.5, 0.0), 1.0, 0.09, 0.01), 1.0);
    foreground = diff(foreground, gradient(distorted, 0.0));
    vec4 other = blend(shape(distorted, 2.0, 2.0, 0.01),
        gradient(distorted, 1.0), 0.5);
    foreground = add(foreground, other, 1.0);
    c = color(blend(foreground, texture(iBuffer0, fract(st)), 0.5),
        1.0, -0.5, -0.75, 1.0);
}
"#,
        ),
        (
            "olivia-pixelated-oscillator",
            r#"
osc(2.826, 1, 0.089)
  .color(1.9, 0.5, -3.1)
  .rotate(1, 0.119)
  .pixelate(10, 64)
  .modulate(noise(8), () => 2 * Math.sin(0.01 * time))
  .out(o0);
"#,
            r#"
void mainImage(out vec4 c, in vec2 st) {
    vec2 distorted = modulate(st, noise(st, 8.0, 0.1), 2.0 * sin(0.01 * iTime));
    vec2 snapped = pixelate(distorted, 10.0, 64.0);
    vec2 rotated = rotate(snapped, 1.0, 0.119);
    c = color(osc(rotated, 2.826, 1.0, 0.089), 1.9, 0.5, -3.1, 1.0);
}
"#,
        ),
        (
            "kaleidoscope",
            r#"
osc(20, 0.03, 1.7)
  .kaleid()
  .mult(osc(20, 0.001, 0).rotate(1.58))
  .blend(o0, 0.94)
  .modulateScale(osc(10, 0), -0.03)
  .scale(0.8, () => (1.05 + 0.1 * Math.sin(0.05 * time)))
  .out(o0)
"#,
            r#"
void mainImage(out vec4 c, in vec2 st) {
    vec2 scaled = scale(st, 0.8, 1.05 + 0.1 * sin(0.05 * iTime), 1.0, 0.5, 0.5);
    vec2 modulated = modulateScale(scaled, osc(scaled, 10.0, 0.0, 0.0), -0.03, 1.0);
    vec4 foreground = osc(kaleid(modulated, 4.0), 20.0, 0.03, 1.7);
    vec4 other = osc(rotate(modulated, 1.58, 0.0), 20.0, 0.001, 0.0);
    c = blend(mult(foreground, other, 1.0), texture(iBuffer0, fract(modulated)), 0.94);
}
"#,
        ),
    ];
    unsafe {
        let texture = gl.create_texture().unwrap();
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            32,
            32,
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
        assert_eq!(
            gl.check_framebuffer_status(glow::FRAMEBUFFER),
            glow::FRAMEBUFFER_COMPLETE
        );
        gl.viewport(0, 0, 32, 32);
        let draw = |renderer: &ShaderRenderer, time: f32, values: [f32; 128]| {
            let mut frame = uniforms(values);
            frame.resolution = [32.0; 2];
            frame.time = time;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
            gl.viewport(0, 0, 32, 32);
            render_multipass(&gl, &renderer.snapshot(), renderer.ping(), frame);
            let mut pixels = [0; 32 * 32 * 4];
            gl.read_pixels(
                0,
                0,
                32,
                32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixels)),
            );
            assert_eq!(gl.get_error(), glow::NO_ERROR);
            pixels
        };
        for (case, script, reference_shader) in cases {
            for mode in ["linear", "nearest"] {
                let script = format!("o0.setMode('{mode}');\n{script}");
                js.reset(JavascriptSettings::default()).unwrap();
                for (language, graph) in [
                    ("Rhai", hydra_rust::eval(&script).unwrap()),
                    ("JavaScript", js.eval(&script).unwrap()),
                ] {
                    let mut renderer = ShaderRenderer::new(gl.clone());
                    let mut reference = ShaderRenderer::new(gl.clone());
                    renderer.ensure_resolution_checked(32, 32).unwrap();
                    reference.ensure_resolution_checked(32, 32).unwrap();
                    assert!(renderer.compile_result_atomic(&graph).is_empty());
                    let mut reference_graph =
                        hydra_rust::eval(&format!("o0.setMode('{mode}');solid().out()")).unwrap();
                    reference_graph.shaders[0] = Some(reference_shader.into());
                    assert!(reference.compile_result_atomic(&reference_graph).is_empty());
                    renderer.clear_buffers([true; 4]);
                    reference.clear_buffers([true; 4]);
                    let warmup = if case == "sumet" { 32 } else { 0 };
                    let mut first = None;
                    for frame in -warmup..12 {
                        let time = match case {
                            "sumet" => 1.0 + frame.max(0) as f32 / 2.0,
                            "olivia-pixelated-oscillator" => frame as f32 * 25.0,
                            _ => 1.0 + frame as f32 / 60.0,
                        };
                        let values = if language == "JavaScript" {
                            js.frame(JavascriptFrame {
                                time,
                                ..Default::default()
                            })
                            .unwrap()
                        } else {
                            [0.0; 128]
                        };
                        let expected = draw(&reference, time, values);
                        let actual = draw(&renderer, time, values);
                        let max_difference = actual
                            .iter()
                            .zip(expected)
                            .map(|(actual, expected)| actual.abs_diff(expected))
                            .max()
                            .unwrap();
                        assert!(
                            max_difference <= 1,
                            "{case}, {language}, {mode}, frame {frame}: maximum channel difference {max_difference}"
                        );
                        if case == "sumet" {
                            if frame == 0 {
                                first = Some(actual);
                            } else if frame == 11 {
                                let changed = actual
                                    .as_chunks::<4>()
                                    .0
                                    .iter()
                                    .zip(first.as_ref().unwrap().as_chunks::<4>().0)
                                    .filter(|(actual, first)| actual[0].abs_diff(first[0]) > 2)
                                    .count();
                                assert!(changed > 0, "{language}, {mode}: the shape stayed static");
                            }
                        }
                    }
                }
            }
        }
        gl.delete_framebuffer(target);
        gl.delete_texture(texture);
    }
}

#[test]
fn portrait_buffers_ignore_window_clipping_but_display_preserves_it() {
    let context = NativeContext::new().unwrap();
    let gl = context.gl();
    let mut renderer = ShaderRenderer::new(gl.clone());
    renderer.ensure_resolution_checked(36, 64).unwrap();
    unsafe {
        let texture = gl.create_texture().unwrap();
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            36,
            64,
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
        assert_eq!(
            gl.check_framebuffer_status(glow::FRAMEBUFFER),
            glow::FRAMEBUFFER_COMPLETE
        );
        for script in [
            "setResolution(36,64);solid(0.2,0.4,0.6).out(o0)",
            "setResolution(36,64);solid(0.2,0.4,0.6).blur(1).out(o0);history(o0,2).out(o1);region(o1,0.0,0.0,1.0,1.0,0)",
        ] {
            let graph = hydra_rust::eval(script).unwrap();
            assert_eq!(graph.render_resolution, Some((36, 64)));
            assert!(renderer.compile_result_atomic(&graph).is_empty());
            for clipped in [false, true] {
                renderer.clear_buffers([true; 4]);
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
                gl.viewport(0, 0, 36, 32);
                gl.disable(glow::SCISSOR_TEST);
                gl.clear_buffer_f32_slice(glow::COLOR, 0, &[1.0, 0.0, 1.0, 1.0]);
                gl.scissor(0, 0, 36, 32);
                if clipped {
                    gl.enable(glow::SCISSOR_TEST);
                }
                let mut frame = uniforms([0.0; 128]);
                frame.resolution = [36.0, 64.0];
                for _ in 0..3 {
                    render_multipass(&gl, &renderer.snapshot(), renderer.ping(), frame);
                    assert_eq!(gl.is_enabled(glow::SCISSOR_TEST), clipped);
                    let mut scissor = [0; 4];
                    let mut viewport = [0; 4];
                    gl.get_parameter_i32_slice(glow::SCISSOR_BOX, &mut scissor);
                    gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
                    assert_eq!(scissor, [0, 0, 36, 32]);
                    assert_eq!(viewport, [0, 0, 36, 32]);
                }
                let mut pixels = [0; 36 * 64 * 4];
                gl.read_pixels(
                    0,
                    0,
                    36,
                    64,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(&mut pixels)),
                );
                for (index, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
                    let expected = if index / 36 < 32 {
                        [51, 102, 153, 255]
                    } else {
                        [255, 0, 255, 255]
                    };
                    assert_eq!(
                        pixel, &expected,
                        "{script}, clipped={clipped}, pixel={index}"
                    );
                }
                if script.contains("history") {
                    let values = hydra_rust::renderer::read_regions(
                        &gl,
                        &renderer.snapshot(),
                        renderer.ping(),
                        [36, 64],
                        &graph.regions,
                    )
                    .unwrap();
                    assert!((values[0] - 0.2).abs() < 1.0 / 255.0);
                }
                gl.disable(glow::SCISSOR_TEST);
                assert_eq!(gl.get_error(), glow::NO_ERROR);
            }
        }
        gl.delete_framebuffer(target);
        gl.delete_texture(texture);
    }
}

#[test]
fn live_parameters_and_previews_preserve_programs_feedback_and_graphics_state() {
    use hydra_rust::parameters::ParameterValues;
    use std::sync::atomic::Ordering;

    let context = NativeContext::new().unwrap();
    let gl = context.gl();
    let mut renderer = ShaderRenderer::new(gl.clone());
    renderer.ensure_resolution_checked(8, 8).unwrap();
    let graph = hydra_rust::eval(
        "speed=0.5;src(o0).add(solid(parameter('level',0.1,0,1),0,0,0)).out(o0);\
         solid(0,1,0,1).out(o1);solid(0,0,1,1).out(o2);solid(1,1,1,1).out(o3)",
    )
    .unwrap();
    assert!(renderer.compile_result_atomic(&graph).is_empty());
    assert_eq!(renderer.playback_speed(), 0.5);
    unsafe {
        let texture = gl.create_texture().unwrap();
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            8,
            8,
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
        assert_eq!(
            gl.check_framebuffer_status(glow::FRAMEBUFFER),
            glow::FRAMEBUFFER_COMPLETE
        );
        gl.viewport(0, 0, 8, 8);
        let pixel = || {
            let mut pixel = [0; 4];
            gl.read_pixels(
                4,
                4,
                1,
                1,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixel)),
            );
            pixel
        };
        render_multipass(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            uniforms([0.0; 128]),
        );
        assert!((pixel()[0] as i32 - 26).abs() <= 1);
        let before = GL_CALLS.with_borrow(Clone::clone);
        let values: ParameterValues = serde_json::from_str(r#"{"level":0.2}"#).unwrap();
        renderer.set_parameter_values(&values).unwrap();
        let after = GL_CALLS.with_borrow(Clone::clone);
        assert_eq!(before.programs, after.programs);
        assert_eq!(before.textures, after.textures);

        let sampler = gl.create_sampler().unwrap();
        let vao = gl.create_vertex_array().unwrap();
        gl.bind_sampler(0, Some(sampler));
        gl.bind_vertex_array(Some(vao));
        gl.active_texture(glow::TEXTURE1);
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.viewport(1, 2, 6, 5);
        gl.enable(glow::BLEND);
        gl.enable(glow::SCISSOR_TEST);
        gl.scissor(0, 0, 8, 8);
        let ping = renderer.ping().load(Ordering::Relaxed);
        let still = hydra_rust::eval("solid(1,0,0,1).out()").unwrap();
        let image =
            hydra_rust::renderer::render_static_preview(gl.clone(), &still, [0.0; 128]).unwrap();
        assert_eq!(image.len(), 256 * 256 * 4);
        assert!(
            image
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| *pixel == [255, 0, 0, 255])
        );
        let pattern_script = "solid([0.25,0.5,0.75],0,0).out()";
        let native_pattern = hydra_rust::eval(pattern_script).unwrap();
        let mut preview_js =
            JavascriptRuntime::new(PathBuf::from(env!("CARGO_MANIFEST_DIR"))).unwrap();
        let javascript_pattern = preview_js.eval(pattern_script).unwrap();
        let preview_values = preview_js
            .frame(JavascriptFrame {
                time: 1.0,
                beat: hydra_rust::DEFAULT_TEMPO / 60.0,
                tempo: hydra_rust::DEFAULT_TEMPO,
                ..Default::default()
            })
            .unwrap();
        for (graph, values) in [
            (&native_pattern, [0.0; 128]),
            (&javascript_pattern, preview_values),
        ] {
            let image =
                hydra_rust::renderer::render_static_preview(gl.clone(), graph, values).unwrap();
            assert!(
                image
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|pixel| *pixel == [64, 0, 0, 255])
            );
        }
        let mut invalid_preview = hydra_rust::eval("osc().out()").unwrap();
        invalid_preview.shaders[0] =
            Some("void mainImage(out vec4 c,in vec2 st){c=invalid;}".into());
        assert!(
            hydra_rust::renderer::render_static_preview(gl.clone(), &invalid_preview, [0.0; 128])
                .is_err()
        );
        let ramp_preview = hydra_rust::eval(
            "setFunction({name:'stillRamp',type:'src',inputs:[],glsl:'return vec4(st.y,0.0,0.0,1.0);'});stillRamp().out()",
        ).unwrap();
        let ramp =
            hydra_rust::renderer::render_static_preview(gl.clone(), &ramp_preview, [0.0; 128])
                .unwrap();
        assert!(ramp[0] < 5);
        assert!(ramp[255 * 256 * 4] > 250);
        let uninitialized = hydra_rust::eval(
            "solid(0.25,0.5,0.75,1).add(src(s0)).add(src(s1)).add(src(s2)).add(src(s3)).out()",
        )
        .unwrap();
        let image =
            hydra_rust::renderer::render_static_preview(gl.clone(), &uninitialized, [0.0; 128])
                .unwrap();
        for pixel in image.as_chunks::<4>().0 {
            for (actual, expected) in pixel.iter().zip([64, 128, 191, 255]) {
                assert!((*actual as i32 - expected).abs() <= 1, "{pixel:?}");
            }
        }
        let gallery_script =
            hydra_rust::eval(include_str!("../examples/gallery/n8UonAiJZlQMLBXZ.hydra")).unwrap();
        let image =
            hydra_rust::renderer::render_static_preview(gl.clone(), &gallery_script, [0.0; 128])
                .unwrap();
        assert!(
            image
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| { pixel[..3].iter().any(|&channel| channel > 0) })
        );
        assert_eq!(pixel()[0], 26);
        assert_eq!(
            gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING),
            target.0.get() as i32
        );
        assert_eq!(
            gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING),
            target.0.get() as i32
        );
        for (output, expected) in [
            (0, [26, 0, 0]),
            (1, [0, 255, 0]),
            (2, [0, 0, 255]),
            (3, [255, 255, 255]),
        ] {
            let reads = GL_CALLS.with_borrow(|calls| calls.readbacks);
            hydra_rust::renderer::render_output_preview(
                &gl,
                &renderer.snapshot(),
                renderer.ping(),
                output,
                [0, 0, 8, 8],
            )
            .unwrap();
            assert_eq!(GL_CALLS.with_borrow(|calls| calls.readbacks), reads);
            let actual = pixel();
            for channel in 0..3 {
                assert!(
                    (actual[channel] as i32 - expected[channel]).abs() <= 1,
                    "o{output}: {actual:?}"
                );
            }
            assert_eq!(renderer.ping().load(Ordering::Relaxed), ping);
            let mut viewport = [0; 4];
            gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
            assert_eq!(viewport, [1, 2, 6, 5]);
            assert!(gl.is_enabled(glow::BLEND));
            assert!(gl.is_enabled(glow::SCISSOR_TEST));
            assert_eq!(
                gl.get_parameter_i32(glow::ACTIVE_TEXTURE),
                glow::TEXTURE1 as i32
            );
            assert_eq!(
                gl.get_parameter_i32(glow::VERTEX_ARRAY_BINDING),
                vao.0.get() as i32
            );
            assert_eq!(
                gl.get_parameter_i32(glow::TEXTURE_BINDING_2D),
                texture.0.get() as i32
            );
            gl.active_texture(glow::TEXTURE0);
            assert_eq!(
                gl.get_parameter_i32(glow::SAMPLER_BINDING),
                sampler.0.get() as i32
            );
            gl.active_texture(glow::TEXTURE1);
        }
        assert!(
            hydra_rust::renderer::render_output_preview(
                &gl,
                &renderer.snapshot(),
                renderer.ping(),
                4,
                [0, 0, 8, 8]
            )
            .is_err()
        );
        gl.bind_sampler(0, None);
        gl.bind_vertex_array(None);
        gl.active_texture(glow::TEXTURE0);
        gl.disable(glow::BLEND);
        gl.disable(glow::SCISSOR_TEST);
        gl.viewport(0, 0, 8, 8);
        render_multipass(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            uniforms([0.0; 128]),
        );
        assert!((pixel()[0] as i32 - 77).abs() <= 1);
        let mut invalid = hydra_rust::eval("solid(parameter('other',0.8,0,1)).out()").unwrap();
        invalid.speed = -2.0;
        invalid.shaders[0] = Some("void mainImage(out vec4 c,in vec2 st){c=invalid;}".into());
        assert!(!renderer.compile_result_atomic(&invalid).is_empty());
        assert_eq!(renderer.playback_speed(), 0.5);
        invalid.speed = f64::NAN;
        assert!(!renderer.compile_result_atomic(&invalid).is_empty());
        assert_eq!(renderer.playback_speed(), 0.5);
        renderer.set_parameter_values(&values).unwrap();
        let bad: ParameterValues = serde_json::from_str(r#"{"level":2}"#).unwrap();
        assert!(renderer.set_parameter_values(&bad).is_err());
        render_multipass(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            uniforms([0.0; 128]),
        );
        assert!((pixel()[0] as i32 - 128).abs() <= 1);
        let effect =
            hydra_rust::eval("speed=0;solid(parameter('level',0.25,0,1),0,0,1).blur(1).out()")
                .unwrap();
        assert!(
            !renderer
                .compile_result_with_parameters_atomic(&effect, &bad)
                .is_empty()
        );
        assert_eq!(renderer.playback_speed(), 0.5);
        assert!(
            renderer
                .compile_result_with_parameters_atomic(&effect, &values)
                .is_empty()
        );
        assert_eq!(renderer.playback_speed(), 0.0);
        let paused_time = renderer.playback_time();
        render_multipass(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            uniforms([0.0; 128]),
        );
        assert!((pixel()[0] as i32 - 51).abs() <= 1);
        assert_eq!(renderer.playback_time(), paused_time);
        let ramp = hydra_rust::eval(
            "setFunction({name:'previewRamp',type:'src',inputs:[],glsl:'return vec4(st.y,0.0,0.0,1.0);'});previewRamp().out()",
        ).unwrap();
        assert!(renderer.compile_result_atomic(&ramp).is_empty());
        render_multipass(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            uniforms([0.0; 128]),
        );
        gl.clear_color(0.0, 1.0, 0.0, 1.0);
        gl.clear(glow::COLOR_BUFFER_BIT);
        gl.enable(glow::SCISSOR_TEST);
        gl.scissor(2, 2, 2, 4);
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
        let before = GL_CALLS.with_borrow(Clone::clone);
        hydra_rust::renderer::render_output_preview(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            0,
            [2, 2, 4, 4],
        )
        .unwrap();
        let after = GL_CALLS.with_borrow(Clone::clone);
        assert_eq!(after.readbacks, before.readbacks);
        assert_eq!(after.programs, before.programs);
        assert_eq!(after.textures, before.textures);
        assert_eq!(gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING), 0);
        assert_eq!(
            gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING),
            target.0.get() as i32
        );
        let mut scissor = [0; 4];
        gl.get_parameter_i32_slice(glow::SCISSOR_BOX, &mut scissor);
        assert_eq!(scissor, [2, 2, 2, 4]);
        assert!(gl.is_enabled(glow::SCISSOR_TEST));
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(target));
        let mut pixels = [0; 8 * 8 * 4];
        gl.read_pixels(
            0,
            0,
            8,
            8,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut pixels)),
        );
        for (x, y, expected) in [
            (2, 2, [223, 0, 0]),
            (2, 5, [32, 0, 0]),
            (4, 2, [0, 255, 0]),
            (1, 2, [0, 255, 0]),
        ] {
            let actual = &pixels[(y * 8 + x) * 4..][..3];
            for channel in 0..3 {
                assert!(
                    (actual[channel] as i32 - expected[channel]).abs() <= 1,
                    "({x},{y}): {actual:?}"
                );
            }
        }
        gl.disable(glow::SCISSOR_TEST);
        for clipped in [false, true] {
            gl.clear(glow::COLOR_BUFFER_BIT);
            gl.scissor(3, 1, 2, 4);
            if clipped {
                gl.enable(glow::SCISSOR_TEST);
            }
            gl.color_mask(false, true, false, false);
            let before = GL_CALLS.with_borrow(Clone::clone);
            let ping = renderer.ping().load(Ordering::Relaxed);
            hydra_rust::renderer::render_output_preview(
                &gl,
                &renderer.snapshot(),
                renderer.ping(),
                1,
                [2, 2, 4, 4],
            )
            .unwrap();
            let after = GL_CALLS.with_borrow(Clone::clone);
            assert_eq!(after.readbacks, before.readbacks);
            assert_eq!(after.programs, before.programs);
            assert_eq!(after.textures, before.textures);
            assert_eq!(renderer.ping().load(Ordering::Relaxed), ping);
            assert_eq!(gl.is_enabled(glow::SCISSOR_TEST), clipped);
            let mut scissor = [0; 4];
            let mut mask = [0; 4];
            gl.get_parameter_i32_slice(glow::SCISSOR_BOX, &mut scissor);
            gl.get_parameter_i32_slice(glow::COLOR_WRITEMASK, &mut mask);
            assert_eq!(scissor, [3, 1, 2, 4]);
            assert_eq!(mask, [0, 1, 0, 0]);
            gl.read_pixels(
                0,
                0,
                8,
                8,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixels)),
            );
            for y in 0..8 {
                for x in 0..8 {
                    let inside = (2..6).contains(&x)
                        && (2..6).contains(&y)
                        && (!clipped || ((3..5).contains(&x) && y < 5));
                    let expected = if inside {
                        [0, 0, 0, 255]
                    } else {
                        [0, 255, 0, 255]
                    };
                    assert_eq!(&pixels[(y * 8 + x) * 4..][..4], &expected);
                }
            }
            gl.color_mask(true, true, true, true);
            gl.disable(glow::SCISSOR_TEST);
        }
        let feedback =
            hydra_rust::eval("src(o1).out(o0);src(o1).out(o1);src(o2).out(o2);src(o3).out(o3)")
                .unwrap();
        assert!(renderer.compile_result_atomic(&feedback).is_empty());
        for _ in 0..2 {
            render_multipass(
                &gl,
                &renderer.snapshot(),
                renderer.ping(),
                uniforms([0.0; 128]),
            );
            assert_eq!(pixel(), [0, 255, 0, 255]);
        }
        renderer.ensure_resolution_checked(10, 10).unwrap();
        for _ in 0..2 {
            let mut resized_uniforms = uniforms([0.0; 128]);
            resized_uniforms.resolution = [10.0; 2];
            render_multipass(&gl, &renderer.snapshot(), renderer.ping(), resized_uniforms);
            for output in 0..4 {
                hydra_rust::renderer::render_output_preview(
                    &gl,
                    &renderer.snapshot(),
                    renderer.ping(),
                    output,
                    [0, 0, 8, 8],
                )
                .unwrap();
                assert_eq!(pixel(), [0, 0, 0, 255]);
            }
        }
        renderer.ensure_resolution_checked(8, 8).unwrap();
        let transparent = hydra_rust::eval(
            "solid(0.2,0.4,0.6,0).out(o2);render(o2);region(o2,0.0,0.0,1.0,1.0,3)",
        )
        .unwrap();
        assert!(renderer.compile_result_atomic(&transparent).is_empty());
        render_multipass(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            uniforms([0.0; 128]),
        );
        assert_eq!(pixel(), [51, 102, 153, 255]);
        let regions = hydra_rust::renderer::read_regions(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            [8, 8],
            &transparent.regions,
        )
        .unwrap();
        assert_eq!(regions[0], 0.0);
        gl.color_mask(false, false, false, true);
        gl.clear_buffer_f32_slice(glow::COLOR, 0, &[0.0; 4]);
        gl.enable(glow::SCISSOR_TEST);
        gl.scissor(2, 2, 2, 4);
        gl.color_mask(true, true, true, false);
        hydra_rust::renderer::render_output_preview(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            2,
            [2, 2, 4, 4],
        )
        .unwrap();
        gl.read_pixels(
            0,
            0,
            8,
            8,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut pixels)),
        );
        for y in 0..8 {
            for x in 0..8 {
                let expected_alpha = if (2..4).contains(&x) && (2..6).contains(&y) {
                    255
                } else {
                    0
                };
                assert_eq!(
                    &pixels[(y * 8 + x) * 4..][..4],
                    &[51, 102, 153, expected_alpha]
                );
            }
        }
        let mut mask = [0; 4];
        gl.get_parameter_i32_slice(glow::COLOR_WRITEMASK, &mut mask);
        assert_eq!(mask, [1, 1, 1, 0]);
        gl.disable(glow::SCISSOR_TEST);
        gl.color_mask(true, true, true, true);
        render_multipass(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            uniforms([0.0; 128]),
        );
        assert_eq!(pixel(), [51, 102, 153, 255]);
        let multisample = gl.create_framebuffer().unwrap();
        let storage = gl.create_renderbuffer().unwrap();
        gl.bind_renderbuffer(glow::RENDERBUFFER, Some(storage));
        gl.renderbuffer_storage_multisample(glow::RENDERBUFFER, 4, glow::RGBA8, 8, 8);
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(multisample));
        gl.framebuffer_renderbuffer(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::RENDERBUFFER,
            Some(storage),
        );
        assert_eq!(
            gl.check_framebuffer_status(glow::FRAMEBUFFER),
            glow::FRAMEBUFFER_COMPLETE
        );
        hydra_rust::renderer::render_output_preview(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            2,
            [0, 0, 8, 8],
        )
        .unwrap();
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(target));
        gl.blit_framebuffer(
            0,
            0,
            8,
            8,
            0,
            0,
            8,
            8,
            glow::COLOR_BUFFER_BIT,
            glow::NEAREST,
        );
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
        assert_eq!(pixel(), [51, 102, 153, 255]);
        gl.delete_framebuffer(multisample);
        gl.delete_renderbuffer(storage);

        let camera_feedback =
            include_str!("../examples/gallery/nATep9w13QIg7T9X.hydra").replace("s0.initCam()", "");
        let camera_feedback = hydra_rust::eval(&camera_feedback).unwrap();
        assert!(renderer.compile_result_atomic(&camera_feedback).is_empty());
        renderer.clear_buffers([true; 4]);
        renderer.upload_source(
            0,
            &hydra_rust::source::SourceFrame {
                pixels: vec![32, 64, 96, 64, 96, 32, 96, 32, 64, 64, 32, 96],
                width: 2,
                height: 2,
            },
        );
        for _ in 0..8 {
            render_multipass(
                &gl,
                &renderer.snapshot(),
                renderer.ping(),
                uniforms([0.0; 128]),
            );
            let mut main = [0; 8 * 8 * 4];
            gl.read_pixels(
                0,
                0,
                8,
                8,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut main)),
            );
            hydra_rust::renderer::render_output_preview(
                &gl,
                &renderer.snapshot(),
                renderer.ping(),
                0,
                [0, 0, 8, 8],
            )
            .unwrap();
            gl.read_pixels(
                0,
                0,
                8,
                8,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixels)),
            );
            assert_eq!(main, pixels);
            assert!(main.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255));
        }
        let filled = hydra_rust::eval(
            "solid(1,0,0,1).out(o0);solid(1,0,0,1).out(o1);\
             solid(1,0,0,1).out(o2);solid(1,0,0,1).out(o3);render(o0)",
        )
        .unwrap();
        assert!(renderer.compile_result_atomic(&filled).is_empty());
        for _ in 0..2 {
            render_multipass(
                &gl,
                &renderer.snapshot(),
                renderer.ping(),
                uniforms([0.0; 128]),
            );
        }
        let feedback = hydra_rust::eval(
            "src(o0).out(o0);src(o1).out(o1);src(o2).out(o2);src(o3).out(o3);render(o0)",
        )
        .unwrap();
        assert!(renderer.compile_result_atomic(&feedback).is_empty());
        render_multipass(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            uniforms([0.0; 128]),
        );
        assert_eq!(pixel(), [255, 0, 0, 255]);
        renderer.clear_buffers([true; 4]);
        for _ in 0..2 {
            render_multipass(
                &gl,
                &renderer.snapshot(),
                renderer.ping(),
                uniforms([0.0; 128]),
            );
            for output in 0..4 {
                hydra_rust::renderer::render_output_preview(
                    &gl,
                    &renderer.snapshot(),
                    renderer.ping(),
                    output,
                    [0, 0, 8, 8],
                )
                .unwrap();
                assert_eq!(pixel(), [0, 0, 0, 255]);
            }
        }
        assert_eq!(gl.get_error(), glow::NO_ERROR);
        drop(renderer);
        gl.delete_sampler(sampler);
        gl.delete_vertex_array(vao);
        gl.delete_framebuffer(target);
        gl.delete_texture(texture);
    }
}

#[test]
fn modulation_renders_waveforms_envelopes_clocks_and_repeatable_random_signals() {
    let context = NativeContext::new().unwrap();
    let gl = context.gl();
    let mut renderer = ShaderRenderer::new(gl.clone());
    renderer.ensure_resolution_checked(8, 8).unwrap();
    let mut js = JavascriptRuntime::new(PathBuf::from(env!("CARGO_MANIFEST_DIR"))).unwrap();
    unsafe {
        let texture = gl.create_texture().unwrap();
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            8,
            8,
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
        assert_eq!(
            gl.check_framebuffer_status(glow::FRAMEBUFFER),
            glow::FRAMEBUFFER_COMPLETE
        );
        gl.viewport(0, 0, 8, 8);
        let draw = |renderer: &ShaderRenderer, time: f32, tempo: f32| {
            let mut frame = uniforms([0.0; 128]);
            frame.time = time;
            frame.tempo = tempo;
            render_multipass(&gl, &renderer.snapshot(), renderer.ping(), frame);
            let mut pixel = [0; 4];
            gl.read_pixels(
                4,
                4,
                1,
                1,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixel)),
            );
            assert_eq!(gl.get_error(), glow::NO_ERROR);
            pixel
        };
        for (signal, samples) in [
            ("modulation.lfo('sine')", vec![(0.25, 1.0), (0.75, 0.0)]),
            ("modulation.lfo('triangle')", vec![(0.25, 0.5), (0.5, 1.0)]),
            (
                "modulation.lfo('saw')",
                vec![(0.25, 0.25), (1.25, 0.25), (-0.25, 0.75)],
            ),
            ("modulation.lfo('square')", vec![(0.49, 1.0), (0.5, 0.0)]),
            ("modulation.clock(1,0.25)", vec![(0.24, 1.0), (0.25, 0.0)]),
            ("modulation.clock(1,0)", vec![(0.0, 0.0), (0.5, 0.0)]),
            ("modulation.clock(1,1)", vec![(0.0, 1.0), (0.5, 1.0)]),
            (
                "modulation.envelope(0.25,0.25,1)",
                vec![
                    (0.0, 0.0),
                    (0.125, 0.5),
                    (0.25, 1.0),
                    (0.375, 0.5),
                    (0.5, 0.0),
                    (1.125, 0.5),
                ],
            ),
            (
                "modulation.envelope(0,0.25,1)",
                vec![(0.0, 1.0), (0.125, 0.5), (0.25, 0.0)],
            ),
            (
                "modulation.envelope(0.25,0,1)",
                vec![(0.0, 0.0), (0.125, 0.5), (0.25, 0.0)],
            ),
        ] {
            let graph = js.eval(&format!("solid({signal},0,0,1).out()")).unwrap();
            assert!(
                renderer.compile_result_atomic(&graph).is_empty(),
                "{signal}"
            );
            for (time, expected) in samples {
                let pixel = draw(&renderer, time, 120.0);
                assert!(
                    (pixel[0] as f32 - expected * 255.0).abs() <= 1.0,
                    "{signal}, {time}: {pixel:?}"
                );
            }
        }
        let graph = js
            .eval("solid(modulation.lfo('saw',1,0,'beats'),0,0,1).out()")
            .unwrap();
        assert!(renderer.compile_result_atomic(&graph).is_empty());
        for (tempo, expected) in [(60.0, 0.25), (120.0, 0.5), (240.0, 0.0)] {
            assert!((draw(&renderer, 0.25, tempo)[0] as f32 - expected * 255.0).abs() <= 1.0);
        }
        let graph = js.eval("solid(modulation.sampleHold(1,7),modulation.drift(1,7),modulation.drift(1,13),1).out()").unwrap();
        assert!(renderer.compile_result_atomic(&graph).is_empty());
        let start = draw(&renderer, 0.0, 120.0);
        let middle = draw(&renderer, 0.5, 120.0);
        let end = draw(&renderer, 1.0, 120.0);
        assert_eq!(start[0], start[1]);
        assert_eq!(start[0], middle[0]);
        assert_eq!(end[0], end[1]);
        assert_ne!(start[0], end[0]);
        assert_ne!(start[1], start[2]);
        assert!((middle[1] as f32 - (start[1] as f32 + end[1] as f32) * 0.5).abs() <= 1.0);
        let before = draw(&renderer, 0.99999, 120.0);
        let after = draw(&renderer, 1.00001, 120.0);
        assert!((before[1] as i32 - after[1] as i32).abs() <= 1);
        assert_eq!(draw(&renderer, 0.0, 120.0), start);
        assert_eq!(draw(&renderer, 65536.0, 120.0), start);
        drop(renderer);
        gl.delete_framebuffer(target);
        gl.delete_texture(texture);
    }
}

#[test]
fn graph_replacement_reuses_programs_and_targets_and_discards_only_failed_staging() {
    let context = NativeContext::new().unwrap();
    let gl = context.gl();
    let mut renderer = ShaderRenderer::new(gl.clone());
    renderer.ensure_resolution_checked(8, 8).unwrap();
    let graph = hydra_rust::eval("solid(0.2,0.3,0.4,1.0).blur(1.0).out(o0);").unwrap();
    assert!(renderer.compile_result_atomic(&graph).is_empty());
    let before = GL_CALLS.with_borrow(Clone::clone);
    assert!(renderer.compile_result_atomic(&graph).is_empty());
    let after = GL_CALLS.with_borrow(Clone::clone);
    assert_eq!(after.programs, before.programs);
    assert_eq!(after.textures, before.textures);

    let changed = hydra_rust::eval("solid(0.6,0.3,0.4,1.0).blur(1.0).out(o0);").unwrap();
    assert!(renderer.compile_result_atomic(&changed).is_empty());
    let partial = GL_CALLS.with_borrow(Clone::clone);
    assert_eq!(partial.programs.len(), before.programs.len() + 1);
    assert_eq!(partial.textures, before.textures);
    let mut invalid = hydra_rust::eval("solid(0.6,0.3,0.4,1.0).blur(1.0).out(o0);").unwrap();
    invalid.shaders[1] = Some("void mainImage(out vec4 c,in vec2 st){c=vec4(1.0);}".into());
    invalid.render_plan.passes[0] = "void mainImage(out vec4 c,in vec2 st){c=invalid;}".into();
    assert!(!renderer.compile_result_atomic(&invalid).is_empty());
    let failed = GL_CALLS.with_borrow(Clone::clone);
    assert_eq!(failed.programs.len(), partial.programs.len() + 1);
    unsafe {
        assert!(!gl.is_program(glow::NativeProgram(
            std::num::NonZeroU32::new(*failed.programs.last().unwrap()).unwrap()
        )));
    }
    assert!(renderer.compile_result_atomic(&changed).is_empty());
    assert_eq!(
        GL_CALLS.with_borrow(|calls| calls.programs.len()),
        failed.programs.len()
    );
    renderer.ensure_resolution_checked(16, 16).unwrap();
    assert!(renderer.compile_result_atomic(&changed).is_empty());
    assert_eq!(
        GL_CALLS.with_borrow(|calls| calls.programs.len()),
        failed.programs.len()
    );
    assert_eq!(unsafe { gl.get_error() }, glow::NO_ERROR);
}

#[test]
fn ordinary_graphs_reject_oversized_resolution_before_allocating() {
    let context = NativeContext::new().unwrap();
    let gl = context.gl();
    let mut renderer = ShaderRenderer::new(gl.clone());
    renderer.ensure_resolution_checked(8, 8).unwrap();
    let graph = hydra_rust::eval("solid(1,0,0).out()").unwrap();
    assert!(renderer.compile_result_atomic(&graph).is_empty());
    let before = GL_CALLS.with_borrow(Clone::clone);
    assert!(
        renderer
            .ensure_resolution_checked(4096, 4096)
            .unwrap_err()
            .contains("256 MiB")
    );
    renderer.ensure_resolution(4096, 4096);
    assert_eq!(renderer.resolution(), [8, 8]);
    let after = GL_CALLS.with_borrow(Clone::clone);
    assert_eq!(after.texture_sizes, before.texture_sizes);
    assert_eq!(after.textures, before.textures);
    assert!(renderer.compile_result_atomic(&graph).is_empty());
    assert_eq!(unsafe { gl.get_error() }, glow::NO_ERROR);
}

#[test]
fn shader_cache_reuses_previous_scenes_across_positions_and_preserves_failed_staging() {
    let context = NativeContext::new().unwrap();
    let gl = context.gl();
    let mut renderer = ShaderRenderer::new(gl.clone());
    renderer.ensure_resolution_checked(8, 8).unwrap();
    let first = hydra_rust::eval("solid(0.2,0.3,0.4).blur(1).out()").unwrap();
    let second = hydra_rust::eval("noise(4).blur(1).out()").unwrap();
    assert!(renderer.compile_result_atomic(&first).is_empty());
    assert!(renderer.compile_result_atomic(&second).is_empty());
    let before = GL_CALLS.with_borrow(Clone::clone);
    assert!(renderer.compile_result_atomic(&first).is_empty());
    assert_eq!(
        GL_CALLS.with_borrow(|calls| calls.programs.len()),
        before.programs.len()
    );
    let mut moved = hydra_rust::eval("solid(0.2,0.3,0.4).blur(1).out()").unwrap();
    moved.shaders[1] = moved.shaders[0].take();
    assert!(renderer.compile_result_atomic(&moved).is_empty());
    assert_eq!(
        GL_CALLS.with_borrow(|calls| calls.programs.len()),
        before.programs.len()
    );
    let mut invalid = hydra_rust::eval("solid(0.2,0.3,0.4).blur(1).out()").unwrap();
    invalid.render_plan.passes[0] = "void mainImage(out vec4 c,in vec2 st){c=invalid;}".into();
    assert!(!renderer.compile_result_atomic(&invalid).is_empty());
    let failed = GL_CALLS.with_borrow(Clone::clone);
    assert!(renderer.compile_result_atomic(&second).is_empty());
    assert_eq!(
        GL_CALLS.with_borrow(|calls| calls.programs.len()),
        failed.programs.len()
    );
    let early = hydra_rust::eval("solid(0.001,0,0).out()").unwrap();
    assert!(renderer.compile_result_atomic(&early).is_empty());
    for number in 2..37 {
        let graph =
            hydra_rust::eval(&format!("solid({},0,0).out()", number as f64 / 1000.0)).unwrap();
        assert!(renderer.compile_result_atomic(&graph).is_empty());
    }
    let before = GL_CALLS.with_borrow(|calls| calls.programs.len());
    assert!(renderer.compile_result_atomic(&early).is_empty());
    assert_eq!(
        GL_CALLS.with_borrow(|calls| calls.programs.len()),
        before + 1
    );
    for number in 2..37 {
        let graph = hydra_rust::eval(&format!(
            "solid(0.111,0,0).out(o0);solid({},0,0).out(o1)",
            number as f64 / 1000.0
        ))
        .unwrap();
        assert!(renderer.compile_result_atomic(&graph).is_empty());
    }
    let replacement =
        hydra_rust::eval("solid(0.222,0,0).out(o0);solid(0.036,0,0).out(o1)").unwrap();
    assert!(renderer.compile_result_atomic(&replacement).is_empty());
    let before = GL_CALLS.with_borrow(|calls| calls.programs.len());
    let previous = hydra_rust::eval("solid(0.111,0,0).out(o0);solid(0.036,0,0).out(o1)").unwrap();
    assert!(renderer.compile_result_atomic(&previous).is_empty());
    assert_eq!(GL_CALLS.with_borrow(|calls| calls.programs.len()), before);
    let programs = GL_CALLS.with_borrow(|calls| calls.programs.clone());
    drop(renderer);
    for program in programs {
        assert!(!unsafe {
            gl.is_program(glow::NativeProgram(
                std::num::NonZeroU32::new(program).unwrap(),
            ))
        });
    }
    assert_eq!(unsafe { gl.get_error() }, glow::NO_ERROR);
}

#[test]
fn incremental_previews_reuse_resources_reset_feedback_and_cancel_pending_readbacks() {
    use hydra_rust::renderer::{PreviewRenderer, render_static_preview};

    let context = NativeContext::new().unwrap();
    let gl = context.gl();
    GL_CALLS.with_borrow_mut(|calls| *calls = GlCalls::default());
    let script = "src(o0).add(solid(0.02,0,0,0)).out(o0);history(o0,3).out(o1);render(o1)";
    let graph = hydra_rust::eval(script).unwrap();
    let mut preview = PreviewRenderer::new(gl.clone());
    preview.start(&graph, [0.0; 128]).unwrap();
    let before = GL_CALLS.with_borrow(Clone::clone);
    assert!(
        before
            .texture_sizes
            .iter()
            .all(|&(w, h)| w <= 256 && h <= 256)
    );
    unsafe {
        let pack = gl.create_buffer().unwrap();
        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(pack));
        gl.buffer_data_size(glow::PIXEL_PACK_BUFFER, 16, glow::STREAM_READ);
        gl.pixel_store_i32(glow::PACK_ALIGNMENT, 8);
        gl.pixel_store_i32(glow::PACK_ROW_LENGTH, 7);
        gl.viewport(1, 2, 6, 5);
        gl.enable(glow::SCISSOR_TEST);
        gl.scissor(0, 0, 0, 0);
        gl.color_mask(false, false, false, false);
        for frame in 1..=8 {
            assert!(preview.poll().unwrap().is_none());
            GL_CALLS.with_borrow(|calls| {
                assert_eq!(calls.draws - before.draws, frame * 3);
                assert_eq!(calls.readbacks - before.readbacks, usize::from(frame == 8));
                assert_eq!(calls.buffer_reads, before.buffer_reads);
            });
            let mut viewport = [0; 4];
            gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
            assert_eq!(viewport, [1, 2, 6, 5]);
            assert!(gl.is_enabled(glow::SCISSOR_TEST));
            assert_eq!(gl.get_parameter_i32(glow::PACK_ALIGNMENT), 8);
            assert_eq!(gl.get_parameter_i32(glow::PACK_ROW_LENGTH), 7);
            assert_eq!(
                gl.get_parameter_i32(glow::PIXEL_PACK_BUFFER_BINDING),
                pack.0.get() as i32
            );
            let mut mask = [1; 4];
            gl.get_parameter_i32_slice(glow::COLOR_WRITEMASK, &mut mask);
            assert_eq!(mask, [0; 4]);
        }
        GL_CALLS.with_borrow_mut(|calls| calls.force_pending = true);
        for _ in 0..3 {
            assert!(preview.poll().unwrap().is_none());
        }
        GL_CALLS.with_borrow(|calls| {
            assert_eq!(calls.buffer_reads, before.buffer_reads);
            assert_eq!(calls.fence_waits, [(0, 0); 3]);
        });
        preview.cancel();
        assert!(preview.poll().unwrap().is_none());
        preview.start(&graph, [0.0; 128]).unwrap();
        GL_CALLS.with_borrow(|calls| {
            assert_eq!(calls.programs, before.programs);
            assert_eq!(calls.textures, before.textures);
        });
        for _ in 0..8 {
            assert!(preview.poll().unwrap().is_none());
        }
        assert!(preview.poll().unwrap().is_none());
        GL_CALLS.with_borrow_mut(|calls| calls.force_pending = false);
        gl.finish();
        let actual = preview.poll().unwrap().unwrap();
        assert!(preview.poll().unwrap().is_none());
        assert_eq!(
            actual,
            render_static_preview(gl.clone(), &graph, [0.0; 128]).unwrap()
        );
        assert!((actual[0] as i32 - 25).abs() <= 2);

        let nearest = hydra_rust::eval(
            "o0.setNearest();noise(8).out(o0);src(o0).rotate(0.2).out(o1);render(o1)",
        )
        .unwrap();
        let linear =
            hydra_rust::eval("noise(8).out(o0);src(o0).rotate(0.2).out(o1);render(o1)").unwrap();
        preview.start(&nearest, [0.0; 128]).unwrap();
        for _ in 0..8 {
            preview.poll().unwrap();
        }
        // Replacing a queued readback must not publish the previous selection.
        preview.start(&linear, [0.0; 128]).unwrap();
        assert!(preview.poll().unwrap().is_none());
        for _ in 1..8 {
            assert!(preview.poll().unwrap().is_none());
        }
        gl.finish();
        let linear_image = preview.poll().unwrap().unwrap();
        assert_eq!(
            linear_image,
            render_static_preview(gl.clone(), &linear, [0.0; 128]).unwrap()
        );
        assert_ne!(
            linear_image,
            render_static_preview(gl.clone(), &nearest, [0.0; 128]).unwrap()
        );

        let mut invalid = hydra_rust::eval(script).unwrap();
        invalid.shaders[0] = Some("void mainImage(out vec4 c,in vec2 st){c=invalid;}".into());
        assert!(preview.start(&invalid, [0.0; 128]).is_err());
        assert!(preview.poll().unwrap().is_none());
        preview.start(&graph, [0.0; 128]).unwrap();
        for _ in 0..8 {
            preview.poll().unwrap();
        }
        gl.finish();
        assert_eq!(preview.poll().unwrap().unwrap(), actual);
        assert!(GL_CALLS.with_borrow(|calls| calls.fence_waits.iter().all(|wait| *wait == (0, 0))));
        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
        gl.delete_buffer(pack);
        assert_eq!(gl.get_error(), glow::NO_ERROR);
    }
}

#[test]
fn extension_examples_compile_in_both_scripting_languages() {
    let context = NativeContext::new().unwrap();
    let gl = context.gl();
    let mut renderer = ShaderRenderer::new(gl);
    renderer.ensure_resolution_checked(8, 8).unwrap();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut examples = std::fs::read_dir(root.join("examples/extensions"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "hydra")
        })
        .collect::<Vec<_>>();
    examples.sort();
    assert!(!examples.is_empty());
    for path in examples {
        let name = path.file_stem().unwrap().to_str().unwrap();
        if name == "region_osc" && !cfg!(feature = "osc") {
            continue;
        }
        let native = hydra_rust::eval(&std::fs::read_to_string(&path).unwrap())
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let errors = renderer.compile_result_atomic(&native);
        assert!(errors.is_empty(), "{}: {errors:?}", path.display());
        let path = root.join(format!("examples/javascript/extensions/{name}.js"));
        let mut js = JavascriptRuntime::new(root.clone()).unwrap();
        let graph = js
            .eval(&std::fs::read_to_string(&path).unwrap())
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let errors = renderer.compile_result_atomic(&graph);
        assert!(errors.is_empty(), "{}: {errors:?}", path.display());
        js.frame(JavascriptFrame {
            time: 1.0,
            ..Default::default()
        })
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    }
}

#[test]
fn extended_gpu_passes_history_and_region_readback() {
    let context = NativeContext::new().unwrap();
    let gl = context.gl();
    let mut renderer = ShaderRenderer::new(gl.clone());
    renderer.ensure_resolution_checked(8, 8).unwrap();
    let mut js = JavascriptRuntime::new(PathBuf::from(env!("CARGO_MANIFEST_DIR"))).unwrap();
    unsafe {
        let texture = gl.create_texture().unwrap();
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            8,
            8,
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
        gl.viewport(0, 0, 8, 8);
        let draw = |renderer: &ShaderRenderer, values: [f32; 128], size: f32| {
            let mut frame = uniforms(values);
            frame.resolution = [size; 2];
            render_multipass(&gl, &renderer.snapshot(), renderer.ping(), frame);
            let mut pixels = [0; 8 * 8 * 4];
            gl.read_pixels(
                0,
                0,
                8,
                8,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixels)),
            );
            assert_eq!(gl.get_error(), glow::NO_ERROR);
            pixels
        };
        for (channel, input) in [("r", 0.1_f32), ("g", 0.3), ("b", 0.5), ("a", 0.7)] {
            for (arguments, expected) in [
                ("", input),
                ("0.5", input * 0.5),
                ("0.5,0.1", input * 0.5 + 0.1),
                ("-1.0,1.0", 1.0 - input),
            ] {
                let script = format!("solid(0.1,0.3,0.5,0.7).{channel}({arguments}).out()");
                js.reset(JavascriptSettings::default()).unwrap();
                for (language, mut graph) in [
                    ("Rhai", hydra_rust::eval(&script).unwrap()),
                    ("JavaScript", js.eval(&script).unwrap()),
                ] {
                    graph.regions = (0..4)
                        .map(|channel| hydra_rust::extended::Region {
                            output: 0,
                            rect: [0.0, 0.0, 1.0, 1.0],
                            channel,
                        })
                        .collect();
                    assert!(renderer.compile_result_atomic(&graph).is_empty());
                    draw(&renderer, [0.0; 128], 8.0);
                    let values = hydra_rust::renderer::read_regions(
                        &gl,
                        &renderer.snapshot(),
                        renderer.ping(),
                        [8, 8],
                        &graph.regions,
                    )
                    .unwrap();
                    for actual in &values[..4] {
                        assert!(
                            (actual - expected).abs() <= 1.0 / 255.0,
                            "{language}: {script}: {values:?}"
                        );
                    }
                }
            }
        }
        for (effect, left, right) in [
            ("blur", 85, 170),
            ("sharpen", 0, 255),
            ("sobel", 255, 255),
            ("emboss", 255, 255),
            ("dilate", 255, 255),
            ("erode", 0, 0),
        ] {
            js.reset(JavascriptSettings::default()).unwrap();
            let result=js.eval(&format!("setFunction({{name:'stepImage',type:'src',inputs:[],glsl:'return vec4(vec3(step(0.5,st.x)),1.0);'}});stepImage().{effect}(1).out()")).unwrap();
            assert_eq!(result.render_plan.passes.len(), 2);
            assert!(
                renderer.compile_result_atomic(&result).is_empty(),
                "{effect}"
            );
            let pixels = draw(&renderer, [0.0; 128], 8.0);
            for (x, expected) in [(3, left), (4, right)] {
                assert!(
                    (pixels[(4 * 8 + x) * 4] as i32 - expected).abs() <= 1,
                    "{effect}: {pixels:?}"
                );
            }
        }
        for (compact, reference) in [
            (
                "noise(5).blur(1.25).blur(0.75).blur(2).blur(1).out()",
                "noise(5).blur(1.25).color(1,1,1,1).blur(0.75).color(1,1,1,1).blur(2).color(1,1,1,1).blur(1).out()",
            ),
            (
                "noise(5).blur(1.25).sharpen(0.75).emboss(2).erode(1).out()",
                "noise(5).blur(1.25).color(1,1,1,1).sharpen(0.75).color(1,1,1,1).emboss(2).color(1,1,1,1).erode(1).out()",
            ),
        ] {
            js.reset(JavascriptSettings::default()).unwrap();
            let graph = js.eval(compact).unwrap();
            assert_eq!(graph.render_plan.passes.len(), 5);
            assert!(renderer.compile_result_atomic(&graph).is_empty());
            let expected = draw(&renderer, [0.0; 128], 8.0);
            js.reset(JavascriptSettings::default()).unwrap();
            let graph = js.eval(reference).unwrap();
            assert_eq!(graph.render_plan.passes.len(), 8);
            assert!(renderer.compile_result_atomic(&graph).is_empty());
            assert_eq!(draw(&renderer, [0.0; 128], 8.0), expected);
        }
        js.reset(JavascriptSettings::default()).unwrap();
        let spatial=js.eval("setFunction({name:'rampImage',type:'src',inputs:[],glsl:'return vec4(st.x,0.0,0.0,1.0);'});solid(rampImage(),0,0,1).out()").unwrap();
        assert!(renderer.compile_result_atomic(&spatial).is_empty());
        let pixels = draw(&renderer, [0.0; 128], 8.0);
        assert!((pixels[4 * 8 * 4] as i32 - 16).abs() <= 1);
        assert!((pixels[(4 * 8 + 7) * 4] as i32 - 239).abs() <= 1);

        js.reset(JavascriptSettings::default()).unwrap();
        let history=js.eval("solid(()=>time,0,0,1).out();history(o0,3).out(o1);history(o0,8).out(o2);render(o1)").unwrap();
        assert!(renderer.compile_result_atomic(&history).is_empty());
        for frame in 0..12 {
            if frame == 5 {
                assert!(renderer.compile_result_atomic(&history).is_empty());
            }
            if frame == 6 {
                let mut invalid = js.eval("").unwrap();
                invalid
                    .render_plan
                    .passes
                    .push("void mainImage(out vec4 c,in vec2 st){c=invalid;}".into());
                assert!(!renderer.compile_result_atomic(&invalid).is_empty());
                assert!(renderer.ensure_resolution_checked(4096, 4096).is_err());
            }
            let values = js
                .frame(JavascriptFrame {
                    time: (frame + 1) as f32 / 20.0,
                    ..Default::default()
                })
                .unwrap();
            let pixels = draw(&renderer, values, 8.0);
            let expected = if frame < 3 {
                0.0
            } else {
                (frame - 2) as f32 / 20.0 * 255.0
            };
            assert!(
                (pixels[(4 * 8 + 4) * 4] as f32 - expected).abs() <= 1.0,
                "frame {frame}"
            );
        }
        let eight = js.eval("render(o2)").unwrap();
        assert!(renderer.compile_result_atomic(&eight).is_empty());
        let pixels = draw(&renderer, [0.0; 128], 8.0);
        assert!((pixels[(4 * 8 + 4) * 4] as i32 - 64).abs() <= 1);
        renderer.clear_buffers([true, false, false, false]);
        let pixels = draw(&renderer, [0.0; 128], 8.0);
        assert_eq!(pixels[(4 * 8 + 4) * 4], 0);
        renderer.ensure_resolution_checked(16, 16).unwrap();
        let pixels = draw(&renderer, [0.0; 128], 16.0);
        assert_eq!(pixels[(4 * 8 + 4) * 4], 0);

        js.reset(JavascriptSettings::default()).unwrap();
        let regions = js
            .eval("solid(()=>time,0.5,0.75,1).out();region(o0,0,0,1,1,0);region(o0,0,0,1,1,4)")
            .unwrap();
        assert!(renderer.compile_result_atomic(&regions).is_empty());
        draw(&renderer, [0.25; 128], 16.0);
        let read = gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING);
        let write = gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING);
        gl.enable(glow::SCISSOR_TEST);
        gl.scissor(0, 0, 0, 0);
        gl.pixel_store_i32(glow::PACK_ALIGNMENT, 8);
        let values = hydra_rust::renderer::read_regions(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            [16, 16],
            &regions.regions,
        )
        .unwrap();
        assert!((values[0] - 0.25).abs() < 0.005);
        assert!((values[1] - (0.25 * 0.2126 + 0.5 * 0.7152 + 0.75 * 0.0722)).abs() < 0.005);
        assert_eq!(gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING), read);
        assert_eq!(gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING), write);
        assert_eq!(gl.get_parameter_i32(glow::PACK_ALIGNMENT), 8);
        assert!(gl.is_enabled(glow::SCISSOR_TEST));
        let pack = gl.create_buffer().unwrap();
        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(pack));
        gl.buffer_data_size(glow::PIXEL_PACK_BUFFER, 1024, glow::STREAM_READ);
        gl.pixel_store_i32(glow::PACK_ROW_LENGTH, 20);
        gl.pixel_store_i32(glow::PACK_SKIP_ROWS, 1);
        gl.pixel_store_i32(glow::PACK_SKIP_PIXELS, 2);
        GL_CALLS.with_borrow_mut(|calls| calls.force_pending = true);
        let before = GL_CALLS.with_borrow(|calls| calls.readbacks);
        for index in 0..4 {
            if index < 3 {
                gl.disable(glow::SCISSOR_TEST);
                let mut frame = uniforms([0.25 + index as f32 * 0.25; 128]);
                frame.resolution = [16.0; 2];
                render_multipass(&gl, &renderer.snapshot(), renderer.ping(), frame);
                gl.enable(glow::SCISSOR_TEST);
            }
            assert!(
                hydra_rust::renderer::read_regions_async(
                    &gl,
                    &renderer.snapshot(),
                    renderer.ping(),
                    [16, 16],
                    &regions.regions,
                    true
                )
                .unwrap()
                .is_none()
            );
            assert_eq!(
                gl.get_parameter_i32(glow::PIXEL_PACK_BUFFER_BINDING),
                pack.0.get() as i32
            );
            assert_eq!(gl.get_parameter_i32(glow::PACK_ROW_LENGTH), 20);
            assert_eq!(gl.get_parameter_i32(glow::PACK_SKIP_ROWS), 1);
            assert_eq!(gl.get_parameter_i32(glow::PACK_SKIP_PIXELS), 2);
        }
        assert_eq!(GL_CALLS.with_borrow(|calls| calls.readbacks), before + 3);
        let mut invalid = hydra_rust::eval("solid(0,0,0,1).out()").unwrap();
        invalid.shaders[0] = Some("void mainImage(out vec4 c,in vec2 st){c=invalid;}".into());
        assert!(!renderer.compile_result_atomic(&invalid).is_empty());
        gl.finish();
        GL_CALLS.with_borrow_mut(|calls| calls.force_pending = false);
        let completed = hydra_rust::renderer::read_regions_async(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            [16, 16],
            &regions.regions,
            false,
        )
        .unwrap()
        .unwrap();
        assert!((completed[0] - 0.75).abs() < 0.005);
        assert!((completed[1] - (0.75 * 0.2126 + 0.5 * 0.7152 + 0.75 * 0.0722)).abs() < 0.005);
        assert!(GL_CALLS.with_borrow(|calls| {
            calls
                .fence_waits
                .iter()
                .all(|(flags, timeout)| *flags == 0 && *timeout == 0)
        }));
        assert_eq!(GL_CALLS.with_borrow(|calls| calls.readbacks), before + 3);
        assert!(
            hydra_rust::renderer::read_regions_async(
                &gl,
                &renderer.snapshot(),
                renderer.ping(),
                [16, 16],
                &regions.regions,
                true
            )
            .unwrap()
            .is_none()
        );
        assert!(renderer.compile_result_atomic(&regions).is_empty());
        gl.finish();
        assert!(
            hydra_rust::renderer::read_regions_async(
                &gl,
                &renderer.snapshot(),
                renderer.ping(),
                [16, 16],
                &regions.regions,
                false
            )
            .unwrap()
            .is_none()
        );
        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
        gl.delete_buffer(pack);
        for field in [
            glow::PACK_ROW_LENGTH,
            glow::PACK_SKIP_ROWS,
            glow::PACK_SKIP_PIXELS,
        ] {
            gl.pixel_store_i32(field, 0);
        }
        gl.disable(glow::SCISSOR_TEST);
        js.reset(JavascriptSettings::default()).unwrap();
        let mut script = "setFunction({name:'atlasRamp',type:'src',inputs:[],glsl:'return vec4(st.x,0.5,0.75,1.0);'});atlasRamp().out();".to_string();
        for slot in 0..16 {
            script.push_str(&format!(
                "region(o0,{},0,0.25,1,{});",
                (slot % 4) as f32 / 4.0,
                slot % 5
            ));
        }
        let atlas = js.eval(&script).unwrap();
        assert!(renderer.compile_result_atomic(&atlas).is_empty());
        draw(&renderer, [0.0; 128], 16.0);
        let before = GL_CALLS.with_borrow(|calls| calls.readbacks);
        let values = hydra_rust::renderer::read_regions(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            [16, 16],
            &atlas.regions,
        )
        .unwrap();
        assert_eq!(GL_CALLS.with_borrow(|calls| calls.readbacks), before + 1);
        for (slot, value) in values.iter().enumerate() {
            let red = ((slot % 4) as f32 + 0.5) / 4.0;
            let expected = match slot % 5 {
                0 => red,
                1 => 0.5,
                2 => 0.75,
                3 => 1.0,
                _ => red * 0.2126 + 0.5 * 0.7152 + 0.75 * 0.0722,
            };
            assert!(
                (value - expected).abs() < 0.005,
                "region {slot}: {value} versus {expected}"
            );
        }
        renderer.prepare_capture([4, 3]).unwrap();
        let textures = GL_CALLS.with_borrow(|calls| calls.textures);
        renderer.prepare_capture([4, 3]).unwrap();
        assert_eq!(GL_CALLS.with_borrow(|calls| calls.textures), textures);
        gl.enable(glow::SCISSOR_TEST);
        let readbacks = GL_CALLS.with_borrow(|calls| calls.readbacks);
        let (width, height, pixels) =
            hydra_rust::renderer::read_capture(&gl, &renderer.snapshot(), [8, 8]).unwrap();
        assert_eq!((width, height, pixels.len()), (4, 3, 36));
        assert!((pixels[0] as i32 - 32).abs() <= 1);
        assert!((pixels[9] as i32 - 223).abs() <= 1);
        assert_eq!(GL_CALLS.with_borrow(|calls| calls.readbacks), readbacks + 1);
        assert_eq!(gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING), read);
        assert_eq!(gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING), write);
        assert_eq!(gl.get_parameter_i32(glow::PACK_ALIGNMENT), 8);
        assert!(gl.is_enabled(glow::SCISSOR_TEST));
        let pack = gl.create_buffer().unwrap();
        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(pack));
        gl.buffer_data_size(glow::PIXEL_PACK_BUFFER, 16, glow::STREAM_READ);
        gl.pixel_store_i32(glow::PACK_ROW_LENGTH, 7);
        let before = GL_CALLS.with_borrow(Clone::clone);
        GL_CALLS.with_borrow_mut(|calls| calls.force_pending = true);
        for _ in 0..4 {
            assert!(
                hydra_rust::renderer::read_capture_async(&gl, &renderer.snapshot(), [8, 8], true,)
                    .unwrap()
                    .is_none()
            );
        }
        GL_CALLS.with_borrow(|calls| {
            assert_eq!(calls.readbacks, before.readbacks + 3);
            assert_eq!(calls.buffer_reads, before.buffer_reads);
            assert_eq!(calls.buffers, before.buffers + 3);
        });
        GL_CALLS.with_borrow_mut(|calls| calls.force_pending = false);
        gl.finish();
        let completed =
            hydra_rust::renderer::read_capture_async(&gl, &renderer.snapshot(), [8, 8], false)
                .unwrap()
                .unwrap();
        assert_eq!(completed, (4, 3, pixels));
        assert_eq!(
            GL_CALLS.with_borrow(|calls| calls.buffer_reads),
            before.buffer_reads + 1
        );
        assert_eq!(gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING), read);
        assert_eq!(gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING), write);
        assert_eq!(
            gl.get_parameter_i32(glow::PIXEL_PACK_BUFFER_BINDING),
            pack.0.get() as i32
        );
        assert_eq!(gl.get_parameter_i32(glow::PACK_ALIGNMENT), 8);
        assert_eq!(gl.get_parameter_i32(glow::PACK_ROW_LENGTH), 7);
        assert!(gl.is_enabled(glow::SCISSOR_TEST));
        GL_CALLS.with_borrow_mut(|calls| calls.force_pending = true);
        assert!(
            hydra_rust::renderer::read_capture_async(&gl, &renderer.snapshot(), [8, 8], true,)
                .unwrap()
                .is_none()
        );
        renderer.prepare_capture([2, 2]).unwrap();
        GL_CALLS.with_borrow_mut(|calls| calls.force_pending = false);
        assert!(
            hydra_rust::renderer::read_capture_async(&gl, &renderer.snapshot(), [8, 8], false,)
                .unwrap()
                .is_none()
        );
        assert!(
            hydra_rust::renderer::read_capture_async(&gl, &renderer.snapshot(), [8, 8], true,)
                .unwrap()
                .is_none()
        );
        gl.finish();
        let (width, height, pixels) =
            hydra_rust::renderer::read_capture_async(&gl, &renderer.snapshot(), [8, 8], false)
                .unwrap()
                .unwrap();
        assert_eq!((width, height, pixels.len()), (2, 2, 12));
        renderer.cancel_capture_readback();
        assert!(
            hydra_rust::renderer::read_capture_async(&gl, &renderer.snapshot(), [8, 8], false,)
                .unwrap()
                .is_none()
        );
        assert!(GL_CALLS.with_borrow(|calls| calls.fence_waits.iter().all(|wait| *wait == (0, 0))));
        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
        gl.pixel_store_i32(glow::PACK_ROW_LENGTH, 0);
        gl.delete_buffer(pack);
        assert_eq!(gl.get_error(), glow::NO_ERROR);
        gl.disable(glow::SCISSOR_TEST);
        gl.delete_framebuffer(target);
        gl.delete_texture(texture);
    }
}

#[test]
fn native_rendering_uploads_callbacks_and_preserves_programs_after_compile_failure() {
    let context = NativeContext::new().unwrap();
    let gl = context.gl();
    let mut renderer = ShaderRenderer::new(gl.clone());
    renderer.ensure_resolution(8, 8);
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut js = JavascriptRuntime::new(root.clone()).unwrap();
    let graph = js.eval("solid(()=>time,0,0,1).out()").unwrap();
    assert!(
        renderer
            .compile_buffers_atomic(&graph.shaders, graph.render_mode)
            .is_empty()
    );

    unsafe {
        let texture = gl.create_texture().unwrap();
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            8,
            8,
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
        assert_eq!(
            gl.check_framebuffer_status(glow::FRAMEBUFFER),
            glow::FRAMEBUFFER_COMPLETE
        );
        gl.viewport(0, 0, 8, 8);
        for time in [0.25, 0.5] {
            let values = js
                .frame(JavascriptFrame {
                    time,
                    ..Default::default()
                })
                .unwrap();
            render_multipass(&gl, &renderer.snapshot(), renderer.ping(), uniforms(values));
            let mut pixel = [0; 4];
            gl.read_pixels(
                4,
                4,
                1,
                1,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixel)),
            );
            assert!((pixel[0] as f32 - time * 255.0).abs() <= 1.0, "{pixel:?}");
            assert_eq!(&pixel[1..3], &[0, 0]);
            if time == 0.25 {
                let bad = js
                    .eval(
                        "o0.clear();solid(()=>0.9).out();setFunction({name:'broken',type:'src',\
                         inputs:[],glsl:'return invalid;'});broken().out(o1);render(o1)",
                    )
                    .unwrap();
                assert!(
                    !renderer
                        .compile_buffers_atomic(&bad.shaders, bad.render_mode)
                        .is_empty()
                );
                js.rollback_last_eval().unwrap();
            }
        }
        js.reset(JavascriptSettings::default()).unwrap();
        let mut retained = [0.0; 128];
        retained[0] = 0.5;
        render_multipass(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            uniforms(retained),
        );
        let mut pixel = [0; 4];
        gl.read_pixels(
            4,
            4,
            1,
            1,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut pixel)),
        );
        assert!((pixel[0] as i32 - 128).abs() <= 1, "{pixel:?}");
        let replacement = js.eval("solid(()=>0.75,0,0,1).out()").unwrap();
        assert!(
            renderer
                .compile_buffers_atomic(&replacement.shaders, replacement.render_mode)
                .is_empty()
        );
        let values = js.frame(JavascriptFrame::default()).unwrap();
        render_multipass(&gl, &renderer.snapshot(), renderer.ping(), uniforms(values));
        gl.read_pixels(
            4,
            4,
            1,
            1,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut pixel)),
        );
        assert!((pixel[0] as i32 - 191).abs() <= 1, "{pixel:?}");

        js.reset(JavascriptSettings::default()).unwrap();
        let filled = js
            .eval("solid(1,0,0,1).out();solid(0,1,0,1).out(o1)")
            .unwrap();
        assert!(
            renderer
                .compile_buffers_atomic(&filled.shaders, filled.render_mode)
                .is_empty()
        );
        for _ in 0..2 {
            render_multipass(
                &gl,
                &renderer.snapshot(),
                renderer.ping(),
                uniforms([0.0; 128]),
            );
        }
        let feedback = js.eval("src(o0).out();src(o1).out(o1);o0.clear()").unwrap();
        assert!(
            renderer
                .compile_buffers_atomic(&feedback.shaders, feedback.render_mode)
                .is_empty()
        );
        let draw = gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING);
        let read = gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING);
        gl.enable(glow::SCISSOR_TEST);
        gl.scissor(0, 0, 0, 0);
        gl.color_mask(false, false, false, false);
        renderer.clear_buffers(feedback.buffer_clear);
        assert_eq!(gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING), draw);
        assert_eq!(gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING), read);
        assert!(gl.is_enabled(glow::SCISSOR_TEST));
        let mut mask = [1; 4];
        gl.get_parameter_i32_slice(glow::COLOR_WRITEMASK, &mut mask);
        assert_eq!(mask, [0; 4]);
        gl.disable(glow::SCISSOR_TEST);
        gl.color_mask(true, true, true, true);
        for _ in 0..2 {
            render_multipass(
                &gl,
                &renderer.snapshot(),
                renderer.ping(),
                uniforms([0.0; 128]),
            );
            gl.read_pixels(
                4,
                4,
                1,
                1,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixel)),
            );
            assert_eq!(&pixel[..3], &[0, 0, 0]);
        }
        let retained = js.eval("render(o1)").unwrap();
        assert!(
            renderer
                .compile_buffers_atomic(&retained.shaders, retained.render_mode)
                .is_empty()
        );
        render_multipass(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            uniforms([0.0; 128]),
        );
        gl.read_pixels(
            4,
            4,
            1,
            1,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut pixel)),
        );
        assert_eq!(&pixel[..3], &[0, 255, 0]);
        let sampler = js.eval(
            "setFunction({name:'_sample',type:'src',inputs:[{name:'_tex',type:'sampler2D',default:o1}],\
             glsl:'return texture2D(_tex,_st);'});_sample().out();render(o0)"
        ).unwrap();
        assert!(
            renderer
                .compile_buffers_atomic(&sampler.shaders, sampler.render_mode)
                .is_empty()
        );
        render_multipass(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            uniforms([0.0; 128]),
        );
        gl.read_pixels(
            4,
            4,
            1,
            1,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut pixel)),
        );
        assert_eq!(&pixel[..3], &[0, 255, 0]);
        renderer.upload_source(
            2,
            &hydra_rust::source::SourceFrame {
                pixels: [255, 0, 0].repeat(4),
                width: 2,
                height: 2,
            },
        );
        let source = js.eval("_sample(s2).out()").unwrap();
        assert!(
            renderer
                .compile_buffers_atomic(&source.shaders, source.render_mode)
                .is_empty()
        );
        render_multipass(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            uniforms([0.0; 128]),
        );
        gl.read_pixels(
            4,
            4,
            1,
            1,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut pixel)),
        );
        assert_eq!(&pixel[..3], &[255, 0, 0]);
        renderer.clear_source(2);
        render_multipass(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            uniforms([0.0; 128]),
        );
        gl.read_pixels(
            4,
            4,
            1,
            1,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut pixel)),
        );
        assert_eq!(&pixel[..3], &[0, 0, 0]);
        renderer.upload_source(
            2,
            &hydra_rust::source::SourceFrame {
                pixels: [0, 0, 255].repeat(4),
                width: 2,
                height: 2,
            },
        );
        render_multipass(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            uniforms([0.0; 128]),
        );
        gl.read_pixels(
            4,
            4,
            1,
            1,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut pixel)),
        );
        assert_eq!(&pixel[..3], &[0, 0, 255]);

        js.reset(JavascriptSettings::default()).unwrap();
        let accumulating = js
            .eval("src(o0).add(solid(0.1,0,0,0)).out();src(s2).out(o1)")
            .unwrap();
        assert!(renderer.compile_result_atomic(&accumulating).is_empty());
        for frames in [4, 3] {
            renderer.clear_buffers([true; 4]);
            for frame in 1..=frames {
                render_multipass(
                    &gl,
                    &renderer.snapshot(),
                    renderer.ping(),
                    uniforms([0.0; 128]),
                );
                gl.read_pixels(
                    4,
                    4,
                    1,
                    1,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(&mut pixel)),
                );
                assert!((pixel[0] as i32 - frame * 26).abs() <= 1, "{pixel:?}");
                assert_eq!(&pixel[1..3], &[0, 0]);
            }
        }
        let source_after_reset = js.eval("render(o1)").unwrap();
        assert!(
            renderer
                .compile_result_atomic(&source_after_reset)
                .is_empty()
        );
        render_multipass(
            &gl,
            &renderer.snapshot(),
            renderer.ping(),
            uniforms([0.0; 128]),
        );
        gl.read_pixels(
            4,
            4,
            1,
            1,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut pixel)),
        );
        assert_eq!(&pixel[..3], &[0, 0, 255]);
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        gl.delete_framebuffer(target);
        gl.delete_texture(texture);
        assert_eq!(gl.get_error(), glow::NO_ERROR);
    }

    let example_root = root.join("examples/javascript");
    let mut example = JavascriptRuntime::new(example_root.clone()).unwrap();
    let example = example
        .eval(&std::fs::read_to_string(example_root.join("live.js")).unwrap())
        .unwrap();
    assert!(
        renderer
            .compile_buffers_atomic(&example.shaders, example.render_mode)
            .is_empty()
    );
    for code in [
        "osc(10).tileable(()=>0.15).out()",
        "strokeText('Hydra',{lineWidth:'3px'}).out()",
        "setFunction({name:'_localCoord',type:'coord',glsl:'vec2 st = _st * 2.0; return st;'});osc(10)._localCoord().out()",
        "setFunction({name:'_localColor',type:'color',glsl:'vec4 c0 = _c0 * 0.5; return c0;'});osc(10)._localColor().out()",
        "setFunction({name:'_loopColor',type:'color',glsl:'for(int c0=0;c0<1;c0++) {} return c0;'});osc(10)._loopColor().out()",
        "setFunction({name:'_unusedBroken',type:'src',glsl:'return invalid;'});osc(10).out()",
        "setFunction({name:'_fields',type:'src',inputs:[{name:'_in',type:'float',default:0.25}],\
         glsl:'struct Data { float _in; float time; }; Data data; data._in=0.4; data.time=0.1; return vec4(_in+data. /* field */ _in+data.time);'});_fields().out()",
    ] {
        let graph = JavascriptRuntime::new(root.clone())
            .unwrap()
            .eval(code)
            .unwrap();
        assert!(
            renderer
                .compile_buffers_atomic(&graph.shaders, graph.render_mode)
                .is_empty()
        );
        if let Some(text) = &graph.text_data {
            renderer.upload_text(text);
        }
    }
    let override_graph = js
        .eval(
            "setFunction({name:'osc',type:'src',inputs:[],glsl:'return vec4(_st,0,1);'});\
             osc().out()",
        )
        .unwrap();
    assert!(
        renderer
            .compile_buffers_atomic(&override_graph.shaders, override_graph.render_mode)
            .is_empty()
    );
    let module_path = example_root.join("module.mjs");
    let mut module = JavascriptRuntime::new(example_root).unwrap();
    let module_graph = module
        .eval_named(
            &std::fs::read_to_string(&module_path).unwrap(),
            &module_path,
        )
        .unwrap();
    assert!(
        renderer
            .compile_buffers_atomic(&module_graph.shaders, module_graph.render_mode)
            .is_empty()
    );
    assert!(
        module
            .frame(JavascriptFrame {
                time: 0.5,
                ..Default::default()
            })
            .unwrap()
            .iter()
            .any(|value| *value > 0.0)
    );
}
