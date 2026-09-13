//! Authenticated relocation-free native artifacts. No trust key is read from the artifact.
use crate::{
    BACKEND_ID, BACKEND_VERSION, CRANELIFT_VERSION, NativeCacheTrust, NativeError, NativeFunction,
    WasmIntegerType, WasmJitCoverage, WasmJitFunction, WasmJitModule, lower_wasm_function, metered,
    native_error,
};
use ring::{
    rand::SystemRandom,
    signature::{self, KeyPair},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;

const MAGIC: &[u8; 8] = b"WDNATV01";
const MAX_CACHE: usize = 64 * 1024 * 1024;
const MAX_CODE: usize = 1024 * 1024;

/// Compiler signing identity. Debug output and implicit key persistence are deliberately absent.
pub struct CacheSigningKey(signature::Ed25519KeyPair);

impl CacheSigningKey {
    /// Generates an Ed25519 identity and its secret PKCS#8 document for caller-managed storage.
    ///
    /// # Errors
    /// Returns an error if OS randomness or key construction fails.
    pub fn generate() -> Result<(Self, Vec<u8>), NativeError> {
        let document = signature::Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map_err(native_error)?;
        let key = Self::from_pkcs8(document.as_ref())?;
        Ok((key, document.as_ref().to_vec()))
    }

    /// Restores a compiler signing key from a secret PKCS#8 document.
    ///
    /// # Errors
    /// Rejects invalid key material.
    pub fn from_pkcs8(bytes: &[u8]) -> Result<Self, NativeError> {
        signature::Ed25519KeyPair::from_pkcs8(bytes)
            .map(Self)
            .map_err(native_error)
    }

    /// Returns the public identity to pin in the trusted compiler configuration.
    ///
    /// # Panics
    /// Panics if the cryptographic provider violates Ed25519's fixed 32-byte public key size.
    #[must_use]
    pub fn public_key(&self) -> [u8; 32] {
        self.0
            .public_key()
            .as_ref()
            .try_into()
            .expect("Ed25519 public key length")
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Artifact {
    format: u32,
    runtime: String,
    compiler: String,
    backend: u8,
    backend_version: u32,
    metering: u32,
    features: u64,
    target: metered::Target,
    source: String,
    #[serde(deserialize_with = "read_functions")]
    functions: Vec<Option<Code>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Code {
    parameters: u8,
    width: u8,
    ir_digest: String,
    digest: String,
    #[serde(deserialize_with = "read_code")]
    bytes: Vec<u8>,
}

fn bounded_vec<'de, D, T>(deserializer: D, limit: usize) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Visitor<T>(usize, std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Visitor<T> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("bounded native cache array")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            let mut result = Vec::new();
            while let Some(value) = seq.next_element()? {
                if result.len() >= self.0 {
                    return Err(serde::de::Error::custom("native cache array exceeds limit"));
                }
                result.push(value);
            }
            Ok(result)
        }
    }
    deserializer.deserialize_seq(Visitor(limit, std::marker::PhantomData))
}
fn read_functions<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Option<Code>>, D::Error> {
    bounded_vec(d, 100_000)
}
fn read_code<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
    bounded_vec(d, MAX_CODE)
}

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn ir_digest(spec: &NativeFunction) -> String {
    digest(format!("{spec:?}").as_bytes())
}

fn lower(module: &wasmd_types::Module, index: usize) -> Option<(WasmIntegerType, NativeFunction)> {
    let function = module.functions.get(index)?;
    let ty = module
        .types
        .get(usize::try_from(function.type_index.as_u32()).ok()?)?
        .as_function()?;
    lower_wasm_function(index, ty, function)
}

/// Compiles and signs checkpointed native code, bound to the source and execution policy.
/// Only eligible whole functions are cached; other functions retain interpreter/hybrid execution.
///
/// # Errors
/// Returns a compilation or artifact-size error.
pub fn compile_signed_module(
    module: &wasmd_types::Module,
    source: &[u8],
    features: u64,
    metering: u32,
    key: &CacheSigningKey,
) -> Result<Vec<u8>, NativeError> {
    if module.functions.len() > 100_000 {
        return Err(NativeError::new("native cache function limit exceeded"));
    }
    let mut code_size = 0;
    let mut functions = Vec::with_capacity(module.functions.len());
    for index in 0..module.functions.len() {
        let Some((width, spec)) = lower(module, index) else {
            functions.push(None);
            continue;
        };
        let (_, bytes) = metered::compile(&spec)?;
        code_size += bytes.len();
        if code_size > MAX_CACHE / 5 {
            return Err(NativeError::new(
                "native cache aggregate code limit exceeded",
            ));
        }
        if bytes.len() > MAX_CODE {
            return Err(NativeError::new("native function cache too large"));
        }
        functions.push(Some(Code {
            parameters: spec.parameters,
            width: if width == WasmIntegerType::I32 {
                32
            } else {
                64
            },
            ir_digest: ir_digest(&spec),
            digest: digest(&bytes),
            bytes,
        }));
    }
    let artifact = Artifact {
        format: 1,
        runtime: env!("CARGO_PKG_VERSION").into(),
        compiler: CRANELIFT_VERSION.into(),
        backend: BACKEND_ID,
        backend_version: BACKEND_VERSION,
        metering,
        features,
        target: metered::target(&metered::module()?),
        source: digest(source),
        functions,
    };
    sign(&artifact, key)
}

