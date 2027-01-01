//! # Subsystem: surface
//! layer-deps: ir, name
//!
//! The **consumer-visible API surface** of generated output, and semver-impact diffing between two
//! surfaces. This is a pure analysis subsystem: it reads a lowered [`Api`](crate::ir::Api) plus its
//! allocated [`Names`](crate::name::Names) and models exactly what a *consumer* of the generated
//! client sees — the client methods (operations) and the public model types — then classifies every
//! difference between an old and a new surface as a semver bump. It never emits code and has no
//! effect on generation or the runtime; it backs `spargen diff`.
//!
//! Per the product contract, "the semver surface is the public API of generated output".
//!
//! ## Canonicalisation
//!
//! Two specs assign different (opaque) [`TypeId`](crate::ir::TypeId)s to structurally identical
//! types, so types cannot be compared by id. Every type reference is instead rendered to a *stable
//! structural string* by [`canon_ty`]:
//!
//! * primitives → their canonical scalar label (`String`, `i32`, `i64`, `f64`, `bool`, `Uuid`,
//!   `DateTime`, `Date`) — independent of the `uuid`/`time` feature flags, which only change the
//!   concrete Rust type, not the surface identity;
//! * a **nominal** type — a `struct`, a string `enum`, or a union (the models a consumer names,
//!   constructs, and matches) → its generated type name;
//! * an array → `Vec<inner>`, a tuple → `(a, b, …)`, bytes → `Bytes`, an untyped node → `Value`;
//! * an integer/boolean scalar `enum`/`const` (which generates a `pub type X = i64`/`bool` alias,
//!   carrying no consumer-facing structure beyond its scalar) → that scalar;
//! * a nullable reference wraps the above in `Option<…>`.
//!
//! A struct field's `boxed` is *not* rendered: boxing is an internal cycle-break artifact that setters
//! hide. Only a field a caller reads from a response shows it, so a field carries it separately. A
//! tuple shows its boxed elements everywhere, so they render as `Box<inner>`.
//! Because nominal types render by name (never expanded in place), rendering always terminates, and
//! each nominal type is compared once, as its own surface entry.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{
    AdditionalProps, Api, ErrorShape, ParamLoc, Prim, ScalarRepr, ScalarValue, StatusSpec,
    SuccessShape, Ty, TypeKind,
};
use crate::name::Names;

/// What the overflow field of a struct carries, in place of a property name.
const UNDECLARED_MEMBERS: &str = "members the schema does not declare";

/// The full consumer-visible surface of one generated client: its operations (client methods) and
/// its public model types, each keyed by a stable identity so two surfaces can be diffed.
pub(crate) struct Surface {
    /// Operations keyed by `"METHOD /path"` — the stable endpoint identity (independent of a
    /// possibly-synthesised `operationId`).
    operations: BTreeMap<String, OpSurface>,
    /// Public model types keyed by their generated type name.
    types: BTreeMap<String, TypeSurface>,
}

/// One client method's surface: the generated method name, its parameters, request body, and the
/// success/error return types — everything the method's signature exposes.
struct OpSurface {
    /// The generated Rust method identifier.
    method_name: String,
    /// The generated types named after the operation, keyed by what each one is.
    type_names: BTreeMap<&'static str, String>,
    /// Parameters keyed by wire name and location: two locations may use one name.
    params: BTreeMap<(String, &'static str), ParamSurface>,
    /// The request body, or `None` for a bodyless operation.
    request_body: Option<ParamSurface>,
    /// The success return type.
    success: ResultSurface,
    /// The error type.
    error: ResultSurface,
}

/// The surface of one value a request carries, a parameter or the body: its canonical type and
/// whether it is required. A path parameter is a method argument (or a field of the operation's
/// `…Path` struct under `named_path_params`). Anything else is a setter on the request builder, so
/// required-ness decides only whether `send` refuses a request without it.
struct ParamSurface {
    /// The generated name a caller sets it by: a setter, or a `…Path` field. `None` for the body and
    /// for a positional path argument.
    name: Option<String>,
    ty: String,
    required: bool,
}

/// An operation's success or error type.
#[derive(PartialEq, Eq)]
enum ResultSurface {
    /// One type, in its canonical rendering (`()` or `None` when there is no body to read).
    Single(String),
    /// A per-operation enum: each documented status with its canonical body type. It is
    /// `#[non_exhaustive]`, so a status documented later breaks no match on it.
    ByStatus(BTreeMap<String, String>),
}

impl ResultSurface {
    /// The statuses `new` documents beyond `self`'s, when that is the only difference.
    fn added_statuses<'a>(&self, new: &'a ResultSurface) -> Option<Vec<(&'a String, &'a String)>> {
        let (ResultSurface::ByStatus(old), ResultSurface::ByStatus(new)) = (self, new) else {
            return None;
        };
        old.iter()
            .all(|(status, ty)| new.get(status) == Some(ty))
            .then(|| {
                new.iter()
                    .filter(|(status, _)| !old.contains_key(*status))
                    .collect()
            })
    }
}

