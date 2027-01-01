use std::process::Command;

use camino::Utf8PathBuf;
use spargen::{CargoIntegration, Code, Outcome, Spec};

fn generate_fixture_crate(
    spec: &std::path::Path,
    out: &std::path::Path,
    name: &str,
) -> spargen::Report {
    std::fs::create_dir_all(out.join("src")).unwrap();
    std::fs::write(
        out.join("Cargo.toml"),
        format!(
            r#"[package]
name = "{name}"
version = "0.0.0"
edition = "2021"

[features]
blocking = ["dep:tokio"]

[dependencies]
bytes = {{ version = "1.12.1", features = ["serde"] }}
futures-core = "0.3.32"
quick-xml = {{ version = "0.41.0", features = ["serialize"] }}
reqwest = {{ version = "0.12.28", default-features = false, features = ["json", "multipart", "stream"] }}
secrecy = "0.10.3"
serde = {{ version = "1.0.229", features = ["derive"] }}
serde_json = {{ version = "1.0.151", features = ["float_roundtrip"] }}
uuid = {{ version = "1.24.0", features = ["serde"] }}
time = {{ version = "0.3.55", features = ["formatting", "parsing"] }}

[target.'cfg(not(target_arch = "wasm32"))'.dependencies]
tokio = {{ version = "1.53.1", features = ["rt"], optional = true }}
"#
        ),
    )
    .unwrap();
    spargen::generate(
        &Spec::new(Utf8PathBuf::from_path_buf(spec.to_path_buf()).unwrap())
            .build(Utf8PathBuf::from_path_buf(out.join("src/lib.rs")).unwrap())
            // This test process is not a build script; the fixture crate below is compiled by a
            // real `cargo build`, which is where the manifest audit belongs.
            .cargo(CargoIntegration::Off),
    )
}

#[test]
fn cargo_build_rejects_a_runtime_requirement_below_the_supported_floor() {
    let temp = tempfile::tempdir().unwrap();
    let crate_dir = temp.path().join("consumer");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    let spargen_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::write(
        crate_dir.join("Cargo.toml"),
        format!(
            r#"[package]
name = "unsupported-runtime-consumer"
version = "0.0.0"
edition = "2021"

[dependencies]
bytes = "1.12.0"
reqwest = {{ version = "0.12.28", default-features = false }}
secrecy = "0.10.3"
serde = {{ version = "1.0.229", features = ["derive"] }}
serde_json = {{ version = "1.0.151", features = ["float_roundtrip"] }}

[build-dependencies]
spargen = {{ path = {spargen_path:?}, default-features = false }}

[workspace]
"#
        ),
    )
    .unwrap();
    std::fs::write(
        crate_dir.join("build.rs"),
        r#"fn main() {
    let build = spargen::Spec::new("openapi.yaml").build("src/generated.rs");
    let report = spargen::generate(&build);
    for diagnostic in &report.diagnostics {
        eprintln!("{}: {}", diagnostic.code.as_str(), diagnostic.message);
    }
    assert_eq!(report.outcome, spargen::Outcome::Generated, "{report:#?}");
}
"#,
    )
    .unwrap();
    std::fs::write(
        crate_dir.join("src/lib.rs"),
        "include!(\"generated.rs\");\n",
    )
    .unwrap();
    std::fs::write(
        crate_dir.join("openapi.yaml"),
        r#"openapi: 3.1.0
info: { title: Minimal, version: 1.0.0 }
paths: {}
"#,
    )
    .unwrap();

    let output = Command::new("cargo")
        .arg("check")
        .current_dir(&crate_dir)
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "unsupported floor unexpectedly compiled"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("E023"), "{stderr}");
    assert!(stderr.contains(">=1.12.1, <2.0.0"), "{stderr}");
    assert!(
        !crate_dir.join("src/generated.rs").exists(),
        "a rejected runtime contract must not write generated output"
    );
}

/// Runtime floors whose exact release is yanked, with the lowest release Cargo resolves them to.
///
/// Cargo never selects a yanked version for a new lockfile, so a direct-minimal resolution of
/// such a floor lands on the next release. The floor itself stays: the declared requirement still
/// resolves, and existing lockfiles keep the yanked release.
const YANKED_FLOORS: [(&str, &str, &str); 1] = [
    // serde, serde_core and serde_derive 1.0.229 were yanked when 1.0.230 corrected serde's
    // declared rust-version to match serde_derive's (serde-rs/serde#3140).
    ("serde", "1.0.229", "1.0.230"),
];

fn declared_requirement<'a>(manifest: &'a toml::Value, name: &str) -> Option<&'a str> {
    fn requirement<'a>(dependencies: &'a toml::Value, name: &str) -> Option<&'a str> {
        let dependency = dependencies.get(name)?;
        dependency
            .as_str()
            .or_else(|| dependency.get("version")?.as_str())
    }
    manifest
        .get("dependencies")
        .and_then(|dependencies| requirement(dependencies, name))
        .or_else(|| {
            manifest
                .get("target")?
                .as_table()?
                .values()
                .find_map(|target| requirement(target.get("dependencies")?, name))
        })
}

#[test]
#[ignore = "nightly direct-minimal-versions proof; run by the runtime-dependencies CI job"]
fn runtime_dependency_floors_compile_with_direct_minimal_versions() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(&spec, BASIC_SPEC).unwrap();
    let out = temp.path().join("minimum_runtime_client");
    let report = generate_fixture_crate(&spec, &out, "minimum_runtime_client");
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");

    let status = Command::new("cargo")
        .args([
            "+nightly",
            "generate-lockfile",
            "-Z",
            "direct-minimal-versions",
        ])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "direct-minimal lockfile generation failed"
    );

    let manifest: toml::Value =
        toml::from_str(&std::fs::read_to_string(out.join("Cargo.toml")).unwrap()).unwrap();
    let lock: toml::Value =
        toml::from_str(&std::fs::read_to_string(out.join("Cargo.lock")).unwrap()).unwrap();
    let packages = lock["package"].as_array().unwrap();
    let floors = [
        ("bytes", "1.12.1"),
        ("futures-core", "0.3.32"),
        ("quick-xml", "0.41.0"),
        ("reqwest", "0.12.28"),
        ("secrecy", "0.10.3"),
        ("serde", "1.0.229"),
        ("serde_json", "1.0.151"),
        ("time", "0.3.55"),
        ("tokio", "1.53.1"),
        ("uuid", "1.24.0"),
    ];
    for (name, floor, _) in YANKED_FLOORS {
        assert!(
            floors.contains(&(name, floor)),
            "yanked-floor entry {name} {floor} names no current floor"
        );
    }
    for (name, floor) in floors {
        assert_eq!(
            declared_requirement(&manifest, name),
            Some(floor),
            "the fixture must declare {name} at its floor"
        );
        let expected = YANKED_FLOORS
            .iter()
            .find(|(yanked, yanked_floor, _)| *yanked == name && *yanked_floor == floor)
            .map_or(floor, |(_, _, resolved)| *resolved);
        assert!(
            packages.iter().any(|package| {
                package["name"].as_str() == Some(name)
                    && package["version"].as_str() == Some(expected)
            }),
            "direct-minimal lock must select {name} {expected} for the floor {floor}"
        );
    }

    let status = Command::new("cargo")
        .args([
            "clippy",
            "--locked",
            "--all-features",
            "--",
            "-D",
            "warnings",
            "-W",
            "clippy::expect-used",
        ])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "the declared runtime floors must compile natively"
    );

    if wasm32_target_installed() {
        let status = Command::new("cargo")
            .args([
                "check",
                "--locked",
                "--all-features",
                "--target",
                "wasm32-unknown-unknown",
            ])
            .current_dir(&out)
            .status()
            .unwrap();
        assert!(
            status.success(),
            "the declared runtime floors must compile for wasm"
        );
    }
}

