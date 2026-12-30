pub mod client;
pub mod protocol;

pub use client::{validate_api_path, validate_loopback_base_url, MapleVaultClient};
pub use protocol::{handle_jsonrpc_message, MCP_PROTOCOL_VERSION, SERVER_NAME, SERVER_VERSION};

#[cfg(test)]
mod tests {
    use super::*;
    use maplevault_desktop_core::config::start_embedded_backend;
    use serde_json::{json, Value};
    use tempfile::tempdir;

    #[test]
    fn validates_loopback_urls_and_safe_paths() {
        assert!(validate_loopback_base_url("http://127.0.0.1:5000").is_ok());
        assert!(validate_loopback_base_url("http://localhost:5000/").is_ok());
        assert!(validate_loopback_base_url("https://evil.example").is_err());
        assert!(validate_loopback_base_url("file:///etc/passwd").is_err());
        assert!(validate_loopback_base_url("http://user:pass@127.0.0.1:5000").is_err());

        assert!(validate_api_path("/system/health").is_ok());
        assert!(validate_api_path("/anime?limit=5").is_ok());
        assert!(validate_api_path("/../etc/passwd").is_err());
        assert!(validate_api_path("//evil.example").is_err());
        assert!(validate_api_path("http://evil.example").is_err());
        assert!(validate_api_path("/anime/%2e%2e/secret").is_err());
        assert!(validate_api_path("/system/health\r\nX-Injected: 1").is_err());
    }

    #[tokio::test]
    async fn mcp_end_to_end_against_embedded_backend() {
        let dir = tempdir().unwrap();
        let handle = start_embedded_backend(dir.path().join("database.sqlite"), None)
            .await
            .unwrap();
        let client = MapleVaultClient::new(&handle.config.base_url, Some(handle.config.token.clone()))
            .unwrap();

        // initialize & ping
        let init = handle_jsonrpc_message(
            &client,
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        )
        .await
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
        assert_eq!(init["result"]["serverInfo"]["name"], SERVER_NAME);

        // notification returns None
        let notif = handle_jsonrpc_message(
            &client,
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        )
        .await;
        assert!(notif.is_none());

        // resources/list & tools/list
        let res_list = handle_jsonrpc_message(
            &client,
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "resources/list" }),
        )
        .await
        .unwrap();
        assert!(res_list["result"]["resources"].as_array().unwrap().len() >= 6);

        let tools = handle_jsonrpc_message(
            &client,
            &json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
        )
        .await
        .unwrap();
        assert!(tools["result"]["tools"].as_array().unwrap().len() >= 15);

        // import anime via MCP
        let imp = handle_jsonrpc_message(
            &client,
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "library_import_anime",
                    "arguments": {
                        "anime": { "title": "Sousou no Frieren", "year": 2023, "type": "tv", "episodes": 28, "genres": ["Fantasy"] }
                    }
                }
            }),
        )
        .await
        .unwrap();
        assert_eq!(imp["result"]["isError"], false);

        // library_list via MCP
        let list = handle_jsonrpc_message(
            &client,
            &json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": { "name": "library_list", "arguments": { "q": "Frieren" } }
            }),
        )
        .await
        .unwrap();
        let list_payload: Value =
            serde_json::from_str(list["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(list_payload["body"][0]["title"], "Sousou no Frieren");

        // chat_send proposes update_score with confirmation token (DB untouched yet)
        let chat = handle_jsonrpc_message(
            &client,
            &json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": { "name": "chat_send", "arguments": { "message": "le doy un 10 de 10 a Frieren" } }
            }),
        )
        .await
        .unwrap();
        let chat_payload: Value =
            serde_json::from_str(chat["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(chat_payload["body"]["action"]["type"], "update_score");
        let token = chat_payload["body"]["action"]["confirmToken"].as_str().unwrap();

        // execute with confirm token
        let exec = handle_jsonrpc_message(
            &client,
            &json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {
                    "name": "chat_execute_action",
                    "arguments": { "type": "update_score", "confirmToken": token }
                }
            }),
        )
        .await
        .unwrap();
        let exec_payload: Value =
            serde_json::from_str(exec["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert!(exec_payload["body"]["text"].as_str().unwrap().contains("10/10"));

        // api_request blocks traversal
        let bad = handle_jsonrpc_message(
            &client,
            &json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "tools/call",
                "params": { "name": "api_request", "arguments": { "method": "GET", "path": "/../etc/passwd" } }
            }),
        )
        .await
        .unwrap();
        assert_eq!(bad["result"]["isError"], true);

        handle.shutdown().await;
    }
}
