use std::path::PathBuf;

use base64::Engine;
use hydra_rust::control::{self, Command, Language, Reply, WireRequest};
use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig},
    schemars,
    service::RequestContext,
    tool, tool_handler, tool_router,
};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

#[derive(Clone)]
struct Hydra {
    endpoint: PathBuf,
    tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Script {
    /// Complete script text to place in the editor without evaluating it.
    code: String,
    /// Optional language: rhai or javascript. Omit to keep the current language.
    language: Option<String>,
    /// Treat the JavaScript script as a local module.
    #[serde(default)]
    module: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Evaluate {
    /// Clear feedback buffers after successful evaluation. Defaults to false.
    #[serde(default)]
    reset_buffers: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Parameter {
    /// Name declared by parameter() in the running script.
    name: String,
    /// New value, inside the parameter's declared bounds.
    value: f32,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Playback {
    /// Optional playback speed. Zero pauses the clock.
    speed: Option<f64>,
    /// Optional tempo in beats per minute, from 1 to 300.
    tempo: Option<f32>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Scene {
    /// Bank number, from 1 to 4.
    bank: usize,
    /// Slot number, from 1 to 16.
    slot: usize,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct GalleryQuery {
    /// Case-insensitive gallery search. Omit for all scripts.
    #[serde(default)]
    query: String,
    /// Number of matching scripts to skip.
    #[serde(default)]
    offset: usize,
    /// Maximum number of results, from 1 to 100. Defaults to 20.
    limit: Option<usize>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct GalleryId {
    /// Exact gallery identifier or filename returned by list_gallery.
    id: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Capture {
    /// Maximum image dimension, from 16 to 512. Defaults to 512.
    max_size: Option<u32>,
}

impl Hydra {
    async fn request(
        &self,
        command: Command,
        context: RequestContext<RoleServer>,
    ) -> Result<Reply, String> {
        tokio::select! {
            biased;
            _ = context.ct.cancelled() => Err("MCP request cancelled".into()),
            reply = self.request_inner(command) => reply,
        }
    }

    async fn request_inner(&self, command: Command) -> Result<Reply, String> {
        let path = self.endpoint.clone();
        let endpoint = tokio::task::spawn_blocking(move || control::read_endpoint(&path))
            .await
            .map_err(|error| error.to_string())??;
        let mut bytes = serde_json::to_vec(&WireRequest {
            token: endpoint.token,
            command,
        })
        .map_err(|error| error.to_string())?;
        if bytes.len() > control::MAX_WIRE_BYTES {
            return Err("Control request exceeds its size limit".into());
        }
        bytes.push(b'\n');
        tokio::time::timeout(
            control::REQUEST_TIMEOUT + std::time::Duration::from_secs(2),
            async {
                let mut stream = tokio::net::TcpStream::connect(endpoint.address)
                    .await
                    .map_err(|error| format!("Cannot connect to Hydra: {error}"))?;
                stream
                    .write_all(&bytes)
                    .await
                    .map_err(|error| error.to_string())?;
                let mut line = String::new();
                BufReader::new(stream)
                    .take((control::MAX_WIRE_BYTES + 1) as u64)
                    .read_line(&mut line)
                    .await
                    .map_err(|error| error.to_string())?;
                if line.len() > control::MAX_WIRE_BYTES || !line.ends_with('\n') {
                    return Err("Invalid or oversized Hydra response".into());
                }
                serde_json::from_str(&line).map_err(|error| error.to_string())
            },
        )
        .await
        .map_err(|_| "Hydra control request timed out".to_owned())?
    }

    async fn call(
        &self,
        command: Command,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(match self.request(command, context).await {
            Ok(Reply {
                result: Some(result),
                error: None,
                ..
            }) => CallToolResult::success(vec![ContentBlock::text(result.to_string())]),
            Ok(reply) => CallToolResult::error(vec![ContentBlock::text(
                reply
                    .error
                    .unwrap_or_else(|| "Hydra returned no result".into()),
            )]),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error)]),
        })
    }
}

#[tool_router]
impl Hydra {
    fn new(endpoint: PathBuf) -> Self {
        Self {
            endpoint,
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        description = "Inspect Hydra status, playback, parameters, active scene, and latest errors."
    )]
    async fn get_status(
        &self,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        self.call(Command::GetStatus, context).await
    }

    #[tool(description = "Read the current editor script without changing or evaluating it.")]
    async fn get_script(
        &self,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        self.call(Command::GetScript, context).await
    }

    #[tool(
        description = "Replace the editor script without evaluating it or changing the live rendering."
    )]
    async fn set_script(
        &self,
        Parameters(args): Parameters<Script>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let language = match args.language.as_deref() {
            None => None,
            Some("rhai") => Some(Language::Rhai),
            Some("javascript") => Some(Language::Javascript),
            Some(_) => {
                return Ok(CallToolResult::error(vec![ContentBlock::text(
                    "Language must be rhai or javascript",
                )]));
            }
        };
        self.call(
            Command::SetScript {
                code: args.code,
                language,
                module: args.module,
            },
            context,
        )
        .await
    }

    #[tool(
        description = "Evaluate the editor script and wait for graphics compilation and acceptance."
    )]
    async fn evaluate(
        &self,
        Parameters(args): Parameters<Evaluate>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        self.call(
            Command::Evaluate {
                reset_buffers: args.reset_buffers,
            },
            context,
        )
        .await
    }

    #[tool(description = "Change a declared parameter without recompiling the running script.")]
    async fn set_parameter(
        &self,
        Parameters(args): Parameters<Parameter>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        self.call(
            Command::SetParameter {
                name: args.name,
                value: args.value,
            },
            context,
        )
        .await
    }

    #[tool(description = "Set playback speed or tempo. A speed of zero pauses animation.")]
    async fn set_playback(
        &self,
        Parameters(args): Parameters<Playback>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        self.call(
            Command::SetPlayback {
                speed: args.speed,
                tempo: args.tempo,
            },
            context,
        )
        .await
    }

    #[tool(description = "List occupied scene banks and slots without recalling them.")]
    async fn list_scenes(
        &self,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        self.call(Command::ListScenes, context).await
    }

    #[tool(description = "Recall and evaluate a saved scene, including its parameter preset.")]
    async fn recall_scene(
        &self,
        Parameters(args): Parameters<Scene>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        self.call(
            Command::RecallScene {
                bank: args.bank,
                slot: args.slot,
            },
            context,
        )
        .await
    }

    #[tool(
        description = "Search the app's gallery. Indexing may return a loading status; retry when ready."
    )]
    async fn list_gallery(
        &self,
        Parameters(args): Parameters<GalleryQuery>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        self.call(
            Command::ListGallery {
                query: args.query,
                offset: args.offset,
                limit: args.limit.unwrap_or(20),
            },
            context,
        )
        .await
    }

    #[tool(
        description = "Read a gallery script, its metadata, and its parent history without evaluating it."
    )]
    async fn get_gallery_script(
        &self,
        Parameters(args): Parameters<GalleryId>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        self.call(Command::GetGalleryScript { id: args.id }, context)
            .await
    }

    #[tool(description = "Load a gallery script into the editor without evaluating it.")]
    async fn load_gallery_script(
        &self,
        Parameters(args): Parameters<GalleryId>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        self.call(Command::LoadGalleryScript { id: args.id }, context)
            .await
    }

    #[tool(
        description = "Capture the current rendered output as a PNG image, without editor overlays."
    )]
    async fn capture_frame(
        &self,
        Parameters(args): Parameters<Capture>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let result = self
            .request(
                Command::CaptureFrame {
                    max_size: args.max_size.unwrap_or(512),
                },
                context,
            )
            .await;
        let frame = match result {
            Ok(Reply {
                frame: Some(frame),
                error: None,
                ..
            }) => frame,
            Ok(reply) => {
                return Ok(CallToolResult::error(vec![ContentBlock::text(
                    reply.error.unwrap_or_else(|| "No capture returned".into()),
                )]));
            }
            Err(error) => return Ok(CallToolResult::error(vec![ContentBlock::text(error)])),
        };
        let encoded = tokio::task::spawn_blocking(move || encode_frame(frame)).await;
        Ok(match encoded {
            Ok(Ok(data)) => CallToolResult::success(vec![ContentBlock::image(data, "image/png")]),
            Ok(Err(error)) => CallToolResult::error(vec![ContentBlock::text(error)]),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error.to_string())]),
        })
    }
}