#[test]
fn request_field_presence_compiles_and_round_trips() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(&spec, include_str!("fixtures/request-presence.yaml")).unwrap();
    let out = temp.path().join("client");
    let report = generate_fixture_crate(&spec, &out, "request_presence_client");
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");
    let path = out.join("src/lib.rs");
    let mut code = std::fs::read_to_string(&path).unwrap();
    let repeat = temp.path().join("repeat.rs");
    let report = spargen::generate(
        &Spec::new(Utf8PathBuf::from_path_buf(spec).unwrap())
            .build(Utf8PathBuf::from_path_buf(repeat.clone()).unwrap())
            .cargo(CargoIntegration::Off),
    );
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");
    assert_eq!(code, std::fs::read_to_string(repeat).unwrap());
    code.push_str(include_str!("fixtures/request-presence-runtime.rs"));
    std::fs::write(path, code).unwrap();
    for args in [
        vec!["test"],
        vec!["clippy", "--all-targets", "--", "-D", "warnings"],
    ] {
        let output = Command::new("cargo")
            .args(args)
            .current_dir(&out)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// String constants become checked `String` fields and map-only objects become maps. Both must
/// keep the exact wire behaviour of the one-variant enum and wrapper struct they replace: the same
/// accepted values, requiredness, nullability and defaults, and nothing else ever serialized.
#[test]
fn constant_fields_and_maps_keep_their_wire_behaviour() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(&spec, include_str!("fixtures/constants.yaml")).unwrap();
    let out = temp.path().join("client");
    let report = generate_fixture_crate(&spec, &out, "constants_client");
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");
    let path = out.join("src/lib.rs");
    let mut code = std::fs::read_to_string(&path).unwrap();
    assert!(code.contains("pub r#type: String,"), "{code}");
    assert!(
        code.contains("pub labels: Option<std::collections::BTreeMap<String, String>>"),
        "{code}"
    );
    assert!(!code.contains("pub struct Eventlabels"), "{code}");
    assert!(!code.contains("pub enum NotFoundProblemcode"), "{code}");
    assert!(code.contains("pub enum EventkindsItem"), "{code}");
    assert!(code.contains("The problem code."), "{code}");
    code.push_str(include_str!("fixtures/constants-runtime.rs"));
    std::fs::write(path, code).unwrap();
    for args in [
        vec!["test"],
        vec!["clippy", "--all-targets", "--", "-D", "warnings"],
    ] {
        let output = Command::new("cargo")
            .args(args)
            .current_dir(&out)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// Every value the contract allows decodes and round-trips: integral numbers, open `prefixItems`,
/// typed open maps, presence and null, open objects and every RFC 3339 date-time spelling.
#[test]
fn generated_models_accept_every_value_the_contract_allows() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(&spec, include_str!("fixtures/exact-json.yaml")).unwrap();
    let out = temp.path().join("client");
    let report = generate_fixture_crate(&spec, &out, "exact_json_client");
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");
    let path = out.join("src/lib.rs");
    let mut code = std::fs::read_to_string(&path).unwrap();
    code.push_str(include_str!("fixtures/exact-json-runtime.rs"));
    std::fs::write(path, code).unwrap();
    for args in [
        vec!["test"],
        vec!["clippy", "--all-targets", "--", "-D", "warnings"],
    ] {
        let output = Command::new("cargo")
            .args(args)
            .current_dir(&out)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn all_of_union_intersections_compile_and_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(&spec, include_str!("fixtures/allof-union.yaml")).unwrap();
    let out = temp.path().join("client");
    let report = generate_fixture_crate(&spec, &out, "allof_union_client");
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");
    let path = out.join("src/lib.rs");
    let mut code = std::fs::read_to_string(&path).unwrap();
    code.push_str(include_str!("fixtures/allof-union-runtime.rs"));
    std::fs::write(path, code).unwrap();
    for args in [
        vec!["test"],
        vec!["clippy", "--all-targets", "--", "-D", "warnings"],
    ] {
        let output = Command::new("cargo")
            .args(args)
            .current_dir(&out)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn annotated_component_references_compile_and_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(&spec, include_str!("fixtures/annotated-references.yaml")).unwrap();
    let out = temp.path().join("client");
    let report = generate_fixture_crate(&spec, &out, "annotated_reference_client");
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");
    let path = out.join("src/lib.rs");
    let mut code = std::fs::read_to_string(&path).unwrap();
    code.push_str(include_str!("fixtures/annotated-references-runtime.rs"));
    std::fs::write(path, code).unwrap();
    for args in [
        vec!["test"],
        vec!["clippy", "--all-targets", "--", "-D", "warnings"],
    ] {
        let output = Command::new("cargo")
            .args(args)
            .current_dir(&out)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// With `named_path_params`, an operation with two or more path parameters takes them by name in a
/// `…Path` struct, so the order of its `parameters` list cannot swap two same-typed values. A
/// single path parameter stays positional, and the option is off by default.
#[test]
fn named_path_params_take_two_or_more_path_parameters_by_name() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(&spec, include_str!("fixtures/named-path-params.yaml")).unwrap();
    let spec = Utf8PathBuf::from_path_buf(spec).unwrap();

    let positional = temp.path().join("positional.rs");
    let report = spargen::generate(
        &Spec::new(spec.clone())
            .build(Utf8PathBuf::from_path_buf(positional.clone()).unwrap())
            .cargo(CargoIntegration::Off),
    );
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");
    let positional = std::fs::read_to_string(positional).unwrap();
    assert!(!positional.contains("pub struct GetItemPath"));

    let out = temp.path().join("client");
    std::fs::create_dir_all(out.join("src")).unwrap();
    generate_fixture_crate(spec.as_std_path(), &out, "named_path_client");
    let path = out.join("src/lib.rs");
    let generate = |output: &std::path::Path| {
        spargen::generate(
            &Spec::new(spec.clone())
                .named_path_params(true)
                .build(Utf8PathBuf::from_path_buf(output.to_path_buf()).unwrap())
                .cargo(CargoIntegration::Off),
        )
    };
    let report = generate(&path);
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");
    let mut code = std::fs::read_to_string(&path).unwrap();
    let repeat = temp.path().join("repeat.rs");
    assert_eq!(generate(&repeat).outcome, Outcome::Generated);
    assert_eq!(code, std::fs::read_to_string(repeat).unwrap());
    assert!(code.contains("pub struct GetItemPath"));
    assert!(!code.contains("pub struct GetOrgPath"));
    code.push_str(include_str!("fixtures/named-path-params-runtime.rs"));
    std::fs::write(path, code).unwrap();
    for args in [
        vec!["test"],
        vec![
            "clippy",
            "--all-targets",
            "--all-features",
            "--",
            "-D",
            "warnings",
        ],
    ] {
        let output = Command::new("cargo")
            .args(args)
            .current_dir(&out)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// Changes to `fixtures/compatible-changes.yaml` that a contract may make without breaking its
/// callers: what changes, and the text replaced by it.
const COMPATIBLE_CHANGES: &[(&str, &[(&str, &str)])] = &[
    (
        "optional_parameter_added",
        &[
            // An operation that already had one, one that had none, and one beside a `…Path`.
            (
                "        - { name: limit, in: query, schema: { type: integer } }\n",
                "        - { name: limit, in: query, schema: { type: integer } }\n        - { name: cursor, in: query, schema: { type: string } }\n",
            ),
            (
                "      operationId: createWidget\n",
                "      operationId: createWidget\n      parameters:\n        - { name: Idempotency-Key, in: header, schema: { type: string } }\n",
            ),
            (
                "        - { name: partId, in: path, required: true, schema: { type: string } }\n",
                "        - { name: partId, in: path, required: true, schema: { type: string } }\n        - { name: If-Match, in: header, schema: { type: string } }\n",
            ),
        ],
    ),
    (
        "required_parameter_made_optional",
        &[
            (
                "name: expectedVersion, in: query, required: true",
                "name: expectedVersion, in: query",
            ),
            (
                "name: Idempotency-Key, in: header, required: true",
                "name: Idempotency-Key, in: header",
            ),
        ],
    ),
    (
        "optional_body_field_added",
        &[
            (
                "        height: { type: integer }\n",
                "        height: { type: integer }\n        depth: { type: integer }\n        clone: { type: boolean }\n        default: { type: boolean }\n",
            ),
            (
                "        finish: { $ref: '#/components/schemas/Finish' }\n",
                "        finish: { $ref: '#/components/schemas/Finish' }\n        color: { type: string }\n",
            ),
        ],
    ),
    (
        "body_field_made_optional",
        &[("      required: [name, finish]\n", "")],
    ),
    (
        "body_made_optional",
        &[(
            "        required: true\n        content:\n          application/json:\n            schema: { $ref: '#/components/schemas/NewWidget' }",
            "        required: false\n        content:\n          application/json:\n            schema: { $ref: '#/components/schemas/NewWidget' }",
        )],
    ),
    (
        "optional_body_added",
        &[(
            "      operationId: retireWidget\n",
            "      operationId: retireWidget\n      requestBody:\n        content:\n          application/json:\n            schema: { $ref: '#/components/schemas/Dimensions' }\n",
        )],
    ),
    (
        "value_made_nullable",
        &[
            (
                "name: limit, in: query, schema: { type: integer }",
                "name: limit, in: query, schema: { type: [integer, 'null'] }",
            ),
            (
                "      required: [name, finish]\n      properties:\n        name: { type: string }\n",
                "      required: [name, finish]\n      properties:\n        name: { type: [string, 'null'] }\n",
            ),
            (
                "        dimensions: { $ref: '#/components/schemas/Dimensions' }\n",
                "        dimensions: { oneOf: [{ $ref: '#/components/schemas/Dimensions' }, { type: 'null' }] }\n",
            ),
        ],
    ),
    (
        "request_value_added",
        &[("enum: [matte, gloss]", "enum: [matte, gloss, satin]")],
    ),
    (
        "response_extended",
        &[
            // A field, an enum value, a union member, a header, and a success and an error status.
            (
                "      required: [id, name, status, shape]\n      properties:\n",
                "      required: [id, name, status, shape, revision]\n      properties:\n        revision: { type: integer }\n",
            ),
            ("enum: [active, retired]", "enum: [active, retired, archived]"),
            (
                "        - $ref: '#/components/schemas/Square'\n",
                "        - $ref: '#/components/schemas/Square'\n        - $ref: '#/components/schemas/Line'\n",
            ),
            (
                "          square: '#/components/schemas/Square'\n",
                "          square: '#/components/schemas/Square'\n          line: '#/components/schemas/Line'\n",
            ),
            (
                "    Problem:\n",
                "    Line:\n      type: object\n      required: [kind, length]\n      properties:\n        kind: { type: string, const: line }\n        length: { type: integer }\n    Problem:\n",
            ),
            (
                "            Location: { required: true, schema: { type: string } }\n",
                "            Location: { required: true, schema: { type: string } }\n            Request-Id: { schema: { type: string } }\n",
            ),
            (
                "        '202': { description: Still being made }\n",
                "        '202': { description: Still being made }\n        '204': { description: Gone }\n",
            ),
            (
                "        '404': { description: Missing }\n",
                "        '404': { description: Missing }\n        '503': { description: Unavailable }\n",
            ),
        ],
    ),
];

/// A later version of the contract may add to it, or ask for less, without breaking a caller: the
/// caller written against the first version compiles unchanged against every later client.
#[test]
fn a_caller_compiles_unchanged_after_a_compatible_contract_change() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let first = include_str!("fixtures/compatible-changes.yaml");
    let apply = |contract: &str, edits: &[(&str, &str)]| {
        edits
            .iter()
            .fold(contract.to_owned(), |contract, (old, new)| {
                assert_eq!(
                    contract.matches(old).count(),
                    1,
                    "`{old}` is in the contract once"
                );
                contract.replace(old, new)
            })
    };
    let mut contracts = vec![("first_version", first.to_owned())];
    contracts.extend(
        COMPATIBLE_CHANGES
            .iter()
            .map(|(name, edits)| (*name, apply(first, edits))),
    );

    std::fs::write(
        root.join("caller.rs"),
        include_str!("fixtures/compatible-changes-caller.rs"),
    )
    .unwrap();
    let mut clients = Vec::new();
    for (name, contract) in contracts {
        let spec = root.join(format!("{name}.yaml"));
        std::fs::write(&spec, contract).unwrap();
        let out = root.join("clients").join(name);
        generate_fixture_crate(&spec, &out, name);
        let module = out.join("src/lib.rs");
        let report = spargen::generate(
            &Spec::new(Utf8PathBuf::from_path_buf(spec).unwrap())
                .named_path_params(true)
                .build(Utf8PathBuf::from_path_buf(module.clone()).unwrap())
                .cargo(CargoIntegration::Off),
        );
        assert_eq!(report.outcome, Outcome::Generated, "{name}: {report:#?}");
        let code = std::fs::read_to_string(&module).unwrap();
        assert!(!clients.contains(&code), "`{name}` changes the client");
        clients.push(code);

        let caller = root.join("callers").join(name);
        std::fs::create_dir_all(&caller).unwrap();
        std::fs::write(
            caller.join("Cargo.toml"),
            format!(
                r#"[package]
name = "{name}_caller"
version = "0.0.0"
edition = "2021"

[lib]
path = "../../caller.rs"

[dependencies]
widgets = {{ package = "{name}", path = "../../clients/{name}", features = ["blocking"] }}
"#
            ),
        )
        .unwrap();
    }
    std::fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = \"2\"\nmembers = [\"clients/*\", \"callers/*\"]\n",
    )
    .unwrap();

    let refusals = root.join("clients/first_version/tests/refusals.rs");
    std::fs::create_dir_all(refusals.parent().unwrap()).unwrap();
    std::fs::write(
        refusals,
        include_str!("fixtures/compatible-changes-refusals.rs")
            .replace("use widgets::", "use first_version::"),
    )
    .unwrap();
    for args in [
        &["check", "--workspace", "--keep-going"][..],
        &["test", "-p", "first_version", "--all-features"],
        &[
            "clippy",
            "--workspace",
            "--all-features",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ],
    ] {
        let output = Command::new("cargo")
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn generated_module_compiles_in_basic_oas31_crate() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(&spec, BASIC_SPEC).unwrap();
    let out = temp.path().join("client");

    let report = generate_fixture_crate(&spec, &out, "basic_client");

    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");
    assert!(report
        .diagnostics
        .iter()
        .all(|diagnostic| diagnostic.severity != spargen::Severity::Error));

    let status = Command::new("cargo")
        .arg("check")
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(status.success());

    let status = Command::new("cargo")
        .args([
            "clippy",
            "--all-features",
            "--",
            "-D",
            "warnings",
            "-W",
            "clippy::expect-used",
        ])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(status.success());

    // The fixture manifest models the documented dependencies application developers provide.
    let manifest = std::fs::read_to_string(out.join("Cargo.toml")).unwrap();
    assert!(
        manifest.contains(r#"blocking = ["dep:tokio"]"#),
        "fixture manifest must declare the blocking feature: {manifest}"
    );
    assert!(
        manifest.contains(r#"tokio = { version = "1.53.1", features = ["rt"], optional = true }"#),
        "tokio must be an optional dependency: {manifest}"
    );
    // `blocking` is opt-in and must never be a default feature. `uuid`/`time` are not consumer
    // features at all any more: generated code names them unconditionally, so the dependency audit
    // now requires them non-optional — which leaves this manifest with no `default` list.
    assert!(
        !manifest.contains("default = "),
        "the fixture manifest must declare no default features: {manifest}"
    );
    // The `BlockingClient` and every blocking method are emitted behind `#[cfg(feature = "blocking")]`
    // so a default build compiles them out entirely — there is no `BlockingClient` without the opt-in.
    let generated = std::fs::read_to_string(out.join("src/lib.rs")).unwrap();
    assert!(
        generated.contains("pub struct BlockingClient"),
        "BlockingClient must be emitted"
    );
    // Issue #21: the `BlockingClient` is gated on the `blocking` feature AND `not(wasm32)` — its
    // current-thread tokio runtime cannot run on the single-threaded browser, so a wasm build never
    // compiles it (and never pulls tokio) even with the feature enabled.
    assert!(
        generated.contains("#[cfg(all(feature = \"blocking\", not(target_arch = \"wasm32\")))]"),
        "BlockingClient must be gated on the blocking feature and off wasm"
    );

    // A real round-trip driven by a blocking method against a std-thread mock server (the generated
    // crate is not inside an async runtime, so building a `BlockingClient` here is valid). Gated on
    // the `blocking` feature so the default `cargo test` compiles it to nothing.
    std::fs::create_dir_all(out.join("tests")).unwrap();
    std::fs::write(
        out.join("tests/blocking.rs"),
        r##"#![cfg(feature = "blocking")]

use std::io::{Read, Write};
use std::net::TcpListener;

// Prove the BlockingClient performs an actual HTTP round-trip: a blocking method drives the async
// dispatch to completion on the owned current-thread runtime and returns the decoded, typed body.
#[test]
fn blocking_method_round_trips_against_a_mock() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 2048];
        let _ = stream.read(&mut buf);
        let body = r#"{"ok":"yes"}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(response.as_bytes()).unwrap();
        stream.flush().unwrap();
    });

    let base = format!("http://{addr}");
    let client = basic_client::BlockingClient::new(&base).unwrap();
    let response = client.get_multi().send().expect("blocking get_multi round-trips");
    assert_eq!(response.status(), 200);
    match response.into_inner() {
        basic_client::GetMultiResponse::Status200(ok) => assert_eq!(ok.ok, "yes"),
        other => panic!("expected Status200, got {other:?}"),
    }

    // The constructors mirror the async client and the inner client is reachable.
    let _ = client.inner();
    let _ = client.core();

    server.join().unwrap();
}

#[test]
fn typed_parameters_follow_openapi_wire_rules() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let read = stream.read(&mut buf).unwrap();
        let request = String::from_utf8_lossy(&buf[..read]);

        let request_line = request.lines().next().unwrap();
        assert!(request_line.starts_with("GET /params/1,2?"), "{request}");
        assert!(request_line.contains("workflow_id=build.yml"), "{request}");
        assert!(request_line.contains("labels=bug&labels=api"), "{request}");
        // A non-exploded array joins with a literal `,`: the delimiter must stay distinguishable
        // from a comma inside a value, which `%2C` would not be.
        assert!(request_line.contains("compact=one,two"), "{request}");
        assert!(request.contains("x-flags: fast,safe\r\n"), "{request}");
        assert!(request.contains("cookie: session=a; session=b\r\n"), "{request}");

        stream
            .write_all(
                b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        stream.flush().unwrap();
    });

    let workflow_id: basic_client::types::WorkflowId =
        serde_json::from_str(r#""build.yml""#).unwrap();
    let client = basic_client::BlockingClient::new(&format!("http://{addr}")).unwrap();
    client
        .serialize_params(vec![1, 2])
        .workflow_id(workflow_id)
        .x_flags(vec!["fast".to_owned(), "safe".to_owned()])
        .labels(vec!["bug".to_owned(), "api".to_owned()])
        .compact(vec!["one".to_owned(), "two".to_owned()])
        .session(vec!["a".to_owned(), "b".to_owned()])
        .send()
        .unwrap();

    server.join().unwrap();
}

/// The full RFC 6570 style table on one request line, plus path-value encoding.
///
/// The invariant: a style's delimiters are emitted literally and every data byte is percent-encoded,
/// so a joining `,` stays distinguishable from a `,` inside a value — and a path value can never
/// change the route it is spliced into.
#[test]
fn every_parameter_style_serializes_onto_the_wire() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let read = stream.read(&mut buf).unwrap();
        let request = String::from_utf8_lossy(&buf[..read]);
        let request_line = request.lines().next().unwrap().to_owned();
        let (target, _) = request_line
            .trim_start_matches("GET ")
            .split_once(" HTTP/1.1")
            .unwrap();
        let (path, query) = target.split_once('?').unwrap();

        // matrix, `explode: false`: `;name=v1,v2` — the `;`/`=`/`,` are structure, so the `,`
        // inside the value `a,b` must be `%2C` or the two are indistinguishable.
        // label, `explode: false`: a single `.` prefix and comma-joined members (`.x,y`);
        // `explode: true` would be `.x.y`.
        // The `raw` segment carries a `/`, `?`, `#`, and a stray `%`: all four must be encoded, or
        // the request would address a different route entirely.
        assert_eq!(
            path,
            "/styles/;matrix=one,a%2Cb/.x,y/a%2Fb%3Fc%23d%25e",
            "{request_line}"
        );

        let pairs: Vec<&str> = query.split('&').collect();
        // spaceDelimited/pipeDelimited join with a literal `%20`/`%7C`; RFC 6570 has no bare-space
        // or bare-pipe form, so the delimiter is the encoded triple and data bytes are encoded too.
        assert!(pairs.contains(&"space=one%20a%20b"), "{query}");
        assert!(pairs.contains(&"pipe=one%7Ca%7Cb"), "{query}");
        // deepObject: one `name[property]=value` pair per member, brackets literal.
        assert!(pairs.contains(&"deep%5Bkind%5D=wide"), "{query}");
        assert!(pairs.contains(&"deep%5Blimit%5D=3"), "{query}");
        // `allowReserved: true` is the one place a `/` in a query value survives unencoded.
        assert!(pairs.contains(&"reserved=a/b?c"), "{query}");

        stream
            .write_all(
                b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        stream.flush().unwrap();
    });

    let deep = basic_client::types::DeepFilter::builder()
        .kind("wide".to_owned())
        .limit(3)
        .build()
        .unwrap();
    let client = basic_client::BlockingClient::new(&format!("http://{addr}")).unwrap();
    client
        .serialize_styles(
            vec!["one".to_owned(), "a,b".to_owned()],
            vec!["x".to_owned(), "y".to_owned()],
            "a/b?c#d%e".to_owned(),
        )
        .space(vec!["one".to_owned(), "a b".to_owned()])
        .pipe(vec!["one".to_owned(), "a|b".to_owned()])
        .deep(deep)
        .reserved("a/b?c".to_owned())
        .send()
        .unwrap();

    server.join().unwrap();
}

/// The exact bytes of an `application/x-www-form-urlencoded` body built from an Encoding Object.
///
/// A property that declares `style` switches to RFC 6570 mode (its `contentType` becomes inert);
/// one that does not stays in media-type mode and is rendered by its declared content type.
#[test]
fn form_urlencoded_body_bytes_follow_the_encoding_object() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let read = stream.read(&mut buf).unwrap();
        let request = String::from_utf8_lossy(&buf[..read]);
        let body = request.split("\r\n\r\n").nth(1).unwrap_or("");

        assert!(
            request.contains("content-type: application/x-www-form-urlencoded\r\n"),
            "{request}"
        );
        // `name` is a plain text property; `tags` declared `pipeDelimited` so it joins with `%7C`;
        // `blob` declared `application/json` and is therefore a JSON document, form-encoded.
        // A space is `%20`, not `+`: the specification defers to query-parameter serialization
        // (RFC 6570), and every urlencoded parser decodes `%20` and `+` alike.
        assert_eq!(
            body,
            "name=Ada%20Lovelace&tags=a%7Cb&blob=%7B%22kind%22%3A%22wide%22%2C%22limit%22%3A3%7D",
            "{request}"
        );

        stream
            .write_all(
                b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        stream.flush().unwrap();
    });

    let client = basic_client::BlockingClient::new(&format!("http://{addr}")).unwrap();
    let blob = basic_client::types::DeepFilter::builder()
        .kind("wide".to_owned())
        .limit(3)
        .build()
        .unwrap();
    let form = basic_client::types::RequestBody75618f63::builder()
        .name("Ada Lovelace".to_owned())
        .tags(vec!["a".to_owned(), "b".to_owned()])
        .blob(blob)
        .build()
        .unwrap();
    client.submit_form().body(&form).send().unwrap();

    server.join().unwrap();
}

/// Every multipart part carries a resolved `Content-Type`: the specification's defaulting table
/// picks `application/octet-stream` for a binary property, `text/plain` for a scalar, and
/// `application/json` for an object or array.
#[test]
fn multipart_parts_carry_their_resolved_content_types() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 8192];
        let read = stream.read(&mut buf).unwrap();
        let request = String::from_utf8_lossy(&buf[..read]);

        assert!(
            request.contains("content-type: multipart/form-data; boundary="),
            "{request}"
        );
        for (part, content_type) in [
            ("file", "application/octet-stream"),
            ("caption", "text/plain"),
            ("tags", "application/json"),
        ] {
            let name = format!("name=\"{part}\"");
            let position = request.find(&name).unwrap_or_else(|| panic!("{request}"));
            let rest = &request[position..];
            let header = rest.split("\r\n\r\n").next().unwrap();
            assert!(
                header.contains(&format!("Content-Type: {content_type}")),
                "part `{part}` must declare {content_type}: {header}"
            );
        }

        stream
            .write_all(
                b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        stream.flush().unwrap();
    });

    let client = basic_client::BlockingClient::new(&format!("http://{addr}")).unwrap();
    let form = basic_client::types::RequestBody::builder()
        .file(bytes::Bytes::from_static(b"\x00\x01binary"))
        .caption("a caption".to_owned())
        .tags(vec!["x".to_owned()])
        .build()
        .unwrap();
    client.upload_file().body(&form).send().unwrap();

    server.join().unwrap();
}

#[test]
fn required_path_query_parameter_is_not_shadowed_by_codegen_local() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 2048];
        let read = stream.read(&mut buf).unwrap();
        let request = String::from_utf8_lossy(&buf[..read]);

        assert_eq!(
            request.lines().next(),
            Some("GET /files?path=%2Ftmp%2Fexample.txt HTTP/1.1"),
            "{request}"
        );

        stream
            .write_all(
                b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        stream.flush().unwrap();
    });

    let client = basic_client::BlockingClient::new(&format!("http://{addr}")).unwrap();
    client
        .read_file()
        .path("/tmp/example.txt".to_owned())
        .send()
        .expect("read_file sends the caller-provided path query value");

    server.join().unwrap();
}

fn serve_once(content_type: &str, status: &str, body: &'static [u8]) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let content_type = content_type.to_owned();
    let status = status.to_owned();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0u8; 2048];
        let _ = stream.read(&mut request).unwrap();
        let headers = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(headers.as_bytes()).unwrap();
        stream.write_all(body).unwrap();
        stream.flush().unwrap();
    });
    (format!("http://{addr}"), server)
}

#[test]
fn textual_vendor_and_binary_responses_use_raw_wire_codecs() {
    let (base, server) = serve_once("text/html", "200 OK", b"<p>Hello</p>");
    let client = basic_client::BlockingClient::new(&base).unwrap();
    assert_eq!(client.render_html().send().unwrap().into_inner(), "<p>Hello</p>");
    server.join().unwrap();

    let (base, server) = serve_once(
        "application/octocat-stream",
        "200 OK",
        b" /\\_/\\\n( o.o )",
    );
    let client = basic_client::BlockingClient::new(&base).unwrap();
    assert_eq!(client.get_octocat().send().unwrap().into_inner(), " /\\_/\\\n( o.o )");
    server.join().unwrap();

    let (base, server) = serve_once("application/octet-stream", "200 OK", b"\0raw\xff");
    let client = basic_client::BlockingClient::new(&base).unwrap();
    assert_eq!(client.download_raw().send().unwrap().into_inner().as_ref(), b"\0raw\xff");
    server.join().unwrap();
}

/// Wildcard fallback preserves wire bytes despite form alternatives and varying Content-Types.
#[test]
fn wildcard_files_preserve_bytes_for_binary_text_and_json_content_types() {
    for (media, body) in [
        ("image/png", b"\0raw\xff".as_slice()),
        ("text/plain", b"raw file".as_slice()),
        ("application/json", b"{ \"file\": true }\n".as_slice()),
        ("application/octet-stream", b"".as_slice()),
    ] {
        let (base, server) = serve_once(media, "200 OK", body);
        let client = basic_client::BlockingClient::new(&base).unwrap();
        assert_eq!(client.download_wildcard().send().unwrap().into_inner().as_ref(), body);
        server.join().unwrap();
    }
    let (base, server) = serve_once("image/png", "200 OK", b"\0raw\xff");
    let client = basic_client::BlockingClient::new(&base).unwrap();
    assert_eq!(client.download_without_schema().send().unwrap().into_inner().as_ref(), b"\0raw\xff");
    server.join().unwrap();

    let (base, server) = serve_once("application/json", "404 Not Found", b"\"missing\"");
    let client = basic_client::BlockingClient::new(&base).unwrap();
    match client.download_wildcard().send().unwrap_err() {
        basic_client::Error::Api(response) => assert_eq!(response.into_inner(), "missing"),
        other => panic!("expected documented JSON error, got {other:?}"),
    }
    server.join().unwrap();
}

#[test]
#[allow(deprecated)]
fn textual_documented_errors_decode_without_json_quotes() {
    let (base, server) = serve_once("text/plain", "400 Bad Request", b"plain failure");
    let client = basic_client::BlockingClient::new(&base).unwrap();
    match client.get_text_error().send().unwrap_err() {
        basic_client::Error::Api(response) => assert_eq!(response.into_inner(), "plain failure"),
        other => panic!("expected typed textual API error, got {other:?}"),
    }
    server.join().unwrap();
}

#[test]
fn a_documented_not_modified_is_a_result_not_an_error() {
    let (base, server) = serve_once("application/json", "304 Not Modified", b"");
    let client = basic_client::BlockingClient::new(&base).unwrap();
    let response = client.get_cached().send().expect("a documented 304 is not an error");
    assert_eq!(response.status(), 304);
    assert!(matches!(
        response.into_inner(),
        basic_client::GetCachedResponse::Status304
    ));
    server.join().unwrap();

    let (base, server) = serve_once("application/json", "200 OK", b"{\"v\":\"x\"}");
    let client = basic_client::BlockingClient::new(&base).unwrap();
    match client.get_cached().send().unwrap().into_inner() {
        basic_client::GetCachedResponse::Status200(body) => assert_eq!(body.v, "x"),
        other => panic!("expected the 200 variant, got {other:?}"),
    }
    server.join().unwrap();

    // A status the operation does not declare is still an error.
    let (base, server) = serve_once("application/json", "412 Precondition Failed", b"\"no\"");
    let client = basic_client::BlockingClient::new(&base).unwrap();
    match client.get_cached().send().unwrap_err() {
        basic_client::Error::UnexpectedStatus { status, .. } => assert_eq!(status, 412),
        other => panic!("expected an unexpected-status error, got {other:?}"),
    }
    server.join().unwrap();
}

#[test]
fn multi_status_dispatch_uses_each_status_media_codec() {
    let (base, server) = serve_once("text/plain", "200 OK", b"plain success");
    let client = basic_client::BlockingClient::new(&base).unwrap();
    match client.get_raw_multi().send().unwrap().into_inner() {
        basic_client::GetRawMultiResponse::Status200(body) => {
            assert_eq!(body.as_str(), "plain success")
        }
        other => panic!("expected text success variant, got {other:?}"),
    }
    server.join().unwrap();

    let (base, server) = serve_once("application/octet-stream", "201 Created", b"raw success");
    let client = basic_client::BlockingClient::new(&base).unwrap();
    match client.get_raw_multi().send().unwrap().into_inner() {
        basic_client::GetRawMultiResponse::Status201(body) => {
            assert_eq!(&body[..], b"raw success")
        }
        other => panic!("expected binary success variant, got {other:?}"),
    }
    server.join().unwrap();

    let (base, server) = serve_once("application/octet-stream", "409 Conflict", b"raw failure");
    let client = basic_client::BlockingClient::new(&base).unwrap();
    match client.get_raw_multi().send().unwrap_err() {
        basic_client::Error::Api(response) => match response.into_inner() {
            basic_client::GetRawMultiError::Status409(body) => {
                assert_eq!(&body[..], b"raw failure")
            }
            other => panic!("expected binary error variant, got {other:?}"),
        },
        other => panic!("expected typed API error, got {other:?}"),
    }
    server.join().unwrap();
}

