use std::{
    fs::{self, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetSystemTime};

static LOG: OnceLock<Mutex<PathBuf>> = OnceLock::new();
static LAST_WAIT: Mutex<Option<Instant>> = Mutex::new(None);

pub fn init(target: Option<Ipv4Addr>) {
    let dir = std::env::var_os("TINY_REMOTE_LOG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join("TinyRemote/logs")
        });
    let file = target.map_or_else(|| "viewer.log".into(), |ip| format!("viewer-{ip}.log"));
    LOG.get_or_init(|| Mutex::new(dir.join(file)));
}

fn append(path: &Path, message: &str) -> io::Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    if fs::metadata(path).is_ok_and(|m| m.len() >= 1024 * 1024) {
        fs::rename(path, path.with_extension("log.1"))?;
    }
    let mut now = SYSTEMTIME::default();
    unsafe { GetSystemTime(&mut now) };
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(
        file,
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z {}",
        now.wYear,
        now.wMonth,
        now.wDay,
        now.wHour,
        now.wMinute,
        now.wSecond,
        now.wMilliseconds,
        message
    )
}

pub fn log(message: impl AsRef<str>) {
    if let Some(file) = LOG.get()
        && let Ok(path) = file.lock()
    {
        let _ = append(&path, message.as_ref());
    }
}

// FFmpeg may echo a complete URL including user info or query parameters.
fn sanitize(line: &str) -> String {
    line.split_whitespace()
        .map(|word| if word.contains("://") { "[url]" } else { word })
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(1024)
        .collect()
}

// Drain both pipes even during error bursts. Blocking a full pipe stalls playback.
pub fn drain(name: &'static str, pipe: impl Read + Send + 'static) {
    thread::spawn(move || {
        let mut reader = BufReader::new(pipe);
        let mut line = Vec::new();
        let mut window = Instant::now();
        let mut count = 0;
        loop {
            line.clear();
            match reader.by_ref().take(8192).read_until(b'\n', &mut line) {
                Err(_) | Ok(0) => break,
                Ok(_) => {}
            }
            if window.elapsed() >= Duration::from_secs(1) {
                window = Instant::now();
                count = 0;
            }
            if count < 8 {
                let text = sanitize(&String::from_utf8_lossy(&line));
                if name == "FFmpeg" {
                    if text.contains("404 Not Found") || text.contains("404 (Not Found)") {
                        let mut last = LAST_WAIT.lock().unwrap();
                        if last.is_none_or(|t| t.elapsed() >= Duration::from_secs(60)) {
                            log("FFmpeg: RTSP 404, waiting for publisher");
                            *last = Some(Instant::now());
                        }
                        continue;
                    }
                    if text == "Error opening input file [url]" {
                        continue;
                    }
                }
                if !text.is_empty() {
                    log(format!("{name}: {text}"));
                    count += 1;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_urls_and_bounds_lines() {
        assert_eq!(
            sanitize("error\tRTSP://user:pw@host/s?x=1\r\n404"),
            "error [url] 404"
        );
        assert_eq!(sanitize(&"한".repeat(2048)).chars().count(), 1024);
    }

    #[test]
    fn rotates_full_logs_and_keeps_one_backup() {
        let path = std::env::temp_dir().join(format!("tiny-remote-{}.log", std::process::id()));
        for byte in [1, 2] {
            fs::write(&path, vec![byte; 1024 * 1024]).unwrap();
            append(&path, "ready").unwrap();
            assert!(fs::read_to_string(&path).unwrap().ends_with("ready\n"));
            assert_eq!(fs::read(path.with_extension("log.1")).unwrap()[0], byte);
        }
        fs::remove_file(path.with_extension("log.1")).unwrap();
        fs::remove_file(path).unwrap();
    }
}
