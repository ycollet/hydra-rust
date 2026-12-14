use std::cell::RefCell;
use std::future::Future;
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::time::{Duration, Instant};

use ashpd::desktop::PersistMode;
use ashpd::desktop::screencast::{CursorMode, Screencast, SourceType};
use futures_lite::{StreamExt, future};
use pipewire as pw;
use pw::spa;
use spa::param::ParamType;
use spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use spa::param::video::{VideoFormat, VideoInfoRaw};
use spa::pod::{ChoiceValue, Pod, Property, Value, serialize::PodSerializer};
use spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Direction, Fraction, Rectangle, SpaTypes};
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat, ImageOrder};

use super::{CaptureContext, FPS, PixelFormat, rgb_frame};

pub(super) fn capture(context: &CaptureContext, index: u32) -> Result<(), String> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|display| !display.is_empty())
        || std::env::var("XDG_SESSION_TYPE").is_ok_and(|session| session == "wayland")
    {
        if index != 0 {
            return Err(
                "Wayland uses the desktop picker; use initScreen() or initScreen(0).".into(),
            );
        }
        future::block_on(portal_capture(context))
    } else {
        x11_capture(context, index)
    }
}

fn x11_capture(context: &CaptureContext, index: u32) -> Result<(), String> {
    let (connection, screen_index) = x11rb::connect(None).map_err(|error| error.to_string())?;
    let setup = connection.setup();
    let screen = &setup.roots[screen_index];
    let mut monitors = connection
        .randr_get_monitors(screen.root, true)
        .map_err(|error| error.to_string())?
        .reply()
        .map_err(|error| error.to_string())?
        .monitors;
    monitors.sort_by_key(|monitor| (!monitor.primary, monitor.name));
    let (x, y, width, height) = if monitors.is_empty() && index == 0 {
        (0, 0, screen.width_in_pixels, screen.height_in_pixels)
    } else {
        let monitor = monitors.get(index as usize).ok_or_else(|| {
            format!(
                "Screen index {index} is unavailable ({} displays)",
                monitors.len()
            )
        })?;
        (monitor.x, monitor.y, monitor.width, monitor.height)
    };
    let pixmap = setup
        .pixmap_formats
        .iter()
        .find(|format| format.depth == screen.root_depth)
        .ok_or("X11 screen has no supported pixel format")?;
    if ![16, 24, 32].contains(&pixmap.bits_per_pixel) || pixmap.scanline_pad == 0 {
        return Err("Unsupported X11 screen pixel format".into());
    }
    let visual = screen
        .allowed_depths
        .iter()
        .flat_map(|depth| &depth.visuals)
        .find(|visual| visual.visual_id == screen.root_visual)
        .ok_or("X11 screen visual is unavailable")?;
    let format = PixelFormat {
        bytes: pixmap.bits_per_pixel as usize / 8,
        red: visual.red_mask,
        green: visual.green_mask,
        blue: visual.blue_mask,
        little_endian: setup.image_byte_order == ImageOrder::LSB_FIRST,
    };
    let pad = pixmap.scanline_pad as usize;
    let stride = (width as usize * pixmap.bits_per_pixel as usize).div_ceil(pad) * pad / 8;
    if width == 0 || height == 0 || stride * height as usize > super::MAX_INPUT_BYTES {
        return Err("The selected display exceeds the screen capture size limit".into());
    }
    while !context.cancelled() {
        let started = Instant::now();
        let image = connection
            .get_image(
                ImageFormat::Z_PIXMAP,
                screen.root,
                x,
                y,
                width,
                height,
                u32::MAX,
            )
            .map_err(|error| error.to_string())?
            .reply()
            .map_err(|error| error.to_string())?;
        context.publish(rgb_frame(
            width.into(),
            height.into(),
            stride,
            &image.data,
            format,
        )?);
        context.wait(Duration::from_secs_f64(1.0 / FPS as f64).saturating_sub(started.elapsed()));
    }
    Ok(())
}

async fn cancellable<T>(
    context: &CaptureContext,
    operation: impl Future<Output = Result<T, ashpd::Error>>,
) -> Result<T, String> {
    future::race(
        async { operation.await.map_err(|error| error.to_string()) },
        async {
            let deadline = Instant::now() + Duration::from_secs(120);
            loop {
                if context.cancelled() {
                    return Err("Screen capture cancelled".into());
                }
                if Instant::now() >= deadline {
                    return Err("Screen sharing permission request timed out".into());
                }
                async_io::Timer::after(Duration::from_millis(50)).await;
            }
        },
    )
    .await
}

