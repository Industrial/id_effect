//! Helpers shared by `#[service]` and `#[derive(RpcErrorUnion)]`.

use proc_macro2::{Span, TokenStream};
use quote::{quote, quote_spanned};
use syn::spanned::Spanned;
use syn::{Attribute, Expr, ExprLit, GenericArgument, Lit, Meta, PathArguments, Type};

/// The reserved failure tags of the 0.12 design note §4 (`id_effect_rpc::wire::RpcFailure`).
pub(crate) const RESERVED_TAGS: [&str; 7] = [
  "InternalError",
  "InvalidInput",
  "DeadlineExceeded",
  "Cancelled",
  "ResourceExhausted",
  "ResumeExpired",
  "Rejected",
];

/// An error whose message ends with a `help:` line (K4: the first error states the fix).
pub(crate) fn error(span: Span, message: impl AsRef<str>, help: impl AsRef<str>) -> syn::Error {
  syn::Error::new(
    span,
    format!("{}\n  help: {}", message.as_ref(), help.as_ref()),
  )
}

/// Where the generated code finds the RPC crates, read from the calling crate's `Cargo.toml`
/// (renamed dependencies included).
///
/// - With the `id_effect_rpc` facade as a dependency, every half names the facade (the 0.13.0
///   expansion), and the server half goes through `id_effect_rpc::__rpc_server_half!`, which
///   drops it when the facade is built without `server`.
/// - Otherwise the contract half names `id_effect_rpc_core` (or a crate that re-exports it at the
///   same paths: `id_effect_rpc_client`, `id_effect_rpc_server`), the client half
///   `id_effect_rpc_client` (or the server, which re-exports it), and the server half
///   `id_effect_rpc_server`; a half whose crate is not a dependency is not emitted.
/// - With none of them found (no `Cargo.toml` to read), the facade.
pub(crate) struct Paths {
  /// The crate of the contract half: `contract`, `wire`, `kinds`, `service::{types, __private}`.
  pub(crate) contract: TokenStream,
  /// The crate of the client half (`RpcTransport`, `call_*`), when it is emitted.
  pub(crate) client: Option<TokenStream>,
  /// The crate of the server half (`RpcGroup`, `RpcServer`, `Router`), when it is emitted.
  pub(crate) server: Option<TokenStream>,
  /// The macro the server half is wrapped in (the facade's `__rpc_server_half`).
  pub(crate) server_gate: Option<TokenStream>,
}

const FACADE: &str = "id_effect_rpc";
const CORE: &str = "id_effect_rpc_core";
const CLIENT: &str = "id_effect_rpc_client";
const SERVER: &str = "id_effect_rpc_server";