fn encode_frame(frame: control::Frame) -> Result<String, String> {
    if frame.width == 0 || frame.height == 0 || frame.width > 512 || frame.height > 512 {
        return Err("Invalid capture dimensions".into());
    }
    if frame.pixels.len() != frame.width as usize * frame.height as usize * 3 {
        return Err("Invalid capture pixels".into());
    }
    let mut image = image::RgbImage::from_raw(frame.width, frame.height, frame.pixels)
        .ok_or("Invalid capture pixels")?;
    image::imageops::flip_vertical_in_place(&mut image);
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .map_err(|error| error.to_string())?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes.into_inner()))
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Hydra {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::from_build_env())
            .with_instructions("Control an existing Hydra window. Stage scripts with set_script or load_gallery_script, then evaluate explicitly. Evaluation errors preserve the last working rendering. Scene numbers are one-based. Use OSC or MIDI for timing-sensitive performance control.")
    }
}

fn parse_endpoint() -> Result<Option<PathBuf>, String> {
    let mut port = control::DEFAULT_PORT;
    let mut path = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => {
                port = args
                    .next()
                    .ok_or("--port requires a number")?
                    .parse()
                    .map_err(|_| "Invalid port number")?;
                if port == 0 {
                    return Err("Port must be nonzero".into());
                }
            }
            "--endpoint" => {
                path = Some(PathBuf::from(
                    args.next().ok_or("--endpoint requires a path")?,
                ))
            }
            "-h" | "--help" => {
                eprintln!(
                    "Usage: hydra-mcp [--port 42857] [--endpoint PATH]\nConnects over MCP stdio to a running hydra --mcp window."
                );
                return Ok(None);
            }
            _ => return Err(format!("Unknown argument: {arg}")),
        }
    }
    Ok(Some(match path {
        Some(path) => path,
        None => control::endpoint_path(port)?,
    }))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Some(endpoint) = parse_endpoint().map_err(std::io::Error::other)? else {
        return Ok(());
    };
    Hydra::new(endpoint)
        .serve(rmcp::transport::stdio())
        .await?
        .waiting()
        .await?;
    Ok(())
}
