//! Notices that this computer slept so long that a session cannot have survived.
use std::time::Duration;

/// The controlling device gives up after this much silence. A session goes on
/// after a shorter sleep.
const PATIENCE: Duration = Duration::from_secs(10);

pub(super) struct Suspend {
    asleep: Duration,
}

impl Suspend {
    pub fn new() -> Self {
        Self {
            asleep: time_asleep(),
        }
    }

    /// Whether this computer slept for long since the last call.
    pub fn was_long(&mut self) -> bool {
        self.grew(time_asleep())
    }

    fn grew(&mut self, asleep: Duration) -> bool {
        let before = std::mem::replace(&mut self.asleep, asleep);
        asleep.saturating_sub(before) >= PATIENCE
    }
}

/// The total since this computer started. Only one of the two clocks runs
/// while it sleeps.
fn time_asleep() -> Duration {
    let awake = clock(libc::CLOCK_MONOTONIC);
    clock(libc::CLOCK_BOOTTIME).saturating_sub(awake)
}

fn clock(id: libc::clockid_t) -> Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // Both clocks exist on every supported kernel, and the pointer is valid.
    unsafe { libc::clock_gettime(id, &mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_sleep_is_noticed_once() {
        let mut suspend = Suspend::new();
        assert!(!suspend.was_long());
        let asleep = suspend.asleep;
        assert!(suspend.grew(asleep + Duration::from_secs(20)));
        assert!(!suspend.grew(asleep + Duration::from_secs(20)));
        assert!(!suspend.grew(asleep + Duration::from_secs(25)));
        assert!(suspend.grew(asleep + Duration::from_secs(35)));
    }
}
