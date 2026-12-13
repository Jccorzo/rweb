# Changelog

## Unreleased

### Added

- The workspace: `rweb-protocol`, `rweb-sdk` (library `rweb`) and `rweb-macros`, dual-licensed
  MIT or Apache-2.0, Rust 1.94 or later, with a CI workflow.
- `rweb-protocol`:
  - frame streams (`RWEB`, protocol major 1): stream flags, six frame kinds, 16 MiB frame cap,
    skippable extension kinds `0x40..=0x7E`; `FrameDecoder` (incremental, any chunking,
    `FrameLimits`, memory grows only with bytes received, errors are values and sticky);
    `FrameEncoder`; `StreamPhase`, the one frame order both use;
  - payloads: `RouteHeader` with `ModuleManifest`s (every item of every module, in order,
    marked bundled or not), `CodeBundle` (hash-checked items), `ServerError`;
    `ModuleManifest::assemble` builds a module's source in manifest order;
  - `SymbolHash` (BLAKE3 of an item's source) and `SchemaHash` (`0x` + 16 hex digits);
  - `CacheDigest`: the 256-byte cuckoo filter of the `X-Rweb-Cache` header, deterministic,
    no false negatives, about 0.01% false positives at 100 items;
  - `Capability` and `CapabilityMask` with fixed bit positions;
  - header names, `RequestMode`, media types, `Representation::negotiate`, `Vary` value, the
    `/_rweb/sym/` and `/_rweb/rpc/` paths, `RpcName`;
  - `RoutePattern`: parsing, validation with byte offsets, matching;
  - feature `syntax` (default): `schema::schema_hash` over parsed declarations (resolution
    across modules, `use` and registered external types; fails closed), and `page::analyze`,
    the page signature rules.
- `rweb-macros`: `#[page("/route/{id}", loader = path)]`, `#[server]`, `#[server(idempotent)]`
  and `manifest!`, with compile-time route and signature checks.
- `rweb-sdk`: the prelude; opaque capability types (`OriginHttp`, `OriginKvStore`, `Navigator`,
  `ClipboardRead`, `ClipboardWrite`, `FilePickerRead`, `CrossOriginHttp`); the document model
  (`Document`, `DocBlock`, `InlineSpan`, `CodeBlock`, `TableBlock`, `ListBlock`, `ImageBlock`);
  3D scene descriptions (`Scene3dDesc`, `Camera3d`, `Light3d`, `Model3d`, `Transform3d`,
  `Color`); the RPC client side (`rpc::call`, `RpcTransport`, `RpcError`); `meta::AppManifest`,
  `PageMeta`, `ServerFnMeta`.
- `docs/PROTOCOL.md`: the protocol, byte by byte.
