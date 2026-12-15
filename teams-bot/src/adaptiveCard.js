const MAX_VISIBLE_ITEMS = 12;
const MAX_TOTAL_ITEMS = 40;

/**
 * Safely convert any value to a trimmed display string.
 */
function toStr(val) {
  if (val === null || val === undefined) return "";
  return String(val).trim();
}

/**
 * Normalize an array of { label|title|key, value } into Adaptive Card FactSet facts.
 */
function normalizeFacts(rawFacts) {
  if (!Array.isArray(rawFacts)) return [];
  const facts = [];
  for (const f of rawFacts) {
    if (!f || typeof f !== "object") continue;
    const title = toStr(f.label ?? f.title ?? f.key);
    const value = toStr(f.value);
    if (title || value) {
      facts.push({ title: title || "-", value: value || "-" });
    }
  }
  return facts;
}

/**
 * Build a single item Container for an Adaptive Card.
 */
function buildItemContainer(item, index) {
  const title = toStr(item.title ?? item.name);
  const subtitle = toStr(item.subtitle ?? item.code);
  const highlight = toStr(item.highlight ?? item.value);
  const facts = normalizeFacts(item.facts);

  const containerItems = [];

  if (title || subtitle || highlight) {
    const leftItems = [];
    if (title) {
      leftItems.push({
        type: "TextBlock",
        text: title,
        weight: "Bolder",
        wrap: true,
        spacing: "None",
      });
    }
    if (subtitle) {
      leftItems.push({
        type: "TextBlock",
        text: subtitle,
        size: "Small",
        isSubtle: true,
        wrap: true,
        spacing: "None",
      });
    }

    if (highlight) {
      containerItems.push({
        type: "ColumnSet",
        spacing: "None",
        columns: [
          {
            type: "Column",
            width: "stretch",
            items: leftItems,
          },
          {
            type: "Column",
            width: "auto",
            verticalContentAlignment: "Top",
            items: [
              {
                type: "TextBlock",
                text: highlight,
                weight: "Bolder",
                color: "Accent",
                horizontalAlignment: "Right",
                wrap: true,
                spacing: "None",
              },
            ],
          },
        ],
      });
    } else if (leftItems.length > 0) {
      containerItems.push(...leftItems);
    }
  }

  if (facts.length > 0) {
    containerItems.push({
      type: "FactSet",
      spacing: "Small",
      facts,
    });
  }

  return {
    type: "Container",
    separator: index > 0,
    spacing: index === 0 ? "Medium" : "Small",
    items: containerItems,
  };
}

/**
 * Extract a structured card JSON object from the model's answer if present.
 * Accepts raw JSON or a fenced ```card / ```json block.
 */
export function parseCardPayload(rawText) {
  if (!rawText || typeof rawText !== "string") return null;
  const trimmed = rawText.trim();

  let jsonCandidate = null;
  const fenceMatch = trimmed.match(/```(?:card|json)?\s*\n?([\s\S]*?)```/i);
  if (fenceMatch) {
    jsonCandidate = fenceMatch[1].trim();
  } else if (trimmed.startsWith("{") && trimmed.endsWith("}")) {
    jsonCandidate = trimmed;
  }

  if (!jsonCandidate) return null;

  try {
    const parsed = JSON.parse(jsonCandidate);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
    const hasContent =
      Boolean(toStr(parsed.title)) ||
      Boolean(toStr(parsed.summary)) ||
      (Array.isArray(parsed.facts) && parsed.facts.length > 0) ||
      (Array.isArray(parsed.items) && parsed.items.length > 0);
    return hasContent ? parsed : null;
  } catch {
    return null;
  }
}

/**
 * Parse a Markdown table (if the model falls back to emitting one) into a structured card payload
 * so mobile users never have to scroll horizontally.
 */
export function parseMarkdownTableFallback(rawText) {
  if (!rawText || typeof rawText !== "string") return null;
  const lines = rawText.split(/\r?\n/);

  let tableStart = -1;
  for (let i = 0; i < lines.length - 1; i++) {
    if (lines[i].includes("|") && /^\s*\|?[\s:-]+\|[\s|:-]*$/.test(lines[i + 1])) {
      tableStart = i;
      break;
    }
  }
  if (tableStart === -1) return null;

  const splitRow = (line) =>
    line
      .trim()
      .replace(/^\|/, "")
      .replace(/\|$/, "")
      .split("|")
      .map((cell) => cell.trim());

  const headers = splitRow(lines[tableStart]);
  if (headers.length < 2) return null;

  const rows = [];
  let tableEnd = tableStart + 2;
  while (tableEnd < lines.length && lines[tableEnd].includes("|") && lines[tableEnd].trim() !== "") {
    const cells = splitRow(lines[tableEnd]);
    if (cells.length >= 2) rows.push(cells);
    tableEnd++;
  }
  if (rows.length === 0) return null;

  const beforeText = lines.slice(0, tableStart).join("\n").trim();
  const afterText = lines.slice(tableEnd).join("\n").trim();

  const items = rows.map((cells, idx) => {
    const facts = [];
    for (let c = 1; c < headers.length; c++) {
      const val = cells[c] ?? "";
      if (val !== "") {
        facts.push({ label: headers[c], value: val });
      }
    }
    return {
      title: `${idx + 1}. ${cells[0] || "-"}`,
      facts,
    };
  });

  return {
    summary: beforeText || undefined,
    items,
    note: afterText || undefined,
  };
}

