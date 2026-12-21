use super::diagnostics::log;
use std::{
    io::{self, Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
    thread,
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Status {
    Waiting = 0,
    Ready = 1,
    Busy = 2,
    Pending = 3,
}

fn packet(t: u8, flags: u8, x: u16, y: u16, wheel: i16) -> [u8; 8] {
    let [a, b] = x.to_le_bytes();
    let [c, d] = y.to_le_bytes();
    let [e, f] = wheel.to_le_bytes();
    [t, flags, a, b, c, d, e, f]
}

struct Link {
    id: u32,
    inbox: std::sync::mpsc::SyncSender<Vec<u8>>,
}

struct Session {
    transfer: Mutex<Option<Link>>,
    writer: Mutex<TcpStream>,
    status: AtomicU8,
}

impl Session {
    fn open(mut reader: TcpStream) -> io::Result<Arc<Self>> {
        reader.set_nonblocking(false)?;
        reader.set_nodelay(true)?;
        reader.set_write_timeout(Some(Duration::from_millis(100)))?;
        reader.set_read_timeout(Some(Duration::from_secs(5)))?;
        let session = Arc::new(Self {
            transfer: Mutex::new(None),
            writer: Mutex::new(reader.try_clone()?),
            status: AtomicU8::new(Status::Pending as u8),
        });
        session.write(&[0; 8])?;
        let replies = session.clone();
        thread::spawn(move || {
            let mut state = [0];
            loop {
                if let Err(e) = reader.read_exact(&mut state) {
                    if replies.status() != Status::Waiting {
                        log(format!("Input connection closed: {e}"));
                    }
                    break;
                }
                if state[0] == 6 && replies.status() == Status::Ready {
                    if replies.reply(&mut reader).is_err() {
                        break;
                    }
                    continue;
                }
                if !matches!(state[0], 1 | 2) {
                    log("Invalid input status");
                    break;
                }
                if state[0] == 2 {
                    replies.transfer.lock().unwrap().take();
                }
                // After the first reply the client only reports ownership changes.
                if reader.set_read_timeout(None).is_err()
                    || replies
                        .status
                        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
                            (old != 0).then_some(state[0])
                        })
                        .is_err()
                {
                    break;
                }
                log(if state[0] == 1 {
                    "Input ready"
                } else {
                    "Input busy"
                });
            }
            replies.close();
        });
        let heartbeat = session.clone();
        thread::spawn(move || {
            loop {
                thread::sleep(Duration::from_secs(1));
                if heartbeat.status() == Status::Waiting || heartbeat.write(&[0; 8]).is_err() {
                    break;
                }
            }
        });
        Ok(session)
    }

    fn status(&self) -> Status {
        match self.status.load(Ordering::Relaxed) {
            1 => Status::Ready,
            2 => Status::Busy,
            3 => Status::Pending,
            _ => Status::Waiting,
        }
    }

    fn reply(&self, reader: &mut TcpStream) -> io::Result<()> {
        let mut header = [0; 7];
        reader.set_read_timeout(Some(Duration::from_secs(5)))?;
        reader.read_exact(&mut header)?;
        let len = u16::from_le_bytes([header[1], header[2]]) as usize;
        if header[0] != 0 || len > 32768 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let id = u32::from_le_bytes(header[3..].try_into().unwrap());
        let mut data = vec![0; len];
        reader.read_exact(&mut data)?;
        reader.set_read_timeout(None)?;
        let mut slot = self.transfer.lock().unwrap();
        if let Some(link) = slot.as_ref()
            && link.id == id
            && (len == 0 || link.inbox.try_send(data).is_err())
        {
            slot.take();
        }
        Ok(())
    }

    fn frame(&self, id: u32, mode: u8, data: &[u8]) -> io::Result<()> {
        let mut frame = packet(6, mode, data.len() as u16, id as u16, (id >> 16) as i16).to_vec();
        frame.extend_from_slice(data);
        self.write(&frame)
    }

    fn write(&self, bytes: &[u8]) -> io::Result<()> {
        // Keep a pulse and an input event from interleaving on partial writes.
        let result = self.writer.lock().unwrap().write_all(bytes);
        if let Err(e) = &result {
            self.close();
            log(format!("Input write failed: {e}"));
        }
        result
    }

    fn close(&self) {
        if self.status.swap(0, Ordering::Relaxed) != 0 {
            self.transfer.lock().unwrap().take();
            let _ = self.writer.lock().unwrap().shutdown(Shutdown::Both);
        }
    }
}

pub struct Input {
    listener: TcpListener,
    peer: Option<Arc<Session>>,
    pub buttons: u8,
}

