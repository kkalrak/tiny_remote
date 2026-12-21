use std::env;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

const HEARTBEAT: Duration = Duration::from_secs(30);

fn expect(stream: &mut impl Read, expected: &[u8; 4]) -> io::Result<()> {
    let mut received = [0; 4];
    stream.read_exact(&mut received)?;
    if &received != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected message",
        ));
    }
    Ok(())
}

fn serve(mut stream: TcpStream) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(75)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    loop {
        expect(&mut stream, b"PING")?;
        stream.write_all(b"PONG")?;
    }
}

fn maintain(address: &str) {
    let mut delay = 1;
    loop {
        let session = || -> io::Result<()> {
            let mut stream = TcpStream::connect(address)?;
            stream.set_nodelay(true)?;
            stream.set_read_timeout(Some(Duration::from_secs(10)))?;
            stream.set_write_timeout(Some(Duration::from_secs(10)))?;
            let mut first = true;
            loop {
                stream.write_all(b"PING")?;
                expect(&mut stream, b"PONG")?;
                if first {
                    println!("Connected to {address}");
                    first = false;
                }
                delay = 1;
                thread::sleep(HEARTBEAT);
            }
        };
        let mut session = session;
        if let Err(error) = session() {
            eprintln!("{address}: {error}. Retry in {delay}s");
        }
        thread::sleep(Duration::from_secs(delay));
        delay = (delay * 2).min(30);
    }
}

fn main() -> io::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [mode, address] if mode == "main" => {
            let listener = TcpListener::bind(address)?;
            println!("Listening on {}", listener.local_addr()?);
            for connection in listener.incoming() {
                let stream = connection?;
                thread::spawn(move || {
                    let peer = stream.peer_addr().ok();
                    println!("Accepted {peer:?}");
                    if let Err(error) = serve(stream) {
                        eprintln!("Disconnected {peer:?}: {error}");
                    }
                });
            }
            Ok(())
        }
        [mode, first, second] if mode == "client" => {
            thread::scope(|scope| {
                scope.spawn(|| maintain(first));
                maintain(second);
            });
            Ok(())
        }
        _ => Err(io::Error::other(
            "Usage: tiny_remote main <listen-ip:port> | client <main1:port> <main2:port>",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_and_truncated_messages_are_distinct() {
        for (data, kind) in [
            (&b"PONG"[..], io::ErrorKind::InvalidData),
            (&b"PIN"[..], io::ErrorKind::UnexpectedEof),
        ] {
            assert_eq!(expect(&mut &data[..], b"PING").unwrap_err().kind(), kind);
        }
    }

    #[test]
    fn heartbeat_accepts_split_and_coalesced_messages() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let server = thread::spawn(move || serve(listener.accept().unwrap().0));
        client.write_all(b"PI").unwrap();
        client.write_all(b"NGPINGSTOP").unwrap();
        expect(&mut client, b"PONG").unwrap();
        expect(&mut client, b"PONG").unwrap();
        assert_eq!(
            server.join().unwrap().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
