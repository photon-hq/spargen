# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.0](https://github.com/photon-hq/spargen/compare/spargen-v0.2.2...spargen-v0.3.0) - 2026-12-17

### Added

- *(codegen)* take two or more path parameters by name with named_path_params (ENG-8357) ([#21](https://github.com/photon-hq/spargen/pull/21))
- *(runtime)* [**breaking**] keep the sent idempotency key on errors, timeouts included (ENG-7055) ([#15](https://github.com/photon-hq/spargen/pull/15))
- *(codegen)* [**breaking**] return a documented 304 Not Modified as a result
- *(runtime)* [**breaking**] keep the response status and headers on decode errors
- *(codegen)* [**breaking**] document schema defaults instead of applying them
- *(codegen)* [**breaking**] open string enums that responses carry
- *(codegen)* [**breaking**] ignore undeclared members of closed objects
- *(codegen)* [**breaking**] accept and round-trip every value the contract allows
- *(codegen)* [**breaking**] name unions, nullable references and constants from the document
- *(name)* [**breaking**] keep a leading sign in generated identifiers
- *(codegen)* [**breaking**] name generated items from the document only
- *(media)* support multipart related bodies ([#1](https://github.com/photon-hq/spargen/pull/1))
- surface security scheme and path item documentation
- report the media types a body offers but does not generate
- [**breaking**] emit RFC 3339 date types instead of time's own serde form
- [**breaking**] split Config into Spec and Build, and add `spargen deps`
- [**breaking**] give Report, Outcome and Diagnostic a usable public shape
- [**breaking**] support discriminator.defaultMapping and 3.2 security requirement URIs
- give the remaining dropped metadata a disposition
- [**breaking**] generate typed accessors for documented response headers
- [**breaking**] model server variables and generate typed server selection
- [**breaking**] reject XML hints that change the wire, and acknowledge allowEmptyValue
- [**breaking**] resolve Path Item and multi-file references, and give every security scheme a disposition
- [**breaking**] support the Encoding Object and honor requestBody.required
- [**breaking**] implement every OpenAPI parameter serialization style
- [**breaking**] generate Beam-compatible typed SSE streams
- [**breaking**] enforce generated runtime dependency contracts
- *(oas)* complete OpenAPI 3.1 and 3.2 conformance
- *(media)* decode textual and binary responses
- *(oas31)* support overlapping typed unions
- *(oas31)* intersect compatible allOf schemas
- *(cli)* preview generated code to stdout with 'generate --out -'
- in-memory preview() facade returning rendered files
- *(cli)* watch mode — regenerate on spec/config/ref changes
- *(cli)* spargen diff — semver impact between spec versions
- *(compat)* omit globbing / bulk + auto-carve
- *(cli)* spargen.toml config file + CLI omit-profile surface
- *(source)* line-precise diagnostic spans (add E022)
- *(runtime)* WASM / browser target support
- *(codegen)* blocking (sync) client mode behind an optional feature
- *(runtime)* middleware / interceptor hooks on the transport seam
- *(runtime)* retry adapter (bring-your-own policy) on the transport seam
- *(runtime)* HTTP-backend transport seam
- *(runtime)* generic Link-header pagination helper
- *(codegen)* fluent setters on the optional-params struct
- *(oas31)* accept OpenAPI 3.2.x through the extended frontend
- *(source)* resolve remote/cross-file $ref via deterministic hash pinning, narrow E003
- *(codegen)* support XML request/response bodies behind an optional feature, narrow E009
- *(runtime)* typed streaming SSE / x-ndjson responses, narrow E009
- *(codegen)* support multipart/form-data request bodies, narrow E009
- *(codegen)* typed multi-status response enums, retire W003
- *(oas31)* lower oneOf/anyOf unions, narrow E007, flip ollama to generate
- *(oas31)* merge allOf composition into a struct, repurpose E013
- *(oas31)* represent null-mixed enums as nullable, narrow E008
- *(oas31)* lower patternProperties to a typed map, narrow E005
- *(oas31)* support schema default values and close the silent-drop gap (W005)
- *(oas31)* box recursive $ref cycles instead of rejecting (retire E014)
- *(auth)* attach credentials per operation security requirements
- *(oas31)* wire frontend lowering and code generation
- *(ir)* implement invariants and deterministic names
- *(compat)* add diagnostics source loading and omit overlay
- *(cli)* generate/check/explain command surface, exit-code contract
- *(lib)* public facade config and pipeline orchestration for build.rs
- *(emit)* output layout, Cargo.toml synthesis, provenance header, --check drift
- *(codegen)* IR + names to Rust tokens, prettyplease formatting, deterministic ordering
- *(support)* freestanding runtime — error taxonomy, ResponseValue, client, dispatch
- *(name)* identifier allocation, casing, keyword escaping, collision resolution
- *(oas31)* typed 3.1.1 document, validation, resolution, disposition audit, lowering
- *(ir)* version-agnostic API model, type graph, auth, media, invariants
- *(source)* SpannedValue tree, span-preserving parsers, input bundle
- *(diag)* diagnostic codes, pointer+span model, interpretation registry, renderers

### Fixed

- *(oas31)* generate the referenced type for an allOf that only wraps one $ref (ENG-8407) ([#23](https://github.com/photon-hq/spargen/pull/23))
- *(codegen)* keep …Path fields and locals apart from other arguments (ENG-8357) ([#22](https://github.com/photon-hq/spargen/pull/22))
- *(deps)* move serde off the yanked 1.0.229 ([#20](https://github.com/photon-hq/spargen/pull/20))
- *(codegen)* encode a keyed union value only when its own decoding accepts it (ENG-7501) ([#17](https://github.com/photon-hq/spargen/pull/17))
- *(name)* [**breaking**] keep a capital run with a digit as one acronym (ENG-3984) ([#12](https://github.com/photon-hq/spargen/pull/12))
- *(codegen)* type bodyless errors beside an XML error body
- *(codegen)* [**breaking**] type bodyless error statuses and rename shadowing setters
- *(codegen)* keep integers in a union's plain number member
- *(codegen)* refuse a member declared false even when it is null
- *(codegen)* keep a present null in an optional unconstrained member
- *(codegen)* type every documented success status, bodyless ones included
- *(codegen)* compare an optional nullable constant parameter after unwrapping it
- *(codegen)* choose a union variant by its constant before an open fallback
- *(codegen)* make a type array of several scalars and null a nullable union
- *(codegen)* type a union told apart only by validation keywords as its scalar
- *(codegen)* open string enums a response union's constraint carries
- *(name)* [**breaking**] keep the document's spelling of type names
- *(codegen)* [**breaking**] preserve omitted and null request fields ([#7](https://github.com/photon-hq/spargen/pull/7))
- *(oas31)* filter request-only media from responses
- *(oas31)* support wildcard binary responses
- *(cache)* make build fingerprints portable ([#2](https://github.com/photon-hq/spargen/pull/2))
- reject an optional dependency that generated code names unconditionally
- read a documented Set-Cookie response header per line
- send RFC 6570 multipart parts unencoded and reject the undefined shapes
- honor Path Item and Operation servers overrides
- qualify the type path in generated response-header structs
- correct four constructs that were lowered or serialized wrongly
- prevent operation parameter shadowing
- *(codegen)* normalize rustdoc continuations
- *(codegen)* box multi-status response payloads
- *(codegen)* omit empty rustdoc attributes
- *(codegen)* box generated union payloads
- *(codegen)* lint deprecated blocking shims
- *(codegen)* normalize generated rustdoc whitespace
- *(codegen)* serialize typed OpenAPI parameters
- *(runtime)* satisfy strict generated-client lints
- *(diag)* deduplicate identical diagnostics
- *(release)* finalize macro trusted publishing
- *(codegen)* silence inline blocking cfg warnings
- *(deps)* bump quick-xml to 0.41 to clear RUSTSEC-2026-0194/0195
- *(codegen)* escape keyword-named params/fields to raw identifiers
- *(support)* make the published crate self-contained via runtime symlinks
- *(codegen)* include-friendly output, shared component types, clean URLs
- *(oas31)* make unimplemented dispositions loud, align check with generate
- *(codegen)* correct wire behavior for bodies, params, and statuses

### Other

- *(test)* drop stray insta pending snapshots
- Merge branch 'codex/allof-union-intersections' into codex/support-wildcard-binary-responses
- fold the generator API reference into Getting Started
- drop the 0.3 migration guide
- drop the validation plan page
- drop the benchmarks page
- drop the corpus page in favour of the corpus README
- *(mise)* define the hook gates as tasks
- correct the claims the code contradicts
- pin the diagnostic index against the declared codes
- bring the support matrix and 3.2 scope up to what the code now does
- exercise servers, deepObject, response headers and multipart in the example
- pin the serialization constructs at the wire, including a 3.2 arm
- [**breaking**] restrict generation to compile-time Rust APIs
- release v0.2.2
- *(recipes)* generate overlapping utoipa unions
- *(oas31)* cover typed overlapping unions
- *(compat)* keep carve fixtures unsupported
- *(corpus)* gate the complete GitHub API client
- Update README with project status and description
- release v0.2.1
- release v0.2.0
- document the three generation modes and two-crate layout
- *(ecosystem)* mdBook documentation site
- *(bench)* generation benchmarks + progenitor/openapi-generator comparison
- *(ecosystem)* utoipa / aide / poem-openapi round-trip recipes
- *(trust)* fuzz the oas31 frontend (+ fix deep-recursion stack overflow)
- *(trust)* insta snapshot suite across the corpus
- *(trust)* property tests for union / allOf round-trip
- *(release)* document the trusted-publishing bootstrap
- clarify OpenAPI version support plan
- fold the product spec into README and retire docs/prd.md
- make comments self-contained without the PRD
- add targeted frontend, determinism, drift, and runtime coverage
- remove dead scaffolding and wire retained metadata into output
- *(runtime)* adopt secrecy for secret handling
- *(runtime)* replace map_api with never-type widening
- document compatibility mode and validation gates
- Add OpenAPI versions support checklist to README
- scaffold spargen workspace and dev tooling

## [0.2.2](https://github.com/getkono/spargen/compare/spargen-v0.2.1...spargen-v0.2.2) - 2026-07-22

### Added

- *(media)* decode textual and binary responses
- *(oas31)* support overlapping typed unions
- *(oas31)* intersect compatible allOf schemas

### Fixed

- *(codegen)* normalize rustdoc continuations
- *(codegen)* box multi-status response payloads
- *(codegen)* omit empty rustdoc attributes
- *(codegen)* box generated union payloads
- *(codegen)* lint deprecated blocking shims
- *(codegen)* normalize generated rustdoc whitespace
- *(codegen)* serialize typed OpenAPI parameters
- *(runtime)* satisfy strict generated-client lints
- *(diag)* deduplicate identical diagnostics

### Other

- *(recipes)* generate overlapping utoipa unions
- *(oas31)* cover typed overlapping unions
- *(compat)* keep carve fixtures unsupported
- *(corpus)* gate the complete GitHub API client
- Update README with project status and description

## [0.2.1](https://github.com/getkono/spargen/compare/spargen-v0.2.0...spargen-v0.2.1) - 2026-07-20

### Fixed

- *(release)* finalize macro trusted publishing

## [0.2.0](https://github.com/getkono/spargen/compare/spargen-v0.1.0...spargen-v0.2.0) - 2026-07-20

### Added

- *(cli)* preview generated code to stdout with 'generate --out -'
- in-memory preview() facade returning rendered files
- *(cli)* watch mode — regenerate on spec/config/ref changes
- *(cli)* spargen diff — semver impact between spec versions
- *(compat)* omit globbing / bulk + auto-carve
- *(cli)* spargen.toml config file + CLI omit-profile surface
- *(source)* line-precise diagnostic spans (add E022)
- *(runtime)* WASM / browser target support
- *(codegen)* blocking (sync) client mode behind an optional feature
- *(runtime)* middleware / interceptor hooks on the transport seam
- *(runtime)* retry adapter (bring-your-own policy) on the transport seam
- *(runtime)* HTTP-backend transport seam
- *(runtime)* generic Link-header pagination helper
- *(codegen)* fluent setters on the optional-params struct
- *(oas31)* accept OpenAPI 3.2.x through the extended frontend
- *(source)* resolve remote/cross-file $ref via deterministic hash pinning, narrow E003
- *(codegen)* support XML request/response bodies behind an optional feature, narrow E009
- *(runtime)* typed streaming SSE / x-ndjson responses, narrow E009
- *(codegen)* support multipart/form-data request bodies, narrow E009
- *(codegen)* typed multi-status response enums, retire W003
- *(oas31)* lower oneOf/anyOf unions, narrow E007, flip ollama to generate
- *(oas31)* merge allOf composition into a struct, repurpose E013
- *(oas31)* represent null-mixed enums as nullable, narrow E008
- *(oas31)* lower patternProperties to a typed map, narrow E005
- *(oas31)* support schema default values and close the silent-drop gap (W005)
- *(oas31)* box recursive $ref cycles instead of rejecting (retire E014)

### Fixed

- *(codegen)* silence inline blocking cfg warnings
- *(deps)* bump quick-xml to 0.41 to clear RUSTSEC-2026-0194/0195
- *(codegen)* escape keyword-named params/fields to raw identifiers

### Other

- document the three generation modes and two-crate layout
- *(ecosystem)* mdBook documentation site
- *(bench)* generation benchmarks + progenitor/openapi-generator comparison
- *(ecosystem)* utoipa / aide / poem-openapi round-trip recipes
- *(trust)* fuzz the oas31 frontend (+ fix deep-recursion stack overflow)
- *(trust)* insta snapshot suite across the corpus
- *(trust)* property tests for union / allOf round-trip
