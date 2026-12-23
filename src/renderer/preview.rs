use super::*;

struct GraphicsState<'a> {
    gl: &'a glow::Context,
    read: i32,
    draw: i32,
    viewport: [i32; 4],
    program: i32,
    vao: i32,
    buffer: i32,
    active: i32,
    textures: Vec<(i32, i32)>,
    mask: [i32; 4],
    enabled: [(u32, bool); 5],
    pack: [i32; 4],
    unpack: [i32; 4],
    pack_buffer: i32,
    unpack_buffer: i32,
}

impl<'a> GraphicsState<'a> {
    unsafe fn save(gl: &'a glow::Context) -> Self {
        unsafe {
            let active = gl.get_parameter_i32(glow::ACTIVE_TEXTURE);
            let textures = (0..gl.get_parameter_i32(glow::MAX_TEXTURE_IMAGE_UNITS))
                .map(|unit| {
                    gl.active_texture(glow::TEXTURE0 + unit as u32);
                    (
                        gl.get_parameter_i32(glow::TEXTURE_BINDING_2D),
                        gl.get_parameter_i32(glow::SAMPLER_BINDING),
                    )
                })
                .collect();
            let mut viewport = [0; 4];
            let mut mask = [0; 4];
            gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
            gl.get_parameter_i32_slice(glow::COLOR_WRITEMASK, &mut mask);
            Self {
                gl,
                read: gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING),
                draw: gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING),
                viewport,
                program: gl.get_parameter_i32(glow::CURRENT_PROGRAM),
                vao: gl.get_parameter_i32(glow::VERTEX_ARRAY_BINDING),
                buffer: gl.get_parameter_i32(glow::ARRAY_BUFFER_BINDING),
                active,
                textures,
                mask,
                enabled: [
                    glow::BLEND,
                    glow::SCISSOR_TEST,
                    glow::DEPTH_TEST,
                    glow::CULL_FACE,
                    glow::FRAMEBUFFER_SRGB,
                ]
                .map(|flag| (flag, gl.is_enabled(flag))),
                pack: [
                    glow::PACK_ALIGNMENT,
                    glow::PACK_ROW_LENGTH,
                    glow::PACK_SKIP_ROWS,
                    glow::PACK_SKIP_PIXELS,
                ]
                .map(|flag| gl.get_parameter_i32(flag)),
                unpack: [
                    glow::UNPACK_ALIGNMENT,
                    glow::UNPACK_ROW_LENGTH,
                    glow::UNPACK_SKIP_ROWS,
                    glow::UNPACK_SKIP_PIXELS,
                ]
                .map(|flag| gl.get_parameter_i32(flag)),
                pack_buffer: gl.get_parameter_i32(glow::PIXEL_PACK_BUFFER_BINDING),
                unpack_buffer: gl.get_parameter_i32(glow::PIXEL_UNPACK_BUFFER_BINDING),
            }
        }
    }
}

impl Drop for GraphicsState<'_> {
    fn drop(&mut self) {
        unsafe {
            let gl = self.gl;
            gl.bind_framebuffer(
                glow::READ_FRAMEBUFFER,
                std::num::NonZeroU32::new(self.read as u32).map(glow::NativeFramebuffer),
            );
            gl.bind_framebuffer(
                glow::DRAW_FRAMEBUFFER,
                std::num::NonZeroU32::new(self.draw as u32).map(glow::NativeFramebuffer),
            );
            gl.viewport(
                self.viewport[0],
                self.viewport[1],
                self.viewport[2],
                self.viewport[3],
            );
            gl.use_program(std::num::NonZeroU32::new(self.program as u32).map(glow::NativeProgram));
            gl.bind_vertex_array(
                std::num::NonZeroU32::new(self.vao as u32).map(glow::NativeVertexArray),
            );
            gl.bind_buffer(
                glow::ARRAY_BUFFER,
                std::num::NonZeroU32::new(self.buffer as u32).map(glow::NativeBuffer),
            );
            for (unit, &(texture, sampler)) in self.textures.iter().enumerate() {
                gl.active_texture(glow::TEXTURE0 + unit as u32);
                gl.bind_texture(
                    glow::TEXTURE_2D,
                    std::num::NonZeroU32::new(texture as u32).map(glow::NativeTexture),
                );
                gl.bind_sampler(
                    unit as u32,
                    std::num::NonZeroU32::new(sampler as u32).map(glow::NativeSampler),
                );
            }
            gl.active_texture(self.active as u32);
            gl.color_mask(
                self.mask[0] != 0,
                self.mask[1] != 0,
                self.mask[2] != 0,
                self.mask[3] != 0,
            );
            for (flag, enabled) in self.enabled {
                if enabled {
                    gl.enable(flag);
                } else {
                    gl.disable(flag);
                }
            }
            for (flag, value) in [
                glow::PACK_ALIGNMENT,
                glow::PACK_ROW_LENGTH,
                glow::PACK_SKIP_ROWS,
                glow::PACK_SKIP_PIXELS,
            ]
            .into_iter()
            .zip(self.pack)
            {
                gl.pixel_store_i32(flag, value);
            }
            for (flag, value) in [
                glow::UNPACK_ALIGNMENT,
                glow::UNPACK_ROW_LENGTH,
                glow::UNPACK_SKIP_ROWS,
                glow::UNPACK_SKIP_PIXELS,
            ]
            .into_iter()
            .zip(self.unpack)
            {
                gl.pixel_store_i32(flag, value);
            }
            gl.bind_buffer(
                glow::PIXEL_PACK_BUFFER,
                std::num::NonZeroU32::new(self.pack_buffer as u32).map(glow::NativeBuffer),
            );
            gl.bind_buffer(
                glow::PIXEL_UNPACK_BUFFER,
                std::num::NonZeroU32::new(self.unpack_buffer as u32).map(glow::NativeBuffer),
            );
        }
    }
}

