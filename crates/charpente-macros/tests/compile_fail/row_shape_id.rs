//! A `#[row_shape]` says which row its bytes are, so it needs the `id` of the table it was.
use charpente::{Id, row_shape};

#[row_shape(version = 1)]
struct NoId {
    cents: u64,
}

#[row_shape(version = 1)]
struct TextId {
    cents: u64,
    id: String,
}

#[row_shape(version = 1)]
struct TypedId {
    cents: u64,
    id: Id<TypedId>,
}

fn main() {}
