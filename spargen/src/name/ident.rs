use proc_macro2::TokenStream;
use quote::ToTokens;

/// A validated Rust identifier. Every `Ident` is a legal Rust identifier — raw-escaped (`r#type`)
/// where that is legal, trailing-underscore otherwise — so codegen can splice it directly.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Ident(String);

impl Ident {
    /// Construct an identifier from already-validated text.
    pub(crate) fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// The identifier text (including any `r#` prefix).
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The identifier as a token, keeping a raw escape (`r#type`) raw.
    pub(crate) fn token(&self) -> proc_macro2::Ident {
        let span = proc_macro2::Span::call_site();
        match self.0.strip_prefix("r#") {
            Some(raw) => proc_macro2::Ident::new_raw(raw, span),
            None => proc_macro2::Ident::new(&self.0, span),
        }
    }
}

impl std::fmt::Display for Ident {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl ToTokens for Ident {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        self.token().to_tokens(tokens);
    }
}