const SIZE: usize = 256;
const BYTES: usize = SIZE * SIZE * 4;

unsafe fn prepare(gl: &glow::Context) {
    unsafe {
        for flag in [
            glow::BLEND,
            glow::SCISSOR_TEST,
            glow::DEPTH_TEST,
            glow::CULL_FACE,
            glow::FRAMEBUFFER_SRGB,
        ] {
            gl.disable(flag);
        }
        gl.color_mask(true, true, true, true);
        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
        gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        for flag in [
            glow::UNPACK_ROW_LENGTH,
            glow::UNPACK_SKIP_ROWS,
            glow::UNPACK_SKIP_PIXELS,
        ] {
            gl.pixel_store_i32(flag, 0);
        }
        for unit in 0..gl.get_parameter_i32(glow::MAX_TEXTURE_IMAGE_UNITS) {
            gl.bind_sampler(unit as u32, None);
        }
    }
}

/// Reuses isolated graphics resources and advances one preview frame per poll.
/// Keep its OpenGL context current when calling methods or dropping the renderer.
pub struct PreviewRenderer {
    renderer: ShaderRenderer,
    buffer: Option<glow::Buffer>,
    fence: Option<glow::Fence>,
    frame: Option<(RenderUniforms, usize)>,
}

impl PreviewRenderer {
    pub fn new(gl: Arc<glow::Context>) -> Self {
        let renderer = unsafe {
            let _state = GraphicsState::save(&gl);
            prepare(&gl);
            ShaderRenderer::new_at_resolution(gl.clone(), [SIZE as u32; 2])
        };
        Self {
            renderer,
            buffer: None,
            fence: None,
            frame: None,
        }
    }

    /// Discards unfinished work without waiting for the graphics device.
    pub fn cancel(&mut self) {
        self.frame = None;
        if let Some(fence) = self.fence.take() {
            unsafe { self.renderer.gl.delete_sync(fence) };
        }
    }

