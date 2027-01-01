//! `spargen diff` semver-impact classification. Each test crafts an old/new pair of inline specs
//! and asserts the classified change and the overall recommended bump. The surface model and its
//! classification policy live in `spargen/src/surface/`.

use camino::Utf8PathBuf;
use spargen::{ChangeKind, DiffReport, Impact, Spec};

/// Assemble a minimal, valid 3.1 spec from its variable parts:
/// * `params` — the `get` operation's `parameters:` block (6-space indent), or `""` for none;
/// * `pet_required` — the comma-separated `required` list for the `Pet` schema;
/// * `pet_props` — the `Pet` property lines (8-space indent), each newline-terminated;
/// * `extra_path` — an additional path item under `paths:` (2-space indent), or `""` for none.
fn spec(params: &str, pet_required: &str, pet_props: &str, extra_path: &str) -> String {
    format!(
        "openapi: 3.1.0
info: {{ title: T, version: 1.0.0 }}
paths:
  /pets:
    get:
      operationId: listPets
{params}      responses:
        '200':
          description: ok
          content:
            application/json:
              schema: {{ $ref: '#/components/schemas/Pet' }}
{extra_path}components:
  schemas:
    Pet:
      type: object
      required: [{pet_required}]
      properties:
{pet_props}"
    )
}

const PET_PROPS: &str = "        id: { type: integer }\n        name: { type: string }\n";

const PARAM_OPTIONAL_INT: &str = "      parameters:
        - name: limit
          in: query
          required: false
          schema: { type: integer }
";

const PARAM_REQUIRED_INT: &str = "      parameters:
        - name: limit
          in: query
          required: true
          schema: { type: integer }
";

const PARAM_OPTIONAL_STRING: &str = "      parameters:
        - name: limit
          in: query
          required: false
          schema: { type: string }
";

/// An operation that sends a `Pet`, so a caller builds the type as well as reading it.
const SEND_PET: &str = "  /pets/new:
    post:
      operationId: createPet
      requestBody:
        required: true
        content:
          application/json:
            schema: { $ref: '#/components/schemas/Pet' }
      responses:
        '204': { description: created }
";

const EXTRA_OP: &str = "  /owners:
    get:
      operationId: listOwners
      responses:
        '200':
          description: ok
          content:
            application/json:
              schema: { type: string }
";

/// The base spec: one operation, no params, a `Pet` with a required `id` and an optional `name`.
fn base() -> String {
    spec("", "id", PET_PROPS, "")
}

/// A spec whose only operation sends a `Pet` and never returns one. `body` is the `requestBody`'s
/// own lines (8-space indent), and `statuses` the operation's responses (8-space indent).
fn send_only(body: &str, pet_required: &str, statuses: &str) -> String {
    format!(
        "openapi: 3.1.0
info: {{ title: T, version: 1.0.0 }}
paths:
  /pets:
    post:
      operationId: createPet
{body}      responses:
{statuses}components:
  schemas:
    Pet:
      type: object
      required: [{pet_required}]
      properties:
{PET_PROPS}"
    )
}

const BODY_REQUIRED: &str = "      requestBody:
        required: true
        content:
          application/json:
            schema: { $ref: '#/components/schemas/Pet' }
";

const BODY_OPTIONAL: &str = "      requestBody:
        content:
          application/json:
            schema: { $ref: '#/components/schemas/Pet' }
";

const ONE_STATUS: &str = "        '204': { description: created }
";

/// Two success statuses and two error statuses: each side is an enum.
const TWO_OF_EACH: &str = "        '200': { description: ok }
        '202': { description: accepted }
        '400': { description: refused }
        '404': { description: missing }
";

/// Diff two inline specs, asserting both lowered successfully, and return the report.
fn diff(old_spec: &str, new_spec: &str) -> DiffReport {
    let temp = tempfile::tempdir().unwrap();
    let old_path = temp.path().join("old.yaml");
    let new_path = temp.path().join("new.yaml");
    std::fs::write(&old_path, old_spec).unwrap();
    std::fs::write(&new_path, new_spec).unwrap();
    let spec = |path| Spec::new(Utf8PathBuf::from_path_buf(path).unwrap()).named_path_params(true);
    spargen::diff(&spec(old_path), &spec(new_path)).expect("both specs should lower")
}

