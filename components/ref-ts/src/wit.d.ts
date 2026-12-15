declare module "wasmcp:tool/config@0.4.0" {
  export function get(key: string): string | undefined;
  export function isSet(key: string): boolean;
}

declare module "wasmcp:tool/logging@0.4.0" {
  export type Level = "debug" | "info" | "warn" | "error";
  export function log(level: Level, message: string): void;
}
