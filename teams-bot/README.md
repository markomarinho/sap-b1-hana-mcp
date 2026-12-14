# SAP B1 HANA — Microsoft Teams Bot (Gemini + MCP)

A lightweight Microsoft Teams bot that connects MS Teams users to **`sap-b1-hana-mcp`** using the **Google Gemini API**.

- **Zero HANA credentials on employee PCs:** SAP HANA credentials stay strictly on your server.
- **Per-user role enforcement:** Maps each Teams user's email (or Entra AAD Object ID) in `user_roles.yaml` to a role in `../metadata/roles.yaml` (`sales_rep`, `warehouse`, `finance`), maintaining one warm read-only `sap-b1-hana-mcp` process per role.
- **No firewall ports needed for HANA:** Expose only `POST /api/messages` over HTTPS using Caddy or Cloudflare Tunnel.

---

## Setup Guide

### 1. Install dependencies & configure `.env`

```bash
cd teams-bot
npm install
cp .env.example .env
cp user_roles.yaml.example user_roles.yaml
```

Edit `.env` and set:
- `GEMINI_API_KEY` (from Google AI Studio)
- `MICROSOFT_APP_ID`, `MICROSOFT_APP_PASSWORD`, `MICROSOFT_APP_TENANT_ID` (from Step 2)

Edit `user_roles.yaml` to map your team's Microsoft Teams emails to SAP B1 roles (`sales_rep`, `warehouse`, `finance`).

### 2. Register the Bot in Azure Portal

1. Go to **Azure Portal → Create a resource → Azure Bot** (Free F0 tier works great).
2. Choose **Single Tenant** (recommended for internal company bots).
3. Copy the **Microsoft App ID**, **Tenant ID**, and create a **Client Secret** (`MICROSOFT_APP_PASSWORD`).
4. Under **Configuration → Messaging endpoint**, set:
   ```text
   https://your-bot-domain.example.com/api/messages
   ```
5. Under **Channels**, enable **Microsoft Teams**.

### 3. Expose HTTPS via Caddy or Cloudflare Tunnel

Example Caddy block (proxies HTTPS to the bot listening on `127.0.0.1:3978`):

```caddyfile
your-bot-domain.example.com {
    reverse_proxy 127.0.0.1:3978
}
```

### 4. Upload the Teams App Package

1. Edit `teams-app/manifest.json` replacing `{{MICROSOFT_APP_ID}}` and `your-bot-domain.example.com`.
2. Add `color.png` (192x192) and `outline.png` (32x32) inside `teams-app/`.
3. Zip `manifest.json`, `color.png`, and `outline.png` into `sap-b1-assistant.zip`.
4. Upload in **Microsoft Teams → Apps → Manage your apps → Upload an app** (or via Teams Admin Center for your whole org).

---

## Running Locally or with Docker

### Native Node.js (uses the compiled Rust binary in `../target/release/sap-b1-hana-mcp`)

```bash
npm start
```

### Docker Compose

```bash
docker compose up -d --build
```

### Testing locally without Azure Bot credentials

Set `ENABLE_LOCAL_CHAT_API=true` in `.env`, start the server, and send a test question:

```bash
curl -X POST http://127.0.0.1:3978/api/chat \
  -H "Content-Type: application/json" \
  -d '{"email":"sales.rep@example.com","question":"Top 5 customers by net sales"}'
```