/// The kinds present in a report, for order-independent membership assertions.
fn kinds(report: &DiffReport) -> Vec<ChangeKind> {
    report.changes.iter().map(|change| change.kind).collect()
}

/// A stable textual fingerprint of a report (for determinism assertions).
fn fingerprint(report: &DiffReport) -> Vec<String> {
    let mut lines: Vec<String> = report
        .changes
        .iter()
        .map(|change| {
            format!(
                "{}|{}|{}|{}",
                change.impact.as_str(),
                change.kind.code(),
                change.location,
                change.detail
            )
        })
        .collect();
    lines.push(format!("bump={}", report.bump.as_str()));
    lines
}

#[test]
fn identical_specs_are_patch() {
    let report = diff(&base(), &base());
    assert!(report.changes.is_empty(), "changes: {:?}", report.changes);
    assert_eq!(report.bump, Impact::Patch);
    assert_eq!(report.summary(), "patch: no public API changes");
}

#[test]
fn docs_only_change_is_patch() {
    // Adding a `description` to a property changes rustdoc only, not the field's (type, required)
    // surface — so the diff is a no-op patch.
    let documented =
        "        id: { type: integer }\n        name: { type: string, description: The name. }\n";
    let report = diff(&base(), &spec("", "id", documented, ""));
    assert!(report.changes.is_empty(), "changes: {:?}", report.changes);
    assert_eq!(report.bump, Impact::Patch);
}

#[test]
fn added_operation_is_minor() {
    let report = diff(&base(), &spec("", "id", PET_PROPS, EXTRA_OP));
    assert_eq!(kinds(&report), vec![ChangeKind::OperationAdded]);
    assert_eq!(report.bump, Impact::Minor);
}

#[test]
fn removed_operation_is_major() {
    let report = diff(&spec("", "id", PET_PROPS, EXTRA_OP), &base());
    assert_eq!(kinds(&report), vec![ChangeKind::OperationRemoved]);
    assert_eq!(report.bump, Impact::Major);
}

#[test]
fn added_optional_param_is_minor() {
    let report = diff(&base(), &spec(PARAM_OPTIONAL_INT, "id", PET_PROPS, ""));
    assert_eq!(kinds(&report), vec![ChangeKind::OptionalParamAdded]);
    assert_eq!(report.bump, Impact::Minor);
}

#[test]
fn added_required_param_is_major() {
    let report = diff(&base(), &spec(PARAM_REQUIRED_INT, "id", PET_PROPS, ""));
    assert_eq!(kinds(&report), vec![ChangeKind::RequiredParamAdded]);
    assert_eq!(report.bump, Impact::Major);
}

#[test]
fn changed_param_type_is_major() {
    let old = spec(PARAM_OPTIONAL_INT, "id", PET_PROPS, "");
    let new = spec(PARAM_OPTIONAL_STRING, "id", PET_PROPS, "");
    let report = diff(&old, &new);
    assert_eq!(kinds(&report), vec![ChangeKind::ParamTypeChanged]);
    assert_eq!(report.bump, Impact::Major);
}

#[test]
fn added_optional_field_is_minor() {
    let with_tag = "        id: { type: integer }\n        name: { type: string }\n        tag: { type: string }\n";
    let report = diff(&base(), &spec("", "id", with_tag, ""));
    assert_eq!(kinds(&report), vec![ChangeKind::FieldAdded]);
    assert_eq!(report.bump, Impact::Minor);
}

#[test]
fn added_required_field_is_major() {
    // A caller that builds the type without the newly-required field is refused by `build`.
    let with_tag = "        id: { type: integer }\n        name: { type: string }\n        tag: { type: string }\n";
    let old = spec("", "id", PET_PROPS, SEND_PET);
    let report = diff(&old, &spec("", "id, tag", with_tag, SEND_PET));
    assert!(kinds(&report).contains(&ChangeKind::RequiredFieldAdded));
    assert_eq!(report.bump, Impact::Major);
}

