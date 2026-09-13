use crate::{BackendMetadata, Error, Result, WasmFeatures};
use sha2::{Digest, Sha256};

const MAGIC: [u8; 8] = *b"WDCACHE\0";
const COMPONENT_MAGIC: [u8; 8] = *b"WCCACHE\0";
const FORMAT_VERSION: u16 = 2;
const DIGEST_LENGTH: usize = 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Compatibility {
    features: WasmFeatures,
    backend: BackendMetadata,
    metering_version: u32,
}

impl Compatibility {
    pub(crate) const fn new(
        features: WasmFeatures,
        backend: BackendMetadata,
        metering_version: u32,
    ) -> Self {
        Self {
            features,
            backend,
            metering_version,
        }
    }
}

pub(crate) fn encode(wasm: &[u8], compatibility: Compatibility) -> Vec<u8> {
    encode_with_magic(MAGIC, wasm, compatibility)
}

pub(crate) fn encode_component(wasm: &[u8], compatibility: Compatibility) -> Vec<u8> {
    encode_with_magic(COMPONENT_MAGIC, wasm, compatibility)
}

fn encode_with_magic(magic: [u8; 8], wasm: &[u8], compatibility: Compatibility) -> Vec<u8> {
    let mut header = Vec::new();
    push_string(&mut header, env!("CARGO_PKG_VERSION"));
    push_string(&mut header, &cache_target(compatibility.backend));
    header.extend_from_slice(&compatibility.features.bits().to_le_bytes());
    header.push(compatibility.backend.backend().id());
    header.extend_from_slice(&compatibility.backend.version().to_le_bytes());
    header.extend_from_slice(&compatibility.metering_version.to_le_bytes());
    header.extend_from_slice(&u64::try_from(wasm.len()).unwrap_or(u64::MAX).to_le_bytes());

    let mut output = Vec::with_capacity(MAGIC.len() + 6 + header.len() + wasm.len() + 32);
    output.extend_from_slice(&magic);
    output.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    output.extend_from_slice(
        &u32::try_from(header.len())
            .unwrap_or(u32::MAX)
            .to_le_bytes(),
    );
    output.extend_from_slice(&header);
    output.extend_from_slice(wasm);
    let digest = Sha256::digest(&output);
    output.extend_from_slice(&digest);
    output
}

pub(crate) fn decode(cache: &[u8], expected: Compatibility) -> Result<&[u8]> {
    decode_with_magic(MAGIC, cache, expected)
}

pub(crate) fn decode_component(cache: &[u8], expected: Compatibility) -> Result<&[u8]> {
    decode_with_magic(COMPONENT_MAGIC, cache, expected)
}

fn decode_with_magic(magic: [u8; 8], cache: &[u8], expected: Compatibility) -> Result<&[u8]> {
    if cache.len() < MAGIC.len() + 2 + 4 + DIGEST_LENGTH {
        return Err(Error::cache("cache is truncated"));
    }
    let (signed, supplied_digest) = cache.split_at(cache.len() - DIGEST_LENGTH);
    if Sha256::digest(signed).as_slice() != supplied_digest {
        return Err(Error::cache("cache integrity check failed"));
    }

    let mut reader = CacheReader::new(signed);
    if reader.take(magic.len())? != magic {
        return Err(Error::cache("invalid cache magic"));
    }
    let format_version = reader.u16("invalid cache version")?;
    if format_version != FORMAT_VERSION {
        return Err(Error::cache("unsupported cache format version"));
    }
    let header_length = usize::try_from(reader.u32("invalid cache header length")?)
        .map_err(|_| Error::cache("cache header is too large"))?;
    let mut header = CacheReader::new(reader.take(header_length)?);

    if header.string()? != env!("CARGO_PKG_VERSION") {
        return Err(Error::cache("runtime version mismatch"));
    }
    if header.string()? != cache_target(expected.backend) {
        return Err(Error::cache("target platform mismatch"));
    }
    if header.u64("invalid feature profile")? != expected.features.bits() {
        return Err(Error::cache("feature profile mismatch"));
    }
    if header.u8()? != expected.backend.backend().id() {
        return Err(Error::cache("execution backend mismatch"));
    }
    if header.u32("invalid backend version")? != expected.backend.version() {
        return Err(Error::cache("backend version mismatch"));
    }
    if header.u32("invalid metering version")? != expected.metering_version {
        return Err(Error::cache("metering version mismatch"));
    }
    let payload_length = usize::try_from(header.u64("invalid payload length")?)
        .map_err(|_| Error::cache("cache payload is too large"))?;
    if !header.is_empty() {
        return Err(Error::cache("trailing cache header data"));
    }

    let wasm = reader.take(payload_length)?;
    if !reader.is_empty() {
        return Err(Error::cache("trailing cache data"));
    }
    Ok(wasm)
}

fn push_string(output: &mut Vec<u8>, value: &str) {
    output.extend_from_slice(&u16::try_from(value.len()).unwrap_or(u16::MAX).to_le_bytes());
    output.extend_from_slice(value.as_bytes());
}

