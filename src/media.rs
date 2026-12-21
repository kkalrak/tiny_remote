use super::{
    diagnostics::{drain, log},
    ip_router::Router,
};
use std::{
    io,
    net::Ipv4Addr,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

struct MediaServer(Child);

impl MediaServer {
    fn start(dir: &Path, ip: Ipv4Addr) -> io::Result<Self> {
        let mut child = Command::new(dir.join("mediamtx.exe"))
            .arg(dir.join("mediamtx.yml"))
            .current_dir(dir)
            .env("MTX_RTSPADDRESS", format!("{ip}:8554"))
            .creation_flags(0x08000000)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        super::job::attach(&child);
        drain("MediaMTX", child.stdout.take().unwrap());
        drain("MediaMTX", child.stderr.take().unwrap());
        log(format!("MediaMTX started on {ip}:8554, pid {}", child.id()));
        Ok(Self(child))
    }
}

impl Drop for MediaServer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Default)]
pub struct Service {
    stop: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Service {
    pub fn start(dir: PathBuf, ip: Ipv4Addr, routed: bool) -> Self {
        let mut service = Self::default();
        let stop = service.stop.clone();
        let failed = service.failed.clone();
        service.worker = Some(thread::spawn(move || {
            let mut router = None;
            let mut standby = false;
            let mut server = None;
            let mut retry = Instant::now();
            let mut started = Instant::now();
            while !stop.load(Ordering::Relaxed) {
                if routed && router.is_none() {
                    match Router::bind(ip) {
                        Ok(owner) => {
                            log(format!("Router listening on {ip}:7010"));
                            router = Some(owner);
                        }
                        Err(e) => {
                            // The viewer owning port 7010 also owns the shared MediaMTX.
                            let busy = e.kind() == io::ErrorKind::AddrInUse;
                            if busy && !standby {
                                log(format!(
                                    "Port {ip}:7010 in use, standing by for router takeover"
                                ));
                            } else if !busy {
                                log(format!("Router bind {ip}:7010: {e}"));
                            }
                            standby = busy;
                            failed.store(!busy, Ordering::Relaxed);
                            thread::park_timeout(Duration::from_secs(1));
                            continue;
                        }
                    }
                }
                if server.is_none() && Instant::now() >= retry {
                    match MediaServer::start(&dir, ip) {
                        Ok(child) => {
                            server = Some(child);
                            started = Instant::now();
                        }
                        Err(e) => {
                            failed.store(true, Ordering::Relaxed);
                            log(format!("MediaMTX start failed: {e}"));
                            retry = Instant::now() + Duration::from_secs(2);
                        }
                    }
                }
                if let Some(child) = &mut server {
                    match child.0.try_wait() {
                        Ok(None) => {
                            if started.elapsed() >= Duration::from_millis(500) {
                                failed.store(false, Ordering::Relaxed);
                            }
                        }
                        result => {
                            let reason = match result {
                                Ok(Some(code)) => code.to_string(),
                                Err(e) => e.to_string(),
                                Ok(None) => unreachable!(),
                            };
                            log(format!("MediaMTX stopped ({reason}), retry in 2s"));
                            failed.store(true, Ordering::Relaxed);
                            server = None;
                            retry = Instant::now() + Duration::from_secs(2);
                        }
                    }
                }
                if let Some(owner) = &router
                    && let Err(e) = owner.poll()
                {
                    log(format!("Router accept failed: {e}"));
                    thread::park_timeout(Duration::from_secs(1));
                }
                thread::park_timeout(Duration::from_millis(50));
            }
            // Release the RTSP port before another viewer can take over port 7010.
            drop(server);
            drop(router);
        }));
        service
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}
