//! What the window's footer button "Updates" is told (1.0.11, docs/specs/desktop/MESSENGER_SLIM_FOOTER_SPEC.md in EIQ). std-only, tested with plain `rustc --test src/update_status.rs`.
//! The answer is ONE short string the page shows as text: "latest", "ready:<version>" or "error:<kind>". Nothing from the update server reaches the page except a sanitised version.

pub const LATEST: &str = "latest";

/// Kinds the page may be told (fixed words, never a raw error message).
const KINDS: [&str; 4] = ["network", "unavailable", "failed", "wait"];

/// A version kept to letters, digits and . + - , at most 32 characters; "?" when nothing is left.
pub fn safe_version(v: &str) -> String {
    let s: String = v.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-')).take(32).collect();
    if s.is_empty() { "?".to_string() } else { s }
}

pub fn ready(version: &str) -> String {
    format!("ready:{}", safe_version(version))
}

/// "error:<kind>" for a known kind, otherwise "error:failed" (an unknown word never passes through).
pub fn error(kind: &str) -> String {
    format!("error:{}", if KINDS.contains(&kind) { kind } else { "failed" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ready_answer_carries_only_a_clean_version() {
        assert_eq!(ready("1.0.9"), "ready:1.0.9");
        assert_eq!(ready("1.0.9-beta+3"), "ready:1.0.9-beta+3");
        assert_eq!(ready("1.0.9<script>alert(1)</script>"), "ready:1.0.9scriptalert1script");
        assert_eq!(ready("   "), "ready:?");
        assert_eq!(ready(""), "ready:?");
        assert_eq!(ready(&"9".repeat(80)).len(), "ready:".len() + 32);
    }

    #[test]
    fn an_error_answer_is_a_fixed_word() {
        assert_eq!(error("network"), "error:network");
        assert_eq!(error("unavailable"), "error:unavailable");
        assert_eq!(error("wait"), "error:wait");
        assert_eq!(error("signature"), "error:failed", "a signature failure is never reported as a connection problem");
        assert_eq!(error("tcp connect error: 10.0.0.1:443 refused"), "error:failed");
        assert_eq!(error(""), "error:failed");
    }

    #[test]
    fn latest_is_one_word_and_the_three_shapes_are_distinct() {
        assert_eq!(LATEST, "latest");
        assert!(!ready("1").starts_with("error:") && !error("network").starts_with("ready:") && LATEST != ready("1"));
    }
}
