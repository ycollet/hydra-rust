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

/// Renders a bounded still image without changing the caller's graphics state or live buffers.
pub fn render_static_preview(
    gl: Arc<glow::Context>,
    result: &crate::EvalResult,
    javascript_values: [f32; 128],
) -> Result<Vec<u8>, String> {
    const SIZE: usize = 256;
    unsafe {
        let _state = GraphicsState::save(&gl);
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
        let mut renderer = ShaderRenderer::new(gl.clone());
        renderer.ensure_resolution_checked(SIZE as u32, SIZE as u32)?;
        let errors = renderer.compile_result_atomic(result);
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
        for slot in 0..NUM_SOURCES {
            renderer.clear_source(slot);
        }
        if let Some(text) = &result.text_data {
            renderer.upload_text(text);
        }
        for (index, filter) in result.buffer_filter.iter().enumerate() {
            if let Some(filter) = filter {
                renderer.set_buffer_filter(index, *filter);
            }
        }
        renderer.prepare_capture([SIZE as u32; 2])?;
        let target = renderer.snapshot.capture.unwrap().0;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.fbo));
        gl.viewport(0, 0, SIZE as i32, SIZE as i32);
        let snapshot = renderer.snapshot();
        for _ in 0..8 {
            render_multipass(
                &gl,
                &snapshot,
                renderer.ping(),
                RenderUniforms {
                    time: result.speed as f32,
                    resolution: [SIZE as f32; 2],
                    mouse: [0.5; 2],
                    beat: result.speed as f32 * 2.0,
                    tempo: 120.0,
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
            );
        }
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(target.fbo));
        gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
        gl.pixel_store_i32(glow::PACK_ROW_LENGTH, 0);
        gl.pixel_store_i32(glow::PACK_SKIP_ROWS, 0);
        gl.pixel_store_i32(glow::PACK_SKIP_PIXELS, 0);
        let mut pixels = vec![0; SIZE * SIZE * 4];
        gl.read_pixels(
            0,
            0,
            SIZE as i32,
            SIZE as i32,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut pixels)),
        );
        let error = gl.get_error();
        if error != glow::NO_ERROR {
            return Err(format!("Preview rendering failed: OpenGL error {error:#x}"));
        }
        let mut flipped = Vec::with_capacity(pixels.len());
        for row in pixels.as_chunks::<{ SIZE * 4 }>().0.iter().rev() {
            flipped.extend_from_slice(row);
        }
        Ok(flipped)
    }
}
