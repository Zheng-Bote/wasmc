use proc_macro::TokenStream;
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{
    Expr, ExprLit, FnArg, GenericArgument, Ident, ItemFn, Lit, MetaNameValue, PathArguments,
    ReturnType, Token, Type, parse_macro_input,
};

struct ToolAttrArgs {
    name: Option<String>,
    description: Option<String>,
    access: Option<String>,
    idempotent: bool,
    open_world: bool,
    supports_dry_run: bool,
    requires_approval: bool,
}

impl Parse for ToolAttrArgs {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut args = Self {
            name: None,
            description: None,
            access: None,
            idempotent: false,
            open_world: false,
            supports_dry_run: false,
            requires_approval: false,
        };

        let items = Punctuated::<MetaNameValue, Token![,]>::parse_terminated(input)?;
        for nv in items {
            let key = nv
                .path
                .get_ident()
                .ok_or_else(|| syn::Error::new_spanned(&nv.path, "expected identifier"))?
                .to_string();
            match key.as_str() {
                "name" => args.name = Some(expect_string(&nv.value)?),
                "description" => args.description = Some(expect_string(&nv.value)?),
                "access" => args.access = Some(expect_string(&nv.value)?),
                "idempotent" => args.idempotent = expect_bool(&nv.value)?,
                "open_world" => args.open_world = expect_bool(&nv.value)?,
                "supports_dry_run" => args.supports_dry_run = expect_bool(&nv.value)?,
                "requires_approval" => args.requires_approval = expect_bool(&nv.value)?,
                other => {
                    return Err(syn::Error::new_spanned(
                        nv.path,
                        format!("unknown #[wasmcp_tool] attribute `{other}`"),
                    ));
                }
            }
        }
        Ok(args)
    }
}

fn expect_string(expr: &Expr) -> syn::Result<String> {
    if let Expr::Lit(ExprLit {
        lit: Lit::Str(s), ..
    }) = expr
    {
        Ok(s.value())
    } else {
        Err(syn::Error::new_spanned(expr, "expected string literal"))
    }
}

fn expect_bool(expr: &Expr) -> syn::Result<bool> {
    if let Expr::Lit(ExprLit {
        lit: Lit::Bool(b), ..
    }) = expr
    {
        Ok(b.value())
    } else {
        Err(syn::Error::new_spanned(expr, "expected boolean literal"))
    }
}

/// Annotates a strongly typed Rust tool handler and generates a `<fn_name>_registration()`
/// helper wiring `schemars` Draft 2020-12 JSON Schemas and typed JSON dispatch.
#[proc_macro_attribute]
pub fn wasmcp_tool(attr: TokenStream, item: TokenStream) -> TokenStream {
    let args = parse_macro_input!(attr as ToolAttrArgs);
    let func = parse_macro_input!(item as ItemFn);

    match expand_wasmcp_tool(args, func) {
        Ok(ts) => ts.into(),
        Err(err) => err.to_compile_error().into(),
    }
}

