//! The virtual keyboard and pointer, through the kernel's uinput device. The
//! kernel removes them when this process ends, which releases their keys.
use crate::{
    inject::{
        Device, Event, Output, ABS_X, ABS_Y, BUTTONS, EV_ABS, EV_KEY, EV_REL, REL_HWHEEL,
        REL_HWHEEL_HI_RES, REL_WHEEL, REL_WHEEL_HI_RES, REL_X, REL_Y,
    },
    keys,
    pointer::ABSOLUTE_MAX,
};
use anyhow::{Context, Result};
use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    os::fd::AsRawFd,
    time::Duration,
};

const PATH: &str = "/dev/uinput";
const BUS_VIRTUAL: u16 = 6;
const SYN: Event = (0, 0, 0);
const BTN_TOUCH: u16 = 0x14a;

const TYPE: u32 = b'U' as u32;
const UI_DEV_CREATE: libc::Ioctl = libc::_IO(TYPE, 1);
const UI_DEV_SETUP: libc::Ioctl = libc::_IOW::<libc::uinput_setup>(TYPE, 3);
const UI_ABS_SETUP: libc::Ioctl = libc::_IOW::<libc::uinput_abs_setup>(TYPE, 4);
const UI_SET_EVBIT: libc::Ioctl = libc::_IOW::<libc::c_int>(TYPE, 100);
const UI_SET_KEYBIT: libc::Ioctl = libc::_IOW::<libc::c_int>(TYPE, 101);
const UI_SET_RELBIT: libc::Ioctl = libc::_IOW::<libc::c_int>(TYPE, 102);

fn open() -> io::Result<File> {
    OpenOptions::new().write(true).open(PATH)
}

/// Opens uinput, waiting out the moment a session switch leaves nobody with
/// access to it.
fn open_soon() -> Result<File> {
    let mut opened = open();
    for _ in 0..10 {
        match &opened {
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                std::thread::sleep(Duration::from_millis(100));
                opened = open();
            }
            _ => break,
        }
    }
    opened.with_context(|| format!("This user can't create input devices ({PATH})"))
}

fn check(result: libc::c_int) -> io::Result<()> {
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn declare(file: &File, request: libc::Ioctl, bit: u16) -> io::Result<()> {
    // SAFETY: the UI_SET_* requests take a plain integer.
    check(unsafe { libc::ioctl(file.as_raw_fd(), request, libc::c_int::from(bit)) })
}

/// Names and creates a device whose events are already declared.
fn create(file: &File, name: &str, product: u16) -> io::Result<()> {
    // SAFETY: both are plain C structs that outlive the calls they are passed to.
    unsafe {
        let mut setup: libc::uinput_setup = std::mem::zeroed();
        setup.id.bustype = BUS_VIRTUAL;
        setup.id.product = product;
        for (to, from) in setup.name.iter_mut().zip(name.bytes()) {
            *to = from as libc::c_char;
        }
        check(libc::ioctl(file.as_raw_fd(), UI_DEV_SETUP, &setup))?;
        check(libc::ioctl(file.as_raw_fd(), UI_DEV_CREATE))
    }
}

fn keyboard() -> Result<File> {
    let file = open_soon()?;
    declare(&file, UI_SET_EVBIT, EV_KEY)?;
    for key in keys::all() {
        declare(&file, UI_SET_KEYBIT, key)?;
    }
    create(&file, "extend.computer keyboard", 1)?;
    Ok(file)
}

fn pointer() -> Result<File> {
    let file = open_soon()?;
    for kind in [EV_KEY, EV_REL, EV_ABS] {
        declare(&file, UI_SET_EVBIT, kind)?;
    }
    for button in BUTTONS {
        declare(&file, UI_SET_KEYBIT, button)?;
    }
    // Never pressed: without it the kernel also offers a device with absolute
    // axes to games as a joystick.
    declare(&file, UI_SET_KEYBIT, BTN_TOUCH)?;
    for axis in [
        REL_X,
        REL_Y,
        REL_WHEEL,
        REL_WHEEL_HI_RES,
        REL_HWHEEL,
        REL_HWHEEL_HI_RES,
    ] {
        declare(&file, UI_SET_RELBIT, axis)?;
    }
    for code in [ABS_X, ABS_Y] {
        // SAFETY: a plain C struct that outlives the call. This request also
        // declares the axis.
        unsafe {
            let mut axis: libc::uinput_abs_setup = std::mem::zeroed();
            axis.code = code;
            axis.absinfo.maximum = ABSOLUTE_MAX;
            check(libc::ioctl(file.as_raw_fd(), UI_ABS_SETUP, &axis))?;
        }
    }
    create(&file, "extend.computer pointer", 2)?;
    Ok(file)
}

pub struct Devices {
    keyboard: File,
    pointer: File,
}

impl Devices {
    pub fn create() -> Result<Self> {
        Ok(Self {
            keyboard: keyboard().context("Could not create the virtual keyboard")?,
            pointer: pointer().context("Could not create the virtual pointer")?,
        })
    }
}

impl Output for Devices {
    fn send(&mut self, device: Device, events: &[Event]) -> Result<()> {
        let bytes = encode(events);
        match device {
            Device::Keyboard => &mut self.keyboard,
            Device::Pointer => &mut self.pointer,
        }
        .write_all(&bytes)
        .context("The virtual input device stopped working")
    }
}

/// The kernel's `input_event`s for one moment, ending in the report that
/// applies them.
fn encode(events: &[Event]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity((events.len() + 1) * size_of::<libc::input_event>());
    for &(kind, code, value) in events.iter().chain([&SYN]) {
        // SAFETY: a plain C struct without padding, read as bytes. The kernel
        // fills in the time.
        bytes.extend_from_slice(unsafe {
            let mut event: libc::input_event = std::mem::zeroed();
            event.type_ = kind;
            event.code = code;
            event.value = value;
            &*std::ptr::from_ref(&event).cast::<[u8; size_of::<libc::input_event>()]>()
        });
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_match_the_kernel_header() {
        assert_eq!(UI_DEV_CREATE as u32, 0x5501);
        assert_eq!(UI_DEV_SETUP as u32, 0x405c_5503);
        assert_eq!(UI_ABS_SETUP as u32, 0x401c_5504);
        assert_eq!(UI_SET_EVBIT as u32, 0x4004_5564);
        assert_eq!(UI_SET_KEYBIT as u32, 0x4004_5565);
        assert_eq!(UI_SET_RELBIT as u32, 0x4004_5566);
    }

    #[test]
    fn events_end_with_a_report() {
        let size = size_of::<libc::input_event>();
        let bytes = encode(&[(EV_REL, REL_Y, -2)]);
        assert_eq!(bytes.len(), 2 * size);
        assert_eq!(bytes[size - 8..size], [2, 0, 1, 0, 0xfe, 0xff, 0xff, 0xff]);
        assert!(bytes[size..].iter().all(|&byte| byte == 0));
    }
}
