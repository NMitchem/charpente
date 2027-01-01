//! Shared by `#[table]`, `#[row_shape]`, `#[event]` and `#[job]`: the
//! structural fingerprint over a struct's `(field_name, type tokens)`
//! sequence, computed at expansion time (spec §1). A deliberate, exact
//! duplicate of `charpente_core::migration::fnv1a_hash` — proc-macros run in
//! the host compiler and cannot call core's compiled code.
//! `path_as_written` quotes a path back into a compile-time refusal, from the
//! same rendering.
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use quote::ToTokens;
use syn::Type;

fn fnv1a(bytes: &[u8]) -> u64 {
    const OFFSET: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x100000001b3;
    let mut hash = OFFSET;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// The NUL-separated field fold `compute` hashes (see `compute`), with `GAP`
/// wherever a type names `own`.
fn fold(own: Option<&syn::Ident>, field_idents: &[syn::Ident], field_types: &[Type]) -> String {
    let mut buf = String::new();
    for (ident, ty) in field_idents.iter().zip(field_types) {
        buf.push_str(&ident.to_string());
        buf.push('\0');
        let mut words = Vec::new();
        render(ty.to_token_stream(), &mut words);
        if let Some(own) = own {
            // `#[row_shape]` takes `id: u64` too, for the table's `Id<Widget>`.
            if ident == "id" && words == ["u64"] {
                words = ["Id", "<", &own.to_string(), ">"]
                    .map(str::to_string)
                    .into();
            }
            for word in words.iter_mut().filter(|word| own == word) {
                *word = GAP.to_string();
            }
        }
        buf.push_str(&words.join(" "));
        buf.push('\0');
    }
    buf
}

/// NUL-separated fold so ("ab","c") cannot collide with ("a","bc"). Each type
/// is rendered by `render`, not by `TokenStream`'s `Display`: that printer's
/// spacing is the compiler's and is documented as subject to change, and
/// these hashes are persisted.
pub(crate) fn compute(field_idents: &[syn::Ident], field_types: &[Type]) -> u64 {
    fnv1a(fold(None, field_idents, field_types).as_bytes())
}

/// No token holds one.
const GAP: char = '\u{1}';

/// The fold of a `#[row_shape]` in pieces, cut wherever a type names the
/// struct itself. The table that wrote the rows was another struct, named as
/// the table, so its `id: Id<Widget>` is `id: Id<WidgetV1>` here. Core puts
/// the table's name into the gaps (`migration::shape_fingerprint`), which
/// gives the fold that the table's `#[table]` hashed.
pub(crate) fn fold_around(
    own: &syn::Ident,
    field_idents: &[syn::Ident],
    field_types: &[Type],
) -> Vec<String> {
    let fold = fold(Some(own), field_idents, field_types);
    fold.split(GAP).map(str::to_string).collect()
}

/// Every token as its own word: an identifier, one punctuation character, a
/// literal's source text, or a group's delimiters around its contents. An
/// invisible (`Delimiter::None`) group contributes only its contents.
fn render(tokens: TokenStream, words: &mut Vec<String>) {
    for tree in tokens {
        match tree {
            TokenTree::Group(g) => {
                let (open, close) = match g.delimiter() {
                    Delimiter::Parenthesis => ("(", ")"),
                    Delimiter::Brace => ("{", "}"),
                    Delimiter::Bracket => ("[", "]"),
                    Delimiter::None => ("", ""),
                };
                if !open.is_empty() {
                    words.push(open.to_string());
                }
                render(g.stream(), words);
                if !close.is_empty() {
                    words.push(close.to_string());
                }
            }
            TokenTree::Ident(i) => words.push(i.to_string()),
            TokenTree::Punct(p) => words.push(p.as_char().to_string()),
            TokenTree::Literal(l) => words.push(l.to_string()),
        }
    }
}

/// A path (or a type) as its author wrote it — `crate::tenancy::Org`,
/// `Wrap<Desk>` — for a compile-time refusal that quotes an attribute or a
/// signature back (tenancy-completion plan amendment A8). These are `render`'s
/// words, with a space only between two words that are both identifiers or
/// literals, so the result reads as source. It is never a tenant's identity:
/// that is `Tenant::NAME`, a constant of the compiled type, which expansion
/// cannot read.
pub(crate) fn path_as_written(path: &impl ToTokens) -> String {
    let wordlike = |c: char| c.is_alphanumeric() || c == '_';
    let mut words = Vec::new();
    render(path.to_token_stream(), &mut words);
    let mut out = String::new();
    for word in words {
        if out.ends_with(wordlike) && word.starts_with(wordlike) {
            out.push(' ');
        }
        out.push_str(&word);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use syn::parse_quote;

    /// A8: a refusal quotes the scope path whole, as written. The last
    /// segment alone (`Org`, `Wrap`) is what `route::scope_name` printed,
    /// and it could not tell `billing::Org` from `crm::Org`.
    #[test]
    fn a_path_is_quoted_as_written_not_cut_at_its_last_segment() {
        let cases: [(syn::Path, &str); 4] = [
            (parse_quote!(Org), "Org"),
            (parse_quote!(crate::tenancy::Org), "crate::tenancy::Org"),
            (parse_quote!(Wrap<Desk>), "Wrap<Desk>"),
            (parse_quote!(G<&'static str>), "G<&'static str>"),
        ];
        for (path, written) in cases {
            assert_eq!(path_as_written(&path), written);
        }
    }

    #[test]
    fn compute_is_deterministic_and_order_sensitive() {
        let idents: Vec<syn::Ident> = vec![parse_quote!(a), parse_quote!(b)];
        let types: Vec<Type> = vec![parse_quote!(u32), parse_quote!(String)];
        let fp = compute(&idents, &types);
        assert_eq!(fp, compute(&idents, &types));
        let ridents: Vec<syn::Ident> = vec![parse_quote!(b), parse_quote!(a)];
        let rtypes: Vec<Type> = vec![parse_quote!(String), parse_quote!(u32)];
        assert_ne!(fp, compute(&ridents, &rtypes));
    }

    #[test]
    fn compute_distinguishes_type_changes() {
        let idents: Vec<syn::Ident> = vec![parse_quote!(a)];
        assert_ne!(
            compute(&idents, &[parse_quote!(u32)]),
            compute(&idents, &[parse_quote!(u64)])
        );
    }

    #[test]
    fn render_flattens_invisible_groups_and_keeps_braces() {
        use proc_macro2::{Group, Ident, Punct, Spacing, Span};

        // `Vec < (None-group: u8) >` — the invisible group around `u8` must
        // contribute only its contents, not a pair of delimiter words.
        let none_group = TokenTree::Group(Group::new(
            Delimiter::None,
            TokenStream::from(TokenTree::Ident(Ident::new("u8", Span::call_site()))),
        ));
        let vec_stream: TokenStream = vec![
            TokenTree::Ident(Ident::new("Vec", Span::call_site())),
            TokenTree::Punct(Punct::new('<', Spacing::Alone)),
            none_group,
            TokenTree::Punct(Punct::new('>', Spacing::Alone)),
        ]
        .into_iter()
        .collect();
        let mut words = Vec::new();
        render(vec_stream, &mut words);
        assert_eq!(words, vec!["Vec", "<", "u8", ">"]);

        // A brace group (unlike `None`) renders its own delimiter words.
        let brace_group = TokenTree::Group(Group::new(Delimiter::Brace, TokenStream::new()));
        let mut brace_words = Vec::new();
        render(TokenStream::from(brace_group), &mut brace_words);
        assert_eq!(brace_words, vec!["{", "}"]);
    }

    /// An old shape's fold, with the table's name in its gaps, is the one the
    /// table hashed. Only the struct's own name is replaced, and only whole.
    #[test]
    fn an_old_shape_folds_as_the_table_whose_name_fills_its_gaps() {
        let idents: Vec<syn::Ident> = vec![parse_quote!(id), parse_quote!(parent), parse_quote!(a)];
        let table: Vec<Type> = vec![
            parse_quote!(Id<Note>),
            parse_quote!(Option<Id<Note>>),
            parse_quote!(Id<NoteV10>),
        ];
        let shape: Vec<Type> = vec![
            parse_quote!(Id<NoteV1>),
            parse_quote!(Option<Id<NoteV1>>),
            parse_quote!(Id<NoteV10>),
        ];
        let bare: Vec<Type> = [parse_quote!(u64)]
            .into_iter()
            .chain(shape[1..].to_vec())
            .collect();
        let pieces = fold_around(&parse_quote!(NoteV1), &idents, &shape);
        assert_eq!(pieces.len(), 3);
        assert_eq!(pieces, fold_around(&parse_quote!(NoteV1), &idents, &bare));
        assert_eq!(
            fnv1a(pieces.join("Note").as_bytes()),
            compute(&idents, &table)
        );
        // A shape that already spells the table's own name needs no gap.
        let as_written = fold_around(&parse_quote!(NoteV1), &idents, &table);
        assert_eq!(
            fnv1a(as_written.join("Note").as_bytes()),
            compute(&idents, &table)
        );
    }

    #[test]
    fn compute_hashes_the_rendered_tokens_not_a_printer() {
        let idents: Vec<syn::Ident> = vec![parse_quote!(a), parse_quote!(b)];
        let types: Vec<Type> = vec![
            parse_quote!(std::collections::BTreeMap<String, Vec<(u8, [u16; 2])>>),
            parse_quote!(&'static str),
        ];
        let expected = "a\0std : : collections : : BTreeMap < String , Vec < ( u8 , [ u16 ; 2 ] ) > >\0\
                        b\0& ' static str\0";
        assert_eq!(compute(&idents, &types), fnv1a(expected.as_bytes()));
    }
}
