//! Wi-Fi and Ethernet classification from the interface owning an address.
use crate::link::Link;
use std::{ffi::CStr, fs, net::IpAddr, path::Path, ptr};

pub(crate) fn classify_link(address: IpAddr) -> Option<Link> {
    interface_link(Path::new("/sys"), &interface_name(address)?)
}

/// The name (wlan0, enp3s0…) of the interface that owns this address.
fn interface_name(address: IpAddr) -> Option<String> {
    let mut list = ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return None;
    }
    let mut found = None;
    let mut entry = list;
    // Every entry, address and name lives until freeifaddrs.
    while let Some(current) = unsafe { entry.as_ref() } {
        entry = current.ifa_next;
        if ip(current.ifa_addr) == Some(address) {
            found = unsafe { CStr::from_ptr(current.ifa_name) }
                .to_str()
                .ok()
                // An IPv4 address can carry an alias label, as in "eth0:1".
                .and_then(|name| name.split(':').next())
                .map(String::from);
            break;
        }
    }
    unsafe { libc::freeifaddrs(list) };
    found
}

fn ip(address: *const libc::sockaddr) -> Option<IpAddr> {
    // Each sockaddr is stored with the full size of its address family.
    match unsafe { address.as_ref() }?.sa_family.into() {
        libc::AF_INET => {
            let v4 = unsafe { &*address.cast::<libc::sockaddr_in>() };
            Some(IpAddr::from(v4.sin_addr.s_addr.to_ne_bytes()))
        }
        libc::AF_INET6 => {
            let v6 = unsafe { &*address.cast::<libc::sockaddr_in6>() };
            Some(IpAddr::from(v6.sin6_addr.s6_addr))
        }
        _ => None,
    }
}

fn interface_link(sysfs: &Path, name: &str) -> Option<Link> {
    const ARPHRD_ETHER: &str = "1";
    let interface = sysfs.join("class/net").join(name);
    if ["wireless", "phy80211"]
        .iter()
        .any(|entry| interface.join(entry).exists())
    {
        return Some(Link::Wifi);
    }
    let hardware_type = fs::read_to_string(interface.join("type")).ok()?;
    // Bridges, tunnels and other virtual interfaces have no device behind them.
    let wired = hardware_type.trim() == ARPHRD_ETHER
        && interface.join("device").exists()
        && !emulates_ethernet(&interface);
    Some(if wired { Link::Ethernet } else { Link::Other })
}

/// Bluetooth PAN, USB gadget and mobile broadband interfaces also report the
/// Ethernet type and a device; the kernel names their kind in DEVTYPE.
fn emulates_ethernet(interface: &Path) -> bool {
    fs::read_to_string(interface.join("uevent")).is_ok_and(|uevent| {
        uevent
            .lines()
            .filter_map(|line| line.strip_prefix("DEVTYPE="))
            .any(|kind| ["bluetooth", "gadget", "wwan"].contains(&kind))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sysfs with one interface, as the kernel lays it out.
    fn link(hardware_type: &str, entries: &[&str], uevent: &str) -> Option<Link> {
        let root = tempfile::tempdir().unwrap();
        let interface = root.path().join("class/net/net0");
        fs::create_dir_all(&interface).unwrap();
        fs::write(interface.join("type"), format!("{hardware_type}\n")).unwrap();
        fs::write(interface.join("uevent"), uevent).unwrap();
        let device = root.path().join("devices/net0");
        fs::create_dir_all(&device).unwrap();
        for entry in entries {
            std::os::unix::fs::symlink(&device, interface.join(entry)).unwrap();
        }
        interface_link(root.path(), "net0")
    }

    #[test]
    fn wifi_reports_the_ethernet_type_too() {
        let uevent = "DEVTYPE=wlan\nINTERFACE=net0\n";
        for entry in ["wireless", "phy80211"] {
            assert_eq!(link("1", &["device", entry], uevent), Some(Link::Wifi));
        }
    }

    #[test]
    fn only_a_hardware_ethernet_interface_is_a_cable() {
        let plain = "INTERFACE=net0\nIFINDEX=2\n";
        assert_eq!(link("1", &["device"], plain), Some(Link::Ethernet));
        // Switch ports of a router are cables with a device type.
        let port = "DEVTYPE=dsa\nINTERFACE=net0\n";
        assert_eq!(link("1", &["device"], port), Some(Link::Ethernet));
        // A bridge, and a tunnel without a hardware address.
        assert_eq!(link("1", &[], plain), Some(Link::Other));
        assert_eq!(link("65534", &[], plain), Some(Link::Other));
        for kind in ["bluetooth", "gadget", "wwan"] {
            let uevent = format!("DEVTYPE={kind}\nINTERFACE=net0\n");
            assert_eq!(link("1", &["device"], &uevent), Some(Link::Other));
        }
    }

    #[test]
    fn an_interface_missing_from_sysfs_is_unknown() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(interface_link(root.path(), "net0"), None);
    }

    #[test]
    fn classifies_the_default_route_interface() {
        // Connecting a UDP socket only selects a route; nothing is sent.
        let socket = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        if socket.connect("192.0.2.1:9").is_err() {
            return;
        }
        let local = socket.local_addr().unwrap().ip();
        eprintln!("default route {local}: {:?}", classify_link(local));
        assert!(classify_link(local).is_some());
    }

    #[test]
    fn loopback_is_neither_wifi_nor_ethernet() {
        let loopback = "127.0.0.1".parse().unwrap();
        assert_eq!(interface_name(loopback).as_deref(), Some("lo"));
        assert_eq!(classify_link(loopback), Some(Link::Other));
    }
}
