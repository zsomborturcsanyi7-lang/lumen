//! Mixture-of-Experts (MoE) engine router + network ad and tracker filter
//! (zero heap allocations on the hot path, microsecond matching, plus per-site bypass).
//!
//! Design:
//! 1. MoE routing: simple content pages run on the ~5-11 MB Lite engine;
//!    the full WebView2 (Pro) engine boots lazily only for heavy web apps
//!    (YouTube, Spotify, Twitch, Google, GitHub, etc.) or when toggled manually.
//! 2. Network Pruning: ad, tracking, telemetry, and cryptomining requests are aborted
//!    before download and JS compilation, reducing OOPIFs, RAM, and CPU usage.
//! 3. Per-site Shields bypass: users can pause shielding per host in 0 ms without restarting.

use std::collections::HashSet;
use std::sync::{OnceLock, RwLock};

/// Interactive web applications that require a full JS / DRM / WebGL / OAuth2 engine.
const PRO_DOMAINS: &[&str] = &[
    "youtube.com",
    "youtu.be",
    "music.youtube.com",
    "spotify.com",
    "twitch.tv",
    "google.com",
    "google.hu",
    "bing.com",
    "duckduckgo.com",
    "search.brave.com",
    "startpage.com",
    "search.yahoo.com",
    "accounts.google.com",
    "mail.google.com",
    "drive.google.com",
    "docs.google.com",
    "gemini.google.com",
    "github.com",
    "gitlab.com",
    "discord.com",
    "reddit.com",
    "x.com",
    "twitter.com",
    "instagram.com",
    "facebook.com",
    "messenger.com",
    "whatsapp.com",
    "netflix.com",
    "disneyplus.com",
    "hbomax.com",
    "max.com",
    "soundcloud.com",
    "tiktok.com",
    "chatgpt.com",
    "openai.com",
    "claude.ai",
    "figma.com",
    "notion.so",
    "canva.com",
    "steampowered.com",
    "store.steampowered.com",
    "stackoverflow.com",
    "npmjs.com",
    "crates.io",
    "codepen.io",
    "codesandbox.io",
    "vercel.com",
    "trello.com",
    "slack.com",
    "teams.microsoft.com",
    "outlook.live.com",
    "office.com",
    "amazon.com",
    "amazon.de",
    "ebay.com",
    "booking.com",
    "maps.google.com",
    "waze.com",
    "addons.mozilla.org",
    "accounts.firefox.com",
    "chromewebstore.google.com",
    "microsoftedge.microsoft.com",
    "linkedin.com",
    "pinterest.com",
    "paypal.com",
    "stripe.com",
    "shopify.com",
    "apple.com",
    "microsoft.com",
    "live.com",
    "onedrive.live.com",
    "photos.google.com",
    "calendar.google.com",
    "meet.google.com",
    "translate.google.com",
    "roblox.com",
    "epicgames.com",
    "store.epicgames.com",
    "zoom.us",
    "threads.net",
    "bsky.app",
    "linear.app",
    "miro.com",
    "vercel.app",
    "netlify.app",
    "medium.com",
    "substack.com",
    "patreon.com",
    "coursera.org",
    "udemy.com",
];