#[test]
fn xml_error_enum_types_every_documented_status() {
    let order = basic_client::types::XmlOrder::builder()
        .id(1)
        .sku("ABC".to_owned())
        .build()
        .unwrap();
    let (base, server) = serve_once(
        "application/xml",
        "422 Unprocessable Entity",
        b"<XmlReceipt><ReceiptCode>BAD</ReceiptCode></XmlReceipt>",
    );
    let client = basic_client::BlockingClient::new(&base).unwrap();
    match client.submit_order().body(&order).send().unwrap_err() {
        basic_client::Error::Api(response) => match response.into_inner() {
            basic_client::SubmitOrderError::Status422(receipt) => assert_eq!(receipt.code, "BAD"),
            other => panic!("expected XML 422 variant, got {other:?}"),
        },
        other => panic!("expected typed API error, got {other:?}"),
    }
    server.join().unwrap();

    let (base, server) = serve_once("text/plain", "404 Not Found", b"");
    let client = basic_client::BlockingClient::new(&base).unwrap();
    match client.submit_order().body(&order).send().unwrap_err() {
        basic_client::Error::Api(response) => {
            assert!(matches!(
                response.into_inner(),
                basic_client::SubmitOrderError::Status404
            ))
        }
        other => panic!("expected typed API error, got {other:?}"),
    }
    server.join().unwrap();
}
"##,
    )
    .unwrap();

    // Prove schema defaults are never applied: an absent optional field with a `default` decodes
    // as `None` and is not serialized, while a required field still comes from the payload.
    std::fs::create_dir_all(out.join("tests")).unwrap();
    std::fs::write(
        out.join("tests/defaults.rs"),
        r##"
#[test]
fn absent_optional_fields_stay_absent_despite_schema_defaults() {
    let settings: basic_client::types::Settings =
        serde_json::from_str(r#"{"retries": 7}"#).unwrap();
    assert_eq!(settings.color, None);
    assert_eq!(settings.enabled, None);
    assert_eq!(settings.ratio, None);
    assert_eq!(settings.wide, None);
    assert_eq!(settings.mode, None);
    assert_eq!(settings.retries, 7);
    assert_eq!(
        serde_json::to_value(&settings).unwrap(),
        serde_json::json!({"retries": 7})
    );
}

#[test]
fn pattern_properties_capture_into_typed_overflow_map() {
    // The declared `host` field is typed; every non-declared property is captured by the flatten
    // `BTreeMap<String, String>` overflow that `patternProperties` lowered to.
    let headers: basic_client::types::Headers =
        serde_json::from_str(r#"{"host": "h", "x-a": "1", "x-b": "2"}"#).unwrap();
    assert_eq!(headers.host.as_deref(), Some("h"));
    assert_eq!(headers.additional.get("x-a").map(String::as_str), Some("1"));
    assert_eq!(headers.additional.get("x-b").map(String::as_str), Some("2"));
}

#[test]
fn null_mixed_enum_field_is_option_of_enum() {
    // The null-mixed `Priority` enum lowered to a real Rust enum used behind `Option`. The member
    // is optional too, so absence and an explicit `null` stay apart: `None` is absent,
    // `Some(None)` is `null`, and a string value is the variant.
    let absent: basic_client::types::User =
        serde_json::from_str(r#"{"id": "u", "name": "n"}"#).unwrap();
    assert_eq!(absent.priority, None);

    let explicit_null: basic_client::types::User =
        serde_json::from_str(r#"{"id": "u", "name": "n", "priority": null}"#).unwrap();
    assert_eq!(explicit_null.priority, Some(None));

    let set: basic_client::types::User =
        serde_json::from_str(r#"{"id": "u", "name": "n", "priority": "high"}"#).unwrap();
    assert_eq!(set.priority, Some(Some(basic_client::types::Priority::High)));
}

#[test]
fn all_of_compatible_constraints_keep_the_narrow_typed_intersection() {
    let json = serde_json::json!({
        "run_id": 7,
        "status": "queued",
        "marker": null,
        "labels": ["linux", "x64"],
        "steps": [{"name": "build"}],
        "empty_only": [],
    });
    let refined: basic_client::types::Refined = serde_json::from_value(json.clone()).unwrap();

    // `number & integer` is emitted as an integer, and exact JSON null is Rust unit.
    assert_eq!(refined.run_id, 7_i64);
    assert_eq!(refined.marker, ());
    assert_eq!(serde_json::to_value(refined).unwrap(), json);

    let invalid = serde_json::json!({
        "run_id": 7,
        "status": "queued",
        "marker": null,
        "labels": ["linux"],
        "steps": [{"name": "build"}],
        "empty_only": [null],
    });
    assert!(serde_json::from_value::<basic_client::types::Refined>(invalid).is_err());
}

#[test]
fn overlapping_unions_enforce_one_of_and_canonicalize_any_of() {
    let string: basic_client::types::AnyString =
        serde_json::from_str(r#""special""#).unwrap();
    assert!(matches!(
        string,
        basic_client::types::AnyString::StringLiteral(_)
    ));

    let number: basic_client::types::AnyNumber = serde_json::from_str("7").unwrap();
    assert!(matches!(
        number,
        basic_client::types::AnyNumber::AnyNumberVariant1(_)
    ));

    let owner: basic_client::types::AnyOwner =
        serde_json::from_str(r#"{"id":7}"#).unwrap();
    assert!(matches!(
        owner,
        basic_client::types::AnyOwner::DetailedOwner(_)
    ));

    // Both branches accept `special`, so oneOf rejects it. A manually constructed broad branch is
    // revalidated during serialization and rejected for the same reason.
    assert!(serde_json::from_str::<basic_client::types::OneOverlap>(r#""special""#).is_err());
    let ambiguous = basic_client::types::OneOverlap::OneOverlapVariant0(Box::new(
        "special".to_owned(),
    ));
    assert!(serde_json::to_value(ambiguous).is_err());
    assert!(serde_json::from_str::<basic_client::types::OneOverlap>(r#""other""#).is_ok());
}

#[test]
fn constant_keyed_variants_win_over_an_open_fallback() {
    use basic_client::types::Contact;
    let decode = |json: serde_json::Value| serde_json::from_value::<Contact>(json).unwrap();

    let sms = decode(serde_json::json!({"platform": "sms", "handle": "+1"}));
    assert!(matches!(sms, Contact::SmsContact(_)));
    // A member the closed variant does not declare is ignored, and the variant is kept.
    let sms = decode(serde_json::json!({"platform": "sms", "handle": "+1", "addedLater": 1}));
    assert!(matches!(sms, Contact::SmsContact(_)));
    assert_eq!(
        serde_json::to_value(&sms).unwrap(),
        serde_json::json!({"platform": "sms", "handle": "+1"})
    );
    // The open variant keeps it.
    let email = decode(serde_json::json!({"platform": "email", "address": "a@b", "addedLater": 1}));
    assert!(matches!(email, Contact::EmailContact(_)));
    assert_eq!(serde_json::to_value(&email).unwrap()["addedLater"], 1);

    // An unknown constant, or a known one whose variant cannot read the value, is the fallback.
    let unknown = decode(serde_json::json!({"platform": "fax", "handle": "+1"}));
    assert!(matches!(unknown, Contact::UnknownContact(_)));
    let unreadable = decode(serde_json::json!({"platform": "sms"}));
    assert!(matches!(unreadable, Contact::UnknownContact(_)));

    // A variant that is a union keys on the constants all of its variants share.
    use basic_client::types::{Post, SmsPost};
    let post: Post =
        serde_json::from_value(serde_json::json!({"platform": "sms", "state": "sent", "addedLater": 1}))
            .unwrap();
    assert!(matches!(&post, Post::SmsPost(inner) if matches!(**inner, SmsPost::SmsSent(_))));
    let post: Post =
        serde_json::from_value(serde_json::json!({"platform": "fax", "state": "sent"})).unwrap();
    assert!(matches!(post, Post::UnknownPost(_)));
}

#[test]
fn a_constant_keyed_one_of_encodes_what_it_decodes() {
    use basic_client::types::SecretReveal;
    for json in [
        serde_json::json!({"alreadyRevealed": true}),
        serde_json::json!({"alreadyRevealed": false, "secret": "s"}),
        serde_json::json!({"alreadyRevealed": false, "secret": null}),
    ] {
        let reveal: SecretReveal = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(&reveal).unwrap(), json);
    }
    let revealed: SecretReveal =
        serde_json::from_value(serde_json::json!({"alreadyRevealed": true, "addedLater": 1}))
            .unwrap();
    assert!(matches!(revealed, SecretReveal::SecretAlreadyRevealed(_)));
    assert_eq!(
        serde_json::to_value(&revealed).unwrap(),
        serde_json::json!({"alreadyRevealed": true})
    );
}

#[test]
fn a_type_array_of_scalars_and_null_is_a_nullable_union() {
    use basic_client::types::MixedCode;
    for json in [serde_json::json!(7), serde_json::json!("seven"), serde_json::Value::Null] {
        let code: Option<MixedCode> = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(code.is_none(), json.is_null());
        assert_eq!(serde_json::to_value(&code).unwrap(), json);
    }
    assert!(serde_json::from_value::<Option<MixedCode>>(serde_json::json!(true)).is_err());
}

#[test]
fn mixed_discriminator_dispatches_arrays_by_category_and_objects_by_tag() {
    let directory: basic_client::types::MixedContent =
        serde_json::from_str(r#"["README.md"]"#).unwrap();
    assert!(matches!(
        directory,
        basic_client::types::MixedContent::MixedContentVariant0(_)
    ));

    let file: basic_client::types::MixedContent =
        serde_json::from_str(r#"{"type":"file","content":"hello"}"#).unwrap();
    assert!(matches!(
        file,
        basic_client::types::MixedContent::ContentFile(_)
    ));
    assert_eq!(
        serde_json::to_value(file).unwrap(),
        serde_json::json!({"type": "file", "content": "hello"})
    );
}

#[test]
fn component_nullability_propagates_through_ref() {
    // A REQUIRED field referencing the nullable `Priority` component is `Option<Priority>`: the key
    // must be present, but `null` deserializes to `None` and a string to the variant. This only
    // holds if the component's nullability propagated to the `$ref` use site.
    let null_priority: basic_client::types::Ticket =
        serde_json::from_str(r#"{"priority": null, "history": []}"#).unwrap();
    assert_eq!(null_priority.priority, None);

    // An array of the nullable component is `Vec<Option<Priority>>`: a `null` element is accepted.
    let set: basic_client::types::Ticket =
        serde_json::from_str(r#"{"priority": "high", "history": ["low", null]}"#).unwrap();
    assert_eq!(set.priority, Some(basic_client::types::Priority::High));
    assert_eq!(
        set.history,
        vec![Some(basic_client::types::Priority::Low), None]
    );
}

#[test]
fn all_of_merged_struct_carries_every_member_field() {
    // `Account` merged a `$ref` base (id, required), an inline member (label, required) and a
    // sibling property (owner, optional). Required fields are plain, the optional is `Option`, and a
    // payload carrying all three deserializes into the single flattened struct.
    let account: basic_client::types::Account =
        serde_json::from_str(r#"{"id": "a1", "label": "L", "owner": "o"}"#).unwrap();
    assert_eq!(account.id, "a1");
    assert_eq!(account.label, "L");
    assert_eq!(account.owner.as_deref(), Some("o"));
}

#[test]
fn discriminated_union_round_trips_with_tag() {
    // Cat DECLARES `petType` as a required property — the shape that broke serde internal tagging
    // ("missing field petType"). The custom buffer-to-Value Deserialize hands the WHOLE value to the
    // variant, so Cat's own `pet_type` field is filled, and re-serialization keeps the tag.
    let pet: basic_client::types::Pet =
        serde_json::from_str(r#"{"petType": "cat", "name": "Whiskers"}"#).unwrap();
    match &pet {
        basic_client::types::Pet::Cat(cat) => {
            assert_eq!(cat.name, "Whiskers");
            assert_eq!(cat.pet_type, "cat");
        }
        other => panic!("expected Cat variant, got {other:?}"),
    }
    let json = serde_json::to_value(&pet).unwrap();
    assert_eq!(json["petType"], "cat");
    assert_eq!(json["name"], "Whiskers");

    // Dog does NOT declare `petType`; the custom Serialize re-inserts the tag it would otherwise
    // lack, and deserialization still routes by the tag.
    let dog: basic_client::types::Pet =
        serde_json::from_str(r#"{"petType": "dog", "bark": true}"#).unwrap();
    assert!(matches!(dog, basic_client::types::Pet::Dog(_)));
    let json = serde_json::to_value(&dog).unwrap();
    assert_eq!(json["petType"], "dog");
    assert_eq!(json["bark"], true);
}

#[test]
fn nullable_variant_union_resolves_null_at_option() {
    // A `null` payload resolves at the outer `Option` (variant nullability hoisted to the union),
    // and non-null string/array content routes to the right disjoint variant and re-serializes as a
    // bare value.
    let null: basic_client::types::User =
        serde_json::from_str(r#"{"id": "u", "name": "n", "notes": null}"#).unwrap();
    // `notes` is optional as well, so `null` is present-and-null, apart from absent.
    assert!(matches!(null.notes, Some(None)));

    let text: basic_client::types::User =
        serde_json::from_str(r#"{"id": "u", "name": "n", "notes": "hi"}"#).unwrap();
    assert_eq!(
        serde_json::to_value(&text.notes).unwrap(),
        serde_json::json!("hi")
    );

    let list: basic_client::types::User =
        serde_json::from_str(r#"{"id": "u", "name": "n", "notes": ["a", "b"]}"#).unwrap();
    assert_eq!(
        serde_json::to_value(&list.notes).unwrap(),
        serde_json::json!(["a", "b"])
    );
}

#[test]
fn disjoint_union_round_trips_without_wrapper() {
    // A `string` payload deserializes to the string variant and re-serializes as a BARE string —
    // no tag, no wrapper (Issue #9, strategy B custom Serialize).
    let text: basic_client::types::StringOrList =
        serde_json::from_str(r#""hello""#).unwrap();
    assert_eq!(serde_json::to_string(&text).unwrap(), r#""hello""#);

    // An `array` payload deserializes to the array variant and re-serializes as a bare array.
    let list: basic_client::types::StringOrList =
        serde_json::from_str(r#"["a","b"]"#).unwrap();
    assert_eq!(serde_json::to_string(&list).unwrap(), r#"["a","b"]"#);
}

#[test]
fn multi_status_response_enums_carry_typed_variants() {
    // Issue #10: the two success statuses lowered to a `GetMultiResponse` enum and the two error
    // statuses to a `GetMultiError` enum, each variant carrying that status's typed body. The
    // variants deserialize their bodies (the same `serde_json::from_slice` the generated dispatch
    // runs after selecting by HTTP status), proving the types are real and payload-carrying — not
    // `serde_json::Value`.
    let ok: basic_client::types::MultiOk = serde_json::from_str(r#"{"ok":"yes"}"#).unwrap();
    match basic_client::GetMultiResponse::Status200(Box::new(ok)) {
        basic_client::GetMultiResponse::Status200(body) => assert_eq!(body.ok, "yes"),
        other => panic!("expected Status200, got {other:?}"),
    }
    let created: basic_client::types::MultiCreated =
        serde_json::from_str(r#"{"id":7}"#).unwrap();
    match basic_client::GetMultiResponse::Status201(Box::new(created)) {
        basic_client::GetMultiResponse::Status201(body) => assert_eq!(body.id, 7),
        other => panic!("expected Status201, got {other:?}"),
    }
    // The documented bodyless 204 is a payload-free unit variant (carries no body).
    assert!(matches!(
        basic_client::GetMultiResponse::Status204,
        basic_client::GetMultiResponse::Status204
    ));

    let not_found: basic_client::types::NotFoundError =
        serde_json::from_str(r#"{"reason":"gone"}"#).unwrap();
    match basic_client::GetMultiError::Status404(Box::new(not_found)) {
        basic_client::GetMultiError::Status404(body) => assert_eq!(body.reason, "gone"),
        other => panic!("expected Status404, got {other:?}"),
    }
    let conflict: basic_client::types::ConflictError =
        serde_json::from_str(r#"{"detail":"dup"}"#).unwrap();
    match basic_client::GetMultiError::Status409(Box::new(conflict)) {
        basic_client::GetMultiError::Status409(body) => assert_eq!(body.detail, "dup"),
        other => panic!("expected Status409, got {other:?}"),
    }
}

#[test]
fn multipart_body_struct_has_typed_form_part_fields() {
    // Issue #12: the multipart/form-data body lowered to a typed struct whose fields are the form
    // parts. The binary `file` part is `bytes::Bytes` (its `serde` impls compile only because the
    // synthesized Cargo.toml enabled bytes' `serde` feature), `caption` a required `String`, and the
    // optional `count`/`tags` are `Option`. Constructing the value proves the field types; the
    // generated `upload_file` method (compiled here) builds the `reqwest::multipart::Form` from it,
    // which compiles only with reqwest's `multipart` feature enabled.
    let body = basic_client::types::RequestBody::builder()
        .file(bytes::Bytes::from_static(b"hello"))
        .caption("a caption".to_owned())
        .count(3)
        .tags(vec!["x".to_owned(), "y".to_owned()])
        .build()
        .unwrap();
    assert_eq!(&body.file[..], b"hello");
    assert_eq!(body.caption, "a caption");
    assert_eq!(body.count, Some(3));
    assert_eq!(body.tags.as_deref(), Some(&["x".to_owned(), "y".to_owned()][..]));
}

#[test]
fn streaming_op_item_type_is_typed_not_json_value() {
    // Issue #14: the SSE `/chat/stream` response schema lowered to a real `ChatChunk` type — the
    // streamed item of the `EventStream<ChatChunk>` the `stream_chat` method returns (that signature
    // and the embedded runtime `EventStream` are compile-verified by this crate's build). The item
    // type is a typed struct, never `serde_json::Value`; deserializing a frame the way the runtime's
    // `next` does proves it.
    let chunk: basic_client::types::ChatChunk =
        serde_json::from_str(r#"{"delta": "hi"}"#).unwrap();
    assert_eq!(chunk.delta, "hi");
}

#[test]
fn xml_body_types_carry_attribute_and_rename() {
    // Issue #13: the XML request/response bodies lowered to typed structs whose serde wire names
    // honor the `xml` hints — `XmlOrder.id` is an attribute (`xml.attribute` → serde `@id`), `sku` a
    // child element, and `XmlReceipt.code` is renamed via `xml.name` to `ReceiptCode`. The generated
    // crate depends on quick-xml (proving the conditional `xml` feature was enabled in its
    // Cargo.toml), so this exercises the same codec the `submit_order` method's `to_xml`/decode use.
    let order = basic_client::types::XmlOrder::builder()
        .id(42)
        .sku("ABC".to_owned())
        .build()
        .unwrap();
    let xml = quick_xml::se::to_string(&order).unwrap();
    assert!(xml.contains("id=\"42\""), "{xml}");
    assert!(xml.contains("<sku>ABC</sku>"), "{xml}");

    let receipt: basic_client::types::XmlReceipt =
        quick_xml::de::from_str("<XmlReceipt><ReceiptCode>OK</ReceiptCode></XmlReceipt>").unwrap();
    assert_eq!(receipt.code, "OK");
    assert_eq!(receipt.note, None);
}

#[test]
fn json_only_schema_with_xml_metadata_keeps_original_json_names() {
    // Issue #13 regression guard: `JsonMeta` carries `xml.attribute`/`xml.name` hints but is used
    // only by a JSON operation, so the format-agnostic serde rename is SUPPRESSED. JSON must use the
    // original `id`/`sku` names — deserializing a normal server payload succeeds and re-serializing
    // produces the same names (never `@id`/`ProductSku`), proving JSON is uncorrupted.
    let parsed: basic_client::types::JsonMeta =
        serde_json::from_str(r#"{"id": 5, "sku": "Z9"}"#).unwrap();
    assert_eq!(parsed.id, 5);
    assert_eq!(parsed.sku, "Z9");
    let back = serde_json::to_string(&parsed).unwrap();
    assert!(back.contains(r#""id":5"#), "{back}");
    assert!(back.contains(r#""sku":"Z9""#), "{back}");
    assert!(!back.contains("@id"), "{back}");
    assert!(!back.contains("ProductSku"), "{back}");
}

#[derive(Debug, Default)]
struct CaptureUrl(std::sync::Mutex<Option<String>>);

impl basic_client::HttpBackend for CaptureUrl {
    fn execute(&self, request: reqwest::Request) -> basic_client::ExecuteFuture<'_> {
        *self.0.lock().unwrap() = Some(request.url().to_string());
        // Stop at the transport boundary: no socket, service or asynchronous runtime needed.
        Box::pin(std::future::pending())
    }
}

#[test]
fn optional_params_are_set_through_fluent_setters() {
    // Each optional param is a consuming setter on the request, taking the inner `T` (never
    // `Option<T>`). `getUser` has an ordinary optional query param (`page`) and a NULLABLE optional
    // one (`filter`, `type: [integer, "null"]`), whose setter takes the bare `i64` or an `Option`.
    // An unset param is not sent at all, and neither is one set to `None`.
    use std::future::Future;
    type Setters = fn(basic_client::GetUserBuilder<'_>) -> basic_client::GetUserBuilder<'_>;
    let cases: [(Setters, &str); 4] = [
        (|request| request, ""),
        (|request| request.page(2).filter(7), "?page=2&filter=7"),
        (|request| request.filter(Some(7)).r#type("t".to_owned()), "?filter=7&type=t"),
        (|request| request.filter(None), ""),
    ];
    for (set, query) in cases {
        let backend = std::sync::Arc::new(CaptureUrl::default());
        let client = basic_client::Client::with_backend(backend.clone(), "https://api.example.com")
            .unwrap()
            .with_credential(
                "bearer",
                basic_client::Credential::Bearer("token".to_owned().into()),
            );
        let mut call = std::pin::pin!(set(client.get_user("u".to_owned())).send());
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(call.as_mut().poll(&mut context).is_pending());
        assert_eq!(
            backend.0.lock().unwrap().as_deref(),
            Some(format!("https://api.example.com/users/u{query}").as_str())
        );
    }
}

#[test]
fn generated_support_module_exposes_link_paginator() {
    // Issue #27: the generic Link-header paginator is a runtime helper re-exported at the crate root
    // (`basic_client::LinkPaginator` / `basic_client::next_link`), so a generated client can drive
    // Link/RFC-8288 pagination with no per-operation codegen. Constructing one via
    // `client.core().paginate_links::<T>(url)` compiles under clippy -D warnings, proving the
    // embedded `support::paginate` module is present and wired.
    let client = basic_client::Client::new("https://api.example.com").unwrap();
    let first = reqwest::Url::parse("https://api.example.com/items?page=1").unwrap();
    let pages: basic_client::LinkPaginator<Vec<i64>> = client.core().paginate_links(first);
    assert!(pages.has_next());

    // The pure `rel="next"` header helper is exposed too: no `Link` header → no next page.
    let mut headers = reqwest::header::HeaderMap::new();
    assert!(basic_client::next_link(&headers).is_none());
    headers.insert(
        reqwest::header::LINK,
        r#"<https://api.example.com/items?page=2>; rel="next""#
            .parse()
            .unwrap(),
    );
    assert_eq!(
        basic_client::next_link(&headers).unwrap().as_str(),
        "https://api.example.com/items?page=2"
    );
}

#[test]
fn custom_http_backend_plugs_into_non_generic_client() {
    // Issue #11: the transport seam is re-exported at the crate root
    // (`basic_client::HttpBackend` / `ExecuteFuture` / `ReqwestBackend`), so a consumer can
    // implement their own transport and plug it via `Client::with_backend` WITHOUT `Client`
    // becoming generic. A trivial backend compiles (under clippy -D warnings) and constructs a
    // client. This test only exercises construction, so the transport is never polled — the runtime
    // crate's own tests prove that dispatch actually routes through the installed backend.
    #[derive(Debug)]
    struct TestBackend;
    impl basic_client::HttpBackend for TestBackend {
        fn execute(&self, _request: reqwest::Request) -> basic_client::ExecuteFuture<'_> {
            Box::pin(async { unreachable!("transport is never exercised in this construction test") })
        }
    }

    let backend: std::sync::Arc<dyn basic_client::HttpBackend> = std::sync::Arc::new(TestBackend);
    let _client = basic_client::Client::with_backend(backend, "https://api.example.com").unwrap();

    // Back-compat: the pre-existing `new` / `with_client` constructors still work and install the
    // default reqwest-backed transport.
    let _default = basic_client::Client::new("https://api.example.com").unwrap();
    let _byo = basic_client::Client::with_client(
        reqwest::Client::new(),
        "https://api.example.com",
    )
    .unwrap();

    // The default backend type is nameable and usable as an `HttpBackend` too.
    let _reqwest_backend: std::sync::Arc<dyn basic_client::HttpBackend> =
        std::sync::Arc::new(basic_client::ReqwestBackend::new(reqwest::Client::new()));
}

#[test]
fn retry_backend_wraps_an_inner_backend() {
    // Issue #17: the retry adapter is re-exported at the crate root (`basic_client::RetryBackend`
    // / `RetryPolicy` / `RetryOutcome` / `exponential_backoff`). A consumer implements a policy
    // that decides retry AND supplies the wait (bring-your-own timing — no tokio in the runtime),
    // wraps their backend in a `RetryBackend`, and installs it via `Client::with_backend`, all
    // without `Client` becoming generic. This construction test compiles under clippy -D warnings;
    // the runtime crate's own tests prove the retry loop actually retries.
    use std::future::Future;
    use std::pin::Pin;
    use std::time::Duration;

    #[derive(Debug)]
    struct TrivialBackend;
    impl basic_client::HttpBackend for TrivialBackend {
        fn execute(&self, _request: reqwest::Request) -> basic_client::ExecuteFuture<'_> {
            Box::pin(async { unreachable!("transport is never exercised in this construction test") })
        }
    }

    struct BackoffPolicy;
    impl basic_client::RetryPolicy for BackoffPolicy {
        fn retry<'a>(
            &'a self,
            attempt: u32,
            outcome: &basic_client::RetryOutcome<'_>,
        ) -> Option<Pin<Box<dyn Future<Output = ()> + Send + 'a>>> {
            if attempt < 3 && outcome.is_transient() {
                // A real policy would await the caller's timer here (e.g. tokio::time::sleep); a
                // ready future keeps this construction test runtime-free.
                let _wait = basic_client::exponential_backoff(
                    attempt,
                    Duration::from_millis(50),
                    Duration::from_secs(2),
                );
                Some(Box::pin(std::future::ready(())))
            } else {
                None
            }
        }
    }

    let inner: std::sync::Arc<dyn basic_client::HttpBackend> = std::sync::Arc::new(TrivialBackend);
    let retry = basic_client::RetryBackend::new(inner, std::sync::Arc::new(BackoffPolicy));
    let backend: std::sync::Arc<dyn basic_client::HttpBackend> = std::sync::Arc::new(retry);
    let _client = basic_client::Client::with_backend(backend, "https://api.example.com").unwrap();
}

#[test]
fn middleware_backend_wraps_an_inner_backend() {
    // Issue #20: the interceptor middleware is re-exported at the crate root
    // (`basic_client::Middleware` / `Next` / `MiddlewareBackend`). A consumer implements a trivial
    // header-injecting middleware, layers it onto a `MiddlewareBackend`, and installs the whole
    // chain via `Client::with_backend` — all without `Client` becoming generic. This construction
    // test compiles under clippy -D warnings; the runtime crate's own tests prove the chain
    // actually observes/modifies/short-circuits and composes in order.
    #[derive(Debug)]
    struct TrivialBackend;
    impl basic_client::HttpBackend for TrivialBackend {
        fn execute(&self, _request: reqwest::Request) -> basic_client::ExecuteFuture<'_> {
            Box::pin(async { unreachable!("transport is never exercised in this construction test") })
        }
    }

    // A middleware that inserts a header on the way in, then proceeds to the rest of the chain via
    // `Next::run`. Modifying the request before `run` and returning `run`'s future directly is the
    // simplest shape; the trait's `'a` ties the borrow of `self`, the `Next`, and the boxed future.
    #[derive(Debug)]
    struct InjectHeader;
    impl basic_client::Middleware for InjectHeader {
        fn handle<'a>(
            &'a self,
            mut request: reqwest::Request,
            next: basic_client::Next<'a>,
        ) -> basic_client::ExecuteFuture<'a> {
            request.headers_mut().insert(
                reqwest::header::HeaderName::from_static("x-generated-mw"),
                reqwest::header::HeaderValue::from_static("on"),
            );
            next.run(request)
        }
    }

    let inner: std::sync::Arc<dyn basic_client::HttpBackend> = std::sync::Arc::new(TrivialBackend);
    let middleware = basic_client::MiddlewareBackend::new(inner).layer(std::sync::Arc::new(InjectHeader));
    let backend: std::sync::Arc<dyn basic_client::HttpBackend> = std::sync::Arc::new(middleware);
    let _client = basic_client::Client::with_backend(backend, "https://api.example.com").unwrap();
}
"##,
    )
    .unwrap();
    let status = Command::new("cargo")
        .arg("test")
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(status.success());

    // Issue #19: the same generated crate must also build and lint clean WITH the `blocking` feature,
    // proving the `BlockingClient` type and its blocking methods compile under clippy -D warnings.
    let status = Command::new("cargo")
        .args(["build", "--features", "blocking"])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "generated crate must build with --features blocking"
    );

    let status = Command::new("cargo")
        .args(["clippy", "--features", "blocking", "--", "-D", "warnings"])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "generated crate must pass clippy -D warnings with --features blocking"
    );

    // Drive the blocking round-trip test under the feature (it is `#![cfg(feature = "blocking")]`, so
    // it only exists here). This exercises a real HTTP round-trip through a blocking method.
    let status = Command::new("cargo")
        .args(["test", "--features", "blocking", "--test", "blocking"])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "the BlockingClient round-trip must pass with --features blocking"
    );
}

#[test]
fn rejects_openapi_30_without_conversion() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(
        &spec,
        BASIC_SPEC.replace("openapi: 3.1.0", "openapi: 3.0.3"),
    )
    .unwrap();

    let report = spargen::check(&Spec::new(Utf8PathBuf::from_path_buf(spec).unwrap()));

    assert_eq!(report.outcome, Outcome::Rejected);
    assert!(report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == Code::UnsupportedOpenApiVersion));
}

#[test]
fn generated_module_compiles_in_oas32_crate_with_query_method() {
    // OpenAPI 3.2 lowers through the same frontend. This spec exercises the new fixed `QUERY`
    // method (which must emit a real client method) alongside a plain `get`, and must produce a
    // module in an application-owned crate that passes `cargo check` + `cargo clippy -D warnings`.
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(&spec, OAS32_SPEC).unwrap();
    let out = temp.path().join("client");

    let report = generate_fixture_crate(&spec, &out, "oas32_client");

    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");
    assert!(report
        .diagnostics
        .iter()
        .all(|diagnostic| diagnostic.severity != spargen::Severity::Error));

    let generated_path = out.join("src/lib.rs");
    let mut generated = std::fs::read_to_string(&generated_path).unwrap();
    generated.push_str(
        r#"
#[allow(dead_code)]
fn assert_standard_stream<S: futures_core::Stream<Item = Result<types::AdminEvent, StreamError>>>() {}
#[allow(dead_code)]
fn assert_generated_stream_surface() {
    assert_standard_stream::<EventStream<types::AdminEvent>>();
}
#[allow(dead_code)]
fn assert_reconnect_policy_is_public<P: ReconnectPolicy>() {}
"#,
    );
    std::fs::write(&generated_path, &generated).unwrap();

    let status = Command::new("cargo")
        .arg("check")
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(status.success());

    let status = Command::new("cargo")
        .args(["clippy", "--", "-D", "warnings"])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(status.success());

    // The QUERY operation lowered to a real client method (compile-verified above); prove the
    // method exists in the emitted source so a regression that drops QUERY is caught.
    let generated = std::fs::read_to_string(out.join("src/lib.rs")).unwrap();
    assert!(
        generated.contains("pub fn search_records"),
        "QUERY operation should emit a client method"
    );
    assert!(
        generated.contains("reqwest::Method::from_bytes(b\"QUERY\")"),
        "QUERY method should be built from its token bytes"
    );

    // The OpenAPI 3.2 streaming response recognizes the standard SSE envelope annotation and types
    // the stream as its JSON `data.contentSchema`, not as the envelope object.
    let flat: String = generated.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("pub fn stream_events"),
        "streaming operation should emit a client method"
    );
    assert!(
        flat.contains("support :: EventStream < types :: AdminEvent >")
            || flat.contains("support::EventStream<types::AdminEvent>"),
        "SSE contentSchema must type EventStream as the JSON payload: {flat}"
    );

    // Wire-level 3.2 coverage: `in: querystring`, `style: cookie`, typed server variables, and a
    // typed response-header accessor, all against a real socket. Without this the 3.2 constructs
    // are only compile-verified, and a construct can compile while sending the wrong bytes.
    std::fs::create_dir_all(out.join("tests")).unwrap();
    std::fs::write(
        out.join("tests/wire.rs"),
        r##"#![cfg(feature = "blocking")]

use std::io::{Read, Write};
use std::net::TcpListener;

#[test]
fn oas32_constructs_reach_the_wire() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let read = stream.read(&mut buf).unwrap();
        let request = String::from_utf8_lossy(&buf[..read]);
        let request_line = request.lines().next().unwrap();

        // `in: querystring` with `content: application/x-www-form-urlencoded` serializes the whole
        // object into the query string.
        assert!(request_line.starts_with("GET /records?term="), "{request}");
        assert!(request_line.contains("term=a%20b"), "{request}");
        // `style: cookie` sends the value verbatim — the one cookie style that never encodes.
        assert!(request.contains("cookie: session=a/b\r\n"), "{request}");

        let body = r#"[{"id":"r1"}]"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Total-Count: 42\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(response.as_bytes()).unwrap();
        stream.flush().unwrap();
    });

    // A templated server resolves with every variable at its declared default, and the typed enum
    // makes an out-of-enum region unconstructible.
    assert_eq!(oas32_client::servers::default_url(), "https://us.example.com/v1");
    assert_eq!(
        oas32_client::servers::Server::new()
            .region(oas32_client::servers::ServerRegion::Eu)
            .version("v2")
            .url(),
        "https://eu.example.com/v2"
    );

    let filter = oas32_client::types::Query::builder()
        .term("a b".to_owned())
        .build()
        .unwrap();
    let client = oas32_client::BlockingClient::new(&format!("http://{addr}")).unwrap();
    let response = client
        .list_records()
        .filter(filter)
        .session("a/b".to_owned())
        .send()
        .unwrap();

    // Documented response headers are read through a typed accessor, as an explicit second step —
    // a malformed header can never turn a successful call into a failure.
    let headers = oas32_client::ListRecordsStatus200Headers::from_response(&response).unwrap();
    assert_eq!(headers.x_total_count, 42);
    assert_eq!(response.into_inner()[0].id, "r1");

    server.join().unwrap();
}
"##,
    )
    .unwrap();

    let status = Command::new("cargo")
        .args(["test", "--features", "blocking", "--test", "wire"])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "the OpenAPI 3.2 wire round-trip must pass with --features blocking"
    );
}

#[test]
fn omit_overlay_removes_unsupported_operation() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(&spec, SPEC_WITH_UNSUPPORTED_OPERATION).unwrap();
    let out = temp.path().join("client.rs");
    let config = Spec::new(Utf8PathBuf::from_path_buf(spec).unwrap())
        .omit(spargen::omit! {
            operations {
                post "/upload";
            }
        })
        .build(Utf8PathBuf::from_path_buf(out).unwrap())
        .cargo(CargoIntegration::Off);

    let report = spargen::generate(&config);

    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");
    assert!(report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == Code::OmittedConstruct));
}

/// Issue #34 (layer A) — GENERATED-CODE property round-trip. Generate a module in a fixture crate carrying
/// the representative union/allOf types (a discriminated union, a structurally-disjoint
/// string-vs-array union, a required-key-disjoint closed-object union, a nullable-variant union, and
/// an `allOf`-merged struct), then add `proptest` as a dev-dependency OF THE HARNESS-SCAFFOLDED
/// CRATE ONLY and drive a `roundtrip` module appended to it that round-trips MANY random values through
/// the real emitted serde code. The types derive `Serialize`/`Deserialize` but NOT `PartialEq`, so
/// stability is asserted via re-serialized `serde_json::Value` equality (serialize→deserialize→
/// serialize is a fixed point) — this catches a disjoint union misrouting a value to the wrong
/// variant (j2 would differ) and `allOf` field loss. A stronger per-variant assertion proves a value
/// built as variant K deserializes back onto variant K (not misrouted).
///
/// Confirms, before appending, that the fixture manifest carries no `proptest`: the dependency is
/// scoped strictly to this throwaway test crate.
#[test]
fn union_and_allof_roundtrip_under_proptest() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(&spec, ROUNDTRIP_SPEC).unwrap();
    let out = temp.path().join("client");

    let report = generate_fixture_crate(&spec, &out, "roundtrip_client");
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");

    // The property-test dependency is exclusively scaffolding for this test harness's crate.
    let mut manifest = std::fs::read_to_string(out.join("Cargo.toml")).unwrap();
    assert!(
        !manifest.contains("proptest"),
        "fixture manifest must not carry proptest: {manifest}"
    );
    manifest.push_str("\n[dev-dependencies]\nproptest = \"1\"\n");
    std::fs::write(out.join("Cargo.toml"), manifest).unwrap();

    // The models are response-only, so only code inside the crate can build one field by field.
    let path = out.join("src/lib.rs");
    let mut code = std::fs::read_to_string(&path).unwrap();
    code.push_str(ROUNDTRIP_TEST);
    std::fs::write(path, code).unwrap();

    let status = Command::new("cargo")
        .args(["test", "--lib", "roundtrip"])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "the generated union/allOf types must survive the proptest JSON round-trip"
    );
}

/// The `roundtrip` module appended to the generated crate for [`union_and_allof_roundtrip_under_proptest`]. Hand-written
/// proptest strategies span each type's value space; each type asserts the serialize→deserialize→
/// serialize `serde_json::Value` fixed point over 64 random cases, and the two disjoint unions plus
/// the discriminated union additionally assert a value built as variant K is not misrouted on decode.
const ROUNDTRIP_TEST: &str = r####"
#[cfg(test)]
mod roundtrip {
    use proptest::prelude::*;
    use super::types;

    /// serialize → deserialize → serialize is a fixed point on the JSON value (the types lack
    /// `PartialEq`, so equality is asserted on the re-serialized `serde_json::Value`). A misrouted
    /// disjoint-union value or a dropped `allOf` field would make the second serialization differ.
    fn roundtrip_stable<T>(value: &T) -> Result<(), TestCaseError>
    where
        T: serde::Serialize + serde::de::DeserializeOwned,
    {
        let first = serde_json::to_value(value).expect("serialize");
        let back: T = serde_json::from_value(first.clone()).expect("deserialize");
        let second = serde_json::to_value(&back).expect("re-serialize");
        prop_assert_eq!(first, second);
        Ok(())
    }

    // Discriminated union (Cat DECLARES the `petType` tag, Dog does not). The tag value is fixed to the
    // variant's mapping key so the payload routes back to the variant it was built as; `name`/`bark` are
    // random.
    fn pet_strategy() -> impl Strategy<Value = types::Pet> {
        prop_oneof![
            "[a-zA-Z0-9 ]{0,16}".prop_map(|name| types::Pet::Cat(Box::new(types::Cat {
                pet_type: "cat".to_owned(),
                name,
                additional: Default::default(),
            }))),
            any::<bool>().prop_map(|bark| {
                types::Pet::Dog(Box::new(types::Dog {
                    bark,
                    additional: Default::default(),
                }))
            }),
        ]
    }

    // Structurally-disjoint union: a bare string vs an array of strings (distinct JSON categories).
    fn string_or_list_strategy() -> impl Strategy<Value = types::StringOrList> {
        prop_oneof![
            "[a-zA-Z0-9 ]{0,16}".prop_map(|value| {
                types::StringOrList::StringOrListVariant0(Box::new(value))
            }),
            proptest::collection::vec("[a-zA-Z0-9 ]{0,8}", 0..5)
                .prop_map(|value| types::StringOrList::StringOrListVariant1(Box::new(value))),
        ]
    }

    // Nullable-variant union: the string member is nullable, hoisting nullability to the whole union, so
    // the field is `Option<StringListOrNull>` — `None` is a bare JSON `null`.
    fn notes_strategy() -> impl Strategy<Value = Option<types::StringListOrNull>> {
        prop_oneof![
            Just(None),
            "[a-zA-Z0-9 ]{0,16}"
                .prop_map(|s| Some(types::StringListOrNull::StringListOrNullVariant0(Box::new(s)))),
            proptest::collection::vec("[a-zA-Z0-9 ]{0,8}", 0..5)
                .prop_map(|v| Some(types::StringListOrNull::StringListOrNullVariant1(Box::new(v)))),
        ]
    }

    // Required-key-disjoint union: two CLOSED objects, each carrying a unique required key.
    fn shape_strategy() -> impl Strategy<Value = types::Shape> {
        prop_oneof![
            (-1000.0f64..1000.0)
                .prop_map(|radius| types::Shape::Circle(Box::new(types::Circle { radius }))),
            (-1000.0f64..1000.0)
                .prop_map(|side| types::Shape::Square(Box::new(types::Square { side }))),
        ]
    }

    // `allOf`-merged struct: a required `$ref` base field, a required inline member field, and an
    // optional sibling.
    fn account_strategy() -> impl Strategy<Value = types::Account> {
        (
            "[a-zA-Z0-9]{0,12}",
            "[a-zA-Z0-9]{0,12}",
            proptest::option::of("[a-zA-Z0-9]{0,12}"),
        )
            .prop_map(|(id, label, owner)| types::Account {
                id,
                label,
                owner,
                additional: Default::default(),
            })
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

        #[test]
        fn pet_roundtrips(value in pet_strategy()) {
            roundtrip_stable(&value)?;
        }

        #[test]
        fn string_or_list_roundtrips(value in string_or_list_strategy()) {
            roundtrip_stable(&value)?;
        }

        #[test]
        fn notes_roundtrips(value in notes_strategy()) {
            roundtrip_stable(&value)?;
        }

        #[test]
        fn shape_roundtrips(value in shape_strategy()) {
            roundtrip_stable(&value)?;
        }

        #[test]
        fn account_roundtrips(value in account_strategy()) {
            roundtrip_stable(&value)?;
        }

        // Stronger property: a value built as variant K, serialized then deserialized, lands back on
        // variant K — the custom disjoint/discriminated Deserialize never misroutes.
        #[test]
        fn pet_variant_not_misrouted(value in pet_strategy()) {
            let was_cat = matches!(value, types::Pet::Cat(_));
            let json = serde_json::to_value(&value).expect("serialize");
            let back: types::Pet = serde_json::from_value(json).expect("deserialize");
            prop_assert_eq!(was_cat, matches!(back, types::Pet::Cat(_)));
        }

        #[test]
        fn string_or_list_variant_not_misrouted(value in string_or_list_strategy()) {
            let was_string = matches!(value, types::StringOrList::StringOrListVariant0(_));
            let json = serde_json::to_value(&value).expect("serialize");
            let back: types::StringOrList = serde_json::from_value(json).expect("deserialize");
            prop_assert_eq!(
                was_string,
                matches!(back, types::StringOrList::StringOrListVariant0(_))
            );
        }

        #[test]
        fn shape_variant_not_misrouted(value in shape_strategy()) {
            let was_circle = matches!(value, types::Shape::Circle(_));
            let json = serde_json::to_value(&value).expect("serialize");
            let back: types::Shape = serde_json::from_value(json).expect("deserialize");
            prop_assert_eq!(was_circle, matches!(back, types::Shape::Circle(_)));
        }
    }
}
"####;

/// The spec generated for [`union_and_allof_roundtrip_under_proptest`]: a `User` object pulling in a
/// discriminated union (`Pet`), a string-vs-array disjoint union (`StringOrList`), a nullable-variant
/// union (`StringListOrNull`), a required-key-disjoint closed-object union (`Shape`), and an
/// `allOf`-merged struct (`Account`). One operation references `User` so every type is emitted.
const ROUNDTRIP_SPEC: &str = r##"
openapi: 3.1.0
info: { title: Roundtrip, version: 1.0.0 }
servers:
  - url: https://example.com/api
paths:
  /user:
    get:
      operationId: getUser
      responses:
        "200":
          description: OK
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/User"
components:
  schemas:
    User:
      type: object
      required: [id]
      properties:
        id: { type: string }
        pet: { $ref: "#/components/schemas/Pet" }
        alias: { $ref: "#/components/schemas/StringOrList" }
        notes: { $ref: "#/components/schemas/StringListOrNull" }
        shape: { $ref: "#/components/schemas/Shape" }
        account: { $ref: "#/components/schemas/Account" }
    Cat:
      type: object
      required: [petType, name]
      properties:
        petType: { type: string }
        name: { type: string }
    Dog:
      type: object
      required: [bark]
      properties:
        bark: { type: boolean }
    Pet:
      oneOf:
        - $ref: "#/components/schemas/Cat"
        - $ref: "#/components/schemas/Dog"
      discriminator:
        propertyName: petType
        mapping:
          cat: "#/components/schemas/Cat"
          dog: "#/components/schemas/Dog"
    StringOrList:
      oneOf:
        - type: string
        - type: array
          items: { type: string }
    StringListOrNull:
      oneOf:
        - type: [string, "null"]
        - type: array
          items: { type: string }
    Circle:
      type: object
      additionalProperties: false
      required: [radius]
      properties:
        radius: { type: number }
    Square:
      type: object
      additionalProperties: false
      required: [side]
      properties:
        side: { type: number }
    Shape:
      oneOf:
        - $ref: "#/components/schemas/Circle"
        - $ref: "#/components/schemas/Square"
    AccountBase:
      type: object
      required: [id]
      properties:
        id: { type: string }
    Account:
      type: object
      properties:
        owner: { type: string }
      allOf:
        - $ref: "#/components/schemas/AccountBase"
        - type: object
          required: [label]
          properties:
            label: { type: string }
"##;

const BASIC_SPEC: &str = r##"
openapi: 3.1.0
info:
  title: Basic
  version: 1.0.0
servers:
  - url: https://example.com/api
  # A templated server whose URL splits into single-character literal segments (`:` and `/`).
  # Rendering one of those with `push_str` trips `clippy::single_char_add_str`, and generated code
  # must pass `-D warnings` in the consuming crate — which the clippy gate below enforces.
  - url: https://{host}:{port}/{stage}
    variables:
      host: { default: api.example.com }
      port: { default: "443" }
      stage:
        default: v1
        enum: [v1, v2]
paths:
  /files:
    get:
      operationId: readFile
      parameters:
        - name: path
          in: query
          required: true
          schema: { type: string }
      responses:
        "204": { description: No Content }
  # Parameters named like the locals `send` builds the request in. This compile-verifies that none
  # shadows another; `/files` above pins the wire behavior.
  /binding-collisions:
    get:
      operationId: bindingCollisions
      parameters:
        - name: query
          in: query
          required: true
          schema: { type: string }
        - name: url
          in: query
          required: true
          schema: { type: string }
        - name: request
          in: header
          required: true
          schema: { type: string }
        - name: cookies
          in: cookie
          required: true
          schema: { type: string }
        - name: optional
          in: query
          schema: { type: string }
      responses:
        "204": { description: No Content }
  # Parameters named like the request's private fields and its `body` setter, and two that share
  # a name in different locations.
  /signature-binding-collisions/{client}:
    post:
      operationId: signatureBindingCollisions
      parameters:
        - name: client
          in: path
          required: true
          schema: { type: string }
        - name: client
          in: query
          schema: { type: string }
        - name: client
          in: header
          schema: { type: string }
        - name: body
          in: query
          required: true
          schema: { type: string }
        - name: params
          in: query
          required: true
          schema: { type: string }
        - name: optional
          in: query
          schema: { type: string }
      requestBody:
        required: true
        content:
          application/json:
            schema:
              $ref: "#/components/schemas/CollisionPayload"
      responses:
        "204": { description: No Content }
  /params/{ids}:
    get:
      operationId: serializeParams
      parameters:
        - name: ids
          in: path
          required: true
          style: simple
          explode: false
          schema:
            type: array
            items: { type: integer }
        - name: workflow_id
          in: query
          required: true
          schema:
            $ref: "#/components/schemas/WorkflowId"
        - name: X-Flags
          in: header
          required: true
          schema:
            type: array
            items: { type: string }
        - name: labels
          in: query
          explode: true
          schema:
            type: array
            items: { type: string }
        - name: compact
          in: query
          explode: false
          schema:
            type: array
            items: { type: string }
        - name: session
          in: cookie
          explode: true
          schema:
            type: array
            items: { type: string }
      responses:
        "204": { description: No Content }
  /users/{id}:
    get:
      operationId: getUser
      security:
        - bearer: []
        - apiKey: []
      parameters:
        - name: id
          in: path
          required: true
          schema:
            type: string
        - name: page
          in: query
          schema:
            type: integer
            default: 1
        # Optional nullable query param (Issue #6): `type: [integer, "null"]` lowers to a nullable
        # `Ty`, which `ty_tokens` renders as `Option<i64>`. Its setter takes a bare `i64` as well as
        # an `Option`, and an unset one is not sent.
        - name: filter
          in: query
          schema:
            type: [integer, "null"]
        # Rust-keyword-named param: must escape to `r#type` (field, arg, setter, wire name `type`),
        # not a bare `type` keyword token (which failed to parse -> a compile_error! safety net).
        - name: type
          in: query
          schema:
            type: string
      responses:
        "200":
          description: OK
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/User"
  # Multi-status responses (Issue #10): TWO success statuses (200/201) with different bodies lower
  # to a typed `GetMultiResponse` enum, and TWO error statuses (404/409) with different bodies to a
  # typed `GetMultiError` enum — no `serde_json::Value`, no `serde(untagged)`. Decode dispatches by
  # HTTP status. Here we compile-verify the enums and construct/deserialize their variants.
  /multi:
    get:
      operationId: getMulti
      responses:
        "200":
          description: OK
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/MultiOk"
        "201":
          description: Created
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/MultiCreated"
        # A documented bodyless success alongside 2+ bodied successes → a payload-free unit variant
        # (Issue #10 follow-up): not silently dropped, decoded without reading a body.
        "204":
          description: No Content
        "404":
          description: Not Found
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/NotFoundError"
        "409":
          description: Conflict
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/ConflictError"
  # multipart/form-data request body (Issue #12): the body is an object whose properties are the form
  # parts. `file` is `format: binary` → a `bytes::Bytes` file part; `caption` a required text part;
  # `count` an optional scalar text part; `tags` an optional array → a JSON-encoded text part. The
  # generated method builds a `reqwest::multipart::Form` (compile-verifies the multipart emit AND that
  # the synthesized Cargo.toml enabled reqwest's `multipart` feature and bytes' `serde` feature).
  /upload:
    post:
      operationId: uploadFile
      requestBody:
        required: true
        content:
          multipart/form-data:
            schema:
              type: object
              required: [file, caption]
              properties:
                file:
                  type: string
                  format: binary
                caption:
                  type: string
                count:
                  type: integer
                tags:
                  type: array
                  items:
                    type: string
      responses:
        "204":
          description: No Content
  # Binary in parameter / non-multipart body positions (Issue #12 regression guard): `format: binary`
  # on a param has no faithful byte rendering, so it is represented as `String` (remapped) and stays
  # renderable via `to_string()`; a `format: binary` text/plain body lowers to `bytes::Bytes` and is
  # sent as a raw byte body (`request.body(body.clone())`), never `.to_string()` (`Bytes: !Display`).
  # Compile-verified: without the fixes these positions generate with zero diagnostics yet fail to
  # compile (the forbidden silent non-compile).
  /blob/{token}:
    get:
      operationId: getBlob
      parameters:
        - name: token
          in: path
          required: true
          schema:
            type: string
            format: binary
        - name: cursor
          in: query
          schema:
            type: string
            format: binary
      responses:
        "204":
          description: No Content
  /raw:
    post:
      operationId: postRaw
      requestBody:
        required: true
        content:
          text/plain:
            schema:
              type: string
              format: binary
      responses:
        "204":
          description: No Content
  # Raw textual/vendor and binary response codecs: these bodies are not JSON documents. The
  # generated dispatch must decode UTF-8 text through a JSON string value (preserving typed string
  # schemas) and return binary bodies as bytes without attempting serde_json parsing.
  /render:
    get:
      operationId: renderHtml
      responses:
        "200":
          description: rendered HTML
          content:
            text/html:
              schema: { type: string }
  /octocat:
    get:
      operationId: getOctocat
      responses:
        "200":
          description: octocat art
          content:
            application/octocat-stream:
              schema: { type: string }
  /download:
    get:
      operationId: downloadRaw
      responses:
        "200":
          description: raw bytes
          content:
            application/octet-stream:
              schema: { type: string, format: binary }
  /wildcard-download:
    get:
      operationId: downloadWildcard
      responses:
        "200":
          description: a raw file of any media type
          content:
            application/x-www-form-urlencoded:
              schema: { type: object }
            multipart/form-data:
              schema: { type: object }
            '*/*':
              schema: { $ref: '#/components/schemas/UnconstrainedFile' }
        "404":
          description: not found
          content:
            application/json:
              schema: { type: string }
  /wildcard-no-schema:
    get:
      operationId: downloadWithoutSchema
      responses:
        "200":
          description: a raw file without a schema
          content:
            '*/*': {}
  /text-error:
    get:
      operationId: getTextError
      deprecated: true
      responses:
        "204": { description: success }
        "400":
          description: textual failure
          content:
            text/plain:
              schema: { type: string }
  # A documented 304 answers a conditional request: a success-side unit variant, not an error.
  /cached:
    get:
      operationId: getCached
      responses:
        "200":
          description: the current representation
          content:
            application/json:
              schema:
                type: object
                required: [v]
                properties:
                  v: { type: string }
        "304": { description: not modified }
        "404":
          description: missing
          content:
            application/json:
              schema: { type: string }
  /raw-multi:
    get:
      operationId: getRawMulti
      responses:
        "200":
          description: text success
          content:
            text/plain:
              schema: { type: string }
        "201":
          description: binary success
          content:
            application/octet-stream:
              schema: { type: string, format: binary }
        "400":
          description: text error
          content:
            text/plain:
              schema: { type: string }
        "409":
          description: binary error
          content:
            application/octet-stream:
              schema: { type: string, format: binary }
  # XML request + response bodies (Issue #13): both lower to typed structs and are
  # serialized/decoded through the embedded quick-xml codec — compile-verifies that the synthesized
  # Cargo.toml enabled quick-xml (the `xml` feature) and that the embedded `support::xml` helpers
  # (`to_xml`, `decode_success_xml`) compile. `id` carries `xml.attribute` (serde `@id`) and `code`
  # an `xml.name` rename; both are honored, an unsupported `xml.namespace` on `note` warns (W006).
  # The XML-bodied `422` beside a bodyless `404` lowers to an error enum whose `422` variant
  # decodes through `support::decode_xml_body`, so both documented statuses are `Error::Api`.
  /xml/order:
    post:
      operationId: submitOrder
      requestBody:
        required: true
        content:
          application/xml:
            schema:
              $ref: "#/components/schemas/XmlOrder"
      responses:
        "200":
          description: OK
          content:
            application/xml:
              schema:
                $ref: "#/components/schemas/XmlReceipt"
        "404":
          description: No such order
        "422":
          description: Rejected order
          content:
            application/xml:
              schema:
                $ref: "#/components/schemas/XmlReceipt"
  # JSON body carrying `xml` metadata (Issue #13 regression guard): the schema has `xml.attribute`
  # and `xml.name` hints but is used only by a JSON operation. The format-agnostic serde rename must
  # NOT be applied (it would corrupt JSON), so `JsonMeta` keeps its `id`/`sku` wire names — the
  # suppression is acknowledged as W006. Round-trip is compile+run verified below.
  /json/meta:
    post:
      operationId: postJsonMeta
      requestBody:
        required: true
        content:
          application/json:
            schema:
              $ref: "#/components/schemas/JsonMeta"
      responses:
        "200":
          description: OK
          content:
            application/json:
              schema:
                $ref: "#/components/schemas/JsonMeta"
  # Streaming response (Issue #14): a `text/event-stream` success response lowers to a streaming
  # operation whose method returns `support::EventStream<ChatChunk>` instead of `ResponseValue<T>`.
  # Compile-verifies both the streaming method signature and the embedded runtime `EventStream`
  # (framing + standard Stream plus inherent async `next`) and conditional stream dependencies.
  /chat/stream:
    get:
      operationId: streamChat
      responses:
        "200":
          description: OK
          content:
            text/event-stream:
              schema:
                $ref: "#/components/schemas/ChatChunk"
  # The complete RFC 6570 style table on ONE request, so the wire test below can assert every
  # style, `explode` setting, and `allowReserved` in a single request line. The invariant under
  # test: a style's delimiters are emitted literally while every data byte is percent-encoded, so a
  # joining `,` stays distinguishable from a `,` inside a value.
  /styles/{matrix}/{label}/{raw}:
    get:
      operationId: serializeStyles
      parameters:
        - name: matrix
          in: path
          required: true
          style: matrix
          explode: false
          schema:
            type: array
            items: { type: string }
        - name: label
          in: path
          required: true
          style: label
          explode: false
          schema:
            type: array
            items: { type: string }
        # A path value carrying every character that would change the route if it were spliced in
        # raw: a segment separator, a query separator, a fragment separator, and a stray percent.
        - name: raw
          in: path
          required: true
          schema: { type: string }
        - name: space
          in: query
          style: spaceDelimited
          explode: false
          schema:
            type: array
            items: { type: string }
        - name: pipe
          in: query
          style: pipeDelimited
          explode: false
          schema:
            type: array
            items: { type: string }
        - name: deep
          in: query
          style: deepObject
          explode: true
          schema:
            $ref: "#/components/schemas/DeepFilter"
        # `allowReserved: true` means reserved characters pass through unencoded — the one place a
        # `/` in a query value is NOT `%2F`.
        - name: reserved
          in: query
          allowReserved: true
          schema: { type: string }
      responses:
        "204": { description: No Content }
  # An `application/x-www-form-urlencoded` body with an Encoding Object per property. `tags` opts
  # into RFC 6570 mode (`style` present ⇒ `contentType` is inert); `blob` stays in media-type mode
  # and is JSON-encoded because its declared content type says so.
  /forms:
    post:
      operationId: submitForm
      requestBody:
        required: true
        content:
          application/x-www-form-urlencoded:
            schema:
              type: object
              required: [name, tags, blob]
              properties:
                name: { type: string }
                tags:
                  type: array
                  items: { type: string }
                blob:
                  $ref: "#/components/schemas/DeepFilter"
            encoding:
              tags:
                style: pipeDelimited
                explode: false
              blob:
                contentType: application/json
      responses:
        "204": { description: No Content }
  # Documented response headers whose schemas are NAMED components. The generated header struct
  # lives beside `Client`, not inside `types`, so an unqualified type path here does not resolve —
  # a bug that only a named (non-primitive) header schema exposes, and only at compile time.
  /documented-headers:
    get:
      operationId: documentedHeaders
      responses:
        "204":
          description: No Content
          headers:
            X-Rate-Limit:
              required: true
              description: Requests remaining in the current window.
              schema:
                $ref: "#/components/schemas/WorkflowId"
            X-Trace-Ids:
              schema:
                type: array
                items:
                  $ref: "#/components/schemas/Mode"
components:
  securitySchemes:
    bearer:
      type: http
      scheme: bearer
    apiKey:
      type: apiKey
      in: header
      name: X-Api-Key
  schemas:
    UnconstrainedFile: {}
    # A flat object, so `deepObject` is defined for it (the specification leaves nested objects
    # and arrays inside a deepObject value undefined, and spargen rejects those).
    DeepFilter:
      type: object
      required: [kind]
      properties:
        kind: { type: string }
        limit: { type: integer }
    CollisionPayload:
      type: string
    BlankDocs:
      description: ""
      type: string
    MarkdownDocs:
      description: |-
        *   A list item
        continuation text

        > A quoted warning
        continuation text
      type: string
    WorkflowId:
      description: "Workflow identifier\taccepted as a numeric id or file name."
      oneOf:
        - type: integer
        - type: string
    Refined:
      allOf:
        - type: object
          required: [run_id, status, marker, labels, steps, empty_only]
          properties:
            run_id: { type: number }
            status: { type: string }
            marker: { type: [string, "null"] }
            labels:
              type: array
              items: { type: [string, "null"] }
            steps:
              type: array
              items: { type: [object, "null"] }
            empty_only:
              type: array
              items: { type: string }
        - type: object
          required: [run_id, status, marker, labels, steps, empty_only]
          properties:
            run_id: { type: integer }
            status: { type: string, enum: [queued, complete] }
            marker: { type: "null" }
            labels:
              type: array
              items: { type: string }
            steps:
              type: array
              items:
                type: object
                required: [name]
                properties:
                  name: { type: string }
            empty_only:
              type: array
              items: { type: "null" }
    StringLiteral:
      type: string
      enum: [special]
    AnyString:
      anyOf:
        - type: string
        - $ref: "#/components/schemas/StringLiteral"
    AnyNumber:
      anyOf:
        - type: number
        - type: integer
    OneOverlap:
      oneOf:
        - type: string
        - $ref: "#/components/schemas/StringLiteral"
    BroadOwner:
      type: object
    DetailedOwner:
      type: object
      required: [id]
      properties:
        id: { type: integer }
    AnyOwner:
      anyOf:
        - $ref: "#/components/schemas/BroadOwner"
        - $ref: "#/components/schemas/DetailedOwner"
    # Variants keyed by a constant beside an open fallback: a known platform with a member added
    # later must stay its own variant, not fall to the fallback that reads it exactly.
    SmsContact:
      type: object
      additionalProperties: false
      required: [platform, handle]
      properties:
        platform: { type: string, const: sms }
        handle: { type: string }
    EmailContact:
      type: object
      required: [platform, address]
      properties:
        platform: { type: string, const: email }
        address: { type: string }
    UnknownContact:
      type: object
      required: [platform]
      properties:
        platform: { type: string }
    Contact:
      anyOf:
        - $ref: "#/components/schemas/SmsContact"
        - $ref: "#/components/schemas/EmailContact"
        - $ref: "#/components/schemas/UnknownContact"
    # The same one level down: a known platform's variant is itself a union of closed objects.
    SmsDraft:
      type: object
      additionalProperties: false
      required: [platform, state]
      properties:
        platform: { type: string, const: sms }
        state: { type: string, const: draft }
    SmsSent:
      type: object
      additionalProperties: false
      required: [platform, state]
      properties:
        platform: { type: string, const: sms }
        state: { type: string, const: sent }
    SmsPost:
      oneOf:
        - $ref: "#/components/schemas/SmsDraft"
        - $ref: "#/components/schemas/SmsSent"
    UnknownPost:
      type: object
      required: [platform, state]
      properties:
        platform: { type: string }
        state: { type: string }
    Post:
      anyOf:
        - $ref: "#/components/schemas/SmsPost"
        - $ref: "#/components/schemas/UnknownPost"
    # A oneOf keyed by a boolean constant whose other variant has a required nullable member. A
    # value of the first variant also reads as the second (a missing `Option` is `None`), so
    # encoding must choose the variant by the constant, as decoding does.
    SecretAlreadyRevealed:
      type: object
      additionalProperties: false
      required: [alreadyRevealed]
      properties:
        alreadyRevealed: { type: boolean, const: true }
    SecretRevealed:
      type: object
      additionalProperties: false
      required: [alreadyRevealed, secret]
      properties:
        alreadyRevealed: { type: boolean, const: false }
        secret: { type: [string, "null"] }
    SecretReveal:
      oneOf:
        - $ref: "#/components/schemas/SecretAlreadyRevealed"
        - $ref: "#/components/schemas/SecretRevealed"
    # A type array of several scalars and null: a nullable union of the scalars.
    MixedCode:
      type: [integer, string, "null"]
    ContentFile:
      type: object
      required: [type, content]
      properties:
        type: { type: string, enum: [file] }
        content: { type: string }
    ContentLink:
      type: object
      required: [type, target]
      properties:
        type: { type: string, enum: [symlink] }
        target: { type: string }
    MixedContent:
      oneOf:
        - type: array
          items: { type: string }
        - $ref: "#/components/schemas/ContentFile"
        - $ref: "#/components/schemas/ContentLink"
      discriminator:
        propertyName: type
        mapping:
          file: "#/components/schemas/ContentFile"
          symlink: "#/components/schemas/ContentLink"
    User:
      type: object
      required: [id, name]
      properties:
        id:
          type: string
        # An inline property's description moves onto its field. Prose ending in a block quote must
        # not swallow the default note that follows it (`clippy::doc_lazy_continuation`).
        nickname:
          type: string
          default: ""
          description: |-
            What friends call the user.

            > Shown instead of the name when present.
        external_id:
          type: string
          format: uuid
        created_at:
          type: string
          format: date-time
        name:
          type: string
        tree:
          $ref: "#/components/schemas/TreeNode"
        category:
          $ref: "#/components/schemas/Category"
        dict:
          $ref: "#/components/schemas/Dict"
        priority:
          $ref: "#/components/schemas/Priority"
        # Discriminated union (Issue #9): an internally-tagged enum over object `$ref` variants.
        pet:
          $ref: "#/components/schemas/Pet"
        # Undiscriminated but provably-disjoint union (string vs array JSON category): an enum with a
        # content-inspecting custom Deserialize/Serialize — no wrapper on the wire.
        alias:
          $ref: "#/components/schemas/StringOrList"
        # Nullable union variant (Issue #9 fix 2): the string variant is `{type: [string, null]}`;
        # its nullability is HOISTED to the union so this field is `Option<...>` and a `null` payload
        # resolves to `None` rather than erroring in the custom Deserialize.
        notes:
          $ref: "#/components/schemas/StringListOrNull"
        refined:
          $ref: "#/components/schemas/Refined"
        any_string:
          $ref: "#/components/schemas/AnyString"
        any_number:
          $ref: "#/components/schemas/AnyNumber"
        one_overlap:
          $ref: "#/components/schemas/OneOverlap"
        any_owner:
          $ref: "#/components/schemas/AnyOwner"
        contact:
          $ref: "#/components/schemas/Contact"
        post:
          $ref: "#/components/schemas/Post"
        mixed_code:
          $ref: "#/components/schemas/MixedCode"
        mixed_content:
          $ref: "#/components/schemas/MixedContent"
    # Discriminated union: `petType` selects the object variant. Cat DECLARES `petType` as a required
    # property (the shape that broke serde internal tagging — "missing field petType"); the custom
    # buffer-to-Value Deserialize hands the WHOLE value to the variant, so Cat keeps its own tag.
    Cat:
      type: object
      required: [petType, name]
      properties:
        petType:
          type: string
        name:
          type: string
    # Dog does NOT declare `petType`; on serialize the custom Serialize re-inserts the tag.
    Dog:
      type: object
      required: [bark]
      properties:
        bark:
          type: boolean
    Pet:
      oneOf:
        - $ref: "#/components/schemas/Cat"
        - $ref: "#/components/schemas/Dog"
      discriminator:
        propertyName: petType
        mapping:
          cat: "#/components/schemas/Cat"
          dog: "#/components/schemas/Dog"
    # Disjoint by JSON type category: a bare string or a list of strings. Serializes WITHOUT any tag
    # or wrapper — the active variant's inner value is emitted directly.
    StringOrList:
      oneOf:
        - type: string
        - type: array
          items:
            type: string
    # Nullable-variant union: the string member is nullable, hoisted to make the whole union nullable.
    StringListOrNull:
      oneOf:
        - type: [string, "null"]
        - type: array
          items:
            type: string
    # Self-recursive: `parent` is a direct back-edge (→ Option<Box<TreeNode>>) and `children`
    # recurses through an array (→ Vec<TreeNode>; the Vec supplies the indirection). Without
    # boxing the direct `parent` back-edge the
    # generated struct would have infinite size and fail to compile.
    TreeNode:
      type: object
      required: [value]
      properties:
        value:
          type: string
        parent:
          $ref: "#/components/schemas/TreeNode"
        children:
          type: array
          items:
            $ref: "#/components/schemas/TreeNode"
    # Mutually recursive: Category <-> Item. One of the two edges in the cycle is boxed.
    Category:
      type: object
      required: [name]
      properties:
        name:
          type: string
        item:
          $ref: "#/components/schemas/Item"
    Item:
      type: object
      required: [label]
      properties:
        label:
          type: string
        category:
          $ref: "#/components/schemas/Category"
    # Self-recursive through additionalProperties (→ BTreeMap<String, Dict>; the map supplies
    # the indirection).
    Dict:
      type: object
      additionalProperties:
        $ref: "#/components/schemas/Dict"
    # Null-mixed enum (Issue #6): the `null` member is stripped and the remaining homogeneous string
    # scalars lower as a real Rust enum; the `"null"` in the type array makes every use nullable, so
    # a field of this type is emitted as `Option<Priority>`. An absent or `null` value deserializes
    # to `None`; a string value to the matching variant.
    Priority:
      type: [string, "null"]
      enum: [low, medium, high, null]
    # Propagation of component nullability through `$ref` (Issue #6): a REQUIRED field whose type is
    # the nullable `Priority` component must still be `Option<Priority>` (present, but may be `null`),
    # and an array of the component must be `Vec<Option<Priority>>` (a null element is accepted).
    # Before propagation these emitted `Priority` / `Vec<Priority>` and rejected a conforming `null`.
    Ticket:
      type: object
      required: [priority, history]
      properties:
        priority:
          $ref: "#/components/schemas/Priority"
        history:
          type: array
          items:
            $ref: "#/components/schemas/Priority"
    # `default` on the component schema itself → documented on the generated `Mode` type.
    Mode:
      type: string
      enum: [auto, manual]
      default: auto
    # Exercises schema `default`: every default is documented in rustdoc and never applied, so an
    # absent optional field decodes as `None`.
    Settings:
      type: object
      required: [retries]
      properties:
        color:
          type: string
          default: red
        enabled:
          type: boolean
          default: true
        ratio:
          type: number
          default: 1.5
        retries:
          type: integer
          default: 3
        # Out-of-range for i32: documented as written and reported (W005).
        wide:
          type: integer
          format: int32
          default: 5000000000
        mode:
          $ref: "#/components/schemas/Mode"
          default: auto
    # `patternProperties` composed with an explicit property: the declared `host` field plus a typed
    # overflow map (`#[serde(flatten)] BTreeMap<String, String>`) for the pattern-matched keys. The
    # key regex is validation-only (W001) and not enforced by the map.
    Headers:
      type: object
      properties:
        host:
          type: string
      patternProperties:
        "^x-": { type: string }
    # Object-ness comes *only* from `patternProperties` (no `type`, no `properties`): still a struct
    # with empty fields and a typed overflow map, not an untyped `Any`.
    Tags:
      patternProperties:
        "^tag-": { type: string }
    # A declared property literally named `additional` alongside a typed overflow map: the synthetic
    # flatten field must be allocated in the field scope and disambiguated, or two `pub additional:`
    # fields would collide and the generated crate would fail to compile.
    Bag:
      type: object
      properties:
        additional:
          type: string
      patternProperties:
        "^x-": { type: integer }
    # allOf merge (Issue #8): `Account` flattens a `$ref` base (id, required), an inline member
    # (label, required) and the enclosing schema's own sibling property (owner, optional) into ONE
    # struct. All fields must be present and correctly typed in the generated `Account` type.
    AccountBase:
      type: object
      required: [id]
      properties:
        id:
          type: string
    Account:
      type: object
      properties:
        owner:
          type: string
      allOf:
        - $ref: "#/components/schemas/AccountBase"
        - type: object
          required: [label]
          properties:
            label:
              type: string
    # Distinct bodies for the multi-status `getMulti` operation (Issue #10).
    MultiOk:
      type: object
      required: [ok]
      properties:
        ok:
          type: string
    MultiCreated:
      type: object
      required: [id]
      properties:
        id:
          type: integer
    NotFoundError:
      type: object
      required: [reason]
      properties:
        reason:
          type: string
    ConflictError:
      type: object
      required: [detail]
      properties:
        detail:
          type: string
    # Streamed item type for the `/chat/stream` SSE operation (Issue #14).
    ChatChunk:
      type: object
      required: [delta]
      properties:
        delta:
          type: string
    # XML request body (Issue #13): `id` is an XML attribute (serde `@id`), `sku` a plain element.
    XmlOrder:
      type: object
      required: [id, sku]
      properties:
        id:
          type: integer
          xml: { attribute: true }
        sku:
          type: string
    # XML response body (Issue #13): `code` renamed via `xml.name`; `note` carries an unsupported
    # `xml.namespace` hint (→ W006, still generates).
    XmlReceipt:
      type: object
      required: [code]
      properties:
        code:
          type: string
          xml: { name: "ReceiptCode" }
        note:
          type: string
    # JSON-only schema carrying `xml` metadata (Issue #13 regression guard): the same hint shapes as
    # `XmlOrder`, but reachable only from a JSON body — the rename must be suppressed so JSON is
    # correct. Its `xml.namespace` is also the W006 case: on a type never serialized as XML the
    # hint genuinely has no effect, so it warns rather than rejecting.
    JsonMeta:
      type: object
      required: [id, sku]
      properties:
        id:
          type: integer
          xml: { attribute: true }
        sku:
          type: string
          xml: { name: "ProductSku" }
        note:
          type: string
          xml: { namespace: "urn:example:receipt" }
"##;

const SPEC_WITH_UNSUPPORTED_OPERATION: &str = r#"
openapi: 3.1.0
info:
  title: Upload
  version: 1.0.0
paths:
  /health:
    get:
      responses:
        "204":
          description: No Content
  /upload:
    post:
      requestBody:
        required: true
        content:
          multipart/form-data:
            schema:
              type: object
      responses:
        "204":
          description: No Content
"#;

const OAS32_SPEC: &str = r##"
openapi: 3.2.0
info:
  title: Records
  version: 1.0.0
# A templated server with an enumerated variable: the generated `servers` module must offer a typed
# builder whose default resolves with no arguments, and whose enum makes an illegal region
# unconstructible.
servers:
  - url: https://{region}.example.com/{version}
    variables:
      region:
        default: us
        enum: [us, eu]
      version:
        default: v1
paths:
  /records:
    get:
      operationId: listRecords
      parameters:
        - name: filter
          in: querystring
          content:
            application/x-www-form-urlencoded:
              schema:
                $ref: "#/components/schemas/Query"
        # `style: cookie` is 3.2-only: the cookie value is sent verbatim, never percent-encoded.
        - name: session
          in: cookie
          style: cookie
          schema: { type: string }
      responses:
        "200":
          description: ok
          headers:
            X-Total-Count:
              required: true
              schema: { type: integer }
          content:
            application/json:
              schema:
                type: array
                items:
                  $ref: "#/components/schemas/Record"
    query:
      operationId: searchRecords
      requestBody:
        required: true
        content:
          application/json:
            schema:
              $ref: "#/components/schemas/Query"
      responses:
        "200":
          description: ok
          content:
            application/json:
              schema:
                type: array
                items:
                  $ref: "#/components/schemas/Record"
  /events:
    get:
      operationId: streamEvents
      responses:
        "200":
          description: ok
          content:
            text/event-stream:
              itemSchema:
                $ref: "#/components/schemas/SseEnvelope"
components:
  schemas:
    Record:
      type: object
      required: [id]
      properties:
        id: { type: string }
        name: { type: string }
    Query:
      type: object
      properties:
        term: { type: string }
    SseEnvelope:
      type: object
      required: [data]
      properties:
        data:
          type: string
          contentMediaType: application/json
          contentSchema:
            $ref: "#/components/schemas/AdminEvent"
        id: { type: [string, "null"] }
        retry: { type: [integer, "null"] }
    AdminEvent:
      type: object
      required: [kind]
      properties:
        kind: { type: string }
        resource: { type: [string, "null"] }
"##;

/// Whether the `wasm32-unknown-unknown` target's std is installed, so the wasm gate can run. When
/// `rustup` reports the installed targets and it is absent, the gate self-skips rather than failing
/// on a toolchain gap; without `rustup` we assume the target is present (CI installs it).
fn wasm32_target_installed() -> bool {
    match Command::new("rustup")
        .args(["target", "list", "--installed"])
        .output()
    {
        Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout)
            .lines()
            .any(|line| line.trim() == "wasm32-unknown-unknown"),
        _ => true,
    }
}

/// Issue #21 — THE gate: a generated client must compile for `wasm32-unknown-unknown` (the browser,
/// via reqwest's `fetch` backend), where reqwest's client/request/response and fetch futures are
/// `!Send`. The `BASIC_SPEC` exercises the wasm-sensitive surface — the transport seam, the auth
/// token provider, and a streaming `EventStream` operation — so `cargo check --target
/// wasm32-unknown-unknown` succeeding proves the conditional `MaybeSend`/`MaybeSync` bounds, the
/// `cfg`-gated boxed-future aliases, the wasm `EventStream` buffer path, and the target-gated
/// manifest (native-only tokio, wasm-gated `BlockingClient`) all hold together.
#[test]
fn generated_crate_compiles_for_wasm32_browser_target() {
    if !wasm32_target_installed() {
        eprintln!(
            "skipping wasm32 gate: target `wasm32-unknown-unknown` is not installed (rustup target add wasm32-unknown-unknown)"
        );
        return;
    }

    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(&spec, BASIC_SPEC).unwrap();
    let out = temp.path().join("wasm_client");

    let report = generate_fixture_crate(&spec, &out, "wasm_client");
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");

    // Default features: the client, transport seam, middleware/retry helpers, auth token provider,
    // and streaming `EventStream` must all compile against reqwest's `!Send` wasm `fetch` backend.
    let status = Command::new("cargo")
        .args(["check", "--target", "wasm32-unknown-unknown"])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "generated crate must `cargo check --target wasm32-unknown-unknown`"
    );

    // With the opt-in `blocking` feature enabled, a wasm build must STILL compile: the tokio-backed
    // `BlockingClient` and the tokio dependency are both gated off wasm, so the browser build never
    // pulls a runtime it cannot run.
    let status = Command::new("cargo")
        .args([
            "check",
            "--target",
            "wasm32-unknown-unknown",
            "--features",
            "blocking",
        ])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "wasm build must compile even with the `blocking` feature enabled (no tokio pulled)"
    );
}

/// The hidden proc-macro bridge renders deterministically without touching the output path.
#[test]
fn macro_preview_is_deterministic() {
    let temp = tempfile::tempdir().unwrap();
    let spec = Utf8PathBuf::from_path_buf(temp.path().join("openapi.yaml")).unwrap();
    std::fs::write(&spec, BASIC_SPEC).unwrap();
    let out = Utf8PathBuf::from_path_buf(temp.path().join("api.rs")).unwrap();

    let config = Spec::new(spec);
    let preview = spargen::__private::preview(&config);
    assert_eq!(
        preview.report.outcome,
        Outcome::Generated,
        "{:#?}",
        preview.report
    );
    let contents = preview.contents.expect("generated module");
    assert!(
        !out.exists(),
        "macro preview must not write the output path"
    );
    let again = spargen::__private::preview(&config);
    assert_eq!(again.contents.as_deref(), Some(contents.as_str()));
}

#[test]
fn macro_manifest_audit_derives_only_capabilities_referenced_by_the_api() {
    let temp = tempfile::tempdir().unwrap();
    let manifest = temp.path().join("Cargo.toml");
    std::fs::write(
        &manifest,
        r#"[package]
name = "audit-consumer"
version = "0.0.0"

[dependencies]
bytes = "1.12.1"
reqwest = { version = "0.12.28", default-features = false }
secrecy = "0.10.3"
serde = { version = "1.0.229", features = ["derive"] }
serde_json = { version = "1.0.151", features = ["float_roundtrip"] }

[workspace]
"#,
    )
    .unwrap();
    let spec = Utf8PathBuf::from_path_buf(temp.path().join("openapi.yaml")).unwrap();
    std::fs::write(
        &spec,
        "openapi: 3.1.0\ninfo: { title: Core, version: 1.0.0 }\npaths: {}\n",
    )
    .unwrap();

    let core =
        spargen::__private::preview_for_macro(&Spec::new(spec.clone()), manifest.to_str().unwrap());
    assert_eq!(
        core.report.outcome,
        Outcome::Generated,
        "{:#?}",
        core.report
    );
    let core_output = core.contents.expect("generated core-only module");
    assert!(!core_output.contains("futures_core"), "{core_output}");
    assert!(!core_output.contains("mod stream"), "{core_output}");

    std::fs::write(
        &spec,
        r##"openapi: 3.1.0
info: { title: Conditional, version: 1.0.0 }
paths:
  /json:
    post:
      requestBody:
        content:
          application/json:
            schema: { type: string }
      responses:
        "204": { description: ok }
  /binary-array:
    get:
      responses:
        "200":
          description: ok
          content:
            application/json:
              schema:
                type: array
                items: { type: string, format: binary }
  /xml:
    get:
      responses:
        "200":
          description: ok
          content:
            application/xml:
              schema: { $ref: "#/components/schemas/XmlBody" }
  /events:
    get:
      responses:
        "200":
          description: events
          content:
            text/event-stream:
              schema: { type: string }
components:
  schemas:
    XmlBody:
      type: object
      properties:
        value: { type: string }
    Identifier: { type: string, format: uuid }
    Timestamp: { type: string, format: date-time }
"##,
    )
    .unwrap();

    let conditional =
        spargen::__private::preview_for_macro(&Spec::new(spec), manifest.to_str().unwrap());
    assert_eq!(conditional.report.outcome, Outcome::Rejected);
    let messages = conditional
        .report
        .diagnostics
        .iter()
        .map(|diagnostic| {
            assert_eq!(diagnostic.code, Code::RuntimeDependencyContract);
            diagnostic.message.as_str()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        messages.contains("feature `json` on `reqwest`"),
        "{messages}"
    );
    assert!(
        messages.contains("feature `serde` on `bytes`"),
        "{messages}"
    );
    assert!(messages.contains("requires `quick-xml`"), "{messages}");
    assert!(messages.contains("requires `futures-core`"), "{messages}");
    assert!(
        messages.contains("feature `stream` on `reqwest`"),
        "{messages}"
    );
    assert!(messages.contains("requires `uuid`"), "{messages}");
    assert!(messages.contains("requires `time`"), "{messages}");
    assert!(!messages.contains("multipart"), "{messages}");
    assert!(!messages.contains("tokio"), "{messages}");
}

/// A preview of a spec that uses an unsupported construct rejects loudly (matching `generate`) and
/// retains no files — the proc-macro relies on this to raise a `compile_error!` instead of emitting
/// half-generated code.
#[test]
fn preview_of_rejected_spec_has_no_files() {
    let temp = tempfile::tempdir().unwrap();
    let spec = Utf8PathBuf::from_path_buf(temp.path().join("openapi.yaml")).unwrap();
    // OpenAPI 3.0.x is rejected at the version gate (E001) — a reliable rejection with no codegen.
    std::fs::write(
        &spec,
        BASIC_SPEC.replace("openapi: 3.1.0", "openapi: 3.0.3"),
    )
    .unwrap();

    let preview = spargen::__private::preview(&Spec::new(spec));
    assert_eq!(preview.report.outcome, Outcome::Rejected);
    assert!(
        preview.contents.is_none(),
        "a rejected preview retains no generated module"
    );
    assert!(preview
        .report
        .diagnostics
        .iter()
        .any(|d| d.code == Code::UnsupportedOpenApiVersion));
}

/// `format: date-time` and `format: date` must reach the wire as RFC 3339 strings.
///
/// This is the test whose absence let a wire defect ship: every other date fixture only
/// *compile*-checks the mapping, and `time`'s own serde representation compiles perfectly well
/// while emitting a nine-element integer sequence (without its `serde-human-readable` feature) or a
/// space-separated `2023-11-14 22:13:20.0 +00:00:00` (with it). Neither is RFC 3339, which is what
/// JSON Schema 2020-12 — and therefore OpenAPI 3.1/3.2 — defines these formats to be. So the
/// assertions here are on the bytes, in a request body, a response body, and two query parameters.
#[test]
fn date_and_date_time_reach_the_wire_as_rfc3339() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(&spec, DATE_SPEC).unwrap();
    let out = temp.path().join("client");

    let report = generate_fixture_crate(&spec, &out, "dates_client");
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");

    let generated = std::fs::read_to_string(out.join("src/lib.rs")).unwrap();
    // The model resolves to the embedded newtypes, not to `time`'s own types — naming those in a
    // model is exactly the defect, since they carry the non-RFC-3339 serde implementation. (The
    // newtype *definitions* name them, which is why this checks the fields rather than the file.)
    // Inline scalar properties get no alias: the field spells out the newtype directly.
    assert!(
        generated.contains("pub at: DateTime,"),
        "a date-time property must resolve to the RFC 3339 newtype: {generated}"
    );
    assert!(
        generated.contains("pub day: Date,"),
        "a date property must resolve to the RFC 3339 newtype: {generated}"
    );
    assert!(
        !generated.contains("pub at: time::") && !generated.contains("pub day: time::"),
        "no model field may name time's own serde types"
    );
    assert!(
        !generated.contains("pub type Eventat") && !generated.contains("pub type Eventday"),
        "inline scalar properties must not get positional aliases"
    );
    assert!(
        generated.contains("pub struct DateTime(pub time::OffsetDateTime)"),
        "the RFC 3339 newtype module must be embedded for a spec that uses dates"
    );

    std::fs::create_dir_all(out.join("tests")).unwrap();
    std::fs::write(out.join("tests/dates.rs"), DATE_WIRE_TEST).unwrap();

    let status = Command::new("cargo")
        .args(["test", "--features", "blocking", "--test", "dates"])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(status.success(), "the date-time wire round-trip must pass");
}

/// A spec that puts both date formats in a request body, a response body, and query parameters —
/// the four positions a date value can reach the wire from.
const DATE_SPEC: &str = r##"
openapi: 3.1.0
info: { title: Dates, version: 1.0.0 }
paths:
  /events:
    post:
      operationId: createEvent
      parameters:
        - name: since
          in: query
          schema: { type: string, format: date-time }
        - name: on
          in: query
          schema: { type: string, format: date }
      requestBody:
        required: true
        content:
          application/json:
            schema: { $ref: "#/components/schemas/Event" }
      responses:
        "200":
          description: OK
          content:
            application/json:
              schema: { $ref: "#/components/schemas/Event" }
components:
  schemas:
    Event:
      type: object
      required: [at, day]
      properties:
        at: { type: string, format: date-time }
        day: { type: string, format: date }
"##;

const DATE_WIRE_TEST: &str = r##"#![cfg(feature = "blocking")]

use std::io::{Read, Write};
use std::net::TcpListener;

#[test]
fn dates_are_rfc3339_on_the_wire_in_both_directions() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let read = stream.read(&mut buf).unwrap();
        let request = String::from_utf8_lossy(&buf[..read]);
        let request_line = request.lines().next().unwrap();
        let body = request.split("\r\n\r\n").nth(1).unwrap_or("");

        // Query parameters: RFC 3339 text, percent-encoded as query data (`:` -> `%3A`). A
        // sequence-serialized datetime could not appear here at all.
        assert!(
            request_line.contains("since=2023-11-14T22%3A13%3A20Z"),
            "date-time query parameter must be RFC 3339: {request_line}"
        );
        assert!(
            request_line.contains("on=2023-11-14"),
            "date query parameter must be a full-date: {request_line}"
        );

        // Request body: JSON strings, not the nine- and two-element integer arrays `time`'s own
        // `Serialize` produces without `serde-human-readable`.
        assert_eq!(
            body, r#"{"at":"2023-11-14T22:13:20Z","day":"2023-11-14"}"#,
            "date fields must serialize as RFC 3339 strings: {body}"
        );

        let payload = r#"{"at":"2024-02-29T01:02:03.5+05:30","day":"2024-02-29"}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            payload.len(),
            payload
        );
        stream.write_all(response.as_bytes()).unwrap();
        stream.flush().unwrap();
    });

    let base = format!("http://{addr}");
    let client = dates_client::BlockingClient::new(&base).unwrap();

    let at = dates_client::DateTime(
        time::OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap(),
    );
    let day = dates_client::Date(
        time::Date::from_calendar_date(2023, time::Month::November, 14).unwrap(),
    );
    let event = dates_client::types::Event::builder()
        .at(at)
        .day(day)
        .build()
        .unwrap();

    let response = client
        .create_event()
        .since(at)
        .on(day)
        .body(&event)
        .send()
        .expect("create_event round-trips");

    // Decoding: an offset and a subsecond survive the round trip as the server wrote them.
    let decoded = response.into_inner();
    assert_eq!(decoded.day.to_string(), "2024-02-29");
    assert_eq!(decoded.at.to_string(), "2024-02-29T01:02:03.5+05:30");
    // The newtype is transparent: `time`'s API is one deref away.
    assert_eq!(decoded.at.year(), 2024);

    server.join().unwrap();
}
"##;

/// A Path Item `servers` override must send that operation to a *different host*, while its
/// siblings keep the client's base URL.
///
/// This is the wire half of the fix: the runtime already had `build_url_on` for exactly this, with
/// its own unit test, but codegen never passed anything but `None` — so an override compiled fine
/// and silently went to the wrong server. Only a second listener can tell the two apart.
#[test]
fn a_server_override_sends_the_operation_to_another_host() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    // Bound before generation: the override URL is baked into the generated code, so the port has
    // to be known first. This listener is served from *this* process while the generated crate's
    // test process drives the client against it.
    let override_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let override_addr = override_listener.local_addr().unwrap();
    let override_server = std::thread::spawn(move || {
        let (mut stream, _) = override_listener.accept().unwrap();
        let mut buf = [0u8; 2048];
        let read = stream.read(&mut buf).unwrap();
        let request = String::from_utf8_lossy(&buf[..read]).to_string();
        stream
            .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
        stream.flush().unwrap();
        request
    });

    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(
        &spec,
        format!(
            r##"
openapi: 3.1.0
info: {{ title: Servers, version: 1.0.0 }}
servers:
  - url: https://api.example.com/v1
paths:
  /pets:
    get:
      operationId: listPets
      responses:
        "204": {{ description: No Content }}
  /upload:
    servers:
      - url: http://{override_addr}
    post:
      operationId: uploadItem
      responses:
        "204": {{ description: No Content }}
"##
        ),
    )
    .unwrap();
    let out = temp.path().join("client");
    let report = generate_fixture_crate(&spec, &out, "servers_client");
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");

    std::fs::create_dir_all(out.join("tests")).unwrap();
    std::fs::write(
        out.join("tests/servers.rs"),
        r##"#![cfg(feature = "blocking")]

use std::io::{Read, Write};
use std::net::TcpListener;

// The base-URL operation must reach the client's own base, proving the override is scoped to the
// path item that declares it rather than applied to the whole client.
#[test]
fn the_unoverridden_operation_still_uses_the_client_base_url() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let base_server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 2048];
        let read = stream.read(&mut buf).unwrap();
        let request = String::from_utf8_lossy(&buf[..read]).to_string();
        stream
            .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
        stream.flush().unwrap();
        request
    });

    let base = format!("http://{addr}");
    let client = servers_client::BlockingClient::new(&base).unwrap();

    // Goes to the client's base URL.
    client.list_pets().send().expect("list_pets round-trips");
    let seen = base_server.join().unwrap();
    assert!(
        seen.starts_with("GET /pets "),
        "the base server should have served /pets: {seen}"
    );

    // Goes to the override host, which lives in the *parent* test process; reaching it at all is
    // the proof, since this process never bound that port.
    client.upload_item().send().expect("upload_item round-trips");
}
"##,
    )
    .unwrap();

    let status = Command::new("cargo")
        .args(["test", "--features", "blocking", "--test", "servers"])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(status.success(), "the server-override round-trip must pass");

    let seen = override_server.join().unwrap();
    assert!(
        seen.starts_with("POST /upload "),
        "the override host should have served /upload: {seen}"
    );
    assert!(
        seen.contains(&format!("host: {override_addr}")),
        "the request must carry the override host, not the document server: {seen}"
    );
}

/// RFC 6570-mode `multipart/form-data` parts must carry literal delimiters, not percent-encoded
/// ones.
///
/// The specification is explicit that "when using RFC6570-style serialization for
/// `multipart/form-data`, URI percent-encoding MUST NOT be applied", but the part values were built
/// from the query-fragment builders, whose delimiters are pre-encoded `%20` / `%7C` triples. Only a
/// look at the raw body catches that; the existing multipart fixtures all use `contentType` mode.
#[test]
fn multipart_rfc6570_parts_carry_literal_delimiters() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(
        &spec,
        r##"
openapi: 3.1.0
info: { title: Multipart, version: 1.0.0 }
paths:
  /upload:
    post:
      operationId: upload
      requestBody:
        required: true
        content:
          multipart/form-data:
            schema:
              type: object
              required: [tags, paths, names]
              properties:
                tags:
                  type: array
                  items: { type: string }
                paths:
                  type: array
                  items: { type: string }
                names:
                  type: array
                  items: { type: string }
            encoding:
              tags:
                style: spaceDelimited
                explode: false
              paths:
                style: pipeDelimited
                explode: false
              names:
                style: form
                explode: true
      responses:
        "204": { description: No Content }
"##,
    )
    .unwrap();
    let out = temp.path().join("client");
    let report = generate_fixture_crate(&spec, &out, "multipart_client");
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");

    std::fs::create_dir_all(out.join("tests")).unwrap();
    std::fs::write(
        out.join("tests/multipart.rs"),
        r##"#![cfg(feature = "blocking")]

use std::io::{Read, Write};
use std::net::TcpListener;

#[test]
fn rfc6570_multipart_parts_are_not_percent_encoded() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 8192];
        let read = stream.read(&mut buf).unwrap();
        let request = String::from_utf8_lossy(&buf[..read]).to_string();
        stream
            .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
        stream.flush().unwrap();
        request
    });

    let base = format!("http://{addr}");
    let client = multipart_client::BlockingClient::new(&base).unwrap();
    let body = multipart_client::types::RequestBody::builder()
        .tags(vec!["blue".into(), "black".into()])
        .paths(vec!["a/b".into(), "c".into()])
        .names(vec!["ada".into(), "grace".into()])
        .build()
        .unwrap();
    client.upload().body(&body).send().expect("upload round-trips");

    let request = server.join().unwrap();

    // `spaceDelimited` joins with a literal space, `pipeDelimited` with a literal `|`.
    assert!(
        request.contains("blue black"),
        "spaceDelimited must join with a literal space: {request}"
    );
    assert!(
        request.contains("a/b|c"),
        "pipeDelimited must join with a literal pipe: {request}"
    );
    // The encoded forms are exactly the defect.
    assert!(
        !request.contains("blue%20black"),
        "a part value must not be percent-encoded: {request}"
    );
    assert!(
        !request.contains("%7C"),
        "a part delimiter must not be percent-encoded: {request}"
    );
    // `form` + `explode` sends one part per item, under the same name (RFC 7578 s4.3).
    assert_eq!(
        request.matches(r#"name="names""#).count(),
        2,
        "an exploded array must send one part per item: {request}"
    );
}
"##,
    )
    .unwrap();

    let status = Command::new("cargo")
        .args(["test", "--features", "blocking", "--test", "multipart"])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(status.success(), "the multipart wire round-trip must pass");
}

