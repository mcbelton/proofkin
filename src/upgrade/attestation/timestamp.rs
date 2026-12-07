//! Checks an RFC 3161 timestamp: a trusted timestamp authority signed that a signature existed
//! at a time. Rekor v2 entries carry no time of their own, so a bundle's time comes from these.

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256, Sha384, Sha512};

use super::{
    Certificate, ECDSA_SHA256, ECDSA_SHA384, ED25519, GENERALIZED_TIME, INTEGER, OCTET_STRING, OID,
    Reader, SEQUENCE, SET, SUBJECT_KEY_ID, TrustRoot, Validity, log_time, parse_time, single,
    unknown, verifies,
};

/// CMS's `[0]`: SignedData's certificates, a SignerInfo's signed attributes, and explicit
/// content.
const CONTEXT_0: u8 = 0xa0;
/// CMS's `[1]`: SignedData's CRLs and a SignerInfo's unsigned attributes.
const CONTEXT_1: u8 = 0xa1;
/// A SignerInfo naming its certificate by subject key identifier, `[0]` IMPLICIT.
const KEY_ID: u8 = 0x80;

const SIGNED_DATA: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x07\x02";
const TST_INFO: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x09\x10\x01\x04";
const CONTENT_TYPE: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x09\x03";
const MESSAGE_DIGEST: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x09\x04";
const SHA256: &[u8] = b"\x60\x86\x48\x01\x65\x03\x04\x02\x01";
const SHA384: &[u8] = b"\x60\x86\x48\x01\x65\x03\x04\x02\x02";
const SHA512: &[u8] = b"\x60\x86\x48\x01\x65\x03\x04\x02\x03";
/// id-ecPublicKey, which some signers give as their signature algorithm.
const EC_PUBLIC_KEY: &[u8] = b"\x06\x07\x2a\x86\x48\xce\x3d\x02\x01";
/// The OIDs of rsaEncryption and the RSA signature algorithms start so.
const RSA: &[u8] = b"\x06\x09\x2a\x86\x48\x86\xf7\x0d\x01\x01";
/// RSA PKCS #1 v1.5 signature algorithms, as AlgorithmIdentifier contents.
const RSA_SHA256: &[u8] = b"\x06\x09\x2a\x86\x48\x86\xf7\x0d\x01\x01\x0b\x05\x00";
const RSA_SHA384: &[u8] = b"\x06\x09\x2a\x86\x48\x86\xf7\x0d\x01\x01\x0c\x05\x00";
const RSA_SHA512: &[u8] = b"\x06\x09\x2a\x86\x48\x86\xf7\x0d\x01\x01\x0d\x05\x00";

/// Verifies `token`, a DER TimeStampResp or TimeStampToken, as a timestamp of `signature` by a
/// timestamp authority in `trust`. Returns the time it gives, in seconds since the Unix epoch.
/// Fails with [`super::Unknown`] when its signer isn't one of `trust`'s authorities.
pub(super) fn verify(token: &[u8], signature: &[u8], trust: &TrustRoot) -> Result<i64> {
    let stamp = Stamp::parse(token).context("it isn't an RFC 3161 timestamp")?;
    ensure!(
        stamp.imprint == hash(stamp.imprint_alg, signature)?,
        "it is for another signature"
    );
    let named = |certificate: &Certificate<'_>| match &stamp.signer {
        Signer::Issued { issuer, serial } => {
            certificate.issuer == *issuer && certificate.serial == *serial
        }
        Signer::KeyId(id) => certificate
            .extension(SUBJECT_KEY_ID)
            .and_then(|value| single(value, OCTET_STRING).ok())
            .is_some_and(|key_id| key_id.contents == *id),
    };
    let (authority, certificate) = trust
        .timestamp_authorities
        .iter()
        .find_map(|authority| {
            let certificate = Certificate::parse(&authority.chain[0]).ok()?;
            named(&certificate).then_some((authority, certificate))
        })
        .ok_or_else(|| unknown("its timestamp authority isn't one this proofkin knows"))?;
    let algorithm = cms_signature_algorithm(stamp.signature_alg, stamp.digest_alg)
        .context("its signature algorithm isn't supported")?;
    ensure!(
        verifies(
            certificate.key_alg,
            certificate.key,
            algorithm,
            &stamp.signed_attributes,
            stamp.signature,
        ),
        "its signature doesn't verify with its timestamp authority's key"
    );
    let certified = Validity {
        start: certificate.not_before,
        end: Some(certificate.not_after),
    };
    for (whose, valid) in [
        (
            "its timestamp authority's certificate's validity",
            certified,
        ),
        (
            "the period this proofkin trusts its timestamp authority for",
            authority.valid,
        ),
    ] {
        ensure!(
            valid.contains(stamp.time),
            "it was signed at {}, outside {whose}",
            log_time(stamp.time)
        );
    }
    Ok(stamp.time)
}

