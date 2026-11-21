//! The offline page (1.0.10, docs/specs/desktop/MESSENGER_OFFLINE_PAGE_SPEC.md in EIQ). std-only, tested with plain `rustc --test src/offline.rs`.
//!
//! The page is ONE self-contained HTML document (src/offline.html: inline CSS and one small script, no remote file, no cookie) shown as a `data:` address, so it has no origin of its own: it cannot call any
//! shell command (the capability file only lists https://evolvepreneuriq.app/*) and needs no asset protocol. Its script asks the site once (no-cors HEAD) and goes to the chat when the site answers.
//! The shell only decides WHEN to show it (`should_show_offline`) and which address is that page (`offline_url`, `is_offline_url`).

pub const OFFLINE_HTML: &str = include_str!("offline.html");

/// A first load that has not finished after this long counts as failed (Auditor minor 2: 25 s, so a slow connection is not shown an offline flash).
pub const STALL_MS: u64 = 25_000;

/// The exact address of the offline page: `data:text/html;charset=utf-8,` plus the document percent-encoded (every byte that is not an unreserved letter, digit, - _ . ~ ).
pub fn offline_url() -> String {
    let mut out = String::from("data:text/html;charset=utf-8,");
    for b in OFFLINE_HTML.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// True only for the EXACT offline address (the navigation guard lets the shell's own navigation to it through, nothing else with a data: scheme).
pub fn is_offline_url(url: &str) -> bool {
    url == offline_url()
}

/// Whether a main-window load should be replaced by the offline page. `final_url` is where the load ended (the webview's own error page reports a chrome-error: or about: style address),
/// `finished` says the load reached Finished, `elapsed_ms` is how long since it started. A finished load on the app host over https is NEVER swapped, whatever the page says; the offline page itself is never swapped.
pub fn should_show_offline(final_url: &str, finished: bool, elapsed_ms: u64, app_host: &str) -> bool {
    // any data: address is never swapped, whatever form the webview reports the offline page in (percent-encoding, truncation): this is what stops a swap loop (Auditor loop risk)
    if is_offline_url(final_url) || final_url.get(..5).map(|p| p.eq_ignore_ascii_case("data:")).unwrap_or(false) {
        return false;
    }
    if finished {
        return !is_app_https(final_url, app_host);
    }
    elapsed_ms >= STALL_MS
}

/// Another swap is allowed only while fewer than three happened in the last 60 seconds (a second guard against a loop on a platform that reports the offline address oddly).
pub fn swap_allowed(history_secs: &[u64], now_secs: u64) -> bool {
    history_secs.iter().filter(|t| now_secs.saturating_sub(**t) < 60).count() < 3
}

/// https on exactly the app host (a lookalike host, a user name or a port 8443 is not the app).
fn is_app_https(url: &str, app_host: &str) -> bool {
    let rest = match url.strip_prefix("https://") {
        Some(r) => r,
        None => return false,
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    authority.eq_ignore_ascii_case(app_host)
}

#[cfg(test)]
mod tests {
    use super::*;
    const HOST: &str = "evolvepreneuriq.app";

    #[test]
    fn a_finished_load_on_the_app_host_is_never_swapped() {
        for u in ["https://evolvepreneuriq.app/chat/desktop", "https://evolvepreneuriq.app/login?x=1", "https://EvolvePreneurIQ.app/", "https://evolvepreneuriq.app"] {
            assert!(!should_show_offline(u, true, 100, HOST), "{u}");
        }
    }

    #[test]
    fn a_finished_load_anywhere_else_is_swapped() {
        for u in ["chrome-error://chromewebdata/", "about:blank", "https://evolvepreneuriq.app.evil.com/", "https://evolvepreneuriq.app:8443/", "https://u@evolvepreneuriq.app/", "http://evolvepreneuriq.app/", "https://xevolvepreneuriq.app/", ""] {
            assert!(should_show_offline(u, true, 100, HOST), "{u}");
        }
    }

    #[test]
    fn a_load_that_has_not_finished_is_swapped_only_after_twenty_five_seconds() {
        assert!(!should_show_offline("https://evolvepreneuriq.app/chat/desktop", false, 24_999, HOST));
        assert!(should_show_offline("https://evolvepreneuriq.app/chat/desktop", false, 25_000, HOST));
        assert!(should_show_offline("about:blank", false, 30_000, HOST));
    }

    /// The loop risk (Auditor): however the webview spells the finished offline page, a data: address is never swapped again.
    #[test]
    fn a_data_address_in_any_form_is_never_swapped_so_the_window_cannot_loop() {
        for u in ["data:text/html;charset=utf-8,%3Chtml%3E", "data:text/html,x", "DATA:text/html;base64,AAAA", "data:text/html;charset=utf-8,%3Chtml%3E%0A%3Chead", "data:"] {
            assert!(!should_show_offline(u, true, 100, HOST), "{u}");
            assert!(!should_show_offline(u, false, 99_000, HOST), "{u}");
        }
    }

    #[test]
    fn at_most_three_swaps_in_sixty_seconds() {
        assert!(swap_allowed(&[], 1000));
        assert!(swap_allowed(&[990, 995], 1000));
        assert!(!swap_allowed(&[970, 990, 995], 1000));
        assert!(swap_allowed(&[900, 910, 920], 1000), "old swaps do not count");
        assert!(swap_allowed(&[940, 990, 995], 1000), "exactly 60 s ago no longer counts");
    }

    #[test]
    fn the_offline_page_is_never_swapped_for_itself() {
        let u = offline_url();
        assert!(!should_show_offline(&u, true, 0, HOST));
        assert!(!should_show_offline(&u, false, 60_000, HOST));
    }

    #[test]
    fn only_the_exact_offline_address_is_the_offline_page() {
        let u = offline_url();
        assert!(is_offline_url(&u));
        assert!(!is_offline_url(&format!("{u}x")));
        assert!(!is_offline_url("data:text/html;charset=utf-8,%3Cscript%3Ealert(1)%3C/script%3E"));
        assert!(!is_offline_url("data:text/html,x"));
        assert!(!is_offline_url(""));
    }

    #[test]
    fn the_address_is_a_data_url_with_nothing_unencoded() {
        let u = offline_url();
        assert!(u.starts_with("data:text/html;charset=utf-8,%3C"));
        let body = &u["data:text/html;charset=utf-8,".len()..];
        assert!(!body.contains(['<', '>', '"', ' ', '\n', '#']), "every markup character is percent-encoded");
    }

    #[test]
    fn the_page_has_no_remote_source_no_cookie_and_asks_only_the_app_host() {
        let h = OFFLINE_HTML;
        for bad in ["<link", "src=\"http", "src='http", "@import", "url(http", "document.cookie", "localStorage", "XMLHttpRequest", "__TAURI", "invoke("] {
            assert!(!h.contains(bad), "{bad}");
        }
        assert_eq!(h.matches("https://").count(), 2, "only the start and the check address: {}", h.matches("https://").count());
        assert!(h.contains("https://evolvepreneuriq.app/chat/desktop") && h.contains("https://evolvepreneuriq.app/login"));
        assert!(h.contains("credentials: 'omit'") && h.contains("mode: 'no-cors'") && h.contains("method: 'HEAD'"));
    }
}
