use bson::{Bson, Document};
use std::io::{self, ErrorKind::InvalidData};

// One OP_MSG body, no compression, sequences, checksums or streamed replies.
const OP_MSG: i32 = 2013;
pub const HEADER: usize = 21;
const MAX_BSON: usize = 16 * 1024 * 1024;

pub fn invalid(message: &'static str) -> io::Error {
    io::Error::new(InvalidData, message)
}

pub fn encode(request: i32, database: &str, mut command: Document) -> io::Result<Vec<u8>> {
    if database.is_empty() || command.is_empty() || command.contains_key("$db") {
        return Err(invalid("expected a database and a command without $db"));
    }
    command.insert("$db", database);
    let mut frame = vec![0; HEADER];
    command
        .to_writer(&mut frame)
        .map_err(|_| invalid("BSON serialization failed"))?;
    if frame.len() > HEADER + MAX_BSON {
        return Err(invalid("command exceeds 16 MiB"));
    }
    let len = (frame.len() as i32).to_le_bytes();
    frame[0..4].copy_from_slice(&len);
    frame[4..8].copy_from_slice(&request.to_le_bytes());
    frame[12..16].copy_from_slice(&OP_MSG.to_le_bytes());
    Ok(frame)
}

pub fn body_len(request: i32, header: &[u8; HEADER]) -> io::Result<usize> {
    let length = i32::from_le_bytes(header[0..4].try_into().unwrap());
    if !(HEADER as i32 + 5..=(HEADER + MAX_BSON) as i32).contains(&length) {
        return Err(invalid("invalid MongoDB reply size"));
    }
    if header[8..12] != request.to_le_bytes() || header[12..16] != OP_MSG.to_le_bytes() {
        return Err(invalid("unexpected MongoDB response ID or opcode"));
    }
    if header[16..18] != [0, 0] || header[20] != 0 {
        return Err(invalid("unsupported MongoDB response flags or section"));
    }
    Ok(length as usize - HEADER)
}

pub fn decode(payload: &[u8]) -> io::Result<Document> {
    if payload.len() < 5 || payload[0..4] != (payload.len() as i32).to_le_bytes() {
        return Err(invalid("invalid BSON reply length"));
    }
    let reply = Document::from_reader(payload).map_err(|_| invalid("invalid BSON reply"))?;
    if !matches!(
        reply.get("ok"),
        Some(Bson::Double(1.0) | Bson::Int32(1) | Bson::Int64(1))
    ) || reply.contains_key("writeErrors")
        || reply.contains_key("writeConcernError")
    {
        let error = reply
            .get_array("writeErrors")
            .ok()
            .and_then(|a| a.first()?.as_document())
            .or_else(|| reply.get_document("writeConcernError").ok())
            .unwrap_or(&reply);
        // Servers may include guest data in errmsg. Surface only the code.
        return Err(io::Error::other(format!(
            "MongoDB command failed (code {})",
            error.get_i32("code").unwrap_or(-1)
        )));
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bson::doc;

    #[test]
    fn op_msg_round_trip_and_bad_headers() {
        let mut frame = encode(8, "test", doc! {"ok": 1.0}).unwrap();
        frame[8..12].copy_from_slice(&8_i32.to_le_bytes());
        let mut header: [u8; HEADER] = frame[..HEADER].try_into().unwrap();
        assert_eq!(body_len(8, &header).unwrap(), frame.len() - HEADER);
        assert_eq!(
            decode(&frame[HEADER..]).unwrap().get_str("$db").unwrap(),
            "test"
        );
        assert!(body_len(7, &header).is_err());
        for index in [3, 12, 16, 20] {
            header[index] ^= 127;
            assert!(body_len(8, &header).is_err());
            header[index] ^= 127;
        }
    }

    #[test]
    fn write_errors_are_not_success() {
        for doc in [
            doc! {"ok": 1.0, "writeErrors": [{"code": 11000, "errmsg": "private"}]},
            doc! {"ok": 1, "writeConcernError": {"code": 64}},
            doc! {"ok": 0.0, "code": 13},
        ] {
            let err = decode(&bson::to_vec(&doc).unwrap()).unwrap_err();
            assert!(!err.to_string().contains("private"));
        }
    }
}
