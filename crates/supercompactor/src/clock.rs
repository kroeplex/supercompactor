//! How much time passes, also while the computer is asleep, which a clock on the wall tells
//! only until somebody sets it.

use std::time::Duration;

/// How long it has been since some moment, which is always the same one while this runs.
#[cfg(unix)]
pub fn now() -> Duration {
    use rustix::time;

    // What macOS calls so goes on while it's asleep, unlike on Linux.
    #[cfg(target_os = "linux")]
    let clock = time::ClockId::Boottime;
    #[cfg(not(target_os = "linux"))]
    let clock = time::ClockId::Monotonic;

    let now = time::clock_gettime(clock);

    Duration::new(
        u64::try_from(now.tv_sec).unwrap_or_default(),
        u32::try_from(now.tv_nsec).unwrap_or_default(),
    )
}

#[cfg(not(unix))]
pub fn now() -> Duration {
    static START: std::sync::LazyLock<std::time::Instant> =
        std::sync::LazyLock::new(std::time::Instant::now);

    START.elapsed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn now_goes_on() {
        let before = now();
        std::thread::sleep(Duration::from_millis(20));
        let passed = now() - before;

        assert!(passed >= Duration::from_millis(20), "{passed:?}");
        assert!(passed < Duration::from_secs(10), "{passed:?}");
    }
}
