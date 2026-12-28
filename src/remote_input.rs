use serde_json::Value;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::io::AsRawFd;
use std::process::Command;
use std::thread;
use std::time::Duration;

// Linux uinput / evdev constants (verified on x86_64 Linux)
const UI_SET_EVBIT: libc::c_ulong = 0x4004_5564;
const UI_SET_KEYBIT: libc::c_ulong = 0x4004_5565;
const UI_SET_RELBIT: libc::c_ulong = 0x4004_5566;
const UI_DEV_SETUP: libc::c_ulong = 0x405c_5503;
const UI_DEV_CREATE: libc::c_ulong = 0x5501;
const UI_DEV_DESTROY: libc::c_ulong = 0x5502;

const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;

const SYN_REPORT: u16 = 0x00;
const REL_X: u16 = 0x00;
const REL_Y: u16 = 0x01;
const REL_HWHEEL: u16 = 0x06;
const REL_WHEEL: u16 = 0x08;

const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;

const KEY_ESC: u16 = 1;
const KEY_1: u16 = 2;
const KEY_2: u16 = 3;
const KEY_3: u16 = 4;
const KEY_4: u16 = 5;
const KEY_5: u16 = 6;
const KEY_6: u16 = 7;
const KEY_7: u16 = 8;
const KEY_8: u16 = 9;
const KEY_9: u16 = 10;
const KEY_0: u16 = 11;
const KEY_MINUS: u16 = 12;
const KEY_EQUAL: u16 = 13;
const KEY_BACKSPACE: u16 = 14;
const KEY_TAB: u16 = 15;
const KEY_Q: u16 = 16;
const KEY_W: u16 = 17;
const KEY_E: u16 = 18;
const KEY_R: u16 = 19;
const KEY_T: u16 = 20;
const KEY_Y: u16 = 21;
const KEY_U: u16 = 22;
const KEY_I: u16 = 23;
const KEY_O: u16 = 24;
const KEY_P: u16 = 25;
const KEY_LEFTBRACE: u16 = 26;
const KEY_RIGHTBRACE: u16 = 27;
const KEY_ENTER: u16 = 28;
const KEY_LEFTCTRL: u16 = 29;
const KEY_A: u16 = 30;
const KEY_S: u16 = 31;
const KEY_D: u16 = 32;
const KEY_F: u16 = 33;
const KEY_G: u16 = 34;
const KEY_H: u16 = 35;
const KEY_J: u16 = 36;
const KEY_K: u16 = 37;
const KEY_L: u16 = 38;
const KEY_SEMICOLON: u16 = 39;
const KEY_APOSTROPHE: u16 = 40;
const KEY_GRAVE: u16 = 41;
const KEY_LEFTSHIFT: u16 = 42;
const KEY_BACKSLASH: u16 = 43;
const KEY_Z: u16 = 44;
const KEY_X: u16 = 45;
const KEY_C: u16 = 46;
const KEY_V: u16 = 47;
const KEY_B: u16 = 48;
const KEY_N: u16 = 49;
const KEY_M: u16 = 50;
const KEY_COMMA: u16 = 51;
const KEY_DOT: u16 = 52;
const KEY_SLASH: u16 = 53;
const KEY_LEFTALT: u16 = 56;
const KEY_SPACE: u16 = 57;
const KEY_F1: u16 = 59;
const KEY_F2: u16 = 60;
const KEY_F3: u16 = 61;
const KEY_F4: u16 = 62;
const KEY_F5: u16 = 63;
const KEY_F6: u16 = 64;
const KEY_F7: u16 = 65;
const KEY_F8: u16 = 66;
const KEY_F9: u16 = 67;
const KEY_F10: u16 = 68;
const KEY_SCROLLLOCK: u16 = 70;
const KEY_F11: u16 = 87;
const KEY_F12: u16 = 88;
const KEY_LINEFEED: u16 = 101;
const KEY_HOME: u16 = 102;
const KEY_UP: u16 = 103;
const KEY_PAGEUP: u16 = 104;
const KEY_LEFT: u16 = 105;
const KEY_RIGHT: u16 = 106;
const KEY_END: u16 = 107;
const KEY_DOWN: u16 = 108;
const KEY_PAGEDOWN: u16 = 109;
const KEY_DELETE: u16 = 111;
const KEY_SYSRQ: u16 = 99;
const KEY_LEFTMETA: u16 = 125;