/// Deduplicated ad, tracker, telemetry, and cryptominer domains dropped at the network layer.
/// Parent domains suffix-match all subdomains automatically (e.g. `doubleclick.net`).
/// Preserves core YouTube/Spotify/Twitch playback, OAuth login, and CAPTCHA widgets.
const BLOCKED_HOSTS: &[&str] = &[
    // Core ad networks & exchanges
    "doubleclick.net",
    "googlesyndication.com",
    "googleadservices.com",
    "adservice.google.com",
    "pagead.l.google.com",
    "amazon-adsystem.com",
    "adnxs.com",
    "adsrvr.org",
    "rubiconproject.com",
    "pubmatic.com",
    "openx.net",
    "criteo.com",
    "criteo.net",
    "taboola.com",
    "outbrain.com",
    "outbrainimg.com",
    "2mdn.net",
    "moatads.com",
    "adcolony.com",
    "adform.net",
    "adsafeprotected.com",
    "advertising.com",
    "bidswitch.net",
    "casalemedia.com",
    "contextweb.com",
    "doubleverify.com",
    "flashtalking.com",
    "indexww.com",
    "lijit.com",
    "media.net",
    "mgid.com",
    "revcontent.com",
    "serving-sys.com",
    "sharethrough.com",
    "smartadserver.com",
    "spotxchange.com",
    "teads.tv",
    "triplelift.com",
    "yieldmo.com",
    "zedo.com",
    "admob.com",
    "adroll.com",
    // First-party ad endpoints (playback CDNs untouched)
    "ads.youtube.com",
    "ads.yahoo.com",
    "analytics.yahoo.com",
    "gemini.yahoo.com",
    "ads-twitter.com",
    "ads-api.twitter.com",
    "analytics.twitter.com",
    "ads-api.x.com",
    "analytics.tiktok.com",
    "spade.twitch.tv",
    "countess.twitch.tv",
    "log.pinterest.com",
    "ct.pinterest.com",
    "px.ads.linkedin.com",
    "ads.linkedin.com",
    "bat.bing.com",
    "ads.reddit.com",
    "events.redditmedia.com",
    "tr.snapchat.com",
    // Analytics, session replay, DMPs & cross-site trackers
    "google-analytics.com",
    "googletagmanager.com",
    "googletagservices.com",
    "scorecardresearch.com",
    "quantserve.com",
    "hotjar.com",
    "clarity.ms",
    "mixpanel.com",
    "segment.io",
    "segment.com",
    "amplitude.com",
    "sentry.io",
    "bugsnag.com",
    "newrelic.com",
    "nr-data.net",
    "chartbeat.com",
    "omtrdc.net",
    "datadoghq.com",
    "branch.io",
    "appsflyer.com",
    "adjust.com",
    "fullstory.com",
    "optimizely.com",
    "logrocket.com",
    "lr-ingest.io",
    "heapanalytics.com",
    "mouseflow.com",
    "crazyegg.com",
    "inspectlet.com",
    "luckyorange.com",
    "kissmetrics.com",
    "app-measurement.com",
    "firebase-settings.crashlytics.com",
    "pixel.wp.com",
    "stats.wp.com",
    "crwdcntrl.net",
    "bluekai.com",
    "exelator.com",
    "rlcdn.com",
    "demdex.net",
    "krxd.net",
    "lotame.com",
    "tapad.com",
    "pippio.com",
    "liadm.com",
    // Browser/OS background telemetry
    "telemetry.mozilla.org",
    "incoming.telemetry.mozilla.org",
    "events.data.microsoft.com",
    "vortex.data.microsoft.com",
    "browser.events.data.msn.com",
    "metrics.icloud.com",
    "events.gfe.nvidia.com",
    // Cryptojacking, popunders & malvertising scripts
    "coinhive.com",
    "coin-hive.com",
    "authedmine.com",
    "cryptoloot.pro",
    "jsecoin.com",
    "webminepool.com",
    "minero.cc",
    "mineralt.io",
    "monerominer.rocks",
    "coinimp.com",
    "popads.net",
    "popcash.net",
    "popmyads.com",
    "propellerads.com",
    "exoclick.com",
    "exosrv.com",
    "onclickads.net",
    "hilltopads.net",
    "adsterra.com",
];

static SHIELD_DISABLED: OnceLock<RwLock<HashSet<String>>> = OnceLock::new();

fn shield_disabled() -> &'static RwLock<HashSet<String>> {
    SHIELD_DISABLED.get_or_init(|| RwLock::new(HashSet::new()))
}

#[inline]
fn strip_http_scheme(url: &str) -> Option<&str> {
    let b = url.as_bytes();
    if b.len() >= 8 && b[..8].eq_ignore_ascii_case(b"https://") {
        Some(&url[8..])
    } else if b.len() >= 7 && b[..7].eq_ignore_ascii_case(b"http://") {
        Some(&url[7..])
    } else {
        None
    }
}

fn split_host_and_path(url: &str) -> Option<(&str, &str)> {
    let rest = strip_http_scheme(url)?;
    let path_start = rest
        .find(|c| c == '/' || c == '?' || c == '#')
        .unwrap_or(rest.len());
    let auth = &rest[..path_start];
    let path = &rest[path_start..];
    let host = if auth.starts_with('[') {
        auth.split(']').next().unwrap_or("").trim_start_matches('[')
    } else {
        let end = auth.find(':').unwrap_or(auth.len());
        &auth[..end]
    };
    let host = host.trim_end_matches('.');
    if host.is_empty() {
        return None;
    }
    Some((host, path))
}

