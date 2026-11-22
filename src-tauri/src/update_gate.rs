//! Hardening for the window footer's two update commands (Auditor minor 1 on 1.0.11): a script on ANY page of the app host cannot force an install and restart cold.
//! One check per minute, and an install only within two minutes of a check that returned "ready", once. std-only, tested with plain `rustc --test src/update_gate.rs`.

pub const CHECK_GAP_SECS: u64 = 60;
pub const READY_WINDOW_SECS: u64 = 120;

/// `last_check` = when the last footer check STARTED (0 = never). A new one is allowed after the gap.
pub fn may_check(last_check: u64, now: u64) -> bool {
    last_check == 0 || now.saturating_sub(last_check) >= CHECK_GAP_SECS
}

/// `ready_at` = when a footer check last returned "ready" (0 = none, or already used). An install is allowed only inside the window after it.
pub fn may_install(ready_at: u64, now: u64) -> bool {
    ready_at != 0 && now >= ready_at && now - ready_at <= READY_WINDOW_SECS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_check_a_minute() {
        assert!(may_check(0, 1000), "never checked");
        assert!(!may_check(1000, 1000));
        assert!(!may_check(1000, 1059));
        assert!(may_check(1000, 1060), "exactly a minute later");
        assert!(may_check(1000, 5000));
    }

    #[test]
    fn an_install_needs_a_recent_ready_check() {
        assert!(!may_install(0, 1000), "no check returned ready, or it was already used");
        assert!(!may_install(0, 50), "nothing is ready at time 0 either, even right after start");
        assert!(may_install(1000, 1000));
        assert!(may_install(1000, 1120), "exactly two minutes");
        assert!(!may_install(1000, 1121), "too late");
        assert!(!may_install(2000, 1000), "a clock that went backwards never allows it");
    }
}
