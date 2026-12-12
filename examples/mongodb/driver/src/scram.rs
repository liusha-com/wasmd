//! MongoDB SCRAM-SHA-256. All client proofs and server verification stay in Wasm.
use crate::wire::invalid;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::io;

fn mac(key: &[u8], input: &[u8]) -> Hmac<Sha256> {
    let mut hmac = Hmac::new_from_slice(key).expect("HMAC accepts any key length");
    hmac.update(input);
    hmac
}

pub fn first(user: &str, nonce: &str) -> String {
    let user = user.replace('=', "=3D").replace(',', "=2C");
    format!("n={user},r={nonce}")
}

fn base64(value: &str) -> io::Result<Vec<u8>> {
    STANDARD
        .decode(value)
        .map_err(|_| invalid("invalid SCRAM base64"))
}

pub fn proof(
    password: &str,
    nonce: &str,
    first_bare: &str,
    challenge: &str,
) -> io::Result<(String, Hmac<Sha256>)> {
    let mut fields = challenge.split(',');
    let mut next = |prefix: &str| {
        fields
            .next()
            .and_then(|s| s.strip_prefix(prefix))
            .ok_or_else(|| invalid("invalid SCRAM challenge"))
    };
    let combined = next("r=")?;
    if !combined.starts_with(nonce)
        || combined.len() <= nonce.len()
        || !combined.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(invalid("invalid SCRAM nonce"));
    }
    let salt = base64(next("s=")?)?;
    let count: u32 = next("i=")?
        .parse()
        .map_err(|_| invalid("invalid SCRAM iterations"))?;
    if fields.next().is_some() || salt.is_empty() || !(4096..=1_000_000).contains(&count) {
        return Err(invalid("unsupported SCRAM challenge"));
    }
    let password =
        stringprep::saslprep(password).map_err(|_| invalid("password failed SASLprep"))?;
    let mut salted = [0; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, count, &mut salted);
    let final_bare = format!("c=biws,r={combined}");
    let transcript = format!("{first_bare},{challenge},{final_bare}");
    let mut proof = mac(&salted, b"Client Key").finalize().into_bytes();
    let stored = Sha256::digest(proof);
    let signature = mac(&stored, transcript.as_bytes()).finalize().into_bytes();
    for (target, value) in proof.iter_mut().zip(signature) {
        *target ^= value;
    }
    let server = mac(&salted, b"Server Key").finalize().into_bytes();
    Ok((
        format!("{final_bare},p={}", STANDARD.encode(proof)),
        mac(&server, transcript.as_bytes()),
    ))
}

pub fn verify(server: Hmac<Sha256>, response: &str) -> io::Result<()> {
    let encoded = response
        .strip_prefix("v=")
        .ok_or_else(|| invalid("SCRAM login rejected"))?;
    server
        .verify_slice(&base64(encoded)?)
        .map_err(|_| invalid("SCRAM server proof mismatch"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc_7677_section_3() {
        let nonce = "rOprNGfwEbeRWgbNEkqO";
        let challenge = "r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096";
        let (message, expected) = proof("pencil", nonce, &first("user", nonce), challenge).unwrap();
        assert!(message.ends_with(",p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ="));
        assert!(verify(expected.clone(), "v=AAAA").is_err());
        verify(expected, "v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=").unwrap();
    }

    #[test]
    fn rejects_replayed_nonce_or_low_iteration_count() {
        assert_eq!(first("a=b,c", "x"), "n=a=3Db=2Cc,r=x");
        for challenge in [
            "r=x,s=cw==,i=4096",
            "r=xyz,s=cw==,i=1",
            "r=xyz,s=cw==,i=4294967295",
        ] {
            assert!(proof("pw", "x", "n=user,r=x", challenge).is_err());
        }
    }
}
