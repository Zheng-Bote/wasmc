#![allow(missing_debug_implementations)]

wasmtime::component::bindgen!({
    path: "../../wit/wasmcp-tool.wit",
    world: "wasmcp-sqlite-tool",
    imports: { default: async },
    exports: { default: async },
});