/// A `multipart/related` request is already framed by the caller. The generated client must keep
/// the caller's boundary-bearing Content-Type header and send every body byte unchanged instead of
/// routing it through reqwest's multipart/form-data builder.
#[test]
fn multipart_related_preserves_boundary_and_preencoded_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(
        &spec,
        r##"
openapi: 3.1.0
info: { title: Attachments, version: 1.0.0 }
paths:
  /v1/projects/{id}/attachments:
    post:
      operationId: uploadAttachment
      parameters:
        - name: id
          in: path
          required: true
          schema: { type: string }
        - name: content-length
          in: header
          required: true
          schema: { type: string }
        - name: content-type
          in: header
          required: true
          schema: { type: string }
        - name: idempotency-key
          in: header
          required: true
          schema: { type: string }
      requestBody:
        required: true
        content:
          multipart/related:
            schema: { type: string, format: binary }
      responses:
        "204": { description: No Content }
"##,
    )
    .unwrap();
    let out = temp.path().join("client");
    let report = generate_fixture_crate(&spec, &out, "related_client");
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");

    std::fs::create_dir_all(out.join("tests")).unwrap();
    std::fs::write(
        out.join("tests/related.rs"),
        r##"#![cfg(feature = "blocking")]

use std::io::{Read, Write};
use std::net::TcpListener;

#[test]
fn boundary_header_and_body_are_preserved() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let expected_body = bytes::Bytes::from_static(
        b"--photon-boundary\r\nContent-Type: application/json\r\n\r\n{\"name\":\"note\"}\r\n--photon-boundary\r\nContent-Type: application/octet-stream\r\n\r\n\x00\xffpayload\r\n--photon-boundary--\r\n",
    );
    let server_body = expected_body.clone();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let header_end = loop {
            let mut chunk = [0u8; 1024];
            let read = stream.read(&mut chunk).unwrap();
            assert_ne!(read, 0, "request ended before its declared body length");
            request.extend_from_slice(&chunk[..read]);
            let Some(position) = request.windows(4).position(|window| window == b"\r\n\r\n")
            else {
                continue;
            };
            let headers = std::str::from_utf8(&request[..position]).unwrap();
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .expect("request carries Content-Length");
            if request.len() >= position + 4 + content_length {
                break position;
            }
        };

        let headers = std::str::from_utf8(&request[..header_end]).unwrap();
        assert!(
            headers.starts_with("POST /v1/projects/pho_prj_test/attachments HTTP/1.1"),
            "{headers}"
        );
        assert!(
            headers.to_ascii_lowercase().contains(
                "content-type: multipart/related; boundary=photon-boundary"
            ),
            "{headers}"
        );
        assert_eq!(&request[header_end + 4..], server_body.as_ref());

        stream
            .write_all(
                b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        stream.flush().unwrap();
    });

    let client = related_client::BlockingClient::new(&format!("http://{addr}")).unwrap();
    client
        .upload_attachment("pho_prj_test".to_owned())
        .content_length(expected_body.len().to_string())
        .content_type("multipart/related; boundary=photon-boundary".to_owned())
        .idempotency_key("attachment-attempt-1".to_owned())
        .body(&expected_body)
        .send()
        .unwrap();
    server.join().unwrap();
}
"##,
    )
    .unwrap();

    let status = Command::new("cargo")
        .args(["test", "--features", "blocking", "--test", "related"])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "the multipart/related wire round-trip must pass"
    );
}

