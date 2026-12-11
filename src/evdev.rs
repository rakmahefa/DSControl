use std::ffi::{c_int, c_ulong};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const O_NONBLOCK_LINUX: i32 = 0o4000;

const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_ABS: u16 = 0x03;

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_Z: u16 = 0x02;
const ABS_RX: u16 = 0x03;
const ABS_RY: u16 = 0x04;
const ABS_RZ: u16 = 0x05;
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT0Y: u16 = 0x11;

const STICK_CENTER: i32 = 128;
pub const POLLIN: i16 = 0x0001;
pub const POLLERR: i16 = 0x0008;
pub const POLLHUP: i16 = 0x0010;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PollFd {
    pub fd: c_int,
    pub events: i16,
    pub revents: i16,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InputEvent {
    pub tv_sec: i64,
    pub tv_usec: i64,
    pub type_: u16,
    pub code: u16,
    pub value: i32,
}

unsafe extern "C" {
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
}

/// Polls a slice of file descriptors; returns `Ok(ready_count)` or `Err` on fatal error.
pub fn poll_fds(fds: &mut [PollFd], timeout_ms: i32) -> io::Result<usize> {
    loop {
        let rc = unsafe { poll(fds.as_mut_ptr(), fds.len() as c_ulong, timeout_ms) };
        if rc >= 0 {
            return Ok(rc as usize);
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return Err(err);
    }
}

/// Determines whether a single evdev event represents intentional user input outside deadzones.
pub fn is_active_event(ev: &InputEvent, stick_deadzone: i32, trigger_deadzone: i32) -> bool {
    match ev.type_ {
        EV_KEY => true,
        EV_ABS => match ev.code {
            ABS_X | ABS_Y | ABS_RX | ABS_RY => (ev.value - STICK_CENTER).abs() > stick_deadzone,
            ABS_Z | ABS_RZ => ev.value > trigger_deadzone,
            ABS_HAT0X | ABS_HAT0Y => true,
            _ => false,
        },
        EV_SYN => false,
        _ => false,
    }
}

/// Read-only, non-grabbing evdev event reader (adds zero input latency).
pub struct EvdevReader {
    file: File,
}

impl EvdevReader {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(O_NONBLOCK_LINUX)
            .open(path)?;
        Ok(Self { file })
    }

    pub fn raw_fd(&self) -> RawFd {
        self.file.as_raw_fd()
    }

    /// Drains all currently queued `InputEvent` records and reports whether any crossed deadzones.
    pub fn drain_activity(
        &mut self,
        stick_deadzone: i32,
        trigger_deadzone: i32,
    ) -> io::Result<bool> {
        const EVENT_SIZE: usize = std::mem::size_of::<InputEvent>();
        let mut buf = [0u8; EVENT_SIZE * 64];
        let mut saw_activity = false;

        loop {
            match self.file.read(&mut buf) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "evdev device closed",
                    ));
                }
                Ok(n) => {
                    let count = n / EVENT_SIZE;
                    for i in 0..count {
                        let offset = i * EVENT_SIZE;
                        let ev = unsafe {
                            std::ptr::read_unaligned(buf.as_ptr().add(offset) as *const InputEvent)
                        };
                        if is_active_event(&ev, stick_deadzone, trigger_deadzone) {
                            saw_activity = true;
                        }
                    }
                    if n < buf.len() {
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }

        Ok(saw_activity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn abs_ev(code: u16, value: i32) -> InputEvent {
        InputEvent {
            tv_sec: 0,
            tv_usec: 0,
            type_: EV_ABS,
            code,
            value,
        }
    }

    #[test]
    fn filters_stick_drift_inside_deadzone() {
        assert!(!is_active_event(&abs_ev(ABS_X, 128), 14, 8));
        assert!(!is_active_event(&abs_ev(ABS_Y, 140), 14, 8));
        assert!(!is_active_event(&abs_ev(ABS_RX, 116), 14, 8));
        assert!(is_active_event(&abs_ev(ABS_X, 145), 14, 8));
        assert!(is_active_event(&abs_ev(ABS_RY, 100), 14, 8));
    }

    #[test]
    fn filters_trigger_noise_and_keeps_buttons() {
        assert!(!is_active_event(&abs_ev(ABS_Z, 5), 14, 8));
        assert!(is_active_event(&abs_ev(ABS_RZ, 12), 14, 8));
        assert!(is_active_event(&abs_ev(ABS_HAT0X, -1), 14, 8));
        let key = InputEvent {
            tv_sec: 0,
            tv_usec: 0,
            type_: EV_KEY,
            code: 304,
            value: 1,
        };
        assert!(is_active_event(&key, 14, 8));
    }
}
