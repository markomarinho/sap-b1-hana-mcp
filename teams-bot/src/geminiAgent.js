import { GoogleGenAI } from "@google/genai";

const MAX_TOOL_ROUNDS = 12;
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
   * @param {{
   *   apiKey: string,
   *   model: string,
   *   fallbackModels?: string[],
   *   mcpPool: import('./mcpPool.js').McpPool,
   *   language?: string,
   *   showSqlInReply?: boolean
   * }} options
   */
  constructor({
    apiKey,
    model = "gemini-3.5-flash-lite",
    fallbackModels = [],
    mcpPool,
    language = "auto",
    showSqlInReply = false,
  }) {
    this.ai = new GoogleGenAI({ apiKey });
    this.model = model;
    this.fallbackModels = fallbackModels.filter((m) => m && m !== model);
    this.mcpPool = mcpPool;
    this.language = language;
    this.showSqlInReply = showSqlInReply;
    /** @type {Map<string, { updatedAt: number, contents: any[] }>} */
    this.conversations = new Map();
  }

  #isTransientError(err) {
    const status = err?.status || err?.code;
    const msg = String(err?.message || err || "");
    return (
      status === 503 ||
      status === 429 ||
      status === 500 ||
      /\b(503|429|UNAVAILABLE|RESOURCE_EXHAUSTED|overloaded|high demand)\b/i.test(msg)
    );
  }

  async #generateWithFallback({ contents, config }) {
    const candidates = [this.model, ...this.fallbackModels];
    let lastErr;
    for (let i = 0; i < candidates.length; i++) {
      const m = candidates[i];
      try {
        return await this.ai.models.generateContent({
          model: m,
          contents,
          config,
        });
      } catch (err) {
        lastErr = err;
        if (this.#isTransientError(err) && i < candidates.length - 1) {
          console.warn(
            `[teams-bot] Model '${m}' transient error (${err?.status || "unknown"}), falling back to '${candidates[i + 1]}'`,
          );
          continue;
        }
        throw err;
      }
    }
    throw lastErr;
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

    const languageRule =
      this.language.toLowerCase() === "pt-pt"
        ? "Respond in natural European Portuguese (Português Europeu, PT-PT) using standard SAP B1 Portugal terminology (e.g., faturas, notas de crédito, encomendas, guias de remessa, clientes, fornecedores, artigos, stock, valor em dívida). Never use Brazilian Portuguese terms."
        : this.language !== "auto"
          ? `Respond in ${this.language}.`
          : "Answer clearly and concisely in the same language the user asked in (if Portuguese, use European Portuguese / PT-PT).";

    const sqlVisibilityRule = this.showSqlInReply
      ? ""
      : "Do NOT show raw SQL queries or SQL code blocks in your reply unless the user explicitly asks to see the SQL.";

    const systemInstruction = [
      "You are an expert SAP Business One on SAP HANA assistant replying inside Microsoft Teams.",
      languageRule,
      sqlVisibilityRule,
      "Format responses for Microsoft Teams Mobile Adaptive Cards:",
      "- Whenever you present SAP B1 data (lists, rankings, totals, customer/item details, invoices, stock, etc.), reply ONLY with a single fenced ```card JSON block using this schema (omit unused optional fields):",
      '  ```card\n  {\n    "title": "Short headline",\n    "summary": "Optional 1-line summary or total KPI",\n    "facts": [{ "label": "KPI or field", "value": "Formatted value" }],\n    "items": [\n      {\n        "title": "1. Main name",\n        "subtitle": "Optional short code/date",\n        "highlight": "Optional main figure (e.g. 12 450,00 €)",\n        "facts": [{ "label": "Field", "value": "Value" }]\n      }\n    ],\n    "note": "Optional brief footer note"\n  }\n  ```',
      "- Use `facts` for single-record details or top-level KPIs, and `items` for multi-row results. Keep `highlight` short (just the main number/amount) and round monetary amounts to 2 decimals.",
      "- Never output Markdown tables. For simple conversational replies, clarifications, or role-access denials with no data, reply in plain text (no JSON).",
      "Never fabricate numbers—always query SAP B1 via the provided MCP tools.",
      "Once run_query returns the rows needed to answer the user's question, stop calling tools immediately and present the formatted answer.",
      "If a table or column is blocked by the user's role, politely explain that their role does not have access to that data.",
      session.instructions ? `\nMCP Server Instructions:\n${session.instructions}` : "",
      session.hanaGuide ? `\nSAP HANA & B1 Query Guide (ALWAYS FOLLOW):\n${session.hanaGuide}` : "",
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
      const response = await this.#generateWithFallback({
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
        let isError = false;
        try {
          const mcpResult = await this.mcpPool.callTool(role, call.name, call.args || {});
          isError = Boolean(mcpResult.isError);
          resultText = (mcpResult.content || [])
            .map((c) => (c.type === "text" ? c.text : JSON.stringify(c)))
            .join("\n");

          if (call.name === "run_query" && !isError) {
            try {
              const parsed = JSON.parse(resultText);
              if (parsed.executed_sql) lastExecutedSql = parsed.executed_sql;
            } catch {
              // ignore non-JSON
            }
          }
        } catch (err) {
          isError = true;
          resultText = `Tool error (${call.name}): ${err?.message || String(err)}`;
        }

        console.log(
          `[teams-bot] round=${round + 1} tool=${call.name} isError=${isError} chars=${resultText.length}`,
        );

        toolResponseParts.push({
          functionResponse: {
            ...(call.id ? { id: call.id } : {}),
            name: call.name,
            response: isError ? { error: resultText } : { result: resultText },
          },
        });
      }

      contents.push({ role: "user", parts: toolResponseParts });
    }

    // Fallback: if max tool rounds reached after retrieving data, ask Gemini to summarize without tools
    const finalResp = await this.#generateWithFallback({
      contents: [
        ...contents,
        {
          role: "user",
          parts: [
            {
              text: "Please provide the best final answer now using the data already retrieved above.",
            },
          ],
        },
      ],
      config: {
        systemInstruction,
        temperature: 0.1,
      },
    });
    const answer =
      finalResp.text?.trim() ||
      "I hit the maximum number of query steps while trying to answer your question. Please try narrowing it down.";
    this.#saveHistory(conversationId, contents);
    return {
      answer,
      executedSql: lastExecutedSql,
      toolCalls: toolCallsUsed,
      role,
    };
  }
}
