//! Getting a canvas onto the Linux framebuffer, without ioctl or libc.
//!
//! Geometry comes from sysfs (/sys/class/graphics/fb0/...) and frames are
//! written to /dev/fb0 with ordinary seek+write. On a 7" 800x480 panel a full
//! frame is 1.5 MB, which the Pi 3B pushes in a couple of milliseconds.

use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};

use crate::gfx::{parts, Canvas};

pub struct Framebuffer {
    file: File,
    pub w: usize,
    pub h: usize,
    bpp: usize,
    stride: usize,
    row: Vec<u8>,
    path: String,
}

fn sysfs(dev: &str, name: &str) -> Option<String> {
    let node = dev.trim_start_matches("/dev/");
    std::fs::read_to_string(format!("/sys/class/graphics/{node}/{name}"))
        .ok()
        .map(|s| s.trim().to_string())
}

impl Framebuffer {
    pub fn open(path: &str) -> Result<Framebuffer, String> {
        let size = sysfs(path, "virtual_size")
            .ok_or_else(|| format!("cannot read the size of {path} from sysfs — is there a framebuffer?"))?;
        let (ws, hs) = size
            .split_once(',')
            .ok_or_else(|| format!("unexpected virtual_size: {size}"))?;
        let w: usize = ws.trim().parse().map_err(|_| "bad width".to_string())?;
        let h: usize = hs.trim().parse().map_err(|_| "bad height".to_string())?;
        let bpp: usize = sysfs(path, "bits_per_pixel")
            .and_then(|s| s.parse().ok())
            .unwrap_or(32);
        let stride: usize = sysfs(path, "stride")
            .and_then(|s| s.parse().ok())
            .unwrap_or(w * bpp / 8);

        if bpp != 32 && bpp != 16 {
            return Err(format!("{path} is {bpp} bits per pixel; only 16 and 32 are handled"));
        }

        let file = OpenOptions::new()
            .write(true)
            .open(path)
            .map_err(|e| format!("cannot open {path}: {e}. Add yourself to the video group: sudo usermod -aG video $USER, then log out and back in"))?;

        Ok(Framebuffer { file, w, h, bpp, stride, row: vec![0u8; stride], path: path.to_string() })
    }

    pub fn describe(&self) -> String {
        format!("{} — {}x{}, {} bpp, stride {}", self.path, self.w, self.h, self.bpp, self.stride)
    }

