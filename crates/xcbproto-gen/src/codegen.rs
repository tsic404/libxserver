//! Deterministic Rust code emission for the selected wire protocol definitions.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use crate::error::{GenError, GenResult};
use crate::model::{node_line, BaseType, Node, RequestDef, Schema, TypeDef, WireShape};

#[derive(Debug, Default, Clone)]
pub struct Selection {
    pub core: Vec<String>,
    pub extension: Vec<String>,
    pub streams: Vec<(String, String)>,
}

pub fn read_selection(path: &Path) -> GenResult<Selection> {
    let text = fs::read_to_string(path).map_err(|error| {
        GenError::new(
            &path.to_string_lossy(),
            0,
            "selection",
            format!("cannot read selection: {error}"),
        )
    })?;
    let mut selection = Selection::default();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let kind = parts.next().expect("non-empty");
        let name = parts.next();
        match kind {
            "core" | "extension" => {
                let Some(name) = name else {
                    return Err(GenError::new(
                        &path.to_string_lossy(),
                        index + 1,
                        "selection",
                        format!("`{kind}` needs a request name"),
                    ));
                };
                if parts.next().is_some() {
                    return Err(GenError::new(
                        &path.to_string_lossy(),
                        index + 1,
                        "selection",
                        "unexpected trailing words",
                    ));
                }
                if kind == "core" {
                    selection.core.push(name.to_owned());
                } else {
                    selection.extension.push(name.to_owned());
                }
            }
            "stream" => {
                let (Some(name), Some(field)) = (name, parts.next()) else {
                    return Err(GenError::new(
                        &path.to_string_lossy(),
                        index + 1,
                        "selection",
                        "`stream` needs a request name and terminator field",
                    ));
                };
                if parts.next().is_some() {
                    return Err(GenError::new(
                        &path.to_string_lossy(),
                        index + 1,
                        "selection",
                        "unexpected trailing words",
                    ));
                }
                selection.streams.push((name.to_owned(), field.to_owned()));
            }
            other => {
                return Err(GenError::new(
                    &path.to_string_lossy(),
                    index + 1,
                    "selection",
                    format!("unknown selection kind `{other}`"),
                ))
            }
        }
    }
    selection.core.sort();
    selection.core.dedup();
    selection.extension.sort();
    selection.extension.dedup();
    selection.streams.sort();
    Ok(selection)
}

struct Selected<'a> {
    schema: &'a Schema,
    definition: &'a RequestDef,
    shape: WireShape,
    reply_shape: Option<WireShape>,
    extension: bool,
    /// Index into the extension schema list; zero for core requests.
    schema_index: usize,
    /// Rust base name for the request and reply. Two extension schemas may
    /// declare the same protocol name with different wire shapes; the later
    /// one gets its extension name as a prefix so both codecs coexist.
    emit_base: String,
}

