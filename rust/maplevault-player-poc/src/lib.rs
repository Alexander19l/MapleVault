pub mod adblock_engine;
pub mod adblock_logger;
pub mod playback_mode;
pub mod player_request;
pub mod request_context;

#[cfg(test)]
mod tests {
    use super::adblock_engine::{
        compute_referer_header, AdblockEngine, ResourceType, ADBLOCK_CSS, ADBLOCK_JS,
    };
    use super::adblock_logger::{AdblockSessionState, BlockEventType, MAX_SESSION_LOG};
    use super::playback_mode::{resolve_playback_mode, PlaybackMode};
    use super::player_request::{
        get_safe_player_referer, get_safe_player_url, get_safe_player_window_mode,
        sanitize_player_label, PlayerBounds, PlayerWindowMode,
    };
    use super::request_context::{PlayerRequestContext, PlayerRequestOwner, PlayerRequestRegistry};
    use std::time::Instant;

    #[test]
    fn routes_known_hosts_to_exact_playback_modes() {
        assert_eq!(
            resolve_playback_mode("Voe", "https://voe.sx/e/abc123", false),
            PlaybackMode::Window
        );
        assert_eq!(
            resolve_playback_mode("HLS", "https://player.zilla-networks.com/m3u8/1", false),
            PlaybackMode::Window
        );
        assert_eq!(
            resolve_playback_mode("HLS", "https://new-mirror.example/embed/1", false),
            PlaybackMode::Window
        );
        assert_eq!(
            resolve_playback_mode("PDrain", "https://pixeldrain.com/u/xyz999", false),
            PlaybackMode::DirectWindow
        );
        assert_eq!(
            resolve_playback_mode("MP4Upload", "https://www.mp4upload.com/embed-1.html", false),
            PlaybackMode::Inline
        );
    }

    #[test]
    fn referer_context_isolates_view_and_window_and_injects_only_on_subframe() {
        let mut reg = PlayerRequestRegistry::new();
        reg.set(
            PlayerRequestOwner::View,
            Some(PlayerRequestContext {
                target_url: "https://player.zilla-networks.com/e/1".to_string(),
                referer: "https://animeav1.com/".to_string(),
            }),
        );
        reg.set(
            PlayerRequestOwner::Window,
            Some(PlayerRequestContext {
                target_url: "https://player.zilla-networks.com/e/1".to_string(),
                referer: "https://animeav1.com/".to_string(),
            }),
        );

        reg.set(PlayerRequestOwner::View, None);
        assert_eq!(
            compute_referer_header(
                "https://player.zilla-networks.com/e/1",
                ResourceType::SubFrame,
                &reg
            )
            .as_deref(),
            Some("https://animeav1.com/")
        );

        assert!(compute_referer_header(
            "https://player.zilla-networks.com/seg-1.ts",
            ResourceType::Xhr,
            &reg
        )
        .is_none());
        assert!(compute_referer_header(
            "https://player.zilla-networks.com/seg-1.ts",
            ResourceType::Fetch,
            &reg
        )
        .is_none());
        assert!(compute_referer_header(
            "https://player.zilla-networks.com/video.mp4",
            ResourceType::Media,
            &reg
        )
        .is_none());
        assert!(compute_referer_header(
            "https://other-cdn.example/e/1",
            ResourceType::SubFrame,
            &reg
        )
        .is_none());
    }

