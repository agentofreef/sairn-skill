# Windows tool replies — Kit 0.3.12

A Windows turn recorded HTTP 200, one tool start and `TOOL_CALL_INVALID`.
The old record cannot identify the specific rejected field. Use synthetic data, not a replay.

1. Reproduce a follow-up with repeated metadata and interleaved calls. Assemble complete, bounded calls by index, validate the whole batch before dispatch, and only batch directory listings and file reads. Keep the 12-call budget, authorization and isolation unchanged.
2. For an otherwise valid single read with incorrect parameters in a read-only exchange, allow one fixed correction. Never rerun a delivery, command, write or preceding read. Fail closed on ambiguous identity, invalid streams, secrets, denied access and exhausted limits.
3. Distinguish tool failures using closed codes on the existing private `lastTurn` record. Keep codes, tool content and paths out of social replies. No changes to public APIs, events, journals, SQLite or grants.
4. Test the decoder, exchange, retry rules, localized replies and Desktop projection. Verify the version and a native Windows Jcode turn with a temporary project and loopback provider. Live model requests and release/installation are separate from local tests. Update Windows and Desktop troubleshooting docs; do not move the release pin.

## Candidate verification

- Regression cases include an inaccessible second path in a read batch, a directory that permits traversal but not listing, a reused rejected ID, a connection failure during correction before any tool started, and a final text frame carrying an empty tool array. The Worker still rejects actual calls at the Jcode-facing boundary.
- Windows 11 ARM64: 171 native tests passed. A standard user ran another six tests: five real Jcode loopback scenarios and one directory access check. The separate registration recovery fixture was not run. The isolated Runtime reported 0.3.12.
- macOS: 268 Runtime/Worker tests passed (11 opt-in tests skipped), 115 CLI tests, 40 Desktop host tests and 131 UI tests passed. The CLI and Runtime reported 0.3.12. The frontend build, Astryx built-output check, release version sync and Rust formatting checks passed.
- These results validate synthetic cases, not the original provider response. No paid requests, inbox replay, live installation or release pin changes were part of this run.
- A separate authorized Windows 11 ARM64 run used the configured model and real Jcode on a synthetic project. Three HTTP 200 responses completed a listing, a read and a Chinese summary matching the random project identifier and both component names. The fixture allowed only those two read operations. No user messages were replayed.
