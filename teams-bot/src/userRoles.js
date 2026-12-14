import fs from "node:fs";
import yaml from "js-yaml";

/**
 * Loads Teams user -> SAP B1 MCP role mapping from YAML.
 * Supports lookup by lowercase email or Microsoft Entra AAD Object ID.
 */
export class UserRoleResolver {
  constructor(filePath) {
    this.filePath = filePath;
    this.config = this.#load();
  }

  #load() {
    if (!this.filePath || !fs.existsSync(this.filePath)) {
      return {
        require_registered_user: false,
        default_role: "sales_rep",
        users: {},
      };
    }
    const raw = fs.readFileSync(this.filePath, "utf8");
    const parsed = yaml.load(raw) || {};
    const normalizedUsers = {};
    for (const [k, v] of Object.entries(parsed.users || {})) {
      if (typeof v === "string" && v.trim()) {
        normalizedUsers[k.trim().toLowerCase()] = v.trim();
      }
    }
    return {
      require_registered_user: Boolean(parsed.require_registered_user),
      default_role: parsed.default_role ? String(parsed.default_role).trim() : null,
      users: normalizedUsers,
    };
  }

  /**
   * Resolve role for a Teams user.
   * @param {{ email?: string, aadObjectId?: string }} identity
   * @returns {{ allowed: boolean, role: string | null, matchedBy?: string, reason?: string }}
   */
  resolve({ email, aadObjectId } = {}) {
    const emailKey = email?.trim().toLowerCase();
    const aadKey = aadObjectId?.trim().toLowerCase();

    if (emailKey && this.config.users[emailKey]) {
      return { allowed: true, role: this.config.users[emailKey], matchedBy: "email" };
    }
    if (aadKey && this.config.users[aadKey]) {
      return { allowed: true, role: this.config.users[aadKey], matchedBy: "aadObjectId" };
    }

    if (this.config.require_registered_user) {
      return {
        allowed: false,
        role: null,
        reason:
          "Your Microsoft Teams account is not registered for SAP B1 access. Please ask your administrator to add your email to user_roles.yaml.",
      };
    }

    return {
      allowed: true,
      role: this.config.default_role || null,
      matchedBy: "default",
    };
  }
}
