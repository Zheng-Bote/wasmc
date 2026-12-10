import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { componentize } from "@bytecodealliance/componentize-js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "../..");
const jsSource = await readFile(path.join(__dirname, "dist/index.js"), "utf8");
const witPath = path.join(repoRoot, "wit/wasmcp-tool.wit");

const { component } = await componentize({
  sourcePath: path.join(__dirname, "dist/index.js"),
  jsSource,
  witPath,
  worldName: "wasmcp-tool",
  disableFeatures: ["http", "fetch-event", "clocks", "random", "stdio"],
});

const outDir = path.join(repoRoot, "target/wasm-components");
await mkdir(outDir, { recursive: true });
const outPath = path.join(outDir, "wasmcp_ref_ts.wasm");
await writeFile(outPath, component);
console.log(`built ${outPath} (${component.byteLength} bytes)`);
