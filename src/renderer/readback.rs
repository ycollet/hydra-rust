use glow::HasContext;

pub(super) const PACK_LAYOUT: [u32; 4] = [
    glow::PACK_ALIGNMENT,
    glow::PACK_ROW_LENGTH,
    glow::PACK_SKIP_ROWS,
    glow::PACK_SKIP_PIXELS,
];

// Snapshots cross threads, but only the graphics thread uses these handles.
#[derive(Clone, Copy)]
pub(super) struct FenceHandle(usize);

impl FenceHandle {
    pub(super) fn new(fence: glow::Fence) -> Self {
        Self(fence.0.expose_provenance())
    }

    pub(super) fn get(self) -> glow::Fence {
        glow::NativeFence(std::ptr::with_exposed_provenance_mut(self.0))
    }
}

pub(super) fn fence_ready(
    gl: &glow::Context,
    fence: glow::Fence,
    error: &str,
) -> Result<bool, String> {
    match unsafe { gl.client_wait_sync(fence, 0, 0) } {
        glow::TIMEOUT_EXPIRED => Ok(false),
        glow::ALREADY_SIGNALED | glow::CONDITION_SATISFIED => Ok(true),
        _ => Err(error.to_owned()),
    }
}

pub(super) fn check_error(gl: &glow::Context, context: &str) -> Result<(), String> {
    let error = unsafe { gl.get_error() };
    if error == glow::NO_ERROR {
        Ok(())
    } else {
        Err(format!("{context}: OpenGL error {error:#x}"))
    }
}

pub(super) struct PixelPackState<'a> {
    gl: &'a glow::Context,
    read: i32,
    draw: i32,
    pack: i32,
    layout: [i32; 4],
    scissor: bool,
}

impl<'a> PixelPackState<'a> {
    pub(super) fn new(gl: &'a glow::Context) -> Self {
        unsafe {
            let state = Self {
                gl,
                read: gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING),
                draw: gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING),
                pack: gl.get_parameter_i32(glow::PIXEL_PACK_BUFFER_BINDING),
                layout: PACK_LAYOUT.map(|field| gl.get_parameter_i32(field)),
                scissor: gl.is_enabled(glow::SCISSOR_TEST),
            };
            gl.disable(glow::SCISSOR_TEST);
            for (field, value) in PACK_LAYOUT.into_iter().zip([1, 0, 0, 0]) {
                gl.pixel_store_i32(field, value);
            }
            state
        }
    }
}

impl Drop for PixelPackState<'_> {
    fn drop(&mut self) {
        unsafe {
            self.gl.bind_framebuffer(
                glow::READ_FRAMEBUFFER,
                std::num::NonZeroU32::new(self.read as u32).map(glow::NativeFramebuffer),
            );
            self.gl.bind_framebuffer(
                glow::DRAW_FRAMEBUFFER,
                std::num::NonZeroU32::new(self.draw as u32).map(glow::NativeFramebuffer),
            );
            self.gl.bind_buffer(
                glow::PIXEL_PACK_BUFFER,
                std::num::NonZeroU32::new(self.pack as u32).map(glow::NativeBuffer),
            );
            for (field, value) in PACK_LAYOUT.into_iter().zip(self.layout) {
                self.gl.pixel_store_i32(field, value);
            }
            if self.scissor {
                self.gl.enable(glow::SCISSOR_TEST);
            }
        }
    }
}