fn normalize_host(host: &str) -> Option<String> {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty() || h.len() > 253 {
        return None;
    }
    Some(h)
}

/// Extracts a normalized lowercase hostname from an HTTP/HTTPS URL.
pub fn host_from_url(url: &str) -> Option<String> {
    let (h, _) = split_host_and_path(url.trim())?;
    normalize_host(h)
}

/// Replaces the global per-site shield bypass allowlist (0 ms lookup on request path).
pub fn set_shield_disabled_hosts(hosts: &[String]) {
    if let Ok(mut set) = shield_disabled().write() {
        set.clear();
        for h in hosts {
            if let Some(norm) = normalize_host(h) {
                set.insert(norm);
            }
        }
    }
}

/// Toggles Shields off (`true`) or back on (`false`) for a single site host.
pub fn set_site_shield_off(host: &str, off: bool) {
    let Some(norm) = normalize_host(host) else {
        return;
    };
    if let Ok(mut set) = shield_disabled().write() {
        if off {
            set.insert(norm);
        } else {
            set.remove(&norm);
        }
    }
}

/// Returns `true` when Shields are paused for `host` (exact match or matching parent domain).
pub fn is_shield_disabled(host: &str) -> bool {
    let Some(norm) = normalize_host(host) else {
        return false;
    };
    let Ok(set) = shield_disabled().read() else {
        return false;
    };
    if set.is_empty() {
        return false;
    }
    if set.contains(&norm) {
        return true;
    }
    let mut tail: &str = &norm;
    while let Some(dot) = tail.find('.') {
        tail = &tail[dot + 1..];
        if !tail.contains('.') {
            break;
        }
        if set.contains(tail) {
            return true;
        }
    }
    false
}

fn host_matches(host: &str, suffix: &str) -> bool {
    if host.eq_ignore_ascii_case(suffix) {
        return true;
    }
    if host.len() > suffix.len() {
        let split = host.len() - suffix.len();
        host.as_bytes()[split - 1] == b'.' && host[split..].eq_ignore_ascii_case(suffix)
    } else {
        false
    }
}

/// Decides whether a URL requires the full WebView2 (Pro) engine.
/// `policy`: 0 = Always Pro (Default), 1 = Smart Hybrid (MoE), 2 = Optional Lite.
pub fn needs_pro_engine(url: &str, policy: usize) -> bool {
    let Some((host, _)) = split_host_and_path(url) else {
        return false;
    };
    match policy {
        2 => false,
        1 => {
            // DuckDuckGo Lite intentionally stays on the fast card-based Lite engine.
            if host.eq_ignore_ascii_case("lite.duckduckgo.com") {
                return false;
            }
            PRO_DOMAINS.iter().any(|d| host_matches(host, d))
        }
        _ => true,
    }
}

#[inline]
fn contains_ascii_ci(hay: &str, needle: &[u8]) -> bool {
    let h = hay.as_bytes();
    if needle.is_empty() || needle.len() > h.len() {
        return false;
    }
    let first = needle[0];
    let limit = h.len() - needle.len();
    for i in 0..=limit {
        if h[i].to_ascii_lowercase() == first
            && h[i + 1..i + needle.len()]
                .iter()
                .zip(&needle[1..])
                .all(|(a, b)| a.to_ascii_lowercase() == *b)
        {
            return true;
        }
    }
    false
}