async fn portal_capture(context: &CaptureContext) -> Result<(), String> {
    let portal = cancellable(context, Screencast::new()).await?;
    let session = cancellable(context, portal.create_session()).await?;
    let result = async {
        let modes = cancellable(context, portal.available_cursor_modes()).await?;
        let cursor = if modes.contains(CursorMode::Embedded) {
            CursorMode::Embedded
        } else {
            CursorMode::Hidden
        };
        cancellable(
            context,
            portal.select_sources(
                &session,
                cursor,
                SourceType::Monitor | SourceType::Window,
                false,
                None,
                PersistMode::DoNot,
            ),
        )
        .await?
        .response()
        .map_err(|error| error.to_string())?;
        let response = cancellable(context, portal.start(&session, None))
            .await?
            .response()
            .map_err(|error| error.to_string())?;
        let stream = response
            .streams()
            .first()
            .ok_or("No screen or window was selected")?;
        let fd = cancellable(context, portal.open_pipe_wire_remote(&session)).await?;
        let closed = session
            .receive_closed()
            .await
            .map_err(|error| error.to_string())?;
        let mut closed = std::pin::pin!(closed);
        pipewire_capture(context, stream.pipe_wire_node_id(), fd, || {
            future::block_on(future::poll_once(closed.next())).is_some()
        })
    }
    .await;
    let closed = future::race(
        async { session.close().await.map_err(|error| error.to_string()) },
        async {
            async_io::Timer::after(Duration::from_secs(2)).await;
            Err("Closing the screen sharing portal timed out".into())
        },
    )
    .await;
    if let Err(error) = &closed {
        log::warn!("initScreen: {error}");
    }
    result.and(closed)
}

struct StreamData {
    format: VideoInfoRaw,
    context: CaptureContext,
    error: Rc<RefCell<Option<String>>>,
    last_frame: Option<Instant>,
}

fn serialize_parameter(object: spa::pod::Object) -> Result<Vec<u8>, String> {
    PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(object))
        .map(|(bytes, _)| bytes.into_inner())
        .map_err(|error| error.to_string())
}