impl std::fmt::Display for ResultSurface {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ResultSurface::Single(ty) => formatter.write_str(ty),
            ResultSurface::ByStatus(statuses) => {
                let rendered: Vec<String> = statuses
                    .iter()
                    .map(|(status, ty)| format!("{status}: {ty}"))
                    .collect();
                write!(formatter, "{{{}}}", rendered.join(", "))
            }
        }
    }
}

/// A public model type's surface, by generation kind. Only nominal types with real distinct
/// structure are modelled: structs, string `enum`s, and unions. Integer/boolean enums and other
/// alias-only components carry no structure beyond a scalar the consumer already sees at every use
/// site, so they are compared structurally there rather than as standalone entries.
enum TypeSurface {
    /// A `struct`: fields keyed by generated field name.
    Struct {
        fields: BTreeMap<String, FieldSurface>,
        /// Whether a request carries it, so a caller builds it.
        sent: bool,
        /// Whether a response carries it, so a caller reads it.
        received: bool,
    },
    /// A string `enum`: generated variant names keyed by wire value, and whether it is open (it has
    /// an `Unknown` variant for unlisted values).
    Enum {
        variants: BTreeMap<String, String>,
        open: bool,
    },
    /// A union enum: variants keyed by generated variant name → canonical payload type.
    Union(BTreeMap<String, String>),
}

impl TypeSurface {
    /// A short label for the generation kind, used to report a kind change (`struct` → `enum`, …).
    fn kind_label(&self) -> &'static str {
        match self {
            TypeSurface::Struct { .. } => "struct",
            TypeSurface::Enum { .. } => "enum",
            TypeSurface::Union(_) => "union",
        }
    }
}

/// A struct field's surface: its canonical type and whether it is required. Required-ness matters
/// to a consumer that reads the field (a required field is `T`, optional is `Option<T>`) and to one
/// that builds the value (`build` refuses a model without a required field).
struct FieldSurface {
    /// The property it carries, or [`UNDECLARED_MEMBERS`].
    wire: String,
    ty: String,
    /// Whether the value is in a `Box`, which a caller moving it out of the struct sees.
    boxed: bool,
    required: bool,
}

/// The semver impact of one change (and of a whole diff, taken as the max over its changes). The
/// ordering `Patch < Minor < Major` is load-bearing: the overall bump is the maximum impact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub enum Impact {
    /// No consumer-visible surface change (docs-only / internal).
    Patch,
    /// Purely additive: existing code keeps compiling.
    Minor,
    /// Breaking: existing consumer code may fail to compile or change behaviour.
    Major,
}

impl Impact {
    /// The lowercase semver bump label (`major` / `minor` / `patch`).
    pub fn as_str(self) -> &'static str {
        match self {
            Impact::Major => "major",
            Impact::Minor => "minor",
            Impact::Patch => "patch",
        }
    }
}

/// The kind of a single surface change. Each kind maps to a fixed [`Impact`] and a stable
/// machine-readable code; the mapping is the documented classification policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum ChangeKind {
    /// A new operation (client method) appeared. **Minor** — additive.
    OperationAdded,
    /// An operation was removed. **Major** — a method the consumer calls disappears.
    OperationRemoved,
    /// The generated method name for an endpoint changed. **Major** — the callable renames.
    MethodRenamed,
    /// A type named after an operation (its builder, `…Path`, `…Error` or `…Response`) changed its
    /// name, because another operation took it. **Major**.
    OperationTypeRenamed,
    /// A required request body was added to an operation. **Major** — `send` refuses a request
    /// without it.
    RequestBodyAdded,
    /// An optional request body was added to an operation. **Minor** — a new setter.
    OptionalRequestBodyAdded,
    /// An operation's request body was removed. **Major** — its setter disappears.
    RequestBodyRemoved,
    /// An operation's request body became required. **Major** — `send` refuses a request without it.
    RequestBodyMadeRequired,
    /// An operation's request body became optional. **Minor** — its setter stays the same.
    RequestBodyMadeOptional,
    /// An operation's request-body type changed. **Major**.
    RequestBodyTypeChanged,
    /// An operation's success return type changed. **Major**.
    SuccessTypeChanged,
    /// A success status was added to an operation that returns one enum of several. **Minor** — a
    /// new variant of a `#[non_exhaustive]` enum.
    SuccessStatusAdded,
    /// An operation's error type changed. **Major**.
    ErrorTypeChanged,
    /// An error status was added to an operation that reports one enum of several. **Minor** — a
    /// new variant of a `#[non_exhaustive]` enum.
    ErrorStatusAdded,
    /// A new required parameter was added. **Major** — a path parameter is a new argument or
    /// `…Path` field, and `send` refuses a request without any other.
    RequiredParamAdded,
    /// A new optional parameter was added. **Minor** — a new setter.
    OptionalParamAdded,
    /// A parameter was removed. **Major**.
    ParamRemoved,
    /// A parameter's type changed. **Major**.
    ParamTypeChanged,
    /// A parameter's setter or `…Path` field changed its name, because another parameter took it.
    /// **Major** — the old name sets the other parameter.
    ParamRenamed,
    /// A parameter became required. **Major** — `send` refuses a request without it.
    ParamMadeRequired,
    /// A parameter became optional. **Minor** — its setter stays the same.
    ParamMadeOptional,
    /// A new public type appeared. **Minor** — additive.
    TypeAdded,
    /// A public type was removed. **Major**.
    TypeRemoved,
    /// A public type's generation kind changed (`struct` ↔ `enum` ↔ `union`). **Major**.
    TypeKindChanged,
    /// A field was added to a struct, optional or in a model only responses carry. **Minor** — the
    /// struct is `#[non_exhaustive]`.
    FieldAdded,
    /// A required field was added to a struct requests already carried. **Major** — `build` refuses the model
    /// without it.
    RequiredFieldAdded,
    /// A struct field was removed. **Major**.
    FieldRemoved,
    /// A struct field's type changed. **Major**.
    FieldTypeChanged,
    /// A struct field carries another property, which took its name. **Major** — the old name sets
    /// and reads the other property.
    FieldPropertyChanged,
    /// A struct field's required-ness flipped. **Major** — a reader sees `T` ↔ `Option<T>`, and
    /// `build` refuses a model without a field that became required.
    FieldRequirednessChanged,
    /// A field became optional in a struct only requests carry. **Minor** — its setter stays the
    /// same.
    FieldMadeOptional,
    /// A new variant was added to an enum/union. **Minor** — the documented additive rule (a value a
    /// consumer may now receive), consistent for string enums and unions alike.
    VariantAdded,
    /// A variant was removed from an enum/union. **Major**.
    VariantRemoved,
    /// An enum variant changed its name, because another value took it. **Major** — the old name
    /// stands for the other value.
    VariantRenamed,
    /// A union variant's payload type changed. **Major**.
    VariantTypeChanged,
}

