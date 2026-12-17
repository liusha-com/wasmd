# M25 archive

Wasmd retired the C embedding library, its header and packaging tools,
and the Python binding. Applications can use the [Rust embedding API](M9_PUBLIC_API_AND_CLI.md#embedding-api)
or run Wasm applications through the [CLI](../README.md).

These records document earlier builds. Their setup instructions and tool paths
refer to the source tree used for each run. The reports link to the original
evidence archives.

- [M25.1 native embedding](M25_1_ACCEPTANCE.md)
- [M25.2 callbacks and memory access](M25_2_ACCEPTANCE.md)
- [M25.3 native SDK and ABI checks](M25_3_ACCEPTANCE.md)
- [M25.4 Python binding](M25_4_ACCEPTANCE.md) and [follow-up probes](M25_4_FOLLOWUP_ACCEPTANCE.md)
- [M25.5 lifecycle and fuzz testing](M25_5_ACCEPTANCE.md) and [performance measurements](M25_5_C_API_COST_EVIDENCE.md)
