use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[test]
fn stdio_forwards_only_to_its_viewer() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_tr_agent"))
        .env("TR_PORT", listener.local_addr().unwrap().port().to_string())
        .env("TR_TOKEN", "demo")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for request in [
        json!({"id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"method":"notifications/initialized"}),
        json!({"id":2,"method":"tools/list"}),
        json!({"id":4,"method":"tools/call","params":{"name":"guide"}}),
        json!({"id":3,"method":"tools/call","params":{"name":"status","arguments":{}}}),
    ] {
        writeln!(input, "{request}").unwrap();
    }
    drop(input);
    let start = Instant::now();
    loop {
        if let Ok((mut socket, _)) = listener.accept() {
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut line = String::new();
            BufReader::new(&socket).read_line(&mut line).unwrap();
            let data: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(data, json!({"token":"demo","name":"status","arguments":{}}));
            write!(
                socket,
                "{}",
                json!({"content":[{"type":"text","text":"connected"}]})
            )
            .unwrap();
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(5));
    }
    let output = child.wait_with_output().unwrap();
    let responses: Vec<Value> = output
        .stdout
        .lines()
        .map(|s| serde_json::from_str(&s.unwrap()).unwrap())
        .collect();
    assert_eq!(responses.len(), 4);
    assert_eq!(responses[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(
        responses[1]["result"]["tools"].as_array().unwrap().len(),
        12
    );
    assert_eq!(
        responses[0]["result"]["instructions"],
        responses[2]["result"]["content"][0]["text"]
    );
    assert!(
        responses[0]["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("transfer_status")
    );
    assert_eq!(responses[3]["result"]["content"][0]["text"], "connected");
}