/// Returns `true` if a subresource request (script, tracking pixel, ad) should be blocked
/// with zero heap allocations on the hot path.
pub fn should_block_resource(uri: &str) -> bool {
    let Some((host, path)) = split_host_and_path(uri) else {
        return false;
    };
    // Preserve CAPTCHA / auth widgets so verification frames never fail due to subresource pruning
    if host_matches(host, "cloudflare.com")
        || host_matches(host, "cloudflareinsights.com")
        || host_matches(host, "hcaptcha.com")
        || host_matches(host, "recaptcha.net")
        || host_matches(host, "accounts.google.com")
    {
        return false;
    }
    if BLOCKED_HOSTS.iter().any(|d| host_matches(host, d)) {
        return true;
    }
    if path.is_empty() {
        return false;
    }
    contains_ascii_ci(path, b"/pagead/")
        || contains_ascii_ci(path, b"/ptracking")
        || contains_ascii_ci(path, b"/api/stats/ads")
        || contains_ascii_ci(path, b"/api/stats/qoe")
        || contains_ascii_ci(path, b"/api/stats/atr")
        || contains_ascii_ci(path, b"/youtubei/v1/log_event")
        || contains_ascii_ci(path, b"/event-sender/")
        || contains_ascii_ci(path, b"/en_us/fbevents.js")
        || contains_ascii_ci(path, b"/gtm.js")
        || contains_ascii_ci(path, b"/gtag/js")
}

const BLOCKED_PATH_GLOBS: &[&str] = &[
    "*://*/pagead/*",
    "*://*/ptracking*",
    "*://*/api/stats/ads*",
    "*://*/api/stats/qoe*",
    "*://*/api/stats/atr*",
    "*://*/youtubei/v1/log_event*",
    "*://*/event-sender/*",
    "*://*/en_US/fbevents.js*",
    "*://*/en_us/fbevents.js*",
    "*://*/gtm.js*",
    "*://*/gtag/js*",
];

fn build_filter_patterns() -> Vec<String> {
    let mut out = Vec::with_capacity(BLOCKED_HOSTS.len() * 2 + BLOCKED_PATH_GLOBS.len());
    for host in BLOCKED_HOSTS {
        out.push(format!("*://{host}/*"));
        // Two-label root domains also match arbitrary subdomains without broad host wildcards.
        if host.bytes().filter(|&b| b == b'.').count() == 1 {
            out.push(format!("*://*.{host}/*"));
        }
    }
    for pat in BLOCKED_PATH_GLOBS {
        out.push((*pat).to_string());
    }
    out
}

/// Returns targeted WebView2 `AddWebResourceRequestedFilter` URI glob patterns built
/// strictly from `BLOCKED_HOSTS` and `BLOCKED_PATH_GLOBS`. Normal page assets bypass
/// the host callback completely in Chromium C++ with zero cross-process COM IPC.
pub fn blocked_filter_patterns() -> Vec<String> {
    build_filter_patterns()
}

/// Returns targeted CDP `Network.setBlockedURLs` URL glob patterns built strictly from
/// `BLOCKED_HOSTS` and `BLOCKED_PATH_GLOBS` (excludes CAPTCHA, OAuth, and media playback).
/// Blocks requests natively inside Chromium's C++ NetworkService in 2 IPC calls total.
pub fn blocked_cdp_patterns() -> Vec<String> {
    build_filter_patterns()
}