    #[test]
    fn adblock_engine_full_rules_and_media_guards() {
        let engine = AdblockEngine::new();
        assert!(engine.blacklist_len() >= 85);
        assert!(engine.whitelist_len() >= 29);

        assert!(engine
            .should_block(
                "https://ads.doubleclick.net/pagead/view",
                "https://voe.sx/e/1",
                ResourceType::Script
            )
            .blocked);
        assert!(engine
            .should_block(
                "https://syndication.exdynsrv.com/splash.php",
                "https://animeav1.com/",
                ResourceType::SubFrame
            )
            .blocked);
        assert!(engine
            .should_block(
                "https://unknown.example/vast.xml",
                "https://voe.sx/e/1",
                ResourceType::Xhr
            )
            .blocked);
        assert!(engine.is_blacklisted_or_ad_url("https://popads.net/go"));
        assert!(engine.is_blacklisted_or_ad_url("https://tracker.example/clicktrack?id=1"));
        assert!(!engine.is_blacklisted_or_ad_url("https://voe.sx/e/abc"));

        assert!(!engine
            .should_block(
                "https://player.zilla-networks.com/e/1",
                "https://animeav1.com/",
                ResourceType::SubFrame
            )
            .blocked);
        assert!(!engine
            .should_block(
                "https://pixeldrain.com/api/file/xyz",
                "https://pixeldrain.com/u/xyz",
                ResourceType::Media
            )
            .blocked);
        assert!(!engine
            .should_block(
                "https://www.mp4upload.com/embed-abc.html",
                "https://animeav1.com/",
                ResourceType::SubFrame
            )
            .blocked);

        // Ensure CSS/JS cosmetic guards never hide legitimate video players
        assert!(ADBLOCK_CSS.contains(":not(:has(video, iframe, canvas, object, embed))"));
        assert!(ADBLOCK_JS.contains("holdsMedia"));

        let start = Instant::now();
        let mut blocked_count = 0usize;
        for i in 0..10_000 {
            let url = if i % 2 == 0 {
                "https://ads.doubleclick.net/pagead/js"
            } else {
                "https://player.zilla-networks.com/manifest.m3u8"
            };
            if engine
                .should_block(url, "https://animeav1.com/", ResourceType::Script)
                .blocked
            {
                blocked_count += 1;
            }
        }
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(blocked_count, 5_000);
        println!(
            "[adblock-rust] 10,000 checks in {elapsed_ms:.2} ms ({:.2} us/req)",
            (elapsed_ms * 1000.0) / 10_000.0
        );
    }

    #[test]
    fn adblock_logger_caps_log_toggles_and_resets() {
        let state = AdblockSessionState::new(None);
        assert!(state.is_enabled());
        assert!(!state.toggle(false).enabled);
        assert!(!state.is_enabled());
        assert!(state.toggle(true).enabled);

        for i in 0..(MAX_SESSION_LOG + 25) {
            state.record_block(
                BlockEventType::BlockedAdRequest,
                &format!("https://ads.doubleclick.net/{i}"),
                Some("script"),
                None,
            );
        }
        let stats = state.get_stats(90, 31);
        assert_eq!(stats.blocked_count, (MAX_SESSION_LOG + 25) as u64);
        assert_eq!(state.get_log().len(), MAX_SESSION_LOG);
        assert!(state.reset_stats().success);
        assert_eq!(state.get_stats(90, 31).blocked_count, 0);
        assert!(state.get_log().is_empty());
    }

    #[test]
    fn player_request_validates_urls_credentials_modes_and_bounds() {
        assert_eq!(
            get_safe_player_url(Some("https://voe.sx/e/abc")).as_deref(),
            Some("https://voe.sx/e/abc")
        );
        assert!(get_safe_player_url(Some("javascript:alert(1)")).is_none());
        assert!(get_safe_player_url(Some("file:///etc/passwd")).is_none());
        assert!(get_safe_player_url(Some("https://user:pass@voe.sx/e/abc")).is_none());
        assert!(get_safe_player_referer(Some("https://animeav1.com/")).is_some());

        assert_eq!(get_safe_player_window_mode(Some("direct")), PlayerWindowMode::Direct);
        assert_eq!(get_safe_player_window_mode(Some("embedded")), PlayerWindowMode::Embedded);
        assert_eq!(get_safe_player_window_mode(None), PlayerWindowMode::Embedded);

        assert_eq!(sanitize_player_label(Some("  Frieren\n\t "), "Anime"), "Frieren");
        assert_eq!(sanitize_player_label(Some(""), "Anime"), "Anime");

        assert!(PlayerBounds { x: 10.0, y: 20.0, width: 640.0, height: 360.0 }.validate().is_some());
        assert!(PlayerBounds { x: 0.0, y: 0.0, width: 0.0, height: 360.0 }.validate().is_none());
        assert!(PlayerBounds { x: f64::NAN, y: 0.0, width: 100.0, height: 100.0 }.validate().is_none());
    }
}
