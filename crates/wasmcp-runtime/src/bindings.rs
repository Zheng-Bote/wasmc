#![allow(missing_debug_implementations)]

wasmtime::component::bindgen!({
    path: "../../wit/wasmcp-tool.wit",
    world: "wasmcp-host-tool",
    imports: { default: async },
    exports: { default: async },
});

/// The frozen ABI `wasmcp:tool@0.3.0` (ADR 0013).
pub mod tool_v03_bindings {
    #![allow(missing_debug_implementations)]

    wasmtime::component::bindgen!({
        path: "../../wit/wasmcp-tool-0.3.wit",
        world: "wasmcp-host-tool",
        imports: { default: async },
        exports: { default: async },
    });
}

pub mod agent_bindings {
    #![allow(missing_debug_implementations)]

    wasmtime::component::bindgen!({
        path: "../../wit/wasmcp-agent.wit",
        world: "wasmcp-agent",
        imports: { default: async },
        exports: { default: async },
    });
}
