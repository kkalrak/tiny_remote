use super::diagnostics::{drain, log};
use std::{
    io::{self, Read},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::Graphics::Gdi::BITMAPINFOHEADER;

pub struct Frame {
    pub header: BITMAPINFOHEADER,
    pub pixels: Vec<u8>,
    pub received: Instant,
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            header: Default::default(),
            pixels: Vec::new(),
            received: Instant::now(),
        }
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid BMP frame")
}

impl Frame {
    fn read(&mut self, reader: &mut impl Read) -> io::Result<()> {
        let mut h = [0u8; 54];
        reader.read_exact(&mut h)?;
        let u32at = |i: usize| u32::from_le_bytes(h[i..i + 4].try_into().unwrap());
        let (size, offset, w, height) = (
            u32at(2) as usize,
            u32at(10) as usize,
            u32at(18) as i32,
            u32at(22) as i32,
        );
        if &h[..2] != b"BM"
            || u32at(14) != 40
            || offset != 54
            || !(1..=8192).contains(&w)
            || !(1..=8192).contains(&height)
            || h[26..30] != [1, 0, 24, 0]
            || u32at(30) != 0
        {
            return Err(invalid());
        }
        let n = (w as usize * 3).next_multiple_of(4) * height as usize;
        if n > 96 * 1024 * 1024 || size != offset + n {
            return Err(invalid());
        }
        self.pixels.resize(n, 0);
        reader.read_exact(&mut self.pixels)?;
        self.header = BITMAPINFOHEADER {
            biSize: 40,
            biWidth: w,
            biHeight: height,
            biPlanes: 1,
            biBitCount: 24,
            ..Default::default()
        };
        self.received = Instant::now();
        Ok(())
    }
}

// One frame can be on screen while a second is pending. Only overwrite a
// buffer when neither the UI nor the pending frame holds a reference.
#[derive(Default)]
struct Buffers([Arc<Frame>; 3]);

impl Buffers {
    fn next(&mut self, reader: &mut impl Read) -> io::Result<Arc<Frame>> {
        for slot in &mut self.0 {
            if let Some(frame) = Arc::get_mut(slot) {
                frame.read(reader)?;
                return Ok(slot.clone());
            }
        }
        Err(io::Error::other("all frame buffers in use"))
    }
}

#[derive(Default)]
pub struct Video {
    latest: Option<Arc<Frame>>,
    child: Option<Child>,
    stopped: bool,
    pub retrying: bool,
    pub input_ready: bool,
}

impl Video {
    pub fn latest(&self) -> Option<Arc<Frame>> {
        self.latest
            .as_ref()
            .filter(|f| f.received.elapsed() < Duration::from_millis(1500))
            .cloned()
    }

    pub fn stop(&mut self) {
        self.stopped = true;
        if let Some(child) = &mut self.child {
            let _ = child.kill();
        }
    }
}

fn decoder(ffmpeg: &Path, url: &str, max_width: Option<u32>) -> Command {
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-nostdin",
        "-loglevel",
        "error",
        "-timeout",
        "3000000",
        "-rtsp_transport",
        "tcp",
        "-analyzeduration",
        "100000",
        "-probesize",
        "32768",
        "-flags",
        "low_delay",
        "-threads",
        "1",
        "-i",
        url,
        "-an",
    ]);
    if let Some(width) = max_width {
        cmd.arg("-vf").arg(format!(
            "scale=w='min(iw,{width})':h=-2:flags=fast_bilinear"
        ));
    }
    cmd.args([
        // A short RTSP probe may infer a 50 Hz time base for a 25 fps feed.
        // Preserve the publisher's frames instead of duplicating them.
        "-fps_mode",
        "passthrough",
        "-pix_fmt",
        "bgr24",
        "-c:v",
        "bmp",
        "-threads",
        "1",
        "-f",
        "image2pipe",
        "pipe:1",
    ])
    .creation_flags(0x08000000)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    cmd
}

fn retry_delay(previous: u64, input_ready: bool) -> u64 {
    if input_ready {
        1
    } else {
        (previous * 2).clamp(1, 8)
    }
}

