#![windows_subsystem = "windows"]

use std::{
    io,
    net::{Ipv4Addr, TcpListener},
    ptr::{null, null_mut},
    sync::{Arc, Mutex},
    thread,
};
use windows_sys::Win32::System::DataExchange::{
    GetClipboardSequenceNumber, IsClipboardFormatAvailable,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

#[path = "../bridge.rs"]
mod bridge;
#[path = "../client_picker.rs"]
mod client_picker;
#[path = "../diagnostics.rs"]
mod diagnostics;
#[path = "../input.rs"]
mod input;
#[path = "../job.rs"]
mod job;
#[path = "../media.rs"]
mod media;
#[path = "../panel.rs"]
mod panel;
#[path = "../render.rs"]
mod render;
#[path = "../shell.rs"]
mod shell;
#[path = "../style.rs"]
mod style;
#[path = "../video.rs"]
mod video;
use diagnostics::log;
use input::{Input, Status};
use video::{Frame, Video};

#[path = "../ip_router.rs"]
mod ip_router;
const BAR: i32 = 36;
const ACTION: u32 = WM_APP + 1;
const RELEASE: u32 = WM_APP + 2;
const CAPTURE_LOST: u32 = WM_APP + 3;
const CHORDS: &[(&str, &[u16])] = &[
    ("시작 메뉴", &[0xe05b]),
    ("실행 (Win+R)", &[0xe05b, 0x13]),
    ("이전 창", &[0x38, 0x0f]),
];
fn transfer(
    hwnd: HWND,
    input: &mut Input,
    receive: bool,
    files: &[std::ffi::OsString],
    target: Option<Ipv4Addr>,
) {
    input.release();
    if let Err(e) = input.transfer(receive, files, target, None) {
        unsafe {
            MessageBoxW(
                hwnd,
                wide(&e.to_string()).as_ptr(),
                wide("Tiny Remote").as_ptr(),
                MB_ICONWARNING,
            );
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn viewport(rect: RECT, f: &Frame) -> RECT {
    let w = rect.right.max(1);
    let h = (rect.bottom - BAR).max(1);
    let scale = (w as f64 / f.header.biWidth as f64).min(h as f64 / f.header.biHeight as f64);
    let dw = (f.header.biWidth as f64 * scale).round().max(1.) as i32;
    let dh = (f.header.biHeight as f64 * scale).round().max(1.) as i32;
    let x = (w - dw) / 2;
    let y = BAR + (h - dh) / 2;
    RECT {
        left: x,
        top: y,
        right: x + dw,
        bottom: y + dh,
    }
}
// Only a stream transition or a resolution change can leave stale pixels
// outside the image. Window and panel layout changes invalidate separately.
fn frame_damage(area: RECT, previous: Option<&Frame>, next: Option<&Frame>) -> RECT {
    if let (Some(a), Some(b)) = (previous, next)
        && a.header.biWidth == b.header.biWidth
        && a.header.biHeight == b.header.biHeight
    {
        return viewport(area, b);
    }
    RECT { top: BAR, ..area }
}

struct Display {
    frame: Option<Arc<Frame>>,
}
thread_local! {static DISPLAY:std::cell::RefCell<Display>=const {std::cell::RefCell::new(Display{frame:None})};}

unsafe extern "system" fn window(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    unsafe {
        match msg {
            WM_DRAWITEM if lp != 0 && wp != 0 => {
                style::button(&*(lp as *const windows_sys::Win32::UI::Controls::DRAWITEMSTRUCT));
                1
            }
            WM_GETMINMAXINFO if lp != 0 => {
                (*(lp as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: 860, y: 400 };
                0
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut r = RECT::default();
                GetClientRect(hwnd, &mut r);

                DISPLAY.with_borrow(|d| {
                    if let Some(f) = &d.frame {
                        let p = viewport(panel::left(r), f);
                        let saved = SaveDC(dc);
                        ExcludeClipRect(dc, p.left, p.top, p.right, p.bottom);
                        style::fill(dc, ps.rcPaint, 0x0b1018);
                        RestoreDC(dc, saved);
                        SetStretchBltMode(dc, HALFTONE);
                        SetBrushOrgEx(dc, 0, 0, null_mut());
                        let info = BITMAPINFO {
                            bmiHeader: f.header,
                            ..Default::default()
                        };
                        StretchDIBits(
                            dc,
                            p.left,
                            p.top,
                            p.right - p.left,
                            p.bottom - p.top,
                            0,
                            0,
                            f.header.biWidth,
                            f.header.biHeight,
                            f.pixels.as_ptr().cast(),
                            &info,
                            DIB_RGB_COLORS,
                            SRCCOPY,
                        );
                    } else {
                        style::fill(dc, ps.rcPaint, 0x0b1018);
                    }
                    if d.frame.is_none()
                        || ps.rcPaint.top < BAR
                        || ps.rcPaint.right > panel::left(r).right
                    {
                        style::chrome(dc, r, d.frame.is_none());
                    }
                });
                EndPaint(hwnd, &ps);
                0
            }
            WM_COMMAND if wp >> 16 == 0 => {
                PostMessageW(hwnd, ACTION, wp & 0xffff, 0);
                0
            }
            WM_CAPTURECHANGED => {
                PostMessageW(hwnd, CAPTURE_LOST, 0, 0);
                0
            }
            WM_KILLFOCUS | WM_CANCELMODE => {
                PostMessageW(hwnd, RELEASE, 0, 0);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn norm(v: i32, lo: i32, hi: i32) -> u16 {
    let n = (hi - lo - 1).max(1);
    ((v - lo).clamp(0, n) as u64 * 65535 / n as u64) as u16
}

fn pointer(hwnd: HWND, msg: &MSG, f: &Frame, input: &mut Input) {
    let mut pt = POINT {
        x: msg.lParam as i16 as i32,
        y: (msg.lParam >> 16) as i16 as i32,
    };
    let mut r = RECT::default();
    unsafe {
        GetClientRect(hwnd, &mut r);
        if msg.message == WM_MOUSEWHEEL {
            ScreenToClient(hwnd, &mut pt);
        }
    }
    let p = viewport(panel::left(r), f);
    let (mask, down) = match msg.message {
        WM_LBUTTONDOWN => (1, true),
        WM_RBUTTONDOWN => (2, true),
        WM_MBUTTONDOWN => (4, true),
        WM_LBUTTONUP => (1, false),
        WM_RBUTTONUP => (2, false),
        WM_MBUTTONUP => (4, false),
        _ => (0, false),
    };
    if (pt.x < p.left || pt.x >= p.right || pt.y < p.top || pt.y >= p.bottom)
        && (input.buttons == 0 || down)
    {
        return;
    }
    if down {
        unsafe {
            SetFocus(hwnd);
            SetCapture(hwnd);
        }
        input.buttons |= mask;
    } else if mask != 0 {
        input.buttons &= !mask;
        if input.buttons == 0 {
            unsafe {
                ReleaseCapture();
            }
        }
    }
    let wheel = if msg.message == WM_MOUSEWHEEL {
        (msg.wParam >> 16) as i16
    } else {
        0
    };
    input.send(
        1,
        input.buttons,
        norm(pt.x, p.left, p.right),
        norm(pt.y, p.top, p.bottom),
        wheel,
    );
}

#[derive(Default)]
struct Options {
    target: Option<Ipv4Addr>,
    bind: Option<String>,
    stream: Option<String>,
    max_width: Option<u32>,
}

impl Options {
    fn parse(mut args: impl Iterator<Item = String>) -> io::Result<Self> {
        let mut opts = Self::default();
        while let Some(key) = args.next() {
            let value = args
                .next()
                .ok_or_else(|| io::Error::other(format!("Missing value for {key}")))?;
            match key.as_str() {
                "--client-ip" => opts.target = Some(value.parse().map_err(io::Error::other)?),
                "--listen" => opts.bind = Some(value),
                "--stream" => opts.stream = Some(value),
                "--max-width" => {
                    opts.max_width = Some(
                        value
                            .parse()
                            .ok()
                            .filter(|n| (320..=8192).contains(n))
                            .ok_or_else(|| io::Error::other("--max-width must be 320..8192"))?,
                    )
                }
                _ => return Err(io::Error::other(format!("Unknown option: {key}"))),
            }
        }
        Ok(opts)
    }
}

fn portable_ip(s: &str) -> io::Result<Ipv4Addr> {
    s.trim_start_matches('\u{feff}')
        .trim()
        .parse()
        .map_err(|_| io::Error::other("Invalid IPv4 address in listen-ip.txt"))
}

fn run() -> io::Result<()> {
    let Options {
        mut target,
        bind,
        stream,
        max_width,
    } = Options::parse(std::env::args().skip(1))?;
    diagnostics::init(target);
    let dir = std::env::current_exe()?.parent().unwrap().to_owned();
    let mut ffmpeg = dir.join("ffmpeg.exe");
    let config = dir.join("listen-ip.txt");
    let mut portable = None;
    let (listener, url, mut service) = if config.try_exists()? {
        if bind.is_some() || stream.is_some() {
            return Err(io::Error::other(
                "--listen and --stream require external mode (no listen-ip.txt)",
            ));
        }
        let ip = portable_ip(&std::fs::read_to_string(config)?)?;
        for name in ["ffmpeg.exe", "mediamtx.exe", "mediamtx.yml"] {
            if !dir.join(name).is_file() {
                return Err(io::Error::other(format!("Missing {name} beside viewer")));
            }
        }
        let read_ip = if ip.is_unspecified() {
            Ipv4Addr::LOCALHOST
        } else {
            ip
        };
        portable = Some((ip, read_ip));
        let (listener, path) = if let Some(target) = target {
            (
                TcpListener::bind(ip_router::endpoint(target))?,
                format!("screen/{target}"),
            )
        } else {
            (TcpListener::bind((ip, 7010))?, "screen".to_owned())
        };
        (
            listener,
            format!("rtsp://{read_ip}:8554/{path}"),
            media::Service::start(dir.clone(), ip, target.is_some()),
        )
    } else {
        if target.is_some() {
            return Err(io::Error::other(
                "--client-ip requires portable viewer config",
            ));
        }
        if !ffmpeg.is_file() {
            ffmpeg = "ffmpeg".into();
        }
        let addr = bind.as_deref().unwrap_or("127.0.0.1:7010");
        (
            TcpListener::bind(addr)?,
            stream.unwrap_or_else(|| "rtsp://127.0.0.1:8554/screen".into()),
            media::Service::default(),
        )
    };
    log(format!(
        "Viewer listening on {}, max width {max_width:?}",
        listener.local_addr()?
    ));
    let mut input = Input::new(listener)?;
    let video = Arc::new(Mutex::new(Video::default()));
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = wide("TinyRemoteRustViewer");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            style: CS_HREDRAW | CS_VREDRAW,
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            return Err(io::Error::last_os_error());
        }
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            wide("Tiny Remote").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1280.min(GetSystemMetrics(SM_CXSCREEN)),
            800.min(GetSystemMetrics(SM_CYSCREEN) - 50),
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut picker = portable
            .map(|_| client_picker::Picker::new(hwnd, instance, target))
            .transpose()?;
        let mut buttons = Vec::new();
        for (i, (name, _)) in CHORDS.iter().enumerate() {
            let btn = CreateWindowExW(
                0,
                wide("BUTTON").as_ptr(),
                wide(name).as_ptr(),
                WS_CHILD | WS_VISIBLE | BS_OWNERDRAW as u32,
                if portable.is_some() {
                    122 + i as i32 * 140
                } else {
                    6 + i as i32 * 140
                },
                4,
                134,
                28,
                hwnd,
                (i + 1) as _,
                instance,
                null(),
            );
            if btn.is_null() {
                return Err(io::Error::last_os_error());
            }
            buttons.push(btn);
        }
        let mut panel = panel::Panel::new(
            hwnd,
            instance,
            target
                .map(|ip| ip.to_string())
                .unwrap_or_else(|| "direct".into()),
        )?;
        use windows_sys::Win32::UI::Shell::{
            DragAcceptFiles, DragFinish, DragQueryFileW, DragQueryPoint,
        };
        DragAcceptFiles(hwnd, 1);
        ShowWindow(hwnd, SW_SHOW);
        let mut clipboard = GetClipboardSequenceNumber();
        if SetTimer(hwnd, 1, 15, None) == 0 {
            return Err(io::Error::last_os_error());
        }
        let decode = |url: String| {
            let v = video.clone();
            let ffmpeg = ffmpeg.clone();
            thread::spawn(move || video::decode(v, url, ffmpeg, max_width))
        };
        let mut worker = decode(url);
        let mut toolbar_width = 0;
        let mut status = None;
        let mut current: Option<Arc<Frame>> = None;
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if let Some(id) = picker.as_ref().and_then(|p| p.key(&msg)) {
                msg.hwnd = hwnd;
                msg.message = ACTION;
                msg.wParam = id;
            }
            if panel.key(&msg) {
                continue;
            }
            match msg.message {
                WM_TIMER if msg.hwnd == hwnd => {
                    input.poll();
                    panel.tick();
                    let mut bounds = RECT::default();
                    GetClientRect(hwnd, &mut bounds);
                    let width = panel::left(bounds).right;
                    if width > 0 && width != toolbar_width {
                        toolbar_width = width;
                        let start = if portable.is_some() { 122 } else { 6 };
                        let step = ((width - start) / CHORDS.len() as i32).clamp(90, 140);
                        for (i, &btn) in buttons.iter().enumerate() {
                            let name = match (i, step < 110) {
                                (2, false) => "이전 창 (Alt+Tab)",
                                _ => CHORDS[i].0,
                            };
                            SetWindowTextW(btn, wide(name).as_ptr());
                            MoveWindow(btn, start + i as i32 * step, 4, step - 6, 28, 1);
                        }
                    }
                    let control = input.status();
                    // Keep the frame handoff under the same lock as publication.
                    let mut state = video.lock().unwrap();
                    if !state.input_ready && control == Status::Ready && state.latest().is_none() {
                        worker.thread().unpark();
                    }
                    state.input_ready = control == Status::Ready;
                    let next = state.latest();
                    let retrying = state.retrying;
                    let changed = match (&current, &next) {
                        (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
                        (None, None) => false,
                        _ => true,
                    };
                    let damage = changed.then(|| {
                        frame_damage(panel::left(bounds), current.as_deref(), next.as_deref())
                    });
                    if changed {
                        current = next;
                        DISPLAY.with_borrow_mut(|d| d.frame = current.clone());
                    }
                    drop(state);
                    if let Some(action) =
                        panel
                            .bridge
                            .poll(current.as_deref(), &input, target, portable.is_some())
                    {
                        match action {
                            bridge::ViewerAction::ChooseClient => {
                                input.release();
                                if let Some(p) = picker.as_mut() {
                                    p.show(true);
                                }
                            }
                            bridge::ViewerAction::Panel(width) => panel.set_width(width),
                            bridge::ViewerAction::Release => {
                                input.release();
                                if GetCapture() == hwnd {
                                    ReleaseCapture();
                                }
                            }
                        }
                    }
                    if let Some(rect) = damage {
                        if current.is_none() {
                            input.release();
                        }
                        InvalidateRect(hwnd, &rect, 0);
                    }
                    if (current.is_none() || control != Status::Ready) && GetCapture() == hwnd {
                        ReleaseCapture();
                    }
                    let flags = (current.is_some(), control, retrying, service.failed());
                    if status != Some(flags) {
                        let picture = if flags.3 {
                            "서버 오류 · 재시도 중"
                        } else if current.is_some() {
                            "연결"
                        } else if retrying {
                            "재연결 대기"
                        } else {
                            "대기"
                        };
                        let control_label = match control {
                            Status::Waiting => "대기",
                            Status::Pending => "확인 중",
                            Status::Busy => "다른 메인 PC에서 사용 중",
                            Status::Ready => "연결",
                        };
                        SetWindowTextW(
                            hwnd,
                            wide(&format!(
                                "Tiny Remote {} | 영상 {picture} | 입력 {control_label}",
                                target.map(|ip| ip.to_string()).unwrap_or_default(),
                            ))
                            .as_ptr(),
                        );
                        status = Some(flags);
                    }
                }
                WM_DROPFILES if msg.hwnd == hwnd => {
                    use std::os::windows::ffi::OsStringExt;
                    let h = msg.wParam as _;
                    let mut point = POINT::default();
                    let mut rect = RECT::default();
                    GetClientRect(hwnd, &mut rect);
                    let n = DragQueryFileW(h, u32::MAX, null_mut(), 0);
                    let mut paths = Vec::new();
                    if DragQueryPoint(h, &mut point) != 0
                        && point.x < panel::left(rect).right
                        && point.y >= BAR
                        && current.is_some()
                    {
                        if n > 64 {
                            MessageBoxW(
                                hwnd,
                                wide("파일은 한 번에 64개까지 가능합니다.").as_ptr(),
                                wide("Tiny Remote").as_ptr(),
                                MB_ICONWARNING,
                            );
                        } else {
                            for i in 0..n {
                                let mut buf =
                                    vec![0; DragQueryFileW(h, i, null_mut(), 0) as usize + 1];
                                let len = DragQueryFileW(h, i, buf.as_mut_ptr(), buf.len() as u32);
                                paths.push(std::ffi::OsString::from_wide(&buf[..len as usize]));
                            }
                        }
                    }
                    DragFinish(h);
                    if !paths.is_empty() {
                        transfer(hwnd, &mut input, false, &paths, target);
                    }
                }
                ACTION if msg.hwnd == hwnd => {
                    if (6..=9).contains(&msg.wParam)
                        && let (Some(picker), Some((ip, read_ip))) = (&mut picker, portable)
                    {
                        input.release();
                        let mut restart = None;
                        let result = (|| -> io::Result<()> {
                            let Some(next) = picker.action(msg.wParam)? else {
                                return Ok(());
                            };
                            if target == Some(next) {
                                picker.show(false);
                                return Ok(());
                            }
                            if target.is_some() {
                                let mut cmd = std::process::Command::new(std::env::current_exe()?);
                                cmd.arg("--client-ip").arg(next.to_string());
                                if let Some(limit) = max_width {
                                    cmd.arg("--max-width").arg(limit.to_string());
                                }
                                cmd.spawn()?;
                            } else {
                                // Reserve the new route before giving up the direct connection.
                                let replacement =
                                    Input::new(TcpListener::bind(ip_router::endpoint(next))?)?;
                                video.lock().unwrap().stop();
                                worker.thread().unpark();
                                drop(std::mem::take(&mut service));
                                input = replacement;
                                target = Some(next);
                                current = None;
                                status = None;
                                DISPLAY.with_borrow_mut(|d| d.frame = None);
                                InvalidateRect(hwnd, null(), 0);
                                service = media::Service::start(dir.clone(), ip, true);
                                restart = Some(format!("rtsp://{read_ip}:8554/screen/{next}"));
                            }
                            picker.selected(next);
                            Ok(())
                        })();
                        if let Some(url) = restart {
                            let _ = worker.join();
                            *video.lock().unwrap() = Video::default();
                            worker = decode(url);
                        }
                        if let Err(e) = result {
                            MessageBoxW(
                                hwnd,
                                wide(&e.to_string()).as_ptr(),
                                wide("클라이언트 IP").as_ptr(),
                                MB_ICONWARNING,
                            );
                            picker.show(true);
                        }
                        continue;
                    }
                    input.release();
                    if panel.action(msg.wParam) {
                        continue;
                    }
                    if current.is_some()
                        && let Some((_, keys)) = CHORDS.get(msg.wParam.wrapping_sub(1))
                    {
                        for &k in *keys {
                            input.send(2, 1, k, 0, 0);
                        }
                        for &k in keys.iter().rev() {
                            input.send(2, 0, k, 0, 0);
                        }
                    }
                    SetFocus(hwnd);
                }
                RELEASE => {
                    input.release();
                    if GetCapture() == hwnd {
                        ReleaseCapture();
                    }
                }
                CAPTURE_LOST if input.buttons != 0 => input.release(),
                WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP
                    if msg.hwnd == hwnd && current.is_some() && input.status() == Status::Ready =>
                {
                    if msg.message == WM_KEYDOWN && GetKeyState(VK_CONTROL as i32) < 0 {
                        let shift = GetKeyState(VK_SHIFT as i32) < 0;
                        let seq = GetClipboardSequenceNumber();
                        if msg.wParam == VK_C as usize && !shift {
                            clipboard = seq;
                        }
                        // Preserve ordinary copy/paste within the remote desktop.
                        const CF_HDROP: u32 = 15;
                        let new_files =
                            seq != clipboard && IsClipboardFormatAvailable(CF_HDROP) != 0;
                        let receive = msg.wParam == VK_C as usize && shift;
                        if (msg.wParam == VK_V as usize && (shift || new_files)) || receive {
                            if msg.lParam & (1 << 30) == 0 {
                                clipboard = seq;
                                transfer(hwnd, &mut input, receive, &[], target);
                            }
                            continue;
                        }
                    }
                    let scan = ((msg.lParam >> 16) & 0xff) as u16
                        | if msg.lParam & (1 << 24) != 0 {
                            0xe000
                        } else {
                            0
                        };
                    if (1..128).contains(&(scan & 0xff)) {
                        input.send(
                            2,
                            u8::from(matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN)),
                            scan,
                            0,
                            0,
                        );
                    }
                }
                WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP
                | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_MOUSEWHEEL
                    if msg.hwnd == hwnd && input.status() == Status::Ready && current.is_some() =>
                {
                    pointer(hwnd, &msg, current.as_ref().unwrap(), &mut input)
                }
                _ => {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        input.release();
        drop(input);
        video.lock().unwrap().stop();
        worker.thread().unpark();
        if worker.join().is_err() {
            return Err(io::Error::other("Video worker stopped unexpectedly"));
        }
    }
    log("Viewer stopped");
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        diagnostics::init(None);
        log(format!("Viewer error: {e}"));
        unsafe {
            MessageBoxW(
                null_mut(),
                wide(&e.to_string()).as_ptr(),
                wide("Tiny Remote").as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
        std::process::exit(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_pointer_clamps_and_reaches_both_edges() {
        assert_eq!(norm(-1, 10, 21), 0);
        assert_eq!(norm(15, 10, 21), 32767);
        assert_eq!(norm(20, 10, 21), 65535);
        assert_eq!(norm(99, 10, 21), 65535);
        assert_eq!(norm(0, 0, 1), 0);
    }

    #[test]
    fn fits_video_below_toolbar_without_distortion() {
        let mut frame = Frame::default();
        frame.header.biWidth = 1920;
        frame.header.biHeight = 1080;
        let area = viewport(
            RECT {
                right: 800,
                bottom: 600 + BAR,
                ..Default::default()
            },
            &frame,
        );
        assert_eq!(
            (area.left, area.right, area.top, area.bottom),
            (0, 800, BAR + 75, BAR + 525)
        );
    }

    #[test]
    fn video_updates_leave_toolbar_and_panel_untouched() {
        let mut frame = Frame::default();
        frame.header.biWidth = 1920;
        frame.header.biHeight = 1080;
        let mut resized = Frame::default();
        resized.header.biWidth = 800;
        resized.header.biHeight = 600;
        let bounds = RECT {
            right: 1200,
            bottom: BAR + 600,
            ..Default::default()
        };
        panel::reserve(400);
        let area = panel::left(bounds);
        let image = frame_damage(area, Some(&frame), Some(&frame));
        assert_eq!(
            (image.left, image.top, image.right, image.bottom),
            (0, BAR + 75, 800, BAR + 525)
        );
        for (old, new) in [
            (None, Some(&frame)),
            (Some(&frame), None),
            (Some(&frame), Some(&resized)),
        ] {
            let dirty = frame_damage(area, old, new);
            assert_eq!(
                (dirty.left, dirty.top, dirty.right, dirty.bottom),
                (0, BAR, 800, bounds.bottom)
            );
        }
        panel::reserve(0);
    }

    #[test]
    fn terminal_area_excluded_from_remote_pointer_and_video() {
        let rect = RECT {
            right: 1200,
            bottom: 740,
            ..Default::default()
        };
        for (width, right) in [(360, 840), (180, 1020), (0, 1200)] {
            panel::reserve(width);
            let area = panel::left(rect);
            assert_eq!(area.right, right);
            let mut f = Frame::default();
            f.header.biWidth = 1920;
            f.header.biHeight = 1080;
            assert_eq!(viewport(area, &f).right, right);
        }
    }

    #[test]
    fn options_and_bom_config() {
        let parse = |s: &str| Options::parse(s.split_whitespace().map(str::to_owned));
        assert_eq!(parse("--max-width 1280").unwrap().max_width, Some(1280));
        for bad in [
            "--max-width 0",
            "--max-width 9000",
            "--client-ip abc",
            "--listen",
            "--oops 1",
        ] {
            assert!(parse(bad).is_err());
        }
        assert_eq!(
            portable_ip("\u{feff}127.0.0.1\r\n").unwrap(),
            Ipv4Addr::LOCALHOST
        );
        assert!(portable_ip("bad address").is_err());
    }
}
