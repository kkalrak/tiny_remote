use alacritty_terminal::{
    Term,
    event::EventListener,
    term::cell::Flags,
    vte::ansi::{Color, CursorShape},
};
use std::collections::HashMap;
use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
        },
    },
    core::{Result, w},
};
use windows_numerics::Vector2;
pub const CW: i32 = 8;
pub const CH: i32 = 19;
pub const PAD: i32 = 5;
pub struct Renderer {
    target: ID2D1HwndRenderTarget,
    brush: ID2D1SolidColorBrush,
    font: IDWriteTextFormat,
    dw: IDWriteFactory,
    glyphs: HashMap<char, IDWriteTextLayout>,
}
fn rgb(v: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((v >> 16) & 255) as f32 / 255.,
        g: ((v >> 8) & 255) as f32 / 255.,
        b: (v & 255) as f32 / 255.,
        a: 1.,
    }
}
fn color(c: Color) -> u32 {
    const PALETTE: [u32; 16] = [
        0x121720, 0xff7075, 0x74d6a0, 0xffcd73, 0x70aaff, 0xce95ff, 0x6ad9de, 0xd7e0eb, 0x7f8a9f,
        0xff9297, 0x95ebae, 0xffdb88, 0x8bbcff, 0xd5aaff, 0x91efff, 0xffffff,
    ];
    let i = match c {
        Color::Spec(c) => return u32::from_be_bytes([0, c.r, c.g, c.b]),
        Color::Indexed(i) => i as usize,
        Color::Named(i) => i as usize,
    };
    match i {
        0..=15 => PALETTE[i],
        16..=231 => {
            let k = i - 16;
            let ch = |v: usize| [0, 95, 135, 175, 215, 255][v % 6];
            u32::from_be_bytes([0, ch(k / 36), ch(k / 6), ch(k)])
        }
        232..=255 => ((i - 232) as u32 * 10 + 8) * 0x010101,
        257 => 0x10151e,
        _ => 0xd7e0eb,
    }
}
impl Renderer {
    pub fn new(hwnd: windows_sys::Win32::Foundation::HWND, w: u32, h: u32) -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let target = factory.CreateHwndRenderTarget(
                &D2D1_RENDER_TARGET_PROPERTIES {
                    dpiX: 96.,
                    dpiY: 96.,
                    ..Default::default()
                },
                &D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd: HWND(hwnd),
                    pixelSize: D2D_SIZE_U {
                        width: w,
                        height: h,
                    },
                    presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
                },
            )?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let font = dw.CreateTextFormat(
                w!("Consolas"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                14.55,
                w!("ko-KR"),
            )?;
            font.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            let brush = target.CreateSolidColorBrush(&rgb(0xffffff), None)?;
            Ok(Self {
                target,
                brush,
                font,
                dw,
                glyphs: HashMap::new(),
            })
        }
    }
    pub fn paint<T: EventListener>(&mut self, term: &Term<T>, focused: bool) -> Result<()> {
        unsafe {
            let display = term.renderable_content();
            let bg = 0x10151e;
            self.target.BeginDraw();
            self.target.Clear(Some(&rgb(bg)));
            for entry in display.display_iter {
                let cell = entry.cell;
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                let mut fg = color(cell.fg);
                let mut back = color(cell.bg);
                if cell.flags.contains(Flags::INVERSE) {
                    std::mem::swap(&mut fg, &mut back)
                }
                if display.selection.as_ref().is_some_and(|s| {
                    s.contains_cell(&entry, display.cursor.point, CursorShape::Hidden)
                }) {
                    back = 0x31577e;
                    fg = 0xffffff;
                }
                let x = (PAD + entry.point.column.0 as i32 * CW) as f32;
                let y = (PAD + (entry.point.line.0 + display.display_offset as i32) * CH) as f32;
                let width = if cell.flags.contains(Flags::WIDE_CHAR) {
                    CW * 2
                } else {
                    CW
                };
                let rect = D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + width as f32,
                    bottom: y + CH as f32,
                };
                if back != bg {
                    self.brush.SetColor(&rgb(back));
                    self.target.FillRectangle(&rect, &self.brush)
                }
                if cell.c != ' ' && !cell.flags.contains(Flags::HIDDEN) {
                    self.brush.SetColor(&rgb(fg));
                    // Keep repeated CLI repaints from shaping every character again.
                    if self.glyphs.len() >= 1024 {
                        self.glyphs.clear();
                    }
                    if let std::collections::hash_map::Entry::Vacant(entry) =
                        self.glyphs.entry(cell.c)
                        && let Ok(layout) = self.dw.CreateTextLayout(
                            cell.c.encode_utf16(&mut [0; 2]),
                            &self.font,
                            width as f32,
                            CH as f32,
                        )
                    {
                        entry.insert(layout);
                    }
                    if let Some(layout) = self.glyphs.get(&cell.c) {
                        self.target.DrawTextLayout(
                            Vector2 { X: x, Y: y },
                            layout,
                            &self.brush,
                            D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                        );
                    }
                }
                let cursor = display.cursor.point == entry.point
                    && display.cursor.shape != CursorShape::Hidden;
                if cursor || cell.flags.intersects(Flags::ALL_UNDERLINES) {
                    self.brush
                        .SetColor(&rgb(if cursor && focused { 0x6ee7c1 } else { fg }));
                    self.target.FillRectangle(
                        &D2D_RECT_F {
                            top: rect.bottom - if cursor { 2. } else { 1. },
                            ..rect
                        },
                        &self.brush,
                    );
                }
            }
            self.target.EndDraw(None, None)
        }
    }
}
