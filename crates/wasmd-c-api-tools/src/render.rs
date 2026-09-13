use std::{collections::BTreeMap, fmt::Write};
use syn::{Attribute, Expr, Fields, FnArg, Item, Lit, Meta, PathArguments, ReturnType, Type};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub struct Rendered {
    pub header: String,
    pub inventory: String,
    pub symbols: Vec<String>,
}

pub const ASSERTIONS: &str = r#"#ifdef __cplusplus
}
#define WASMD_ASSERT(c) static_assert(c, "wasmd ABI layout")
#define WASMD_ALIGN(t) alignof(t)
#else
#define WASMD_ASSERT(c) _Static_assert(c, "wasmd ABI layout")
#define WASMD_ALIGN(t) _Alignof(t)
#endif
WASMD_ASSERT(sizeof(void*) == 8);
WASMD_ASSERT(sizeof(wasmd_val_t) == 16);
WASMD_ASSERT(WASMD_ALIGN(wasmd_val_t) == 8);
WASMD_ASSERT(offsetof(wasmd_val_t, tag) == 0);
WASMD_ASSERT(offsetof(wasmd_val_t, reserved) == 4);
WASMD_ASSERT(offsetof(wasmd_val_t, bits) == 8);
#undef WASMD_ALIGN
#undef WASMD_ASSERT"#;

fn ctype(ty: &Type) -> Result<String> {
    match ty {
        Type::Path(p) if p.qself.is_none() && p.path.segments.len() == 1 => {
            let s = &p.path.segments[0];
            if s.ident == "Option" {
                let PathArguments::AngleBracketed(a) = &s.arguments else {
                    return Err("bad Option".into());
                };
                if a.args.len() == 1
                    && matches!(a.args.first(), Some(syn::GenericArgument::Type(Type::Path(p))) if p.path.is_ident("HostCallback"))
                {
                    return Ok("wasmd_host_callback_t".into());
                }
                return Err("only nullable HostCallback may use Option".into());
            }
            if !matches!(s.arguments, PathArguments::None) {
                return Err("generic ABI type rejected".into());
            }
            Ok(match s.ident.to_string().as_str() {
                "u8" => "uint8_t",
                "u32" => "uint32_t",
                "u64" => "uint64_t",
                "usize" => "size_t",
                "CValue" => "wasmd_val_t",
                _ => return Err("unknown ABI type".into()),
            }
            .into())
        }
        Type::Ptr(p) if matches!(*p.elem, Type::Path(_)) => Ok(format!(
            "{}{} *",
            if p.const_token.is_some() {
                "const "
            } else {
                ""
            },
            ctype(&p.elem)?
        )),
        _ => Err("unsupported ABI shape (references, enums, arrays, nested pointers)".into()),
    }
}
fn result(ty: &ReturnType) -> Result<String> {
    match ty {
        ReturnType::Type(_, ty) => ctype(ty),
        ReturnType::Default => Ok("void".into()),
    }
}
fn abi(abi: Option<&syn::Abi>) -> Result<()> {
    if abi
        .and_then(|a| a.name.as_ref())
        .map(syn::LitStr::value)
        .as_deref()
        != Some("C")
    {
        return Err("ABI must be explicit extern C".into());
    }
    Ok(())
}
fn repr(attrs: &[Attribute], expected: &str) -> Result<()> {
    let found = attrs
        .iter()
        .filter(|a| a.path().is_ident("repr"))
        .collect::<Vec<_>>();
    if found.len() != 1 || found[0].parse_args::<syn::Ident>()? != expected {
        return Err("unexpected repr".into());
    }
    Ok(())
}
fn docs(attrs: &[Attribute]) -> String {
    let mut out = String::new();
    for a in attrs {
        if let Meta::NameValue(n) = &a.meta {
            if n.path.is_ident("doc") {
                if let Expr::Lit(l) = &n.value {
                    if let Lit::Str(s) = &l.lit {
                        writeln!(out, "/* {} */", s.value().trim().replace("*/", "* / ")).unwrap();
                    }
                }
            }
        }
    }
    out
}
fn literal(expr: &Expr) -> Result<u32> {
    let Expr::Lit(e) = expr else {
        return Err("ABI constant must be an integer literal".into());
    };
    let Lit::Int(v) = &e.lit else {
        return Err("non-integer constant".into());
    };
    Ok(v.base10_parse()?)
}