#[test]
fn added_required_field_in_a_response_only_type_is_minor() {
    // No caller builds the type, and it is `#[non_exhaustive]`, so reading it is unaffected.
    let with_tag = "        id: { type: integer }\n        name: { type: string }\n        tag: { type: string }\n";
    let report = diff(&base(), &spec("", "id, tag", with_tag, ""));
    assert_eq!(kinds(&report), vec![ChangeKind::FieldAdded]);
    assert_eq!(report.bump, Impact::Minor);
}

#[test]
fn added_required_field_is_minor_in_a_type_that_requests_start_to_carry() {
    // No caller built the type before.
    let with_tag = "        id: { type: integer }\n        name: { type: string }\n        tag: { type: string }\n";
    let report = diff(&base(), &spec("", "id, tag", with_tag, SEND_PET));
    assert_eq!(
        kinds(&report),
        vec![ChangeKind::OperationAdded, ChangeKind::FieldAdded]
    );
    assert_eq!(report.bump, Impact::Minor);
}

#[test]
fn a_field_made_optional_is_minor_only_while_no_response_carries_it() {
    let old = send_only(BODY_REQUIRED, "id, name", ONE_STATUS);
    let report = diff(&old, &send_only(BODY_REQUIRED, "id", ONE_STATUS));
    assert_eq!(kinds(&report), vec![ChangeKind::FieldMadeOptional]);
    assert_eq!(report.bump, Impact::Minor);

    // The reverse makes `build` refuse a caller that leaves the field unset.
    let report = diff(&send_only(BODY_REQUIRED, "id", ONE_STATUS), &old);
    assert_eq!(kinds(&report), vec![ChangeKind::FieldRequirednessChanged]);
    assert_eq!(report.bump, Impact::Major);

    // A caller that reads the field sees `T` become `Option<T>`.
    let old = spec("", "id, name", PET_PROPS, SEND_PET);
    let report = diff(&old, &spec("", "id", PET_PROPS, SEND_PET));
    assert_eq!(kinds(&report), vec![ChangeKind::FieldRequirednessChanged]);
    assert_eq!(report.bump, Impact::Major);
}

#[test]
fn a_name_taken_over_by_another_parameter_or_field_is_major() {
    // `status[]` was set by `.status(..)`, which now sets the `status` listed before it.
    let list = "        - { name: 'status[]', in: query, schema: { type: string } }\n";
    let single = "        - { name: status, in: query, schema: { type: string } }\n";
    let old = spec(&format!("      parameters:\n{list}"), "id", PET_PROPS, "");
    let new = format!("      parameters:\n{single}{list}");
    let report = diff(&old, &spec(&new, "id", PET_PROPS, ""));
    assert_eq!(
        kinds(&report),
        vec![ChangeKind::ParamRenamed, ChangeKind::OptionalParamAdded]
    );
    assert_eq!(report.bump, Impact::Major);

    // Listed after it, the new parameter leaves the old name alone.
    let new = format!("      parameters:\n{list}{single}");
    let report = diff(&old, &spec(&new, "id", PET_PROPS, ""));
    assert_eq!(kinds(&report), vec![ChangeKind::OptionalParamAdded]);
    assert_eq!(report.bump, Impact::Minor);

    let dashed = "        owner-id: { type: string }\n";
    let camel = "        ownerId: { type: string }\n";
    let report = diff(
        &spec("", "", dashed, ""),
        &spec("", "", &format!("{camel}{dashed}"), ""),
    );
    assert_eq!(
        kinds(&report),
        vec![ChangeKind::FieldPropertyChanged, ChangeKind::FieldAdded]
    );
    assert_eq!(report.bump, Impact::Major);
}