/// A crate that declares `uuid`/`time` as *optional* must be rejected.
///
/// Generated code names `uuid::Uuid` and the date newtypes unconditionally — there is no `cfg` to
/// hide behind — so an optional declaration leaves a feature resolution
/// (`--no-default-features`, or a dependent turning defaults off) in which the generated module
/// references a crate that is not in the graph. The audit checked only the opposite direction, so
/// this shape passed and failed later as a rustc error inside generated code. Both this repo's
/// examples and this test's own fixture shipped it.
#[test]
fn the_manifest_audit_rejects_an_optional_unconditional_dependency() {
    let temp = tempfile::tempdir().unwrap();
    let manifest = temp.path().join("Cargo.toml");
    std::fs::write(
        &manifest,
        r#"[package]
name = "optional-consumer"
version = "0.0.0"

[features]
default = ["uuid"]
uuid = ["dep:uuid"]

[dependencies]
bytes = "1.12.1"
reqwest = { version = "0.12.28", default-features = false, features = ["json"] }
secrecy = "0.10.3"
serde = { version = "1.0.229", features = ["derive"] }
serde_json = "1.0.151"
uuid = { version = "1.24.0", features = ["serde"], optional = true }

[workspace]
"#,
    )
    .unwrap();
    let spec = Utf8PathBuf::from_path_buf(temp.path().join("openapi.yaml")).unwrap();
    std::fs::write(
        &spec,
        r##"openapi: 3.1.0
info: { title: Ids, version: 1.0.0 }
paths:
  /x:
    get:
      responses:
        "200":
          description: OK
          content:
            application/json:
              schema: { type: string, format: uuid }
"##,
    )
    .unwrap();

    let preview =
        spargen::__private::preview_for_macro(&Spec::new(spec), manifest.to_str().unwrap());
    assert_eq!(
        preview.report.outcome,
        Outcome::Rejected,
        "{:#?}",
        preview.report
    );
    let messages = preview
        .report
        .diagnostics
        .iter()
        .map(|diagnostic| {
            assert_eq!(diagnostic.code, Code::RuntimeDependencyContract);
            diagnostic.message.as_str()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(messages.contains("must not be optional"), "{messages}");
}

/// Several documented success statuses are distinct outcomes even when some or all of them carry
/// no body: a `202` "revocation scheduled" beside a `204` "revoked", or a `204` beside a bodied
/// `200`. Each must reach the caller as its own typed variant, and a bodyless status must never be
/// decoded as a body. Before the fix the all-bodyless operation returned `()` (the enum did not
/// exist, so this crate failed to compile), and the `200`/`204` operation decoded the empty `204`
/// as the `200` body and failed.
#[test]
fn bodyless_alternate_success_statuses_stay_distinct_on_the_wire() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(
        &spec,
        r##"
openapi: 3.1.0
info: { title: Alternates, version: 1.0.0 }
paths:
  /secrets/{secretId}:
    delete:
      operationId: deleteSecret
      parameters:
        - { name: secretId, in: path, required: true, schema: { type: string } }
      responses:
        "202":
          description: Revocation scheduled.
          headers:
            Retry-After: { schema: { type: integer } }
        "204": { description: Revoked. }
  /items/{itemId}:
    get:
      operationId: getItem
      parameters:
        - { name: itemId, in: path, required: true, schema: { type: string } }
      responses:
        "200":
          description: The item.
          content:
            application/json:
              schema:
                type: object
                required: [id]
                properties: { id: { type: string } }
        "204": { description: No item yet. }
"##,
    )
    .unwrap();
    let out = temp.path().join("client");
    let report = generate_fixture_crate(&spec, &out, "alternates_client");
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");

    std::fs::create_dir_all(out.join("tests")).unwrap();
    std::fs::write(
        out.join("tests/alternates.rs"),
        r##"#![cfg(feature = "blocking")]

use std::io::{Read, Write};
use std::net::TcpListener;

use alternates_client::{
    BlockingClient, DeleteSecretResponse, DeleteSecretStatus202Headers, GetItemResponse,
};

/// Serve each canned response to one connection, in order.
fn serve(responses: &'static [&'static [u8]]) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for response in responses {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf).unwrap();
            stream.write_all(response).unwrap();
            stream.flush().unwrap();
        }
    });
    (base, server)
}

