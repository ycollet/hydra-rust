use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use base64::Engine;
use hydra_rust::control::{self, Server};
use serde_json::{Value, json};

struct Client {
    child: Child,
    replies: mpsc::Receiver<Value>,
    reader: Option<std::thread::JoinHandle<()>>,
}

impl Client {
    fn new(path: &std::path::Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_hydra-mcp"))
            .arg("--endpoint")
            .arg(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, replies) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let value =
                    serde_json::from_str(&line).expect("stdout must contain only MCP messages");
                if sender.send(value).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            replies,
            reader: Some(reader),
        }
    }

    fn send(&mut self, message: Value) {
        let stdin = self.child.stdin.as_mut().unwrap();
        serde_json::to_writer(&mut *stdin, &message).unwrap();
        stdin.write_all(b"\n").unwrap();
        stdin.flush().unwrap();
    }

    fn reply(&self, id: u64) -> Value {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let response = self
                .replies
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            if response["id"] == id {
                return response;
            }
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

fn next(server: &Server) -> control::Request {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(request) = server.poll() {
            return request;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn stdio_initializes_lists_tools_and_routes_commands_and_images_to_an_existing_host() {
    let mut server = Server::bind(([127, 0, 0, 1], 0).into(), Arc::new(|| {})).unwrap();
    let path = std::env::temp_dir().join(format!(
        "hydra-mcp-stdio-{}-{}.json",
        std::process::id(),
        server.endpoint.address.port()
    ));
    server.publish(path.clone()).unwrap();
    let mut client = Client::new(&path);
    client.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"hydra-tests","version":"1"}
    }}));
    assert!(client.reply(1)["result"]["capabilities"]["tools"].is_object());
    client.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    client.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}));
    let tools = client.reply(2)["result"]["tools"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(tools.len(), 12);
    assert!(tools.iter().any(|tool| tool["name"] == "evaluate"));
    assert!(
        tools
            .iter()
            .any(|tool| tool["name"] == "get_gallery_script")
    );
    client.send(
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
            "name":"set_script","arguments":{"code":"osc().out()","language":"javascript"}
        }}),
    );
    let request = next(&server);
    assert!(
        matches!(&request.command,control::Command::SetScript {code,language:Some(control::Language::Javascript),module:false} if code=="osc().out()")
    );
    request.respond(Ok(json!({"staged":true,"evaluated":false})));
    let response = client.reply(3);
    let result: Value =
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(result["evaluated"], false);
    client.send(json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"evaluate","arguments":{}}}));
    let request = next(&server);
    assert!(matches!(
        request.command,
        control::Command::Evaluate {
            reset_buffers: false
        }
    ));
    request.respond(Err("shader compile error".into()));
    assert_eq!(client.reply(4)["result"]["isError"], true);
    client.send(json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"capture_frame","arguments":{"max_size":16}}}));
    next(&server).respond_frame(control::Frame {
        width: 1,
        height: 2,
        pixels: vec![255, 0, 0, 0, 0, 255],
    });
    let response = client.reply(5);
    let image = &response["result"]["content"][0];
    assert_eq!(image["type"], "image");
    assert_eq!(image["mimeType"], "image/png");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(image["data"].as_str().unwrap())
        .unwrap();
    let image = image::load_from_memory(&bytes).unwrap().to_rgb8();
    assert_eq!(image.get_pixel(0, 0).0, [0, 0, 255]);
    assert_eq!(image.get_pixel(0, 1).0, [255, 0, 0]);
    client.send(json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"evaluate","arguments":{}}}));
    let request = next(&server);
    client.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":6,"reason":"test cancellation"}}));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !request.cancelled() {
        assert!(
            Instant::now() < deadline,
            "MCP cancellation must close the app request"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    drop(client);
    drop(server);
    assert!(!path.exists());
}
