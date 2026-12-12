//! DNS discovery for explicitly granted `MongoDB` seed names.
use hickory_resolver::{
    TokioResolver,
    config::ResolveHosts,
    net::{DnsError, NetError, NoRecords},
    proto::{
        op::ResponseCode,
        rr::{Name, RData, Record, RecordType},
    },
};
use std::io::{self, ErrorKind};

const MAX_RESPONSE: usize = 64 * 1024;

fn query(host: &str, srv: bool) -> io::Result<(Name, RecordType)> {
    // Always use absolute names. A local DNS search suffix would query a
    // different name from the one authorized by the caller.
    let (name, kind) = if srv {
        (format!("_mongodb._tcp.{host}."), RecordType::SRV)
    } else {
        (format!("{host}."), RecordType::TXT)
    };
    Ok((
        Name::from_ascii(name).map_err(|_| ErrorKind::InvalidInput)?,
        kind,
    ))
}

#[cfg(any(unix, windows))]
fn system_resolver() -> io::Result<TokioResolver> {
    let mut builder = TokioResolver::builder_tokio().map_err(io::Error::other)?;
    builder.options_mut().use_hosts_file = ResolveHosts::Never;
    builder.build().map_err(io::Error::other)
}

#[cfg(not(any(unix, windows)))]
fn system_resolver() -> io::Result<TokioResolver> {
    Err(ErrorKind::Unsupported.into())
}

/// Query the already authorized, canonical base name using the system DNS servers.
pub(crate) async fn lookup(host: &str, srv: bool) -> io::Result<Vec<u8>> {
    let (name, kind) = query(host, srv)?;
    // Loading the platform resolver configuration can involve filesystem I/O.
    let resolver = tokio::task::spawn_blocking(system_resolver).await??;
    resolve(&resolver, name, kind).await
}

async fn resolve(resolver: &TokioResolver, name: Name, kind: RecordType) -> io::Result<Vec<u8>> {
    match resolver.lookup(name, kind).await {
        Ok(answer) => encode(answer.answers(), kind),
        Err(error) if no_records(&error) => Ok(Vec::new()),
        Err(error) => Err(io::Error::other(error)),
    }
}

fn no_records(error: &NetError) -> bool {
    // Only NODATA and NXDOMAIN represent an absent record. Propagate validation
    // and server failures so callers cannot mistake them for empty TXT options.
    matches!(
        error,
        NetError::Dns(DnsError::NoRecordsFound(NoRecords {
            response_code: ResponseCode::NoError | ResponseCode::NXDomain,
            ..
        }))
    )
}

