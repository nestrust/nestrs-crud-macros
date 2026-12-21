#![allow(non_snake_case)]

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{
    Attribute, FnArg, ImplItem, ImplItemFn, ItemImpl, ItemStruct, Lit, LitInt, LitStr, Meta,
    Result, Token, Type, parse_macro_input, parse_quote,
};

// Rust cannot coerce &Arc<dyn Trait> directly to &dyn Trait.
// Keep the original borrowing behavior for concrete, possibly unwrapped fields.
fn service_ref(service: &Type) -> TokenStream2 {
    match service {
        Type::TraitObject(_) => quote! { &*self.service },
        Type::Paren(ty) => service_ref(&ty.elem),
        Type::Group(ty) => service_ref(&ty.elem),
        _ => quote! { &self.service },
    }
}

#[proc_macro_attribute]
pub fn Crud(args: TokenStream, input: TokenStream) -> TokenStream {
    let item = parse_macro_input!(input as ItemStruct);
    let options = parse_macro_input!(args as CrudOptionsArgs);
    let bindings = options.model_bindings();
    let ty = &item.ident;
    let (impl_generics, ty_generics, where_clause) = item.generics.split_for_impl();
    let target = options.target.unwrap_or_else(|| ty.to_string());
    let service_binding = match options.service {
        Some(service) => {
            let model = match &options.model {
                Some(ModelArg::Type(model)) => model,
                _ => return syn::Error::new_spanned(ty, "service binding requires a typed model")
                    .to_compile_error().into(),
            };
            if !matches!(&item.fields, syn::Fields::Named(fields) if fields.named.iter().any(|field| field.ident.as_ref().is_some_and(|ident| ident == "service"))) {
                return syn::Error::new_spanned(ty, "service binding requires a named service field")
                    .to_compile_error().into();
            }
            let service_ref = service_ref(&service);
            let (executor, factory) = if options.http {
                (quote!(::crud::NativeCrudServiceExecutor<Self, ::nest_core::HttpError>),
                 quote!(::crud::native_http_crud_service_resource))
            } else {
                (quote!(::crud::NativeCrudServiceExecutor<Self>),
                 quote!(::crud::native_crud_service_resource))
            };
            let default_routes = (!options.native_overrides).then(|| quote! {
                impl #impl_generics ::crud::NativeCrudController for #ty #ty_generics #where_clause {
                    fn register_native_crud_routes() {}
                    fn bind_native_crud_override(self: ::std::sync::Arc<Self>, _: &str)
                        -> Option<::crud::NativeCrudOverride> { None }
                }
            });
            quote! {
                impl #impl_generics ::crud::CrudController<#model> for #ty #ty_generics #where_clause {
                    type Service = #service;
                    fn service(&self) -> &Self::Service { #service_ref }
                }
                #default_routes
                impl #impl_generics #ty #ty_generics #where_clause {
                    pub fn crud_resource() -> ::crud::NativeCrudResource<Self, #executor> {
                         #factory::<Self, #model>(Self::crud_options)
                    }
                }
            }
        }
        None if options.http || options.native_overrides => {
            return syn::Error::new_spanned(ty, "http and native_overrides require a service binding")
                .to_compile_error().into();
        }
        None => quote!(),
    };
    let model = match options.model {
        Some(ModelArg::Type(model)) => quote!(::std::any::type_name::<#model>()),
        Some(ModelArg::Name(model)) => quote!(#model),
        None => quote!(::std::any::type_name::<Self>()),
    };
    let params = options.params.map(|value| quote!(options.params = #value;));
    let routes = options.routes.map(|value| quote!(options.routes = #value;));
    let query = options.query.map(|value| quote!(options.query = #value;));
    let auth = options.auth.map(|value| quote!(merged.auth = #value;));
    let validation = options
        .validation
        .map(|value| quote!(options.validation = Some(#value);));
    let limit = options
        .limit
        .map(|value| quote!(options.query.limit = Some(#value);));
    let max_limit = options
        .max_limit
        .map(|value| quote!(options.query.max_limit = Some(#value);));
    let always_paginate = options
        .always_paginate
        .map(|value| quote!(options.query.always_paginate = #value;));
    let soft_delete = options
        .soft_delete
        .map(|value| quote!(options.query.soft_delete = #value;));

    quote! {
        #item
        #service_binding

        impl #impl_generics #ty #ty_generics #where_clause {
            pub fn crud_options() -> ::crud::MergedCrudOptions {
                let mut options = ::crud::CrudOptions::new(::crud::ModelOptions::new(#model));
                #params
                #routes
                #query
                #validation
                #limit
                #max_limit
                #always_paginate
                #soft_delete
                #[allow(unused_mut)]
                let mut merged: ::crud::MergedCrudOptions = options.into();
                #auth
                #(#bindings)*
                merged
            }

            pub fn register_crud_metadata() {
                ::crud::R::set_crud_options(Self::crud_options(), #target);
            }
        }
    }
    .into()
}

#[proc_macro_attribute]
pub fn CrudAuth(args: TokenStream, input: TokenStream) -> TokenStream {
    let item = parse_macro_input!(input as ItemStruct);
    let options = parse_macro_input!(args as CrudAuthArgs);
    let ty = &item.ident;
    let (impl_generics, ty_generics, where_clause) = item.generics.split_for_impl();
    let target = options.target.unwrap_or_else(|| ty.to_string());
    let property = options
        .property
        .map(|value| quote!(auth.property = Some(#value.to_string());));

    quote! {
        #item

        impl #impl_generics #ty #ty_generics #where_clause {
            pub fn crud_auth_options() -> ::crud::AuthOptions {
                let mut auth = ::crud::AuthOptions::default();
                #property
                auth
            }

            pub fn register_crud_auth_metadata() {
                ::crud::R::set_crud_auth_options(Self::crud_auth_options(), #target);
            }
        }
    }
    .into()
}

#[proc_macro_attribute]
pub fn CrudRoutes(args: TokenStream, input: TokenStream) -> TokenStream {
    let native = parse_macro_input!(args as CrudRoutesArgs).native;
    let mut item = parse_macro_input!(input as ItemImpl);
    if native && item.trait_.is_some() {
        return syn::Error::new_spanned(&item, "native CrudRoutes requires an inherent impl")
            .to_compile_error()
            .into();
    }
    let (impl_generics, _, where_clause) = item.generics.split_for_impl();
    let owner_ty = match item.self_ty.as_ref() {
        Type::Path(path) => path,
        _ => {
            return syn::Error::new_spanned(
                &item.self_ty,
                "CrudRoutes can only decorate impl Type",
            )
            .to_compile_error()
            .into();
        }
    };

    let mut registrations = Vec::new();
    let mut native_bindings = Vec::new();
    for impl_item in item.items.iter_mut() {
        let ImplItem::Fn(method) = impl_item else {
            continue;
        };
        let method_name = method.sig.ident.to_string();
        let guards = method
            .attrs
            .iter()
            .filter(|attr| attr.path().is_ident("cfg"))
            .cloned()
            .collect::<Vec<_>>();
        if native {
            match native_method_binding(method) {
                Ok(Some(binding)) => native_bindings.push(quote! { #(#guards)* { #binding } }),
                Ok(None) => {}
                Err(err) => return err.to_compile_error().into(),
            }
        }
        let mut retained = Vec::new();
        for attr in method.attrs.drain(..) {
            if native && attr_name(&attr).as_deref() == Some("ManualOverride") {
                continue;
            }
            match crud_method_attr(&attr, &method_name) {
                Ok(Some(expr)) => registrations.push(quote! { #(#guards)* { #expr } }),
                Ok(None) => retained.push(attr),
                Err(err) => return err.to_compile_error().into(),
            }
        }
        method.attrs = retained;
        match crud_parameter_attrs(&mut method.sig.inputs, &method_name) {
            Ok(expressions) => registrations.extend(
                expressions
                    .into_iter()
                    .map(|expr| quote! { #(#guards)* { #expr } }),
            ),
            Err(err) => return err.to_compile_error().into(),
        }
    }

    let native_impl = native.then(|| {
        let mut generics = item.generics.clone();
        generics.make_where_clause().predicates.push(parse_quote!(
            #owner_ty: ::std::marker::Send + ::std::marker::Sync + 'static
        ));
        let (native_generics, _, native_where) = generics.split_for_impl();
        quote! {
            impl #native_generics ::crud::NativeCrudController for #owner_ty #native_where {
                fn register_native_crud_routes() {
                    Self::register_crud_routes_metadata();
                }

                fn bind_native_crud_override(
                    self: ::std::sync::Arc<Self>, handler: &str
                ) -> ::std::option::Option<::crud::NativeCrudOverride> {
                    #(#native_bindings)*
                    None
                }
            }
        }
    });
    quote! {
        #item
        #native_impl

        impl #impl_generics #owner_ty #where_clause {
            pub fn register_crud_routes_metadata() {
                let target = ::std::any::type_name::<Self>();
                #(#registrations)*
            }
        }
    }
    .into()
}

#[derive(Default)]
struct CrudRoutesArgs {
    native: bool,
}

impl Parse for CrudRoutesArgs {
    fn parse(input: ParseStream<'_>) -> Result<Self> {
        if input.is_empty() {
            return Ok(Self::default());
        }
        let mode: syn::Ident = input.parse()?;
        if mode != "native" {
            return Err(syn::Error::new_spanned(
                mode,
                "only CrudRoutes(native) is supported",
            ));
        }
        Ok(Self { native: true })
    }
}

fn native_method_binding(method: &ImplItemFn) -> Result<Option<TokenStream2>> {
    let marked: Vec<_> = method
        .attrs
        .iter()
        .filter(|attr| {
            matches!(
                attr_name(attr).as_deref(),
                Some("Override" | "override_route")
            )
        })
        .collect();
    let manual: Vec<_> = method
        .attrs
        .iter()
        .filter(|attr| attr_name(attr).as_deref() == Some("ManualOverride"))
        .collect();
    if marked.len() > 1 || manual.len() > 1 {
        return Err(syn::Error::new_spanned(
            &method.sig,
            "duplicate native override marker",
        ));
    }
    if let Some(attr) = manual.first()
        && (marked.is_empty() || !matches!(attr.meta, Meta::Path(_)))
    {
        return Err(syn::Error::new_spanned(
            attr,
            "ManualOverride takes no arguments and requires Override",
        ));
    }
    let Some(override_attr) = marked.first() else {
        return Ok(None);
    };
    let method_ident = &method.sig.ident;
    let handler = method_ident.to_string();
    if optional_arg::<LitStr>(override_attr)?.is_none() && !has_implicit_native_route(&handler) {
        return Err(syn::Error::new_spanned(
            method_ident,
            "cannot infer this native override route; use Override(\"getOneBase\") or another explicit base name",
        ));
    }
    if !manual.is_empty() {
        return Ok(None);
    }
    if method.sig.asyncness.is_none()
        || !method.sig.generics.params.is_empty()
        || !method.sig.receiver().is_some_and(|r| {
            r.reference.is_some() && r.mutability.is_none() && r.colon_token.is_none()
        })
    {
        return Err(syn::Error::new_spanned(
            &method.sig,
            "native auto-bound overrides require async fn with &self and no method generics; use ManualOverride otherwise",
        ));
    }
    if let Some(attr) = method.attrs.iter().find(|attr| {
        matches!(
            attr_name(attr).as_deref(),
            Some("ParsedRequest" | "parsed_request" | "ParsedBody" | "parsed_body"),
        )
    }) {
        return Err(syn::Error::new_spanned(
            attr,
            "native auto-binding needs ParsedRequest and ParsedBody directly on parameters",
        ));
    }
    let mut arguments = Vec::new();
    for parameter in method.sig.inputs.iter().filter_map(|arg| match arg {
        FnArg::Typed(arg) => Some(arg),
        FnArg::Receiver(_) => None,
    }) {
        let decorations: Vec<_> = parameter
            .attrs
            .iter()
            .filter_map(attr_name)
            .filter(|attr| {
                matches!(
                    attr.as_str(),
                    "ParsedRequest" | "parsed_request" | "ParsedBody" | "parsed_body"
                )
            })
            .collect();
        let argument = match decorations.as_slice() {
            [one] if matches!(one.as_str(), "ParsedRequest" | "parsed_request") => {
                quote! { ::std::convert::Into::into(request) }
            }
            [_] => quote! {
                ::crud::native_crud_json::from_value(body)
                    .map_err(|_| ::crud::create_crud_bad_request_exception())?
            },
            _ => {
                return Err(syn::Error::new_spanned(
                    parameter,
                    "each native override argument needs one ParsedRequest or ParsedBody marker; store services on the controller or use ManualOverride",
                ));
            }
        };
        arguments.push(argument);
    }

    Ok(Some(quote! {
        if handler == #handler {
            let callback: ::crud::NativeCrudOverride = ::std::sync::Arc::new(move |request, body| {
                let controller = ::std::sync::Arc::clone(&self);
                ::std::boxed::Box::pin(async move {
                    let data = controller.#method_ident(#(#arguments),*).await?;
                    ::crud::native_crud_json::to_value(data)
                        .map_err(|_| ::crud::native_crud_response_error())
                })
            });
            return Some(callback);
        }
    }))
}

fn has_implicit_native_route(handler: &str) -> bool {
    let mut segments = handler.split('_');
    let mut inferred = segments.next().unwrap_or_default().to_owned();
    for segment in segments {
        let mut chars = segment.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        inferred.extend(first.to_uppercase());
        inferred.extend(chars);
    }
    matches!(
        inferred.strip_suffix("Base").unwrap_or(&inferred),
        "getMany"
            | "getOne"
            | "createOne"
            | "createMany"
            | "updateOne"
            | "replaceOne"
            | "deleteOne"
            | "recoverOne"
    )
}

fn crud_parameter_attrs(
    inputs: &mut syn::punctuated::Punctuated<FnArg, Token![,]>,
    method_name: &str,
) -> Result<Vec<TokenStream2>> {
    let mut registrations = Vec::new();
    let mut has_parsed_body = false;
    let mut has_parsed_request = false;
    for (index, arg) in inputs
        .iter_mut()
        .filter_map(|arg| match arg {
            FnArg::Typed(arg) => Some(arg),
            FnArg::Receiver(_) => None,
        })
        .enumerate()
    {
        let mut retained = Vec::new();
        for attr in arg.attrs.drain(..) {
            let (registered, decorator, expression) = match attr_name(&attr).as_deref() {
                Some("ParsedRequest" | "parsed_request") => (
                    &mut has_parsed_request,
                    "ParsedRequest",
                    parsed_request_registration(method_name, index),
                ),
                Some("ParsedBody" | "parsed_body") => (
                    &mut has_parsed_body,
                    "ParsedBody",
                    quote!(::crud::parsed_body(target, #method_name, #index);),
                ),
                _ => {
                    retained.push(attr);
                    continue;
                }
            };
            if !matches!(&attr.meta, Meta::Path(_))
                && !matches!(&attr.meta, Meta::List(list) if list.tokens.is_empty())
            {
                return Err(syn::Error::new_spanned(
                    attr,
                    format!("{decorator} on a parameter takes no arguments"),
                ));
            }
            if *registered {
                return Err(syn::Error::new_spanned(
                    attr,
                    format!("only one {decorator} parameter is supported per handler"),
                ));
            }
            *registered = true;
            registrations.push(expression);
        }
        arg.attrs = retained;
    }
    Ok(registrations)
}

fn parsed_request_registration(method_name: &str, index: usize) -> TokenStream2 {
    quote! {
        let args = ::crud::R::set_parsed_request_arg(#index);
        ::crud::R::set_route_args(args, target, #method_name);
    }
}

fn crud_method_attr(attr: &Attribute, method_name: &str) -> Result<Option<TokenStream2>> {
    let Some(name) = attr_name(attr) else {
        return Ok(None);
    };
    let handler = method_name.to_owned();
    let tokens = match name.as_str() {
        "Override" | "override_route" => {
            let route_expr = match optional_arg::<LitStr>(attr)? {
                None => quote!(None),
                Some(route) => {
                    let variant = match route.value().as_str() {
                        "getManyBase" => quote!(GetManyBase),
                        "getOneBase" => quote!(GetOneBase),
                        "createOneBase" => quote!(CreateOneBase),
                        "createManyBase" => quote!(CreateManyBase),
                        "updateOneBase" => quote!(UpdateOneBase),
                        "replaceOneBase" => quote!(ReplaceOneBase),
                        "deleteOneBase" => quote!(DeleteOneBase),
                        "recoverOneBase" => quote!(RecoverOneBase),
                        _ => return Err(syn::Error::new_spanned(route, "unknown CRUD base route")),
                    };
                    quote!(Some(::crud::BaseRouteName::#variant))
                }
            };
            quote!(::crud::override_route(target, #handler, #route_expr);)
        }
        "ParsedBody" | "parsed_body" => {
            let index = decorator_index(attr)?;
            quote!(::crud::parsed_body(target, #handler, #index);)
        }
        "ParsedRequest" | "parsed_request" => {
            let index = decorator_index(attr)?;
            parsed_request_registration(&handler, index)
        }
        "FeatureAction" | "feature_action" => {
            let action = optional_arg::<LitStr>(attr)?
                .ok_or_else(|| syn::Error::new_spanned(attr, "expected a CRUD action string"))?;
            let action_expr = action_expr(&action.value())
                .ok_or_else(|| syn::Error::new_spanned(action, "unknown CRUD action"))?;
            quote!(::crud::R::set_action(#action_expr, target, #handler);)
        }
        _ => return Ok(None),
    };
    Ok(Some(tokens))
}

fn optional_arg<T: Parse>(attr: &Attribute) -> Result<Option<T>> {
    match &attr.meta {
        Meta::Path(_) => Ok(None),
        Meta::List(list) if list.tokens.is_empty() => Ok(None),
        Meta::List(_) => attr.parse_args_with(|input: ParseStream<'_>| {
            let value = input.parse()?;
            if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
            }
            Ok(Some(value))
        }),
        Meta::NameValue(_) => Err(syn::Error::new_spanned(
            attr,
            "use parentheses for decorator arguments",
        )),
    }
}

fn decorator_index(attr: &Attribute) -> Result<usize> {
    optional_arg::<LitInt>(attr)?
        .map(|index| index.base10_parse())
        .transpose()
        .map(|index| index.unwrap_or(0))
}

fn action_expr(action: &str) -> Option<TokenStream2> {
    match action {
        "Read-All" | "ReadAll" | "getManyBase" => Some(quote!(::crud::CrudActions::ReadAll)),
        "Read-One" | "ReadOne" | "getOneBase" => Some(quote!(::crud::CrudActions::ReadOne)),
        "Create-One" | "CreateOne" | "createOneBase" => {
            Some(quote!(::crud::CrudActions::CreateOne))
        }
        "Create-Many" | "CreateMany" | "createManyBase" => {
            Some(quote!(::crud::CrudActions::CreateMany))
        }
        "Update-One" | "UpdateOne" | "updateOneBase" => {
            Some(quote!(::crud::CrudActions::UpdateOne))
        }
        "Replace-One" | "ReplaceOne" | "replaceOneBase" => {
            Some(quote!(::crud::CrudActions::ReplaceOne))
        }
        "Delete-One" | "DeleteOne" | "deleteOneBase" => {
            Some(quote!(::crud::CrudActions::DeleteOne))
        }
        "Recover-One" | "RecoverOne" | "recoverOneBase" => {
            Some(quote!(::crud::CrudActions::RecoverOne))
        }
        _ => None,
    }
}

#[derive(Default)]
struct CrudOptionsArgs {
    dto: Vec<(syn::Ident, Type)>,
    serialize: Vec<(syn::Ident, Type)>,
    swagger: bool,
    swagger_responses: Vec<(syn::Ident, Type)>,
    class_transform_options: Option<syn::Expr>,
    model: Option<ModelArg>,
    target: Option<String>,
    validation: Option<bool>,
    limit: Option<usize>,
    max_limit: Option<usize>,
    always_paginate: Option<bool>,
    soft_delete: Option<bool>,
    params: Option<syn::Expr>,
    routes: Option<syn::Expr>,
    query: Option<syn::Expr>,
    auth: Option<syn::Expr>,
    service: Option<Type>,
    native_overrides: bool,
    http: bool,
}

// Use Rust types so a misspelled DTO fails at the controller declaration.
fn parse_models(
    input: ParseStream<'_>,
    models: &mut Vec<(syn::Ident, Type)>,
    response: bool,
) -> Result<()> {
    let fields;
    syn::braced!(fields in input);
    while !fields.is_empty() {
        let key: syn::Ident = fields.parse()?;
        let name = key.to_string();
        let field = match name.as_str() {
            "create" | "update" | "replace" => key.clone(),
            "get" | "delete" | "recover" if response => key.clone(),
            "getMany" if response => parse_quote!(get_many),
            "createMany" if response => parse_quote!(create_many),
            _ => return Err(syn::Error::new_spanned(key, "invalid CRUD DTO action")),
        };
        if models.iter().any(|(prior, _)| *prior == field) {
            return Err(syn::Error::new_spanned(key, "duplicate CRUD DTO action"));
        }
        fields.parse::<Token![:]>()?;
        models.push((field, fields.parse()?));
        eat_comma(&fields)?;
    }
    Ok(())
}

impl CrudOptionsArgs {
    fn model_bindings(&self) -> Vec<TokenStream2> {
        let mut bindings = Vec::new();
        if let Some(options) = &self.class_transform_options {
            bindings.push(quote!(merged.class_transform_options = Some(#options);));
        }
        for (response, fields) in [(false, &self.dto), (true, &self.serialize)] {
            for (field, ty) in fields {
                let name = quote!(::std::any::type_name::<#ty>().to_owned());
                bindings.push(if response {
                    quote!(merged.serialize.#field = Some(::crud::SerializeTarget::Type(#name));)
                } else {
                    quote!(merged.dto.#field = Some(#name);)
                });
                if response && self.class_transform_options.is_some() {
                    bindings.push(quote! {{
                        static REGISTER: ::std::sync::Once = ::std::sync::Once::new();
                        REGISTER.call_once(<#ty>::register_transformer_metadata);
                    }});
                }
                if self.swagger && !(response && self.swagger_responses.iter().any(|(key, _)| key == field)) {
                    bindings.push(quote! {
                        merged.openapi.insert(
                            ::std::any::type_name::<#ty>(),
                            || (<#ty as ::swagger::ApiSchema>::name().into_owned(),
                                ::swagger::generateSchema::<#ty>()),
                        );
                    });
                }
            }
        }
        for (field, ty) in &self.swagger_responses {
            bindings.push(quote! {
                merged.swagger_responses.#field = Some(::crud::SerializeTarget::Type(
                    ::std::any::type_name::<#ty>().to_owned(),
                ));
                merged.openapi.insert(
                    ::std::any::type_name::<#ty>(),
                    || (<#ty as ::swagger::ApiSchema>::name().into_owned(),
                        ::swagger::generateSchema::<#ty>()),
                );
            });
        }
        bindings
    }
}

enum ModelArg {
    Type(Type),
    Name(String),
}

fn object_syntax(input: ParseStream<'_>) -> Result<bool> {
    if !input.peek(syn::token::Brace) {
        return Ok(false);
    }
    let fork = input.fork();
    let body;
    syn::braced!(body in fork);
    Ok(body.is_empty() || (body.peek(syn::Ident) && body.peek2(Token![:]) && !body.peek2(Token![::])))
}

fn property(input: ParseStream<'_>, seen: &mut Vec<String>) -> Result<syn::Ident> {
    use syn::ext::IdentExt;
    let key = input.call(syn::Ident::parse_any)?;
    if seen.contains(&key.to_string()) {
        return Err(syn::Error::new_spanned(key, "duplicate CRUD option"));
    }
    seen.push(key.to_string());
    input.parse::<Token![:]>()?;
    Ok(key)
}

fn parse_routes(input: ParseStream<'_>) -> Result<syn::Expr> {
    if !object_syntax(input)? {
        return input.parse();
    }
    let body;
    syn::braced!(body in input);
    let mut seen = Vec::new();
    let mut values = Vec::new();
    while !body.is_empty() {
        let key = property(&body, &mut seen)?;
        match key.to_string().as_str() {
            "only" | "exclude" => {
                let items;
                syn::bracketed!(items in body);
                let mut actions = Vec::new();
                while !items.is_empty() {
                    let item: LitStr = items.parse()?;
                    let variant = match item.value().as_str() {
                        "getManyBase" => quote!(GetManyBase),
                        "getOneBase" => quote!(GetOneBase),
                        "createOneBase" => quote!(CreateOneBase),
                        "createManyBase" => quote!(CreateManyBase),
                        "updateOneBase" => quote!(UpdateOneBase),
                        "replaceOneBase" => quote!(ReplaceOneBase),
                        "deleteOneBase" => quote!(DeleteOneBase),
                        "recoverOneBase" => quote!(RecoverOneBase),
                        _ => return Err(syn::Error::new_spanned(item, "unknown CRUD route")),
                    };
                    actions.push(quote!(::crud::BaseRouteName::#variant));
                    eat_comma(&items)?;
                }
                values.push(quote!(routes.#key = vec![#(#actions),*];));
            }
            "deleteOneBase" | "recoverOneBase" => {
                let attrs;
                syn::braced!(attrs in body);
                let field = property(&attrs, &mut Vec::new())?;
                let value = parse_bool(&attrs)?;
                eat_comma(&attrs)?;
                if !attrs.is_empty() {
                    return Err(attrs.error("unexpected route option"));
                }
                match (key.to_string().as_str(), field.to_string().as_str()) {
                    ("deleteOneBase", "returnDeleted") =>
                        values.push(quote!(routes.delete_one_base.return_deleted = #value;)),
                    ("recoverOneBase", "returnRecovered") =>
                        values.push(quote!(routes.recover_one_base.return_recovered = #value;)),
                    _ => return Err(syn::Error::new_spanned(field, "unknown route option")),
                }
            }
            _ => return Err(syn::Error::new_spanned(key, "unknown CRUD routes option")),
        }
        eat_comma(&body)?;
    }
    Ok(parse_quote!({
        let mut routes = ::crud::RoutesOptions::default();
        #(#values)*
        routes
    }))
}

fn parse_params(input: ParseStream<'_>) -> Result<syn::Expr> {
    if !object_syntax(input)? {
        return input.parse();
    }
    let body;
    syn::braced!(body in input);
    let mut seen = Vec::new();
    let mut params = Vec::new();
    while !body.is_empty() {
        let name = property(&body, &mut seen)?.to_string();
        let attrs;
        syn::braced!(attrs in body);
        let mut fields = Vec::new();
        let mut keys = Vec::new();
        while !attrs.is_empty() {
            let key = property(&attrs, &mut keys)?;
            match key.to_string().as_str() {
                "type" => {
                    let kind: LitStr = attrs.parse()?;
                    let variant = match kind.value().as_str() {
                        "uuid" => quote!(Uuid),
                        "number" => quote!(Number),
                        "string" => quote!(String),
                        "boolean" => quote!(Boolean),
                        "date" => quote!(Date),
                        _ => return Err(syn::Error::new_spanned(kind, "unknown parameter type")),
                    };
                    fields.push(quote!(param_type: Some(::crud::ParamOptionType::#variant)));
                }
                "field" => {
                    let value = parse_string(&attrs)?;
                    fields.push(quote!(field: Some(#value.into())));
                }
                "primary" | "disabled" => {
                    let value = parse_bool(&attrs)?;
                    fields.push(quote!(#key: #value));
                }
                _ => return Err(syn::Error::new_spanned(key, "unknown parameter option")),
            }
            eat_comma(&attrs)?;
        }
        params.push(quote!((#name.into(), ::crud::ParamOption {
            #(#fields,)* ..Default::default()
        })));
        eat_comma(&body)?;
    }
    Ok(parse_quote!(::crud::ParamsOptions::from([#(#params),*])))
}

impl Parse for CrudOptionsArgs {
    fn parse(input: ParseStream<'_>) -> Result<Self> {
        let mut options = Self::default();
        while !input.is_empty() {
            let ident: syn::Ident = input.parse()?;
            input.parse::<Token![=]>()?;
            match ident.to_string().as_str() {
                "dto" => parse_models(input, &mut options.dto, false)?,
                "serialize" => parse_models(input, &mut options.serialize, true)?,
                "swagger" => options.swagger = parse_bool(input)?,
                "swaggerResponses" => parse_models(input, &mut options.swagger_responses, true)?,
                "classTransformOptions" => options.class_transform_options = Some(input.parse()?),
                "model" => options.model = Some(parse_model_arg(input)?),
                "http" => options.http = parse_bool(input)?,
                "service" => options.service = Some(input.parse()?),
                "native_overrides" => options.native_overrides = parse_bool(input)?,
                "params" => options.params = Some(parse_params(input)?),
                "routes" => options.routes = Some(parse_routes(input)?),
                "query" => options.query = Some(input.parse()?),
                "auth" => options.auth = Some(input.parse()?),
                "target" => options.target = Some(parse_string(input)?),
                "validation" => options.validation = Some(parse_bool(input)?),
                "limit" => options.limit = Some(parse_usize(input)?),
                "max_limit" | "maxLimit" => options.max_limit = Some(parse_usize(input)?),
                "always_paginate" | "alwaysPaginate" => {
                    options.always_paginate = Some(parse_bool(input)?)
                }
                "soft_delete" | "softDelete" => options.soft_delete = Some(parse_bool(input)?),
                _ => return Err(syn::Error::new_spanned(ident, "unsupported Crud option")),
            }
            eat_comma(input)?;
        }
        if !options.swagger_responses.is_empty() && !options.swagger {
            return Err(input.error("swaggerResponses requires swagger = true"));
        }
        if options.class_transform_options.is_some() && options.serialize.is_empty() {
            return Err(input.error("classTransformOptions requires typed serialize targets"));
        }
        Ok(options)
    }
}

#[derive(Default)]
struct CrudAuthArgs {
    target: Option<String>,
    property: Option<String>,
}

impl Parse for CrudAuthArgs {
    fn parse(input: ParseStream<'_>) -> Result<Self> {
        let mut options = Self::default();
        while !input.is_empty() {
            let ident: syn::Ident = input.parse()?;
            input.parse::<Token![=]>()?;
            match ident.to_string().as_str() {
                "target" => options.target = Some(parse_string(input)?),
                "property" => options.property = Some(parse_string(input)?),
                _ => {
                    return Err(syn::Error::new_spanned(
                        ident,
                        "unsupported CrudAuth option",
                    ));
                }
            }
            eat_comma(input)?;
        }
        Ok(options)
    }
}

fn parse_model_arg(input: ParseStream<'_>) -> Result<ModelArg> {
    if input.peek(Lit) {
        Ok(ModelArg::Name(parse_string(input)?))
    } else {
        Ok(ModelArg::Type(input.parse()?))
    }
}

fn parse_string(input: ParseStream<'_>) -> Result<String> {
    input.parse::<Lit>()?.require_string()
}

fn parse_bool(input: ParseStream<'_>) -> Result<bool> {
    match input.parse::<Lit>()? {
        Lit::Bool(value) => Ok(value.value),
        lit => Err(syn::Error::new_spanned(lit, "expected boolean literal")),
    }
}

fn parse_usize(input: ParseStream<'_>) -> Result<usize> {
    match input.parse::<Lit>()? {
        Lit::Int(value) => value.base10_parse(),
        lit => Err(syn::Error::new_spanned(lit, "expected integer literal")),
    }
}

fn eat_comma(input: ParseStream<'_>) -> Result<()> {
    if !input.is_empty() {
        input.parse::<Token![,]>()?;
    }
    Ok(())
}

trait RequireString {
    fn require_string(self) -> Result<String>;
}

impl RequireString for Lit {
    fn require_string(self) -> Result<String> {
        match self {
            Lit::Str(value) => Ok(value.value()),
            _ => Err(syn::Error::new_spanned(self, "expected string literal")),
        }
    }
}

fn attr_name(attr: &Attribute) -> Option<String> {
    attr.path()
        .segments
        .last()
        .map(|segment| segment.ident.to_string())
}
#[cfg(test)]
mod tests {

    #[test]
    fn native_bindings_accept_typed_arguments_and_manual_escape_hatch() {
        let typed: ImplItemFn = parse_quote! {
            #[Override("createOneBase")]
            async fn create(&self, #[ParsedRequest] request: Request, #[ParsedBody] body: Create) -> Result<Value, Error> { todo!() }
        };
        let tokens = native_method_binding(&typed).unwrap().unwrap().to_string();
        assert!(tokens.contains("from_value"));
        assert!(tokens.contains("Into :: into"));
        let manual: ImplItemFn = parse_quote! {
            #[Override("getOneBase")]
            #[ManualOverride]
            fn custom(&self, extra: Custom) { todo!() }
        };
        assert!(native_method_binding(&manual).unwrap().is_none());
    }

    #[test]
    fn native_bindings_reject_implicit_typos_and_unbound_parameters() {
        for method in [
            parse_quote! { #[Override] async fn typo(&self) { } },
            parse_quote! { #[Override] async fn get_one(&self, input: Value) { } },
            parse_quote! { #[Override] fn get_one(&self) { } },
            parse_quote! { #[Override] #[ParsedRequest(0)] async fn get_one(&self, input: Value) { } },
            parse_quote! { #[ManualOverride] fn unmarked(&self) { } },
        ] {
            assert!(native_method_binding(&method).is_err());
        }
        assert!(has_implicit_native_route("get_one"));
        assert!(has_implicit_native_route("getOneBase"));
    }
    use super::*;
    use syn::{parse_quote, parse_str};

    #[test]
    fn declarative_crud_options_accept_typed_nested_params_and_routes() {
        let options = parse_str::<CrudOptionsArgs>(r#"
            model = Item,
            service = ItemService,
            native_overrides = true,
            params = [("companyId".into(), ParamOption::default()),
                      ("id".into(), ParamOption::primary_number("id"))]
                     .into_iter().collect(),
            routes = RoutesOptions {
                only: vec![BaseRouteName::GetManyBase, BaseRouteName::CreateOneBase],
                ..Default::default()
            },
            query = QueryOptions::default(),
            auth = AuthOptions::default(),
            maxLimit = 50,
        "#).unwrap();
        assert!(options.service.is_some());
        assert!(options.native_overrides);
        assert!(options.params.is_some());
        assert!(options.routes.is_some());
        assert!(options.query.is_some());
        assert!(options.auth.is_some());
        assert_eq!(options.max_limit, Some(50));
        assert!(parse_str::<CrudOptionsArgs>("params = ,").is_err());
    }

    #[test]
    fn defaults_and_argument_aliases_still_work() {
        let options = parse_str::<CrudOptionsArgs>(
            r#"model = "User", maxLimit = 10, alwaysPaginate = true, softDelete = false,"#,
        )
        .unwrap();
        assert!(matches!(
            options.model,
            Some(ModelArg::Name(ref name)) if name == "User"
        ));
        assert_eq!(options.max_limit, Some(10));
        assert_eq!(options.always_paginate, Some(true));
        assert_eq!(options.soft_delete, Some(false));

        let default_body: Attribute = parse_quote!(#[parsed_body]);
        assert_eq!(decorator_index(&default_body).unwrap(), 0);
        let request: Attribute = parse_quote!(#[ParsedRequest(3,)]);
        assert_eq!(decorator_index(&request).unwrap(), 3);
        let route: Attribute = parse_quote!(#[Override("recoverOneBase")]);
        assert!(
            crud_method_attr(&route, "recover")
                .unwrap()
                .unwrap()
                .to_string()
                .contains("RecoverOneBase")
        );
    }

    #[test]
    fn malformed_decorators_do_not_turn_into_default_metadata() {
        for attr in [
            parse_quote!(#[Override("getOenBase")]),
            parse_quote!(#[Override(3)]),
            parse_quote!(#[Override("getOneBase", "getManyBase")]),
            parse_quote!(#[ParsedBody("1")]),
            parse_quote!(#[ParsedBody(-1)]),
            parse_quote!(#[ParsedRequest(1, 2)]),
            parse_quote!(#[FeatureAction]),
            parse_quote!(#[FeatureAction("Read-Two")]),
            parse_quote!(#[ParsedBody = 3]),
        ] {
            assert!(
                crud_method_attr(&attr, "get_one").is_err(),
                "expected invalid input: {}",
                quote!(#attr)
            );
        }
    }

    #[test]
    fn parameter_decorators_infer_indices_without_self() {
        let mut signature: syn::Signature = parse_quote!(
            async fn updateOne(&self, #[ParsedRequest()] request: Request, #[ParsedBody] dto: Dto)
        );
        let regs = crud_parameter_attrs(&mut signature.inputs, "updateOne").unwrap();
        assert_eq!(regs.len(), 2);
        assert!(
            regs[0]
                .to_string()
                .contains("set_parsed_request_arg (0usize)")
        );
        assert!(regs[1].to_string().contains("\"updateOne\" , 1usize"));
        assert!(!quote!(#signature).to_string().contains("Parsed"));
    }

    #[test]
    fn parameter_decorators_reject_explicit_indices_and_duplicates() {
        let mut invalid: syn::Signature = parse_quote!(fn update(#[ParsedBody(1)] dto: Dto));
        assert!(crud_parameter_attrs(&mut invalid.inputs, "update").is_err());
        let mut duplicate: syn::Signature = parse_quote!(
            fn update(#[ParsedRequest] req: Request, #[parsed_request] dup: Request)
        );
        assert!(crud_parameter_attrs(&mut duplicate.inputs, "update").is_err());
    }

    #[test]
    fn struct_decorators_require_commas() {
        assert!(parse_str::<CrudOptionsArgs>("limit = 1 max_limit = 2").is_err());
        assert!(parse_str::<CrudAuthArgs>(r#"target = "Example" property = "user""#).is_err());
    }
}

#[cfg(test)]
#[test]
fn typed_models_are_checked_and_swagger_is_opt_in() {
    let options: CrudOptionsArgs = syn::parse_str(
        "dto = { create: Input, update: Patch }, serialize = { getMany: Page, get: Row }, swagger = true",
    ).unwrap();
    assert_eq!(options.model_bindings().len(), 8);
    assert!(syn::parse_str::<CrudOptionsArgs>("dto = { get: Row }").is_err());
    assert!(syn::parse_str::<CrudOptionsArgs>("serialize = { get: A, get: B }").is_err());
    let plain: CrudOptionsArgs = syn::parse_str("dto = {create: Input}").unwrap();
    assert_eq!(plain.model_bindings().len(), 1);
}

#[cfg(test)]
#[test]
fn http_service_options_preserve_nested_route_and_param_settings() {
    let parsed: CrudOptionsArgs = syn::parse_quote!(
        model = ItemDto, service = Items, http = true,
        routes = { only: ["getManyBase", "deleteOneBase"], deleteOneBase: { returnDeleted: true } },
        params = { id: { field: "id", type: "uuid", primary: true } },
    );
    assert!(parsed.http);
    let routes = parsed.routes.unwrap();
    let params = parsed.params.unwrap();
    assert!(quote!(#routes).to_string().contains("GetManyBase"));
    assert!(quote!(#routes).to_string().contains("return_deleted = true"));
    assert!(quote!(#params).to_string().contains("Uuid"));
    assert!(syn::parse_str::<CrudOptionsArgs>(r#"routes = { only: ["remove"] }"#).is_err());
    assert!(syn::parse_str::<CrudOptionsArgs>("params = { id: { primary: true, primary: false } }").is_err());
}

#[cfg(test)]
#[test]
fn service_fields_borrow_the_declared_contract() {
    let options: CrudOptionsArgs = syn::parse_quote!(
        model = Item, service = dyn NativeCrudService<HttpError>, http = true
    );
    let port = service_ref(&options.service.unwrap());
    assert_eq!(port.to_string(), quote!(&*self.service).to_string());
    let concrete = service_ref(&syn::parse_quote!(ItemsService));
    assert_eq!(concrete.to_string(), quote!(&self.service).to_string());
}

#[test]
fn separates_runtime_dto_from_documented_envelope() {
    let args = syn::parse_str::<CrudOptionsArgs>(
        "serialize = { get: Row }, classTransformOptions = opts(), swaggerResponses = { get: Envelope }, swagger = true",
    ).unwrap();
    let bindings = args.model_bindings();
    let code = quote!(#(#bindings)*).to_string();
    assert!(code.contains("register_transformer_metadata"));
    assert!(code.contains("swagger_responses . get"));
    assert!(code.contains("Envelope as :: swagger :: ApiSchema"));
    assert!(!code.contains("Row as :: swagger :: ApiSchema"));
    assert!(syn::parse_str::<CrudOptionsArgs>("classTransformOptions = opts()").is_err());
    assert!(syn::parse_str::<CrudOptionsArgs>("swaggerResponses = { get: A }").is_err());
}
