# Feature 023 Errors and Recovery

**Status:** target; error codes are promoted in the canonical schema by 023-T01.

| Condition | User-visible result | Durable/recovery behavior |
|---|---|---|
| Invalid endpoint or local executable | Inline validation, no Connect/Launch | No Connection side effect or process spawn |
| Blocked private/metadata address or unsafe redirect | Explain which endpoint policy blocked access | Denial record contains class and host-derived identity only; no request body |
| Missing or unsupported protocol revision | Connection stays disconnected/degraded with exact supported-version reason | No silent downgrade; configuration remains editable |
| TLS or OAuth failure | Reauthentication or connection repair state | SecretStore and ConnectionService own cleanup; no token in UI state or log |
| stdio process launch denied | Show executable/Environment policy reason | No fallback to unrestricted spawn; wait for observed process exit before close |
| Server exits or malformed response | Mark transport observation degraded; preserve user draft/answer | Invalidate the affected descriptor/session; no invocation from stale state |
| Tool schema too large/deep/invalid | Tool unavailable with validation reason | Never panic; no tool call or partial invocation |
| Grant missing/revoked | Needs You or denied state owned by Trust | No provider dispatch; stale UI refreshes the owner projection |
| Tool timeout before dispatch | Retry eligibility follows exact owner receipt | Exact request can be replayed only under idempotency contract |
| Tool timeout after possible dispatch | Show outcome unknown and reconciliation action | Invocation/Effect stays AMBIGUOUS/UNKNOWN; no blind retry |
| Duplicate request | Existing receipt/status displayed | Same request identity and body returns exact original receipt |
| Descriptor/profile changed | Mark capability stale and require review | Reject before dispatch, then refresh source descriptor |
| App resource missing/changed/digest mismatch | Keep semantic result and show App unavailable or changed | Require fresh fetch and explicit re-review; never substitute resource |
| Invalid AppBridge source, nonce, method or server identity | App action denied; explain it was blocked | No capability invocation is created for invalid frame envelope |
| App-triggered tool denial/failure | Show result/error in the App host and semantic transcript | Use same invocation/effect receipt and reconciliation as other calls |
| User closes App | Close view; keep Conversation/tool result | Does not cancel a separate Task or undo an already admitted Effect |
| Workspace switch, revoke or Runtime restart | Tear down frame and transport; reauthorize on return | No restored view reconnects or replays automatically |
| Tauri WebView isolation cannot be established | Feature remains unavailable on that release row | No weaker iframe/CSP fallback |

No error response includes token bytes, provider payloads, native process handles, App source, or unredacted command secrets. Unknown remains visible until the owning service resolves it.
