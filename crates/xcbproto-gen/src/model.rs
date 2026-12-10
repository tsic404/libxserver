//! Schema model for the locked xcb-proto release. Loading is recursive so
//! `<import>` always resolves inside the locked release, never the network.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{GenError, GenResult};
use crate::xml::{self, Element};

#[derive(Debug, Clone)]
pub enum TypeDef {
    Alias(String),
    Struct { fields: Vec<Node>, line: usize },
    Xid,
    XidUnion(Vec<String>),
    Unsupported(String),
}

#[derive(Debug, Clone)]
pub struct EnumItem {
    pub name: String,
    pub value: u32,
    pub bit: bool,
}

#[derive(Debug, Clone)]
pub struct EnumDef {
    pub name: String,
    pub items: Vec<EnumItem>,
}

#[derive(Debug, Clone)]
pub struct ErrorDef {
    pub name: String,
    pub number: u8,
}

#[derive(Debug, Clone)]
pub struct RequestDef {
    pub name: String,
    pub opcode: u8,
    pub fields: Vec<Node>,
    pub reply: Option<Vec<Node>>,
    pub line: usize,
}

#[derive(Debug, Clone)]
pub struct FieldDef {
    pub name: String,
    pub ty: String,
    pub mask: Option<String>,
    pub line: usize,
}

#[derive(Debug, Clone)]
pub struct CaseDef {
    pub enum_name: String,
    pub item_name: String,
    pub field: FieldDef,
    pub line: usize,
}

