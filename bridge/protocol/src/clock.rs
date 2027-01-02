//! The clock both sides count by: it only goes forward, and goes on while the machine sleeps.
//! Nobody's wall clock has to be right for a command to be too late.

/// Milliseconds since some moment that stays the same for as long as the machine is on.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn now() -> i64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    t.tv_sec * 1000 + t.tv_nsec / 1_000_000
}

/// Windows' own counter (behind `Instant`) goes on while it sleeps.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
pub fn now() -> i64 {
    use std::sync::LazyLock;
    use std::time::Instant;
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    i64::try_from(START.elapsed().as_millis()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    #[test]
    fn it_goes_forward() {
        let before = super::now();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let passed = super::now() - before;
        assert!((15..5000).contains(&passed), "{passed}");
    }
}
