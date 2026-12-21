use super::{
    input::{Input, Status},
    video::Frame,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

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
    pub fn poll(&self, frame: Option<&Frame>, input: &Input) {
        if let Ok(req) = self.requests.try_recv() {
            let result = if req.created.elapsed() > Duration::from_secs(1) {
                Reply::Error("Stale request")
            } else {
                handle(
                    &req.data,
                    frame.filter(|f| f.received.elapsed() < Duration::from_millis(1500)),
                    input,
                )
            };
            let _ = req.reply.send(result);
        }
    }
}
fn serve(mut s: TcpStream, key: &str, tx: &mpsc::SyncSender<Request>) -> io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(2)))?;
    s.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut line = String::new();
    BufReader::new(&s).take(8192).read_line(&mut line)?;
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
fn handle(req: &Value, frame: Option<&Frame>, input: &Input) -> Reply {
    let name = req["name"].as_str().unwrap_or("");
    if name == "status" {
        return Reply::Text(format!(
            "video={} input={:?}",
            frame.is_some(),
            input.status()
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
    let args = &req["arguments"];
    match name {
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
                bridge.poll(Some(&frame), &input);
                thread::sleep(Duration::from_millis(4));
            }
            request.join().unwrap()
        };
        assert!(call("screen", json!({}), false).is_none());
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
        assert_eq!(chord("Ctrl+Shift+Z").unwrap(), [29, 42, 44]);
        for invalid in ["ctrl+ctrl+a", "xyz", "alt+", "a+b"] {
            assert!(chord(invalid).is_none())
        }
    }
}