pub fn decode(video: Arc<Mutex<Video>>, url: String, ffmpeg: PathBuf, max_width: Option<u32>) {
    let mut cmd = decoder(&ffmpeg, &url, max_width);
    let mut delay = 0;
    loop {
        if video.lock().unwrap().stopped {
            return;
        }
        match cmd.spawn() {
            Ok(mut child) => {
                super::job::attach(&child);
                let mut pipe = child.stdout.take().unwrap();
                drain("FFmpeg", child.stderr.take().unwrap());
                {
                    let mut state = video.lock().unwrap();
                    if state.stopped {
                        let _ = child.kill();
                        let _ = child.wait();
                        return;
                    }
                    state.child = Some(child);
                }
                let mut buffers = Buffers::default();
                let mut dimensions = None;
                let mut sample_start = Instant::now();
                let mut frames = 0u64;
                let mut sample_secs = 2.;
                let error = loop {
                    match buffers.next(&mut pipe) {
                        Ok(next) => {
                            let size = (next.header.biWidth, next.header.biHeight);
                            if dimensions != Some(size) {
                                delay = 0;
                                log(format!("Video ready {}x{}", size.0, size.1));
                                dimensions = Some(size);
                                sample_start = next.received;
                                frames = 0;
                                sample_secs = 2.;
                            } else {
                                frames += 1;
                                let elapsed =
                                    next.received.duration_since(sample_start).as_secs_f64();
                                if elapsed >= sample_secs {
                                    let fps = frames as f64 / elapsed;
                                    let rate = fps * next.pixels.len() as f64 / 1_000_000.;
                                    log(format!(
                                        "Decoded {}x{}: {fps:.1} fps, {rate:.1} MB/s pixels",
                                        size.0, size.1
                                    ));
                                    sample_start = next.received;
                                    frames = 0;
                                    sample_secs = 60.;
                                }
                            }
                            let mut state = video.lock().unwrap();
                            state.latest = Some(next);
                            state.retrying = false;
                        }
                        Err(e) => break e,
                    }
                };
                let mut state = video.lock().unwrap();
                let mut child = state.child.take().unwrap();
                state.latest = None;
                state.retrying = true;
                let stopped = state.stopped;
                drop(state);
                let _ = child.kill();
                let _ = child.wait();
                if stopped {
                    return;
                }
                if dimensions.is_some() || error.kind() != io::ErrorKind::UnexpectedEof {
                    log(format!("Video interrupted: {error}"));
                }
            }
            Err(e) => {
                video.lock().unwrap().retrying = true;
                log(format!("Cannot start FFmpeg: {e}"));
            }
        }
        delay = retry_delay(delay, video.lock().unwrap().input_ready);
        thread::park_timeout(Duration::from_secs(delay));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_retries_slow_down_and_resume_on_control() {
        let mut delay = 0;
        for expected in [1, 2, 4, 8, 8] {
            delay = retry_delay(delay, false);
            assert_eq!(delay, expected);
        }
        assert_eq!(retry_delay(delay, true), 1);
    }

    fn bmp(w: u32, h: u32, fill: u8) -> Vec<u8> {
        let size = 54 + (3 * w).next_multiple_of(4) * h;
        let mut bytes = vec![0u8; 54];
        bytes[..2].copy_from_slice(b"BM");
        for (offset, value) in [
            (2, size),
            (10, 54),
            (14, 40),
            (18, w),
            (22, h),
            (26, 0x00180001),
        ] {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        if size < 4096 {
            bytes.resize(size as usize, fill);
        }
        bytes
    }

    #[test]
    fn reuses_storage_without_overwriting_display_or_pending_frame() {
        let mut buffers = Buffers::default();
        let display = buffers.next(&mut &bmp(3, 2, 1)[..]).unwrap();
        let pending = buffers.next(&mut &bmp(3, 2, 2)[..]).unwrap();
        assert_eq!(display.pixels.len(), 24); // Includes row padding
        let mut ptr = None;
        for n in 3..=200 {
            let frame = buffers.next(&mut &bmp(3, 2, n)[..]).unwrap();
            assert_eq!(frame.pixels[0], n);
            assert_eq!(
                *ptr.get_or_insert(frame.pixels.as_ptr()),
                frame.pixels.as_ptr()
            );
        }
        assert_eq!(display.pixels, [1; 24]);
        assert_eq!(pending.pixels, [2; 24]);
        let resized = buffers.next(&mut &bmp(4, 3, 9)[..]).unwrap();
        assert_eq!(resized.pixels, [9; 36]);
    }

    #[test]
    fn rejects_inconsistent_or_excessive_bmp_before_allocation() {
        let mut frame = Frame::default();
        for (i, value) in [
            (0, 0),
            (2, 1),
            (10, 55),
            (14, 12),
            (26, 2),
            (28, 32),
            (30, 1),
        ] {
            let mut bytes = bmp(2, 2, 0);
            bytes[i] = value;
            assert_eq!(
                frame.read(&mut &bytes[..]).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        for (w, h) in [(0, 2), (2, 0), (8193, 1), (1, 8193), (8192, 8192)] {
            assert_eq!(
                frame.read(&mut &bmp(w, h, 0)[..]).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        assert_eq!(frame.pixels.capacity(), 0);
        assert_eq!(
            frame.read(&mut &bmp(1, 1, 0)[..57]).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn stale_frames_are_hidden() {
        let old = Frame {
            received: Instant::now() - Duration::from_secs(2),
            ..Default::default()
        };
        let v = Video {
            latest: Some(Arc::new(old)),
            ..Default::default()
        };
        assert!(v.latest().is_none());
    }
}