fn pipewire_capture(
    input: &CaptureContext,
    node: u32,
    fd: OwnedFd,
    mut portal_closed: impl FnMut() -> bool,
) -> Result<(), String> {
    pw::init();
    let main_loop = pw::main_loop::MainLoopRc::new(None).map_err(|error| error.to_string())?;
    let context =
        pw::context::ContextRc::new(&main_loop, None).map_err(|error| error.to_string())?;
    let core = context
        .connect_fd_rc(fd, None)
        .map_err(|error| error.to_string())?;
    let error = Rc::new(RefCell::new(None));
    let core_error = error.clone();
    let _core_listener = core
        .add_listener_local()
        .error(move |_, _, _, message| {
            *core_error.borrow_mut() = Some(format!("PipeWire: {message}"));
        })
        .register();
    let stream = pw::stream::StreamBox::new(
        &core,
        "Hydra screen capture",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        },
    )
    .map_err(|error| error.to_string())?;
    let _listener = stream
        .add_local_listener_with_user_data(StreamData {
            format: VideoInfoRaw::default(),
            context: input.clone(),
            error: error.clone(),
            last_frame: None,
        })
        .state_changed(|_, data, old, new| {
            if let pw::stream::StreamState::Error(message) = new {
                *data.error.borrow_mut() = Some(format!("PipeWire capture failed: {message}"));
            } else if new == pw::stream::StreamState::Unconnected
                && old != pw::stream::StreamState::Unconnected
            {
                *data.error.borrow_mut() = Some("Screen sharing stopped".into());
            }
        })
        .param_changed(|stream, data, id, parameter| {
            if id != ParamType::Format.as_raw() {
                return;
            }
            let Some(parameter) = parameter else {
                return;
            };
            let result = (|| {
                let (media, subtype) = spa::param::format_utils::parse_format(parameter)
                    .map_err(|error| error.to_string())?;
                if media != MediaType::Video || subtype != MediaSubtype::Raw {
                    return Err("PipeWire negotiated unsupported screen data".into());
                }
                data.format
                    .parse(parameter)
                    .map_err(|error| error.to_string())?;
                let size = data.format.size();
                if size.width == 0
                    || size.height == 0
                    || (size.width as usize)
                        .checked_mul(size.height as usize)
                        .and_then(|pixels| pixels.checked_mul(4))
                        .is_none_or(|bytes| bytes > super::MAX_INPUT_BYTES)
                {
                    return Err("The selected source exceeds the screen capture size limit".into());
                }
                let types = (1 << spa::buffer::DataType::MemFd.as_raw())
                    | (1 << spa::buffer::DataType::MemPtr.as_raw());
                let buffers = spa::pod::object!(
                    SpaTypes::ObjectParamBuffers,
                    ParamType::Buffers,
                    Property::new(
                        spa::sys::SPA_PARAM_BUFFERS_dataType,
                        Value::Choice(ChoiceValue::Int(Choice(
                            ChoiceFlags::empty(),
                            ChoiceEnum::Flags {
                                default: types,
                                flags: vec![types],
                            },
                        ))),
                    ),
                );
                let bytes = serialize_parameter(buffers)?;
                let mut parameters =
                    [Pod::from_bytes(&bytes).ok_or("Invalid screen buffer parameters")?];
                stream
                    .update_params(&mut parameters)
                    .map_err(|error| error.to_string())
            })();
            if let Err(error) = result {
                *data.error.borrow_mut() = Some(error);
            }
        })
        .process(|stream, data| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            if let Some(plane) = buffer.datas_mut().first()
                && plane.chunk().size() == 0
            {
                return;
            }
            if data.context.cancelled()
                || data
                    .last_frame
                    .is_some_and(|last| last.elapsed() < Duration::from_secs_f64(1.0 / FPS as f64))
            {
                return;
            }
            let result = (|| {
                let plane = buffer
                    .datas_mut()
                    .first_mut()
                    .ok_or("PipeWire screen buffer has no image plane")?;
                if plane
                    .chunk()
                    .flags()
                    .contains(spa::buffer::ChunkFlags::CORRUPTED)
                {
                    return Err("PipeWire supplied a corrupted screen frame".into());
                }
                let offset = plane.chunk().offset() as usize;
                let size = plane.chunk().size() as usize;
                let stride = usize::try_from(plane.chunk().stride())
                    .map_err(|_| "Negative screen frame stride is unsupported")?;
                let bytes = plane
                    .data()
                    .ok_or("PipeWire screen buffers are not CPU-readable")?;
                let bytes = offset
                    .checked_add(size)
                    .and_then(|end| bytes.get(offset..end))
                    .ok_or("Invalid PipeWire screen buffer range")?;
                let (width, height) = (data.format.size().width, data.format.size().height);
                let format = match data.format.format() {
                    VideoFormat::RGBA | VideoFormat::RGBx => PixelFormat::RGBA,
                    VideoFormat::BGRA | VideoFormat::BGRx => PixelFormat {
                        red: 0xff0000,
                        blue: 0xff,
                        ..PixelFormat::RGBA
                    },
                    VideoFormat::RGB => PixelFormat {
                        bytes: 3,
                        ..PixelFormat::RGBA
                    },
                    VideoFormat::BGR => PixelFormat {
                        bytes: 3,
                        red: 0xff0000,
                        blue: 0xff,
                        ..PixelFormat::RGBA
                    },
                    _ => return Err("Unsupported PipeWire screen pixel format".into()),
                };
                rgb_frame(width, height, stride, bytes, format)
            })();
            match result {
                Ok(frame) => {
                    data.context.publish(frame);
                    data.last_frame = Some(Instant::now());
                }
                Err(error) => *data.error.borrow_mut() = Some(error),
            }
        })
        .register()
        .map_err(|error| error.to_string())?;
    let object = spa::pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        spa::pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
        spa::pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        spa::pod::property!(
            FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::RGBx,
            VideoFormat::RGBA,
            VideoFormat::BGRA,
            VideoFormat::RGB,
            VideoFormat::BGR
        ),
        spa::pod::property!(
            FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            Rectangle {
                width: 1280,
                height: 720
            },
            Rectangle {
                width: 1,
                height: 1
            },
            Rectangle {
                width: 8192,
                height: 8192
            }
        ),
        spa::pod::property!(
            FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            Fraction { num: FPS, denom: 1 },
            Fraction { num: 0, denom: 1 },
            Fraction { num: FPS, denom: 1 }
        ),
    );
    let bytes = serialize_parameter(object)?;
    let mut parameters =
        [Pod::from_bytes(&bytes).ok_or("Invalid PipeWire screen format parameters")?];
    stream
        .connect(
            Direction::Input,
            Some(node),
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut parameters,
        )
        .map_err(|error| error.to_string())?;
    while !input.cancelled() {
        if let Some(error) = error.borrow_mut().take() {
            return Err(error);
        }
        if portal_closed() {
            return Err("Screen sharing stopped in the desktop portal".into());
        }
        if main_loop
            .loop_()
            .iterate(pw::loop_::Timeout::Finite(Duration::from_millis(50)))
            < 0
        {
            return Err("PipeWire screen capture loop failed".into());
        }
    }
    Ok(())
}