/// KDE Connect `SpecialKeysMap` (1..=32) -> Linux evdev keycode
pub fn special_key_to_evdev(special: i64) -> Option<u16> {
    match special {
        1 => Some(KEY_BACKSPACE),
        2 => Some(KEY_TAB),
        3 => Some(KEY_LINEFEED),
        4 => Some(KEY_LEFT),
        5 => Some(KEY_UP),
        6 => Some(KEY_RIGHT),
        7 => Some(KEY_DOWN),
        8 => Some(KEY_PAGEUP),
        9 => Some(KEY_PAGEDOWN),
        10 => Some(KEY_HOME),
        11 => Some(KEY_END),
        12 => Some(KEY_ENTER),
        13 => Some(KEY_DELETE),
        14 => Some(KEY_ESC),
        15 => Some(KEY_SYSRQ),
        16 => Some(KEY_SCROLLLOCK),
        17 => Some(KEY_LEFTCTRL),
        18 => Some(KEY_LEFTALT),
        19 => Some(KEY_LEFTSHIFT),
        20 => Some(KEY_LEFTMETA),
        21 => Some(KEY_F1),
        22 => Some(KEY_F2),
        23 => Some(KEY_F3),
        24 => Some(KEY_F4),
        25 => Some(KEY_F5),
        26 => Some(KEY_F6),
        27 => Some(KEY_F7),
        28 => Some(KEY_F8),
        29 => Some(KEY_F9),
        30 => Some(KEY_F10),
        31 => Some(KEY_F11),
        32 => Some(KEY_F12),
        _ => None,
    }
}

fn special_key_to_xkb_name(special: i64) -> Option<&'static str> {
    match special {
        1 => Some("BackSpace"),
        2 => Some("Tab"),
        3 | 12 => Some("Return"),
        4 => Some("Left"),
        5 => Some("Up"),
        6 => Some("Right"),
        7 => Some("Down"),
        8 => Some("Prior"),
        9 => Some("Next"),
        10 => Some("Home"),
        11 => Some("End"),
        13 => Some("Delete"),
        14 => Some("Escape"),
        15 => Some("Print"),
        16 => Some("Scroll_Lock"),
        21 => Some("F1"),
        22 => Some("F2"),
        23 => Some("F3"),
        24 => Some("F4"),
        25 => Some("F5"),
        26 => Some("F6"),
        27 => Some("F7"),
        28 => Some("F8"),
        29 => Some("F9"),
        30 => Some("F10"),
        31 => Some("F11"),
        32 => Some("F12"),
        _ => None,
    }
}

