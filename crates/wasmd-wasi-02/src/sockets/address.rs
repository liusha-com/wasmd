//! Canonical WASI socket address representations shared by 0.2 and 0.3.
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6};

use wasmd::CanonicalValue as Value;

fn variant(case: &str, payload: Value) -> Value {
    Value::Variant {
        case: case.into(),
        payload: Some(Box::new(payload)),
    }
}

fn octets(address: Ipv4Addr) -> Value {
    Value::Tuple(address.octets().map(Value::U8).into())
}

fn segments(address: Ipv6Addr) -> Value {
    Value::Tuple(address.segments().map(Value::U16).into())
}

pub(super) fn ip(address: IpAddr) -> Value {
    match address {
        IpAddr::V4(address) => variant("ipv4", octets(address)),
        IpAddr::V6(address) => variant("ipv6", segments(address)),
    }
}

pub(super) fn encode(address: SocketAddr) -> Value {
    let port = ("port".into(), Value::U16(address.port()));
    match address {
        SocketAddr::V4(address) => variant(
            "ipv4",
            Value::Record(vec![port, ("address".into(), octets(*address.ip()))]),
        ),
        SocketAddr::V6(address) => variant(
            "ipv6",
            Value::Record(vec![
                port,
                ("flow-info".into(), Value::U32(address.flowinfo())),
                ("address".into(), segments(*address.ip())),
                ("scope-id".into(), Value::U32(address.scope_id())),
            ]),
        ),
    }
}

pub(super) fn decode(value: &Value) -> Option<SocketAddr> {
    let Value::Variant {
        case,
        payload: Some(payload),
    } = value
    else {
        return None;
    };
    let Value::Record(fields) = payload.as_ref() else {
        return None;
    };
    let field = |name: &str| fields.iter().find(|(key, _)| key == name).map(|(_, v)| v);
    let Value::U16(port) = field("port")? else {
        return None;
    };
    let Value::Tuple(bytes) = field("address")? else {
        return None;
    };
    match case.as_str() {
        "ipv4" if bytes.len() == 4 => {
            let mut octets = [0; 4];
            for (octet, value) in octets.iter_mut().zip(bytes) {
                let Value::U8(byte) = value else { return None };
                *octet = *byte;
            }
            Some(SocketAddr::new(octets.into(), *port))
        }
        "ipv6" if bytes.len() == 8 => {
            let Value::U32(flow) = field("flow-info")? else {
                return None;
            };
            let Value::U32(scope) = field("scope-id")? else {
                return None;
            };
            let mut segments = [0; 8];
            for (segment, value) in segments.iter_mut().zip(bytes) {
                let Value::U16(word) = value else { return None };
                *segment = *word;
            }
            Some(SocketAddr::V6(SocketAddrV6::new(
                segments.into(),
                *port,
                *flow,
                *scope,
            )))
        }
        _ => None,
    }
}
