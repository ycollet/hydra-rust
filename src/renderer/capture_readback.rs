use std::collections::VecDeque;

use glow::HasContext;

use super::readback::{FenceHandle, PixelPackState, check_error, fence_ready};
use super::{RenderSnapshot, SingleTarget};

const CAPACITY: usize = 3;
const MAX_BYTES: usize = 16 * 1024 * 1024;

struct Pending {
    buffer: glow::Buffer,
    fence: FenceHandle,
}

#[derive(Default)]
pub(super) struct ReadbackQueue {
    buffers: Vec<glow::Buffer>,
    pending: VecDeque<Pending>,
}

impl ReadbackQueue {
    pub(super) fn destroy(&mut self, gl: &glow::Context) {
        unsafe {
            for pending in self.pending.drain(..) {
                gl.delete_sync(pending.fence.get());
            }
            for buffer in self.buffers.drain(..) {
                gl.delete_buffer(buffer);
            }
        }
    }

    fn initialize(&mut self, gl: &glow::Context, bytes: usize) -> Result<(), String> {
        if self.buffers.is_empty() {
            for _ in 0..CAPACITY {
                unsafe {
                    let buffer = gl.create_buffer()?;
                    self.buffers.push(buffer);
                    gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(buffer));
                    gl.buffer_data_size(glow::PIXEL_PACK_BUFFER, bytes as i32, glow::STREAM_READ);
                }
                check(gl)?;
            }
        }
        Ok(())
    }

    fn poll(&mut self, gl: &glow::Context, bytes: usize) -> Result<Option<Vec<u8>>, String> {
        let mut latest = None;
        while let Some(pending) = self.pending.front() {
            if !fence_ready(gl, pending.fence.get(), "Asynchronous capture fence failed")? {
                break;
            }
            let pending = self.pending.pop_front().unwrap();
            unsafe { gl.delete_sync(pending.fence.get()) };
            latest = Some(pending.buffer);
        }
        let Some(buffer) = latest else {
            return Ok(None);
        };
        let mut pixels = vec![0; bytes];
        unsafe {
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(buffer));
            gl.get_buffer_sub_data(glow::PIXEL_PACK_BUFFER, 0, &mut pixels);
        }
        check(gl)?;
        Ok(Some(pixels))
    }
}

/// Polls completed RGB frames and skips submissions when all three buffers remain busy.
pub fn read_capture_async(
    gl: &glow::Context,
    snapshot: &RenderSnapshot,
    source_resolution: [u32; 2],
    submit: bool,
) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
    read_target_async(
        gl,
        snapshot.capture,
        &snapshot.capture_queue,
        source_resolution,
        submit,
    )
}

#[cfg(feature = "mcp")]
pub fn read_control_capture_async(
    gl: &glow::Context,
    snapshot: &RenderSnapshot,
    source_resolution: [u32; 2],
    submit: bool,
) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
    read_target_async(
        gl,
        snapshot.control_capture,
        &snapshot.control_capture_queue,
        source_resolution,
        submit,
    )
}

fn read_target_async(
    gl: &glow::Context,
    capture: Option<(SingleTarget, [u32; 2])>,
    queue: &std::sync::Mutex<ReadbackQueue>,
    source_resolution: [u32; 2],
    submit: bool,
) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
    if source_resolution.contains(&0)
        || source_resolution
            .iter()
            .any(|dimension| *dimension > i32::MAX as u32)
    {
        return Err("Capture requires valid render dimensions".into());
    }
    let (target, [width, height]) = capture.ok_or("Capture target is not configured")?;
    let bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(3))
        .filter(|bytes| *bytes <= MAX_BYTES)
        .ok_or("Asynchronous capture exceeds the 16 MiB frame limit")?;
    let _state = PixelPackState::new(gl);
    let mut queue = queue.lock().unwrap();
    let result = (|| {
        let latest = queue.poll(gl, bytes)?.map(|pixels| (width, height, pixels));
        if submit {
            queue.initialize(gl, bytes)?;
            if let Some(buffer) = queue
                .buffers
                .iter()
                .find(|buffer| {
                    queue
                        .pending
                        .iter()
                        .all(|pending| pending.buffer != **buffer)
                })
                .copied()
            {
                unsafe {
                    gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(target.fbo));
                    gl.blit_framebuffer(
                        0,
                        0,
                        source_resolution[0] as i32,
                        source_resolution[1] as i32,
                        0,
                        0,
                        width as i32,
                        height as i32,
                        glow::COLOR_BUFFER_BIT,
                        glow::LINEAR,
                    );
                    gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(target.fbo));
                    gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(buffer));
                    gl.read_pixels(
                        0,
                        0,
                        width as i32,
                        height as i32,
                        glow::RGB,
                        glow::UNSIGNED_BYTE,
                        glow::PixelPackData::BufferOffset(0),
                    );
                    let fence = gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0)?;
                    queue.pending.push_back(Pending {
                        buffer,
                        fence: FenceHandle::new(fence),
                    });
                    gl.flush();
                }
                check(gl)?;
            }
        }
        Ok(latest)
    })();
    if result.is_err() {
        queue.destroy(gl);
    }
    result
}

fn check(gl: &glow::Context) -> Result<(), String> {
    check_error(gl, "Capture readback failed")
}
