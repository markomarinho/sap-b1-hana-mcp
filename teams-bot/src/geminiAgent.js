import { GoogleGenAI } from "@google/genai";

const MAX_TOOL_ROUNDS = 8;
const MAX_HISTORY_TURNS = 6;
const HISTORY_TTL_MS = 30 * 60 * 1000;

/**
 * Sanitize MCP JSON Schema into a Gemini-compatible OpenAPI/Schema subset.
 * Gemini rejects `$schema`, `additionalProperties`, union `type: ["string", "null"]`, and `format: "uint"`.
 */
export function sanitizeSchemaForGemini(schema) {
  if (!schema || typeof schema !== "object") return { type: "OBJECT", properties: {} };

  const out = {};
  if (Array.isArray(schema.type)) {
    const nonNull = schema.type.find((t) => t !== "null") || "string";
    out.type = nonNull.toUpperCase();
    if (schema.type.includes("null")) out.nullable = true;
  } else if (typeof schema.type === "string") {
    out.type = schema.type.toUpperCase();
  } else if (schema.properties) {
    out.type = "OBJECT";
  }

  if (typeof schema.description === "string") {
    out.description = schema.description;
  }

  if (Array.isArray(schema.enum)) {
    out.enum = schema.enum;
  }

  if (schema.properties && typeof schema.properties === "object") {
    out.properties = {};
    for (const [key, val] of Object.entries(schema.properties)) {
      out.properties[key] = sanitizeSchemaForGemini(val);
    }
  }

  if (Array.isArray(schema.required) && schema.required.length > 0) {
    out.required = schema.required;
  }

  if (schema.items) {
    out.items = sanitizeSchemaForGemini(schema.items);
  }

  return out;
}

export function mcpToolsToGeminiDeclarations(mcpTools) {
  return mcpTools.map((tool) => ({
    name: tool.name,
    description: tool.description || tool.name,
    parameters: sanitizeSchemaForGemini(tool.inputSchema),
  }));
}

export class GeminiSapAgent {
  /**
   * @param {{ apiKey: string, model: string, mcpPool: import('./mcpPool.js').McpPool }} options
   */
  constructor({ apiKey, model = "gemini-2.5-flash", mcpPool }) {
    this.ai = new GoogleGenAI({ apiKey });
    this.model = model;
    this.mcpPool = mcpPool;
    /** @type {Map<string, { updatedAt: number, contents: any[] }>} */
    this.conversations = new Map();
  }

  resetConversation(conversationId) {
    this.conversations.delete(conversationId);
  }

  #getHistory(conversationId) {
    const now = Date.now();
    const entry = this.conversations.get(conversationId);
    if (!entry || now - entry.updatedAt > HISTORY_TTL_MS) {
      return [];
    }
    return entry.contents;
  }

  #saveHistory(conversationId, contents) {
    // Keep only recent user/model turns (simple bound on array length)
    const maxItems = MAX_HISTORY_TURNS * 4;
    const trimmed = contents.length > maxItems ? contents.slice(contents.length - maxItems) : contents;
    this.conversations.set(conversationId, { updatedAt: Date.now(), contents: trimmed });
  }

  /**
   * Ask a natural-language SAP B1 question as a specific role.
   */
  async ask({ conversationId, role, question }) {
    const session = await this.mcpPool.getSession(role);
    const functionDeclarations = mcpToolsToGeminiDeclarations(session.tools);

    const systemInstruction = [
      "You are an expert SAP Business One on SAP HANA assistant replying inside Microsoft Teams.",
      "Answer clearly and concisely in the same language the user asked in (Portuguese, English, Spanish, etc.).",
      "Always format tabular results cleanly using Markdown tables when appropriate, and round monetary amounts to 2 decimals.",
      "Never fabricate numbers—always query SAP B1 via the provided MCP tools.",
      "If a table or column is blocked by the user's role, politely explain that their role does not have access to that data.",
      session.instructions ? `\nMCP Server Instructions:\n${session.instructions}` : "",
    ]
      .filter(Boolean)
      .join("\n");

    const contents = [
      ...this.#getHistory(conversationId),
      { role: "user", parts: [{ text: question }] },
    ];

    let lastExecutedSql = null;
    const toolCallsUsed = [];

    for (let round = 0; round < MAX_TOOL_ROUNDS; round++) {
      const response = await this.ai.models.generateContent({
        model: this.model,
        contents,
        config: {
          systemInstruction,
          tools: [{ functionDeclarations }],
          temperature: 0.1,
        },
      });

      const candidate = response.candidates?.[0];
      const modelContent = candidate?.content;
      if (modelContent) {
        contents.push(modelContent);
      }

      const fnCalls = response.functionCalls;
      if (!fnCalls || fnCalls.length === 0) {
        const answer =
          response.text?.trim() ||
          "I couldn't generate an answer for that question. Please try rephrasing.";
        this.#saveHistory(conversationId, contents);
        return {
          answer,
          executedSql: lastExecutedSql,
          toolCalls: toolCallsUsed,
          role,
        };
      }

      const toolResponseParts = [];
      for (const call of fnCalls) {
        toolCallsUsed.push(call.name);
        let resultText;
        try {
          const mcpResult = await this.mcpPool.callTool(role, call.name, call.args || {});
          resultText = (mcpResult.content || [])
            .map((c) => (c.type === "text" ? c.text : JSON.stringify(c)))
            .join("\n");

          if (call.name === "run_query" && !mcpResult.isError) {
            try {
              const parsed = JSON.parse(resultText);
              if (parsed.executed_sql) lastExecutedSql = parsed.executed_sql;
            } catch {
              // ignore non-JSON
            }
          }
        } catch (err) {
          resultText = `Tool error (${call.name}): ${err?.message || String(err)}`;
        }

        toolResponseParts.push({
          functionResponse: {
            name: call.name,
            response: { result: resultText },
          },
        });
      }

      contents.push({ role: "user", parts: toolResponseParts });
    }

    return {
      answer:
        "I hit the maximum number of query steps while trying to answer your question. Please try narrowing it down.",
      executedSql: lastExecutedSql,
      toolCalls: toolCallsUsed,
      role,
    };
  }
}
