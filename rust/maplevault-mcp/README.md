# maplevault-mcp

Servidor **MCP nativo en Rust** (`stdio` JSON-RPC 2.0, protocolo `2024-11-05`) para que cualquier agente de IA (Antigravity, Claude Code, Codex, Cursor, Gemini CLI) pueda inspeccionar, depurar y operar **MapleVault** con datos estructurados, **sin tomar capturas de pantalla**.

## Modos de conexión

1. **Adjunto a una instancia en vivo** (`--url` / `MAPLEVAULT_URL` + opcional `--token` / `MAPLEVAULT_API_TOKEN`):
   ```json
   {
     "mcpServers": {
       "maplevault": {
         "command": "/ruta/a/rust/target/release/maplevault-mcp",
         "args": ["--url", "http://127.0.0.1:5000"],
         "env": {
           "MAPLEVAULT_API_TOKEN": "<token-de-sesion>"
         }
       }
     }
   }
   ```
2. **Embebido autónomo** (`--embedded-db` / `MAPLEVAULT_EMBEDDED_DB`): levanta el backend Axum completo (85 rutas) en un puerto loopback efímero con token aleatorio y lo apaga limpio al cerrar stdin.
   ```json
   {
     "mcpServers": {
       "maplevault": {
         "command": "/ruta/a/rust/target/release/maplevault-mcp",
         "args": ["--embedded-db", "/ruta/a/database.sqlite"]
       }
     }
   }
   ```

## Recursos MCP (`resources/read`)
- `maplevault://system/health`
- `maplevault://system/diagnostics`
- `maplevault://chat/capabilities`
- `maplevault://chat/actions/history`
- `maplevault://backups/list`
- `maplevault://settings` (redactado, sin secretos)

## Herramientas MCP (`tools/call`)
- Diagnóstico: `system_diagnostics`, `backup_list`, `backup_create`, `api_request`
- Biblioteca: `library_list`, `library_get_anime`, `library_import_anime`, `user_list_get`, `manga_list`, `manga_providers`
- Chatbot & Fase 3 IA: `chat_send`, `chat_execute_action` (exige `confirmToken` de un solo uso), `chat_history`, `ai_settings_get`, `ai_settings_update`, `ai_settings_test`

## Seguridad
- Solo acepta URLs de loopback (`127.0.0.1`, `localhost`, `::1`).
- `api_request` bloquea `..`, `//`, URLs absolutas, secuencias `%2e%2e`/`%2f`/`%5c` y caracteres de control.
- Redacción defensiva de campos `apiKey`, `api_key`, `token`, `secret` en todas las salidas.
- Todas las acciones de escritura del asistente continúan protegidas por `confirmToken` de un solo uso.