/// Who signed a timestamp, as its SignerInfo names them.
enum Signer<'a> {
    /// Their certificate's issuer (a DER Name) and serial number's INTEGER contents.
    Issued { issuer: &'a [u8], serial: &'a [u8] },
    /// Their certificate's subject key identifier.
    KeyId(&'a [u8]),
}

/// The parts of a timestamp these checks read.
struct Stamp<'a> {
    signer: Signer<'a>,
    /// What the signature signs: the signed attributes, DER-encoded as a SET.
    signed_attributes: Vec<u8>,
    digest_alg: &'a [u8],
    signature_alg: &'a [u8],
    signature: &'a [u8],
    imprint_alg: &'a [u8],
    imprint: &'a [u8],
    time: i64,
}

impl<'a> Stamp<'a> {
    fn parse(token: &'a [u8]) -> Result<Self> {
        let mut outer = Reader(single(token, SEQUENCE)?.contents);
        let first = outer.element()?;
        // A TimeStampResp holds its status, then its token, a ContentInfo.
        let content_info = if first.tag == SEQUENCE {
            let status = Reader(first.contents).expect(INTEGER)?.contents;
            ensure!(
                matches!(status, [0 | 1]),
                "its timestamp authority didn't grant it"
            );
            let token = outer.expect(SEQUENCE)?;
            outer.finish()?;
            token.contents
        } else {
            single(token, SEQUENCE)?.contents
        };
        let mut info = Reader(content_info);
        ensure!(
            info.expect(OID)?.contents == SIGNED_DATA,
            "it isn't CMS signed data"
        );
        let signed_data = single(info.expect(CONTEXT_0)?.contents, SEQUENCE)?;
        info.finish()?;

        let mut fields = Reader(signed_data.contents);
        fields.expect(INTEGER)?;
        fields.expect(SET)?;
        let mut content = Reader(fields.expect(SEQUENCE)?.contents);
        ensure!(
            content.expect(OID)?.contents == TST_INFO,
            "it holds no TSTInfo"
        );
        let tst_info = single(content.expect(CONTEXT_0)?.contents, OCTET_STRING)?.contents;
        content.finish()?;
        fields.optional(CONTEXT_0)?;
        fields.optional(CONTEXT_1)?;
        let signer_info = single(fields.expect(SET)?.contents, SEQUENCE)
            .context("it doesn't have exactly one signer")?;
        fields.finish()?;

        let mut fields = Reader(signer_info.contents);
        fields.expect(INTEGER)?;
        let id = fields.element()?;
        let signer = match id.tag {
            SEQUENCE => {
                let mut id = Reader(id.contents);
                let issuer = id.expect(SEQUENCE)?.raw;
                let serial = id.expect(INTEGER)?.contents;
                id.finish()?;
                Signer::Issued { issuer, serial }
            }
            KEY_ID => Signer::KeyId(id.contents),
            _ => anyhow::bail!("its signer isn't named"),
        };
        let digest_alg = algorithm(fields.expect(SEQUENCE)?.contents)?;
        let attributes = fields
            .optional(CONTEXT_0)?
            .context("it has no signed attributes")?;
        let signature_alg = fields.expect(SEQUENCE)?.contents;
        let signature = fields.expect(OCTET_STRING)?.contents;
        fields.optional(CONTEXT_1)?;
        fields.finish()?;

        let mut content_type = false;
        let mut digest = None;
        let mut list = Reader(attributes.contents);
        while !list.is_empty() {
            let mut attribute = Reader(list.expect(SEQUENCE)?.contents);
            let oid = attribute.expect(OID)?.contents;
            let values = attribute.expect(SET)?.contents;
            match oid {
                CONTENT_TYPE => content_type = single(values, OID)?.contents == TST_INFO,
                MESSAGE_DIGEST => digest = Some(single(values, OCTET_STRING)?.contents),
                _ => {}
            }
        }
        ensure!(content_type, "its signed attributes aren't for a TSTInfo");
        let expected = hash(digest_alg, tst_info)?;
        ensure!(
            digest.is_some_and(|digest| digest == expected),
            "its signed attributes are for another TSTInfo"
        );
        let mut signed_attributes = attributes.raw.to_vec();
        signed_attributes[0] = SET;

        let mut info = Reader(single(tst_info, SEQUENCE)?.contents);
        info.expect(INTEGER)?;
        info.expect(OID)?;
        let mut imprint = Reader(info.expect(SEQUENCE)?.contents);
        let imprint_alg = algorithm(imprint.expect(SEQUENCE)?.contents)?;
        let hashed = imprint.expect(OCTET_STRING)?.contents;
        imprint.finish()?;
        info.expect(INTEGER)?;
        let time = generalized_time(info.expect(GENERALIZED_TIME)?.contents)?;
        Ok(Self {
            signer,
            signed_attributes,
            digest_alg,
            signature_alg,
            signature,
            imprint_alg,
            imprint: hashed,
            time,
        })
    }
}

