//! One pop-up per new message (1.0.12, EVO-BUG-20541, docs/specs/desktop/MESSENGER_PER_MESSAGE_NOTIFY_SPEC.md in EIQ). std-only, tested with plain `rustc --test src/notify.rs`.
//!
//! The words are FIXED: a pop-up never carries a name, a channel or any text of the message (privacy, the same rule as the unread count). A page can only choose between four kinds of words, and a burst is capped:
//! at most 5 pop-ups in any 10 seconds AND at most 30 in any 10 minutes (1.0.13, Auditor minor 1 on 1.0.12: a script on the app host cannot keep popping 30 a minute); the rest are counted and announced as one line when the next window opens.

use std::sync::Mutex;

pub const MAX_PER_WINDOW: u32 = 5;
pub const WINDOW_MS: u64 = 10_000;
/// The second, longer cap.
pub const MAX_PER_LONG: u32 = 30;
pub const LONG_WINDOW_MS: u64 = 600_000;

/// Only `dm` and `thread` are kinds of their own; anything else the page sends is a plain channel message.
pub fn kind_of(kind: &str) -> &'static str {
    match kind {
        "dm" => "dm",
        "thread" => "thread",
        _ => "channel",
    }
}

/// The words of one pop-up. A mention wins over the kind.
pub fn words(kind: &str, mention: bool) -> &'static str {
    if mention {
        return "You were mentioned";
    }
    match kind_of(kind) {
        "dm" => "New direct message",
        "thread" => "New reply",
        _ => "New message",
    }
}

/// The line for the pop-ups held back by the cap.
pub fn summary(held_back: u32) -> String {
    if held_back == 1 { "1 more new message".to_string() } else { format!("{} more new messages", held_back) }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    /// Show this one; `summary` = how many were held back in the window that just ended (announce them first).
    Show { summary: Option<u32> },
    /// Over the cap for this window: counted, not shown.
    Hold,
}

pub struct Burst {
    state: Mutex<(u64, u32, u32)>, // (window start ms, shown in the window, held back in the window)
    long: Mutex<(u64, u32)>,       // (long window start ms, shown in the long window)
}

impl Burst {
    pub const fn new() -> Self {
        Burst { state: Mutex::new((0, 0, 0)), long: Mutex::new((0, 0)) }
    }

    pub fn record(&self, now_ms: u64) -> Decision {
        // the long cap first: 30 shown in 10 minutes, then everything is held until the long window ends
        let over_long = {
            let mut l = self.long.lock().unwrap_or_else(|e| e.into_inner());
            if l.0 == 0 || now_ms.saturating_sub(l.0) >= LONG_WINDOW_MS {
                *l = (now_ms.max(1), 0);
            }
            l.1 >= MAX_PER_LONG
        };
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (start, shown, held) = *s;
        if over_long {
            s.2 = held.saturating_add(1);
            return Decision::Hold;
        }
        let shown_one = |long: &Mutex<(u64, u32)>| {
            let mut l = long.lock().unwrap_or_else(|e| e.into_inner());
            l.1 += 1;
        };
        if start == 0 || now_ms.saturating_sub(start) >= WINDOW_MS {
            *s = (now_ms.max(1), 1, 0);
            shown_one(&self.long);
            return Decision::Show { summary: if held > 0 { Some(held) } else { None } };
        }
        if shown < MAX_PER_WINDOW {
            s.1 = shown + 1;
            shown_one(&self.long);
            return Decision::Show { summary: None };
        }
        s.2 = held.saturating_add(1);
        Decision::Hold
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_has_its_own_fixed_words_and_a_mention_wins() {
        assert_eq!(words("channel", false), "New message");
        assert_eq!(words("dm", false), "New direct message");
        assert_eq!(words("thread", false), "New reply");
        assert_eq!(words("dm", true), "You were mentioned");
        assert_eq!(words("channel", true), "You were mentioned");
    }

    #[test]
    fn a_kind_the_page_invents_becomes_a_plain_channel_message_and_never_echoes() {
        for bad in ["", "DM", "<b>x</b>", "secret channel name", "thread ", "mention"] {
            assert_eq!(words(bad, false), "New message", "{bad}");
            assert_eq!(kind_of(bad), "channel", "{bad}");
        }
    }

    #[test]
    fn five_in_a_window_then_hold() {
        let b = Burst::new();
        for i in 0..5 {
            assert_eq!(b.record(1_000 + i), Decision::Show { summary: None }, "{i}");
        }
        assert_eq!(b.record(1_010), Decision::Hold);
        assert_eq!(b.record(10_999), Decision::Hold, "still inside the 10 s window");
    }

    #[test]
    fn the_next_window_announces_what_was_held_back_once() {
        let b = Burst::new();
        for i in 0..5 {
            b.record(1_000 + i);
        }
        b.record(2_000);
        b.record(3_000);
        assert_eq!(b.record(11_000), Decision::Show { summary: Some(2) }, "exactly 10 s after the window start");
        assert_eq!(b.record(11_001), Decision::Show { summary: None }, "announced once only");
    }

    #[test]
    fn a_quiet_spell_resets_and_a_clock_that_goes_back_never_opens_a_new_window() {
        let b = Burst::new();
        for i in 0..5 {
            b.record(50_000 + i);
        }
        assert_eq!(b.record(49_000), Decision::Hold, "time went backwards: still the same window");
        assert_eq!(b.record(70_000), Decision::Show { summary: Some(1) });
    }

    /// 1.0.13 (Auditor minor 1): five a window for ever would still be 30 a minute; the long cap stops it at 30 in 10 minutes.
    #[test]
    fn thirty_in_ten_minutes_then_hold_until_the_long_window_ends() {
        let b = Burst::new();
        let mut shown = 0;
        // 6 windows of 5 pop-ups, 10 s apart: 30 shown in the first minute
        for w in 0..6u64 {
            for i in 0..5u64 {
                if let Decision::Show { .. } = b.record(1_000 + w * 10_000 + i) {
                    shown += 1;
                }
            }
        }
        assert_eq!(shown, 30, "the 30 the long cap allows");
        assert_eq!(b.record(1_000 + 6 * 10_000), Decision::Hold, "the 31st inside the 10 minutes is held");
        assert_eq!(b.record(1_000 + 9 * 60_000), Decision::Hold, "still inside the long window");
    }

    #[test]
    fn after_the_long_window_pop_ups_come_back_and_the_held_ones_are_announced_once() {
        let b = Burst::new();
        for w in 0..6u64 {
            for i in 0..5u64 {
                b.record(1_000 + w * 10_000 + i);
            }
        }
        b.record(70_000);
        b.record(80_000);
        assert_eq!(b.record(1_000 + 600_000), Decision::Show { summary: Some(2) }, "a new long window opens exactly 10 minutes after the first");
        assert_eq!(b.record(1_000 + 600_001), Decision::Show { summary: None });
    }

    #[test]
    fn the_summary_wording() {
        assert_eq!(summary(1), "1 more new message");
        assert_eq!(summary(7), "7 more new messages");
    }
}