#[allow(clippy::too_many_lines)] // Linear schema walk; unsupported shapes fail closed.
pub fn render(api: &str, ffi: &str) -> Result<Rendered> {
    let source = syn::parse_file(api)?;
    let exports = syn::parse_file(ffi)?;
    let mut header = String::new();
    let mut inventory =
        String::from("wasmd ABI 1.1; 64-bit host; CValue size=16 align=8 offsets=0,4,8\n");
    let value = source
        .items
        .iter()
        .find_map(|i| match i {
            Item::Struct(s) if s.ident == "CValue" => Some(s),
            _ => None,
        })
        .ok_or("CValue missing")?;
    repr(&value.attrs, "C")?;
    let Fields::Named(fields) = &value.fields else {
        return Err("CValue must have named fields".into());
    };
    header += "typedef struct wasmd_val_t {\n";
    for f in &fields.named {
        if f.attrs.iter().any(|a| !a.path().is_ident("doc")) {
            return Err("conditional/annotated field rejected".into());
        }
        writeln!(
            header,
            "    {} {};",
            ctype(&f.ty)?,
            f.ident.as_ref().ok_or("unnamed field")?
        )
        .unwrap();
    }
    header += "} wasmd_val_t;\n";
    inventory += &header;
    let status = source
        .items
        .iter()
        .find_map(|i| match i {
            Item::Enum(s) if s.ident == "Status" => Some(s),
            _ => None,
        })
        .ok_or("Status missing")?;
    repr(&status.attrs, "u32")?;
    for v in &status.variants {
        if !matches!(v.fields, Fields::Unit) {
            return Err("status payload rejected".into());
        }
        let n = literal(&v.discriminant.as_ref().ok_or("implicit status value")?.1)?;
        let name = if v.ident == "Ok" {
            "WASMD_OK".into()
        } else {
            format!("WASMD_ERROR_{}", v.ident.to_string().to_uppercase())
        };
        let line = format!("#define {name} UINT32_C({n})\n");
        header += &line;
        inventory += &line;
    }
    let callback = exports
        .items
        .iter()
        .find_map(|i| match i {
            Item::Type(t) if t.ident == "HostCallback" => Some(t),
            _ => None,
        })
        .ok_or("callback missing")?;
    let Type::BareFn(f) = &*callback.ty else {
        return Err("callback must be bare fn".into());
    };
    abi(f.abi.as_ref())?;
    if f.unsafety.is_none() || f.variadic.is_some() || f.lifetimes.is_some() {
        return Err("callback signature unsupported".into());
    }
    let args = f
        .inputs
        .iter()
        .map(|a| ctype(&a.ty))
        .collect::<Result<Vec<_>>>()?;
    let declaration = format!(
        "typedef {} (WASMD_CALL *wasmd_host_callback_t)({});\n",
        result(&f.output)?,
        args.join(", ")
    );
    header += &docs(&callback.attrs);
    header += &declaration;
    inventory += &declaration;
    let mut functions = BTreeMap::new();
    for item in exports.items {
        let Item::Fn(f) = item else {
            continue;
        };
        if !f.sig.ident.to_string().starts_with("wasmd_v1_") {
            if f.sig.abi.is_some()
                || f.attrs.iter().any(|a| {
                    a.path().is_ident("unsafe")
                        || a.path().is_ident("no_mangle")
                        || a.path().is_ident("export_name")
                })
            {
                return Err("unversioned/unrecognized export".into());
            }
            continue;
        }
        abi(f.sig.abi.as_ref())?;
        if f.sig.variadic.is_some()
            || !f.sig.generics.params.is_empty()
            || f.sig.asyncness.is_some()
            || f.sig.constness.is_some()
        {
            return Err("unsupported exported signature".into());
        }
        let mut no_mangle = false;
        for attr in &f.attrs {
            if attr.path().is_ident("doc") {
                continue;
            }
            if attr.path().is_ident("unsafe") && attr.parse_args::<syn::Ident>()? == "no_mangle" {
                no_mangle = true;
            } else {
                return Err("unsupported export attribute (including cfg/export_name)".into());
            }
        }
        if !no_mangle || !matches!(f.vis, syn::Visibility::Public(_)) {
            return Err("export must be public no_mangle".into());
        }
        let args = f
            .sig
            .inputs
            .iter()
            .map(|a| match a {
                FnArg::Typed(t) => ctype(&t.ty),
                FnArg::Receiver(_) => Err("receiver in ABI".into()),
            })
            .collect::<Result<Vec<_>>>()?;
        if f.sig.ident == "wasmd_v1_abi_version" {
            let [syn::Stmt::Expr(expr, None)] = &f.block.stmts[..] else {
                return Err("version must return a literal".into());
            };
            let line = format!("#define WASMD_ABI_CURRENT UINT32_C({})\n", literal(expr)?);
            header += &line;
            inventory += &line;
        }
        let args = if args.is_empty() {
            "void".into()
        } else {
            args.join(", ")
        };
        let declaration = format!(
            "{} WASMD_CALL {}({args});\n",
            result(&f.sig.output)?,
            f.sig.ident
        );
        if functions
            .insert(f.sig.ident.to_string(), (docs(&f.attrs), declaration))
            .is_some()
        {
            return Err("duplicate export".into());
        }
    }
    if functions.is_empty() {
        return Err("no exports".into());
    }
    let symbols = functions.keys().cloned().collect();
    for (_, (doc, declaration)) in functions {
        header += &doc;
        header += &declaration;
        inventory += &declaration;
    }
    Ok(Rendered {
        header,
        inventory,
        symbols,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const API: &str = include_str!("../../wasmd-c-api/src/api.rs");
    const FFI: &str = include_str!("../../wasmd-c-api/src/ffi.rs");
    #[test]
    fn deterministic() {
        assert_eq!(
            render(API, FFI).unwrap().inventory,
            render(API, FFI).unwrap().inventory
        );
    }
    #[test]
    fn rejects_repr_and_references() {
        assert!(render(&API.replace("repr(C)", "repr(packed)"), FFI).is_err());
        assert!(render(API, &FFI.replace("out: *mut u64", "out: &mut u64")).is_err());
    }
    #[test]
    fn detects_signature_status_layout_and_version_drift() {
        let original = render(API, FFI).unwrap().inventory;
        for (api, ffi) in [
            (API.replace("Fuel = 8", "Fuel = 88"), FFI.into()),
            (
                API.replace("pub reserved: u32", "pub reserved: u64"),
                FFI.into(),
            ),
            (API.into(), FFI.replace("offset: u64", "offset: u32")),
            (API.into(), FFI.replace("0x0001_0001", "0x0001_0002")),
            (
                API.into(),
                FFI.replace("fn(u64, *const CValue", "fn(u32, *const CValue"),
            ),
        ] {
            assert_ne!(render(&api, &ffi).unwrap().inventory, original);
        }
    }
    #[test]
    fn rejects_abi_and_conditional_exports() {
        assert!(render(API, &FFI.replace("extern \"C\"", "extern \"system\"")).is_err());
        assert!(
            render(
                API,
                &FFI.replace("#[unsafe(no_mangle)]", "#[cfg(unix)]\n#[unsafe(no_mangle)]")
            )
            .is_err()
        );
    }
}
