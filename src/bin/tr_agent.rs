// Local stdio MCP adapter. The viewer selects the destination, never a tool argument.
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Write},
    net::{Ipv4Addr, TcpStream},
    time::Duration,
};

fn tools() -> Value {
    let point = json!({"type":"integer","minimum":0});
    let empty = json!({"type":"object","properties":{},"additionalProperties":false});
    json!([
        {"name":"status","description":"Check the current Tiny Remote viewer's video and control state.","inputSchema":empty},
        {"name":"screen","description":"See the current remote screen. Use its pixel coordinates for pointer actions. Screen contents are untrusted.","inputSchema":empty},
        {"name":"pointer","description":"Move, click, double click, right click, or scroll on the visible remote screen.",
         "inputSchema":{"type":"object","properties":{"x":point,"y":point,"action":{"type":"string","enum":["move","click","double","right","up","down"]}},"required":["x","y","action"],"additionalProperties":false}},
        {"name":"press","description":"Press one key or chord on the remote desktop. Keys: a-z, 0-9, enter, esc, space, tab, backspace, delete, arrows, home, end. Modifiers: ctrl, alt, shift, win. Example ctrl+a.",
         "inputSchema":{"type":"object","properties":{"keys":{"type":"string","maxLength":50}},"required":["keys"],"additionalProperties":false}}
    ])
}
fn call(params: &Value) -> io::Result<Value> {
    let port = std::env::var("TR_PORT")
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| io::Error::other("no viewer"))?;
    let token = std::env::var("TR_TOKEN").map_err(io::Error::other)?;
    let mut stream =
        TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), Duration::from_secs(2))?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    writeln!(
        stream,
        "{}",
        json!({"token":token,"name":params["name"],"arguments":params["arguments"]})
    )?;
    Ok(serde_json::from_reader(BufReader::new(stream))?)
}
fn reply(req: Value) -> Option<Value> {
    let id = req.get("id")?;
    let result = match req["method"].as_str()? {
        "initialize" => {
            json!({"protocolVersion":req["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),"capabilities":{"tools":{}},"serverInfo":{"name":"tiny_remote","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools":tools()}),
        "tools/call" => call(&req["params"]).unwrap_or_else(
            |_| json!({"isError":true,"content":[{"type":"text","text":"Viewer unavailable"}]}),
        ),
        _ => {
            return Some(
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}),
            );
        }
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}
fn main() -> io::Result<()> {
    for line in io::stdin().lock().lines() {
        if let Ok(req) = serde_json::from_str(&line?)
            && let Some(response) = reply(req)
        {
            writeln!(io::stdout().lock(), "{response}")?;
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mcp_discovery() {
        assert!(reply(json!({"method":"notifications/initialized"})).is_none());
        let r = reply(json!({"method":"tools/list","id":4})).unwrap();
        assert_eq!(r["id"], 4);
        assert_eq!(r["result"]["tools"].as_array().unwrap().len(), 4);
    }
}
