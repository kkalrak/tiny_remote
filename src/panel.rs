use super::{
    bridge::Bridge,
    log,
    render::{CH, CW, PAD, Renderer},
    shell::{self, Shell, Size},
    wide,
};
use alacritty_terminal::{
    Term,
    event::{Event, EventListener},
    grid::Scroll,
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{Config, TermMode},
    vte::ansi::Processor,
};
use std::{
    cell::Cell,
    io,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{DataExchange::*, Memory::*},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
const FIRST: usize = 10;
const INPUT_CHAR: u32 = WM_APP + 6;
const HISTORY: usize = 2000;
pub fn header(w: i32) -> i32 {
    if w < 300 { 126 } else { 70 }
}
const NAMES: [&str; 7] = ["Codex", "Claude", "Opcode", "Pi", "30%", "재시작", "접기"];
thread_local! {
 static OFFSET:Cell<i32>=const {Cell::new(0)};
 static REDRAW:Cell<bool>=const {Cell::new(true)};
}
pub fn left(mut rect: RECT) -> RECT {
    rect.right -= OFFSET.get();
    rect
}
pub fn reserve(width: i32) {
    OFFSET.set(width);
}
fn mark() {
    REDRAW.set(true)
}
unsafe extern "system" fn terminal_window(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                BeginPaint(hwnd, &mut ps);
                EndPaint(hwnd, &ps);
                mark();
                0
            }
            WM_SETFOCUS | WM_KILLFOCUS => {
                mark();
                0
            }
            WM_CHAR => {
                // IME commits can arrive synchronously through DefWindowProc.
                PostMessageW(hwnd, INPUT_CHAR, wp, lp);
                0
            }
            WM_ERASEBKGND => 1,
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}
struct Events {
    input: mpsc::SyncSender<Vec<u8>>,
    ready: Arc<AtomicBool>,
}
impl EventListener for Events {
    fn send_event(&self, event: Event) {
        match event {
            Event::PtyWrite(text) => {
                let _ = self.input.try_send(text.into_bytes());
            }
            Event::Title(title) if title.contains("TinyRemote-Ready") => {
                self.ready.store(true, Ordering::Relaxed)
            }
            Event::ColorRequest(i, callback) => {
                let c = if i == 257 { 0x10 } else { 0xdd };
                let _ = self.input.try_send(
                    callback(alacritty_terminal::vte::ansi::Rgb { r: c, g: c, b: c }).into_bytes(),
                );
            }
            _ => {}
        }
    }
}
struct Console {
    shell: Shell,
    ready: Arc<AtomicBool>,
    term: Term<Events>,
    parser: Processor,
    size: Size,
    high: Option<u16>,
    wheel_remainder: i32,
}
impl Console {
    fn new(shell: Shell, size: Size) -> Self {
        let ready = Arc::new(AtomicBool::new(false));
        let term = Term::new(
            Config {
                scrolling_history: HISTORY,
                ..Default::default()
            },
            &size,
            Events {
                input: shell.input.clone(),
                ready: ready.clone(),
            },
        );
        Self {
            shell,
            ready,
            term,
            parser: Processor::new(),
            size,
            high: None,
            wheel_remainder: 0,
        }
    }
    fn send(&mut self, text: &str) {
        self.term.selection = None;
        self.term.scroll_display(Scroll::Bottom);
        if text.contains('\r') {
            self.ready.store(false, Ordering::Relaxed)
        }
        let _ = self.shell.input.try_send(text.as_bytes().to_vec());
        mark();
    }
    fn char(&mut self, unit: u16) {
        // Windows emits BS for Backspace. VT applications use DEL for a
        // single character and may interpret BS as Ctrl+Backspace.
        if unit == 8 {
            self.high = None;
            self.send("\x7f");
            return;
        }
        if (0xd800..=0xdbff).contains(&unit) {
            self.high = Some(unit);
            return;
        }
        let text = if let Some(hi) = self.high.take() {
            String::from_utf16_lossy(&[hi, unit])
        } else {
            String::from_utf16_lossy(&[unit])
        };
        self.send(&text);
    }
    fn wheel(&mut self, delta: i16, pt: POINT, shift: bool) {
        self.wheel_remainder += i32::from(delta);
        let ticks = self.wheel_remainder / 120;
        self.wheel_remainder %= 120;
        if ticks == 0 {
            return;
        }
        let mode = self.term.mode();
        if !shift
            && mode.contains(TermMode::ALT_SCREEN)
            && mode.intersects(TermMode::MOUSE_MODE)
            && mode.contains(TermMode::SGR_MOUSE)
            && self.term.grid().display_offset() == 0
        {
            let (cell, _) = cell_at(pt, self.size, 0);
            let button = if ticks > 0 { 64 } else { 65 };
            let event = format!("\x1b[<{button};{};{}M", cell.column.0 + 1, cell.line.0 + 1);
            self.send(&event.repeat(ticks.unsigned_abs() as usize));
        } else {
            self.term.scroll_display(Scroll::Delta(3 * ticks));
            mark();
        }
    }
    fn poll(&mut self) -> bool {
        for _ in 0..16 {
            match self.shell.out.try_recv() {
                Ok(bytes) => {
                    let was_alt = self.term.mode().contains(TermMode::ALT_SCREEN);
                    self.parser.advance(&mut self.term, &bytes);
                    if !was_alt && self.term.mode().contains(TermMode::ALT_SCREEN) {
                        // Keep lines scrolled out by full-screen programs, but never
                        // expose history left by the previous full-screen session.
                        self.term.grid_mut().update_history(0);
                        self.term.grid_mut().update_history(HISTORY);
                    }
                    mark();
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return false,
            }
        }
        true
    }
    fn launch(&mut self, index: usize) {
        // Only PSReadLine inserts the text, after checking its actual editable buffer.
        if self.ready.load(Ordering::Relaxed) && !self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.send(["\x1b[20~", "\x1b[21~", "\x1b[23~", "\x1b[24~"][index])
        }
    }
}
pub struct Panel {
    parent: HWND,
    hwnd: HWND,
    buttons: Vec<HWND>,
    root: PathBuf,
    percent: i32,
    hidden: bool,
    dimensions: (i32, i32),
    pixels: (u32, u32),
    size: Size,
    renderer: Option<Renderer>,
    console: Option<Console>,
    pub bridge: Bridge,
}
impl Panel {
    pub fn new(parent: HWND, instance: HINSTANCE, id: String) -> io::Result<Self> {
        let root = shell::settings().join(id);
        let percent = if std::fs::read_to_string(root.join("width")).ok().as_deref() == Some("15") {
            15
        } else {
            30
        };
        unsafe {
            let cls = wide("TinyRemotePowerShell");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(terminal_window),
                hInstance: instance,
                lpszClassName: cls.as_ptr(),
                hCursor: LoadCursorW(null_mut(), IDC_IBEAM),
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                return Err(io::Error::last_os_error());
            }
            let hwnd = CreateWindowExW(
                0,
                cls.as_ptr(),
                wide("PowerShell").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                0,
                0,
                1,
                1,
                parent,
                20 as _,
                instance,
                null(),
            );
            if hwnd.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut buttons = Vec::new();
            for (i, name) in NAMES.iter().enumerate() {
                let button = CreateWindowExW(
                    0,
                    wide("BUTTON").as_ptr(),
                    wide(name).as_ptr(),
                    WS_CHILD | WS_VISIBLE | BS_OWNERDRAW as u32,
                    0,
                    0,
                    1,
                    1,
                    parent,
                    (FIRST + i) as _,
                    instance,
                    null(),
                );
                if button.is_null() {
                    return Err(io::Error::last_os_error());
                }
                SendMessageW(
                    button,
                    WM_SETFONT,
                    GetStockObject(DEFAULT_GUI_FONT) as usize,
                    1,
                );
                buttons.push(button);
            }
            let mut panel = Self {
                parent,
                hwnd,
                buttons,
                root,
                percent,
                hidden: false,
                dimensions: (0, 0),
                pixels: (1, 1),
                size: Size(40, 25),
                renderer: None,
                console: None,
                bridge: Bridge::new()?,
            };
            panel.layout();
            panel.restart();
            Ok(panel)
        }
    }
    fn restart(&mut self) {
        self.console = None;
        match Shell::start(&self.root, &self.bridge, self.size) {
            Ok(shell) => {
                self.console = Some(Console::new(shell, self.size));
                log("PowerShell started");
            }
            Err(e) => log(format!("PowerShell start failed: {e}")),
        }
        mark();
    }
    fn layout(&mut self) {
        unsafe {
            let mut r = RECT::default();
            GetClientRect(self.parent, &mut r);
            if (r.right, r.bottom) == self.dimensions || r.right == 0 || r.bottom == 0 {
                return;
            }
            self.dimensions = (r.right, r.bottom);
            let w = if self.hidden {
                0
            } else {
                r.right * self.percent / 100
            };
            reserve(w);
            let left = r.right - w;
            let cols = if w < 300 { 2 } else { 4 };
            let top = header(w);
            let buttons = w.min(190);
            for (i, &b) in self.buttons.iter().enumerate() {
                let i = i as i32;
                let (x, y, width) = if i < 4 {
                    (
                        left + i % cols * w / cols,
                        if cols == 2 { 62 + i / cols * 32 } else { 37 },
                        w / cols,
                    )
                } else if self.hidden {
                    (r.right - 76, 2, 76)
                } else {
                    (
                        r.right - buttons + (i - 4) * buttons / 3,
                        if cols == 2 { 30 } else { 4 },
                        buttons / 3,
                    )
                };
                MoveWindow(b, x + 2, y, (width - 4).max(1), 28, 1);
                ShowWindow(
                    b,
                    if self.hidden && i != 6 {
                        SW_HIDE
                    } else {
                        SW_SHOWNA
                    },
                );
            }
            SetWindowTextW(
                self.buttons[4],
                wide(&format!("{}%", self.percent)).as_ptr(),
            );
            SetWindowTextW(
                self.buttons[6],
                wide(if self.hidden { "PS 열기" } else { "접기" }).as_ptr(),
            );
            ShowWindow(self.hwnd, if self.hidden { SW_HIDE } else { SW_SHOWNA });
            if !self.hidden {
                let height = (r.bottom - top - 26).max(1);
                MoveWindow(self.hwnd, left, top, w, height, 1);
                self.pixels = (w.max(1) as u32, height as u32);
                self.renderer = None;
                let size = Size(
                    ((w - 2 * PAD) / CW).clamp(2, 600) as u16,
                    ((height - 2 * PAD) / CH).clamp(1, 300) as u16,
                );
                self.size = size;
                if let Some(console) = &mut self.console
                    && console.size != size
                {
                    console.term.resize(size);
                    console.shell.resize(size);
                    console.size = size;
                }
            }
            InvalidateRect(self.parent, null(), 0);
            mark();
        }
    }

    pub fn tick(&mut self) {
        self.layout();
        if let Some(c) = &mut self.console
            && !c.poll()
        {
            self.console = None;
            log("PowerShell ended");
            mark();
        }
        if self.hidden || !REDRAW.replace(false) {
            return;
        }
        let enabled = self.console.as_ref().is_some_and(|c| {
            c.ready.load(Ordering::Relaxed) && !c.term.mode().contains(TermMode::ALT_SCREEN)
        });
        for &button in &self.buttons[..4] {
            unsafe {
                if (IsWindowEnabled(button) != 0) != enabled {
                    EnableWindow(button, enabled.into());
                }
            }
        }
        let focused = unsafe { GetFocus() == self.hwnd };
        if let Some(c) = &self.console {
            if self.renderer.is_none() {
                match Renderer::new(self.hwnd, self.pixels.0, self.pixels.1) {
                    Ok(r) => self.renderer = Some(r),
                    Err(e) => log(format!("Direct2D: {e}")),
                }
            }
            if let Some(r) = &mut self.renderer {
                if r.paint(&c.term, focused).is_err() {
                    self.renderer = None;
                    mark();
                }
                return;
            }
        }
        unsafe {
            let dc = GetDC(self.hwnd);
            let mut r = RECT::default();
            GetClientRect(self.hwnd, &mut r);
            FillRect(dc, &r, GetStockObject(BLACK_BRUSH) as _);
            SetTextColor(dc, 0xffffff);
            SetBkMode(dc, TRANSPARENT as _);
            DrawTextW(
                dc,
                wide("PowerShell 중단 · 재시작").as_mut_ptr(),
                -1,
                &mut r,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            ReleaseDC(self.hwnd, dc);
        }
    }
    pub fn set_width(&mut self, width: i32) {
        self.hidden = width == 0;
        if matches!(width, 15 | 30) {
            self.percent = width;
            let _ = std::fs::write(self.root.join("width"), width.to_string());
        }
        self.dimensions = (0, 0);
        self.layout();
    }
    pub fn action(&mut self, id: usize) -> bool {
        match id {
            10..=13 => {
                if let Some(c) = &mut self.console {
                    c.launch(id - 10)
                }
            }
            14 => {
                self.percent = if self.percent == 15 { 30 } else { 15 };
                let _ = std::fs::write(self.root.join("width"), self.percent.to_string());
            }
            15 => self.restart(),
            16 => self.hidden = !self.hidden,
            _ => return false,
        }
        if id == 14 || id == 16 {
            self.dimensions = (0, 0);
            self.layout()
        }
        unsafe {
            SetFocus(if self.hidden { self.parent } else { self.hwnd });
        }
        true
    }
    pub fn key(&mut self, msg: &MSG) -> bool {
        if self.hidden || (msg.hwnd != self.hwnd && msg.message != WM_MOUSEWHEEL) {
            return false;
        }
        let Some(c) = &mut self.console else {
            return false;
        };
        match msg.message {
            WM_CHAR | INPUT_CHAR => c.char(msg.wParam as u16),
            WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP => unsafe {
                if msg.message == WM_LBUTTONDOWN {
                    SetFocus(self.hwnd);
                    SetCapture(self.hwnd);
                } else if GetCapture() != self.hwnd {
                    return false;
                }
                let pt = POINT {
                    x: msg.lParam as i16 as i32,
                    y: (msg.lParam >> 16) as i16 as i32,
                };
                let (point, side) = cell_at(pt, c.size, c.term.grid().display_offset());
                if msg.message == WM_LBUTTONDOWN {
                    c.term.selection = Some(Selection::new(SelectionType::Simple, point, side));
                } else if let Some(selection) = &mut c.term.selection {
                    selection.update(point, side);
                }
                if msg.message == WM_LBUTTONUP {
                    ReleaseCapture();
                }
                mark();
            },
            WM_MOUSEWHEEL => {
                // Windows can deliver wheel events to the focused window instead of the hovered one.
                let mut pt = POINT {
                    x: msg.lParam as i16 as i32,
                    y: (msg.lParam >> 16) as i16 as i32,
                };
                unsafe {
                    ScreenToClient(self.hwnd, &mut pt);
                }
                if pt.x < 0
                    || pt.y < 0
                    || pt.x >= self.pixels.0 as i32
                    || pt.y >= self.pixels.1 as i32
                {
                    return false;
                }
                c.wheel((msg.wParam >> 16) as i16, pt, msg.wParam & 4 != 0);
            }
            WM_KEYDOWN => {
                let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) < 0 };
                let shift = unsafe { GetKeyState(VK_SHIFT as i32) < 0 };
                match msg.wParam as u16 {
                    VK_C if ctrl => {
                        if msg.lParam & (1 << 30) != 0 {
                            return true;
                        }
                        if let Some(text) = c.term.selection_to_string() {
                            if copy_text(self.hwnd, &text) {
                                c.term.selection = None;
                                mark();
                            } else {
                                log("Could not copy terminal selection");
                            }
                        } else if !shift {
                            c.send("\x03");
                        }
                    }
                    VK_BACK if ctrl => c.send("\x17"),
                    VK_PRIOR | VK_NEXT if shift => {
                        c.term.scroll_display(if msg.wParam as u16 == VK_PRIOR {
                            Scroll::PageUp
                        } else {
                            Scroll::PageDown
                        });
                        mark();
                    }
                    VK_V if ctrl => {
                        if let Some(text) = clipboard(self.hwnd) {
                            if c.term.mode().contains(TermMode::BRACKETED_PASTE) {
                                c.send(&format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")))
                            } else {
                                c.send(&text.replace(['\r', '\n'], " "))
                            }
                        }
                    }
                    VK_TAB if shift => c.send("\x1b[Z"),
                    VK_UP => c.send("\x1b[A"),
                    VK_DOWN => c.send("\x1b[B"),
                    VK_LEFT => c.send(if ctrl { "\x1b[1;5D" } else { "\x1b[D" }),
                    VK_RIGHT => c.send(if ctrl { "\x1b[1;5C" } else { "\x1b[C" }),
                    VK_HOME => c.send("\x1b[H"),
                    VK_END => c.send("\x1b[F"),
                    VK_DELETE => c.send("\x1b[3~"),
                    VK_PRIOR => c.send("\x1b[5~"),
                    VK_NEXT => c.send("\x1b[6~"),
                    VK_ESCAPE => c.send("\x1b"),
                    _ => return false,
                }
            }
            _ => return false,
        }
        true
    }
}
fn cell_at(pt: POINT, size: Size, offset: usize) -> (Point, Side) {
    let x = (pt.x - PAD).clamp(0, i32::from(size.0) * CW - 1);
    let row = ((pt.y - PAD) / CH).clamp(0, i32::from(size.1) - 1);
    let side = if x % CW < CW / 2 {
        Side::Left
    } else {
        Side::Right
    };
    (
        Point::new(Line(row - offset as i32), Column((x / CW) as usize)),
        side,
    )
}

