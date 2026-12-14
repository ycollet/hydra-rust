use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use super::{CaptureContext, FPS, PixelFormat, rgb_frame};

pub(super) fn capture(context: &CaptureContext, index: u32) -> Result<(), String> {
    if context.cancelled() {
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        use objc2_core_graphics::{CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess};
        if !CGPreflightScreenCaptureAccess() && !CGRequestScreenCaptureAccess() {
            return Err(
                "Grant Hydra screen recording access in System Settings, then restart Hydra."
                    .into(),
            );
        }
    }
    let monitors = xcap::Monitor::all().map_err(|error| error.to_string())?;
    let mut monitors = monitors
        .into_iter()
        .map(|monitor| {
            Ok((
                !monitor.is_primary().map_err(|error| error.to_string())?,
                monitor.id().map_err(|error| error.to_string())?,
                monitor,
            ))
        })
        .collect::<Result<Vec<_>, String>>()?;
    monitors.sort_by_key(|(secondary, id, _)| (*secondary, *id));
    let (_, _, monitor) = monitors.get(index as usize).ok_or_else(|| {
        format!(
            "Screen index {index} is unavailable ({} displays)",
            monitors.len()
        )
    })?;
    let width = monitor.width().map_err(|error| error.to_string())?;
    let height = monitor.height().map_err(|error| error.to_string())?;
    let bytes = width
        .checked_mul(height)
        .and_then(|pixels| pixels.checked_mul(4));
    if width == 0
        || height == 0
        || bytes.is_none_or(|bytes| bytes as usize > super::MAX_INPUT_BYTES)
    {
        return Err("The selected display exceeds the screen capture size limit".into());
    }
    if context.cancelled() {
        return Ok(());
    }
    let options = xcap::VideoRecorderOptions::default()
        .fps(FPS)
        .channel_capacity(1)
        .captures_cursor(true)
        .output_size(xcap::OutputSize::Logical);
    let (recorder, frames) = monitor
        .video_recorder_with_options(options)
        .map_err(|error| error.to_string())?;
    if context.cancelled() {
        return Ok(());
    }
    let result = recorder
        .start()
        .map_err(|error| error.to_string())
        .and_then(|()| {
            while !context.cancelled() {
                match frames.recv_timeout(Duration::from_millis(50)) {
                    Ok(frame) => {
                        let converted = rgb_frame(
                            frame.width,
                            frame.height,
                            frame.width as usize * 4,
                            &frame.raw,
                            PixelFormat::RGBA,
                        )?;
                        context.publish(converted);
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        return Err("Screen capture stopped or permission was revoked".into());
                    }
                }
            }
            Ok(())
        });
    if let Err(error) = recorder.stop() {
        log::warn!("Cannot stop native screen capture: {error}");
        return result.and(Err(error.to_string()));
    }
    result
}