fn sign(artifact: &Artifact, key: &CacheSigningKey) -> Result<Vec<u8>, NativeError> {
    let mut bytes = MAGIC.to_vec();
    serde_json::to_writer(&mut bytes, artifact).map_err(native_error)?;
    if bytes.len() > MAX_CACHE - 64 {
        return Err(NativeError::new("native cache too large"));
    }
    let signature = key.0.sign(&bytes);
    bytes.extend_from_slice(signature.as_ref());
    Ok(bytes)
}

/// Authenticates and loads native code without invoking code generation for cached functions.
/// The original source and validated module must be supplied by the embedding adapter.
/// All compatibility/shape/digest checks finish before executable allocation begins.
///
/// # Errors
/// Rejects invalid signatures, incompatible policy/CPU/versions/source, malformed artifacts,
/// and executable-memory allocation failures. There is no unsigned fallback.
pub fn load_signed_module(
    bytes: &[u8],
    module: &wasmd_types::Module,
    source: &[u8],
    features: u64,
    metering: u32,
    trust: &NativeCacheTrust,
) -> Result<WasmJitModule, NativeError> {
    if bytes.len() < 72 || bytes.len() > MAX_CACHE {
        return Err(NativeError::new("native cache size invalid"));
    }
    let (message, sig) = bytes.split_at(bytes.len() - 64);
    signature::UnparsedPublicKey::new(&signature::ED25519, trust.public_key)
        .verify(message, sig)
        .map_err(|_| NativeError::new("native cache signature invalid"))?;
    if !message.starts_with(MAGIC) {
        return Err(NativeError::new("native cache magic invalid"));
    }
    let artifact: Artifact = serde_json::from_slice(&message[8..]).map_err(native_error)?;
    if artifact.format != 1
        || artifact.runtime != env!("CARGO_PKG_VERSION")
        || artifact.compiler != CRANELIFT_VERSION
        || artifact.backend != BACKEND_ID
        || artifact.backend_version != BACKEND_VERSION
        || artifact.metering != metering
        || artifact.features != features
    {
        return Err(NativeError::new(
            "native cache version or execution policy mismatch",
        ));
    }
    if artifact.source != digest(source) {
        return Err(NativeError::new("native cache source mismatch"));
    }
    if artifact.target != metered::target(&metered::module()?) {
        return Err(NativeError::new(
            "native cache target or CPU features mismatch",
        ));
    }
    if artifact.functions.len() != module.functions.len() {
        return Err(NativeError::new("native cache function count mismatch"));
    }
    for (index, code) in artifact.functions.iter().enumerate() {
        match (code, lower(module, index)) {
            (None, None) => {}
            (Some(code), Some((width, spec)))
                if code.parameters == spec.parameters
                    && code.width
                        == if width == WasmIntegerType::I32 {
                            32
                        } else {
                            64
                        }
                    && code.ir_digest == ir_digest(&spec)
                    && !code.bytes.is_empty()
                    && code.bytes.len() <= MAX_CODE
                    && code.digest == digest(&code.bytes) => {}
            _ => {
                return Err(NativeError::new(
                    "native cache function shape or integrity mismatch",
                ));
            }
        }
    }
    let mut native_functions = 0;
    let mut functions = Vec::with_capacity(artifact.functions.len());
    for (defined_index, code) in artifact.functions.into_iter().enumerate() {
        let compiled = if let Some(code) = code {
            native_functions += 1;
            Some(WasmJitFunction {
                defined_index,
                integer_type: if code.width == 32 {
                    WasmIntegerType::I32
                } else {
                    WasmIntegerType::I64
                },
                function: Arc::new(metered::load(&code.bytes, code.parameters)?),
            })
        } else {
            None
        };
        functions.push(compiled);
    }
    Ok(WasmJitModule {
        coverage: WasmJitCoverage {
            total_functions: functions.len(),
            native_functions,
        },
        functions,
    })
}

#[cfg(test)]
mod tests;
