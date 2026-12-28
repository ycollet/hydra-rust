use super::*;
use serde_json::json;
use std::io::{BufRead, BufReader};

fn send(endpoint: &Endpoint, token: String) -> TcpStream {
    let mut stream = TcpStream::connect(endpoint.address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut bytes = serde_json::to_vec(&WireRequest {
        token,
        command: Command::GetStatus,
    })
    .unwrap();
    bytes.push(b'\n');
    stream.write_all(&bytes).unwrap();
    stream
}

fn next(server: &Server) -> Request {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(request) = server.poll() {
            return request;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn authenticated_requests_round_trip_and_invalid_tokens_never_reach_the_host() {
    let server = Server::bind(([127, 0, 0, 1], 0).into(), Arc::new(|| {})).unwrap();
    let stream = send(&server.endpoint, server.endpoint.token.clone());
    next(&server).respond(Ok(json!({"running": true})));
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    let reply: Reply = serde_json::from_str(&line).unwrap();
    assert_eq!(reply.result.unwrap()["running"], true);
    let stream = send(&server.endpoint, "wrong".into());
    line.clear();
    BufReader::new(stream).read_line(&mut line).unwrap();
    let reply: Reply = serde_json::from_str(&line).unwrap();
    assert!(reply.error.unwrap().contains("token"));
    assert!(server.poll().is_none());
}

#[test]
fn disconnected_clients_cancel_queued_requests() {
    let server = Server::bind(([127, 0, 0, 1], 0).into(), Arc::new(|| {})).unwrap();
    let stream = send(&server.endpoint, server.endpoint.token.clone());
    let request = next(&server);
    assert!(!request.cancelled());
    drop(stream);
    let deadline = Instant::now() + Duration::from_secs(3);
    while !request.cancelled() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn fragmented_requests_survive_short_pauses_and_idle_connections_do_not_delay_shutdown() {
    let server = Server::bind(([127, 0, 0, 1], 0).into(), Arc::new(|| {})).unwrap();
    let mut stream = TcpStream::connect(server.endpoint.address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut bytes = serde_json::to_vec(&WireRequest {
        token: server.endpoint.token.clone(),
        command: Command::GetStatus,
    })
    .unwrap();
    bytes.push(b'\n');
    let middle = bytes.len() / 2;
    stream.write_all(&bytes[..middle]).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    stream.write_all(&bytes[middle..]).unwrap();
    next(&server).respond(Ok(json!({"running": true})));
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    assert!(
        serde_json::from_str::<Reply>(&line)
            .unwrap()
            .error
            .is_none()
    );
    let idle = TcpStream::connect(server.endpoint.address).unwrap();
    std::thread::sleep(Duration::from_millis(40));
    let start = Instant::now();
    drop(server);
    assert!(start.elapsed() < Duration::from_secs(2));
    drop(idle);
}

#[test]
fn endpoint_credentials_are_private_and_removed_when_the_server_stops() {
    let mut server = Server::bind(([127, 0, 0, 1], 0).into(), Arc::new(|| {})).unwrap();
    let path = std::env::temp_dir().join(format!(
        "hydra-endpoint-{}-{}.json",
        std::process::id(),
        server.endpoint.address.port()
    ));
    server.publish(path.clone()).unwrap();
    assert_eq!(read_endpoint(&path).unwrap().token, server.endpoint.token);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    drop(server);
    assert!(!path.exists());
    assert!(Server::bind(([0, 0, 0, 0], 0).into(), Arc::new(|| {})).is_err());
    assert!(
        Endpoint {
            address: ([192, 0, 2, 1], 1).into(),
            token: "a".repeat(64)
        }
        .validate()
        .is_err()
    );
}