impl ChangeKind {
    /// This change kind's fixed semver impact — the classification policy.
    pub fn impact(self) -> Impact {
        match self {
            ChangeKind::OperationAdded
            | ChangeKind::OptionalRequestBodyAdded
            | ChangeKind::RequestBodyMadeOptional
            | ChangeKind::SuccessStatusAdded
            | ChangeKind::ErrorStatusAdded
            | ChangeKind::OptionalParamAdded
            | ChangeKind::ParamMadeOptional
            | ChangeKind::FieldMadeOptional
            | ChangeKind::TypeAdded
            | ChangeKind::FieldAdded
            | ChangeKind::VariantAdded => Impact::Minor,
            ChangeKind::OperationRemoved
            | ChangeKind::MethodRenamed
            | ChangeKind::OperationTypeRenamed
            | ChangeKind::RequestBodyAdded
            | ChangeKind::RequestBodyRemoved
            | ChangeKind::RequestBodyMadeRequired
            | ChangeKind::RequestBodyTypeChanged
            | ChangeKind::SuccessTypeChanged
            | ChangeKind::ErrorTypeChanged
            | ChangeKind::RequiredParamAdded
            | ChangeKind::ParamRemoved
            | ChangeKind::ParamTypeChanged
            | ChangeKind::ParamRenamed
            | ChangeKind::ParamMadeRequired
            | ChangeKind::TypeRemoved
            | ChangeKind::TypeKindChanged
            | ChangeKind::RequiredFieldAdded
            | ChangeKind::FieldRemoved
            | ChangeKind::FieldTypeChanged
            | ChangeKind::FieldPropertyChanged
            | ChangeKind::FieldRequirednessChanged
            | ChangeKind::VariantRemoved
            | ChangeKind::VariantRenamed
            | ChangeKind::VariantTypeChanged => Impact::Major,
        }
    }

    /// A stable, machine-readable kebab-case code for JSON output and tests.
    pub fn code(self) -> &'static str {
        match self {
            ChangeKind::OperationAdded => "operation-added",
            ChangeKind::OperationRemoved => "operation-removed",
            ChangeKind::MethodRenamed => "method-renamed",
            ChangeKind::OperationTypeRenamed => "operation-type-renamed",
            ChangeKind::RequestBodyAdded => "request-body-added",
            ChangeKind::OptionalRequestBodyAdded => "optional-request-body-added",
            ChangeKind::RequestBodyRemoved => "request-body-removed",
            ChangeKind::RequestBodyMadeRequired => "request-body-made-required",
            ChangeKind::RequestBodyMadeOptional => "request-body-made-optional",
            ChangeKind::RequestBodyTypeChanged => "request-body-type-changed",
            ChangeKind::SuccessTypeChanged => "success-type-changed",
            ChangeKind::SuccessStatusAdded => "success-status-added",
            ChangeKind::ErrorTypeChanged => "error-type-changed",
            ChangeKind::ErrorStatusAdded => "error-status-added",
            ChangeKind::RequiredParamAdded => "required-param-added",
            ChangeKind::OptionalParamAdded => "optional-param-added",
            ChangeKind::ParamRemoved => "param-removed",
            ChangeKind::ParamTypeChanged => "param-type-changed",
            ChangeKind::ParamRenamed => "param-renamed",
            ChangeKind::ParamMadeRequired => "param-made-required",
            ChangeKind::ParamMadeOptional => "param-made-optional",
            ChangeKind::TypeAdded => "type-added",
            ChangeKind::TypeRemoved => "type-removed",
            ChangeKind::TypeKindChanged => "type-kind-changed",
            ChangeKind::FieldAdded => "field-added",
            ChangeKind::RequiredFieldAdded => "required-field-added",
            ChangeKind::FieldRemoved => "field-removed",
            ChangeKind::FieldTypeChanged => "field-type-changed",
            ChangeKind::FieldPropertyChanged => "field-property-changed",
            ChangeKind::FieldRequirednessChanged => "field-requiredness-changed",
            ChangeKind::FieldMadeOptional => "field-made-optional",
            ChangeKind::VariantAdded => "variant-added",
            ChangeKind::VariantRemoved => "variant-removed",
            ChangeKind::VariantRenamed => "variant-renamed",
            ChangeKind::VariantTypeChanged => "variant-type-changed",
        }
    }
}