fn cache_target(backend: BackendMetadata) -> String {
    if backend.is_portable() {
        "portable".into()
    } else {
        format!(
            "{}-{}-{}",
            std::env::consts::ARCH,
            std::env::consts::OS,
            std::env::consts::FAMILY
        )
    }
}

struct CacheReader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> CacheReader<'a> {
    const fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8]> {
        let end = self
            .offset
            .checked_add(length)
            .ok_or_else(|| Error::cache("cache offset overflow"))?;
        let value = self
            .bytes
            .get(self.offset..end)
            .ok_or_else(|| Error::cache("cache is truncated"))?;
        self.offset = end;
        Ok(value)
    }

    fn u8(&mut self) -> Result<u8> {
        self.take(1)?
            .first()
            .copied()
            .ok_or_else(|| Error::cache("cache is truncated"))
    }

    fn u16(&mut self, message: &'static str) -> Result<u16> {
        Ok(u16::from_le_bytes(
            self.take(2)?
                .try_into()
                .map_err(|_| Error::cache(message))?,
        ))
    }

    fn u32(&mut self, message: &'static str) -> Result<u32> {
        Ok(u32::from_le_bytes(
            self.take(4)?
                .try_into()
                .map_err(|_| Error::cache(message))?,
        ))
    }

    fn u64(&mut self, message: &'static str) -> Result<u64> {
        Ok(u64::from_le_bytes(
            self.take(8)?
                .try_into()
                .map_err(|_| Error::cache(message))?,
        ))
    }

    fn string(&mut self) -> Result<&'a str> {
        let length = self.u16("invalid string length")?;
        std::str::from_utf8(self.take(usize::from(length))?)
            .map_err(|_| Error::cache("cache metadata is not UTF-8"))
    }

    const fn is_empty(&self) -> bool {
        self.offset == self.bytes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::{Compatibility, decode, encode};
    use crate::{ErrorKind, ExecutionBackend, WasmFeature, WasmFeatures};
    use sha2::{Digest, Sha256};

    fn compatibility(features: WasmFeatures, metering: u32) -> Compatibility {
        Compatibility::new(features, ExecutionBackend::Interpreter.metadata(), metering)
    }

    fn backend_offsets(cache: &[u8]) -> (usize, usize) {
        let mut offset = 8 + 2 + 4;
        for _ in 0..2 {
            let length = usize::from(u16::from_le_bytes(
                cache[offset..offset + 2].try_into().unwrap(),
            ));
            offset += 2 + length;
        }
        offset += 8;
        (offset, offset + 1)
    }

    fn resign(cache: &mut Vec<u8>) {
        cache.truncate(cache.len() - 32);
        let digest = Sha256::digest(&*cache);
        cache.extend_from_slice(&digest);
    }

    #[test]
    fn cache_rejects_incompatible_feature_and_metering_identity() {
        let baseline = compatibility(WasmFeatures::CORE_3, 1);
        let wasm = b"\0asm\x01\0\0\0";

        let restricted = WasmFeatures::CORE_3.without(WasmFeature::Simd);
        let cache = encode(wasm, compatibility(restricted, 1));
        assert_eq!(
            decode(&cache, baseline).unwrap_err().message(),
            "feature profile mismatch"
        );

        let cache = encode(wasm, compatibility(WasmFeatures::CORE_3, 2));
        assert_eq!(
            decode(&cache, baseline).unwrap_err().message(),
            "metering version mismatch"
        );
    }

    #[test]
    fn cache_rejects_incompatible_format_backend_and_backend_version() {
        let baseline = compatibility(WasmFeatures::CORE_3, 1);
        let wasm = b"\0asm\x01\0\0\0";

        let mut cache = encode(wasm, baseline);
        cache[8..10].copy_from_slice(&1_u16.to_le_bytes());
        resign(&mut cache);
        let error = decode(&cache, baseline).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Cache);
        assert_eq!(error.message(), "unsupported cache format version");

        let mut cache = encode(wasm, baseline);
        let (backend, _) = backend_offsets(&cache);
        cache[backend] = 1;
        resign(&mut cache);
        assert_eq!(
            decode(&cache, baseline).unwrap_err().message(),
            "execution backend mismatch"
        );

        let mut cache = encode(wasm, baseline);
        let (_, backend_version) = backend_offsets(&cache);
        cache[backend_version..backend_version + 4].copy_from_slice(&3_u32.to_le_bytes());
        resign(&mut cache);
        assert_eq!(
            decode(&cache, baseline).unwrap_err().message(),
            "backend version mismatch"
        );
    }

    #[test]
    fn cache_parser_rejects_every_truncation_and_oversized_header() {
        let baseline = compatibility(WasmFeatures::CORE_3, 1);
        let cache = encode(b"\0asm\x01\0\0\0", baseline);
        for length in 0..cache.len() {
            assert!(
                decode(&cache[..length], baseline).is_err(),
                "length {length}"
            );
        }

        let mut oversized = cache;
        oversized[10..14].copy_from_slice(&u32::MAX.to_le_bytes());
        resign(&mut oversized);
        assert_eq!(
            decode(&oversized, baseline).unwrap_err().message(),
            "cache is truncated"
        );
    }
}