pub fn emit(
    core: &Schema,
    extensions: &[&Schema],
    selection: &Selection,
    core_file: &str,
) -> GenResult<Vec<(String, String)>> {
    let mut selected = Vec::new();
    for name in &selection.core {
        let definition = core.requests.get(name).ok_or_else(|| {
            GenError::new(
                core_file,
                0,
                "selection",
                format!("selected request `{name}` is not defined"),
            )
        })?;
        if definition.opcode >= 128 {
            return Err(GenError::new(
                core_file,
                definition.line,
                "request",
                format!(
                    "core request `{name}` has opcode {} outside 0..128",
                    definition.opcode
                ),
            ));
        }
        let shape = analyze(core, core_file, name, definition, true, false)?;
        let reply_shape = match &definition.reply {
            Some(nodes) => Some(core.analyze_nodes(
                core_file,
                &format!("`{name}` reply"),
                nodes,
                false,
                false,
            )?),
            None => None,
        };
        selected.push(Selected {
            schema: core,
            definition,
            shape,
            reply_shape,
            extension: false,
            schema_index: 0,
            emit_base: definition.name.clone(),
        });
    }
    for entry in &selection.extension {
        let (qualifier, name) = match entry.split_once(':') {
            Some((qualifier, name)) => (Some(qualifier), name),
            None => (None, entry.as_str()),
        };
        let matches = extensions
            .iter()
            .enumerate()
            .filter_map(|(index, schema)| {
                if let Some(qualifier) = qualifier {
                    // The qualifier is the protocol extension name, which is
                    // `extension-name` when the xname contains spaces
                    // (`Generic Event Extension` / `GenericEvent`).
                    if schema.extension_xname.as_deref() != Some(qualifier)
                        && schema.extension_name.as_deref() != Some(qualifier)
                    {
                        return None;
                    }
                }
                schema
                    .requests
                    .get(name)
                    .map(|definition| (index, definition))
            })
            .collect::<Vec<_>>();
        if matches.len() > 1 {
            let inputs = matches
                .iter()
                .map(|(index, _)| extensions[*index].file.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(GenError::new(
                &extensions[matches[0].0].file,
                matches[0].1.line,
                "request",
                format!(
                    "extension request `{name}` is defined by multiple inputs ({inputs}); \
                     qualify it as `<extension-xname>:<request>`"
                ),
            ));
        }
        let Some((schema_index, definition)) = matches.first().copied() else {
            return Err(GenError::new(
                core_file,
                0,
                "selection",
                format!("selected extension request `{entry}` is not defined"),
            ));
        };
        let schema = extensions[schema_index];
        let shape = analyze(schema, &schema.file, name, definition, true, true)?;
        let reply_shape = match &definition.reply {
            Some(nodes) => Some(schema.analyze_nodes(
                &schema.file,
                &format!("`{name}` reply"),
                nodes,
                false,
                true,
            )?),
            None => None,
        };
        selected.push(Selected {
            schema,
            definition,
            shape,
            reply_shape,
            extension: true,
            schema_index,
            emit_base: definition.name.clone(),
        });
    }

    assign_unique_emit_bases(&mut selected);
    validate_streams(core, core_file, selection)?;

    let mut core_types = BTreeSet::new();
    let mut core_enums = BTreeSet::new();
    for item in selected.iter().filter(|item| !item.extension) {
        collect_nodes(
            item.schema,
            &item.definition.fields,
            &mut core_types,
            &mut core_enums,
        );
        if let Some(reply) = &item.definition.reply {
            collect_nodes(item.schema, reply, &mut core_types, &mut core_enums);
        }
    }
    let mut ext_types = vec![BTreeSet::new(); extensions.len()];
    let mut ext_enums = vec![BTreeSet::new(); extensions.len()];
    for item in selected.iter().filter(|item| item.extension) {
        collect_nodes(
            item.schema,
            &item.definition.fields,
            &mut ext_types[item.schema_index],
            &mut ext_enums[item.schema_index],
        );
        if let Some(reply) = &item.definition.reply {
            collect_nodes(
                item.schema,
                reply,
                &mut ext_types[item.schema_index],
                &mut ext_enums[item.schema_index],
            );
        }
    }

    Ok(vec![
        ("core.rs".to_owned(), emit_core(core, &selected, &core_types, &core_enums, selection)?),
        (
            "extension.rs".to_owned(),
            emit_extension(extensions, &selected, &ext_types, &ext_enums)?,
        ),
        ("dispatch.rs".to_owned(), emit_dispatch(extensions, &selected)?),
        (
            "mod.rs".to_owned(),
            "// @generated by xcbproto-gen; do not edit.\npub mod core;\npub mod dispatch;\npub mod extension;\n"
                .to_owned(),
        ),
    ])
}

/// Give same-named requests from different extension schemas distinct Rust
/// names.  The first selection keeps the protocol name; later ones (in the
/// fixed extension-input order) gain their extension name as a prefix.
fn assign_unique_emit_bases(selected: &mut [Selected<'_>]) {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for item in selected.iter().filter(|item| item.extension) {
        *counts.entry(item.definition.name.clone()).or_default() += 1;
    }
    for item in selected.iter_mut().filter(|item| item.extension) {
        let clashes = counts
            .get(&item.definition.name)
            .copied()
            .is_some_and(|count| count > 1);
        if clashes {
            let xname = item
                .schema
                .extension_name
                .as_deref()
                .or(item.schema.extension_xname.as_deref())
                .unwrap_or("extension");
            // Protocol names may contain spaces (`Generic Event Extension`);
            // join the words into one CamelCase identifier prefix.
            let mut prefix = String::new();
            for word in xname.split(|character: char| !character.is_ascii_alphanumeric()) {
                let mut characters = word.chars();
                let Some(first) = characters.next() else {
                    continue;
                };
                prefix.push(first.to_ascii_uppercase());
                prefix.extend(characters);
            }
            if prefix.is_empty() {
                prefix.push_str("Extension");
            }
            item.emit_base = format!("{prefix}{}", item.definition.name);
        }
    }
}

fn analyze(
    schema: &Schema,
    file: &str,
    name: &str,
    definition: &RequestDef,
    request: bool,
    extension: bool,
) -> GenResult<WireShape> {
    let shape = schema.analyze_nodes(
        file,
        &format!("`{name}` request"),
        &definition.fields,
        request,
        extension,
    )?;
    if extension && matches!(definition.fields.first(), Some(Node::Pad(1))) {
        return Err(GenError::new(
            file,
            definition.line,
            "request",
            "extension request byte 1 is the minor opcode, not a pad",
        ));
    }
    Ok(shape)
}

fn validate_streams(schema: &Schema, file: &str, selection: &Selection) -> GenResult<()> {
    for (request, field) in &selection.streams {
        let definition = schema.requests.get(request).ok_or_else(|| {
            GenError::new(
                file,
                0,
                "selection",
                format!("stream request `{request}` is not defined"),
            )
        })?;
        let reply = definition.reply.as_ref().ok_or_else(|| {
            GenError::new(
                file,
                definition.line,
                "request",
                format!("stream request `{request}` has no reply"),
            )
        })?;
        let found = reply.iter().find_map(|node| match node {
            Node::Field(candidate) if &candidate.name == field => Some(candidate),
            _ => None,
        });
        let Some(field_def) = found else {
            return Err(GenError::new(
                file,
                definition.line,
                "selection",
                format!("stream request `{request}` reply has no field `{field}`"),
            ));
        };
        let base = schema.base_type(&field_def.ty).ok_or_else(|| {
            GenError::new(
                file,
                field_def.line,
                "field",
                format!("stream field `{field}` is not an integer"),
            )
        })?;
        if base
            != (BaseType {
                size: 1,
                signed: false,
                float: false,
            })
        {
            return Err(GenError::new(
                file,
                field_def.line,
                "field",
                "stream terminator field must be a one-byte unsigned value",
            ));
        }
    }
    Ok(())
}

fn collect_nodes(
    schema: &Schema,
    nodes: &[Node],
    types: &mut BTreeSet<String>,
    enums: &mut BTreeSet<String>,
) {
    for node in nodes {
        match node {
            Node::Field(field) => {
                collect_type(schema, &field.ty, types, enums);
                if let Some(mask) = &field.mask {
                    enums.insert(mask.clone());
                }
            }
            Node::List { ty, .. } => collect_type(schema, ty, types, enums),
            Node::Switch { cases, .. } => {
                for case in cases {
                    collect_type(schema, &case.field.ty, types, enums);
                    enums.insert(case.enum_name.clone());
                }
            }
            Node::Pad(_) | Node::AlignPad { .. } | Node::Unsupported { .. } => {}
        }
    }
}

fn collect_type(
    schema: &Schema,
    ty: &str,
    types: &mut BTreeSet<String>,
    enums: &mut BTreeSet<String>,
) {
    if let Some(name) = resolve_struct(schema, ty) {
        if types.insert(name.to_owned()) {
            if let Some(fields) = schema.struct_fields(name) {
                collect_nodes(schema, fields, types, enums);
            }
        }
        return;
    }
    if schema.base_type(ty).is_none() {
        return;
    }
    if matches!(
        schema.types.get(ty),
        Some(TypeDef::Alias(_) | TypeDef::Xid | TypeDef::XidUnion(_))
    ) {
        types.insert(ty.to_owned());
    }
}

fn resolve_struct<'a>(schema: &'a Schema, ty: &'a str) -> Option<&'a str> {
    let mut current = ty;
    for _ in 0..32 {
        match schema.types.get(current) {
            Some(TypeDef::Struct { .. }) => return Some(current),
            Some(TypeDef::Alias(old)) => current = old,
            _ => return None,
        }
    }
    None
}

fn rust_primitive(base: BaseType) -> Result<String, String> {
    if base.float {
        return Err("floating-point wire fields are unsupported".to_owned());
    }
    Ok(match (base.size, base.signed) {
        (1, false) => "u8".to_owned(),
        (1, true) => "i8".to_owned(),
        (2, false) => "u16".to_owned(),
        (2, true) => "i16".to_owned(),
        (4, false) => "u32".to_owned(),
        (4, true) => "i32".to_owned(),
        (8, false) => "u64".to_owned(),
        (8, true) => "i64".to_owned(),
        _ => return Err(format!("unsupported integer width {}", base.size)),
    })
}

fn rust_type(schema: &Schema, ty: &str) -> GenResult<String> {
    if let Some(name) = resolve_struct(schema, ty) {
        return Ok(name.to_owned());
    }
    let base = schema
        .base_type(ty)
        .ok_or_else(|| format!("unresolved type `{ty}`"))?;
    rust_primitive(base).map_err(GenError::from)
}

fn read_expr(schema: &Schema, ty: &str) -> Result<String, String> {
    if let Some(name) = resolve_struct(schema, ty) {
        return Ok(format!("decode_{}(&mut c)?", snake_case(name)));
    }
    let base = schema
        .base_type(ty)
        .ok_or_else(|| format!("unresolved type `{ty}`"))?;
    Ok(match (base.size, base.signed) {
        (1, false) => "c.read_u8()?".to_owned(),
        (1, true) => "c.read_u8()? as i8".to_owned(),
        (2, false) => "c.read_u16()?".to_owned(),
        (2, true) => "c.read_i16()?".to_owned(),
        (4, false) => "c.read_u32()?".to_owned(),
        (4, true) => "c.read_i32()?".to_owned(),
        (8, false) => "c.read_u64()?".to_owned(),
        (8, true) => "c.read_i64()?".to_owned(),
        _ => return Err("unsupported floating-point wire field".to_owned()),
    })
}

fn write_stmt(schema: &Schema, ty: &str, value: &str) -> Result<String, String> {
    if let Some(name) = resolve_struct(schema, ty) {
        return Ok(format!("encode_{}(&mut w, &{value})?;", snake_case(name)));
    }
    let base = schema
        .base_type(ty)
        .ok_or_else(|| format!("unresolved type `{ty}`"))?;
    Ok(match (base.size, base.signed) {
        (1, false) => format!("w.write_u8({value})?;"),
        (1, true) => format!("w.write_u8({value} as u8)?;"),
        (2, false) => format!("w.write_u16({value})?;"),
        (2, true) => format!("w.write_i16({value})?;"),
        (4, false) => format!("w.write_u32({value})?;"),
        (4, true) => format!("w.write_i32({value})?;"),
        (8, false) => format!("w.write_u64({value})?;"),
        (8, true) => format!("w.write_i64({value})?;"),
        _ => return Err("unsupported floating-point wire field".to_owned()),
    })
}

fn snake_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let mut previous_lower_or_digit = false;
    for (index, character) in name.chars().enumerate() {
        if character.is_ascii_uppercase() && index > 0 && previous_lower_or_digit {
            out.push('_');
        }
        out.push(character.to_ascii_lowercase());
        previous_lower_or_digit = character.is_ascii_lowercase() || character.is_ascii_digit();
    }
    out
}