/// A single classified difference between two surfaces.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Change {
    /// What kind of change this is.
    pub kind: ChangeKind,
    /// The change's semver impact (`kind.impact()`, surfaced for convenience).
    pub impact: Impact,
    /// Where the change is, e.g. `GET /pets/{id}` or `Pet.name`.
    pub location: String,
    /// A one-line human description of the change.
    pub detail: String,
}

impl Change {
    fn new(kind: ChangeKind, location: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            kind,
            impact: kind.impact(),
            location: location.into(),
            detail: detail.into(),
        }
    }
}

/// The result of diffing two surfaces: every classified change (deterministically ordered) and the
/// overall recommended semver bump (the max impact, or `Patch` when there are no changes).
#[derive(Debug, Clone, serde::Serialize)]
pub struct DiffReport {
    /// Every change, sorted most-severe-first then by location and code (deterministic).
    pub changes: Vec<Change>,
    /// The overall recommended bump: the maximum impact across `changes`, or `Patch` if empty.
    pub bump: Impact,
}

impl std::fmt::Display for Change {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{:>5} [{}] {}: {}",
            self.impact.as_str(),
            self.kind.code(),
            self.location,
            self.detail
        )
    }
}

impl std::fmt::Display for DiffReport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for change in &self.changes {
            writeln!(formatter, "{change}")?;
        }
        writeln!(formatter, "{}", self.summary())?;
        write!(formatter, "recommended bump: {}", self.bump.as_str())
    }
}

impl DiffReport {
    /// A one-line summary of the diff, e.g. `major: 3 breaking, 1 additive change(s)`.
    pub fn summary(&self) -> String {
        if self.changes.is_empty() {
            return "patch: no public API changes".to_owned();
        }
        let major = self
            .changes
            .iter()
            .filter(|change| change.impact == Impact::Major)
            .count();
        let minor = self
            .changes
            .iter()
            .filter(|change| change.impact == Impact::Minor)
            .count();
        format!(
            "{}: {major} breaking, {minor} additive change(s)",
            self.bump.as_str()
        )
    }
}

