import "dotenv/config";
import express from "express";
import {
  CloudAdapter,
  ConfigurationBotFrameworkAuthentication,
} from "botbuilder";
import { GeminiSapAgent } from "./geminiAgent.js";
import { McpPool } from "./mcpPool.js";
import { SapB1TeamsBot } from "./teamsBot.js";
import { UserRoleResolver } from "./userRoles.js";

const PORT = Number.parseInt(process.env.PORT || "3978", 10);
const GEMINI_API_KEY = process.env.GEMINI_API_KEY || "";
const GEMINI_MODEL = process.env.GEMINI_MODEL || "gemini-3.5-flash-lite";
const GEMINI_FALLBACK_MODELS = (process.env.GEMINI_FALLBACK_MODELS || "")
  .split(",")
  .map((s) => s.trim())
  .filter(Boolean);
const MCP_BIN_PATH = process.env.MCP_BIN_PATH || "../target/release/sap-b1-hana-mcp";
const MCP_WORKDIR = process.env.MCP_WORKDIR || "..";
const MCP_MOCK = process.env.MCP_MOCK === "true";
const USER_ROLES_FILE = process.env.USER_ROLES_FILE || "./user_roles.yaml";
const SHOW_SQL_IN_REPLY = process.env.SHOW_SQL_IN_REPLY === "true";
const BOT_LANGUAGE = process.env.BOT_LANGUAGE || "auto";
const ENABLE_LOCAL_CHAT_API = process.env.ENABLE_LOCAL_CHAT_API === "true";

if (!GEMINI_API_KEY) {
  console.warn("[teams-bot] WARNING: GEMINI_API_KEY is not set. Chat requests will fail until configured.");
}

const roleResolver = new UserRoleResolver(USER_ROLES_FILE);
const mcpPool = new McpPool({
  binPath: MCP_BIN_PATH,
  workdir: MCP_WORKDIR,
  mock: MCP_MOCK,
});
const agent = new GeminiSapAgent({
  apiKey: GEMINI_API_KEY,
  model: GEMINI_MODEL,
  fallbackModels: GEMINI_FALLBACK_MODELS,
  mcpPool,
  language: BOT_LANGUAGE,
  showSqlInReply: SHOW_SQL_IN_REPLY,
});
const bot = new SapB1TeamsBot({
  agent,
  roleResolver,
  showSqlInReply: SHOW_SQL_IN_REPLY,
});

const botFrameworkAuth = new ConfigurationBotFrameworkAuthentication({
  MicrosoftAppType: process.env.MICROSOFT_APP_TYPE || "SingleTenant",
  MicrosoftAppId: process.env.MICROSOFT_APP_ID || "",
  MicrosoftAppPassword: process.env.MICROSOFT_APP_PASSWORD || "",
  MicrosoftAppTenantId: process.env.MICROSOFT_APP_TENANT_ID || "",
});
const adapter = new CloudAdapter(botFrameworkAuth);

adapter.onTurnError = async (context, error) => {
  console.error("[teams-bot] Unhandled turn error:", error);
  await context.sendActivity("Sorry, an internal error occurred while processing your request.");
};

const app = express();
app.use(express.json({ limit: "2mb" }));

app.get("/health", (_req, res) => {
  res.json({
    ok: true,
    service: "sap-b1-hana-teams-bot",
    model: GEMINI_MODEL,
    mock: MCP_MOCK,
  });
});

// Standard Azure Bot Service / Microsoft Teams webhook endpoint
app.post("/api/messages", async (req, res) => {
  const started = Date.now();
  const actType = req.body?.type || "unknown";
  const channel = req.body?.channelId || "unknown";
  console.log(`[teams-bot] POST /api/messages type=${actType} channel=${channel}`);
  res.on("finish", () => {
    console.log(
      `[teams-bot] POST /api/messages -> ${res.statusCode} (${Date.now() - started}ms)`,
    );
  });
  try {
    await adapter.process(req, res, (context) => bot.run(context));
  } catch (err) {
    console.error("[teams-bot] adapter.process error:", err?.message || err);
    if (!res.headersSent) {
      res.status(err?.statusCode || 400).json({ error: err?.message || "Bot processing error" });
    }
  }
});

// Optional local testing endpoint (disabled by default in production)
if (ENABLE_LOCAL_CHAT_API) {
  app.post("/api/chat", async (req, res) => {
    try {
      const { email, question, conversationId = "local-dev" } = req.body || {};
      if (!question) {
        return res.status(400).json({ ok: false, error: "question is required" });
      }
      const access = roleResolver.resolve({ email });
      if (!access.allowed) {
        return res.status(403).json({ ok: false, error: access.reason });
      }
      const result = await agent.ask({
        conversationId,
        role: access.role,
        question,
      });
      res.json({ ok: true, ...result });
    } catch (err) {
      res.status(500).json({ ok: false, error: err?.message || String(err) });
    }
  });
}

const server = app.listen(PORT, () => {
  console.log(
    `[teams-bot] Listening on http://0.0.0.0:${PORT} (POST /api/messages, model=${GEMINI_MODEL}, mock=${MCP_MOCK})`,
  );
});

async function shutdown() {
  console.log("[teams-bot] Shutting down...");
  server.close();
  await mcpPool.closeAll();
  process.exit(0);
}

process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);
