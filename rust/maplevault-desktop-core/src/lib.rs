pub mod bridge;
pub mod config;
pub mod manga_offline;
pub mod player_state;
pub mod security;

#[cfg(test)]
mod tests {
    use super::bridge::{TAURI_BRIDGE_COMMANDS, TAURI_ELECTRON_API_BRIDGE_JS};
    use super::config::{start_embedded_backend, CloseBehavior, CloseBehaviorState};
    use super::manga_offline::{
        handle_list_chapters, handle_read_chapter, handle_save_archive, ListChaptersRequest,
        ReadChapterRequest, SaveArchiveRequest,
    };
    use super::player_state::PlayerControllerState;
    use super::security::{is_safe_external_url, is_safe_file_extension, validate_safe_local_path};
    use maplevault_player_poc::player_request::{
        PlayerAttachRequest, PlayerBounds, PlayerOpenRequest, PlayerWindowMode,
    };
    use std::fs;
    use std::io::{Cursor, Write};
    use tempfile::tempdir;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn sample_zip() -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zw = ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default();
            zw.start_file("001.png", opts).unwrap();
            zw.write_all(b"\x89PNG\r\n\x1a\nfake").unwrap();
            zw.start_file("002.png", opts).unwrap();
            zw.write_all(b"\x89PNG\r\n\x1a\nfake2").unwrap();
            zw.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn s8_security_guards_block_dangerous_extensions_and_outside_paths() {
        assert_eq!(
            is_safe_external_url("https://anilist.co/anime/154587").as_deref(),
            Some("https://anilist.co/anime/154587")
        );
        assert!(is_safe_external_url("javascript:alert(1)").is_none());
        assert!(is_safe_external_url("file:///etc/passwd").is_none());
        assert!(is_safe_external_url("https://user:pass@example.com").is_none());

        assert!(is_safe_file_extension("C:\\MapleVault\\chapter.zip"));
        assert!(!is_safe_file_extension("C:\\evil.exe"));
        assert!(!is_safe_file_extension("/tmp/script.sh"));
        assert!(!is_safe_file_extension("/tmp/app.AppImage.run"));

        let allowed = tempdir().unwrap();
        let outside = tempdir().unwrap();
        let safe_file = allowed.path().join("manga.zip");
        let outside_file = outside.path().join("secret.txt");
        fs::write(&safe_file, b"ok").unwrap();
        fs::write(&outside_file, b"nope").unwrap();

        assert!(validate_safe_local_path(
            &safe_file.to_string_lossy(),
            &[allowed.path().to_path_buf()]
        )
        .is_ok());
        assert!(validate_safe_local_path(
            &outside_file.to_string_lossy(),
            &[allowed.path().to_path_buf()]
        )
        .is_err());
        assert!(validate_safe_local_path(
            "relative/file.txt",
            &[allowed.path().to_path_buf()]
        )
        .is_err());
    }

    #[test]
    fn bridge_exposes_all_25_commands_and_close_behavior_validates() {
        assert_eq!(TAURI_BRIDGE_COMMANDS.len(), 26);
        for cmd in TAURI_BRIDGE_COMMANDS {
            assert!(
                TAURI_ELECTRON_API_BRIDGE_JS.contains(cmd),
                "bridge JS missing command {cmd}"
            );
        }
        assert!(TAURI_ELECTRON_API_BRIDGE_JS.contains("data-tauri-drag-region"));

        let cb = CloseBehaviorState::default();
        assert_eq!(cb.get(), CloseBehavior::Ask);
        assert_eq!(cb.set("minimize"), CloseBehavior::Minimize);
        assert_eq!(cb.set("invalid"), CloseBehavior::Minimize);
        assert_eq!(cb.set("quit"), CloseBehavior::Quit);
    }

