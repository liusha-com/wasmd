//! Wasmd's outbound DNS, TCP and TLS extension for WASI component guests.
//! Blocking operations yield at the host's asynchronous WASI boundary.
#![cfg(any(test, all(target_os = "wasi", not(target_env = "p1"))))]
use std::io::{self, ErrorKind};

#[cfg(all(target_os = "wasi", not(target_env = "p1")))]
mod guest;
#[cfg(all(target_os = "wasi", not(target_env = "p1")))]
pub use guest::{Stream, dns_txt, mongodb_srv, resolve, wait};

/// One MongoDB SRV answer with its DNS TTL in seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrvRecord {
    /// Lowercase target host name without its trailing dot.
    pub target: String,
    pub port: u16,
    pub ttl: u32,
    pub priority: u16,
    pub weight: u16,
}

fn take<'a>(input: &mut &'a [u8], n: usize) -> io::Result<&'a [u8]> {
    let (value, rest) = input.split_at_checked(n).ok_or(ErrorKind::InvalidData)?;
    *input = rest;
    Ok(value)
}

fn u16_field(input: &mut &[u8]) -> io::Result<u16> {
    Ok(u16::from_le_bytes(take(input, 2)?.try_into().unwrap()))
}

fn bytes<'a>(input: &mut &'a [u8]) -> io::Result<&'a [u8]> {
    let size = u16_field(input)?;
    take(input, usize::from(size))
}

fn decode_srv(mut input: &[u8]) -> io::Result<Vec<SrvRecord>> {
    let mut records = Vec::new();
    while !input.is_empty() {
        let ttl = u32::from_le_bytes(take(&mut input, 4)?.try_into().unwrap());
        let priority = u16_field(&mut input)?;
        let weight = u16_field(&mut input)?;
        let port = u16_field(&mut input)?;
        let name = bytes(&mut input)?;
        if port == 0 || name.is_empty() || name.len() > 253 || !name.is_ascii() {
            return Err(ErrorKind::InvalidData.into());
        }
        records.push(SrvRecord {
            target: std::str::from_utf8(name)
                .map_err(|_| ErrorKind::InvalidData)?
                .to_owned(),
            port,
            ttl,
            priority,
            weight,
        });
    }
    Ok(records)
}

fn decode_txt(mut input: &[u8]) -> io::Result<Vec<Vec<u8>>> {
    let mut records = Vec::new();
    while !input.is_empty() {
        records.push(bytes(&mut input)?.to_vec());
    }
    Ok(records)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncated_service_records_are_rejected() {
        let record = b"\x2c\x01\0\0\x01\0\x02\0\x89\x69\x0e\0db.example.org";
        assert!(decode_srv(&[]).unwrap().is_empty());
        assert_eq!(
            decode_srv(record).unwrap(),
            [SrvRecord {
                target: "db.example.org".into(),
                port: 27017,
                ttl: 300,
                priority: 1,
                weight: 2
            }]
        );
        for n in 1..record.len() {
            assert!(decode_srv(&record[..n]).is_err());
        }
        assert_eq!(decode_srv(&record.repeat(2)).unwrap().len(), 2);
    }

    #[test]
    fn txt_records_preserve_binary_and_empty_values() {
        assert!(decode_txt(&[]).unwrap().is_empty());
        assert_eq!(
            decode_txt(b"\x03\0a\0b\x01\0\xff\0\0").unwrap(),
            [b"a\0b".to_vec(), vec![255], vec![]]
        );
        assert!(decode_txt(b"\x04\0abc").is_err());
        assert!(decode_txt(b"\0").is_err());
    }
}