impl Input {
    pub fn new(listener: TcpListener) -> io::Result<Self> {
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            peer: None,
            buttons: 0,
        })
    }

    pub fn status(&self) -> Status {
        self.peer.as_ref().map_or(Status::Waiting, |s| s.status())
    }

    pub fn transfer(
        &self,
        receive: bool,
        files: &[std::ffi::OsString],
        target: Option<std::net::Ipv4Addr>,
    ) -> io::Result<()> {
        use std::process::{Command, Stdio};
        let peer = self
            .peer
            .as_ref()
            .filter(|p| p.status() == Status::Ready)
            .ok_or_else(|| io::Error::other("원격 화면 연결 후 사용하세요."))?
            .clone();
        let mut slot = peer.transfer.lock().unwrap();
        if slot.is_some() {
            return Err(io::Error::other("전송이 진행 중입니다."));
        }
        let id = getrandom::u32().map_err(|_| io::Error::other("전송 ID 생성 실패"))?;
        let addr = match target {
            Some(ip) => ip.to_string(),
            None => peer.writer.lock().unwrap().peer_addr()?.ip().to_string(),
        };
        let mut child = Command::new(std::env::current_exe()?.with_file_name("tr_transfer.exe"))
            .arg(if receive { "get" } else { "send" })
            .arg(addr)
            .args(files)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        super::job::attach(&child);
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::sync_channel(64);
        *slot = Some(Link { id, inbox: tx });
        drop(slot);
        thread::spawn(move || {
            for data in rx {
                if stdin
                    .write_all(&(data.len() as u16).to_le_bytes())
                    .and_then(|_| stdin.write_all(&data))
                    .is_err()
                {
                    break;
                }
            }
        });
        thread::spawn(move || {
            let mut relay = || -> io::Result<()> {
                peer.frame(id, if receive { 2 } else { 1 }, &[])?;
                loop {
                    let mut size = [0; 2];
                    stdout.read_exact(&mut size)?;
                    let len = u16::from_le_bytes(size) as usize;
                    if !(1..=32768).contains(&len) {
                        break;
                    }
                    let mut data = vec![0; len];
                    stdout.read_exact(&mut data)?;
                    if peer
                        .transfer
                        .lock()
                        .unwrap()
                        .as_ref()
                        .is_none_or(|link| link.id != id)
                    {
                        break;
                    }
                    peer.frame(id, 0, &data)?;
                }
                Ok(())
            };
            let _ = relay();
            {
                let mut slot = peer.transfer.lock().unwrap();
                if slot.as_ref().is_some_and(|link| link.id == id) {
                    slot.take();
                }
            }
            let _ = peer.frame(id, 0, &[]);
            let _ = child.wait();
        });
        Ok(())
    }

    pub fn poll(&mut self) {
        if self.status() == Status::Waiting {
            self.peer = None;
            match self.listener.accept() {
                Ok((stream, addr)) => match Session::open(stream) {
                    Ok(session) => {
                        log(format!("Input connected: {addr}"));
                        self.peer = Some(session);
                    }
                    Err(e) => log(format!("Input setup failed: {e}")),
                },
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => log(format!("Accept failed: {e}")),
            }
        }
        if self.status() != Status::Ready {
            self.buttons = 0;
        }
    }

    pub fn send(&self, t: u8, flags: u8, x: u16, y: u16, wheel: i16) {
        if let Some(peer) = &self.peer
            && peer.status() == Status::Ready
        {
            let _ = peer.write(&packet(t, flags, x, y, wheel));
        }
    }

    pub fn release(&mut self) {
        self.send(3, 0, 0, 0, 0);
        self.buttons = 0;
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        if let Some(session) = &self.peer {
            session.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn wait(input: &Input, status: Status) {
        let start = Instant::now();
        while input.status() != status {
            assert!(
                start.elapsed() < Duration::from_secs(3),
                "expected {status:?}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn routes_only_current_transfer_and_keeps_control_framing() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut remote = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let session = Session::open(listener.accept().unwrap().0).unwrap();
        let (tx, rx) = std::sync::mpsc::sync_channel(2);
        *session.transfer.lock().unwrap() = Some(Link { id: 42, inbox: tx });
        remote.write_all(&[1]).unwrap();
        for id in [41, 42] {
            remote.write_all(&packet(6, 0, 3, id, 0)).unwrap();
            remote.write_all(&[0, 1, id as u8]).unwrap();
        }
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), [0, 1, 42]);
        remote.write_all(&packet(6, 0, 0, 42, 0)).unwrap();
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        ));
        assert_eq!(session.status(), Status::Ready);
        session.close();
    }

    #[test]
    fn blocks_events_until_granted_then_handles_disconnect_and_reconnect() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut input = Input::new(listener).unwrap();
        let mut peer = TcpStream::connect(addr).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        input.poll();
        let mut bytes = [1; 8];
        peer.read_exact(&mut bytes).unwrap();
        assert_eq!(bytes, [0; 8]);
        assert_eq!(input.status(), Status::Pending);
        input.send(2, 1, 1, 0, 0);
        peer.write_all(&[2]).unwrap();
        wait(&input, Status::Busy);
        input.send(2, 1, 2, 0, 0);
        peer.write_all(&[1]).unwrap();
        wait(&input, Status::Ready);
        input.send(1, 4, 0x1234, 65535, -120);
        loop {
            peer.read_exact(&mut bytes).unwrap();
            if bytes != [0; 8] {
                break;
            }
        }
        assert_eq!(bytes, [1, 4, 52, 18, 255, 255, 136, 255]);
        input.buttons = 4;
        drop(peer);
        wait(&input, Status::Waiting);
        let mut next = TcpStream::connect(addr).unwrap();
        input.poll();
        assert_eq!(input.buttons, 0);
        next.write_all(&[99]).unwrap();
        wait(&input, Status::Waiting);
    }
}
