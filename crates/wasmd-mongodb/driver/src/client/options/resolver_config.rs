/// The host chooses the system resolver on WASI.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolverConfig { pub(crate) inner: () }
