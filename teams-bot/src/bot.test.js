import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { UserRoleResolver } from "./userRoles.js";
import { sanitizeSchemaForGemini } from "./geminiAgent.js";
import { McpPool } from "./mcpPool.js";
import { buildAdaptiveCardFromAnswer } from "./adaptiveCard.js";

test("UserRoleResolver maps emails, AAD IDs, and enforces require_registered_user", () => {
  const tmpFile = path.join(os.tmpdir(), `roles-${Date.now()}.yaml`);
  fs.writeFileSync(
    tmpFile,
    `
require_registered_user: true
default_role: sales_rep
users:
  "alice@example.com": finance
  "bob-aad-123": warehouse
`,
  );

  try {
    const resolver = new UserRoleResolver(tmpFile);
    assert.deepEqual(resolver.resolve({ email: "ALICE@example.com" }), {
      allowed: true,
      role: "finance",
      matchedBy: "email",
    });
    assert.deepEqual(resolver.resolve({ aadObjectId: "bob-aad-123" }), {
      allowed: true,
      role: "warehouse",
      matchedBy: "aadObjectId",
    });
    const denied = resolver.resolve({ email: "stranger@example.com" });
    assert.equal(denied.allowed, false);
    assert.equal(denied.role, null);
  } finally {
    fs.unlinkSync(tmpFile);
  }
});

test("sanitizeSchemaForGemini converts nullable union types and strips unsupported JSON Schema keys", () => {
  const sanitized = sanitizeSchemaForGemini({
    $schema: "https://json-schema.org/draft/2020-12/schema",
    type: "object",
    properties: {
      sql: { type: "string", description: "SQL query" },
      max_rows: { type: ["integer", "null"], format: "uint", minimum: 0 },
    },
    required: ["sql"],
  });

  assert.equal(sanitized.type, "OBJECT");
  assert.equal(sanitized.$schema, undefined);
  assert.equal(sanitized.properties.sql.type, "STRING");
  assert.equal(sanitized.properties.max_rows.type, "INTEGER");
  assert.equal(sanitized.properties.max_rows.nullable, true);
  assert.equal(sanitized.properties.max_rows.format, undefined);
});

test("McpPool connects to sap-b1-hana-mcp in mock mode and enforces role restrictions", async () => {
  const binPath = fs.existsSync(path.resolve("../target/release/sap-b1-hana-mcp"))
    ? "../target/release/sap-b1-hana-mcp"
    : "../target/debug/sap-b1-hana-mcp";

  const pool = new McpPool({
    binPath,
    workdir: "..",
    mock: true,
  });

  try {
    const session = await pool.getSession("sales_rep");
    assert.ok(session.tools.length >= 9);

    // Allowed query succeeds
    const okRes = await pool.callTool("sales_rep", "run_query", {
      sql: 'SELECT "ItemCode", "OnHand" FROM "OITM"',
    });
    assert.equal(okRes.isError, false);

    // Restricted cost column is blocked
    const blockedRes = await pool.callTool("sales_rep", "run_query", {
      sql: 'SELECT "ItemCode", "AvgPrice" FROM "OITM"',
    });
    assert.equal(blockedRes.isError, true);
  } finally {
    await pool.closeAll();
  }
});

test("buildAdaptiveCardFromAnswer builds a mobile-friendly Adaptive Card from fenced card JSON", () => {
  const raw = [
    "```card",
    JSON.stringify({
      title: "Top Clientes",
      summary: "Total: 25 000,00 €",
      items: [
        {
          title: "1. Empresa Alpha",
          subtitle: "C001",
          highlight: "15 000,00 €",
          facts: [{ label: "Faturas", value: "5" }],
        },
        {
          title: "2. Empresa Beta",
          subtitle: "C002",
          highlight: "10 000,00 €",
          facts: [{ label: "Faturas", value: "3" }],
        },
      ],
      note: "Valores sem IVA.",
    }),
    "```",
  ].join("\n");

  const card = buildAdaptiveCardFromAnswer(raw, {
    executedSql: 'SELECT * FROM "OINV"',
    role: "finance",
    showSqlInReply: true,
  });

  assert.equal(card.type, "AdaptiveCard");
  assert.equal(card.version, "1.4");
  assert.equal(card.body[0].style, "emphasis");
  assert.equal(card.body[0].items[0].text, "Top Clientes");
  assert.equal(card.body[1].items[0].type, "ColumnSet");
  assert.equal(card.body[1].items[1].type, "FactSet");
  assert.equal(card.actions.length, 1);
  assert.equal(card.actions[0].type, "Action.ShowCard");
  assert.match(card.actions[0].title, /HANA SQL/);
});

test("buildAdaptiveCardFromAnswer puts overflow items into an expandable ShowCard action", () => {
  const items = Array.from({ length: 15 }, (_, i) => ({
    title: `${i + 1}. Artigo ${i + 1}`,
    highlight: `${(i + 1) * 10} un`,
  }));
  const card = buildAdaptiveCardFromAnswer(JSON.stringify({ title: "Stock", items }));

  assert.equal(card.actions.length, 1);
  assert.equal(card.actions[0].type, "Action.ShowCard");
  assert.equal(card.actions[0].title, "Ver mais (3)");
  assert.equal(card.actions[0].card.body.length, 3);
});

test("buildAdaptiveCardFromAnswer converts fallback Markdown tables into stacked FactSets", () => {
  const md = [
    "Resumo de vendas:",
    "",
    "| Cliente | Faturas | Total |",
    "| --- | --- | --- |",
    "| Empresa A | 4 | 1 200,00 € |",
    "| Empresa B | 2 | 800,00 € |",
  ].join("\n");

  const card = buildAdaptiveCardFromAnswer(md);
  assert.ok(card);
  assert.equal(card.type, "AdaptiveCard");
  assert.equal(card.body[0].items[0].text, "Resumo de vendas:");
  assert.equal(card.body[1].items[1].type, "FactSet");
  assert.deepEqual(card.body[1].items[1].facts, [
    { title: "Faturas", value: "4" },
    { title: "Total", value: "1 200,00 €" },
  ]);
});

test("buildAdaptiveCardFromAnswer returns null for plain conversational text without SQL", () => {
  const card = buildAdaptiveCardFromAnswer("O seu perfil não tem acesso a estes dados.");
  assert.equal(card, null);
});