#[derive(Debug, Clone)]
pub enum Node {
    Field(FieldDef),
    Pad(usize),
    AlignPad {
        align: usize,
        line: usize,
    },
    List {
        ty: String,
        name: String,
        len_field: Option<String>,
        line: usize,
    },
    Switch {
        name: String,
        ref_field: String,
        cases: Vec<CaseDef>,
        line: usize,
    },
    Unsupported {
        tag: String,
        name: Option<String>,
        line: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BaseType {
    pub size: usize,
    pub signed: bool,
    pub float: bool,
}

fn primitive(ty: &str) -> Option<BaseType> {
    let base = match ty {
        // `void` lists are opaque bytes; upstream uses them where the byte
        // count is computed from other fields (for example `ChangeProperty`).
        "CARD8" | "BYTE" | "BOOL" | "char" | "void" => BaseType {
            size: 1,
            signed: false,
            float: false,
        },
        "INT8" => BaseType {
            size: 1,
            signed: true,
            float: false,
        },
        "CARD16" => BaseType {
            size: 2,
            signed: false,
            float: false,
        },
        "INT16" => BaseType {
            size: 2,
            signed: true,
            float: false,
        },
        "CARD32" => BaseType {
            size: 4,
            signed: false,
            float: false,
        },
        "CARD64" => BaseType {
            size: 8,
            signed: false,
            float: false,
        },
        "INT64" => BaseType {
            size: 8,
            signed: true,
            float: false,
        },
        "INT32" => BaseType {
            size: 4,
            signed: true,
            float: false,
        },
        "float" => BaseType {
            size: 4,
            signed: true,
            float: true,
        },
        "double" => BaseType {
            size: 8,
            signed: true,
            float: true,
        },
        _ => return None,
    };
    Some(base)
}

#[derive(Debug, Default)]
pub struct Schema {
    pub file: String,
    /// Root-document key aliases when a local name had to be scoped around an
    /// imported definition of the same name.
    pub enum_aliases: BTreeMap<String, String>,
    pub type_aliases: BTreeMap<String, String>,
    /// Types this root document declared itself, as opposed to imports.
    pub root_types: BTreeSet<String>,
    pub types: BTreeMap<String, TypeDef>,
    pub enums: BTreeMap<String, EnumDef>,
    pub errors: BTreeMap<String, ErrorDef>,
    pub requests: BTreeMap<String, RequestDef>,
    pub extension_xname: Option<String>,
    pub extension_name: Option<String>,
    pub major_version: u16,
    pub minor_version: u16,
}

impl Schema {
    pub fn base_type(&self, ty: &str) -> Option<BaseType> {
        if let Some(base) = primitive(ty) {
            return Some(base);
        }
        match self.types.get(ty)? {
            TypeDef::Alias(old) => self.base_type(old),
            TypeDef::Xid | TypeDef::XidUnion(_) => Some(BaseType {
                size: 4,
                signed: false,
                float: false,
            }),
            TypeDef::Struct { .. } | TypeDef::Unsupported(_) => None,
        }
    }

    pub fn fixed_size(&self, ty: &str) -> Result<usize, String> {
        self.fixed_size_inner(ty, &mut Vec::new())
    }

    fn fixed_size_inner(&self, ty: &str, stack: &mut Vec<String>) -> Result<usize, String> {
        if let Some(base) = primitive(ty) {
            return Ok(base.size);
        }
        if stack.iter().any(|seen| seen == ty) {
            return Err(format!("recursive type `{ty}` is unsupported"));
        }
        let Some(definition) = self.types.get(ty) else {
            if self.enums.contains_key(ty) {
                return Err(format!("enum `{ty}` cannot be used as a field type"));
            }
            return Err(format!("unresolved type `{ty}`"));
        };
        match definition {
            TypeDef::Alias(old) => self.fixed_size_inner(old, stack),
            TypeDef::Xid | TypeDef::XidUnion(_) => Ok(4),
            TypeDef::Unsupported(kind) => Err(format!("type `{ty}` is unsupported ({kind})")),
            TypeDef::Struct { fields, .. } => {
                stack.push(ty.to_owned());
                let mut total = 0usize;
                for node in fields {
                    match node {
                        Node::Field(field) => {
                            total += self
                                .fixed_size_inner(&field.ty, stack)
                                .map_err(|message| format!("field `{}`: {message}", field.name))?;
                        }
                        Node::Pad(bytes) => total += bytes,
                        Node::AlignPad { line, .. } => {
                            return Err(format!(
                                "aligned pad at line {line} in a struct is unsupported"
                            ))
                        }
                        Node::List { name, .. } => {
                            return Err(format!(
                                "variably sized struct field `{name}` is unsupported"
                            ))
                        }
                        Node::Switch { name, .. } => {
                            return Err(format!("switch `{name}` inside a struct is unsupported"))
                        }
                        Node::Unsupported { tag, .. } => {
                            return Err(format!("unsupported element <{tag}> in a struct"))
                        }
                    }
                }
                stack.pop();
                Ok(total)
            }
        }
    }

    pub fn struct_fields(&self, ty: &str) -> Option<&[Node]> {
        match self.types.get(ty)? {
            TypeDef::Struct { fields, .. } => Some(fields),
            _ => None,
        }
    }

    pub fn enum_items(&self, name: &str) -> Option<&[EnumItem]> {
        self.enums
            .get(name)
            .map(|definition| definition.items.as_slice())
    }
}

pub fn load(path: &Path, import_root: &Path) -> GenResult<Schema> {
    let mut schema = Schema::default();
    let mut visiting = Vec::new();
    // Imported documents contribute types, enums and errors only.  Extension
    // XML may reuse a core request name in its own minor-opcode namespace
    // (RENDER renames CreateCursor), so imported requests are not merged.
    load_into(path, import_root, &mut schema, &mut visiting, true)?;
    apply_enum_aliases(&mut schema);
    Ok(schema)
}

fn load_into(
    path: &Path,
    import_root: &Path,
    schema: &mut Schema,
    visiting: &mut Vec<PathBuf>,
    is_root: bool,
) -> GenResult<()> {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if visiting.contains(&canonical) {
        return Err(GenError::new(
            &display(path),
            0,
            "import",
            "import cycle detected",
        ));
    }
    visiting.push(canonical);
    let source = fs::read_to_string(path).map_err(|error| {
        GenError::new(
            &display(path),
            0,
            "xcb",
            format!("cannot read XML input: {error}"),
        )
    })?;
    let root = xml::parse(&source)
        .map_err(|error| GenError::new(&display(path), error.line, "xml", error.message))?;
    if root.name != "xcb" {
        return Err(GenError::new(
            &display(path),
            root.line,
            &root.name,
            "expected an <xcb> root",
        ));
    }
    if is_root {
        schema.file = display(path);
        if let Some(xname) = root.attr("extension-xname") {
            schema.extension_xname = Some(xname.to_owned());
        }
        if let Some(name) = root.attr("extension-name") {
            schema.extension_name = Some(name.to_owned());
        }
        if let Some(version) = parse_attr(&root, "major-version", &display(path))? {
            schema.major_version = version;
        }
        if let Some(version) = parse_attr(&root, "minor-version", &display(path))? {
            schema.minor_version = version;
        }
    }

    let root_scope = schema
        .extension_name
        .clone()
        .or_else(|| schema.extension_xname.clone())
        .map(|name| name.replace(' ', ""));
    for child in &root.children {
        let file = display(path);
        match child.name.as_str() {
            "import" => {
                let module = child.text.trim();
                if module.is_empty() {
                    return Err(GenError::new(
                        &file,
                        child.line,
                        "import",
                        "empty import name",
                    ));
                }
                let import_path = import_root.join(format!("{module}.xml"));
                if !import_path.is_file() {
                    return Err(GenError::new(
                        &file,
                        child.line,
                        "import",
                        format!(
                            "unresolved import `{module}` under {}",
                            import_root.display()
                        ),
                    ));
                }
                load_into(&import_path, import_root, schema, visiting, false)?;
            }
            "struct" => {
                let name = required_attr(child, "name", &file)?;
                let fields = parse_nodes(child, &file, "struct")?;
                insert_type(
                    schema,
                    &file,
                    child,
                    name,
                    TypeDef::Struct {
                        fields,
                        line: child.line,
                    },
                    if is_root { root_scope.as_deref() } else { None },
                )?;
                if is_root {
                    schema.root_types.insert(name.to_owned());
                }
            }
            "xidtype" => {
                let name = required_attr(child, "name", &file)?;
                insert_type(
                    schema,
                    &file,
                    child,
                    name,
                    TypeDef::Xid,
                    if is_root { root_scope.as_deref() } else { None },
                )?;
                if is_root {
                    schema.root_types.insert(name.to_owned());
                }
            }
            "xidunion" => {
                let name = required_attr(child, "name", &file)?;
                let members = child
                    .children_named("type")
                    .map(|member| member.text.trim().to_owned())
                    .collect::<Vec<_>>();
                if members.is_empty() {
                    return Err(GenError::new(&file, child.line, "xidunion", "empty union"));
                }
                insert_type(
                    schema,
                    &file,
                    child,
                    name,
                    TypeDef::XidUnion(members),
                    if is_root { root_scope.as_deref() } else { None },
                )?;
                if is_root {
                    schema.root_types.insert(name.to_owned());
                }
            }
            "typedef" => {
                let name = required_attr(child, "newname", &file)?;
                let old = required_attr(child, "oldname", &file)?;
                insert_type(
                    schema,
                    &file,
                    child,
                    name,
                    TypeDef::Alias(old.to_owned()),
                    if is_root { root_scope.as_deref() } else { None },
                )?;
                if is_root {
                    schema.root_types.insert(name.to_owned());
                }
            }
            "enum" => {
                let name = required_attr(child, "name", &file)?;
                let mut items = Vec::new();
                let mut item_names = BTreeSet::new();
                for item in child.children_named("item") {
                    let item_name = required_attr(item, "name", &file)?;
                    let bit = item.child("bit");
                    let value = item.child("value");
                    let (value, is_bit) = match (bit, value) {
                        (Some(bit), None) => (parse_text_u32(bit, &file)?, true),
                        (None, Some(value)) => (parse_text_u32(value, &file)?, false),
                        _ => {
                            return Err(GenError::new(
                                &file,
                                item.line,
                                "item",
                                format!("item `{item_name}` needs exactly one of <bit> or <value>"),
                            ))
                        }
                    };
                    if !item_names.insert(item_name.to_owned()) {
                        return Err(GenError::new(
                            &file,
                            item.line,
                            "item",
                            format!("duplicate enum item `{item_name}` in `{name}`"),
                        ));
                    }
                    if is_bit && value >= 32 {
                        return Err(GenError::new(
                            &file,
                            item.line,
                            "bit",
                            format!("bit {value} does not fit a 32-bit mask"),
                        ));
                    }
                    items.push(EnumItem {
                        name: item_name.to_owned(),
                        value,
                        bit: is_bit,
                    });
                }
                if items.is_empty() {
                    return Err(GenError::new(
                        &file,
                        child.line,
                        "enum",
                        "enum has no items",
                    ));
                }
                let scope = if is_root { root_scope.as_deref() } else { None };
                insert_enum(schema, &file, child, name, items, scope)?;
            }
            "error" | "errorcopy" => {
                let name = required_attr(child, "name", &file)?;
                let number = parse_attr::<u8>(child, "number", &file)?.ok_or_else(|| {
                    GenError::new(
                        &file,
                        child.line,
                        &child.name,
                        format!("error `{name}` has no number"),
                    )
                })?;
                insert_error(schema, &file, child, name, number)?;
            }
            "request" if is_root => {
                let name = required_attr(child, "name", &file)?;
                let opcode = parse_attr::<u8>(child, "opcode", &file)?.ok_or_else(|| {
                    GenError::new(
                        &file,
                        child.line,
                        "request",
                        format!("request `{name}` has no opcode"),
                    )
                })?;
                if schema.requests.contains_key(name) {
                    return Err(GenError::new(
                        &file,
                        child.line,
                        "request",
                        format!("conflicting request `{name}`"),
                    ));
                }
                let fields = parse_nodes(child, &file, "request")?;
                let reply = child
                    .child("reply")
                    .map(|reply| parse_nodes(reply, &file, "reply"))
                    .transpose()?;
                schema.requests.insert(
                    name.to_owned(),
                    RequestDef {
                        name: name.to_owned(),
                        opcode,
                        fields,
                        reply,
                        line: child.line,
                    },
                );
            }
            "request" => {}
            "union" => {
                let name = required_attr(child, "name", &file)?;
                insert_type(
                    schema,
                    &file,
                    child,
                    name,
                    TypeDef::Unsupported("union".to_owned()),
                    if is_root { root_scope.as_deref() } else { None },
                )?;
            }
            // Declares fixed-size payloads for SendExtensionEvent; the
            // selected codecs never spell that request.
            "doc" | "event" | "eventcopy" | "eventstruct" => {}
            other => {
                return Err(GenError::new(
                    &file,
                    child.line,
                    other,
                    "unsupported top-level definition",
                ))
            }
        }
    }
    visiting.pop();
    Ok(())
}

/// Insert one type, accepting an identical redeclaration.
///
/// A standard extension imports shared bases (`xproto`, `render`, `shape`)
/// directly and through another import, so one upstream definition can be
/// visited more than once. An identical definition is still one definition; a
/// name that resolves differently stays a hard conflict.
fn insert_type(
    schema: &mut Schema,
    file: &str,
    element: &Element,
    name: &str,
    definition: TypeDef,
    scope: Option<&str>,
) -> GenResult<()> {
    let mut key = name.to_owned();
    if let Some(existing) = schema.types.get(name) {
        if types_equivalent(existing, &definition) {
            return Ok(());
        }
        let Some(scope) = scope else {
            return Err(GenError::new(
                file,
                element.line,
                &element.name,
                format!("conflicting definition `{name}`"),
            ));
        };
        key = format!("{scope}{name}");
    }
    if schema.enums.contains_key(name) || schema.errors.contains_key(name) {
        let Some(scope) = scope else {
            return Err(GenError::new(
                file,
                element.line,
                &element.name,
                format!("conflicting definition `{name}`"),
            ));
        };
        // `Present.Notify` is a struct while `randr.Notify` is an enum; the
        // extension's own definition is scoped and its references follow it.
        key = format!("{scope}{name}");
    }
    if key != name {
        schema.type_aliases.insert(name.to_owned(), key.clone());
    }
    if let Some(existing) = schema.types.get(&key) {
        if types_equivalent(existing, &definition) {
            return Ok(());
        }
        return Err(GenError::new(
            file,
            element.line,
            &element.name,
            format!("conflicting definition `{key}`"),
        ));
    }
    schema.types.insert(key, definition);
    Ok(())
}

fn insert_enum(
    schema: &mut Schema,
    file: &str,
    element: &Element,
    name: &str,
    items: Vec<EnumItem>,
    scope: Option<&str>,
) -> GenResult<()> {
    let identical = |existing: &EnumDef| {
        existing.items.len() == items.len()
            && existing.items.iter().zip(&items).all(|(left, right)| {
                left.name == right.name && left.value == right.value && left.bit == right.bit
            })
    };
    let mut key = name.to_owned();
    if let Some(existing) = schema.enums.get(name) {
        if identical(existing) {
            return Ok(());
        }
        // Extension documents may reuse an imported enum name with a
        // different meaning (`Present` vs core `EventMask`). Scope the
        // extension's own definition and point its references at it.
        let Some(scope) = scope else {
            return Err(GenError::new(
                file,
                element.line,
                "enum",
                format!("conflicting definition `{name}`"),
            ));
        };
        key = format!("{scope}_{name}");
        if let Some(scoped) = schema.enums.get(&key) {
            if identical(scoped) {
                schema.enum_aliases.insert(name.to_owned(), key);
                return Ok(());
            }
            return Err(GenError::new(
                file,
                element.line,
                "enum",
                format!("conflicting definition `{key}`"),
            ));
        }
        schema.enum_aliases.insert(name.to_owned(), key.clone());
    }
    if schema.types.contains_key(&key) {
        return Err(GenError::new(
            file,
            element.line,
            "enum",
            format!("conflicting definition `{key}`"),
        ));
    }
    schema
        .enums
        .insert(key.clone(), EnumDef { name: key, items });
    Ok(())
}

fn insert_error(
    schema: &mut Schema,
    file: &str,
    element: &Element,
    name: &str,
    number: u8,
) -> GenResult<()> {
    if let Some(existing) = schema.errors.get(name) {
        if existing.number == number {
            return Ok(());
        }
        return Err(GenError::new(
            file,
            element.line,
            &element.name,
            format!("conflicting error `{name}`"),
        ));
    }
    // Error names may repeat enum names upstream (`Window` is both), so only
    // the error namespace decides a conflict.
    schema.errors.insert(
        name.to_owned(),
        ErrorDef {
            name: name.to_owned(),
            number,
        },
    );
    Ok(())
}

/// Rewrite the root document's references to enums that were scoped around
/// an imported name collision. Imported structs keep the imported meaning.
fn apply_enum_aliases(schema: &mut Schema) {
    if schema.enum_aliases.is_empty() && schema.type_aliases.is_empty() {
        return;
    }
    for request in schema.requests.values_mut() {
        rewrite_nodes(
            &mut request.fields,
            &schema.enum_aliases,
            &schema.type_aliases,
        );
        if let Some(reply) = request.reply.as_mut() {
            rewrite_nodes(reply, &schema.enum_aliases, &schema.type_aliases);
        }
    }
    let root_types = schema.root_types.clone();
    for name in root_types {
        let key = schema.type_aliases.get(&name).cloned().unwrap_or(name);
        if let Some(TypeDef::Struct { fields, .. }) = schema.types.get_mut(&key) {
            rewrite_nodes(fields, &schema.enum_aliases, &schema.type_aliases);
        }
    }
}

fn rewrite_nodes(
    nodes: &mut [Node],
    enum_aliases: &BTreeMap<String, String>,
    type_aliases: &BTreeMap<String, String>,
) {
    for node in nodes {
        match node {
            Node::Field(field) => {
                if let Some(scoped) = type_aliases.get(&field.ty) {
                    field.ty = scoped.clone();
                }
                if let Some(mask) = field.mask.as_mut() {
                    if let Some(scoped) = enum_aliases.get(mask) {
                        *mask = scoped.clone();
                    }
                }
            }
            Node::List { ty, .. } => {
                if let Some(scoped) = type_aliases.get(ty) {
                    *ty = scoped.clone();
                }
            }
            Node::Switch { cases, .. } => {
                for case in cases {
                    if let Some(scoped) = type_aliases.get(&case.field.ty) {
                        case.field.ty = scoped.clone();
                    }
                    if let Some(scoped) = enum_aliases.get(&case.enum_name) {
                        case.enum_name = scoped.clone();
                    }
                }
            }
            _ => {}
        }
    }
}

/// Structural equivalence that ignores source line numbers.
pub fn types_equivalent(left: &TypeDef, right: &TypeDef) -> bool {
    match (left, right) {
        (TypeDef::Alias(left), TypeDef::Alias(right)) => left == right,
        (
            TypeDef::Struct {
                fields: left_fields,
                ..
            },
            TypeDef::Struct {
                fields: right_fields,
                ..
            },
        ) => nodes_equivalent(left_fields, right_fields),
        (TypeDef::Xid, TypeDef::Xid) => true,
        (TypeDef::XidUnion(left), TypeDef::XidUnion(right)) => left == right,
        (TypeDef::Unsupported(left), TypeDef::Unsupported(right)) => left == right,
        _ => false,
    }
}

fn nodes_equivalent(left: &[Node], right: &[Node]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(left, right)| node_equivalent(left, right))
}

fn fields_equivalent(left: &FieldDef, right: &FieldDef) -> bool {
    left.name == right.name && left.ty == right.ty && left.mask == right.mask
}

fn node_equivalent(left: &Node, right: &Node) -> bool {
    match (left, right) {
        (Node::Field(left), Node::Field(right)) => fields_equivalent(left, right),
        (Node::Pad(left), Node::Pad(right)) => left == right,
        (Node::AlignPad { align: left, .. }, Node::AlignPad { align: right, .. }) => left == right,
        (
            Node::List {
                ty: left_ty,
                name: left_name,
                len_field: left_len,
                ..
            },
            Node::List {
                ty: right_ty,
                name: right_name,
                len_field: right_len,
                ..
            },
        ) => left_ty == right_ty && left_name == right_name && left_len == right_len,
        (
            Node::Switch {
                name: left_name,
                ref_field: left_ref,
                cases: left_cases,
                ..
            },
            Node::Switch {
                name: right_name,
                ref_field: right_ref,
                cases: right_cases,
                ..
            },
        ) => {
            left_name == right_name
                && left_ref == right_ref
                && left_cases.len() == right_cases.len()
                && left_cases.iter().zip(right_cases).all(|(left, right)| {
                    left.enum_name == right.enum_name
                        && left.item_name == right.item_name
                        && fields_equivalent(&left.field, &right.field)
                })
        }
        (
            Node::Unsupported {
                tag: left_tag,
                name: left_name,
                ..
            },
            Node::Unsupported {
                tag: right_tag,
                name: right_name,
                ..
            },
        ) => left_tag == right_tag && left_name == right_name,
        _ => false,
    }
}

fn parse_nodes(element: &Element, file: &str, context: &str) -> GenResult<Vec<Node>> {
    let mut nodes = Vec::new();
    for child in &element.children {
        match child.name.as_str() {
            // `required_start_align` declares a constraint on the message
            // start, not extra wire bytes: the selected requests place their
            // 64-bit fields at naturally aligned offsets without a pad.
            "required_start_align" => {}
            "field" => nodes.push(Node::Field(field_from(child, file)?)),
            "pad" => {
                let Some(bytes) = parse_attr::<usize>(child, "bytes", file)? else {
                    if let Some(align) = parse_attr::<usize>(child, "align", file)? {
                        nodes.push(Node::AlignPad {
                            align,
                            line: child.line,
                        });
                        continue;
                    }
                    return Err(GenError::new(
                        file,
                        child.line,
                        "pad",
                        "pad has no byte count or alignment",
                    ));
                };
                if bytes == 0 {
                    return Err(GenError::new(file, child.line, "pad", "zero-length pad"));
                }
                nodes.push(Node::Pad(bytes));
            }
            "list" => {
                let ty = required_attr(child, "type", file)?.to_owned();
                let name = required_attr(child, "name", file)?.to_owned();
                let len_field = match child.child("fieldref") {
                    Some(reference) => {
                        let text = reference.text.trim();
                        if text.is_empty() {
                            return Err(GenError::new(
                                file,
                                reference.line,
                                "fieldref",
                                "empty list length reference",
                            ));
                        }
                        // Upstream uses the implicit reply/request length for a
                        // trailing list.  The length is not a decoded field;
                        // the rest-of-frame rule below already validates it.
                        if text == "length" {
                            None
                        } else {
                            Some(text.to_owned())
                        }
                    }
                    None => None,
                };
                nodes.push(Node::List {
                    ty,
                    name,
                    len_field,
                    line: child.line,
                });
            }
            "switch" => {
                let name = required_attr(child, "name", file)?.to_owned();
                // Upstream expresses some selectors as bit operations and
                // some bitcases as a run of fields, lists and pads.  The
                // emitter has no wire shape for those, so keep the document
                // loadable for its other requests while refusing to pretend
                // a selectable request could be generated.
                let simple_selector = child
                    .child("fieldref")
                    .map(|reference| !reference.text.trim().is_empty())
                    .unwrap_or(false);
                let bitcases = child.children_named("bitcase").collect::<Vec<_>>();
                let single_field_cases = bitcases.iter().all(|bitcase| {
                    bitcase
                        .children
                        .iter()
                        .filter(|candidate| candidate.name == "field")
                        .count()
                        == 1
                });
                if !simple_selector || bitcases.is_empty() || !single_field_cases {
                    nodes.push(Node::Unsupported {
                        tag: "switch".to_owned(),
                        name: Some(name),
                        line: child.line,
                    });
                    continue;
                }
                let reference = child.child("fieldref").expect("checked selector");
                let ref_field = reference.text.trim().to_owned();
                let mut cases = Vec::new();
                for bitcase in child.children_named("bitcase") {
                    let enumref = bitcase.child("enumref").ok_or_else(|| {
                        GenError::new(file, bitcase.line, "bitcase", "bitcase has no <enumref>")
                    })?;
                    let enum_name = required_attr(enumref, "ref", file)?.to_owned();
                    let item_name = enumref.text.trim().to_owned();
                    if item_name.is_empty() {
                        return Err(GenError::new(
                            file,
                            enumref.line,
                            "enumref",
                            "empty enum item reference",
                        ));
                    }
                    let field = bitcase
                        .children
                        .iter()
                        .find(|candidate| candidate.name == "field")
                        .expect("checked single field");
                    cases.push(CaseDef {
                        enum_name,
                        item_name,
                        field: field_from(field, file)?,
                        line: bitcase.line,
                    });
                }
                nodes.push(Node::Switch {
                    name,
                    ref_field,
                    cases,
                    line: child.line,
                });
            }
            "reply" | "doc" => {}
            other => nodes.push(Node::Unsupported {
                tag: other.to_owned(),
                name: child.attr("name").map(str::to_owned),
                line: child.line,
            }),
        }
    }
    let _ = context;
    Ok(nodes)
}

fn field_from(element: &Element, file: &str) -> GenResult<FieldDef> {
    Ok(FieldDef {
        name: required_attr(element, "name", file)?.to_owned(),
        ty: required_attr(element, "type", file)?.to_owned(),
        mask: element.attr("mask").map(str::to_owned),
        line: element.line,
    })
}

fn required_attr<'a>(element: &'a Element, name: &str, file: &str) -> GenResult<&'a str> {
    element.attr(name).ok_or_else(|| {
        GenError::new(
            file,
            element.line,
            &element.name,
            format!("missing `{name}` attribute"),
        )
    })
}