    /// Draw the canvas at the top-left of the screen.
    pub fn present(&mut self, c: &Canvas) -> std::io::Result<()> {
        let rows = c.h.min(self.h);
        let cols = c.w.min(self.w);
        self.file.seek(SeekFrom::Start(0))?;
        for y in 0..rows {
            let src = &c.px[y * c.w..y * c.w + cols];
            match self.bpp {
                32 => {
                    for (x, p) in src.iter().enumerate() {
                        let (r, g, b) = parts(*p);
                        let o = x * 4;
                        self.row[o] = b as u8;
                        self.row[o + 1] = g as u8;
                        self.row[o + 2] = r as u8;
                        self.row[o + 3] = 0xff;
                    }
                }
                _ => {
                    for (x, p) in src.iter().enumerate() {
                        let (r, g, b) = parts(*p);
                        let v = (((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3)) as u16;
                        let o = x * 2;
                        self.row[o] = (v & 0xff) as u8;
                        self.row[o + 1] = (v >> 8) as u8;
                    }
                }
            }
            self.file.seek(SeekFrom::Start((y * self.stride) as u64))?;
            self.file.write_all(&self.row[..cols * self.bpp / 8])?;
        }
        Ok(())
    }
}

/// Hide the blinking console cursor, so it does not sit on top of the dashboard.
pub fn hide_console_cursor() {
    let _ = std::fs::write("/sys/class/graphics/fbcon/cursor_blink", "0");
    if let Ok(mut tty) = OpenOptions::new().write(true).open("/dev/tty0") {
        let _ = tty.write_all(b"\x1b[?25l");
    }
    print!("\x1b[?25l");
    let _ = std::io::stdout().flush();
}

pub fn show_console_cursor() {
    if let Ok(mut tty) = OpenOptions::new().write(true).open("/dev/tty0") {
        let _ = tty.write_all(b"\x1b[?25h");
    }
    print!("\x1b[?25h");
    let _ = std::io::stdout().flush();
}

/// True when a desktop session owns the screen, in which case writes to the
/// framebuffer are painted over and the dashboard looks like it never started.
pub fn desktop_is_running() -> bool {
    if std::env::var("DISPLAY").is_ok() || std::env::var("WAYLAND_DISPLAY").is_ok() {
        return true;
    }
    std::fs::read_dir("/tmp/.X11-unix")
        .map(|mut d| d.next().is_some())
        .unwrap_or(false)
}

/* ---------- keeping the console quiet ---------- */

const KDSETMODE: u64 = 0x4B3A;
const KD_TEXT: u64 = 0;
const KD_GRAPHICS: u64 = 1;

/// Raw ioctl. The alternative is a C dependency for one call.
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64", target_arch = "arm"))]
pub(crate) unsafe fn ioctl(fd: i32, request: u64, arg: u64) -> i64 {
    let ret: i64;
    #[cfg(target_arch = "x86_64")]
    core::arch::asm!(
        "syscall",
        inlateout("rax") 16i64 => ret,
        in("rdi") fd as i64,
        in("rsi") request,
        in("rdx") arg,
        lateout("rcx") _,
        lateout("r11") _,
        options(nostack)
    );
    #[cfg(target_arch = "aarch64")]
    core::arch::asm!(
        "svc 0",
        in("x8") 29i64,
        inlateout("x0") fd as i64 => ret,
        in("x1") request,
        in("x2") arg,
        options(nostack)
    );
    #[cfg(target_arch = "arm")]
    core::arch::asm!(
        "svc 0",
        in("r7") 54i64,
        inlateout("r0") fd as i64 => ret,
        in("r1") request,
        in("r2") arg,
        options(nostack)
    );
    ret
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64", target_arch = "arm")))]
pub(crate) unsafe fn ioctl(_fd: i32, _request: u64, _arg: u64) -> i64 {
    -1
}

/// Puts the console into graphics mode, which stops it drawing its cursor and
/// kernel messages over the dashboard. Text mode comes back when this is
/// dropped — and switching away and back with Ctrl+Alt+F3, Ctrl+Alt+F2 also
/// restores it, which is the escape hatch if this process is killed outright.
pub struct ConsoleGraphics {
    file: Option<File>,
}

impl ConsoleGraphics {
    pub fn enter() -> ConsoleGraphics {
        use std::os::fd::AsRawFd;
        for path in ["/dev/tty", "/dev/tty0"] {
            let Ok(f) = OpenOptions::new().read(true).write(true).open(path) else { continue };
            let ok = unsafe { ioctl(f.as_raw_fd(), KDSETMODE, KD_GRAPHICS) } == 0;
            if ok {
                return ConsoleGraphics { file: Some(f) };
            }
        }
        eprintln!("note: could not put the console in graphics mode — the text cursor may blink through.");
        eprintln!("      run tools/meshcue-display.sh, which also quietens kernel messages.");
        ConsoleGraphics { file: None }
    }
}

impl Drop for ConsoleGraphics {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        if let Some(f) = &self.file {
            unsafe { ioctl(f.as_raw_fd(), KDSETMODE, KD_TEXT) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_raw_ioctl_reaches_the_kernel() {
        // fd -1 is invalid, so a working syscall path returns -EBADF (-9)
        let r = unsafe { ioctl(-1, KDSETMODE, KD_TEXT) };
        assert_eq!(r, -9, "ioctl syscall did not behave as expected (got {r})");
    }
}

/* ---------- which console is in front ---------- */

/// The console this process is attached to, e.g. "tty2". None over SSH.
pub fn my_console() -> Option<String> {
    let link = std::fs::read_link("/proc/self/fd/0").ok()?;
    let name = link.file_name()?.to_str()?.to_string();
    if name.starts_with("tty") && name[3..].chars().all(|c| c.is_ascii_digit()) && name.len() > 3 {
        Some(name)
    } else {
        None
    }
}

/// The console currently shown on the screen, e.g. "tty7" while the desktop is up.
pub fn active_console() -> Option<String> {
    std::fs::read_to_string("/sys/class/tty/tty0/active")
        .ok()
        .map(|s| s.trim().to_string())
}

/// Tracks whether our console is the one on screen, so the dashboard can stop
/// drawing when the user switches away — otherwise it paints over whatever
/// they switched to and the switch looks like it did nothing.
pub struct VtWatch {
    mine: Option<String>,
}

impl VtWatch {
    pub fn new() -> VtWatch {
        let mine = my_console();
        match &mine {
            Some(t) => println!("running on /dev/{t}; the dashboard pauses when you switch away"),
            None => println!("not attached to a console (ssh?) — drawing to the framebuffer regardless"),
        }
        VtWatch { mine }
    }

    pub fn is_visible(&self) -> bool {
        match (&self.mine, active_console()) {
            (Some(mine), Some(active)) => *mine == active,
            _ => true, // can't tell: keep drawing
        }
    }
}
