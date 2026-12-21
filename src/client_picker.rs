use super::{shell, style, wide};
use std::{io, net::Ipv4Addr, ptr::null};
use windows_sys::Win32::{
    Foundation::*,
    UI::{Controls::EM_SETSEL, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub const TOGGLE: usize = 6;
const OPEN: usize = 7;
const CANCEL: usize = 8;
const ADDRESS: usize = 9;

pub fn address(value: &str) -> io::Result<Ipv4Addr> {
    value
        .trim()
        .parse::<Ipv4Addr>()
        .ok()
        .filter(|ip| !ip.is_unspecified() && !ip.is_multicast() && !ip.is_broadcast())
        .ok_or_else(|| io::Error::other("클라이언트의 IPv4 주소를 입력하세요. 예: 192.168.0.21"))
}

pub struct Picker {
    parent: HWND,
    edit: HWND,
    submit: HWND,
    visible: bool,
}
impl Picker {
    pub fn new(parent: HWND, instance: HINSTANCE, current: Option<Ipv4Addr>) -> io::Result<Self> {
        unsafe {
            let create = |id: usize, name: &str, x, width| {
                let edit = id == ADDRESS;
                let class = if edit { "EDIT" } else { "BUTTON" };
                let flags = if edit {
                    WS_BORDER | ES_AUTOHSCROLL as u32
                } else {
                    BS_OWNERDRAW as u32
                };
                let view = CreateWindowExW(
                    0,
                    wide(class).as_ptr(),
                    wide(name).as_ptr(),
                    WS_CHILD | flags,
                    x,
                    4,
                    width,
                    28,
                    parent,
                    id as _,
                    instance,
                    null(),
                );
                if view.is_null() {
                    return Err(io::Error::last_os_error());
                }
                SendMessageW(view, WM_SETFONT, style::font() as usize, 0);
                Ok(view)
            };
            let button = create(TOGGLE, "클라이언트 IP", 6, 110)?;
            ShowWindow(button, SW_SHOWNA);
            let last = std::fs::read_to_string(shell::settings().join("last-client-ip"))
                .ok()
                .and_then(|s| address(&s).ok());
            let initial = current
                .or(last)
                .map(|ip| ip.to_string())
                .unwrap_or_default();
            let edit = create(ADDRESS, &initial, 122, 168)?;
            let submit = create(
                OPEN,
                if current.is_some() {
                    "새 창 열기"
                } else {
                    "현재 연결 전환"
                },
                296,
                132,
            )?;
            create(CANCEL, "취소", 434, 70)?;
            Ok(Self {
                parent,
                edit,
                submit,
                visible: false,
            })
        }
    }
    pub fn show(&mut self, visible: bool) {
        unsafe {
            self.visible = visible;
            for id in 1..=ADDRESS {
                if id != TOGGLE {
                    ShowWindow(
                        GetDlgItem(self.parent, id as i32),
                        if (id > TOGGLE) == visible {
                            SW_SHOWNA
                        } else {
                            SW_HIDE
                        },
                    );
                }
            }
            if visible {
                SetFocus(self.edit);
                SendMessageW(self.edit, EM_SETSEL, 0, -1);
            } else {
                SetFocus(self.parent);
            }
        }
    }
    pub fn key(&self, msg: &MSG) -> Option<usize> {
        if self.visible && msg.message == WM_KEYDOWN && msg.hwnd == self.edit {
            match msg.wParam as u16 {
                VK_RETURN => Some(OPEN),
                VK_ESCAPE => Some(CANCEL),
                _ => None,
            }
        } else {
            None
        }
    }
    pub fn action(&mut self, id: usize) -> io::Result<Option<Ipv4Addr>> {
        match id {
            TOGGLE => self.show(!self.visible),
            CANCEL => self.show(false),
            OPEN if self.visible => unsafe {
                let mut buf = [0u16; 64];
                let n = GetWindowTextW(self.edit, buf.as_mut_ptr(), buf.len() as i32);
                if n == 63 {
                    return address("").map(Some);
                }
                return address(&String::from_utf16_lossy(&buf[..n as usize])).map(Some);
            },
            _ => {}
        }
        Ok(None)
    }
    pub fn selected(&mut self, ip: Ipv4Addr) {
        let dir = shell::settings();
        let _ = std::fs::create_dir_all(&dir)
            .and_then(|_| std::fs::write(dir.join("last-client-ip"), ip.to_string()));
        unsafe {
            SetWindowTextW(self.submit, wide("새 창 열기").as_ptr());
        }
        self.show(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_only_individual_ipv4_addresses() {
        assert_eq!(
            address(" 192.168.1.9 ").unwrap(),
            Ipv4Addr::new(192, 168, 1, 9)
        );
        for value in [
            "",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "1.2.3.256",
            "host",
            "10.0.0.1:7010",
            "::1",
        ] {
            assert!(address(value).is_err());
        }
    }
}