#[test]
fn all_bodyless_alternates_are_unit_variants() {
    let (base, server) = serve(&[
        b"HTTP/1.1 202 Accepted\r\nRetry-After: 30\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    ]);
    let client = BlockingClient::new(&base).unwrap();

    let scheduled = client.delete_secret("s1".to_owned()).send().expect("202 is a documented success");
    assert_eq!(scheduled.status().as_u16(), 202);
    // Documented headers stay reachable beside the variant.
    let headers = DeleteSecretStatus202Headers::from_response(&scheduled).unwrap();
    assert_eq!(headers.retry_after, Some(30));
    assert!(matches!(scheduled.into_inner(), DeleteSecretResponse::Status202));

    let revoked = client.delete_secret("s1".to_owned()).send().expect("204 is a documented success");
    assert!(matches!(revoked.into_inner(), DeleteSecretResponse::Status204));
    server.join().unwrap();
}

#[test]
fn a_bodyless_sibling_of_a_bodied_success_is_not_decoded() {
    let (base, server) = serve(&[
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 10\r\nConnection: close\r\n\r\n{\"id\":\"a\"}",
        b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    ]);
    let client = BlockingClient::new(&base).unwrap();

    match client.get_item("a".to_owned()).send().expect("200 round-trips").into_inner() {
        GetItemResponse::Status200(item) => assert_eq!(item.id, "a"),
        other => panic!("expected Status200, got {other:?}"),
    }
    let empty = client.get_item("a".to_owned()).send().expect("an empty 204 is a documented success");
    assert!(matches!(empty.into_inner(), GetItemResponse::Status204));
    server.join().unwrap();
}
"##,
    )
    .unwrap();

    let status = Command::new("cargo")
        .args(["test", "--features", "blocking", "--test", "alternates"])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "every documented success status must reach the caller as its own variant"
    );
}

