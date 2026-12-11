#![allow(missing_debug_implementations)]

wasmtime::component::bindgen!({
    path: "../../wit/wasmcp-tool.wit",
    world: "wasmcp-host-tool",
    imports: { default: async },
    exports: { default: async },
});

pub mod agent_bindings {
    #![allow(missing_debug_implementations)]

    wasmtime::component::bindgen!({
        path: "../../wit/wasmcp-agent.wit",
        world: "wasmcp-agent",
        imports: { default: async },
        exports: { default: async },
    });
}
