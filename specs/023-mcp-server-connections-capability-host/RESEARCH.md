# Feature 023 Research

**Status:** TARGET evidence reviewed 2026-11-26; implementation/library choice remains open until T01.

## Pinned protocol sources

- MCP Core current revision: 2026-07-28. It has a stateless request model and revised Streamable HTTP headers. Earlier handshake-era versions remain a compatibility era and require explicit negotiation. Do not describe all versions as one initialize exchange.
- MCP transport: official stdio and Streamable HTTP. The older HTTP+SSE transport is deprecated in the 2026-07-28 release and is not an automatic fallback.
- MCP authorization: HTTP OAuth is distinct from stdio. stdio credential values are configured for the child environment; this does not justify sending them to a model or logging them.
- MCP Apps extension: stable version 2026-01-26, independent of MCP Core. Tool metadata links a ui:// resource; App-originated server tools/resources remain on the same server connection. It defines lifecycle, host context, display modes, ui/message and ui/update-model-context.
- ACP: v1 is the current published stable protocol and v2 remains preview at this checkpoint. ACP session setup may carry MCP server configuration, but does not promise a universal permission or UI model. Codex App Server is a separate protocol.

## Verified source observations

- The active Rust ACP client is hand-written JSON-RPC, advertises protocol integer 1, supplies mcpServers: [], and has no production dispatch caller.
- The Tauri daemon currently serves MCP App frame and message routes. The frame is sourced from an observed MCP skill host and request-supplied policy; the route does not fetch a tool-linked ui:// resource or bind a real Connection/CapabilityInvocation. The message path validates and normalizes a bridge request but does not dispatch it.
- The UI has no MCP App host or renderer. The stale `MCP_APP` branch has been removed from the canonical RichPresentation schema because AC-006 and the Rust/TypeScript validators reject it; the generic PresentationItem discriminator remains read-projection vocabulary only. A real MCP App still requires Feature 023's separate tool-originated Workbench host and Feature 008's packaged sandboxed iframe path.
- Feature 013 LiteSPM package lifecycle is deferred. Feature 006 is a single golden connection and does not currently establish generic server transport.
- CONNECTORS-WORKFLOWS.md already contains the accepted target MCP-first strategy and shared Connection/CapabilityBroker boundary. Feature 023 makes an implementation owner package; it must reuse that strategy rather than inventing a second connector system.

## Alternatives and decisions

| Choice | Decision | Reason |
|---|---|---|
| Treat ACP as universal app UI | Reject | ACP is agent communication; MCP Apps is a separate UI extension and both require host validation. |
| Reuse LiteSPM deferred install path for every MCP server | Reject | It would make unrelated user-supplied connections depend on the deferred package lifecycle and violate package ownership. |
| Store a second generic MCP Connection state machine | Reject | The existing Connection aggregate and Feature 006 ConnectionService own identity, auth and revoke. |
| Let iframe invoke arbitrary tools | Reject | Every call returns to Connection and CapabilityInvocation/Effect owners; same-server binding is mandatory. |
| Put App tree inside RichPresentation | Reject | MCP Apps carry executable untrusted UI resources; RichPresentation is declarative, canonical and closed. |
| Automatically forward model-context updates | Reject | Makes hidden context injection; stage a visible proposal instead. |
| Choose Rust client library before protocol review | Defer to T01 | Inspect maintenance, license, current/legacy version support, transport cancellation, streaming, security advisories and Windows/Linux behavior, then pin source and lockfile. |

## Official references

- [MCP 2026-07-28 specification announcement](https://blog.modelcontextprotocol.io/posts/2026-07-28/)
- [MCP transports 2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports)
- [MCP authorization 2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization)
- [MCP Roots 2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28/client/roots)
- [MCP Apps 2026-01-26](https://github.com/modelcontextprotocol/ext-apps/blob/main/specification/2026-01-26/apps.mdx)
- [ACP session setup](https://agentclientprotocol.com/protocol/session-setup)
- [Connectors and workflows target](../../docs/CONNECTORS-WORKFLOWS.md)