#[test]
fn a_name_taken_over_by_an_enum_value_is_major() {
    let contract = |values: &str| {
        let status = format!("        status: {{ type: string, enum: [{values}] }}\n");
        spec("", "", &status, "")
    };
    let old = contract("in-progress, done");
    for (values, expected) in [
        // `InProgress` stood for `in-progress`, and now for the value listed before it.
        (
            "in_progress, in-progress, done",
            vec![ChangeKind::VariantRenamed, ChangeKind::VariantAdded],
        ),
        (
            "in-progress, done, in_progress",
            vec![ChangeKind::VariantAdded],
        ),
        // `Unknown` held any value the contract does not list.
        (
            "in-progress, done, unknown",
            vec![ChangeKind::VariantRenamed, ChangeKind::VariantAdded],
        ),
    ] {
        assert_eq!(kinds(&diff(&old, &contract(values))), expected, "{values}");
    }
}

#[test]
fn the_members_a_schema_does_not_declare_are_part_of_the_surface() {
    let contract = |property: &str, additional: &str| {
        let pet = format!(
            "        id: {{ type: integer }}\n{property}      additionalProperties: {additional}\n"
        );
        spec("", "", &pet, SEND_PET)
    };
    let strings = "{ type: string }";
    let map = "        additional: { type: object, additionalProperties: { type: string } }\n";
    for (new, expected) in [
        // `.additional(..)` would still compile and send the members one level down.
        (
            contract(map, strings),
            vec![ChangeKind::FieldPropertyChanged, ChangeKind::FieldAdded],
        ),
        (
            contract("", "{ type: integer }"),
            vec![ChangeKind::FieldTypeChanged],
        ),
        (contract("", "false"), vec![ChangeKind::FieldRemoved]),
    ] {
        let report = diff(&contract("", strings), &new);
        assert_eq!(kinds(&report), expected);
        assert_eq!(report.bump, Impact::Major);
    }
}

#[test]
fn a_name_taken_over_by_an_operation_is_major() {
    let operation = |id: &str| {
        format!(
            "  /{id}:
    get:
      operationId: {id}
      responses:
        '200': {{ description: ok }}
        '202': {{ description: later }}
"
        )
    };
    let contract = |operations: &[&str]| {
        let paths: String = operations.iter().map(|id| operation(id)).collect();
        format!("openapi: 3.1.0\ninfo: {{ title: T, version: 1.0.0 }}\npaths:\n{paths}")
    };
    // The methods `list2` and `list_2` differ, and `List2Builder`, `List2Error` and `List2Response`
    // can each name only one of them.
    let report = diff(&contract(&["list2"]), &contract(&["list_2", "list2"]));
    assert_eq!(
        kinds(&report),
        vec![
            ChangeKind::OperationTypeRenamed,
            ChangeKind::OperationTypeRenamed,
            ChangeKind::OperationTypeRenamed,
            ChangeKind::OperationAdded
        ]
    );
    assert_eq!(report.bump, Impact::Major);

    let report = diff(&contract(&["list2"]), &contract(&["list2", "list_2"]));
    assert_eq!(kinds(&report), vec![ChangeKind::OperationAdded]);
    assert_eq!(report.bump, Impact::Minor);
}

#[test]
fn reordering_path_parameters_changes_nothing() {
    let contract = |first: &str, second: &str| {
        format!(
            "openapi: 3.1.0
info: {{ title: T, version: 1.0.0 }}
paths:
  /pairs/{{pairId}}/{{pair_id}}:
    get:
      operationId: getPair
      parameters:
        - {{ name: {first}, in: path, required: true, schema: {{ type: string }} }}
        - {{ name: {second}, in: path, required: true, schema: {{ type: string }} }}
      responses:
        '204': {{ description: found }}
"
        )
    };
    let report = diff(
        &contract("pairId", "pair_id"),
        &contract("pair_id", "pairId"),
    );
    assert!(report.changes.is_empty(), "{report}");
}