/// Build the consumer-visible [`Surface`] of the client generated from `api`, using `names` for the
/// generated identifiers a consumer actually sees.
pub(crate) fn build(api: &Api, names: &Names) -> Surface {
    let mut operations = BTreeMap::new();
    for operation in &api.operations {
        let key = format!("{} {}", method_label(&operation.method), operation.path.raw);
        let method_name = names
            .operations
            .get(&operation.id)
            .map(|ident| ident.as_str().to_owned())
            .unwrap_or_else(|| operation.id.0.clone());

        let builder = names.request_builders.get(&operation.id);
        let type_names = [
            ("request builder", builder.map(|request| &request.builder)),
            ("path struct", names.path_structs.get(&operation.id)),
            ("error type", names.error_types.get(&operation.id)),
            ("response enum", names.response_enums.get(&operation.id)),
        ]
        .into_iter()
        .filter_map(|(what, ident)| Some((what, ident?.as_str().to_owned())))
        .collect();

        let mut params = BTreeMap::new();
        for (index, param) in operation.params.iter().enumerate() {
            let named =
                param.location != ParamLoc::Path || names.path_structs.contains_key(&operation.id);
            params.insert(
                (param.name.clone(), param.location.as_str()),
                ParamSurface {
                    name: builder
                        .filter(|_| named)
                        .map(|request| request.params[index].as_str().to_owned()),
                    ty: canon_ty(param.ty, api, names),
                    required: param.required,
                },
            );
        }

        let request_body = operation
            .request_body
            .as_ref()
            .and_then(|body| body.ty.map(|ty| (body, ty)))
            .map(|(body, ty)| ParamSurface {
                name: None,
                ty: canon_ty(ty, api, names),
                required: body.required,
            });

        operations.insert(
            key,
            OpSurface {
                method_name,
                type_names,
                params,
                request_body,
                success: success_surface(&operation.responses.success(), api, names),
                error: error_surface(&operation.responses.error(), api, names),
            },
        );
    }

    let sent = api.request_types();
    let received = api.response_types();
    let mut types = BTreeMap::new();
    for (id, def) in api.types.iter() {
        let name = match names.types.get(&id) {
            Some(ident) => ident.as_str().to_owned(),
            None => continue,
        };
        let surface = match &def.kind {
            TypeKind::Struct(object) => {
                let mut fields = BTreeMap::new();
                for field in &object.fields {
                    let field_name = names
                        .fields
                        .get(&(id, field.name.wire.clone()))
                        .map(|ident| ident.as_str().to_owned())
                        .unwrap_or_else(|| field.name.wire.clone());
                    fields.insert(
                        field_name,
                        FieldSurface {
                            wire: field.name.wire.clone(),
                            ty: canon_ty(field.ty, api, names),
                            boxed: field.ty.boxed,
                            required: field.required,
                        },
                    );
                }
                if let Some(ident) = names.struct_overflow.get(&id) {
                    let item = match &object.additional {
                        AdditionalProps::Typed(item) => canon_ty(**item, api, names),
                        _ => "Value".to_owned(),
                    };
                    fields.insert(
                        ident.as_str().to_owned(),
                        FieldSurface {
                            wire: UNDECLARED_MEMBERS.to_owned(),
                            ty: format!("BTreeMap<String, {item}>"),
                            boxed: false,
                            required: false,
                        },
                    );
                }
                TypeSurface::Struct {
                    fields,
                    sent: sent.contains(&id),
                    received: received.contains(&id),
                }
            }
            // Only string enums generate a real `pub enum` whose variants are surface. Integer /
            // boolean enums lower to a scalar alias and carry no variant surface — skip them here;
            // they render as their scalar at every use site via `canon_ty`.
            TypeKind::Enum(enumeration) if enumeration.repr == ScalarRepr::String => {
                let variants: BTreeMap<String, String> = enumeration
                    .variants
                    .iter()
                    .map(scalar_value_label)
                    .map(|value| {
                        let ident = names.variants.get(&(id, value.clone()));
                        let ident = ident.map(|ident| ident.as_str().to_owned());
                        (value.clone(), ident.unwrap_or(value))
                    })
                    .collect();
                let open = variants.len() > 1 && received.contains(&id);
                TypeSurface::Enum { variants, open }
            }
            TypeKind::Union(union) => {
                let mut variants = BTreeMap::new();
                for variant in &union.variants {
                    let variant_name = names
                        .variants
                        .get(&(id, variant.name_hint.clone()))
                        .map(|ident| ident.as_str().to_owned())
                        .unwrap_or_else(|| variant.name_hint.clone());
                    variants.insert(variant_name, canon_ty(variant.ty, api, names));
                }
                TypeSurface::Union(variants)
            }
            _ => continue,
        };
        types.insert(name, surface);
    }

    Surface { operations, types }
}

/// Diff two surfaces into a classified, deterministically ordered [`DiffReport`].
pub(crate) fn diff(old: &Surface, new: &Surface) -> DiffReport {
    let mut changes = Vec::new();
    diff_operations(old, new, &mut changes);
    diff_types(old, new, &mut changes);

    // Deterministic order: most-severe first, then by location, then by machine code, then detail.
    changes.sort_by(|a, b| {
        (b.impact, &a.location, a.kind.code(), &a.detail).cmp(&(
            a.impact,
            &b.location,
            b.kind.code(),
            &b.detail,
        ))
    });

    let bump = changes
        .iter()
        .map(|change| change.impact)
        .max()
        .unwrap_or(Impact::Patch);
    DiffReport { changes, bump }
}

fn diff_operations(old: &Surface, new: &Surface, changes: &mut Vec<Change>) {
    for key in keys(&old.operations, &new.operations) {
        match (old.operations.get(key), new.operations.get(key)) {
            (None, Some(_)) => {
                changes.push(Change::new(
                    ChangeKind::OperationAdded,
                    key,
                    "new operation",
                ));
            }
            (Some(_), None) => {
                changes.push(Change::new(
                    ChangeKind::OperationRemoved,
                    key,
                    "operation removed",
                ));
            }
            (Some(old_op), Some(new_op)) => diff_operation(key, old_op, new_op, changes),
            (None, None) => unreachable!("key drawn from the union of both maps"),
        }
    }
}