/// Every documented error status is a typed `Error::Api` outcome, with or without a body. Before
/// the fix a bodyless `400` beside one bodied `503` collapsed the error type to the `503` body (the
/// `400` became `UnexpectedStatus`), and an operation whose only error was a bodyless `400` got an
/// uninhabited error type. A server setter named after a trait method (`default`, `clone`) or the
/// server struct's own method (`url`) gets a trailing underscore, so `Server::default()` is never
/// the setter. A request setter keeps the parameter's name, because a request is never made or
/// copied through those traits; only `body`, `send` and a `with_` prefix are kept from parameters.
/// An operation named `build` keeps the runtime's `BuildError` reachable, and a model named
/// `Default` leaves the trait to the others.
#[test]
fn bodyless_error_statuses_are_api_errors_and_setters_do_not_shadow_trait_methods() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(
        &spec,
        r##"
openapi: 3.1.0
info: { title: Errors, version: 1.0.0 }
servers:
  - url: "https://{url}.example.com/{default}"
    variables:
      url: { default: api }
      default: { default: v1 }
paths:
  /device/code:
    post:
      operationId: deviceAuthorize
      responses:
        "200":
          description: Started.
          content:
            application/json:
              schema:
                type: object
                required: [code]
                properties: { code: { type: string } }
        "400": { description: Rejected. }
        "503":
          description: Unavailable.
          content:
            application/json:
              schema:
                type: object
                required: [title]
                properties: { title: { type: string } }
  /logout:
    post:
      operationId: logout
      responses:
        "204": { description: Signed out. }
        "400": { description: Rejected. }
  /profiles:
    get:
      operationId: listProfiles
      parameters:
        - { name: default, in: query, schema: { type: boolean } }
        - { name: clone, in: query, schema: { type: string } }
        - { name: pageSize, in: query, schema: { type: integer } }
        - { name: body, in: query, schema: { type: string } }
        - { name: send, in: query, schema: { type: string } }
        - { name: with_total, in: query, schema: { type: boolean } }
      responses:
        "204": { description: Listed. }
  /lists/a:
    get:
      operationId: list_2
      responses: { "200": { description: Listed. }, "202": { description: Later. } }
  /lists/b:
    get:
      operationId: list2
      responses: { "200": { description: Listed. }, "202": { description: Later. } }
  /builds:
    post:
      operationId: build
      requestBody:
        required: true
        content:
          application/json:
            schema: { $ref: "#/components/schemas/Default" }
      responses:
        "204": { description: Built. }
components:
  schemas:
    Default:
      type: object
      required: [name]
      properties: { name: { type: string } }
"##,
    )
    .unwrap();
    let out = temp.path().join("client");
    let report = generate_fixture_crate(&spec, &out, "errors_client");
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");

    std::fs::create_dir_all(out.join("tests")).unwrap();
    std::fs::write(
        out.join("tests/errors.rs"),
        r##"#![cfg(feature = "blocking")]

use std::io::{Read, Write};
use std::net::TcpListener;

use errors_client::{
    servers::Server, types, BlockingClient, BuildError, DeviceAuthorizeError, Error, LogoutError,
};

/// Serve each canned response to one connection, in order, returning each request line.
fn serve(
    responses: &'static [&'static [u8]],
) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let mut lines = Vec::new();
        for response in responses {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let read = stream.read(&mut buf).unwrap();
            let request = String::from_utf8_lossy(&buf[..read]).into_owned();
            lines.push(request.lines().next().unwrap().to_owned());
            stream.write_all(response).unwrap();
            stream.flush().unwrap();
        }
        lines
    });
    (base, server)
}