    #[test]
    fn manga_offline_wrappers_roundtrip() {
        let dir = tempdir().unwrap();
        let saved = handle_save_archive(
            &SaveArchiveRequest {
                series: "Frieren".to_string(),
                file_name: "Frieren - Capitulo 1.zip".to_string(),
                data: sample_zip(),
            },
            dir.path(),
        );
        assert!(saved.saved);
        assert_eq!(saved.extracted_pages, Some(2));

        let listed = handle_list_chapters(
            &ListChaptersRequest {
                series: "Frieren".to_string(),
            },
            dir.path(),
        );
        assert_eq!(listed.chapters.len(), 1);
        assert_eq!(listed.chapters[0].pages, 2);

        let read = handle_read_chapter(
            &ReadChapterRequest {
                series: "Frieren".to_string(),
                chapter: listed.chapters[0].key.clone(),
                offset: Some(0),
                limit: Some(1),
            },
            dir.path(),
        );
        assert_eq!(read.pages.len(), 1);
        assert_eq!(read.total, 2);
        assert!(read.has_more);
    }

    #[test]
    fn player_controller_isolates_view_and_window_and_enforces_direct_referer() {
        let ctrl = PlayerControllerState::new(None);
        let base = "http://tauri.localhost/player.html";

        // Direct mode MUST fail without a valid Referer
        assert!(ctrl
            .prepare_player_open(
                &PlayerOpenRequest {
                    url: Some("https://pixeldrain.com/u/abc".to_string()),
                    mode: Some("direct".to_string()),
                    referer: None,
                    ..Default::default()
                },
                base,
            )
            .is_err());

        // Attach inline view AND open window pointing at same origin
        let attached = ctrl
            .prepare_player_attach(
                &PlayerAttachRequest {
                    url: Some("https://player.zilla-networks.com/e/1".to_string()),
                    title: Some("Frieren - Cap 1".to_string()),
                    server: Some("HLS".to_string()),
                    referer: Some("https://animeav1.com/".to_string()),
                    mode: Some("embedded".to_string()),
                    bounds: Some(PlayerBounds {
                        x: 20.0,
                        y: 40.0,
                        width: 640.0,
                        height: 360.0,
                    }),
                },
                base,
            )
            .unwrap();
        assert_eq!(attached.target.mode, PlayerWindowMode::Embedded);
        assert!(attached.target.navigation_url.starts_with(base));

        let opened = ctrl
            .prepare_player_open(
                &PlayerOpenRequest {
                    url: Some("https://player.zilla-networks.com/e/1".to_string()),
                    referer: Some("https://animeav1.com/".to_string()),
                    mode: Some("direct".to_string()),
                    ..Default::default()
                },
                base,
            )
            .unwrap();
        assert_eq!(opened.navigation_url, "https://player.zilla-networks.com/e/1");

        // Detaching view must NOT wipe window Referer
        ctrl.detach_view();
        assert_eq!(
            ctrl.referer_for_subframe("https://player.zilla-networks.com/e/1")
                .as_deref(),
            Some("https://animeav1.com/")
        );

        ctrl.detach_window();
        assert!(ctrl
            .referer_for_subframe("https://player.zilla-networks.com/e/1")
            .is_none());
    }

    #[tokio::test]
    async fn embedded_backend_enforces_token_creates_startup_backup_and_shuts_down() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("database.sqlite");
        let handle = start_embedded_backend(db_path, None).await.unwrap();
        let client = reqwest::Client::new();

        // /health is public
        let health = client
            .get(format!("{}/health", handle.config.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(health.status(), 200);

        // /anime requires X-MapleVault-Token
        let unauth = client
            .get(format!("{}/anime", handle.config.base_url))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), 401);

        let auth = client
            .get(format!("{}/anime", handle.config.base_url))
            .header("X-MapleVault-Token", &handle.config.token)
            .send()
            .await
            .unwrap();
        assert_eq!(auth.status(), 200);

        // Startup backup was created automatically
        let backups: serde_json::Value = client
            .get(format!("{}/backup/list", handle.config.base_url))
            .header("X-MapleVault-Token", &handle.config.token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(backups.as_array().unwrap().len(), 1);

        handle.shutdown().await;
    }
}