fn diff_operation(key: &str, old: &OpSurface, new: &OpSurface, changes: &mut Vec<Change>) {
    if old.method_name != new.method_name {
        changes.push(Change::new(
            ChangeKind::MethodRenamed,
            key,
            format!(
                "method renamed `{}` -> `{}`",
                old.method_name, new.method_name
            ),
        ));
    } else {
        for (what, old_name) in &old.type_names {
            match new.type_names.get(what) {
                Some(new_name) if new_name != old_name => changes.push(Change::new(
                    ChangeKind::OperationTypeRenamed,
                    key,
                    format!("{what} renamed `{old_name}` -> `{new_name}`"),
                )),
                _ => {}
            }
        }
    }
    match (&old.request_body, &new.request_body) {
        (None, Some(body)) => changes.push(Change::new(
            if body.required {
                ChangeKind::RequestBodyAdded
            } else {
                ChangeKind::OptionalRequestBodyAdded
            },
            key,
            format!(
                "{} request body added: `{}`",
                requiredness(body.required),
                body.ty
            ),
        )),
        (Some(body), None) => changes.push(Change::new(
            ChangeKind::RequestBodyRemoved,
            key,
            format!("request body removed (was `{}`)", body.ty),
        )),
        (Some(old_body), Some(new_body)) => {
            if old_body.ty != new_body.ty {
                changes.push(Change::new(
                    ChangeKind::RequestBodyTypeChanged,
                    key,
                    format!("request body type `{}` -> `{}`", old_body.ty, new_body.ty),
                ));
            }
            if old_body.required != new_body.required {
                changes.push(Change::new(
                    if new_body.required {
                        ChangeKind::RequestBodyMadeRequired
                    } else {
                        ChangeKind::RequestBodyMadeOptional
                    },
                    key,
                    format!("request body now {}", requiredness(new_body.required)),
                ));
            }
        }
        (None, None) => {}
    }
    for (old, new, what, changed, added) in [
        (
            &old.success,
            &new.success,
            "success",
            ChangeKind::SuccessTypeChanged,
            ChangeKind::SuccessStatusAdded,
        ),
        (
            &old.error,
            &new.error,
            "error",
            ChangeKind::ErrorTypeChanged,
            ChangeKind::ErrorStatusAdded,
        ),
    ] {
        match old.added_statuses(new) {
            Some(statuses) => changes.extend(statuses.into_iter().map(|(status, ty)| {
                Change::new(
                    added,
                    key,
                    format!("{what} status added: {status} (`{ty}`)"),
                )
            })),
            None if old != new => changes.push(Change::new(
                changed,
                key,
                format!("{what} type `{old}` -> `{new}`"),
            )),
            None => {}
        }
    }
    for param in keys(&old.params, &new.params) {
        let location = format!("{key} param `{}`", param.0);
        match (old.params.get(param), new.params.get(param)) {
            (None, Some(param)) => {
                let kind = if param.required {
                    ChangeKind::RequiredParamAdded
                } else {
                    ChangeKind::OptionalParamAdded
                };
                changes.push(Change::new(
                    kind,
                    location,
                    format!(
                        "{} parameter added: `{}`",
                        requiredness(param.required),
                        param.ty
                    ),
                ));
            }
            (Some(param), None) => changes.push(Change::new(
                ChangeKind::ParamRemoved,
                location,
                format!("parameter removed (was `{}`)", param.ty),
            )),
            (Some(old_param), Some(new_param)) => {
                if let (Some(old_name), Some(new_name)) = (&old_param.name, &new_param.name) {
                    if old_name != new_name {
                        changes.push(Change::new(
                            ChangeKind::ParamRenamed,
                            location.clone(),
                            format!("parameter now set by `{new_name}` (was `{old_name}`)"),
                        ));
                    }
                }
                if old_param.ty != new_param.ty {
                    changes.push(Change::new(
                        ChangeKind::ParamTypeChanged,
                        location.clone(),
                        format!("parameter type `{}` -> `{}`", old_param.ty, new_param.ty),
                    ));
                }
                if old_param.required != new_param.required {
                    changes.push(Change::new(
                        if new_param.required {
                            ChangeKind::ParamMadeRequired
                        } else {
                            ChangeKind::ParamMadeOptional
                        },
                        location,
                        format!("parameter now {}", requiredness(new_param.required)),
                    ));
                }
            }
            (None, None) => unreachable!("key drawn from the union of both maps"),
        }
    }
}

fn diff_types(old: &Surface, new: &Surface, changes: &mut Vec<Change>) {
    for name in keys(&old.types, &new.types) {
        match (old.types.get(name), new.types.get(name)) {
            (None, Some(_)) => {
                changes.push(Change::new(ChangeKind::TypeAdded, name, "new public type"));
            }
            (Some(_), None) => {
                changes.push(Change::new(
                    ChangeKind::TypeRemoved,
                    name,
                    "public type removed",
                ));
            }
            (Some(old_ty), Some(new_ty)) => diff_type(name, old_ty, new_ty, changes),
            (None, None) => unreachable!("key drawn from the union of both maps"),
        }
    }
}

