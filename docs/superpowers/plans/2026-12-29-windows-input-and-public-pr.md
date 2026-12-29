# Windows input safety and public PR recovery — Kit 0.3.17

**Goal:** Avoid opening oversized project files for content that cannot be used, and reduce the cost and failure impact of anonymous public PR lookups. The incident recorded a real-time protection action against the original file, a QA Worker process and two missing merged lists. Only the independent observer positively identified a rate limit.

**Boundaries:** Keep the stock Jcode tool loop, Windows security policy, current authorization, private GitHub flow, and per-turn checks. No new endpoint, token source, state schema, event, stored response, remote write or automatic message replay. Use disposable fixtures only. Do not restore or access quarantined scripts.

1. Reproduce the Windows read problem with an oversized harmless file that cannot be opened for data. Check file size using metadata before requesting contents; keep handle checks, hard-link checks, bounded reads and directory guards. Preserve usable files in the same turn.
2. Exercise a public PR question with limited request capacity, late page failures, mixed PR states and out-of-order merges. Return separately attributable, correctly ordered evidence and preserve safe partial results without claiming absence. Never retry a throttled request or use unauthorized credentials.
3. Keep instrumented QA checks separate from client traffic. Protect the original folder, avoid charging the same anonymous quota for repeated verification calls, and record the exact difference between unavailable, partial and empty.
4. Bump Kit source only, document limitations, verify the affected tests locally and on native Windows. Keep the installed release, Daemon, existing Agents, public pin and user model budget untouched.