fn parse_attr<T: std::str::FromStr>(
    element: &Element,
    name: &str,
    file: &str,
) -> GenResult<Option<T>> {
    match element.attr(name) {
        None => Ok(None),
        Some(raw) => raw.parse::<T>().map(Some).map_err(|_| {
            GenError::new(
                file,
                element.line,
                &element.name,
                format!("invalid `{name}` value `{raw}`"),
            )
        }),
    }
}

fn parse_text_u32(element: &Element, file: &str) -> GenResult<u32> {
    element.text.trim().parse::<u32>().map_err(|_| {
        GenError::new(
            file,
            element.line,
            &element.name,
            format!("invalid numeric value `{}`", element.text.trim()),
        )
    })
}

fn display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Validation and derived metadata used by code generation.
#[derive(Debug, Default)]
pub struct WireShape {
    /// Field names whose value is implied by the adjacent list length.
    pub derived: BTreeSet<String>,
    pub variable: bool,
    pub fixed_body: usize,
}

impl Schema {
    /// Validate one request or reply node list and collect list-derived fields.
    pub fn analyze_nodes(
        &self,
        file: &str,
        context: &str,
        nodes: &[Node],
        is_request: bool,
        extension: bool,
    ) -> GenResult<WireShape> {
        let mut seen_fields: BTreeSet<String> = BTreeSet::new();
        let mut derived = BTreeSet::new();
        let mut variable = false;
        let mut fixed_body = 0usize;

        for (index, node) in nodes.iter().enumerate() {
            match node {
                Node::Field(field) => {
                    if !seen_fields.insert(field.name.clone()) {
                        return Err(GenError::new(
                            file,
                            field.line,
                            "field",
                            format!("duplicate field `{}` in {context}", field.name),
                        ));
                    }
                    let base = self.base_type(&field.ty);
                    let size = self.fixed_size(&field.ty).map_err(|message| {
                        GenError::new(
                            file,
                            field.line,
                            "field",
                            format!("field `{}`: {message}", field.name),
                        )
                    })?;
                    if base.map(|base| base.float).unwrap_or(false) {
                        return Err(GenError::new(
                            file,
                            field.line,
                            "field",
                            format!(
                                "field `{}` uses an unsupported floating-point type",
                                field.name
                            ),
                        ));
                    }
                    if let Some(mask) = &field.mask {
                        let items = self.enum_items(mask).ok_or_else(|| {
                            GenError::new(
                                file,
                                field.line,
                                "field",
                                format!("mask enum `{mask}` is unresolved"),
                            )
                        })?;
                        let mut seen_bits = BTreeSet::new();
                        // Upstream masks such as `EventMask` name an explicit
                        // zero item (`NoEvent`); it means "no bits set" and is
                        // not a mask bit, so only reject nonzero non-bit items
                        // and duplicate bit positions.
                        for item in items {
                            if !item.bit {
                                if item.value != 0 {
                                    return Err(GenError::new(
                                        file,
                                        field.line,
                                        "field",
                                        format!(
                                            "mask enum `{mask}` has a duplicate or non-bit item `{}`",
                                            item.name
                                        ),
                                    ));
                                }
                                continue;
                            }
                            if !seen_bits.insert(item.value) {
                                return Err(GenError::new(
                                    file,
                                    field.line,
                                    "field",
                                    format!(
                                        "mask enum `{mask}` has a duplicate or non-bit item `{}`",
                                        item.name
                                    ),
                                ));
                            }
                        }
                    }
                    fixed_body += size;
                }
                Node::Pad(bytes) => fixed_body += bytes,
                // Upstream aligns a variable-length prefix (the RENDER
                // filter name) to a four-byte boundary; the emitted decoder
                // computes that padding from its current cursor position.
                Node::AlignPad { .. } => variable = true,
                Node::List {
                    ty,
                    name,
                    len_field,
                    line,
                } => {
                    variable = true;
                    let element_size = self.fixed_size(ty).map_err(|message| {
                        GenError::new(file, *line, "list", format!("list `{name}`: {message}"))
                    })?;
                    if element_size == 0 {
                        return Err(GenError::new(
                            file,
                            *line,
                            "list",
                            "zero-sized list element",
                        ));
                    }
                    match len_field {
                        Some(length) => {
                            if !seen_fields.contains(length) {
                                return Err(GenError::new(
                                    file,
                                    *line,
                                    "list",
                                    format!(
                                        "list `{name}` references unknown length field `{length}`"
                                    ),
                                ));
                            }
                            let length_ty = nodes
                                .iter()
                                .find_map(|candidate| match candidate {
                                    Node::Field(field) if &field.name == length => {
                                        Some(field.ty.as_str())
                                    }
                                    _ => None,
                                })
                                .expect("seen field exists");
                            let base = self.base_type(length_ty).ok_or_else(|| {
                                GenError::new(
                                    file,
                                    *line,
                                    "list",
                                    format!("list `{name}` length field is not an integer"),
                                )
                            })?;
                            if base.signed || base.float || !matches!(base.size, 1 | 2 | 4) {
                                return Err(GenError::new(
                                    file,
                                    *line,
                                    "list",
                                    format!(
                                        "list `{name}` length field `{length}` must be CARD8, CARD16, or CARD32"
                                    ),
                                ));
                            }
                            derived.insert(length.clone());
                        }
                        None => {
                            if index + 1 != nodes.len() {
                                return Err(GenError::new(
                                    file,
                                    *line,
                                    "list",
                                    format!("rest-of-frame list `{name}` must be last"),
                                ));
                            }
                        }
                    }
                }
                Node::Switch {
                    name,
                    ref_field,
                    cases,
                    line,
                } => {
                    variable = true;
                    if !seen_fields.contains(ref_field) {
                        return Err(GenError::new(
                            file,
                            *line,
                            "switch",
                            format!("switch `{name}` references unknown field `{ref_field}`"),
                        ));
                    }
                    let reference_ty = nodes
                        .iter()
                        .find_map(|candidate| match candidate {
                            Node::Field(field) if &field.name == ref_field => {
                                Some(field.ty.as_str())
                            }
                            _ => None,
                        })
                        .expect("seen field exists");
                    let base = self.base_type(reference_ty).ok_or_else(|| {
                        GenError::new(file, *line, "switch", "switch reference is not an integer")
                    })?;
                    if !matches!(base.size, 2 | 4) || base.signed {
                        return Err(GenError::new(
                            file,
                            *line,
                            "switch",
                            format!(
                                "switch `{name}` reference `{ref_field}` must be a 16- or 32-bit mask"
                            ),
                        ));
                    }
                    let mut bits = BTreeSet::new();
                    for case in cases {
                        let items = self.enum_items(&case.enum_name).ok_or_else(|| {
                            GenError::new(
                                file,
                                case.line,
                                "enumref",
                                format!("enum `{}` is unresolved", case.enum_name),
                            )
                        })?;
                        let item = items
                            .iter()
                            .find(|item| item.name == case.item_name)
                            .ok_or_else(|| {
                                GenError::new(
                                    file,
                                    case.line,
                                    "enumref",
                                    format!(
                                        "enum `{}` has no item `{}`",
                                        case.enum_name, case.item_name
                                    ),
                                )
                            })?;
                        if !item.bit {
                            return Err(GenError::new(
                                file,
                                case.line,
                                "enumref",
                                format!(
                                    "enum `{}` item `{}` is not a bit",
                                    case.enum_name, case.item_name
                                ),
                            ));
                        }
                        if !bits.insert(item.value) {
                            return Err(GenError::new(
                                file,
                                case.line,
                                "bitcase",
                                format!("duplicate bit {} in switch `{name}`", item.value),
                            ));
                        }
                        let size = self.fixed_size(&case.field.ty).map_err(|message| {
                            GenError::new(
                                file,
                                case.line,
                                "bitcase",
                                format!("bitcase `{}`: {message}", case.item_name),
                            )
                        })?;
                        if size != 4 {
                            return Err(GenError::new(
                                file,
                                case.line,
                                "bitcase",
                                "bitcase values must occupy one four-byte slot",
                            ));
                        }
                        if !seen_fields.insert(case.field.name.clone()) {
                            return Err(GenError::new(
                                file,
                                case.line,
                                "bitcase",
                                format!("duplicate field `{}` in {context}", case.field.name),
                            ));
                        }
                    }
                }
                Node::Unsupported { tag, name, line } => {
                    return Err(GenError::new(
                        file,
                        *line,
                        tag,
                        format!(
                            "unsupported element <{tag}>{} in {context}",
                            name.as_deref()
                                .map(|name| format!(" `{name}`"))
                                .unwrap_or_default()
                        ),
                    ))
                }
            }
        }

        if is_request {
            // A core request carries its one-byte data byte either as an
            // unused pad or as a leading CARD8 field (for example CreateWindow
            // depth). The generator reads that byte from the request header.
            match nodes.first() {
                Some(Node::Pad(1)) => {}
                Some(Node::Field(field))
                    if !extension && self.fixed_size(&field.ty).ok() == Some(1) => {}
                None if !extension => {}
                _ if extension => {}
                _ => {
                    return Err(GenError::new(
                        file,
                        nodes.first().map(node_line).unwrap_or(0),
                        "request",
                        "core request must begin with the one-byte data pad or a one-byte field",
                    ))
                }
            }
        }

        Ok(WireShape {
            derived,
            variable,
            fixed_body,
        })
    }
}

pub fn node_line(node: &Node) -> usize {
    match node {
        Node::Field(field) => field.line,
        Node::Pad(_) => 0,
        Node::AlignPad { line, .. } => *line,
        Node::List { line, .. } => *line,
        Node::Switch { line, .. } => *line,
        Node::Unsupported { line, .. } => *line,
    }
}