/// An AlgorithmIdentifier's OID, from its contents.
fn algorithm(contents: &[u8]) -> Result<&[u8]> {
    Ok(Reader(contents).expect(OID)?.contents)
}

/// The hash of `data` with the hash algorithm `oid`.
fn hash(oid: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    Ok(match oid {
        SHA256 => Sha256::digest(data).to_vec(),
        SHA384 => Sha384::digest(data).to_vec(),
        SHA512 => Sha512::digest(data).to_vec(),
        _ => anyhow::bail!("its hash algorithm isn't supported"),
    })
}

/// The signature algorithm a SignerInfo's signature algorithm and digest algorithm mean
/// together, as AlgorithmIdentifier contents that [`verifies`] knows.
fn cms_signature_algorithm(signature_alg: &[u8], digest: &[u8]) -> Option<&'static [u8]> {
    match (signature_alg, digest) {
        (ECDSA_SHA256, _) => Some(ECDSA_SHA256),
        (ECDSA_SHA384, _) => Some(ECDSA_SHA384),
        (ED25519, _) => Some(ED25519),
        (alg, SHA256) if alg.starts_with(EC_PUBLIC_KEY) => Some(ECDSA_SHA256),
        (alg, SHA384) if alg.starts_with(EC_PUBLIC_KEY) => Some(ECDSA_SHA384),
        (alg, SHA256) if alg.starts_with(RSA) => Some(RSA_SHA256),
        (alg, SHA384) if alg.starts_with(RSA) => Some(RSA_SHA384),
        (alg, SHA512) if alg.starts_with(RSA) => Some(RSA_SHA512),
        _ => None,
    }
}

/// A GeneralizedTime that may have fractional seconds, as timestamps do, in whole seconds
/// since the Unix epoch.
fn generalized_time(contents: &[u8]) -> Result<i64> {
    let Some(dot) = contents.iter().position(|&byte| byte == b'.') else {
        return parse_time(GENERALIZED_TIME, contents);
    };
    let fraction = &contents[dot + 1..];
    ensure!(
        fraction.len() > 1
            && fraction.ends_with(b"Z")
            && fraction[..fraction.len() - 1]
                .iter()
                .all(u8::is_ascii_digit),
        "its time isn't valid"
    );
    parse_time(GENERALIZED_TIME, &[&contents[..dot], b"Z"].concat())
}