/// Respects the per-site shield bypass list before evaluating `should_block_resource`.
pub fn should_block_resource_for_page(uri: &str, page_host: &str) -> bool {
    if !page_host.is_empty() && is_shield_disabled(page_host) {
        return false;
    }
    should_block_resource(uri)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moe_router_routes_correctly() {
        // Policy 0 (Default): All HTTP/HTTPS websites open in Pro mode; internal pages stay native
        assert!(needs_pro_engine("https://www.youtube.com/watch?v=abc", 0));
        assert!(needs_pro_engine("https://example.com/", 0));
        assert!(needs_pro_engine("HTTPS://en.wikipedia.org/wiki/Rust", 0));
        assert!(!needs_pro_engine("lumen://settings", 0));

        // Policy 1 (Smart Hybrid optional mode)
        assert!(needs_pro_engine("https://www.youtube.com/watch?v=abc", 1));
        assert!(needs_pro_engine("https://open.spotify.com/", 1));
        assert!(needs_pro_engine("https://www.twitch.tv/directory", 1));
        assert!(needs_pro_engine("https://accounts.google.com/", 1));
        assert!(needs_pro_engine("https://github.com/rust-lang/rust", 1));
        assert!(needs_pro_engine("https://addons.mozilla.org/en-US/firefox/", 1));
        assert!(needs_pro_engine(
            "https://chromewebstore.google.com/detail/test/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            1
        ));
        assert!(!needs_pro_engine("https://example.com/", 1));
        assert!(!needs_pro_engine("https://lite.duckduckgo.com/lite/?q=rust", 1));
        assert!(needs_pro_engine("https://www.bing.com/search?q=rust", 1));
        assert!(needs_pro_engine("https://search.brave.com/search?q=rust", 1));
        assert!(needs_pro_engine("https://duckduckgo.com/?q=rust", 1));
        assert!(!needs_pro_engine("https://en.wikipedia.org/wiki/Rust", 1));
        assert!(!needs_pro_engine("lumen://settings", 1));

        // Policy 2 (Optional Lite-only override)
        assert!(!needs_pro_engine("https://www.youtube.com/", 2));
        assert!(!needs_pro_engine("https://example.com/", 2));
    }

    #[test]
    fn adblock_filter_and_case_insensitive_schemes() {
        assert!(should_block_resource("https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js"));
        assert!(should_block_resource("HTTPS://www.google-analytics.com/analytics.js"));
        assert!(should_block_resource("https://stats.g.doubleclick.net/r/collect"));
        assert!(should_block_resource("https://securepubads.g.doubleclick.net/tag/js/gpt.js"));
        assert!(should_block_resource("https://spade.twitch.tv/track"));
        assert!(should_block_resource("https://www.youtube.com/api/stats/qoe?docid=1"));
        assert!(should_block_resource("https://coinhive.com/lib/coinhive.min.js"));
        assert!(should_block_resource("https://cdn.example.com/gtag/js?id=G-123"));
        assert!(should_block_resource("https://events.data.microsoft.com/OneCollector/1.0/"));
        assert!(should_block_resource("https://telemetry.mozilla.org/submit/"));
        // Normal destinations, media, auth, and CAPTCHA widgets are never blocked
        assert!(!should_block_resource("https://www.youtube.com/watch?v=123"));
        assert!(!should_block_resource("https://accounts.google.com/v3/signin"));
        assert!(!should_block_resource("https://challenges.cloudflare.com/turnstile/v0/api.js"));
        assert!(!should_block_resource("https://static.cloudflareinsights.com/beacon.min.js"));
        assert!(!should_block_resource("https://js.hcaptcha.com/1/api.js"));
        assert!(!should_block_resource("https://www.recaptcha.net/recaptcha/api.js"));
        assert!(!should_block_resource("https://open.spotify.com/"));
    }

    #[test]
    fn per_site_shield_bypass_and_host_extraction() {
        assert_eq!(host_from_url("HTTPS://Example.COM:443/path?q=1"), Some("example.com".into()));
        assert_eq!(host_from_url("lumen://settings"), None);

        set_shield_disabled_hosts(&["BypassTest.Example.".to_string()]);
        assert!(is_shield_disabled("bypasstest.example"));
        assert!(is_shield_disabled("sub.bypasstest.example"));
        assert!(!is_shield_disabled("other.example"));
        assert!(!should_block_resource_for_page(
            "https://stats.g.doubleclick.net/r/collect",
            "sub.bypasstest.example"
        ));
        assert!(should_block_resource_for_page(
            "https://stats.g.doubleclick.net/r/collect",
            "other.example"
        ));
        set_site_shield_off("bypasstest.example", false);
        assert!(!is_shield_disabled("bypasstest.example"));
    }

    #[test]
    fn targeted_filter_patterns_exclude_auth_and_captcha() {
        let pats = blocked_filter_patterns();
        let cdp = blocked_cdp_patterns();
        assert_eq!(pats, cdp);
        assert!(pats.iter().any(|p| p == "*://*.doubleclick.net/*"));
        assert!(pats.iter().any(|p| p == "*://doubleclick.net/*"));
        assert!(pats.iter().any(|p| p == "*://ads.youtube.com/*"));
        assert!(pats.iter().any(|p| p == "*://*/pagead/*"));
        assert!(pats.iter().any(|p| p == "*://*/gtag/js*"));
        for safe in [
            "cloudflare.com",
            "cloudflareinsights.com",
            "hcaptcha.com",
            "recaptcha.net",
            "accounts.google.com",
        ] {
            assert!(
                !pats.iter().any(|p| p.contains(safe)),
                "safe host leaked into filter globs: {safe}"
            );
        }
        assert!(!pats.iter().any(|p| p == "*" || p == "http://*/*" || p == "https://*/*"));
    }
}