// Records run to the end of the output buffer. Each integer is little-endian.
// SRV: u32 TTL, u16 priority, u16 weight, u16 port, u16 length, target bytes.
// TXT: u16 length, bytes of all strings in this one RR concatenated in order.
fn encode(records: &[Record], kind: RecordType) -> io::Result<Vec<u8>> {
    let mut output = Vec::new();
    for record in records {
        match (kind, &record.data) {
            (RecordType::SRV, RData::SRV(srv)) => {
                // RFC 2782 uses the root label to indicate service unavailability.
                if srv.target.is_root() {
                    continue;
                }
                let name = srv.target.to_ascii().to_ascii_lowercase();
                let target = name.trim_end_matches('.');
                if srv.port == 0
                    || !target.split('.').all(|label| {
                        !label.is_empty()
                            && !label.starts_with('-')
                            && !label.ends_with('-')
                            && label
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                    })
                {
                    return Err(ErrorKind::InvalidData.into());
                }
                let size = u16::try_from(target.len()).map_err(|_| ErrorKind::InvalidData)?;
                if output.len() + 12 + target.len() > MAX_RESPONSE {
                    return Err(ErrorKind::InvalidData.into());
                }
                output.extend(record.ttl.to_le_bytes());
                output.extend(srv.priority.to_le_bytes());
                output.extend(srv.weight.to_le_bytes());
                output.extend(srv.port.to_le_bytes());
                output.extend(size.to_le_bytes());
                output.extend_from_slice(target.as_bytes());
            }
            (RecordType::TXT, RData::TXT(txt)) => {
                let length: usize = txt.txt_data.iter().map(|chunk| chunk.len()).sum();
                let size = u16::try_from(length).map_err(|_| ErrorKind::InvalidData)?;
                if output.len() + 2 + length > MAX_RESPONSE {
                    return Err(ErrorKind::InvalidData.into());
                }
                output.extend(size.to_le_bytes());
                for chunk in &txt.txt_data {
                    output.extend_from_slice(chunk);
                }
            }
            // Ignore CNAME links and address records supplied as additional data.
            _ => {}
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_resolver::proto::rr::rdata::{SRV, TXT};

    fn record(data: RData) -> Record {
        Record::from_rdata(Name::from_ascii("example.org.").unwrap(), 300, data)
    }

    fn txt(chunks: &[&[u8]]) -> RData {
        RData::TXT(TXT::try_new(chunks.iter().copied()).unwrap())
    }

    #[test]
    fn discovery_queries_are_absolute() {
        let (name, kind) = query("db.example.org", true).unwrap();
        assert_eq!(name.to_ascii(), "_mongodb._tcp.db.example.org.");
        assert_eq!(kind, RecordType::SRV);
        let (name, kind) = query("db.example.org", false).unwrap();
        assert_eq!(name.to_ascii(), "db.example.org.");
        assert_eq!(kind, RecordType::TXT);
    }

    #[test]
    fn discovery_over_loopback_uses_only_the_configured_nameserver() {
        use hickory_resolver::{
            config::{NameServerConfig, ResolverConfig},
            net::runtime::TokioRuntimeProvider,
            proto::op::Message,
        };
        use std::time::Duration;
        use tokio::{net::UdpSocket, runtime::Builder, time::timeout};

        let runtime = Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let address = socket.local_addr().unwrap();
            let mut server = NameServerConfig::udp(address.ip());
            server.connections[0].port = address.port();
            let mut config = ResolverConfig::default();
            config.name_servers.push(server);
            let mut builder =
                TokioResolver::builder_with_config(config, TokioRuntimeProvider::default());
            builder.options_mut().use_hosts_file = ResolveHosts::Never;
            let resolver = builder.build().unwrap();
            let server = tokio::spawn(async move {
                let mut packet = [0; 1024];
                for srv in [true, false] {
                    let (len, peer) = socket.recv_from(&mut packet).await.unwrap();
                    let mut reply = Message::from_vec(&packet[..len]).unwrap().into_response();
                    let (name, kind) = query("seed.example.org", srv).unwrap();
                    assert_eq!(reply.queries[0].name, name);
                    assert_eq!(reply.queries[0].query_type, kind);
                    let data = if srv {
                        let target = Name::from_ascii("db.example.org.").unwrap();
                        RData::SRV(SRV::new(1, 2, 27017, target))
                    } else {
                        txt(&[b"a", b"b"])
                    };
                    reply.metadata.recursion_available = true;
                    reply.add_answer(Record::from_rdata(name, 300, data));
                    socket
                        .send_to(&reply.to_vec().unwrap(), peer)
                        .await
                        .unwrap();
                }
            });
            for (srv, expected) in [
                (
                    true,
                    &b"\x2c\x01\0\0\x01\0\x02\0\x89\x69\x0e\0db.example.org"[..],
                ),
                (false, &b"\x02\0ab"[..]),
            ] {
                let (name, kind) = query("seed.example.org", srv).unwrap();
                let answer = timeout(Duration::from_secs(3), resolve(&resolver, name, kind))
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(answer, expected);
            }
            server.await.unwrap();
        });
    }

    #[test]
    fn dns_failures_are_distinct_from_absent_records() {
        for (code, absent) in [
            (ResponseCode::NoError, true),
            (ResponseCode::NXDomain, true),
            (ResponseCode::ServFail, false),
            (ResponseCode::Refused, false),
        ] {
            let error = NoRecords::new(hickory_resolver::proto::op::Query::new(), code);
            assert_eq!(no_records(&error.into()), absent);
        }
        assert!(!no_records(&NetError::Dns(DnsError::DnssecBogus)));
        assert!(!no_records(&NetError::Dns(DnsError::ResponseCode(
            ResponseCode::ServFail,
        ))));
    }

    #[test]
    fn srv_preserves_priority_weight_port_ttl_and_normalizes_host() {
        let target = Name::from_ascii("DB.Example.org.").unwrap();
        let records = [
            record(RData::SRV(SRV::new(0, 0, 0, Name::root()))),
            record(RData::SRV(SRV::new(1, 2, 27017, target))),
        ];
        assert_eq!(
            encode(&records, RecordType::SRV).unwrap(),
            b"\x2c\x01\0\0\x01\0\x02\0\x89\x69\x0e\0db.example.org"
        );
        assert!(encode(&records, RecordType::TXT).unwrap().is_empty());
    }

    #[test]
    fn binary_txt_chunks_join_only_within_each_record_and_output_is_bounded() {
        let records = [record(txt(&[b"a", b"\0b"])), record(txt(&[b"\xff"]))];
        assert_eq!(
            encode(&records, RecordType::TXT).unwrap(),
            b"\x03\0a\0b\x01\0\xff"
        );
        let large = record(txt(&[&[0; 255][..]; 130]));
        assert!(encode(&[large.clone(), large], RecordType::TXT).is_err());
    }
}
