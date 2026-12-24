# Implementation plan: native TorrServer compatibility

Goal: deliver the approved design in a separate Rust branch, preserving native functionality.

1. Confirm upstream Lampa/TorrServer's actual client request and response shape. Check path joining, auth headers, file IDs, watch-time units, stat polling, and external player limitations.
2. Add integration fixtures for handshake/settings and torrent operations, direct media and range requests, slow prebuffer, malformed input, and authentication. Use existing synthetic seeders and check bytes, not just status codes.
3. Add a dedicated optional route middleware and daemon activation. Test real-loopback/TLS evidence and remote plaintext rejection, native auth separation and credential-free signed file routes, ordinary CORS preflight and cross-site restrictions.
4. Implement request parsing and map actions to existing native engine operations. Keep status/metadata errors honest. Reject unknown actions, zero/padding/out-of-range file indices, and unsupported mutations rather than fabricating a success.
5. Reuse the native range/HEAD/stream machinery and real prebuffer progress; keep scheduler/cache/engine unchanged. Apply bounded synthetic speed-transfer streaming.
6. Run targeted integration tests and native regressions with locked dependencies. Compare native and compatible endpoint speed/seek latency on a deterministic local fixture if practical, documenting environment and sample counts. Test the actual supported client workflow or document what could not be verified.
7. Complete the usage/security documentation, inspect diff, and preserve the isolated change. Publishing/merging/deployment is outside this plan.
