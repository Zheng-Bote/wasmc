declare module "wasmcp:tool/config@0.3.0" {
  export function get(key: string): string | undefined;
}

declare module "wasmcp:tool/logging@0.3.0" {
  export type Level = "debug" | "info" | "warn" | "error";
  export function log(level: Level, message: string): void;
}
