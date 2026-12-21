use super::wide;
use std::cell::Cell;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::DRAWITEMSTRUCT, WindowsAndMessaging::*},
};

thread_local! {
    static FONT:Cell<HFONT>=const {Cell::new(std::ptr::null_mut())};
}
pub fn font() -> HFONT {
    FONT.with(|cell| {
        if cell.get().is_null() {
            let f = unsafe {
                CreateFontW(
                    -14,
                    0,
                    0,
                    0,
                    500,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET.into(),
                    0,
                    0,
                    CLEARTYPE_QUALITY.into(),
                    0,
                    wide("맑은 고딕").as_ptr(),
                )
            };
            cell.set(f)
        }
        cell.get()
    })
}
fn bgr(c: u32) -> u32 {
    c.swap_bytes() >> 8
}
pub fn fill(dc: HDC, r: RECT, color: u32) {
    unsafe {
        SetDCBrushColor(dc, bgr(color));
        FillRect(dc, &r, GetStockObject(DC_BRUSH) as _);
    }
}
pub fn label(dc: HDC, mut r: RECT, text: &str, c: u32, align: u32) {
    unsafe {
        let old = SelectObject(dc, font() as _);
        SetBkMode(dc, TRANSPARENT as _);
        SetTextColor(dc, bgr(c));
        DrawTextW(
            dc,
            wide(text).as_mut_ptr(),
            -1,
            &mut r,
            DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | align,
        );
        SelectObject(dc, old);
    }
}
pub fn button(d: &DRAWITEMSTRUCT) {
    unsafe {
        let mut text = [0u16; 64];
        let n = GetWindowTextW(d.hwndItem, text.as_mut_ptr(), 64);
        let title = String::from_utf16_lossy(&text[..n as usize]);
        let dc = d.hDC;
        let r = d.rcItem;
        let agent = (10..14).contains(&d.CtlID);
        let color = if d.itemState & 1 != 0 {
            0x365579
        } else if agent {
            0x223750
        } else {
            0x232e40
        };
        let fg = if d.itemState & 4 != 0 {
            0x94a2b2
        } else {
            match d.CtlID {
                10 => 0x88efdb,
                11 => 0xffbc95,
                12 => 0xbcceff,
                13 => 0xe0baff,
                6 | 7 | 14 => 0x83ddee,
                _ => 0xe1e8f3,
            }
        };
        fill(dc, r, 0x171f2c);
        let old = SelectObject(dc, GetStockObject(DC_BRUSH));
        let old_pen = SelectObject(dc, GetStockObject(NULL_PEN));
        SetDCBrushColor(dc, bgr(color));
        RoundRect(dc, 0, 0, r.right + 1, r.bottom + 1, 9, 9);
        SelectObject(dc, old_pen);
        SelectObject(dc, old);
        label(dc, r, &title, fg, DT_CENTER);
    }
}
pub fn chrome(dc: HDC, r: RECT, waiting: bool) {
    let left = super::panel::left(r).right;
    let w = r.right - left;
    let strip = RECT {
        bottom: super::BAR,
        ..r
    };
    fill(dc, strip, 0x171f2c);
    if waiting {
        let y = (r.bottom + super::BAR) / 2;
        label(
            dc,
            RECT {
                left: 0,
                right: left,
                top: y - 20,
                bottom: y + 20,
            },
            "원격 화면 연결 대기 중",
            0x899db4,
            DT_CENTER,
        );
    }
    if w > 0 {
        let top = super::panel::header(w);
        fill(
            dc,
            RECT {
                left,
                top: 0,
                right: r.right,
                bottom: top,
            },
            0x171f2c,
        );
        label(
            dc,
            RECT {
                left: left + 8,
                top: 0,
                right: if w < 300 { r.right } else { r.right - 190 },
                bottom: if w < 300 { 28 } else { 36 },
            },
            "PowerShell",
            0xe3edff,
            DT_LEFT,
        );
        let footer = RECT {
            left,
            top: r.bottom - 26,
            ..r
        };
        fill(dc, footer, 0x171f2c);
        label(
            dc,
            footer,
            if w < 270 {
                "Enter로 실행"
            } else {
                "Enter로 실행   ·   Ctrl+C로 취소"
            },
            0xa7bacf,
            DT_CENTER,
        );
    }
}