fn expand_wasmcp_tool(args: ToolAttrArgs, func: ItemFn) -> syn::Result<proc_macro2::TokenStream> {
    let fn_ident = &func.sig.ident;
    let tool_name = args.name.unwrap_or_else(|| fn_ident.to_string());
    let description = args.description.ok_or_else(|| {
        syn::Error::new_spanned(
            &func.sig.ident,
            "#[wasmcp_tool] requires `description = \"...\"`",
        )
    })?;
    let access_str = args.access.ok_or_else(|| {
        syn::Error::new_spanned(
            &func.sig.ident,
            "#[wasmcp_tool] requires `access = \"read_only\" | \"mutating\" | \"destructive\"`",
        )
    })?;
    let access_tokens = match access_str.as_str() {
        "read_only" => quote! { ::wasmcp_sdk::AccessLevel::ReadOnly },
        "mutating" => quote! { ::wasmcp_sdk::AccessLevel::Mutating },
        "destructive" => quote! { ::wasmcp_sdk::AccessLevel::Destructive },
        other => {
            return Err(syn::Error::new_spanned(
                &func.sig.ident,
                format!(
                    "invalid `access = \"{other}\"`: expected \"read_only\", \"mutating\", or \"destructive\""
                ),
            ));
        }
    };

    let (takes_ctx, input_ty) = extract_input_type(&func)?;
    let output_ty = extract_ok_output_type(&func.sig.output)?;

    let reg_fn_ident: Ident = format_ident!("{}_registration", fn_ident);
    let idempotent = args.idempotent;
    let open_world = args.open_world;
    let supports_dry_run = args.supports_dry_run;
    let requires_approval = args.requires_approval;

    let call_expr = if takes_ctx {
        quote! { #fn_ident(ctx, typed_input) }
    } else {
        quote! { #fn_ident(typed_input) }
    };

    Ok(quote! {
        #func

        #[allow(dead_code)]
        pub fn #reg_fn_ident() -> ::wasmcp_sdk::ToolRegistration {
            ::wasmcp_sdk::ToolRegistration {
                spec: ::wasmcp_sdk::ToolSpec {
                    name: #tool_name.to_owned(),
                    description: #description.to_owned(),
                    input_schema: ::wasmcp_sdk::schema_for::<#input_ty>(),
                    output_schema: Some(::wasmcp_sdk::schema_for::<#output_ty>()),
                    access_level: #access_tokens,
                    idempotent: #idempotent,
                    open_world: #open_world,
                    supports_dry_run: #supports_dry_run,
                    requires_approval: #requires_approval,
                },
                handler: |ctx: &::wasmcp_sdk::InvocationContext, input_json: &str| {
                    let typed_input: #input_ty = ::wasmcp_sdk::serde_json::from_str(input_json)
                        .map_err(|e| ::wasmcp_sdk::ToolError::permanent(
                            "INVALID_INPUT",
                            format!("failed to deserialize tool arguments: {e}"),
                        ))?;
                    let typed_output: #output_ty = #call_expr?;
                    ::wasmcp_sdk::serde_json::to_string(&typed_output).map_err(|e| {
                        ::wasmcp_sdk::ToolError::permanent(
                            "SERIALIZATION_ERROR",
                            format!("failed to serialize tool output: {e}"),
                        )
                    })
                },
            }
        }
    })
}

fn extract_input_type(func: &ItemFn) -> syn::Result<(bool, Box<Type>)> {
    let inputs: Vec<&FnArg> = func.sig.inputs.iter().collect();
    match inputs.as_slice() {
        [FnArg::Typed(pat_ty)] => Ok((false, pat_ty.ty.clone())),
        [FnArg::Typed(_ctx), FnArg::Typed(pat_ty)] => Ok((true, pat_ty.ty.clone())),
        _ => Err(syn::Error::new_spanned(
            &func.sig.inputs,
            "#[wasmcp_tool] function must accept `(input: T)` or `(ctx: &InvocationContext, input: T)`",
        )),
    }
}

fn extract_ok_output_type(output: &ReturnType) -> syn::Result<Type> {
    let ReturnType::Type(_, ty) = output else {
        return Err(syn::Error::new_spanned(
            output,
            "#[wasmcp_tool] function must return `Result<Output, ToolError>`",
        ));
    };
    if let Type::Path(tp) = ty.as_ref()
        && let Some(last) = tp.path.segments.last()
        && last.ident == "Result"
        && let PathArguments::AngleBracketed(ref angle) = last.arguments
        && let Some(GenericArgument::Type(ok_ty)) = angle.args.first()
    {
        return Ok(ok_ty.clone());
    }
    Err(syn::Error::new_spanned(
        ty,
        "#[wasmcp_tool] return type must be `Result<Output, ToolError>`",
    ))
}