fn copy_text(hwnd: HWND, text: &str) -> bool {
    let data = wide(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2);
        if h.is_null() {
            return false;
        }
        let p = GlobalLock(h).cast::<u16>();
        if !p.is_null() {
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            GlobalUnlock(h);
            if OpenClipboard(hwnd) != 0 {
                let ok = EmptyClipboard() != 0 && !SetClipboardData(13, h).is_null();
                CloseClipboard();
                if ok {
                    return true;
                }
            }
        }
        GlobalFree(h);
        false
    }
}
fn clipboard(hwnd: HWND) -> Option<String> {
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return None;
        }
        let h = GetClipboardData(13);
        let mut text = None;
        if !h.is_null() {
            let p = GlobalLock(h) as *const u16;
            if !p.is_null() {
                let units = std::slice::from_raw_parts(p, (GlobalSize(h) / 2).min(65536));
                let len = units.iter().position(|&u| u == 0).unwrap_or(units.len());
                text = Some(String::from_utf16_lossy(&units[..len]));
                GlobalUnlock(h);
            }
        }
        CloseClipboard();
        text
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    fn screen(c: &Console) -> String {
        c.term
            .renderable_content()
            .display_iter
            .map(|p| p.cell.c)
            .filter(|ch| !ch.is_whitespace())
            .collect()
    }
    fn until(c: &mut Console, check: impl Fn(&Console) -> bool) {
        let start = Instant::now();
        while !check(c) {
            assert!(
                c.poll() && start.elapsed() < Duration::from_secs(7),
                "PowerShell screen: {}",
                screen(c)
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    #[test]
    fn selection_copies_wide_text_from_scrollback() {
        let size = Size(20, 3);
        let (input, _) = mpsc::sync_channel(1);
        let mut term = Term::new(
            Config::default(),
            &size,
            Events {
                input,
                ready: Arc::new(AtomicBool::new(false)),
            },
        );
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, "한글 text\r\n2\r\n3\r\n4".as_bytes());
        term.scroll_display(Scroll::Delta(3));
        let offset = term.grid().display_offset();
        assert_eq!(offset, 1);
        let (p, side) = cell_at(POINT { x: PAD, y: PAD }, size, offset);
        let mut selection = Selection::new(SelectionType::Simple, p, side);
        let (p, side) = cell_at(
            POINT {
                x: PAD + 9 * CW,
                y: PAD,
            },
            size,
            offset,
        );
        selection.update(p, side);
        term.selection = Some(selection);
        assert_eq!(term.selection_to_string().as_deref(), Some("한글 text"));
    }

    #[test]
    fn conpty_prefills_only_an_empty_prompt() {
        let root = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join("conpty-test");
        let bridge = Bridge::new().unwrap();
        let size = Size(110, 22);
        let mut c = Console::new(Shell::start(&root, &bridge, size).unwrap(), size);
        until(&mut c, |c| {
            c.ready.load(Ordering::Relaxed) && screen(c).contains('>')
        });
        c.send("echo 42\r");
        until(&mut c, |c| {
            c.ready.load(Ordering::Relaxed) && screen(c).contains("echo4242")
        });
        c.send("1..40\r");
        until(&mut c, |c| {
            screen(c).contains("3940PS") && screen(c).ends_with('>')
        });
        c.send("alreadyX");
        until(&mut c, |c| screen(c).ends_with("alreadyX"));
        c.wheel(60, POINT::default(), false);
        assert_eq!(c.term.grid().display_offset(), 0);
        c.wheel(60, POINT::default(), false);
        assert_eq!(c.term.grid().display_offset(), 3);
        c.wheel(-120, POINT::default(), false);
        assert_eq!(c.term.grid().display_offset(), 0);
        c.char(8);
        until(&mut c, |c| screen(c).ends_with("already"));
        c.send("한글");
        until(&mut c, |c| screen(c).ends_with("already한글"));
        c.char(8);
        until(&mut c, |c| screen(c).ends_with("already한"));
        c.char(8);
        until(&mut c, |c| screen(c).ends_with("already"));
        c.launch(0);
        until(&mut c, |c| screen(c).ends_with("already"));
        c.send("\x03");
        until(&mut c, |c| screen(c).ends_with('>'));
        for (i, end) in [
            "--dangerously-bypass-approvals-and-sandbox",
            "--dangerously-skip-permissions",
            "opencode--auto",
            "pi-a--extension$env:TR_PI",
        ]
        .into_iter()
        .enumerate()
        {
            c.launch(i);
            until(&mut c, |c| screen(c).ends_with(end));
            if i == 0 {
                assert!(screen(&c).contains("--no-alt-screen"));
            }
            c.launch((i + 1) % 4);
            std::thread::sleep(Duration::from_millis(150));
            c.poll();
            assert!(screen(&c).ends_with(end), "{}", screen(&c));
            c.send("\x03");
            until(&mut c, |c| screen(c).ends_with('>'));
        }
        // Capture exactly what the application would receive, without
        // feeding any escape sequence into the user's shell.
        let (tx, rx) = mpsc::sync_channel(8);
        c.shell.input = tx;
        c.term.swap_alt();
        c.wheel(120, POINT::default(), false);
        c.wheel(-120, POINT::default(), false);
        assert!(rx.try_recv().is_err());
        c.parser.advance(&mut c.term, b"\x1b[?1000h\x1b[?1006h");
        c.wheel(120, POINT::default(), false);
        assert_eq!(rx.try_recv().unwrap(), b"\x1b[<64;1;1M");
        c.wheel(-120, POINT::default(), true);
        assert!(rx.try_recv().is_err());
        c.char(8);
        assert_eq!(rx.try_recv().unwrap(), b"\x7f");
    }
}