/// ASCII karakteri (evdev keycode, shift_needed) çiftine çevirir.
pub fn ascii_to_evdev(ch: char) -> Option<(u16, bool)> {
    Some(match ch {
        'a' => (KEY_A, false),
        'b' => (KEY_B, false),
        'c' => (KEY_C, false),
        'd' => (KEY_D, false),
        'e' => (KEY_E, false),
        'f' => (KEY_F, false),
        'g' => (KEY_G, false),
        'h' => (KEY_H, false),
        'i' => (KEY_I, false),
        'j' => (KEY_J, false),
        'k' => (KEY_K, false),
        'l' => (KEY_L, false),
        'm' => (KEY_M, false),
        'n' => (KEY_N, false),
        'o' => (KEY_O, false),
        'p' => (KEY_P, false),
        'q' => (KEY_Q, false),
        'r' => (KEY_R, false),
        's' => (KEY_S, false),
        't' => (KEY_T, false),
        'u' => (KEY_U, false),
        'v' => (KEY_V, false),
        'w' => (KEY_W, false),
        'x' => (KEY_X, false),
        'y' => (KEY_Y, false),
        'z' => (KEY_Z, false),
        'A'..='Z' => {
            let (code, _) = ascii_to_evdev(ch.to_ascii_lowercase())?;
            (code, true)
        }
        '1' => (KEY_1, false),
        '2' => (KEY_2, false),
        '3' => (KEY_3, false),
        '4' => (KEY_4, false),
        '5' => (KEY_5, false),
        '6' => (KEY_6, false),
        '7' => (KEY_7, false),
        '8' => (KEY_8, false),
        '9' => (KEY_9, false),
        '0' => (KEY_0, false),
        '!' => (KEY_1, true),
        '@' => (KEY_2, true),
        '#' => (KEY_3, true),
        '$' => (KEY_4, true),
        '%' => (KEY_5, true),
        '^' => (KEY_6, true),
        '&' => (KEY_7, true),
        '*' => (KEY_8, true),
        '(' => (KEY_9, true),
        ')' => (KEY_0, true),
        ' ' => (KEY_SPACE, false),
        '\n' | '\r' => (KEY_ENTER, false),
        '\t' => (KEY_TAB, false),
        '-' => (KEY_MINUS, false),
        '_' => (KEY_MINUS, true),
        '=' => (KEY_EQUAL, false),
        '+' => (KEY_EQUAL, true),
        '[' => (KEY_LEFTBRACE, false),
        '{' => (KEY_LEFTBRACE, true),
        ']' => (KEY_RIGHTBRACE, false),
        '}' => (KEY_RIGHTBRACE, true),
        '\\' => (KEY_BACKSLASH, false),
        '|' => (KEY_BACKSLASH, true),
        ';' => (KEY_SEMICOLON, false),
        ':' => (KEY_SEMICOLON, true),
        '\'' => (KEY_APOSTROPHE, false),
        '"' => (KEY_APOSTROPHE, true),
        '`' => (KEY_GRAVE, false),
        '~' => (KEY_GRAVE, true),
        ',' => (KEY_COMMA, false),
        '<' => (KEY_COMMA, true),
        '.' => (KEY_DOT, false),
        '>' => (KEY_DOT, true),
        '/' => (KEY_SLASH, false),
        '?' => (KEY_SLASH, true),
        _ => return None,
    })
}

#[repr(C)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

#[repr(C)]
struct UinputSetup {
    id: InputId,
    name: [u8; 80],
    ff_effects_max: u32,
}

#[repr(C)]
struct InputEvent {
    tv_sec: i64,
    tv_usec: i64,
    type_: u16,
    code: u16,
    value: i32,
}

struct UinputDevice {
    file: File,
}

impl UinputDevice {
    fn open() -> Option<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/uinput")
            .ok()?;
        let fd = file.as_raw_fd();

        unsafe {
            if libc::ioctl(fd, UI_SET_EVBIT, libc::c_int::from(EV_KEY)) < 0 {
                return None;
            }
            if libc::ioctl(fd, UI_SET_EVBIT, libc::c_int::from(EV_REL)) < 0 {
                return None;
            }
            for rel in [REL_X, REL_Y, REL_WHEEL, REL_HWHEEL] {
                let _ = libc::ioctl(fd, UI_SET_RELBIT, libc::c_int::from(rel));
            }
            for btn in [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE] {
                let _ = libc::ioctl(fd, UI_SET_KEYBIT, libc::c_int::from(btn));
            }
            for key in 1u16..=128u16 {
                let _ = libc::ioctl(fd, UI_SET_KEYBIT, libc::c_int::from(key));
            }

            let mut setup = UinputSetup {
                id: InputId {
                    bustype: 0x03, // BUS_USB
                    vendor: 0x1d6b,
                    product: 0x0c05,
                    version: 1,
                },
                name: [0u8; 80],
                ff_effects_max: 0,
            };
            let dev_name = b"KDE Connect COSMIC Virtual Input";
            setup.name[..dev_name.len()].copy_from_slice(dev_name);

            if libc::ioctl(fd, UI_DEV_SETUP, &setup as *const UinputSetup) < 0 {
                return None;
            }
            if libc::ioctl(fd, UI_DEV_CREATE) < 0 {
                return None;
            }
        }