fn diff_type(name: &str, old: &TypeSurface, new: &TypeSurface, changes: &mut Vec<Change>) {
    match (old, new) {
        (
            TypeSurface::Struct {
                fields: old_fields,
                sent: old_sent,
                received: old_received,
            },
            TypeSurface::Struct {
                fields: new_fields,
                sent,
                received,
            },
        ) => {
            // A model that requests start to carry has no caller that builds it yet.
            let sent = *old_sent && *sent;
            let received = *old_received || *received;
            diff_struct(name, old_fields, new_fields, sent, received, changes);
        }
        (
            TypeSurface::Enum {
                variants: old_variants,
                open: old_open,
            },
            TypeSurface::Enum {
                variants: new_variants,
                open,
            },
        ) => {
            let open = *old_open && *open;
            diff_variant_set(name, old_variants, new_variants, open, changes);
        }
        (TypeSurface::Union(old_variants), TypeSurface::Union(new_variants)) => {
            diff_union(name, old_variants, new_variants, changes);
        }
        (old_ty, new_ty) => changes.push(Change::new(
            ChangeKind::TypeKindChanged,
            name,
            format!(
                "type kind `{}` -> `{}`",
                old_ty.kind_label(),
                new_ty.kind_label()
            ),
        )),
    }
}

fn diff_struct(
    name: &str,
    old: &BTreeMap<String, FieldSurface>,
    new: &BTreeMap<String, FieldSurface>,
    sent: bool,
    received: bool,
    changes: &mut Vec<Change>,
) {
    for field in keys(old, new) {
        let location = format!("{name}.{field}");
        match (old.get(field), new.get(field)) {
            (None, Some(field_surface)) => {
                let kind = if field_surface.required && sent {
                    ChangeKind::RequiredFieldAdded
                } else {
                    ChangeKind::FieldAdded
                };
                changes.push(Change::new(
                    kind,
                    location,
                    format!(
                        "{} field added: `{}`",
                        requiredness(field_surface.required),
                        field_surface.ty
                    ),
                ));
            }
            (Some(field_surface), None) => changes.push(Change::new(
                ChangeKind::FieldRemoved,
                location,
                format!("field removed (was `{}`)", field_surface.ty),
            )),
            (Some(old_field), Some(new_field)) => {
                if old_field.wire != new_field.wire {
                    changes.push(Change::new(
                        ChangeKind::FieldPropertyChanged,
                        location.clone(),
                        format!(
                            "field now carries `{}` (was `{}`)",
                            new_field.wire, old_field.wire
                        ),
                    ));
                }
                if received && old_field.boxed != new_field.boxed {
                    let boxed = if new_field.boxed { "now" } else { "no longer" };
                    changes.push(Change::new(
                        ChangeKind::FieldTypeChanged,
                        location.clone(),
                        format!("field value is {boxed} in a `Box`"),
                    ));
                }
                if old_field.ty != new_field.ty {
                    changes.push(Change::new(
                        ChangeKind::FieldTypeChanged,
                        location.clone(),
                        format!("field type `{}` -> `{}`", old_field.ty, new_field.ty),
                    ));
                }
                if old_field.required != new_field.required {
                    changes.push(Change::new(
                        if new_field.required || received {
                            ChangeKind::FieldRequirednessChanged
                        } else {
                            ChangeKind::FieldMadeOptional
                        },
                        location,
                        format!("field now {}", requiredness(new_field.required)),
                    ));
                }
            }
            (None, None) => unreachable!("key drawn from the union of both maps"),
        }
    }
}

fn diff_variant_set(
    name: &str,
    old: &BTreeMap<String, String>,
    new: &BTreeMap<String, String>,
    open: bool,
    changes: &mut Vec<Change>,
) {
    for variant in keys(old, new) {
        match (old.get(variant), new.get(variant)) {
            (None, Some(ident)) => {
                changes.push(Change::new(
                    ChangeKind::VariantAdded,
                    name,
                    format!("variant added: `{variant}`"),
                ));
                if open && ident == "Unknown" {
                    changes.push(Change::new(
                        ChangeKind::VariantRenamed,
                        name,
                        format!("`Unknown` now stands for `{variant}` (was any unlisted value)"),
                    ));
                }
            }
            (Some(_), None) => changes.push(Change::new(
                ChangeKind::VariantRemoved,
                name,
                format!("variant removed: `{variant}`"),
            )),
            (Some(old_ident), Some(new_ident)) if old_ident != new_ident => {
                changes.push(Change::new(
                    ChangeKind::VariantRenamed,
                    name,
                    format!("variant for `{variant}` renamed `{old_ident}` -> `{new_ident}`"),
                ));
            }
            _ => {}
        }
    }
}

fn diff_union(
    name: &str,
    old: &BTreeMap<String, String>,
    new: &BTreeMap<String, String>,
    changes: &mut Vec<Change>,
) {
    for variant in keys(old, new) {
        match (old.get(variant), new.get(variant)) {
            (None, Some(ty)) => changes.push(Change::new(
                ChangeKind::VariantAdded,
                name,
                format!("variant added: `{variant}` (`{ty}`)"),
            )),
            (Some(ty), None) => changes.push(Change::new(
                ChangeKind::VariantRemoved,
                name,
                format!("variant removed: `{variant}` (was `{ty}`)"),
            )),
            (Some(old_ty), Some(new_ty)) if old_ty != new_ty => changes.push(Change::new(
                ChangeKind::VariantTypeChanged,
                name,
                format!("variant `{variant}` type `{old_ty}` -> `{new_ty}`"),
            )),
            _ => {}
        }
    }
}