/**
 * Build a Microsoft Teams Adaptive Card (v1.4) optimized for narrow mobile screens.
 * Returns null if the response is plain conversational text without structured data or SQL.
 *
 * @param {string} rawAnswer
 * @param {{ executedSql?: string | null, role?: string | null, showSqlInReply?: boolean }} [options]
 * @returns {object | null}
 */
export function buildAdaptiveCardFromAnswer(rawAnswer, options = {}) {
  const { executedSql = null, role = null, showSqlInReply = false } = options;

  let payload = parseCardPayload(rawAnswer);
  if (!payload) {
    payload = parseMarkdownTableFallback(rawAnswer);
  }

  // Plain conversational text with no structured card payload and no SQL to attach
  if (!payload) {
    if (showSqlInReply && executedSql) {
      payload = { summary: toStr(rawAnswer) };
    } else {
      return null;
    }
  }

  const body = [];
  const actions = [];

  const title = toStr(payload.title);
  const summary = toStr(payload.summary);
  const topFacts = normalizeFacts(payload.facts);
  const rawItems = Array.isArray(payload.items) ? payload.items.slice(0, MAX_TOTAL_ITEMS) : [];
  const note = toStr(payload.note);

  // Header / summary banner
  if (title || summary) {
    const headerItems = [];
    if (title) {
      headerItems.push({
        type: "TextBlock",
        text: title,
        size: "Medium",
        weight: "Bolder",
        wrap: true,
        spacing: "None",
      });
    }
    if (summary) {
      headerItems.push({
        type: "TextBlock",
        text: summary,
        wrap: true,
        spacing: title ? "Small" : "None",
      });
    }
    body.push({
      type: "Container",
      style: "emphasis",
      bleed: true,
      items: headerItems,
    });
  }

  // Top-level KPI / single-record facts
  if (topFacts.length > 0) {
    body.push({
      type: "FactSet",
      spacing: "Medium",
      facts: topFacts,
    });
  }

  // Stacked mobile-friendly item cards
  if (rawItems.length > 0) {
    const visibleItems = rawItems.slice(0, MAX_VISIBLE_ITEMS);
    const overflowItems = rawItems.slice(MAX_VISIBLE_ITEMS);

    for (let i = 0; i < visibleItems.length; i++) {
      body.push(buildItemContainer(visibleItems[i], i));
    }

    if (overflowItems.length > 0) {
      actions.push({
        type: "Action.ShowCard",
        title: `Ver mais (${overflowItems.length})`,
        card: {
          type: "AdaptiveCard",
          body: overflowItems.map((item, idx) => buildItemContainer(item, idx)),
        },
      });
    }
  }

  // Footer note
  const truncationNote =
    Array.isArray(payload.items) && payload.items.length > MAX_TOTAL_ITEMS
      ? `A mostrar os primeiros ${MAX_TOTAL_ITEMS} de ${payload.items.length} registos.`
      : "";
  const combinedNote = [note, truncationNote].filter(Boolean).join(" ");
  if (combinedNote) {
    body.push({
      type: "TextBlock",
      text: combinedNote,
      size: "Small",
      isSubtle: true,
      wrap: true,
      separator: true,
      spacing: "Medium",
    });
  }

  // Optional expandable SQL drawer
  if (showSqlInReply && executedSql) {
    actions.push({
      type: "Action.ShowCard",
      title: `HANA SQL (${role || "unrestricted"})`,
      card: {
        type: "AdaptiveCard",
        body: [
          {
            type: "TextBlock",
            text: executedSql,
            fontType: "Monospace",
            size: "Small",
            wrap: true,
          },
        ],
      },
    });
  }

  const card = {
    type: "AdaptiveCard",
    $schema: "http://adaptivecards.io/schemas/adaptive-card.json",
    version: "1.4",
    msteams: {
      width: "Full",
    },
    body,
  };

  if (actions.length > 0) {
    card.actions = actions;
  }

  return card;
}
