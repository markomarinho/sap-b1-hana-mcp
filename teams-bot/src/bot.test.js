import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { UserRoleResolver } from "./userRoles.js";
import { sanitizeSchemaForGemini } from "./geminiAgent.js";
import { McpPool } from "./mcpPool.js";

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
