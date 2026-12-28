//! Hardware kind from the firmware's chassis type, or else a system battery.
use crate::device_info::DeviceKind;
use std::{fs, path::Path};

pub(crate) fn device_kind() -> Option<DeviceKind> {
    kind(Path::new("/sys"))
}

fn kind(sysfs: &Path) -> Option<DeviceKind> {
    fs::read_to_string(sysfs.join("class/dmi/id/chassis_type"))
        .ok()
        .and_then(|chassis| chassis_kind(chassis.trim().parse().ok()?))
        .or_else(|| has_system_battery(sysfs).then_some(DeviceKind::Laptop))
}

/// Chassis types from the SMBIOS specification, section 7.4.1.
fn chassis_kind(chassis: u8) -> Option<DeviceKind> {
    match chassis {
        // Desktop, low profile, pizza box, mini tower, tower, all in one,
        // space-saving, lunch box, mini PC, stick PC.
        3..=7 | 13 | 15 | 16 | 35 | 36 => Some(DeviceKind::Desktop),
        // Portable, laptop, notebook, sub notebook, convertible, detachable.
        8..=10 | 14 | 31 | 32 => Some(DeviceKind::Laptop),
        // Hand held, tablet.
        11 | 30 => Some(DeviceKind::Tablet),
        _ => None,
    }
}

fn has_system_battery(sysfs: &Path) -> bool {
    let Ok(supplies) = fs::read_dir(sysfs.join("class/power_supply")) else {
        return false;
    };
    supplies.flatten().any(|supply| {
        let is = |attribute, value| {
            fs::read_to_string(supply.path().join(attribute)).is_ok_and(|v| v.trim() == value)
        };
        // Wireless mice and controllers report their battery with Device scope.
        is("type", "Battery") && !is("scope", "Device")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sysfs(files: &[(&str, &str)]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for (path, content) in files {
            let path = root.path().join("class").join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, format!("{content}\n")).unwrap();
        }
        root
    }

    #[test]
    fn chassis_type_decides_before_the_battery() {
        let battery = ("power_supply/BAT0/type", "Battery");
        for (chassis, expected) in [
            ("3", Some(DeviceKind::Desktop)),
            ("35", Some(DeviceKind::Desktop)),
            ("8", Some(DeviceKind::Laptop)),
            ("31", Some(DeviceKind::Laptop)),
            ("30", Some(DeviceKind::Tablet)),
            // Unknown and unreadable types fall back to the battery.
            ("2", Some(DeviceKind::Laptop)),
            ("", Some(DeviceKind::Laptop)),
        ] {
            let root = sysfs(&[("dmi/id/chassis_type", chassis), battery]);
            assert_eq!(kind(root.path()), expected, "chassis {chassis:?}");
        }
    }

    #[test]
    fn only_a_system_battery_means_laptop() {
        let mains = ("power_supply/AC/type", "Mains");
        let mouse = [
            ("power_supply/hidpp_battery_0/type", "Battery"),
            ("power_supply/hidpp_battery_0/scope", "Device"),
        ];
        assert_eq!(kind(sysfs(&[]).path()), None);
        assert_eq!(kind(sysfs(&[mains, mouse[0], mouse[1]]).path()), None);
        let system = [
            ("power_supply/BAT0/type", "Battery"),
            ("power_supply/BAT0/scope", "System"),
        ];
        assert_eq!(kind(sysfs(&system).path()), Some(DeviceKind::Laptop));
    }
}