fn upper_snake(name: &str) -> String {
    snake_case(name).to_ascii_uppercase()
}

fn safe_ident(name: &str) -> String {
    match name {
        "type" | "match" | "ref" | "in" | "move" | "box" | "fn" | "loop" | "self" | "super"
        | "crate" | "where" | "async" | "await" | "dyn" | "static" | "const" | "struct"
        | "enum" => {
            format!("{name}_")
        }
        _ => name.to_owned(),
    }
}

fn first_data_byte_index(schema: &Schema, nodes: &[Node]) -> usize {
    match nodes.first() {
        Some(Node::Field(field)) => {
            if schema.base_type(&field.ty).map(|base| base.size) == Some(1) {
                1
            } else {
                0
            }
        }
        Some(Node::Pad(1)) => 1,
        _ => 0,
    }
}

fn node_size(schema: &Schema, node: &Node) -> usize {
    match node {
        Node::Field(field) => schema.fixed_size(&field.ty).unwrap_or(0),
        Node::Pad(bytes) => *bytes,
        _ => 0,
    }
}

fn emit_core(
    schema: &Schema,
    selected: &[Selected<'_>],
    types: &BTreeSet<String>,
    enums: &BTreeSet<String>,
    selection: &Selection,
) -> GenResult<String> {
    let mut out = String::new();
    out.push_str(
        "// @generated by xcbproto-gen from the locked xcb-proto 1.17.0 input; do not edit.\n",
    );
    out.push_str("use crate::{ByteOrder, Cursor, WireError, WireResult, Writer};\n\n");

    out.push_str("// Error numbers from the locked release.\n");
    for error in schema.errors.values() {
        let _ = writeln!(
            out,
            "pub const ERROR_{}: u8 = {};",
            upper_snake(&error.name),
            error.number
        );
    }
    out.push('\n');

    out.push_str("// 32-bit mask values used by selected switches.\n");
    for name in enums {
        let Some(items) = schema.enum_items(name) else {
            continue;
        };
        let mut mask = 0u32;
        for item in items {
            let value = if item.bit {
                1u32 << item.value
            } else {
                item.value
            };
            mask |= value;
            let _ = writeln!(
                out,
                "pub const {}_{}: u32 = {};",
                upper_snake(name),
                upper_snake(&item.name),
                value
            );
        }
        let _ = writeln!(
            out,
            "pub const {}_MASK_DEFINED: u32 = {};",
            upper_snake(name),
            mask
        );
    }
    out.push('\n');

    emit_aliases(&mut out, schema, types)?;
    for name in types {
        if let Some(fields) = schema.struct_fields(name) {
            emit_struct(&mut out, schema, name, fields)?;
        }
    }
    for item in selected.iter().filter(|item| !item.extension) {
        emit_request(&mut out, item)?;
    }
    for (request, field) in &selection.streams {
        emit_stream(&mut out, schema, request, field)?;
    }
    Ok(out)
}

fn emit_aliases(out: &mut String, schema: &Schema, types: &BTreeSet<String>) -> GenResult<()> {
    for name in types {
        if let Some(TypeDef::Alias(_) | TypeDef::Xid | TypeDef::XidUnion(_)) =
            schema.types.get(name)
        {
            let rust = rust_type(schema, name).map_err(|message| {
                GenError::new(&schema.file, 0, "type", format!("type `{name}`: {message}"))
            })?;
            let _ = writeln!(out, "pub type {name} = {rust};");
        }
    }
    out.push('\n');
    Ok(())
}

fn emit_struct(out: &mut String, schema: &Schema, name: &str, fields: &[Node]) -> GenResult<()> {
    let mut rust_fields = Vec::new();
    for node in fields {
        if let Node::Field(field) = node {
            let ty = rust_type(schema, &field.ty).map_err(|message| {
                GenError::new(
                    &schema.file,
                    field.line,
                    "field",
                    format!("field `{}`: {message}", field.name),
                )
            })?;
            rust_fields.push((safe_ident(&field.name), ty));
        }
    }
    let _ = writeln!(
        out,
        "#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]\npub struct {name} {{"
    );
    for (field, ty) in &rust_fields {
        let _ = writeln!(out, "    pub {field}: {ty},");
    }
    out.push_str("}\n\n");

    let _ = writeln!(
        out,
        "pub fn decode_{}(c: &mut Cursor<'_>) -> WireResult<{name}> {{",
        snake_case(name)
    );
    for node in fields {
        match node {
            Node::Field(field) => {
                // `c` is already a `&mut Cursor`, so a nested struct decoder
                // takes it without reborrowing.
                let read = if resolve_struct(schema, &field.ty).is_some() {
                    format!("decode_{}(c)?", snake_case(&field.ty))
                } else {
                    read_expr(schema, &field.ty).map_err(|message| {
                        GenError::new(&schema.file, field.line, "field", message)
                    })?
                };
                let _ = writeln!(out, "    let {} = {read};", safe_ident(&field.name));
            }
            Node::Pad(bytes) => {
                let _ = writeln!(out, "    c.skip({bytes})?;");
            }
            _ => {}
        }
    }
    let names = rust_fields
        .iter()
        .map(|(field, _)| field.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(out, "    Ok({name} {{ {names} }})\n}}\n");

    let _ = writeln!(
        out,
        "pub fn encode_{}(w: &mut Writer, value: &{name}) -> WireResult<()> {{",
        snake_case(name)
    );
    for node in fields {
        match node {
            Node::Field(field) => {
                let value = format!("value.{}", safe_ident(&field.name));
                let statement = if resolve_struct(schema, &field.ty).is_some() {
                    format!("encode_{}(w, &{value})?;", snake_case(&field.ty))
                } else {
                    write_stmt(schema, &field.ty, &value).map_err(|message| {
                        GenError::new(&schema.file, field.line, "field", message)
                    })?
                };
                let _ = writeln!(out, "    {statement}");
            }
            Node::Pad(bytes) => {
                let _ = writeln!(out, "    w.pad({bytes})?;");
            }
            _ => {}
        }
    }
    out.push_str("    Ok(())\n}\n\n");
    Ok(())
}

fn emit_request(out: &mut String, item: &Selected<'_>) -> GenResult<()> {
    let schema = item.schema;
    let definition = item.definition;
    let base = item.emit_base.clone();
    let snake = snake_case(&base);

    emit_request_struct(out, schema, item)?;
    let _ = writeln!(
        out,
        "pub fn decode_{snake}_request(order: ByteOrder, frame: &[u8]) -> WireResult<{base}Request> {{"
    );
    out.push_str("    let mut c = Cursor::new(frame, order);\n");

    let leading_data = if item.extension {
        None
    } else {
        match definition.fields.first() {
            Some(node @ Node::Field(field)) if node_size(schema, node) == 1 => Some(field),
            _ => None,
        }
    };
    let uses_header = item.shape.variable || leading_data.is_some();
    let _ = writeln!(
        out,
        "    let {} = c.request_header({}, {})?;",
        if uses_header { "header" } else { "_header" },
        definition.opcode,
        item.extension
    );
    let first = if item.extension {
        0
    } else {
        definition
            .fields
            .first()
            .map(|node| node_size(schema, node))
            .unwrap_or(0)
    };
    let units = 1 + (item.shape.fixed_body.saturating_sub(first) + 3) / 4;
    if item.shape.variable {
        out.push_str("    c.require_frame_matches_header(header.units)?;\n");
    } else {
        let _ = writeln!(out, "    c.require_units({units})?;");
    }
    if let Some(field) = leading_data {
        let identifier = safe_ident(&field.name);
        let signed = schema
            .base_type(&field.ty)
            .map(|base| base.signed)
            .unwrap_or(false);
        let cast = if signed { " as i8" } else { "" };
        if item.shape.derived.contains(&field.name) {
            let _ = writeln!(out, "    let {identifier} = header.data as usize;");
        } else {
            let _ = writeln!(out, "    let {identifier} = header.data{cast};");
        }
    }
    let skip_first = !item.extension
        && (matches!(definition.fields.first(), Some(Node::Pad(1))) || leading_data.is_some());
    let start = if skip_first { 1 } else { 0 };
    for node in &definition.fields[start..] {
        emit_decode_node(out, schema, &item.shape, node, &base)?;
    }
    // A fixed body may end mid-unit; upstream omits the trailing pad from the
    // declaration, so consume it before the exact-end check.  Variable
    // requests are framed by their header and end with their lists.
    let padding = if item.shape.variable {
        0
    } else {
        (units * 4).saturating_sub(4 + item.shape.fixed_body.saturating_sub(first))
    };
    if padding > 0 {
        let _ = writeln!(out, "    c.skip({padding})?;");
    }
    out.push_str("    c.expect_end()?;\n");
    let names = request_field_names(&definition.fields, &item.shape);
    let _ = writeln!(out, "    Ok({base}Request {{ {names} }})\n}}\n\n");

    if let (Some(reply), Some(reply_shape)) = (&definition.reply, &item.reply_shape) {
        emit_reply(out, schema, item, reply, reply_shape)?;
    }
    Ok(())
}

fn emit_request_struct(out: &mut String, schema: &Schema, item: &Selected<'_>) -> GenResult<()> {
    let base = &item.emit_base;
    let mut nested = String::new();
    out.push_str("#[derive(Debug, Clone, PartialEq, Eq, Default)]\n");
    let _ = writeln!(out, "pub struct {base}Request {{");
    for node in &item.definition.fields {
        match node {
            Node::Field(field) if !item.shape.derived.contains(&field.name) => {
                let ty = rust_type(schema, &field.ty)
                    .map_err(|message| GenError::new(&schema.file, field.line, "field", message))?;
                let _ = writeln!(out, "    pub {}: {ty},", safe_ident(&field.name));
            }
            Node::List { ty, name, line, .. } => {
                let element = rust_type(schema, ty)
                    .map_err(|message| GenError::new(&schema.file, *line, "list", message))?;
                let _ = writeln!(out, "    pub {}: Vec<{element}>,", safe_ident(name));
            }
            Node::Switch {
                name, cases, line, ..
            } => {
                let list_type = format!("{base}ValueList");
                let _ = writeln!(out, "    pub {}: {list_type},", safe_ident(name));
                let mut nested_struct = String::new();
                nested_struct.push_str("#[derive(Debug, Clone, PartialEq, Eq, Default)]\n");
                let _ = writeln!(nested_struct, "pub struct {list_type} {{");
                for case in cases {
                    let ty = rust_type(schema, &case.field.ty).map_err(|message| {
                        GenError::new(&schema.file, case.line, "bitcase", message)
                    })?;
                    let _ = writeln!(
                        nested_struct,
                        "    pub {}: Option<{ty}>,",
                        safe_ident(&case.field.name)
                    );
                }
                nested_struct.push_str("}\n\n");
                let _ = line;
                nested.push_str(&nested_struct);
            }
            _ => {}
        }
    }
    out.push_str("}\n\n");
    out.push_str(&nested);
    Ok(())
}

fn emit_decode_node(
    out: &mut String,
    schema: &Schema,
    shape: &WireShape,
    node: &Node,
    switch_target: &str,
) -> GenResult<()> {
    match node {
        Node::Pad(bytes) => {
            let _ = writeln!(out, "    c.skip({bytes})?;");
        }
        Node::AlignPad { align, .. } => {
            // Padding depends on how many bytes the preceding variable-length
            // list consumed, so it is computed at decode time.
            let _ = writeln!(
                out,
                "    let pad = ({align} - (c.position() % {align})) % {align};"
            );
            let _ = writeln!(out, "    c.skip(pad)?;");
        }
        Node::Field(field) => {
            let read = read_expr(schema, &field.ty)
                .map_err(|message| GenError::new(&schema.file, field.line, "field", message))?;
            if shape.derived.contains(&field.name) {
                let _ = writeln!(
                    out,
                    "    let {} = {read} as usize;",
                    safe_ident(&field.name)
                );
            } else {
                let _ = writeln!(out, "    let {} = {read};", safe_ident(&field.name));
            }
        }
        Node::List {
            ty,
            name,
            len_field,
            line,
        } => {
            let element = rust_type(schema, ty)
                .map_err(|message| GenError::new(&schema.file, *line, "list", message))?;
            let element_size = schema
                .fixed_size(ty)
                .map_err(|message| GenError::new(&schema.file, *line, "list", message))?;
            let identifier = safe_ident(name);
            match len_field {
                Some(length) => {
                    let length = safe_ident(length);
                    if element == "u8" {
                        let _ = writeln!(out, "    let mut {identifier} = vec![0u8; {length}];");
                        let _ = writeln!(out, "    c.read_exact(&mut {identifier})?;");
                        let _ = writeln!(out, "    c.align4()?;");
                    } else {
                        let _ = writeln!(
                            out,
                            "    let mut {identifier} = Vec::with_capacity({length});"
                        );
                        let _ = writeln!(out, "    for _ in 0..{length} {{");
                        let read = if schema.struct_fields(ty).is_some() {
                            format!("decode_{}(&mut c)?", snake_case(&element))
                        } else {
                            read_expr(schema, ty).map_err(|message| {
                                GenError::new(&schema.file, *line, "list", message)
                            })?
                        };
                        let _ = writeln!(out, "        {identifier}.push({read});");
                        let _ = writeln!(out, "    }}");
                    }
                }
                None => {
                    let _ = writeln!(
                        out,
                        "    if !c.remaining().is_multiple_of({element_size}) {{"
                    );
                    let _ = writeln!(
                        out,
                        "        return Err(WireError::bad_length(\"{name}\", c.remaining() as u32));"
                    );
                    let _ = writeln!(out, "    }}");
                    let _ = writeln!(out, "    let count = c.remaining() / {element_size};");
                    let _ = writeln!(out, "    let mut {identifier} = Vec::with_capacity(count);");
                    let _ = writeln!(out, "    for _ in 0..count {{");
                    let read = if schema.struct_fields(ty).is_some() {
                        format!("decode_{}(&mut c)?", snake_case(&element))
                    } else {
                        read_expr(schema, ty).map_err(|message| {
                            GenError::new(&schema.file, *line, "list", message)
                        })?
                    };
                    let _ = writeln!(out, "        {identifier}.push({read});");
                    let _ = writeln!(out, "    }}");
                }
            }
        }
        Node::Switch {
            name,
            ref_field,
            cases,
            line,
        } => {
            let list_type = format!("{switch_target}ValueList");
            let _ = writeln!(
                out,
                "    let mut {} = {list_type}::default();",
                safe_ident(name)
            );
            let _ = writeln!(out, "    if !c.remaining().is_multiple_of(4) {{");
            let _ = writeln!(
                out,
                "        return Err(WireError::bad_length(\"switch slots\", c.remaining() as u32));"
            );
            let _ = writeln!(out, "    }}");
            let mask = safe_ident(ref_field);
            let mut ordered = cases
                .iter()
                .map(|case| {
                    let item = schema
                        .enum_items(&case.enum_name)
                        .and_then(|items| items.iter().find(|item| item.name == case.item_name))
                        .ok_or_else(|| {
                            GenError::new(&schema.file, *line, "switch", "unresolved enum bit")
                        })?;
                    Ok((item.value, case))
                })
                .collect::<GenResult<Vec<_>>>()?;
            ordered.sort_by_key(|(bit, _)| *bit);
            for (bit, case) in ordered {
                let read = read_expr(schema, &case.field.ty).map_err(|message| {
                    GenError::new(&schema.file, case.line, "bitcase", message)
                })?;
                let _ = writeln!(out, "    if u32::from({mask}) & (1u32 << {bit}) != 0 {{");
                let _ = writeln!(
                    out,
                    "        {}.{} = Some({read});",
                    safe_ident(name),
                    safe_ident(&case.field.name)
                );
                let _ = writeln!(out, "    }}");
            }
        }
        Node::Unsupported { .. } => {}
    }
    Ok(())
}

fn request_field_names(nodes: &[Node], shape: &WireShape) -> String {
    let mut names = Vec::new();
    for node in nodes {
        match node {
            Node::Field(field) if !shape.derived.contains(&field.name) => {
                names.push(safe_ident(&field.name))
            }
            Node::List { name, .. } => names.push(safe_ident(name)),
            Node::Switch { name, .. } => names.push(safe_ident(name)),
            _ => {}
        }
    }
    names.join(", ")
}

fn emit_reply(
    out: &mut String,
    schema: &Schema,
    item: &Selected<'_>,
    reply: &[Node],
    shape: &WireShape,
) -> GenResult<()> {
    let base = &item.emit_base;
    let snake = snake_case(base);
    let fixed_end = reply_fixed_end(schema, reply)?;
    let minimum = fixed_end.max(32);

    // Reply struct.
    out.push_str("#[derive(Debug, Clone, PartialEq, Eq, Default)]\n");
    let _ = writeln!(out, "pub struct {base}Reply {{");
    for node in reply {
        match node {
            Node::Field(field) if !shape.derived.contains(&field.name) => {
                let ty = rust_type(schema, &field.ty)
                    .map_err(|message| GenError::new(&schema.file, field.line, "field", message))?;
                let _ = writeln!(out, "    pub {}: {ty},", safe_ident(&field.name));
            }
            Node::List { ty, name, line, .. } => {
                let element = rust_type(schema, ty)
                    .map_err(|message| GenError::new(&schema.file, *line, "list", message))?;
                let _ = writeln!(out, "    pub {}: Vec<{element}>,", safe_ident(name));
            }
            _ => {}
        }
    }
    out.push_str("}\n\n");
    let _ = writeln!(
        out,
        "pub const {}_REPLY_MIN_BYTES: usize = {minimum};",
        upper_snake(base)
    );

    // Decoder.
    let _ = writeln!(
        out,
        "pub fn decode_{snake}_reply(order: ByteOrder, frame: &[u8]) -> WireResult<{base}Reply> {{"
    );
    out.push_str("    let mut c = Cursor::new(frame, order);\n");
    out.push_str("    let header = c.reply_header()?;\n");
    if !shape.variable {
        if minimum > 32 {
            let _ = writeln!(
                out,
                "    if header.total != {minimum} {{ return Err(WireError::bad_length(\"{base}Reply\", header.extra_units)); }}"
            );
        } else {
            let _ = writeln!(
                out,
                "    if header.extra_units != 0 {{ return Err(WireError::bad_length(\"{base}Reply\", header.extra_units)); }}"
            );
        }
    }
    let skip = first_data_byte_index(schema, reply);
    if skip == 1 {
        if let Some(Node::Field(field)) = reply.first() {
            if shape.derived.contains(&field.name) {
                let _ = writeln!(
                    out,
                    "    let {} = header.data as usize;",
                    safe_ident(&field.name)
                );
            } else {
                let _ = writeln!(out, "    let {} = header.data;", safe_ident(&field.name));
            }
        }
    }
    for node in &reply[skip..] {
        match node {
            Node::Field(field) => {
                let read = read_expr(schema, &field.ty)
                    .map_err(|message| GenError::new(&schema.file, field.line, "field", message))?;
                if shape.derived.contains(&field.name) {
                    let _ = writeln!(
                        out,
                        "    let {} = {read} as usize;",
                        safe_ident(&field.name)
                    );
                } else {
                    let _ = writeln!(out, "    let {} = {read};", safe_ident(&field.name));
                }
            }
            Node::Pad(bytes) => {
                let _ = writeln!(out, "    c.skip({bytes})?;");
            }
            Node::List {
                ty,
                name,
                len_field,
                line,
            } => {
                let identifier = safe_ident(name);
                let element = rust_type(schema, ty)
                    .map_err(|message| GenError::new(&schema.file, *line, "list", message))?;
                match len_field {
                    Some(length) => {
                        let length = safe_ident(length);
                        if element == "u8" {
                            let _ =
                                writeln!(out, "    let mut {identifier} = vec![0u8; {length}];");
                            let _ = writeln!(out, "    c.read_exact(&mut {identifier})?;");
                            let _ = writeln!(out, "    c.align4()?;");
                        } else {
                            let _ = writeln!(
                                out,
                                "    let mut {identifier} = Vec::with_capacity({length});"
                            );
                            let _ = writeln!(out, "    for _ in 0..{length} {{");
                            let read = if schema.struct_fields(ty).is_some() {
                                format!("decode_{}(&mut c)?", snake_case(&element))
                            } else {
                                read_expr(schema, ty).map_err(|message| {
                                    GenError::new(&schema.file, *line, "list", message)
                                })?
                            };
                            let _ = writeln!(out, "        {identifier}.push({read});");
                            let _ = writeln!(out, "    }}");
                        }
                    }
                    None => {
                        if element == "u8" {
                            let _ = writeln!(
                                out,
                                "    let mut {identifier} = vec![0u8; c.remaining()];"
                            );
                            let _ = writeln!(out, "    c.read_exact(&mut {identifier})?;");
                        } else {
                            let element_size = schema.fixed_size(ty).map_err(|message| {
                                GenError::new(&schema.file, *line, "list", message)
                            })?;
                            let _ = writeln!(
                                out,
                                "    if !c.remaining().is_multiple_of({element_size}) {{"
                            );
                            let _ = writeln!(
                                out,
                                "        return Err(WireError::bad_length(\"{name}\", c.remaining() as u32));"
                            );
                            let _ = writeln!(out, "    }}");
                            let _ =
                                writeln!(out, "    let count = c.remaining() / {element_size};");
                            let _ = writeln!(
                                out,
                                "    let mut {identifier} = Vec::with_capacity(count);"
                            );
                            let _ = writeln!(out, "    for _ in 0..count {{");
                            let read = if schema.struct_fields(ty).is_some() {
                                format!("decode_{}(&mut c)?", snake_case(&element))
                            } else {
                                read_expr(schema, ty).map_err(|message| {
                                    GenError::new(&schema.file, *line, "list", message)
                                })?
                            };
                            let _ = writeln!(out, "        {identifier}.push({read});");
                            let _ = writeln!(out, "    }}");
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if !shape.variable {
        out.push_str("    c.skip(c.remaining())?;\n");
    }
    out.push_str("    c.expect_end()?;\n");
    let names = reply_field_names(reply, shape);
    let _ = writeln!(out, "    Ok({base}Reply {{ {names} }})\n}}\n\n");

    // Encoder.
    let _ = writeln!(
        out,
        "pub fn encode_{snake}_reply(order: ByteOrder, sequence: u16, value: &{base}Reply) -> WireResult<Vec<u8>> {{"
    );
    for declaration in derived_declarations(schema, reply, shape)? {
        out.push_str(&declaration);
    }
    let total = reply_total_expr(schema, reply)?;
    let data = reply_data_expr(schema, reply, shape);
    let _ = writeln!(
        out,
        "    let mut w = Writer::reply(order, {data}, sequence, {total})?;"
    );
    for node in &reply[skip..] {
        match node {
            Node::Pad(bytes) => {
                let _ = writeln!(out, "    w.pad({bytes})?;");
            }
            Node::Field(field) => {
                if shape.derived.contains(&field.name) {
                    let base_type = schema.base_type(&field.ty).ok_or_else(|| {
                        GenError::new(
                            &schema.file,
                            field.line,
                            "field",
                            "derived field is not an integer",
                        )
                    })?;
                    let (method, cast) = match base_type.size {
                        1 => ("write_u8", " as u8"),
                        2 => ("write_u16", " as u16"),
                        4 => ("write_u32", " as u32"),
                        _ => {
                            return Err(GenError::new(
                                &schema.file,
                                field.line,
                                "field",
                                "unsupported derived width",
                            ))
                        }
                    };
                    let _ = writeln!(out, "    w.{method}({}{cast})?;", safe_ident(&field.name));
                } else {
                    let statement = write_stmt(
                        schema,
                        &field.ty,
                        &format!("value.{}", safe_ident(&field.name)),
                    )
                    .map_err(|message| GenError::new(&schema.file, field.line, "field", message))?;
                    let _ = writeln!(out, "    {statement}");
                }
            }
            Node::List {
                ty,
                name,
                len_field,
                line,
            } => {
                let identifier = safe_ident(name);
                let element = rust_type(schema, ty)
                    .map_err(|message| GenError::new(&schema.file, *line, "list", message))?;
                if element == "u8" {
                    let _ = writeln!(out, "    w.write_bytes(&value.{identifier})?;");
                    if len_field.is_some() {
                        let _ =
                            writeln!(out, "    w.pad((4 - (value.{identifier}.len() % 4)) % 4)?;");
                    }
                } else if schema.struct_fields(ty).is_some() {
                    let _ = writeln!(out, "    for item in &value.{identifier} {{");
                    let _ = writeln!(
                        out,
                        "        encode_{}(&mut w, item)?;",
                        snake_case(&element)
                    );
                    let _ = writeln!(out, "    }}");
                } else {
                    let statement = write_stmt(schema, ty, "*item")
                        .map_err(|message| GenError::new(&schema.file, *line, "list", message))?;
                    let _ = writeln!(out, "    for item in &value.{identifier} {{");
                    let _ = writeln!(out, "        {statement}");
                    let _ = writeln!(out, "    }}");
                }
            }
            _ => {}
        }
    }
    out.push_str("    Ok(w.finish())\n}\n\n");
    Ok(())
}

fn reply_field_names(reply: &[Node], shape: &WireShape) -> String {
    let mut names = Vec::new();
    for node in reply {
        match node {
            Node::Field(field) if !shape.derived.contains(&field.name) => {
                names.push(safe_ident(&field.name))
            }
            Node::List { name, .. } => names.push(safe_ident(name)),
            _ => {}
        }
    }
    names.join(", ")
}

fn reply_fixed_end(schema: &Schema, reply: &[Node]) -> GenResult<usize> {
    let mut total = 8usize;
    let skip = first_data_byte_index(schema, reply);
    for node in &reply[skip..] {
        match node {
            Node::Field(field) => {
                total += schema
                    .fixed_size(&field.ty)
                    .map_err(|message| GenError::new(&schema.file, field.line, "field", message))?;
            }
            Node::Pad(bytes) => total += bytes,
            Node::AlignPad { line, .. } => {
                return Err(GenError::new(
                    &schema.file,
                    *line,
                    "pad",
                    "aligned pad in a selected reply is unsupported",
                ))
            }
            Node::List { .. } => {}
            Node::Switch { .. } => {
                return Err(GenError::new(
                    &schema.file,
                    node_line(node),
                    "switch",
                    "switches in replies are unsupported",
                ))
            }
            Node::Unsupported { .. } => {}
        }
    }
    Ok(total)
}

fn reply_total_expr(schema: &Schema, reply: &[Node]) -> GenResult<String> {
    let fixed = reply_fixed_end(schema, reply)?;
    let mut terms = Vec::new();
    for node in reply {
        if let Node::List {
            ty,
            name,
            len_field,
            line,
            ..
        } = node
        {
            let identifier = safe_ident(name);
            match len_field {
                Some(length) => {
                    let length = safe_ident(length);
                    if rust_type(schema, ty).as_deref() == Ok("u8") {
                        terms.push(format!("{length}.div_ceil(4) * 4"));
                    } else {
                        let element = schema.fixed_size(ty).map_err(|message| {
                            GenError::new(&schema.file, *line, "list", message)
                        })?;
                        terms.push(format!("{length} * {element}"));
                    }
                }
                None => {
                    if rust_type(schema, ty).as_deref() == Ok("u8") {
                        terms.push(format!("value.{identifier}.len()"));
                    } else {
                        let element = schema.fixed_size(ty).map_err(|message| {
                            GenError::new(&schema.file, *line, "list", message)
                        })?;
                        terms.push(format!("value.{identifier}.len() * {element}"));
                    }
                }
            }
        }
    }
    if terms.is_empty() {
        Ok(format!("{}", fixed.max(32)))
    } else {
        Ok(format!(
            "({fixed}){}",
            terms
                .iter()
                .map(|term| format!(" + {term}"))
                .collect::<String>()
        ))
    }
}

fn reply_data_expr(schema: &Schema, reply: &[Node], shape: &WireShape) -> String {
    match reply.first() {
        Some(Node::Field(field))
            if schema.base_type(&field.ty).map(|base| base.size) == Some(1) =>
        {
            if shape.derived.contains(&field.name) {
                let base = schema
                    .base_type(&field.ty)
                    .map(|base| base.size)
                    .unwrap_or(1);
                let cast = match base {
                    1 => " as u8",
                    2 => " as u16",
                    _ => " as u32",
                };
                format!("{}{cast}", safe_ident(&field.name))
            } else {
                format!("value.{}", safe_ident(&field.name))
            }
        }
        _ => "0".to_owned(),
    }
}

fn derived_declarations(
    schema: &Schema,
    reply: &[Node],
    shape: &WireShape,
) -> GenResult<Vec<String>> {
    let mut out = Vec::new();
    for node in reply {
        let Node::Field(field) = node else { continue };
        if !shape.derived.contains(&field.name) {
            continue;
        }
        let Some(list) = find_list(reply, &field.name) else {
            continue;
        };
        let identifier = safe_ident(&field.name);
        out.push(format!(
            "    let {identifier} = value.{}.len();\n",
            safe_ident(list)
        ));
        let base = schema.base_type(&field.ty).ok_or_else(|| {
            GenError::new(
                &schema.file,
                field.line,
                "field",
                "derived field is not an integer",
            )
        })?;
        match base.size {
            1 => out.push(format!(
                "    if {identifier} > u8::MAX as usize {{ return Err(WireError::value_too_large(\"{identifier}\")); }}\n"
            )),
            2 => out.push(format!(
                "    if {identifier} > u16::MAX as usize {{ return Err(WireError::value_too_large(\"{identifier}\")); }}\n"
            )),
            _ => {}
        }
    }
    Ok(out)
}

fn find_list<'a>(nodes: &'a [Node], length_field: &str) -> Option<&'a str> {
    nodes.iter().find_map(|node| match node {
        Node::List {
            name, len_field, ..
        } if len_field.as_deref() == Some(length_field) => Some(name.as_str()),
        _ => None,
    })
}

fn emit_stream(out: &mut String, schema: &Schema, request: &str, field: &str) -> GenResult<()> {
    let definition = schema.requests.get(request).ok_or_else(|| {
        GenError::new(
            &schema.file,
            0,
            "selection",
            format!("stream request `{request}` is not defined"),
        )
    })?;
    let reply = definition.reply.as_ref().expect("validated stream reply");
    let offset = reply_field_offset(schema, reply, field).ok_or_else(|| {
        GenError::new(
            &schema.file,
            definition.line,
            "selection",
            format!("stream field `{field}` has no wire offset"),
        )
    })?;
    let fixed_total = reply_fixed_end(schema, reply)?;
    let _ = writeln!(
        out,
        "pub const {}_TERMINATOR_BYTES: usize = {fixed_total};",
        upper_snake(request)
    );
    let function = format!("is_{}_terminator", snake_case(request));
    let _ = writeln!(
        out,
        "pub fn {function}(frame: &[u8]) -> bool {{\n    frame.len() >= {} && frame[{}] == 0\n}}\n",
        offset + 1,
        offset
    );
    Ok(())
}

fn reply_field_offset(schema: &Schema, reply: &[Node], name: &str) -> Option<usize> {
    let mut offset = 8usize;
    let mut first = true;
    for node in reply {
        match node {
            Node::Field(field) => {
                let size = schema.fixed_size(&field.ty).ok()?;
                let field_offset = if first && size == 1 { 1 } else { offset };
                if !(first && size == 1) {
                    offset += size;
                }
                first = false;
                if field.name == name {
                    return Some(field_offset);
                }
            }
            Node::Pad(bytes) => {
                if !(first && *bytes == 1) {
                    offset += bytes;
                }
                first = false;
            }
            _ => {}
        }
    }
    None
}

fn emit_extension(
    extensions: &[&Schema],
    selected: &[Selected<'_>],
    types: &[BTreeSet<String>],
    enums: &[BTreeSet<String>],
) -> GenResult<String> {
    let mut out = String::new();
    out.push_str("// @generated by xcbproto-gen from the locked xcb-proto schema and the separate extension inputs; do not edit.\n");
    out.push_str("use crate::{ByteOrder, Cursor, WireError, WireResult, Writer};\n\n");
    // Imported core definitions reach every extension schema, so the same type
    // can be collected from more than one input.  Emit it once when both
    // definitions agree; a real conflict still fails generation.
    let mut emitted = BTreeMap::new();
    for (schema, names) in extensions.iter().zip(types) {
        for name in names {
            let mut snippet = String::new();
            if let Some(fields) = schema.struct_fields(name) {
                emit_struct(&mut snippet, schema, name, fields)?;
            } else {
                let single = BTreeSet::from([name.clone()]);
                emit_aliases(&mut snippet, schema, &single)?;
            }
            match emitted.get(name) {
                None => {
                    out.push_str(&snippet);
                    emitted.insert(name.clone(), snippet);
                }
                Some(previous) if previous == &snippet => {}
                Some(_) => {
                    return Err(GenError::new(
                        &schema.file,
                        0,
                        "type",
                        format!("extension type `{name}` conflicts between inputs"),
                    ))
                }
            }
        }
    }
    let mut emitted_enums = BTreeMap::new();
    for (schema, names) in extensions.iter().zip(enums) {
        for name in names {
            let mut snippet = String::new();
            if let Some(items) = schema.enum_items(name) {
                let mut mask = 0u32;
                for item in items {
                    let value = if item.bit {
                        1u32 << item.value
                    } else {
                        item.value
                    };
                    mask |= value;
                    let _ = writeln!(
                        snippet,
                        "pub const {}_{}: u32 = {};",
                        upper_snake(name),
                        upper_snake(&item.name),
                        value
                    );
                }
                let _ = writeln!(
                    snippet,
                    "pub const {}_MASK_DEFINED: u32 = {};",
                    upper_snake(name),
                    mask
                );
            }
            match emitted_enums.get(name) {
                None => {
                    out.push_str(&snippet);
                    emitted_enums.insert(name.clone(), snippet);
                }
                Some(previous) if previous == &snippet => {}
                Some(_) => {
                    return Err(GenError::new(
                        &schema.file,
                        0,
                        "enum",
                        format!("extension enum `{name}` conflicts between inputs"),
                    ))
                }
            }
        }
    }
    for item in selected.iter().filter(|item| item.extension) {
        emit_request(&mut out, item)?;
    }
    Ok(out)
}

fn emit_dispatch(extensions: &[&Schema], selected: &[Selected<'_>]) -> GenResult<String> {
    let mut out = String::new();
    out.push_str("// @generated by xcbproto-gen; codec metadata only, no request handlers.\n\n");
    out.push_str("#[derive(Debug, Clone, Copy, PartialEq, Eq)]\npub struct RequestCodec {\n    pub name: &'static str,\n    pub major_opcode: Option<u16>,\n    pub minor_opcode: Option<u16>,\n    /// The generator emitted a codec only; X11 semantics stay with the host.\n    pub codec_only: bool,\n}\n\n");
    out.push_str("pub static CORE_REQUESTS: &[RequestCodec] = &[\n");
    let mut core_items = selected
        .iter()
        .filter(|item| !item.extension)
        .collect::<Vec<_>>();
    core_items.sort_by_key(|item| item.definition.opcode);
    for item in core_items {
        let _ = writeln!(
            out,
            "    RequestCodec {{ name: \"{}\", major_opcode: Some({}), minor_opcode: None, codec_only: true }},",
            item.definition.name, item.definition.opcode
        );
    }
    out.push_str("];\n\n");
    out.push_str("#[derive(Debug, Clone, Copy, PartialEq, Eq)]\npub struct ExtensionCodec {\n    pub xname: &'static str,\n    pub name: &'static str,\n    pub major_version: u16,\n    pub minor_version: u16,\n    pub requests: &'static [RequestCodec],\n}\n\n");
    let mut groups: Vec<(usize, Vec<&Selected<'_>>)> = Vec::new();
    for item in selected.iter().filter(|item| item.extension) {
        match groups
            .iter_mut()
            .find(|(index, _)| *index == item.schema_index)
        {
            Some((_, requests)) => requests.push(item),
            None => groups.push((item.schema_index, vec![item])),
        }
    }
    if groups.is_empty() {
        out.push_str("pub static EXTENSIONS: &[ExtensionCodec] = &[];\n");
        return Ok(out);
    }
    let mut ordered = Vec::with_capacity(groups.len());
    for (index, requests) in groups {
        let schema = extensions[index];
        let xname = schema.extension_xname.as_deref().ok_or_else(|| {
            GenError::new(
                &schema.file,
                0,
                "xcb",
                "extension input has no `extension-xname` and cannot be advertised",
            )
        })?;
        ordered.push((xname, schema, requests));
    }
    ordered.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
    out.push_str("pub static EXTENSIONS: &[ExtensionCodec] = &[\n");
    for (xname, schema, mut requests) in ordered {
        let name = schema.extension_name.as_deref().unwrap_or(xname);
        out.push_str("    ExtensionCodec {\n");
        let _ = writeln!(out, "        xname: \"{xname}\",");
        let _ = writeln!(out, "        name: \"{name}\",");
        let _ = writeln!(out, "        major_version: {},", schema.major_version);
        let _ = writeln!(out, "        minor_version: {},", schema.minor_version);
        out.push_str("        requests: &[\n");
        requests.sort_by_key(|item| item.definition.opcode);
        for item in requests {
            let _ = writeln!(
                out,
                "            RequestCodec {{ name: \"{}\", major_opcode: None, minor_opcode: Some({}), codec_only: true }},",
                item.definition.name, item.definition.opcode
            );
        }
        out.push_str("        ],\n    },\n");
    }
    out.push_str("];\n");
    Ok(out)
}
