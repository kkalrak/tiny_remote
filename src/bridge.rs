use super::{
    input::{AgentTransfer, Input, Status},
    video::Frame,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ViewerAction {
    ChooseClient,
    Panel(i32),
    Release,
}
enum Reply {
    Text(String),
    Image(u16, u16, Vec<u8>),
    Error(&'static str),
}
struct Request {
    data: Value,
    reply: mpsc::Sender<Reply>,
    created: Instant,
}
pub struct Bridge {
    pub port: u16,
    pub token: String,
    requests: mpsc::Receiver<Request>,
}
impl Bridge {
    pub fn new() -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        let mut random = [0; 32];
        getrandom::fill(&mut random).map_err(|e| io::Error::other(e.to_string()))?;
        let token = STANDARD.encode(random);
        let key = token.clone();
        let (tx, requests) = mpsc::sync_channel(4);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if serve(stream, &key, &tx).is_err() {
                    continue;
                }
            }
        });
        Ok(Self {
            port,
            token,
            requests,
        })
    }
    pub fn poll(
        &self,
        frame: Option<&Frame>,
        input: &Input,
        target: Option<Ipv4Addr>,
        portable: bool,
    ) -> Option<ViewerAction> {
        let mut action = None;
        if let Ok(req) = self.requests.try_recv() {
            let result = if req.created.elapsed() > Duration::from_secs(1) {
                Reply::Error("Stale request")
            } else if req.data["name"] == "viewer" {
                match viewer_action(&req.data["arguments"], portable, input.transferring()) {
                    Ok(next) => {
                        action = Some(next);
                        Reply::Text(if next==ViewerAction::ChooseClient {"Waiting for the user to select a client in the viewer. Check status before continuing."} else {"Requested"}.into())
                    }
                    Err(msg) => Reply::Error(msg),
                }
            } else {
                handle(
                    &req.data,
                    frame.filter(|f| f.received.elapsed() < Duration::from_millis(1500)),
                    input,
                    target,
                )
            };
            let _ = req.reply.send(result);
        }
        action
    }
}
fn viewer_action(args: &Value, portable: bool, busy: bool) -> Result<ViewerAction, &'static str> {
    if args.as_object().is_none_or(|obj| obj.len() != 1) {
        return Err("Only action is allowed");
    }
    match args["action"].as_str() {
        Some("choose_client") if !portable => Err("Requires a portable viewer"),
        Some("choose_client") if busy => Err("Transfer active"),
        Some("choose_client") => Ok(ViewerAction::ChooseClient),
        Some("panel_15") => Ok(ViewerAction::Panel(15)),
        Some("panel_30") => Ok(ViewerAction::Panel(30)),
        Some("panel_hide") => Ok(ViewerAction::Panel(0)),
        Some("release_input") => Ok(ViewerAction::Release),
        _ => Err("Unknown viewer action"),
    }
}
fn serve(mut s: TcpStream, key: &str, tx: &mpsc::SyncSender<Request>) -> io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(2)))?;
    s.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut line = String::new();
    BufReader::new(&s)
        .take(6 * 1024 * 1024 + 8192)
        .read_line(&mut line)?;
    let data: Value = serde_json::from_str(&line)?;
    if data["token"].as_str() != Some(key) {
        return Ok(());
    }
    let (reply, rx) = mpsc::channel();
    tx.send(Request {
        data,
        reply,
        created: Instant::now(),
    })
    .map_err(|_| io::Error::other("closed"))?;
    let result = match rx
        .recv_timeout(Duration::from_secs(2))
        .map_err(io::Error::other)?
    {
        Reply::Text(text) => json!({"content":[{"type":"text","text":text}]}),
        Reply::Error(text) => json!({"isError":true,"content":[{"type":"text","text":text}]}),
        Reply::Image(w, h, pixels) => {
            let mut jpg = Vec::new();
            jpeg_encoder::Encoder::new(&mut jpg, 85)
                .encode(&pixels, w, h, jpeg_encoder::ColorType::Bgr)
                .map_err(io::Error::other)?;
            json!({"content":[{"type":"text","text":format!("{w}x{h}")},{"type":"image","mimeType":"image/jpeg","data":STANDARD.encode(jpg)}]})
        }
    };
    write!(s, "{result}")
}
fn chord(keys: &str) -> Option<Vec<u16>> {
    if keys.len() > 50 {
        return None;
    }
    let lower = keys.to_ascii_lowercase();
    let mut parts = lower.split('+').peekable();
    let mut codes = Vec::new();
    while let Some(key) = parts.next() {
        let code = if parts.peek().is_some() {
            match key {
                "ctrl" => 29,
                "alt" => 56,
                "shift" => 42,
                "win" => 0xe05b,
                _ => return None,
            }
        } else {
            match key {
                "win" => 0xe05b,
                "insert" => 0xe052,
                "pageup" => 0xe049,
                "pagedown" => 0xe051,
                "f11" => 87,
                "f12" => 88,
                _ if key.starts_with('f') && key.len() > 1 => {
                    58 + key[1..]
                        .parse::<u16>()
                        .ok()
                        .filter(|n| (1..=10).contains(n))?
                }
                "enter" => 28,
                "space" => 57,
                "tab" => 15,
                "backspace" => 14,
                "esc" => 1,
                "delete" => 0xe053,
                "up" => 0xe048,
                "down" => 0xe050,
                "left" => 0xe04b,
                "right" => 0xe04d,
                "home" => 0xe047,
                "end" => 0xe04f,
                _ if key.len() == 1 => [
                    ("1234567890", 2),
                    ("qwertyuiop", 16),
                    ("asdfghjkl", 30),
                    ("zxcvbnm", 44),
                ]
                .iter()
                .find_map(|(row, start)| row.find(key).map(|idx| start + idx as u16))?,
                _ => return None,
            }
        };
        if codes.contains(&code) {
            return None;
        }
        codes.push(code);
    }
    Some(codes)
}
fn transfer_args(name: &str, args: &Value) -> Result<AgentTransfer, &'static str> {
    let (mode, key) = match name {
        "clipboard_send" => ("mcp-clipboard-send", "text"),
        "clipboard_receive" => ("mcp-clipboard-receive", ""),
        "file_send" => ("mcp-file-send", "path"),
        "file_receive" => ("mcp-file-receive", ""),
        _ => return Err("Unknown transfer"),
    };
    if !args.is_null()
        && !args
            .as_object()
            .is_some_and(|m| m.keys().all(|s| !key.is_empty() && s == key))
    {
        return Err("Unexpected transfer arguments");
    }
    let mut payload = Vec::new();
    if let Some(value) = args.get(key) {
        let s = value.as_str().ok_or("Expected a string")?;
        if s.is_empty() || s.len() > 1024 * 1024 || s.contains('\0') {
            return Err("Empty or oversized payload");
        }
        if key == "path"
            && (s.len() > 1024
                || !s.as_bytes()[0].is_ascii_alphabetic()
                || s.as_bytes().get(1..3) != Some(b":\\")
                || s[2..].contains(':')
                || s.chars().any(char::is_control))
        {
            return Err("Use an absolute local Windows file path");
        }
        payload.extend_from_slice(s.as_bytes());
    }
    Ok(AgentTransfer { mode, payload })
}
fn handle(req: &Value, frame: Option<&Frame>, input: &Input, target: Option<Ipv4Addr>) -> Reply {
    let name = req["name"].as_str().unwrap_or("");
    let args = &req["arguments"];
    if matches!(name, "transfer_status" | "transfer_cancel") {
        let id = match args.get("id") {
            Some(v) => match v.as_u64().and_then(|i| u32::try_from(i).ok()) {
                Some(n) => Some(n),
                None => return Reply::Error("Invalid transfer id"),
            },
            None => None,
        };
        return match input.progress(id, name == "transfer_cancel") {
            Ok(msg) => Reply::Text(msg),
            Err(e) => Reply::Error(e),
        };
    }
    if name == "status" {
        return Reply::Text(format!(
            "video={} input={:?} target={} transfer_active={}",
            frame.is_some(),
            input.status(),
            target.map_or_else(|| "direct".into(), |ip| ip.to_string()),
            input.transferring()
        ));
    }
    let Some(f) = frame else {
        return Reply::Error("No fresh frame");
    };
    let (w, h) = (f.header.biWidth as usize, f.header.biHeight as usize);
    if name == "screen" {
        let mut pixels = Vec::with_capacity(w * h * 3);
        for row in f.pixels.chunks_exact((w * 3).next_multiple_of(4)).rev() {
            pixels.extend_from_slice(&row[..w * 3])
        }
        return Reply::Image(w as u16, h as u16, pixels);
    }
    if input.status() != Status::Ready || input.buttons != 0 {
        return Reply::Error("Control unavailable");
    }
    if input.transferring() {
        return Reply::Error("Transfer active; wait for the user or check transfer_status");
    }
    match name {
        "clipboard_send" | "clipboard_receive" | "file_send" | "file_receive" => {
            let transfer = match transfer_args(name, args) {
                Ok(t) => t,
                Err(e) => return Reply::Error(e),
            };
            input.send(3, 0, 0, 0, 0);
            return match input.transfer(name.ends_with("_receive"), &[], target, Some(transfer)) {
                Ok(id) => Reply::Text(
                    json!({"id":id,"phase":"awaiting_approval","next":"transfer_status"})
                        .to_string(),
                ),
                Err(_) => {
                    Reply::Error("Cannot start transfer. Check connection and tr_transfer.exe.")
                }
            };
        }
        "press" => {
            let Some(keys) = args["keys"].as_str().and_then(chord) else {
                return Reply::Error("Unsupported chord");
            };
            for k in &keys {
                input.send(2, 1, *k, 0, 0)
            }
            for k in keys.into_iter().rev() {
                input.send(2, 0, k, 0, 0)
            }
        }
        "pointer" => {
            let coordinate = |k: &str, n: usize| {
                args[k]
                    .as_u64()
                    .filter(|&i| i < n as u64)
                    .map(|i| super::norm(i as i32, 0, n as i32))
            };
            let (Some(x), Some(y)) = (coordinate("x", w), coordinate("y", h)) else {
                return Reply::Error("Outside screen");
            };
            let send = |buttons, wheel| input.send(1, buttons, x, y, wheel);
            match args["action"].as_str().unwrap_or("") {
                "move" => send(0, 0),
                "click" => {
                    send(1, 0);
                    send(0, 0)
                }
                "double" => {
                    for _ in 0..2 {
                        send(1, 0);
                        send(0, 0)
                    }
                }
                "right" => {
                    send(2, 0);
                    send(0, 0)
                }
                "middle" => {
                    send(4, 0);
                    send(0, 0)
                }
                "drag" => {
                    let (Some(dx), Some(dy)) = (coordinate("to_x", w), coordinate("to_y", h))
                    else {
                        return Reply::Error("Missing or invalid drag destination");
                    };
                    send(0, 0);
                    send(1, 0);
                    for step in 1..=12 {
                        let at = |a: u16, b: u16| {
                            ((u32::from(a) * (12 - step) + u32::from(b) * step) / 12) as u16
                        };
                        input.send(1, 1, at(x, dx), at(y, dy), 0);
                    }
                    input.send(1, 0, dx, dy, 0);
                }
                "up" => send(0, 120),
                "down" => send(0, -120),
                _ => return Reply::Error("Unknown pointer action"),
            }
        }
        _ => return Reply::Error("Unknown tool"),
    }
    if input.status() == Status::Ready {
        Reply::Text("Sent".into())
    } else {
        Reply::Error("Disconnected")
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn viewer_tools_on_loopback() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut fake = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        fake.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut input = Input::new(listener).unwrap();
        input.poll();
        fake.write_all(&[1]).unwrap();
        let started = Instant::now();
        while input.status() != Status::Ready {
            assert!(started.elapsed() < Duration::from_secs(3));
            thread::sleep(Duration::from_millis(5));
        }
        let bridge = Bridge::new().unwrap();
        let mut frame = Frame::default();
        frame.header.biWidth = 2;
        frame.header.biHeight = 2;
        frame.pixels = vec![25; 16];
        let call = |name: &str, args: Value, valid: bool| {
            let data = json!({"token":if valid{&bridge.token}else{"other-window"},"name":name,"arguments":args});
            let port = bridge.port;
            let request = thread::spawn(move || {
                let mut conn = TcpStream::connect(("127.0.0.1", port)).unwrap();
                conn.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                writeln!(conn, "{data}").unwrap();
                serde_json::from_reader::<_, Value>(conn).ok()
            });
            while !request.is_finished() {
                let _ = bridge.poll(Some(&frame), &input, None, true);
                thread::sleep(Duration::from_millis(4));
            }
            request.join().unwrap()
        };
        assert!(call("screen", json!({}), false).is_none());
        let idle = call("transfer_status", json!({}), true).unwrap();
        assert!(
            idle["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("idle")
        );
        for (name, args) in [
            ("file_receive", json!({"path":"C:\\secret"})),
            ("clipboard_send", json!({"text":""})),
            ("file_send", json!({"path":"relative.txt"})),
            ("transfer_cancel", json!({"id":123})),
            ("pointer", json!({"action":"drag","x":0,"y":0})),
        ] {
            assert_eq!(call(name, args, true).unwrap()["isError"], true);
        }
        let pic = call("screen", json!({}), true).unwrap();
        let image = STANDARD
            .decode(pic["content"][1]["data"].as_str().unwrap())
            .unwrap();
        assert!(image.starts_with(&[255, 216]));
        assert_eq!(
            call("pointer", json!({"x":2,"y":1,"action":"click"}), true).unwrap()["isError"],
            true
        );
        call("pointer", json!({"x":1,"y":0,"action":"click"}), true).unwrap();
        call("press", json!({"keys":"a"}), true).unwrap();
        for expected in [
            [1, 1, 255, 255, 0, 0, 0, 0],
            [1, 0, 255, 255, 0, 0, 0, 0],
            [2, 1, 30, 0, 0, 0, 0, 0],
            [2, 0, 30, 0, 0, 0, 0, 0],
        ] {
            let mut got = [0; 8];
            while got == [0; 8] {
                fake.read_exact(&mut got).unwrap();
            }
            assert_eq!(got, expected);
        }
    }
    #[test]
    fn valid_keys() {
        assert_eq!(chord("win").unwrap(), [0xe05b]);
        assert_eq!(chord("win+r").unwrap(), [0xe05b, 19]);
        assert_eq!(chord("alt+tab").unwrap(), [56, 15]);
        assert_eq!(chord("ctrl+f12").unwrap(), [29, 88]);
        assert_eq!(chord("Ctrl+Shift+Z").unwrap(), [29, 42, 44]);
        for invalid in ["ctrl+ctrl+a", "xyz", "alt+", "a+b"] {
            assert!(chord(invalid).is_none())
        }
    }
    #[test]
    fn viewer_selection_is_interactive_only() {
        let pick = json!({"action":"choose_client"});
        assert_eq!(
            viewer_action(&pick, true, false),
            Ok(ViewerAction::ChooseClient)
        );
        assert!(viewer_action(&pick, true, true).is_err());
        assert!(viewer_action(&pick, false, false).is_err());
        assert!(
            viewer_action(
                &json!({"action":"choose_client","ip":"127.0.0.2"}),
                true,
                false
            )
            .is_err()
        );
    }
    #[test]
    fn agent_payload_is_typed_and_bounded() {
        let text = "한글".repeat(10000);
        let send = transfer_args("clipboard_send", &json!({"text":text})).unwrap();
        assert_eq!(send.payload, text.as_bytes());
        assert!(transfer_args("clipboard_send", &json!({"text":"a".repeat(1048577)})).is_err());
        assert!(transfer_args("file_receive", &json!({"ip":"127.0.0.2"})).is_err());
        for path in [r"\\host\file", r"C:\file:extra", "a", "한글"] {
            assert!(transfer_args("file_send", &json!({"path":path})).is_err());
        }
        assert!(transfer_args("file_send", &json!({"path":r"C:\검증\문서.txt"})).is_ok());
    }
}