fn requiredness(required: bool) -> &'static str {
    if required {
        "required"
    } else {
        "optional"
    }
}

/// The sorted union of two maps' keys — the deterministic traversal spine of every diff.
fn keys<'a, K: Ord, V>(
    old: &'a BTreeMap<K, V>,
    new: &'a BTreeMap<K, V>,
) -> impl Iterator<Item = &'a K> {
    old.keys()
        .chain(new.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
}

/// Render a [`Ty`] to its stable structural string (see the module docs). Nominal types render by
/// their generated name, so recursion always terminates at a nominal boundary or a primitive.
fn canon_ty(ty: Ty, api: &Api, names: &Names) -> String {
    let base = match api.types.get(ty.id).map(|def| &def.kind) {
        // Inline types have no name; they render as the Rust type they are spelled as.
        Some(TypeKind::Enum(_)) if names.consts.contains_key(&ty.id) => "String".to_owned(),
        Some(TypeKind::Struct(object)) if names.inline.contains_key(&ty.id) => {
            match &object.additional {
                AdditionalProps::Typed(value) => {
                    format!("BTreeMap<String, {}>", canon_ty(**value, api, names))
                }
                _ => nominal_name(ty, names),
            }
        }
        Some(TypeKind::Primitive(prim)) => prim_label(*prim).to_owned(),
        Some(TypeKind::Struct(_) | TypeKind::Union(_)) => nominal_name(ty, names),
        Some(TypeKind::Enum(enumeration)) => match enumeration.repr {
            // A string enum is a real nominal `pub enum`; int/bool enums are scalar aliases.
            ScalarRepr::String => nominal_name(ty, names),
            ScalarRepr::Int => "i64".to_owned(),
            ScalarRepr::Bool => "bool".to_owned(),
        },
        Some(TypeKind::Array(inner)) => format!("Vec<{}>", canon_ty(**inner, api, names)),
        Some(TypeKind::Tuple(items)) => {
            let rendered: Vec<String> = items
                .iter()
                .map(|item| {
                    let ty = canon_ty(*item, api, names);
                    if item.boxed {
                        format!("Box<{ty}>")
                    } else {
                        ty
                    }
                })
                .collect();
            format!("({})", rendered.join(", "))
        }
        Some(TypeKind::Bytes) => "Bytes".to_owned(),
        Some(TypeKind::Null) => "()".to_owned(),
        Some(TypeKind::Never) => nominal_name(ty, names),
        Some(TypeKind::Any) | None => "Value".to_owned(),
    };
    if ty.nullable {
        format!("Option<{base}>")
    } else {
        base
    }
}

/// The generated type name for a nominal reference, falling back to a structural placeholder if the
/// id somehow lacks an allocated name (never expected post-allocation).
fn nominal_name(ty: Ty, names: &Names) -> String {
    names
        .types
        .get(&ty.id)
        .map(|ident| ident.as_str().to_owned())
        .unwrap_or_else(|| "Unknown".to_owned())
}

fn success_surface(shape: &SuccessShape, api: &Api, names: &Names) -> ResultSurface {
    match shape {
        SuccessShape::Unit => ResultSurface::Single("()".to_owned()),
        SuccessShape::Plain(ty) => ResultSurface::Single(canon_ty(*ty, api, names)),
        SuccessShape::Enum(entries) => by_status(entries, api, names),
    }
}

fn error_surface(shape: &ErrorShape, api: &Api, names: &Names) -> ResultSurface {
    match shape {
        ErrorShape::None => ResultSurface::Single("None".to_owned()),
        ErrorShape::Single(ty) => ResultSurface::Single(canon_ty(*ty, api, names)),
        ErrorShape::Enum(entries) => by_status(entries, api, names),
    }
}

fn by_status(entries: &[(StatusSpec, Option<Ty>)], api: &Api, names: &Names) -> ResultSurface {
    ResultSurface::ByStatus(
        entries
            .iter()
            .map(|(status, body)| {
                let ty = body.map_or_else(|| "()".to_owned(), |ty| canon_ty(ty, api, names));
                (status_label(*status), ty)
            })
            .collect(),
    )
}

fn status_label(status: StatusSpec) -> String {
    match status {
        StatusSpec::Exact(code) => code.to_string(),
        StatusSpec::Range(0) => "default".to_owned(),
        StatusSpec::Range(prefix) => format!("{prefix}XX"),
    }
}

fn scalar_value_label(value: &ScalarValue) -> String {
    match value {
        ScalarValue::Bool(value) => value.to_string(),
        ScalarValue::Int(value) => value.to_string(),
        ScalarValue::String(value) => value.clone(),
    }
}

fn prim_label(prim: Prim) -> &'static str {
    match prim {
        Prim::Bool => "bool",
        Prim::String => "String",
        Prim::I32 => "i32",
        Prim::I64 => "i64",
        Prim::F64 => "f64",
        Prim::Uuid => "Uuid",
        Prim::DateTime => "DateTime",
        Prim::Date => "Date",
    }
}

fn method_label(method: &crate::ir::Method) -> String {
    method.as_str().to_uppercase()
}
