//! The screen size to report: the sender scales pointer speed with it and
//! matches it to its own screen's edge.
use std::path::Path;

/// A screen's width and height in pixels.
pub type Size = (u32, u32);

const FALLBACK: Size = (1920, 1080);
/// A bigger screen counts in points of several pixels, or crossing it at the
/// sender's pointer speed would take too long.
const POINTS_HIGH: f64 = 1080.0;
/// The engine accepts no smaller side.
const SMALLEST: u32 = 16;

/// The size in logical points, from the X root window if there is one, else
/// from the panel itself.
pub fn ready_size(root: Option<Size>, panel: impl FnOnce() -> Option<Size>) -> (f64, f64) {
    let usable = |&(width, height): &Size| width.min(height) >= SMALLEST;
    let (width, height) = root
        .filter(usable)
        .or_else(|| panel().filter(usable))
        .unwrap_or(FALLBACK);
    let (width, height) = (f64::from(width), f64::from(height));
    let scale = (width.min(height) / POINTS_HIGH).round().max(1.0);
    (width / scale, height / scale)
}

/// The first screen that is connected and on, from the kernel's list.
pub fn connected_panel() -> Option<Size> {
    first_panel(Path::new("/sys/class/drm"))
}

fn first_panel(drm: &Path) -> Option<Size> {
    let mut connectors: Vec<_> = std::fs::read_dir(drm)
        .ok()?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .collect();
    connectors.sort();
    connectors.iter().find_map(|connector| {
        let read = |name| std::fs::read_to_string(connector.join(name)).ok();
        if read("status")?.trim() != "connected" || read("enabled")?.trim() != "enabled" {
            return None;
        }
        let (width, height) = mode(read("modes")?.lines().next()?)?;
        // Handhelds use portrait panels on their side.
        let name = connector.file_name()?.to_string_lossy();
        let internal = ["-eDP-", "-DSI-", "-LVDS-"]
            .iter()
            .any(|kind| name.contains(kind));
        Some(if internal && height > width {
            (height, width)
        } else {
            (width, height)
        })
    })
}

/// A mode name as the kernel writes it, `1920x1080` or `1920x1080i`.
fn mode(name: &str) -> Option<Size> {
    let (width, height) = name.trim().split_once('x')?;
    let height = height.trim_end_matches('i');
    Some((width.parse().ok()?, height.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_size_prefers_the_root_and_shrinks_large_screens() {
        let none = || None;
        for (root, expected) in [
            ((1280, 800), (1280.0, 800.0)),
            ((1920, 1080), (1920.0, 1080.0)),
            ((2560, 1440), (2560.0, 1440.0)),
            ((3840, 2160), (1920.0, 1080.0)),
            ((2160, 3840), (1080.0, 1920.0)),
            ((7680, 4320), (1920.0, 1080.0)),
        ] {
            assert_eq!(ready_size(Some(root), none), expected);
            assert_eq!(ready_size(None, || Some(root)), expected);
        }
        assert_eq!(
            ready_size(Some((1280, 800)), || panic!("not needed")),
            (1280.0, 800.0)
        );
        assert_eq!(ready_size(Some((1, 1)), none), (1920.0, 1080.0));
        assert_eq!(ready_size(None, none), (1920.0, 1080.0));
    }

    #[test]
    fn panels_must_be_on_and_portrait_internal_ones_turn() {
        let drm = std::env::temp_dir().join(format!("extend-drm-{}", std::process::id()));
        let connector = |name: &str, status: &str, enabled: &str, modes: &str| {
            let path = drm.join(name);
            std::fs::create_dir_all(&path).unwrap();
            for (file, value) in [("status", status), ("enabled", enabled), ("modes", modes)] {
                std::fs::write(path.join(file), format!("{value}\n")).unwrap();
            }
        };
        assert_eq!(first_panel(&drm), None);
        std::fs::create_dir_all(drm.join("card0")).unwrap();
        connector("card0-Writeback-1", "unknown", "disabled", "");
        connector("card0-DP-1", "disconnected", "disabled", "");
        connector("card0-eDP-1", "connected", "enabled", "800x1280");
        assert_eq!(first_panel(&drm), Some((1280, 800)));
        // Docked, with the panel off.
        connector("card0-eDP-1", "connected", "disabled", "800x1280");
        connector("card0-DP-1", "connected", "enabled", "1080x1920i\n1280x720");
        assert_eq!(first_panel(&drm), Some((1080, 1920)));
        std::fs::remove_dir_all(&drm).unwrap();
    }
}