#[test]
fn a_cycle_that_boxes_a_field_is_major_only_where_a_response_carries_it() {
    // `Owner` is listed first, so once it refers back to `Pet`, `Pet.owner` closes the cycle.
    let contract = |operation: &str, back: &str| {
        format!(
            "openapi: 3.1.0
info: {{ title: T, version: 1.0.0 }}
paths:
  /pets:
{operation}components:
  schemas:
    Owner:
      type: object
      properties:
        name: {{ type: string }}
{back}    Pet:
      type: object
      properties:
        owner: {{ $ref: '#/components/schemas/Owner' }}
"
        )
    };
    let back = "        pet: { $ref: '#/components/schemas/Pet' }\n";
    let reads = "    get:
      operationId: getPet
      responses:
        '200':
          description: ok
          content:
            application/json:
              schema: { $ref: '#/components/schemas/Pet' }
";
    let sends = "    post:
      operationId: createPet
      requestBody:
        content:
          application/json:
            schema: { $ref: '#/components/schemas/Pet' }
      responses:
        '204': { description: created }
";
    let report = diff(&contract(reads, ""), &contract(reads, back));
    assert_eq!(
        kinds(&report),
        vec![ChangeKind::FieldTypeChanged, ChangeKind::FieldAdded]
    );
    assert_eq!(report.bump, Impact::Major);

    // The setter boxes the value itself.
    let report = diff(&contract(sends, ""), &contract(sends, back));
    assert_eq!(kinds(&report), vec![ChangeKind::FieldAdded]);
    assert_eq!(report.bump, Impact::Minor);

    // A setter takes a tuple as it is, with the box around its element.
    let tuple = |contract: String| {
        contract.replace(
            "owner: { $ref: '#/components/schemas/Owner' }",
            "owner: { type: array, prefixItems: [{ $ref: '#/components/schemas/Owner' }], items: false }",
        )
    };
    let report = diff(&tuple(contract(sends, "")), &tuple(contract(sends, back)));
    assert_eq!(
        kinds(&report),
        vec![ChangeKind::FieldTypeChanged, ChangeKind::FieldAdded]
    );
    assert_eq!(report.bump, Impact::Major);
}

#[test]
fn a_param_made_optional_is_minor_and_made_required_is_major() {
    let optional = spec(PARAM_OPTIONAL_INT, "id", PET_PROPS, "");
    let required = spec(PARAM_REQUIRED_INT, "id", PET_PROPS, "");
    let report = diff(&required, &optional);
    assert_eq!(kinds(&report), vec![ChangeKind::ParamMadeOptional]);
    assert_eq!(report.bump, Impact::Minor);
    let report = diff(&optional, &required);
    assert_eq!(kinds(&report), vec![ChangeKind::ParamMadeRequired]);
    assert_eq!(report.bump, Impact::Major);
}

#[test]
fn a_request_body_is_classified_by_whether_it_is_required() {
    let none = send_only("", "id", ONE_STATUS);
    let optional = send_only(BODY_OPTIONAL, "id", ONE_STATUS);
    let required = send_only(BODY_REQUIRED, "id", ONE_STATUS);
    for (old, new, kind, impact) in [
        (
            &none,
            &optional,
            ChangeKind::OptionalRequestBodyAdded,
            Impact::Minor,
        ),
        (
            &none,
            &required,
            ChangeKind::RequestBodyAdded,
            Impact::Major,
        ),
        (
            &required,
            &optional,
            ChangeKind::RequestBodyMadeOptional,
            Impact::Minor,
        ),
        (
            &optional,
            &required,
            ChangeKind::RequestBodyMadeRequired,
            Impact::Major,
        ),
        (
            &optional,
            &none,
            ChangeKind::RequestBodyRemoved,
            Impact::Major,
        ),
    ] {
        let report = diff(old, new);
        assert_eq!(kinds(&report), vec![kind]);
        assert_eq!(report.bump, impact);
    }
}