        Some(Self { file })
    }

    fn emit(&mut self, type_: u16, code: u16, value: i32) {
        let ev = InputEvent {
            tv_sec: 0,
            tv_usec: 0,
            type_,
            code,
            value,
        };
        let bytes = unsafe {
            std::slice::from_raw_parts(
                (&ev as *const InputEvent).cast::<u8>(),
                std::mem::size_of::<InputEvent>(),
            )
        };
        let _ = self.file.write_all(bytes);
    }

    fn sync(&mut self) {
        self.emit(EV_SYN, SYN_REPORT, 0);
    }

    fn move_rel(&mut self, dx: i32, dy: i32) {
        if dx != 0 {
            self.emit(EV_REL, REL_X, dx);
        }
        if dy != 0 {
            self.emit(EV_REL, REL_Y, dy);
        }
        if dx != 0 || dy != 0 {
            self.sync();
        }
    }

    fn scroll(&mut self, vx: i32, vy: i32) {
        if vy != 0 {
            self.emit(EV_REL, REL_WHEEL, vy);
        }
        if vx != 0 {
            self.emit(EV_REL, REL_HWHEEL, vx);
        }
        if vx != 0 || vy != 0 {
            self.sync();
        }
    }

    fn button(&mut self, btn: u16, down: bool) {
        self.emit(EV_KEY, btn, i32::from(down));
        self.sync();
    }

    fn click(&mut self, btn: u16) {
        self.button(btn, true);
        self.button(btn, false);
    }

    fn key(&mut self, code: u16, down: bool) {
        self.emit(EV_KEY, code, i32::from(down));
        self.sync();
    }
}

impl Drop for UinputDevice {
    fn drop(&mut self) {
        unsafe {
            let _ = libc::ioctl(self.file.as_raw_fd(), UI_DEV_DESTROY);
        }
    }
}