#[test]
fn every_documented_error_status_is_an_api_error() {
    let (base, server) = serve(&[
        b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        b"HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: 16\r\nConnection: close\r\n\r\n{\"title\":\"down\"}",
        b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        b"HTTP/1.1 418 I'm a teapot\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    ]);
    let client = BlockingClient::new(&base).unwrap();

    match client.device_authorize().send().unwrap_err() {
        Error::Api(value) => {
            assert_eq!(value.status().as_u16(), 400);
            assert!(matches!(value.into_inner(), DeviceAuthorizeError::Status400));
        }
        other => panic!("expected Api, got {other:?}"),
    }
    match client.device_authorize().send().unwrap_err() {
        Error::Api(value) => match value.into_inner() {
            DeviceAuthorizeError::Status503(body) => assert_eq!(body.title, "down"),
            other => panic!("expected Status503, got {other:?}"),
        },
        other => panic!("expected Api, got {other:?}"),
    }
    // An operation whose only documented error has no body still types it.
    match client.logout().send().unwrap_err() {
        Error::Api(value) => assert!(matches!(value.into_inner(), LogoutError::Status400)),
        other => panic!("expected Api, got {other:?}"),
    }
    // An undocumented status stays UnexpectedStatus.
    assert!(matches!(
        client.logout().send().unwrap_err(),
        Error::UnexpectedStatus { .. }
    ));
    server.join().unwrap();
}

#[test]
fn an_operation_and_a_model_may_be_named_after_what_the_client_uses() {
    let (base, server) = serve(&[b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"]);
    let client = BlockingClient::new(&base).unwrap();
    let unnamed: BuildError = types::Default::builder().build().unwrap_err();
    assert_eq!(unnamed.field(), "name");
    let body = types::Default::builder().name("site".to_owned()).build().unwrap();
    client.build().body(&body).send().unwrap();
    assert_eq!(server.join().unwrap()[0], "POST /builds HTTP/1.1");
}

#[test]
fn only_a_setter_that_would_shadow_a_needed_method_gets_a_trailing_underscore() {
    // `Default::default`, `Clone::clone` and the server struct's `new`/`url` stay callable.
    let server = Server::new().url_("eu").default_("v2");
    assert_eq!(server.clone().url(), "https://eu.example.com/v2");
    assert_eq!(Server::default().url(), "https://api.example.com/v1");

    let (base, server) = serve(&[b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"]);
    let client = BlockingClient::new(&base).unwrap();
    client
        .list_profiles()
        .default(true)
        .clone("a".to_owned())
        .page_size(5)
        .body_("b".to_owned())
        .send_("s".to_owned())
        .with_total_(true)
        .send()
        .unwrap();
    let lines = server.join().unwrap();
    assert_eq!(
        lines[0],
        "GET /profiles?default=true&clone=a&pageSize=5&body=b&send=s&with_total=true HTTP/1.1"
    );
}
"##,
    )
    .unwrap();

    let status = Command::new("cargo")
        .args(["test", "--features", "blocking", "--test", "errors"])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "every documented error status must be an Error::Api variant and setters must not shadow trait methods"
    );
}

/// An unconstrained `{}` member admits `null`, so a present `null` is a value, not absence. An
/// optional such member of a response-only model must decode `null` as `Some(Value::Null)` and
/// write it back, the same way a nullable member keeps absence and `null` apart; reading it as
/// absent dropped the member when the value was serialized again.
#[test]
fn an_optional_unconstrained_member_keeps_a_present_null() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(
        &spec,
        r##"
openapi: 3.1.0
info: { title: Anything, version: 1.0.0 }
paths:
  /problem:
    get:
      operationId: getProblem
      responses:
        "200":
          description: A problem.
          content:
            application/json:
              schema: { $ref: "#/components/schemas/Problem" }
components:
  schemas:
    Problem:
      type: object
      required: [code]
      properties:
        code: { type: string }
        remediation: {}
"##,
    )
    .unwrap();
    let out = temp.path().join("client");
    let report = generate_fixture_crate(&spec, &out, "anything_client");
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");

    std::fs::create_dir_all(out.join("tests")).unwrap();
    std::fs::write(
        out.join("tests/anything.rs"),
        r##"use anything_client::types::Problem;

fn round_trip(json: &str) -> Problem {
    let value: Problem = serde_json::from_str(json).unwrap();
    assert_eq!(
        serde_json::to_value(&value).unwrap(),
        serde_json::from_str::<serde_json::Value>(json).unwrap(),
        "{json} must serialize back unchanged"
    );
    value
}

#[test]
fn null_absence_and_values_stay_apart() {
    let null = round_trip(r#"{"code":"a","remediation":null}"#);
    assert_eq!(null.remediation, Some(serde_json::Value::Null));
    let absent = round_trip(r#"{"code":"a"}"#);
    assert_eq!(absent.remediation, None);
    round_trip(r#"{"code":"a","remediation":{"steps":[1]}}"#);
}
"##,
    )
    .unwrap();

    let status = Command::new("cargo")
        .args(["test", "--test", "anything"])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(status.success(), "a present null must survive a round trip");
}

/// A member declared `false` cannot be present, `null` included. An optional `Option<T>` member
/// otherwise reads `null` as absent, so a union variant forbidding the member still matched a value
/// carrying `"member": null` and dropped it. Photon's problem details pair a closed variant that
/// allows any `remediation` with an open one that forbids it; a problem with `"remediation": null`
/// and a member added later decoded as the open variant and lost `remediation`.
#[test]
fn a_member_declared_false_is_refused_when_present_even_as_null() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("openapi.yaml");
    std::fs::write(
        &spec,
        r##"
openapi: 3.1.0
info: { title: Forbidden, version: 1.0.0 }
paths:
  /problem:
    get:
      operationId: getProblem
      responses:
        "200":
          description: A problem.
          content:
            application/json:
              schema: { $ref: "#/components/schemas/Problem" }
components:
  schemas:
    Problem:
      anyOf:
        - $ref: "#/components/schemas/Remediable"
        - $ref: "#/components/schemas/Plain"
    Remediable:
      type: object
      additionalProperties: false
      required: [code]
      properties:
        code: { type: string, const: GONE }
        remediation: {}
    Plain:
      type: object
      required: [code]
      properties:
        code: { type: string, const: GONE }
        remediation: false
"##,
    )
    .unwrap();
    let out = temp.path().join("client");
    let report = generate_fixture_crate(&spec, &out, "forbidden_client");
    assert_eq!(report.outcome, Outcome::Generated, "{report:#?}");

    std::fs::create_dir_all(out.join("tests")).unwrap();
    std::fs::write(
        out.join("tests/forbidden.rs"),
        r##"use forbidden_client::types::{Plain, Problem};

#[test]
fn the_forbidding_variant_is_not_chosen_for_a_null_member() {
    let json = r#"{"code":"GONE","remediation":null,"addedLater":1}"#;
    let problem: Problem = serde_json::from_str(json).unwrap();
    assert!(matches!(problem, Problem::Remediable(_)), "{problem:?}");
    let written = serde_json::to_value(&problem).unwrap();
    assert_eq!(written["remediation"], serde_json::Value::Null, "{written}");
}

#[test]
fn a_forbidden_member_is_refused_but_its_absence_is_fine() {
    assert!(serde_json::from_str::<Plain>(r#"{"code":"GONE","remediation":null}"#).is_err());
    let plain: Plain = serde_json::from_str(r#"{"code":"GONE","addedLater":1}"#).unwrap();
    assert!(plain.remediation.is_none());
}
"##,
    )
    .unwrap();

    let status = Command::new("cargo")
        .args(["test", "--test", "forbidden"])
        .current_dir(&out)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "a member declared false must never match when present"
    );
}
