import type { IncomingMessage, ServerResponse } from "node:http";
import { handleCompanionHttp } from "./companion-http.js";
import { AssistantError } from "./assistant-settings.js";
import type { AssistantService } from "./assistant-service.js";
import { ADMIN_SCOPE, ASSISTANT_SCOPE, DESKTOP_SCOPE, SETTINGS_SCOPE } from "./auth.js";

function hasAssistantAccess(scopes: string[]): boolean {
  return scopes.includes(ASSISTANT_SCOPE) || scopes.includes(DESKTOP_SCOPE) || scopes.includes(ADMIN_SCOPE);
}

function hasSettingsAccess(scopes: string[]): boolean {
  return scopes.includes(SETTINGS_SCOPE) || scopes.includes(DESKTOP_SCOPE) || scopes.includes(ADMIN_SCOPE);
}

export async function handleAssistantHttp(
  req: IncomingMessage,
  res: ServerResponse,
  client: { clientId: string; scopes: string[] },
  service: AssistantService,
  readBody: (maxBytes?: number) => Promise<Record<string, unknown> | undefined>,
): Promise<void> {
  const send = (status: number, value: unknown) => {
    res.writeHead(status, { "content-type": "application/json" });
    res.end(JSON.stringify(value));
  };
  try {
    if (!hasAssistantAccess(client.scopes)) {
      throw new AssistantError(403, "assistant_scope_required");
    }
    const url = new URL(req.url ?? "/", "http://127.0.0.1");
    const path = url.pathname.slice("/v1/assistant".length);
    if (path.startsWith("/companion/") && service.companion && (await handleCompanionHttp(req, res, client, service.companion, readBody))) {
      return;
    }
    if (req.method === "GET" && path === "/snapshot") {
      send(200, service.snapshot());
      return;
    }
    if (req.method === "GET" && path === "/history") {
      const before = Number(url.searchParams.get("before") ?? Number.MAX_SAFE_INTEGER);
      if (!Number.isSafeInteger(before) || before < 1) throw new AssistantError(400, "cursor_invalid");
      send(200, service.history(before));
      return;
    }
    if (req.method === "GET" && path === "/settings") {
      send(200, service.settings());
      return;
    }
    const requestMatch = /^\/chat\/([A-Za-z0-9_-]{1,80})$/.exec(path);
    if (req.method === "GET" && requestMatch) {
      send(200, service.request(client.clientId, requestMatch[1]!));
      return;
    }
    if (req.method === "PUT" && path === "/settings" && !hasSettingsAccess(client.scopes)) {
      throw new AssistantError(403, "settings_scope_required");
    }
    if (req.method !== "POST" && req.method !== "PUT") {
      send(404, { error: "not_found" });
      return;
    }
    const body = await readBody();
    if (!body) return;
    if (req.method === "PUT" && path === "/settings") {
      send(200, service.updateSettings(body));
      return;
    }
    if (req.method === "POST" && path === "/chat") {
      send(200, service.submit(client.clientId, body));
      return;
    }
    if (req.method === "POST" && path === "/mutations") {
      if (body.action === "companion.snooze" && !hasSettingsAccess(client.scopes)) {
        throw new AssistantError(403, "settings_scope_required");
      }
      send(200, service.mutation(client.clientId, body));
      return;
    }
    if (req.method === "POST" && path === "/clear/preview") {
      send(200, service.preview(client.clientId, body.scope));
      return;
    }
    if (req.method === "POST" && path === "/clear") {
      send(200, service.clear(client.clientId, body.confirmationId));
      return;
    }
    send(404, { error: "not_found" });
  } catch (error) {
    if (error instanceof AssistantError) {
      send(error.status, { error: error.code });
      return;
    }
    throw error;
  }
}
