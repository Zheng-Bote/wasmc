import { get as getConfig } from "wasmcp:tool/config@0.3.0";
import { log as hostLog } from "wasmcp:tool/logging@0.3.0";

type AccessLevel = "read-only" | "mutating" | "destructive";

interface ToolInfo {
  name: string;
  description: string;
  inputSchema: string;
  outputSchema?: string;
  accessLevel: AccessLevel;
  idempotent: boolean;
  openWorld: boolean;
  supportsDryRun: boolean;
  requiresApproval: boolean;
}

interface InvocationContext {
  traceId: string;
  spanId: string;
  sessionId?: string;
  agentProfile?: string;
  dryRun: boolean;
}

interface ToolErrorPayload {
  code: string;
  message: string;
  retryable: boolean;
}

class WitToolError extends Error {
  payload: ToolErrorPayload;

  constructor(code: string, message: string, retryable: boolean) {
    super(message);
    this.payload = { code, message, retryable };
  }
}

// Module-level counter used to prove constitutional fresh-Store isolation across calls.
let moduleCallCount = 0;

const INSPECT_INPUT_SCHEMA = JSON.stringify({
  $schema: "https://json-schema.org/draft/2020-12/schema",
  type: "object",
  properties: {
    text: { type: "string", description: "UTF-8 text to inspect" },
    simulate_transient: {
      type: "boolean",
      description: "Optional flag to trigger a retryable ToolError",
    },
  },
  required: ["text"],
  additionalProperties: false,
});

const INSPECT_OUTPUT_SCHEMA = JSON.stringify({
  $schema: "https://json-schema.org/draft/2020-12/schema",
  type: "object",
  properties: {
    prefix: { type: "string" },
    words: { type: "integer" },
    lines: { type: "integer" },
    bytes: { type: "integer" },
    language: { type: "string" },
  },
  required: ["prefix", "words", "lines", "bytes", "language"],
  additionalProperties: false,
});

const FORMAT_INPUT_SCHEMA = JSON.stringify({
  $schema: "https://json-schema.org/draft/2020-12/schema",
  type: "object",
  properties: {
    title: { type: "string", description: "Note heading" },
    body: { type: "string", description: "Note body" },
  },
  required: ["title", "body"],
  additionalProperties: false,
});

const FORMAT_OUTPUT_SCHEMA = JSON.stringify({
  $schema: "https://json-schema.org/draft/2020-12/schema",
  type: "object",
  properties: {
    formatted: { type: "string" },
    dry_run: { type: "boolean" },
    applied: { type: "boolean" },
    session_id: { type: ["string", "null"] },
    call_count: { type: "integer" },
  },
  required: ["formatted", "dry_run", "applied", "session_id", "call_count"],
  additionalProperties: false,
});

export const tool = {
  getTools(): ToolInfo[] {
    return [
      {
        name: "ts_inspect_text",
        description:
          "Inspect text metrics from a non-Rust TypeScript WASI Preview 2 component",
        inputSchema: INSPECT_INPUT_SCHEMA,
        outputSchema: INSPECT_OUTPUT_SCHEMA,
        accessLevel: "read-only",
        idempotent: true,
        openWorld: false,
        supportsDryRun: false,
        requiresApproval: false,
      },
      {
        name: "ts_format_note",
        description:
          "Format a structured note with dry-run support and fresh-store counter verification",
        inputSchema: FORMAT_INPUT_SCHEMA,
        outputSchema: FORMAT_OUTPUT_SCHEMA,
        accessLevel: "mutating",
        idempotent: true,
        openWorld: false,
        supportsDryRun: true,
        requiresApproval: false,
      },
    ];
  },

  callTool(
    ctx: InvocationContext,
    toolName: string,
    inputJson: string,
  ): string {
    const args = JSON.parse(inputJson) as Record<string, unknown>;

    if (toolName === "ts_inspect_text") {
      if (args.simulate_transient === true) {
        throw new WitToolError(
          "TRANSIENT_DEMO",
          "simulated retryable error from TypeScript component",
          true,
        );
      }
      const text = typeof args.text === "string" ? args.text : "";
      if (text.trim().length === 0) {
        throw new WitToolError(
          "EMPTY_TEXT",
          "input `text` must not be empty",
          false,
        );
      }

      const prefix = getConfig("greeting_prefix") ?? "ts";
      hostLog("info", `ts_inspect_text invoked with prefix=${prefix}`);

      const words = text.trim().split(/\s+/).filter(Boolean).length;
      const lines = text.split("\n").length;
      const bytes = new TextEncoder().encode(text).length;

      return JSON.stringify({
        prefix,
        words,
        lines,
        bytes,
        language: "typescript",
      });
    }

    if (toolName === "ts_format_note") {
      moduleCallCount += 1;
      const title = typeof args.title === "string" ? args.title : "";
      const body = typeof args.body === "string" ? args.body : "";
      const prefix = getConfig("greeting_prefix") ?? "NOTE";

      hostLog(
        "info",
        `ts_format_note dry_run=${String(ctx.dryRun)} call_count=${String(moduleCallCount)}`,
      );

      return JSON.stringify({
        formatted: `[${prefix}] ${title}: ${body}`,
        dry_run: ctx.dryRun,
        applied: !ctx.dryRun,
        session_id: ctx.sessionId ?? null,
        call_count: moduleCallCount,
      });
    }

    throw new WitToolError("UNKNOWN_TOOL", `unknown tool \`${toolName}\``, false);
  },
};
