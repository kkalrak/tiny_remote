use super::diagnostics::log;
use std::{
    collections::HashSet,
    io::{self, Write},
    net::{IpAddr, Ipv4Addr, Shutdown, SocketAddrV4, TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

// Reserve a distinct loopback endpoint for every target, including identical host
// numbers on different subnets. No registration file survives a viewer crash.
pub fn endpoint(ip: Ipv4Addr) -> SocketAddrV4 {
    let [a, b, c, d] = ip.octets();
    SocketAddrV4::new(Ipv4Addr::new(127, b, c, d), 20000 + u16::from(a))
}

fn route(mut client: TcpStream, ip: Ipv4Addr) -> io::Result<()> {
    client.set_nonblocking(false)?;
    client.set_nodelay(true)?;
    client.set_write_timeout(Some(Duration::from_secs(2)))?;
    loop {
        if let Ok(mut viewer) =
            TcpStream::connect_timeout(&endpoint(ip).into(), Duration::from_millis(300))
        {
            let [a, b, c, d] = ip.octets();
            client.write_all(&[5, 0, a, b, c, d, 0, 0])?;
            viewer.set_nodelay(true)?;
            viewer.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut replies = client.try_clone()?;
            let mut display = viewer.try_clone()?;
            thread::spawn(move || {
                let _ = io::copy(&mut replies, &mut display);
                let _ = display.shutdown(Shutdown::Both);
            });
            let result = io::copy(&mut viewer, &mut client);
            let _ = client.shutdown(Shutdown::Both);
            result?;
            return Ok(());
        }
        client.write_all(&[4, 0, 0, 0, 0, 0, 0, 0])?;
        thread::sleep(Duration::from_secs(1));
    }
}

pub struct Router {
    listener: TcpListener,
    peers: Arc<Mutex<HashSet<Ipv4Addr>>>,
}

impl Router {
    pub fn bind(ip: Ipv4Addr) -> io::Result<Self> {
        let listener = TcpListener::bind((ip, 7010))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            peers: Default::default(),
        })
    }

    pub fn poll(&self) -> io::Result<()> {
        // Bound work per tick so shutdown and server health checks cannot starve.
        for _ in 0..32 {
            let (stream, addr) = match self.listener.accept() {
                Ok(pair) => pair,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) => return Err(e),
            };
            let IpAddr::V4(peer) = addr.ip() else {
                continue;
            };
            if !self.peers.lock().unwrap().insert(peer) {
                log(format!(
                    "Duplicate client IP {peer}, keeping existing connection"
                ));
                continue;
            }
            let peers = self.peers.clone();
            thread::spawn(move || {
                if let Err(e) = route(stream, peer) {
                    log(format!("Route {peer} ended: {e}"));
                }
                peers.lock().unwrap().remove(&peer);
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_loopback_per_ipv4_address() {
        let mut endpoints = HashSet::new();
        for ip in ["10.0.1.5", "192.0.1.5", "10.1.1.5", "10.0.2.5", "10.0.1.6"] {
            let addr = endpoint(ip.parse().unwrap());
            assert!(addr.ip().is_loopback());
            assert!(endpoints.insert(addr));
        }
    }
}
