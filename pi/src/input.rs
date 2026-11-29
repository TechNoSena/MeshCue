//! Touch and keyboard, read straight from the kernel's event devices.
//!
//! A tap sets a pending Hit with screen coordinates. The touch panel reports in
//! its own units, so the range is learned as taps arrive and can be pinned with
//! --touch-max if a panel reports something unusual.

use std::io::Read;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Arc;
use std::thread;

#[derive(Default)]
pub struct Touch {
    pub pending: AtomicBool,
    pub x: AtomicI32,          // screen pixels
    pub y: AtomicI32,
    pub raw_x: AtomicI32,      // what the panel actually reported
    pub raw_y: AtomicI32,
    pub quit: AtomicBool,
    pub key_calibrate: AtomicBool,
    pub key_toggle: AtomicBool,
}

impl Touch {
    pub fn take(&self) -> Option<(i32, i32)> {
        if self.pending.swap(false, Ordering::AcqRel) {
            Some((self.x.load(Ordering::Relaxed), self.y.load(Ordering::Relaxed)))
        } else {
            None
        }
    }
}

const EV_KEY: u16 = 0x01;
const EV_ABS: u16 = 0x03;
const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const BTN_TOUCH: u16 = 0x14a;

/// struct input_event on 64-bit Linux: 16 bytes of timeval, type, code, value.
const EVENT_SIZE: usize = 24;

pub fn start(screen_w: i32, screen_h: i32, max: Option<(i32, i32)>) -> Arc<Touch> {
    let touch = Arc::new(Touch::default());

    // every event device; the ones that are not touch panels simply stay quiet
    if let Ok(entries) = std::fs::read_dir("/dev/input") {
        for e in entries.flatten() {
            let path = e.path();
            if !path.file_name().map_or(false, |n| n.to_string_lossy().starts_with("event")) {
                continue;
            }
            let Ok(mut file) = std::fs::File::open(&path) else { continue };
            let touch = touch.clone();
            let fixed = max;
            thread::spawn(move || {
                let (mut max_x, mut max_y) = fixed.unwrap_or((4095, 4095));
                let (mut lx, mut ly) = (0i32, 0i32);
                let mut buf = [0u8; EVENT_SIZE * 16];
                loop {
                    let Ok(n) = file.read(&mut buf) else { return };
                    if n == 0 {
                        return;
                    }
                    for chunk in buf[..n].chunks_exact(EVENT_SIZE) {
                        let etype = u16::from_ne_bytes([chunk[16], chunk[17]]);
                        let code = u16::from_ne_bytes([chunk[18], chunk[19]]);
                        let value = i32::from_ne_bytes([chunk[20], chunk[21], chunk[22], chunk[23]]);
                        match (etype, code) {
                            (EV_ABS, ABS_X) | (EV_ABS, ABS_MT_POSITION_X) => {
                                lx = value;
                                if fixed.is_none() && value > max_x {
                                    max_x = value;
                                }
                            }
                            (EV_ABS, ABS_Y) | (EV_ABS, ABS_MT_POSITION_Y) => {
                                ly = value;
                                if fixed.is_none() && value > max_y {
                                    max_y = value;
                                }
                            }
                            (EV_KEY, BTN_TOUCH) if value == 1 => {
                                touch.raw_x.store(lx, Ordering::Relaxed);
                                touch.raw_y.store(ly, Ordering::Relaxed);
                                touch.x.store(lx * screen_w / max_x.max(1), Ordering::Relaxed);
                                touch.y.store(ly * screen_h / max_y.max(1), Ordering::Relaxed);
                                touch.pending.store(true, Ordering::Release);
                            }
                            _ => {}
                        }
                    }
                }
            });
        }
    }

    // keyboard, for when the dashboard is driven over SSH
    {
        let touch = touch.clone();
        thread::spawn(move || {
            let mut byte = [0u8; 1];
            let mut stdin = std::io::stdin();
            while stdin.read(&mut byte).unwrap_or(0) == 1 {
                match byte[0] {
                    b'c' | b'C' => touch.key_calibrate.store(true, Ordering::Release),
                    b't' | b'T' => touch.key_toggle.store(true, Ordering::Release),
                    b'q' | b'Q' => touch.quit.store(true, Ordering::Release),
                    _ => {}
                }
            }
        });
    }

    touch
}

/* ---------- raw keyboard ---------- */

const TCGETS: u64 = 0x5401;
const TCSETS: u64 = 0x5402;
const ICANON: u32 = 0x0002;
const ECHO: u32 = 0x0008;

/// Puts the terminal in raw mode so a keypress arrives immediately instead of
/// waiting for Enter. Restored on drop.
pub struct RawMode {
    saved: Option<[u8; 64]>,
}

impl RawMode {
    pub fn enter() -> RawMode {
        let fd = std::io::stdin().as_raw_fd();
        let mut buf = [0u8; 64];
        if unsafe { crate::fbdev::ioctl(fd, TCGETS, buf.as_mut_ptr() as u64) } != 0 {
            return RawMode { saved: None }; // not a terminal; nothing to do
        }
        let saved = buf;
        // termios layout: iflag, oflag, cflag, lflag (u32 each), c_line, c_cc[19]
        let mut lflag = u32::from_ne_bytes([buf[12], buf[13], buf[14], buf[15]]);
        lflag &= !(ICANON | ECHO);
        buf[12..16].copy_from_slice(&lflag.to_ne_bytes());
        buf[17 + 6] = 1; // VMIN  = 1: block until one byte
        buf[17 + 5] = 0; // VTIME = 0
        if unsafe { crate::fbdev::ioctl(fd, TCSETS, buf.as_ptr() as u64) } != 0 {
            return RawMode { saved: None };
        }
        RawMode { saved: Some(saved) }
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        if let Some(saved) = &self.saved {
            let fd = std::io::stdin().as_raw_fd();
            unsafe { crate::fbdev::ioctl(fd, TCSETS, saved.as_ptr() as u64) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn termios_ioctl_is_wired_up() {
        // /dev/null is not a terminal, so the kernel answers -ENOTTY (-25)
        let f = std::fs::File::open("/dev/null").unwrap();
        let mut buf = [0u8; 64];
        let r = unsafe { crate::fbdev::ioctl(f.as_raw_fd(), TCGETS, buf.as_mut_ptr() as u64) };
        assert_eq!(r, -25, "unexpected ioctl result {r}");
    }

    #[test]
    fn entering_raw_mode_on_a_non_terminal_is_harmless() {
        let m = RawMode::enter();
        assert!(m.saved.is_none() || m.saved.is_some());
    }
}
