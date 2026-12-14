import path from "node:path";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";

/**
 * Maintains one warm `sap-b1-hana-mcp` stdio process per role (e.g., sales_rep, warehouse, finance).
 * Automatically restarts a process if it crashes or closes unexpectedly.
 */
export class McpPool {
  /**
   * @param {{ binPath: string, workdir: string, mock?: boolean }} options
   */
  constructor({ binPath, workdir, mock = false }) {
    this.binPath = path.resolve(binPath);
    this.workdir = path.resolve(workdir);
    this.mock = Boolean(mock);
    /** @type {Map<string, Promise<{ client: Client, transport: StdioClientTransport, tools: any[], instructions: string }>>} */
    this.sessions = new Map();
  }

  async getSession(role) {
    const key = role || "__unrestricted__";
    if (!this.sessions.has(key)) {
      const promise = this.#spawn(role).catch((err) => {
        this.sessions.delete(key);
        throw err;
      });
      this.sessions.set(key, promise);
    }
    return this.sessions.get(key);
  }

  async #spawn(role) {
    const args = [];
    if (this.mock) args.push("--mock");
    if (role) args.push("--role", role);

    const transport = new StdioClientTransport({
      command: this.binPath,
      args,
      cwd: this.workdir,
      env: {
        ...process.env,
        B1_MCP_MOCK: this.mock ? "true" : "false",
      },
      stderr: "pipe",
    });

    const client = new Client(
      { name: "sap-b1-hana-teams-bot", version: "0.1.0" },
      { capabilities: {} },
    );

    const key = role || "__unrestricted__";
    transport.onclose = () => {
      this.sessions.delete(key);
    };

    await client.connect(transport);
    const listResp = await client.listTools();
    const instructions = client.getInstructions?.() || "";

    // Preload the HANA SQL & custom B1 rules guide once per role session
    let hanaGuide = "";
    try {
      const guideResp = await client.callTool({ name: "get_hana_sql_guide", arguments: {} });
      hanaGuide = (guideResp.content || [])
        .map((c) => (c.type === "text" ? c.text : ""))
        .join("\n")
        .trim();
    } catch {
      // Ignore if tool unavailable
    }

    return {
      client,
      transport,
      tools: listResp.tools || [],
      instructions,
      hanaGuide,
    };
  }

  async callTool(role, name, args) {
    const session = await this.getSession(role);
    return session.client.callTool({ name, arguments: args || {} });
  }

  async closeAll() {
    const entries = Array.from(this.sessions.values());
    this.sessions.clear();
    for (const p of entries) {
      try {
        const s = await p;
        await s.client.close();
      } catch {
        // Ignore shutdown errors
      }
    }
  }
}
