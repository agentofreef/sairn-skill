# Windows native Jcode turns — Kit 0.3.13

1. Make the installed Jcode responsible for model tool parsing, dispatch, tool results and continuation. Remove the Windows relay's workspace exchange, including its correction and fallback paths. Keep the separate synthetic provider probe independent.
2. Enforce the existing owner, conversation, checkout and access grants outside the model. Never grant the Jcode process unrestricted host tools. Preserve isolated command execution, private credentials and process-bound relay access. Fail closed if the authorized interface is unavailable.
3. Accept confirmed native tool history between the exact prompt and final reply. Scope saved state to the execution policy and reject incomplete or ambiguous turns. Keep delivery idempotency, local audit and no replay. No changes to public APIs, events, SQLite or grants.
4. Test real installed Jcode as a standard Windows user with disposable worktrees and a loopback provider. Cover tool use, follow-up, cold resume, denial, revocation and interruption. Check shared tests and version sync, and update the Windows guide and test harness. No live model calls, installation, release or pin changes.