#[test]
fn an_added_status_is_minor_only_beside_several() {
    let add = "        '201': { description: created }
        '409': { description: conflict }
";
    let old = send_only(BODY_REQUIRED, "id", TWO_OF_EACH);
    let new = send_only(BODY_REQUIRED, "id", &format!("{TWO_OF_EACH}{add}"));
    let report = diff(&old, &new);
    let mut found = kinds(&report);
    found.sort_by_key(|kind| kind.code());
    assert_eq!(
        found,
        vec![ChangeKind::ErrorStatusAdded, ChangeKind::SuccessStatusAdded]
    );
    assert_eq!(report.bump, Impact::Minor);

    // A second success status turns the one body type into an enum, which changes the return type.
    let old = send_only(BODY_REQUIRED, "id", ONE_STATUS);
    let new = send_only(BODY_REQUIRED, "id", &format!("{ONE_STATUS}{add}"));
    let report = diff(&old, &new);
    assert!(kinds(&report).contains(&ChangeKind::SuccessTypeChanged));
    assert_eq!(report.bump, Impact::Major);

    // A removed status takes away a variant a caller may match.
    let old = send_only(BODY_REQUIRED, "id", &format!("{TWO_OF_EACH}{add}"));
    let new = send_only(BODY_REQUIRED, "id", TWO_OF_EACH);
    let report = diff(&old, &new);
    assert!(kinds(&report).contains(&ChangeKind::ErrorTypeChanged));
    assert_eq!(report.bump, Impact::Major);
}

#[test]
fn removed_field_is_major() {
    let only_id = "        id: { type: integer }\n";
    let report = diff(&base(), &spec("", "id", only_id, ""));
    assert_eq!(kinds(&report), vec![ChangeKind::FieldRemoved]);
    assert_eq!(report.bump, Impact::Major);
}

#[test]
fn changed_field_type_is_major() {
    let id_string = "        id: { type: string }\n        name: { type: string }\n";
    let report = diff(&base(), &spec("", "id", id_string, ""));
    assert_eq!(kinds(&report), vec![ChangeKind::FieldTypeChanged]);
    assert_eq!(report.bump, Impact::Major);
}

#[test]
fn overall_bump_is_max_impact_across_mixed_changes() {
    // New spec: adds an optional param (minor) AND removes a field (major) AND adds an operation
    // (minor). The overall bump is the max — major — and every change is reported.
    let only_id = "        id: { type: integer }\n";
    let old = base();
    let new = spec(PARAM_OPTIONAL_INT, "id", only_id, EXTRA_OP);
    let report = diff(&old, &new);
    let kinds = kinds(&report);
    assert!(kinds.contains(&ChangeKind::OptionalParamAdded), "{kinds:?}");
    assert!(kinds.contains(&ChangeKind::FieldRemoved), "{kinds:?}");
    assert!(kinds.contains(&ChangeKind::OperationAdded), "{kinds:?}");
    assert_eq!(report.bump, Impact::Major);
    // Deterministic order: most-severe first.
    assert_eq!(report.changes[0].impact, Impact::Major);
}

#[test]
fn same_pair_twice_is_identical() {
    // Determinism: diffing the same pair twice yields a byte-identical report.
    let only_id = "        id: { type: integer }\n";
    let old = base();
    let new = spec(PARAM_OPTIONAL_INT, "id", only_id, EXTRA_OP);
    let first = diff(&old, &new);
    let second = diff(&old, &new);
    assert_eq!(fingerprint(&first), fingerprint(&second));
}

#[test]
fn rejecting_spec_reports_cleanly_without_a_diff() {
    // A spec that fails to lower must be reported as a rejection, not crash, and yield no diff.
    let temp = tempfile::tempdir().unwrap();
    let old_path = temp.path().join("old.yaml");
    let new_path = temp.path().join("new.yaml");
    std::fs::write(&old_path, base()).unwrap();
    std::fs::write(&new_path, "not: a valid openapi document\n").unwrap();
    let old = Spec::new(Utf8PathBuf::from_path_buf(old_path).unwrap());
    let new = Spec::new(Utf8PathBuf::from_path_buf(new_path).unwrap());
    let outcome = spargen::diff(&old, &new);
    let rejection = outcome.expect_err("the new spec does not lower, so there is no diff");
    assert!(rejection.old_spec().is_none());
    assert!(rejection.new_spec().is_some());
}
