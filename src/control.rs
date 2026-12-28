//! Local commands shared by the desktop app and its MCP companion.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DEFAULT_PORT: u16 = 42857;
pub const MAX_WIRE_BYTES: usize = 16 * 1024 * 1024;
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_CONNECTIONS: usize = 4;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Rhai,
    Javascript,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    GetStatus,
    GetScript,
    SetScript {
        code: String,
        language: Option<Language>,
        #[serde(default)]
        module: bool,
    },
    Evaluate {
        #[serde(default)]
        reset_buffers: bool,
    },
    SetParameter {
        name: String,
        value: f32,
    },
    SetPlayback {
        speed: Option<f64>,
        tempo: Option<f32>,
    },
    ListScenes,
    RecallScene {
        bank: usize,
        slot: usize,
    },
    ListGallery {
        query: String,
        offset: usize,
        limit: usize,
    },
    GetGalleryScript {
        id: String,
    },
    LoadGalleryScript {
        id: String,
    },
    CaptureFrame {
        max_size: u32,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WireRequest {
    pub token: String,
    pub command: Command,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<Frame>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Reply {
    pub fn new(result: Result<Value, String>) -> Self {
        match result {
            Ok(result) => Self {
                result: Some(result),
                frame: None,
                error: None,
            },
            Err(error) => Self {
                result: None,
                frame: None,
                error: Some(error),
            },
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

pub struct Request {
    pub command: Command,
    response: mpsc::SyncSender<Reply>,
    cancelled: Arc<AtomicBool>,
    deadline: Instant,
}

impl Request {
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire) || Instant::now() >= self.deadline
    }

    pub fn respond(self, result: Result<Value, String>) {
        if !self.cancelled() {
            let _ = self.response.try_send(Reply::new(result));
        }
    }

    pub fn respond_frame(self, frame: Frame) {
        if !self.cancelled() {
            let _ = self.response.try_send(Reply {
                result: None,
                frame: Some(frame),
                error: None,
            });
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub address: SocketAddr,
    pub token: String,
}

impl Endpoint {
    pub fn validate(&self) -> Result<(), String> {
        if !self.address.ip().is_loopback()
            || self.address.port() == 0
            || self.token.len() != 64
            || !self.token.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err("Invalid local Hydra control endpoint".into());
        }
        Ok(())
    }
}

pub fn endpoint_path(port: u16) -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| PathBuf::from(home).join(format!(".hydra-mcp-{port}.json")))
        .ok_or_else(|| "Cannot find the home directory for the Hydra endpoint".into())
}

pub fn read_endpoint(path: &Path) -> Result<Endpoint, String> {
    let text = crate::control::read_line_file(path)?;
    let endpoint: Endpoint = serde_json::from_str(&text).map_err(|error| error.to_string())?;
    endpoint.validate()?;
    Ok(endpoint)
}

fn read_line_file(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(4097).read_to_string(&mut text))
        .map_err(|error| format!("Cannot read Hydra endpoint {}: {error}", path.display()))?;
    if text.len() > 4096 {
        return Err("Hydra endpoint file exceeds 4096 bytes".into());
    }
    Ok(text)
}

pub struct Server {
    receiver: mpsc::Receiver<Request>,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub endpoint: Endpoint,
    endpoint_file: Option<PathBuf>,
}

impl Server {
    pub fn bind(address: SocketAddr, wake: Arc<dyn Fn() + Send + Sync>) -> Result<Self, String> {
        if !address.ip().is_loopback() {
            return Err("Hydra control only accepts a loopback address".into());
        }
        let listener = TcpListener::bind(address).map_err(|error| error.to_string())?;
        listener
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        let mut random = [0; 32];
        getrandom::fill(&mut random).map_err(|error| error.to_string())?;
        let endpoint = Endpoint {
            address: listener.local_addr().map_err(|error| error.to_string())?,
            token: random.iter().map(|byte| format!("{byte:02x}")).collect(),
        };
        let (sender, receiver) = mpsc::sync_channel(32);
        let shutdown = Arc::new(AtomicBool::new(false));
        let stop = shutdown.clone();
        let token = endpoint.token.clone();
        let thread = std::thread::Builder::new()
            .name("hydra-control".into())
            .spawn(move || {
                let mut workers: Vec<JoinHandle<()>> = Vec::new();
                while !stop.load(Ordering::Acquire) {
                    let mut index = 0;
                    while index < workers.len() {
                        if workers[index].is_finished() {
                            let _ = workers.swap_remove(index).join();
                        } else {
                            index += 1;
                        }
                    }
                    match listener.accept() {
                        Ok((stream, _)) if workers.len() < MAX_CONNECTIONS => {
                            let sender = sender.clone();
                            let stop = stop.clone();
                            let token = token.clone();
                            let wake = wake.clone();
                            if let Ok(worker) = std::thread::Builder::new()
                                .name("hydra-control-request".into())
                                .spawn(move || connection(stream, sender, stop, &token, wake))
                            {
                                workers.push(worker);
                            }
                        }
                        Ok((stream, _)) => drop(stream),
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(_) => break,
                    }
                }
                for worker in workers {
                    let _ = worker.join();
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            receiver,
            shutdown,
            thread: Some(thread),
            endpoint,
            endpoint_file: None,
        })
    }

    pub fn publish(&mut self, path: PathBuf) -> Result<(), String> {
        use std::fs::OpenOptions;
        let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temporary)
            .map_err(|error| error.to_string())?;
        let result = (|| {
            serde_json::to_writer(&mut file, &self.endpoint).map_err(|error| error.to_string())?;
            file.sync_all().map_err(|error| error.to_string())?;
            std::fs::rename(&temporary, &path).map_err(|error| error.to_string())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        } else {
            self.endpoint_file = Some(path);
        }
        result
    }

    pub fn poll(&self) -> Option<Request> {
        self.receiver.try_recv().ok()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if let Some(path) = &self.endpoint_file
            && read_endpoint(path).is_ok_and(|endpoint| endpoint.token == self.endpoint.token)
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn write_reply(stream: &mut TcpStream, reply: Reply) {
    if let Ok(mut data) = serde_json::to_vec(&reply) {
        if data.len() > MAX_WIRE_BYTES {
            data = serde_json::to_vec(&Reply::new(Err(
                "Control response exceeds its size limit".into()
            )))
            .unwrap();
        }
        data.push(b'\n');
        let _ = stream.write_all(&data);
    }
}

fn connection(
    mut stream: TcpStream,
    sender: mpsc::SyncSender<Request>,
    shutdown: Arc<AtomicBool>,
    token: &str,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let result = read_request(&mut stream, &shutdown);
    let request = match result {
        Ok(request) if request.token == token => request,
        Ok(_) => {
            write_reply(&mut stream, Reply::new(Err("Invalid control token".into())));
            return;
        }
        Err(error) => {
            write_reply(&mut stream, Reply::new(Err(error)));
            return;
        }
    };
    let cancelled = Arc::new(AtomicBool::new(false));
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let (response, receiver) = mpsc::sync_channel(1);
    if sender
        .try_send(Request {
            command: request.command,
            response,
            cancelled: cancelled.clone(),
            deadline,
        })
        .is_err()
    {
        write_reply(
            &mut stream,
            Reply::new(Err("Hydra control queue is full".into())),
        );
        return;
    }
    wake();
    loop {
        if shutdown.load(Ordering::Acquire) || Instant::now() >= deadline {
            cancelled.store(true, Ordering::Release);
            write_reply(
                &mut stream,
                Reply::new(Err("Hydra control request timed out or stopped".into())),
            );
            return;
        }
        match receiver.recv_timeout(Duration::from_millis(20)) {
            Ok(reply) => {
                write_reply(&mut stream, reply);
                return;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                write_reply(
                    &mut stream,
                    Reply::new(Err("Hydra control request was superseded".into())),
                );
                return;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        let _ = stream.set_read_timeout(Some(Duration::from_millis(1)));
        let disconnected = match stream.peek(&mut [0]) {
            Ok(0) => true,
            Err(error) => !matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock
                    | std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::Interrupted
            ),
            _ => false,
        };
        if disconnected {
            cancelled.store(true, Ordering::Release);
            wake();
            return;
        }
    }
}

fn read_request(stream: &mut TcpStream, shutdown: &AtomicBool) -> Result<WireRequest, String> {
    stream
        .set_read_timeout(Some(Duration::from_millis(50)))
        .map_err(|error| error.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    while !shutdown.load(Ordering::Acquire) && Instant::now() < deadline {
        match stream.read(&mut chunk) {
            Ok(0) => return Err("Incomplete control request".into()),
            Ok(length) => {
                let newline = chunk[..length].iter().position(|byte| *byte == b'\n');
                let length = newline.map_or(length, |position| position + 1);
                if bytes.len() + length > MAX_WIRE_BYTES {
                    return Err("Control request exceeds its size limit".into());
                }
                bytes.extend_from_slice(&chunk[..length]);
                if newline.is_some() {
                    return serde_json::from_slice(&bytes).map_err(|error| error.to_string());
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("Control request timed out or stopped".into())
}

#[cfg(test)]
mod tests;