fn command_exists(bin: &str) -> bool {
    Command::new("sh")
        .args(["-c", &format!("command -v {} >/dev/null 2>&1", bin)])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub struct RemoteInputEngine {
    uinput: Option<UinputDevice>,
    has_ydotool: bool,
    has_wlrctl: bool,
    has_wtype: bool,
    has_xdotool: bool,
    rem_dx: f64,
    rem_dy: f64,
    rem_scroll_x: f64,
    rem_scroll_y: f64,
}

impl RemoteInputEngine {
    pub fn new() -> Self {
        Self {
            uinput: UinputDevice::open(),
            has_ydotool: command_exists("ydotool"),
            has_wlrctl: command_exists("wlrctl"),
            has_wtype: command_exists("wtype"),
            has_xdotool: command_exists("xdotool"),
            rem_dx: 0.0,
            rem_dy: 0.0,
            rem_scroll_x: 0.0,
            rem_scroll_y: 0.0,
        }
    }

    pub fn refresh(&mut self) {
        if self.uinput.is_none() {
            self.uinput = UinputDevice::open();
        }
        self.has_ydotool = command_exists("ydotool");
        self.has_wlrctl = command_exists("wlrctl");
        self.has_wtype = command_exists("wtype");
        self.has_xdotool = command_exists("xdotool");
    }

    pub fn is_uinput_ready(&self) -> bool {
        self.uinput.is_some()
    }

    pub fn status_description(&self) -> String {
        if self.uinput.is_some() {
            "Hazır: Çekirdek /dev/uinput (COSMIC Wayland & X11 tam uyumlu)".to_string()
        } else if self.has_ydotool {
            "Hazır: ydotool arka ucu".to_string()
        } else if self.has_wlrctl || self.has_wtype {
            "Kısmi: wlrctl / wtype arka ucu".to_string()
        } else if self.has_xdotool {
            "Kısmi: xdotool (X11 / XWayland)".to_string()
        } else {
            "İzin gerekli: COSMIC Wayland touchpad için '/dev/uinput İznini Etkinleştir' butonuna basın".to_string()
        }
    }

    fn move_pointer(&mut self, dx: f64, dy: f64, sensitivity: f32) {
        if self.uinput.is_none() {
            self.uinput = UinputDevice::open();
        }
        let scale = f64::from(sensitivity.clamp(0.2, 4.0));
        let total_x = self.rem_dx + dx * scale;
        let total_y = self.rem_dy + dy * scale;
        let ix = total_x.trunc() as i32;
        let iy = total_y.trunc() as i32;
        self.rem_dx = total_x - f64::from(ix);
        self.rem_dy = total_y - f64::from(iy);

        if ix == 0 && iy == 0 {
            return;
        }

        if let Some(u) = self.uinput.as_mut() {
            u.move_rel(ix, iy);
        } else if self.has_ydotool {
            let _ = Command::new("ydotool")
                .args(["mousemove", "--", &ix.to_string(), &iy.to_string()])
                .spawn();
        } else if self.has_wlrctl {
            let _ = Command::new("wlrctl")
                .args(["pointer", "move", &ix.to_string(), &iy.to_string()])
                .spawn();
        } else if self.has_xdotool {
            let _ = Command::new("xdotool")
                .args(["mousemove_relative", "--", &ix.to_string(), &iy.to_string()])
                .spawn();
        }
    }

    fn scroll_pointer(&mut self, dx: f64, dy: f64) {
        if self.uinput.is_none() {
            self.uinput = UinputDevice::open();
        }
        self.rem_scroll_x += dx;
        self.rem_scroll_y += dy;
        let step = 14.0;
        let nx = (self.rem_scroll_x / step).trunc() as i32;
        let ny = (self.rem_scroll_y / step).trunc() as i32;
        self.rem_scroll_x -= f64::from(nx) * step;
        self.rem_scroll_y -= f64::from(ny) * step;

        if nx == 0 && ny == 0 {
            return;
        }

        if let Some(u) = self.uinput.as_mut() {
            u.scroll(nx, ny);
        } else if self.has_xdotool && ny != 0 {
            let btn = if ny > 0 { "4" } else { "5" };
            let count = ny.unsigned_abs().min(8);
            for _ in 0..count {
                let _ = Command::new("xdotool").args(["click", btn]).output();
            }
        }
    }

    fn pointer_button(&mut self, btn_evdev: u16, down: Option<bool>) {
        if self.uinput.is_none() {
            self.uinput = UinputDevice::open();
        }
        if let Some(u) = self.uinput.as_mut() {
            match down {
                Some(d) => u.button(btn_evdev, d),
                None => u.click(btn_evdev),
            }
            return;
        }

        if self.has_ydotool && down.is_none() {
            let code = match btn_evdev {
                BTN_RIGHT => "0xC1",
                BTN_MIDDLE => "0xC2",
                _ => "0xC0",
            };
            let _ = Command::new("ydotool").args(["click", code]).spawn();
        } else if self.has_wlrctl && down.is_none() {
            let name = match btn_evdev {
                BTN_RIGHT => "right",
                BTN_MIDDLE => "middle",
                _ => "left",
            };
            let _ = Command::new("wlrctl")
                .args(["pointer", "click", name])
                .spawn();
        } else if self.has_xdotool {
            let num = match btn_evdev {
                BTN_RIGHT => "3",
                BTN_MIDDLE => "2",
                _ => "1",
            };
            match down {
                Some(true) => {
                    let _ = Command::new("xdotool").args(["mousedown", num]).spawn();
                }
                Some(false) => {
                    let _ = Command::new("xdotool").args(["mouseup", num]).spawn();
                }
                None => {
                    let _ = Command::new("xdotool").args(["click", num]).spawn();
                }
            }
        }
    }

    fn send_key_or_text(
        &mut self,
        special_key: i64,
        text: &str,
        ctrl: bool,
        alt: bool,
        shift: bool,
        super_mod: bool,
    ) {
        if self.uinput.is_none() {
            self.uinput = UinputDevice::open();
        }
        let has_mods = ctrl || alt || shift || super_mod;

        // Türkçe / Unicode karakterler için modifiye tuş basılı değilse wtype / xdotool tercih et
        if special_key == 0 && !text.is_empty() && !has_mods && !text.is_ascii() {
            if self.has_wtype {
                let _ = Command::new("wtype").args(["--", text]).spawn();
                return;
            }
            if self.has_xdotool {
                let _ = Command::new("xdotool")
                    .args(["type", "--clearmodifiers", "--", text])
                    .spawn();
                return;
            }
        }

        if let Some(u) = self.uinput.as_mut() {
            if ctrl {
                u.key(KEY_LEFTCTRL, true);
            }
            if alt {
                u.key(KEY_LEFTALT, true);
            }
            if shift {
                u.key(KEY_LEFTSHIFT, true);
            }
            if super_mod {
                u.key(KEY_LEFTMETA, true);
            }

            if let Some(ev_code) = special_key_to_evdev(special_key) {
                u.key(ev_code, true);
                u.key(ev_code, false);
            } else {
                for ch in text.chars() {
                    if let Some((code, need_shift)) = ascii_to_evdev(ch) {
                        if need_shift && !shift {
                            u.key(KEY_LEFTSHIFT, true);
                        }
                        u.key(code, true);
                        u.key(code, false);
                        if need_shift && !shift {
                            u.key(KEY_LEFTSHIFT, false);
                        }
                    }
                }
            }

            if super_mod {
                u.key(KEY_LEFTMETA, false);
            }
            if shift {
                u.key(KEY_LEFTSHIFT, false);
            }
            if alt {
                u.key(KEY_LEFTALT, false);
            }
            if ctrl {
                u.key(KEY_LEFTCTRL, false);
            }
            return;
        }

        // Fallback: wtype or xdotool
        if self.has_wtype {
            if let Some(kname) = special_key_to_xkb_name(special_key) {
                let _ = Command::new("wtype").args(["-k", kname]).spawn();
            } else if !text.is_empty() {
                let _ = Command::new("wtype").args(["--", text]).spawn();
            }
        } else if self.has_xdotool {
            if let Some(kname) = special_key_to_xkb_name(special_key) {
                let mut combo = Vec::new();
                if ctrl {
                    combo.push("ctrl");
                }
                if alt {
                    combo.push("alt");
                }
                if shift {
                    combo.push("shift");
                }
                if super_mod {
                    combo.push("super");
                }
                combo.push(kname);
                let _ = Command::new("xdotool")
                    .args(["key", &combo.join("+")])
                    .spawn();
            } else if !text.is_empty() {
                let _ = Command::new("xdotool")
                    .args(["type", "--clearmodifiers", "--", text])
                    .spawn();
            }
        }
    }

    /// `kdeconnect.mousepad.request` paketini işler. `sendAck` istenmişse echo gövdesini döndürür.
    pub fn handle_mousepad_packet(&mut self, body: &Value, sensitivity: f32) -> Option<Value> {
        let dx = body["dx"].as_f64().unwrap_or(0.0);
        let dy = body["dy"].as_f64().unwrap_or(0.0);
        let single_click = body["singleclick"].as_bool().unwrap_or(false);
        let double_click = body["doubleclick"].as_bool().unwrap_or(false);
        let middle_click = body["middleclick"].as_bool().unwrap_or(false);
        let right_click = body["rightclick"].as_bool().unwrap_or(false);
        let single_hold = body["singlehold"].as_bool().unwrap_or(false);
        let single_release = body["singlerelease"].as_bool().unwrap_or(false);
        let is_scroll = body["scroll"].as_bool().unwrap_or(false);
        let key_text = body["key"].as_str().unwrap_or("");
        let special_key = body["specialKey"].as_i64().unwrap_or(0);

        if single_click {
            self.pointer_button(BTN_LEFT, None);
        } else if double_click {
            self.pointer_button(BTN_LEFT, None);
            thread::sleep(Duration::from_millis(25));
            self.pointer_button(BTN_LEFT, None);
        } else if middle_click {
            self.pointer_button(BTN_MIDDLE, None);
        } else if right_click {
            self.pointer_button(BTN_RIGHT, None);
        } else if single_hold {
            self.pointer_button(BTN_LEFT, Some(true));
        } else if single_release {
            self.pointer_button(BTN_LEFT, Some(false));
        } else if is_scroll {
            self.scroll_pointer(dx, dy);
        } else if special_key > 0 || !key_text.is_empty() {
            let ctrl = body["ctrl"].as_bool().unwrap_or(false);
            let alt = body["alt"].as_bool().unwrap_or(false);
            let shift = body["shift"].as_bool().unwrap_or(false);
            let super_mod = body["super"].as_bool().unwrap_or(false);
            self.send_key_or_text(special_key, key_text, ctrl, alt, shift, super_mod);
        } else if dx != 0.0 || dy != 0.0 {
            self.move_pointer(dx, dy, sensitivity);
        }

        if body["sendAck"].as_bool().unwrap_or(false) {
            let mut echo = body.clone();
            if let Some(obj) = echo.as_object_mut() {
                obj.remove("sendAck");
                obj.insert("isAck".to_string(), Value::Bool(true));
            }
            Some(echo)
        } else {
            None
        }
    }

    /// `kdeconnect.presenter` paketini işler (jiroskop lazer imleci).
    pub fn handle_presenter_packet(&mut self, body: &Value, sensitivity: f32) {
        if body["stop"].as_bool().unwrap_or(false) {
            return;
        }
        let dx = body["dx"].as_f64().unwrap_or(0.0);
        let dy = body["dy"].as_f64().unwrap_or(0.0);
        if dx != 0.0 || dy != 0.0 {
            self.move_pointer(dx * 650.0, dy * 650.0, sensitivity);
        }
    }
}

/// CachyOS / Linux üzerinde `/dev/uinput` için oturum kullanıcısına yetki veren udev kuralını pkexec ile kurar.
pub fn install_uinput_permission_via_pkexec() -> bool {
    let user = std::env::var("USER").unwrap_or_default();
    let safe_user: String = user
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    let script = format!(
        "printf 'KERNEL==\"uinput\", SUBSYSTEM==\"misc\", MODE=\"0660\", GROUP=\"input\", TAG+=\"uaccess\", OPTIONS+=\"static_node=uinput\"\\n' > /etc/udev/rules.d/99-kdeconnect-cosmic-uinput.rules && modprobe uinput 2>/dev/null || true && udevadm control --reload-rules && udevadm trigger /dev/uinput && (setfacl -m u:{}:rw /dev/uinput 2>/dev/null || chmod 0666 /dev/uinput)",
        safe_user
    );
    Command::new("pkexec")
        .args(["sh", "-c", &script])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_special_and_ascii_keys_to_evdev() {
        assert_eq!(special_key_to_evdev(1), Some(KEY_BACKSPACE));
        assert_eq!(special_key_to_evdev(8), Some(KEY_PAGEUP));
        assert_eq!(special_key_to_evdev(9), Some(KEY_PAGEDOWN));
        assert_eq!(special_key_to_evdev(12), Some(KEY_ENTER));
        assert_eq!(special_key_to_evdev(32), Some(KEY_F12));
        assert_eq!(special_key_to_evdev(0), None);

        assert_eq!(ascii_to_evdev('a'), Some((KEY_A, false)));
        assert_eq!(ascii_to_evdev('A'), Some((KEY_A, true)));
        assert_eq!(ascii_to_evdev('?'), Some((KEY_SLASH, true)));
    }
}