    pub fn start(
        &mut self,
        result: &crate::EvalResult,
        javascript_values: [f32; 128],
    ) -> Result<(), String> {
        self.cancel();
        let gl = self.renderer.gl.clone();
        let _state = unsafe { GraphicsState::save(&gl) };
        unsafe { prepare(&gl) };
        let errors = self.renderer.compile_result_atomic(result);
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
        for slot in 0..NUM_SOURCES {
            self.renderer.clear_source(slot);
        }
        for output in 0..NUM_BUFFERS {
            self.renderer
                .set_buffer_filter(output, BufferFilter::Linear);
        }
        if result.text_data.is_none()
            && let Some(texture) = self.renderer.snapshot.text_texture.take()
        {
            unsafe { gl.delete_texture(texture) };
        }
        self.renderer.apply_output_settings(result);
        self.renderer.prepare_capture([SIZE as u32; 2])?;
        self.renderer.clear_buffers([true; NUM_BUFFERS]);
        self.renderer.ping.store(false, Ordering::Relaxed);
        for cursor in &self.renderer.snapshot.extended.cursor {
            cursor.store(0, Ordering::Relaxed);
        }
        if self.buffer.is_none() {
            unsafe {
                let buffer = gl.create_buffer()?;
                self.buffer = Some(buffer);
                gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(buffer));
                gl.buffer_data_size(glow::PIXEL_PACK_BUFFER, BYTES as i32, glow::STREAM_READ);
            }
            if let Err(error) = self.check() {
                unsafe { gl.delete_buffer(self.buffer.take().unwrap()) };
                return Err(error);
            }
        }
        self.frame = Some((
            RenderUniforms {
                time: result.speed as f32,
                resolution: [SIZE as f32; 2],
                mouse: [0.5; 2],
                beat: result.speed as f32 * crate::DEFAULT_TEMPO / 60.0,
                tempo: crate::DEFAULT_TEMPO,
                phase: 0.0,
                fft: [0.0; 8],
                audio: Default::default(),
                midi_note: [0.0; 128],
                midi_velocity: [0.0; 128],
                midi_cc: [0.0; 128],
                midi_cc_smoothed: [0.0; 128],
                midi_envelope: [0.0; crate::midi::NUM_MIDI_ENVELOPES],
                midi_aftertouch: [0.0; 128],
                midi_channel_aftertouch: 0.0,
                midi_values: [0.0; crate::midi::NUM_MIDI_VALUES],
                osc: [0.0; crate::osc::NUM_OSC_SLOTS],
                region_values: [0.0; crate::extended::MAX_REGIONS],
                javascript_values,
            },
            8,
        ));
        Ok(())
    }

    /// Returns pixels only after a zero-timeout fence check confirms completion.
    pub fn poll(&mut self) -> Result<Option<Vec<u8>>, String> {
        let result = self.advance();
        if result.is_err() {
            self.cancel();
        }
        result
    }

    fn advance(&mut self) -> Result<Option<Vec<u8>>, String> {
        let Some((uniforms, remaining)) = self.frame.as_mut() else {
            return Ok(None);
        };
        let gl = self.renderer.gl.clone();
        let _state = unsafe { GraphicsState::save(&gl) };
        if *remaining > 0 {
            unsafe {
                prepare(&gl);
                let target = self.renderer.snapshot.capture.unwrap().0;
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.fbo));
                gl.viewport(0, 0, SIZE as i32, SIZE as i32);
                render_multipass(
                    &gl,
                    &self.renderer.snapshot,
                    self.renderer.ping(),
                    *uniforms,
                );
                *remaining -= 1;
                if *remaining == 0 {
                    gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(target.fbo));
                    for (field, value) in [
                        glow::PACK_ALIGNMENT,
                        glow::PACK_ROW_LENGTH,
                        glow::PACK_SKIP_ROWS,
                        glow::PACK_SKIP_PIXELS,
                    ]
                    .into_iter()
                    .zip([1, 0, 0, 0])
                    {
                        gl.pixel_store_i32(field, value);
                    }
                    gl.bind_buffer(glow::PIXEL_PACK_BUFFER, self.buffer);
                    gl.read_pixels(
                        0,
                        0,
                        SIZE as i32,
                        SIZE as i32,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelPackData::BufferOffset(0),
                    );
                    self.fence = Some(gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0)?);
                }
                gl.flush();
            }
            self.check()?;
            return Ok(None);
        }
        let fence = self.fence.ok_or("Preview readback has no fence")?;
        match unsafe { gl.client_wait_sync(fence, 0, 0) } {
            glow::TIMEOUT_EXPIRED => return Ok(None),
            glow::ALREADY_SIGNALED | glow::CONDITION_SATISFIED => {}
            _ => return Err("Preview readback fence failed".into()),
        }
        let mut pixels = vec![0; BYTES];
        unsafe {
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, self.buffer);
            gl.get_buffer_sub_data(glow::PIXEL_PACK_BUFFER, 0, &mut pixels);
        }
        self.check()?;
        self.cancel();
        for row in 0..SIZE / 2 {
            let (top, bottom) = pixels.split_at_mut((SIZE - 1 - row) * SIZE * 4);
            top[row * SIZE * 4..(row + 1) * SIZE * 4].swap_with_slice(&mut bottom[..SIZE * 4]);
        }
        Ok(Some(pixels))
    }

    fn check(&self) -> Result<(), String> {
        let error = unsafe { self.renderer.gl.get_error() };
        if error != glow::NO_ERROR {
            return Err(format!("Preview rendering failed: OpenGL error {error:#x}"));
        }
        Ok(())
    }
}

impl Drop for PreviewRenderer {
    fn drop(&mut self) {
        self.cancel();
        if let Some(buffer) = self.buffer.take() {
            unsafe { self.renderer.gl.delete_buffer(buffer) };
        }
    }
}

/// Renders a still image synchronously for callers that do not run an update loop.
pub fn render_static_preview(
    gl: Arc<glow::Context>,
    result: &crate::EvalResult,
    javascript_values: [f32; 128],
) -> Result<Vec<u8>, String> {
    let mut preview = PreviewRenderer::new(gl.clone());
    preview.start(result, javascript_values)?;
    for _ in 0..8 {
        preview.poll()?;
    }
    unsafe { gl.finish() };
    preview
        .poll()?
        .ok_or("Preview readback did not complete".into())
}
