import { ActivityHandler, CardFactory, MessageFactory, TeamsInfo, TurnContext } from "botbuilder";
import { buildAdaptiveCardFromAnswer } from "./adaptiveCard.js";

/**
 * Microsoft Teams Bot handler that maps each Teams user to their SAP B1 MCP role
 * and answers natural-language data questions using Gemini + sap-b1-hana-mcp.
 */
export class SapB1TeamsBot extends ActivityHandler {
  /**
   * @param {{
   *   agent: import('./geminiAgent.js').GeminiSapAgent,
   *   roleResolver: import('./userRoles.js').UserRoleResolver,
   *   showSqlInReply?: boolean
   * }} options
   */
  constructor({ agent, roleResolver, showSqlInReply = true }) {
    super();
    this.agent = agent;
    this.roleResolver = roleResolver;
    this.showSqlInReply = showSqlInReply;

    this.onMessage(async (context, next) => {
      const rawText = TurnContext.removeRecipientMention(context.activity) || context.activity.text || "";
      const text = rawText.trim();
      if (!text) {
        await next();
        return;
      }

      const conversationId = context.activity.conversation?.id || context.activity.from?.id || "default";
      const identity = await this.#resolveTeamsIdentity(context);
      const access = this.roleResolver.resolve(identity);

      // Built-in slash commands
      if (text.toLowerCase() === "/whoami") {
        await context.sendActivity(
          `**User:** ${identity.email || identity.name || "Unknown"}\n` +
            `**AAD ID:** \`${identity.aadObjectId || "n/a"}\`\n` +
            `**Authorized:** ${access.allowed ? "Yes" : "No"}\n` +
            `**SAP B1 Role:** \`${access.role || "none"}\``,
        );
        await next();
        return;
      }

      if (text.toLowerCase() === "/reset") {
        this.agent.resetConversation(conversationId);
        await context.sendActivity("Conversation history cleared. Ask a fresh SAP B1 question!");
        await next();
        return;
      }

      if (text.toLowerCase() === "/help") {
        await context.sendActivity(
          "Ask me any question about SAP Business One data in plain language (e.g., *\"Top 10 customers by net sales this month\"* or *\"Open sales order backlog\"*).\n\n" +
            "**Commands:**\n" +
            "- `/whoami` — Check your assigned SAP B1 access role\n" +
            "- `/reset` — Clear conversation context",
        );
        await next();
        return;
      }

      if (!access.allowed) {
        await context.sendActivity(access.reason || "You are not authorized to query SAP B1 data.");
        await next();
        return;
      }

      // Show typing indicator while Gemini + HANA run
      await context.sendActivity({ type: "typing" });

      try {
        const result = await this.agent.ask({
          conversationId,
          role: access.role,
          question: text,
        });

        const card = buildAdaptiveCardFromAnswer(result.answer, {
          executedSql: result.executedSql,
          role: access.role,
          showSqlInReply: this.showSqlInReply,
        });

        if (card) {
          await context.sendActivity(MessageFactory.attachment(CardFactory.adaptiveCard(card)));
        } else {
          await context.sendActivity(result.answer);
        }
      } catch (err) {
        console.error("[teams-bot] Error answering Teams message:", err);
        await context.sendActivity(
          `Sorry, I hit an error while querying SAP B1: ${err?.message || "Unexpected error"}`,
        );
      }

      await next();
    });

    this.onMembersAdded(async (context, next) => {
      for (const member of context.activity.membersAdded || []) {
        if (member.id !== context.activity.recipient?.id) {
          await context.sendActivity(
            "Hello! I'm your **SAP Business One (SAP HANA)** assistant. Ask me for sales, inventory, orders, or customer insights in plain language, or type `/help`.",
          );
        }
      }
      await next();
    });
  }

  async #resolveTeamsIdentity(context) {
    const from = context.activity.from || {};
    let email = undefined;
    let aadObjectId = from.aadObjectId;
    let name = from.name;

    if (context.activity.channelId === "msteams" && from.id) {
      try {
        const member = await TeamsInfo.getMember(context, from.id);
        email = member?.email || member?.userPrincipalName;
        aadObjectId = member?.aadObjectId || aadObjectId;
        name = member?.name || name;
      } catch (err) {
        console.warn("[teams-bot] TeamsInfo.getMember failed, falling back to activity.from:", err?.message);
      }
    }

    return { email, aadObjectId, name };
  }
}