/// `::<name>` as the calling crate names the dependency `package` (`None`: not a dependency).
/// The package itself (its examples and doctests) names itself by its crate name too.
fn dependency(package: &str) -> Option<TokenStream> {
  use proc_macro_crate::{FoundCrate, crate_name};
  let name = match crate_name(package).ok()? {
    FoundCrate::Itself => package.to_owned(),
    FoundCrate::Name(name) => name,
  };
  let ident = syn::Ident::new(&name, Span::call_site());
  Some(quote!(::#ident))
}

impl Paths {
  /// Every half through `facade` (the 0.13.0 expansion).
  pub(crate) fn facade(facade: TokenStream) -> Self {
    Self {
      contract: facade.clone(),
      client: Some(facade.clone()),
      server: Some(facade.clone()),
      server_gate: Some(quote!(#facade::__rpc_server_half)),
    }
  }

  /// The paths of the crate being compiled.
  pub(crate) fn find() -> Self {
    if let Some(facade) = dependency(FACADE) {
      return Self::facade(facade);
    }
    let (core, client, server) = (dependency(CORE), dependency(CLIENT), dependency(SERVER));
    match core
      .clone()
      .or_else(|| client.clone())
      .or_else(|| server.clone())
    {
      Some(contract) => Self {
        contract,
        client: client.or_else(|| server.clone()),
        server,
        server_gate: None,
      },
      None => Self::facade(quote!(::id_effect_rpc)),
    }
  }

  /// `<contract>::service`, the contract half's support module.
  pub(crate) fn rt(&self) -> TokenStream {
    let contract = &self.contract;
    quote!(#contract::service)
  }
}

/// `<contract crate>::service`, the runtime support module of the contract half.
pub(crate) fn rt() -> TokenStream {
  Paths::find().rt()
}

/// The last path segment of `ty` and its type arguments (`Option<T>` → `("Option", [T])`).
pub(crate) fn segment(ty: &Type) -> Option<(String, Vec<&Type>)> {
  let Type::Path(path) = ty else {
    return None;
  };
  if path.qself.is_some() {
    return None;
  }
  let last = path.path.segments.last()?;
  let args = match &last.arguments {
    PathArguments::AngleBracketed(args) => args
      .args
      .iter()
      .filter_map(|arg| match arg {
        GenericArgument::Type(ty) => Some(ty),
        _ => None,
      })
      .collect(),
    _ => Vec::new(),
  };
  Some((last.ident.to_string(), args))
}

/// The `WireSchema<T>` expression for `ty`: the built-in types by name, `Option` and `Vec`
/// recursively, anything else through `RpcSchema` (spanned at the type, so a missing Schema is
/// reported there).
pub(crate) fn wire_schema(ty: &Type) -> TokenStream {
  let rt = rt();
  match ty {
    Type::Tuple(tuple) if tuple.elems.is_empty() => quote!(#rt::types::unit()),
    Type::Paren(inner) => wire_schema(&inner.elem),
    Type::Group(inner) => wire_schema(&inner.elem),
    _ => match segment(ty) {
      Some((name, args)) => match (name.as_str(), args.as_slice()) {
        ("String", []) => quote!(#rt::types::string()),
        ("bool", []) => quote!(#rt::types::bool()),
        ("i64", []) => quote!(#rt::types::i64()),
        ("f64", []) => quote!(#rt::types::f64()),
        ("Option", [inner]) => {
          let inner = wire_schema(inner);
          quote!(#rt::types::option(#inner))
        }
        ("Vec", [inner]) => {
          let inner = wire_schema(inner);
          quote!(#rt::types::vec(#inner))
        }
        _ => quote_spanned!(ty.span()=> #rt::types::of::<#ty>()),
      },
      None => quote_spanned!(ty.span()=> #rt::types::of::<#ty>()),
    },
  }
}

/// Whether `ty` is an `Option<_>` (an optional error field).
pub(crate) fn is_option(ty: &Type) -> bool {
  segment(ty).is_some_and(|(name, args)| name == "Option" && args.len() == 1)
}

/// The `///` doc comment of an item, one leading space stripped per line; `None` when empty.
pub(crate) fn docs(attrs: &[Attribute]) -> Option<String> {
  let lines: Vec<String> = attrs
    .iter()
    .filter(|attr| attr.path().is_ident("doc"))
    .filter_map(|attr| match &attr.meta {
      Meta::NameValue(nv) => match &nv.value {
        Expr::Lit(ExprLit {
          lit: Lit::Str(s), ..
        }) => Some(s.value()),
        _ => None,
      },
      _ => None,
    })
    .map(|line| line.strip_prefix(' ').unwrap_or(&line).to_owned())
    .collect();
  let text = lines.join("\n").trim().to_owned();
  (!text.is_empty()).then_some(text)
}

/// Whether `name` is a valid service or procedure name: 1 to 64 of `[A-Za-z0-9_-]`.
pub(crate) fn is_valid_name(name: &str) -> bool {
  !name.is_empty()
    && name.len() <= 64
    && name
      .bytes()
      .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[cfg(test)]
mod tests {
  use super::*;
  use syn::parse_quote;

  fn schema(ty: Type) -> String {
    wire_schema(&ty).to_string().replace(' ', "")
  }

  #[test]
  fn built_in_types_map_by_name_and_others_go_through_rpc_schema() {
    assert!(schema(parse_quote!(())).ends_with("types::unit()"));
    assert!(schema(parse_quote!((String))).ends_with("types::string()"));
    assert!(schema(parse_quote!(std::string::String)).ends_with("types::string()"));
    assert!(schema(parse_quote!(bool)).ends_with("types::bool()"));
    assert!(schema(parse_quote!(i64)).ends_with("types::i64()"));
    assert!(schema(parse_quote!(f64)).ends_with("types::f64()"));
    assert!(
      schema(parse_quote!(Option<Vec<i64>>))
        .contains("types::option(::id_effect_rpc::service::types::vec(")
    );
    assert!(schema(parse_quote!(User)).ends_with("types::of::<User>()"));
    assert!(schema(parse_quote!(Vec<User, Alloc>)).contains("of::<Vec<User,Alloc>>"));
    assert!(schema(parse_quote!(&'static str)).contains("of::<&'staticstr>"));
    assert!(schema(parse_quote!(<T as Tr>::A)).contains("of::<"));
    assert!(schema(parse_quote!(Box<dyn Fn()>)).contains("of::<"));
    assert!(schema(parse_quote!(Foo<'a>)).contains("of::<Foo<'a>>"));
    assert!(schema(parse_quote!(Foo::<i64>)).contains("of::<"));
  }

  #[test]
  fn reserved_tags_are_the_wire_failures() {
    assert_eq!(
      RESERVED_TAGS,
      id_effect_rpc::wire::RpcFailure::RESERVED_TAGS
    );
  }

  #[test]
  fn segments_options_names_and_docs() {
    assert!(segment(&parse_quote!(&str)).is_none());
    assert!(segment(&parse_quote!(<T as Tr>::A)).is_none());
    assert!(segment(&parse_quote!(Foo<'a>)).is_some_and(|(_, args)| args.is_empty()));
    let group = Type::Group(syn::TypeGroup {
      group_token: Default::default(),
      elem: Box::new(parse_quote!(i64)),
    });
    assert!(wire_schema(&group).to_string().contains("i64"));
    assert!(is_option(&parse_quote!(Option<i64>)));
    assert!(!is_option(&parse_quote!(i64)));
    assert!(is_valid_name("greet_v2-x"));
    assert!(!is_valid_name(""));
    assert!(!is_valid_name("a.b"));
    assert!(!is_valid_name(&"a".repeat(65)));
    let item: syn::ItemFn = parse_quote! {
      /// Greets
      ///  someone.
      #[doc(hidden)]
      #[doc = 1]
      fn f() {}
    };
    assert_eq!(docs(&item.attrs).as_deref(), Some("Greets\n someone."));
    let bare: syn::ItemFn = parse_quote!(
      fn f() {}
    );
    assert!(docs(&bare.attrs).is_none());
    assert!(
      error(Span::call_site(), "m", "h")
        .to_string()
        .contains("\n  help: h")
    );
  }

  #[test]
  fn the_facade_names_every_half_and_gates_the_server() {
    let paths = Paths::facade(quote!(::rpc));
    assert_eq!(paths.rt().to_string(), ":: rpc :: service");
    assert_eq!(paths.client.unwrap().to_string(), ":: rpc");
    assert_eq!(paths.server.unwrap().to_string(), ":: rpc");
    assert_eq!(
      paths.server_gate.unwrap().to_string(),
      ":: rpc :: __rpc_server_half"
    );
    // The macros crate's own dev-dependencies include the facade.
    assert_eq!(Paths::find().contract.to_string(), ":: id_effect_rpc");
  }

  #[test]
  fn a_crate_that_is_not_a_dependency_is_not_found() {
    assert!(dependency("id_effect_rpc_no_such_crate").is_none());
    // The macros crate itself (`Itself`) is named by its crate name.
    assert_eq!(
      dependency("id_effect_rpc_macros").unwrap().to_string(),
      ":: id_effect_rpc_macros"
    );
  }
}
