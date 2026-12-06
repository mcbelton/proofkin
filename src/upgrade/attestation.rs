//! Checks who built a release archive: the Sigstore bundle that GitHub's artifact attestations
//! write for it (`actions/attest-build-provenance` in `release.yml`), verified offline against
//! pinned keys, as `gh attestation verify` does.
//!
//! A bundle passes when:
//! - its signing certificate comes from a trusted certificate authority (Fulcio), may sign
//!   code, and names GitHub Actions running the repository's release workflow for a version
//!   tag;
//! - its DSSE envelope, an in-toto statement of SLSA build provenance, verifies with that
//!   certificate;
//! - a trusted transparency log (Rekor) signed a promise to include that envelope and
//!   certificate, at a time inside both certificates' validity.
//!
//! Only log entries with that signed promise (Rekor v1, which GitHub uses for public
//! repositories) are understood: a bundle with only a timestamp authority's time is refused.

use anyhow::{Context, Result, anyhow, bail, ensure};
use data_encoding::{BASE64, BASE64_NOPAD, BASE64URL, BASE64URL_NOPAD, HEXLOWER};
use serde_json::Value;

use super::Version;
use crate::evidence::sha256_hex;

/// The workflow that builds and attests each release, in its repository.
pub const WORKFLOW: &str = ".github/workflows/release.yml";
/// Who issues GitHub Actions' workflow identities.
const GITHUB_ACTIONS: &str = "https://token.actions.githubusercontent.com";
const IN_TOTO: &str = "application/vnd.in-toto+json";
const STATEMENTS: [&str; 2] = [
    "https://in-toto.io/Statement/v1",
    "https://in-toto.io/Statement/v0.1",
];
const PROVENANCE: &str = "https://slsa.dev/provenance/v1";

const BOOLEAN: u8 = 0x01;
const INTEGER: u8 = 0x02;
const BIT_STRING: u8 = 0x03;
const OCTET_STRING: u8 = 0x04;
const OID: u8 = 0x06;
const UTF8_STRING: u8 = 0x0c;
const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;
const SEQUENCE: u8 = 0x30;
/// A certificate's version, `[0]`.
const CERTIFICATE_VERSION: u8 = 0xa0;
/// A certificate's issuer and subject unique IDs, `[1]` and `[2]`.
const UNIQUE_IDS: [u8; 2] = [0x81, 0x82];
/// A certificate's extensions, `[3]`.
const EXTENSIONS: u8 = 0xa3;
/// A URI among a certificate's subject alternative names.
const URI: u8 = 0x86;

const KEY_USAGE: &[u8] = b"\x55\x1d\x0f";
const SUBJECT_ALT_NAME: &[u8] = b"\x55\x1d\x11";
const BASIC_CONSTRAINTS: &[u8] = b"\x55\x1d\x13";
const EXTENDED_KEY_USAGE: &[u8] = b"\x55\x1d\x25";
const CODE_SIGNING: &[u8] = b"\x2b\x06\x01\x05\x05\x07\x03\x03";
/// Fulcio's certificate extensions are 1.3.6.1.4.1.57264.1.N.
const FULCIO: &[u8] = b"\x2b\x06\x01\x04\x01\x83\xbf\x30\x01";

/// Key algorithms, as AlgorithmIdentifier contents: ECDSA on P-256 or P-384, and Ed25519.
const EC_P256: &[u8] =
    b"\x06\x07\x2a\x86\x48\xce\x3d\x02\x01\x06\x08\x2a\x86\x48\xce\x3d\x03\x01\x07";
const EC_P384: &[u8] = b"\x06\x07\x2a\x86\x48\xce\x3d\x02\x01\x06\x05\x2b\x81\x04\x00\x22";
const ED25519: &[u8] = b"\x06\x03\x2b\x65\x70";
/// Signature algorithms, as AlgorithmIdentifier contents.
const ECDSA_SHA256: &[u8] = b"\x06\x08\x2a\x86\x48\xce\x3d\x04\x03\x02";
const ECDSA_SHA384: &[u8] = b"\x06\x08\x2a\x86\x48\xce\x3d\x04\x03\x03";

/// Sigstore's public-good Fulcio root, valid until 2031-10-05.
const FULCIO_ROOT: &str = concat!(
    "MIIB9zCCAXygAwIBAgIUALZNAPFdxHPwjeDloDwyYChAO/4wCgYIKoZIzj0EAwMw",
    "KjEVMBMGA1UEChMMc2lnc3RvcmUuZGV2MREwDwYDVQQDEwhzaWdzdG9yZTAeFw0y",
    "MTEwMDcxMzU2NTlaFw0zMTEwMDUxMzU2NThaMCoxFTATBgNVBAoTDHNpZ3N0b3Jl",
    "LmRldjERMA8GA1UEAxMIc2lnc3RvcmUwdjAQBgcqhkjOPQIBBgUrgQQAIgNiAAT7",
    "XeFT4rb3PQGwS4IajtLk3/OlnpgangaBclYpsYBr5i+4ynB07ceb3LP0OIOZdxex",
    "X69c5iVuyJRQ+Hz05yi+UF3uBWAlHpiS5sh0+H2GHE7SXrk1EC5m1Tr19L9gg92j",
    "YzBhMA4GA1UdDwEB/wQEAwIBBjAPBgNVHRMBAf8EBTADAQH/MB0GA1UdDgQWBBRY",
    "wB5fkUWlZql6zJChkyLQKsXF+jAfBgNVHSMEGDAWgBRYwB5fkUWlZql6zJChkyLQ",
    "KsXF+jAKBggqhkjOPQQDAwNpADBmAjEAj1nHeXZp+13NWBNa+EDsDP8G1WWg1tCM",
    "WP/WHPqpaVo0jhsweNFZgSs0eE7wYI4qAjEA2WB9ot98sIkoF3vZYdd3/VtWB5b9",
    "TNMea7Ix/stJ5TfcLLeABLE4BNJOsQ4vnBHJ",
);
/// Sigstore's public-good Fulcio intermediate, which issues signing certificates.
const FULCIO_INTERMEDIATE: &str = concat!(
    "MIICGjCCAaGgAwIBAgIUALnViVfnU0brJasmRkHrn/UnfaQwCgYIKoZIzj0EAwMw",
    "KjEVMBMGA1UEChMMc2lnc3RvcmUuZGV2MREwDwYDVQQDEwhzaWdzdG9yZTAeFw0y",
    "MjA0MTMyMDA2MTVaFw0zMTEwMDUxMzU2NThaMDcxFTATBgNVBAoTDHNpZ3N0b3Jl",
    "LmRldjEeMBwGA1UEAxMVc2lnc3RvcmUtaW50ZXJtZWRpYXRlMHYwEAYHKoZIzj0C",
    "AQYFK4EEACIDYgAE8RVS/ysH+NOvuDZyPIZtilgUF9NlarYpAd9HP1vBBH1U5CV7",
    "7LSS7s0ZiH4nE7Hv7ptS6LvvR/STk798LVgMzLlJ4HeIfF3tHSaexLcYpSASr1kS",
    "0N/RgBJz/9jWCiXno3sweTAOBgNVHQ8BAf8EBAMCAQYwEwYDVR0lBAwwCgYIKwYB",
    "BQUHAwMwEgYDVR0TAQH/BAgwBgEB/wIBADAdBgNVHQ4EFgQU39Ppz1YkEZb5qNjp",
    "KFWixi4YZD8wHwYDVR0jBBgwFoAUWMAeX5FFpWapesyQoZMi0CrFxfowCgYIKoZI",
    "zj0EAwMDZwAwZAIwPCsQK4DYiZYDPIaDi5HFKnfxXx6ASSVmERfsynYBiX2X6SJR",
    "nZU84/9DZdnFvvxmAjBOt6QpBlc4J/0DxvkTCqpclvziL6BCCPnjdlIB3Pu3BxsP",
    "mygUY7Ii2zbdCdliiow=",
);
/// Sigstore's public-good Rekor log key.
const REKOR: &str = concat!(
    "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE2G2Y+2tabdTV5BcGiBIx0a9fAFwr",
    "kBbmLSGtks4L3qX6yYY0zufBnhC8Ur/iy55GhWP/9A/bY2LhC30M9+RYtw==",
);

/// The keys an attestation must chain to: the certificate authorities that may issue its
/// signing certificate (DER certificates) and the transparency logs that may record it (DER
/// public keys).
#[derive(Debug, Clone)]
pub struct TrustRoot {
    pub authorities: Vec<Vec<u8>>,
    pub logs: Vec<Vec<u8>>,
}

impl TrustRoot {
    /// Sigstore's public-good instance, which signs the attestations of public GitHub
    /// repositories: Fulcio's intermediate and root certificates, and Rekor's key.
    pub fn sigstore() -> Self {
        let decode = |text: &str| {
            BASE64
                .decode(text.as_bytes())
                .expect("the pinned Sigstore keys are base64")
        };
        Self {
            authorities: vec![decode(FULCIO_INTERMEDIATE), decode(FULCIO_ROOT)],
            logs: vec![decode(REKOR)],
        }
    }
}

/// What a verified attestation says.
#[derive(Debug)]
pub struct Attested {
    /// The release whose version tag the workflow ran for.
    pub version: Version,
    /// The SHA-256 digests (lowercase hex) of the files the workflow built.
    digests: Vec<String>,
}

impl Attested {
    /// Whether `file` is one the workflow built.
    pub fn covers(&self, file: &[u8]) -> bool {
        self.digests.contains(&sha256_hex(file))
    }
}

/// Verifies `bundles` (a Sigstore bundle, or several as JSON lines) with `trust`: each must
/// attest that `repo`'s release workflow built files for the same version tag.
pub fn verify(bundles: &[u8], trust: &TrustRoot, repo: &str) -> Result<Attested> {
    let mut attested: Option<Attested> = None;
    for bundle in serde_json::Deserializer::from_slice(bundles).into_iter::<Value>() {
        let bundle = bundle.context("it isn't JSON")?;
        let next = verify_bundle(&bundle, trust, repo)?;
        if let Some(all) = &mut attested {
            ensure!(
                all.version == next.version,
                "its bundles attest different releases"
            );
            all.digests.extend(next.digests);
        } else {
            attested = Some(next);
        }
    }
    attested.context("it holds no bundle")
}

fn verify_bundle(bundle: &Value, trust: &TrustRoot, repo: &str) -> Result<Attested> {
    let material = &bundle["verificationMaterial"];
    let certificate = match &material["certificate"] {
        Value::Null => &material["x509CertificateChain"]["certificates"][0],
        certificate => certificate,
    };
    let leaf_der = decoded(&certificate["rawBytes"], "signing certificate")?;
    let leaf = Certificate::parse(&leaf_der).context("its signing certificate isn't valid")?;
    let authority = trust
        .authorities
        .iter()
        .filter_map(|der| Certificate::parse(der).ok())
        .find(|authority| {
            authority.subject == leaf.issuer
                && verifies(
                    authority.key_alg,
                    authority.key,
                    leaf.signature_alg,
                    leaf.tbs,
                    leaf.signature,
                )
        })
        .context("its certificate isn't from a trusted certificate authority")?;
    check_usage(&leaf)?;
    let version = check_identity(&leaf, repo)?;

    let envelope = &bundle["dsseEnvelope"];
    ensure!(
        envelope["payloadType"] == IN_TOTO,
        "it doesn't hold an in-toto statement"
    );
    let payload = decoded(&envelope["payload"], "statement")?;
    let signature = match envelope["signatures"].as_array().map(Vec::as_slice) {
        Some([signature]) => decoded(&signature["sig"], "signature")?,
        _ => bail!("its statement doesn't have exactly one signature"),
    };
    let algorithm =
        signature_algorithm(leaf.key_alg).context("its certificate's key type isn't supported")?;
    ensure!(
        verifies(
            leaf.key_alg,
            leaf.key,
            algorithm,
            &signed_statement(&payload),
            &signature,
        ),
        "its statement's signature doesn't verify with its certificate"
    );

    let mut problems = Vec::new();
    let mut logged = None;
    for entry in material["tlogEntries"].as_array().into_iter().flatten() {
        match check_entry(entry, trust, &leaf_der, &payload, &signature) {
            Ok(time) => {
                logged = Some(time);
                break;
            }
            Err(error) => problems.push(format!("{error:#}")),
        }
    }
    let Some(logged) = logged else {
        if problems.is_empty() {
            bail!("it has no transparency log entry");
        }
        bail!(
            "no transparency log entry verifies: {}",
            problems.join("; ")
        );
    };
    for (whose, from, until) in [
        ("its certificate", leaf.not_before, leaf.not_after),
        (
            "its certificate authority",
            authority.not_before,
            authority.not_after,
        ),
    ] {
        ensure!(
            (from..=until).contains(&logged),
            "it was logged at {}, outside {whose}'s validity",
            log_time(logged)
        );
    }

    let statement: Value = serde_json::from_slice(&payload).context("its statement isn't JSON")?;
    ensure!(
        statement["_type"]
            .as_str()
            .is_some_and(|kind| STATEMENTS.contains(&kind)),
        "its statement isn't an in-toto statement"
    );
    ensure!(
        statement["predicateType"] == PROVENANCE,
        "its statement isn't SLSA build provenance"
    );
    let digests: Vec<String> = statement["subject"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|subject| subject["digest"]["sha256"].as_str())
        .map(str::to_ascii_lowercase)
        .collect();
    ensure!(!digests.is_empty(), "its statement names no SHA-256 digest");
    Ok(Attested { version, digests })
}

/// The certificate may sign code, and has no critical extension these checks don't know.
fn check_usage(leaf: &Certificate<'_>) -> Result<()> {
    let known = [
        KEY_USAGE,
        SUBJECT_ALT_NAME,
        BASIC_CONSTRAINTS,
        EXTENDED_KEY_USAGE,
    ];
    ensure!(
        leaf.extensions
            .iter()
            .all(|extension| !extension.critical || known.contains(&extension.oid)),
        "its certificate has a critical extension these checks don't know"
    );
    let usage: &[u8] = match leaf.extension(KEY_USAGE) {
        Some(usage) => single(usage, BIT_STRING)?.contents,
        None => &[],
    };
    // The first named bit, digitalSignature.
    ensure!(
        usage.get(1).is_some_and(|&bits| (bits & 0x80) != 0),
        "its certificate may not sign"
    );
    if let Some(constraints) = leaf.extension(BASIC_CONSTRAINTS) {
        let mut fields = Reader(single(constraints, SEQUENCE)?.contents);
        ensure!(
            fields
                .optional(BOOLEAN)?
                .is_none_or(|ca| ca.contents.iter().all(|&byte| byte == 0)),
            "its certificate belongs to a certificate authority"
        );
    }
    let purposes = leaf
        .extension(EXTENDED_KEY_USAGE)
        .context("its certificate may not sign code")?;
    let mut purposes = Reader(single(purposes, SEQUENCE)?.contents);
    let mut code_signing = false;
    while !purposes.is_empty() {
        code_signing |= purposes.expect(OID)?.contents == CODE_SIGNING;
    }
    ensure!(code_signing, "its certificate may not sign code");
    Ok(())
}

/// The release the certificate's workflow identity is for: GitHub Actions running `repo`'s
/// release workflow for a version tag of `repo`.
fn check_identity(leaf: &Certificate<'_>, repo: &str) -> Result<Version> {
    let issuer = fulcio_text(leaf, 8)
        .or_else(|| fulcio_text(leaf, 1))
        .unwrap_or_default();
    ensure!(
        issuer == GITHUB_ACTIONS,
        "its certificate isn't for a GitHub Actions workflow (its issuer is {})",
        shown(issuer)
    );
    let repository = format!("https://github.com/{repo}");
    let source = fulcio_text(leaf, 12).unwrap_or_default();
    ensure!(
        source.eq_ignore_ascii_case(&repository),
        "it was built from {}, not {repository}",
        shown(source)
    );
    let reference = fulcio_text(leaf, 14).unwrap_or_default();
    let version = reference
        .strip_prefix("refs/tags/v")
        .and_then(|tag| tag.parse::<Version>().ok())
        .filter(|version| reference == format!("refs/tags/v{version}"))
        .with_context(|| format!("it was built from {}, not a version tag", shown(reference)))?;
    let workflow = format!("{repository}/{WORKFLOW}@{reference}");
    let signer = signer(leaf)?;
    ensure!(
        signer.eq_ignore_ascii_case(&workflow),
        "it was signed by {}, not {workflow}",
        shown(&signer)
    );
    Ok(version)
}

/// Fulcio's extension 1.3.6.1.4.1.57264.1.`n` as text: raw for the first six, a DER
/// UTF8String for the others.
fn fulcio_text<'a>(leaf: &Certificate<'a>, n: u8) -> Option<&'a str> {
    let value = leaf
        .extensions
        .iter()
        .find(|extension| matches!(extension.oid.strip_prefix(FULCIO), Some([m]) if *m == n))?
        .value;
    let text = if n <= 6 {
        value
    } else {
        single(value, UTF8_STRING).ok()?.contents
    };
    std::str::from_utf8(text).ok()
}

/// The one URI among the certificate's subject alternative names: the signing workflow.
fn signer(leaf: &Certificate<'_>) -> Result<String> {
    let names = leaf
        .extension(SUBJECT_ALT_NAME)
        .context("its certificate names no workflow")?;
    let mut names = Reader(single(names, SEQUENCE)?.contents);
    let mut uris = Vec::new();
    while !names.is_empty() {
        let name = names.element()?;
        if name.tag == URI {
            uris.push(name.contents);
        }
    }
    match uris.as_slice() {
        [uri] => Ok(String::from_utf8_lossy(uri).into_owned()),
        _ => bail!("its certificate doesn't name one workflow"),
    }
}

/// Checks one transparency log entry: a trusted log signed a promise to include this
/// statement, signed with this certificate. Returns when it was logged.
fn check_entry(
    entry: &Value,
    trust: &TrustRoot,
    leaf: &[u8],
    payload: &[u8],
    signature: &[u8],
) -> Result<i64> {
    let log_id = HEXLOWER.encode(&decoded(&entry["logId"]["keyId"], "log ID")?);
    let log = trust
        .logs
        .iter()
        .find(|key| sha256_hex(key) == log_id)
        .context("its transparency log isn't a trusted one")?;
    let body = decoded(&entry["canonicalizedBody"], "log entry")?;
    let logged = integer(&entry["integratedTime"]).context("it has no log time")?;
    let index = integer(&entry["logIndex"]).context("it has no log index")?;
    let promise = decoded(
        &entry["inclusionPromise"]["signedEntryTimestamp"],
        "signed entry timestamp",
    )?;
    // The log signs the entry's canonical JSON (RFC 8785).
    let signed = format!(
        r#"{{"body":"{}","integratedTime":{logged},"logID":"{log_id}","logIndex":{index}}}"#,
        BASE64.encode(&body),
    );
    let (key_alg, key) = public_key(log)?;
    ensure!(
        signature_algorithm(key_alg).is_some_and(|algorithm| verifies(
            key_alg,
            key,
            algorithm,
            signed.as_bytes(),
            &promise,
        )),
        "its signed entry timestamp doesn't verify with the log's key"
    );
    check_body(&body, leaf, payload, signature)?;
    Ok(logged)
}

/// The log entry's body is for this statement, its signature and its certificate.
fn check_body(body: &[u8], leaf: &[u8], payload: &[u8], signature: &[u8]) -> Result<()> {
    let body: Value = serde_json::from_slice(body).context("its log entry isn't JSON")?;
    let spec = &body["spec"];
    let (content, signatures, sig, key) = match (body["kind"].as_str(), body["apiVersion"].as_str())
    {
        (Some("dsse"), Some("0.0.1")) => (spec, &spec["signatures"], "signature", "verifier"),
        (Some("intoto"), Some("0.0.2")) => (
            &spec["content"],
            &spec["content"]["envelope"]["signatures"],
            "sig",
            "publicKey",
        ),
        _ => bail!("its log entry is neither a dsse 0.0.1 nor an intoto 0.0.2 entry"),
    };
    let hash = &content["payloadHash"];
    ensure!(
        hash["algorithm"] == "sha256"
            && hash["value"]
                .as_str()
                .is_some_and(|value| value.eq_ignore_ascii_case(&sha256_hex(payload))),
        "its log entry is for another statement"
    );
    let logged = signatures.as_array().into_iter().flatten().any(|entry| {
        // An intoto entry encodes the signature's base64 once more.
        let signed = entry[sig].as_str().and_then(base64).is_some_and(|once| {
            once == signature
                || std::str::from_utf8(&once)
                    .ok()
                    .and_then(base64)
                    .is_some_and(|twice| twice == signature)
        });
        signed
            && entry[key]
                .as_str()
                .and_then(base64)
                .and_then(|pem| pem_certificate(&pem))
                .is_some_and(|der| der == leaf)
    });
    ensure!(
        logged,
        "its log entry is for another signature or certificate"
    );
    Ok(())
}

/// What a DSSE signature signs: the statement with its type (DSSE's PAE).
fn signed_statement(payload: &[u8]) -> Vec<u8> {
    let mut signed = format!("DSSEv1 {} {IN_TOTO} {} ", IN_TOTO.len(), payload.len()).into_bytes();
    signed.extend_from_slice(payload);
    signed
}

/// Whether `signature` of `message` verifies with `key`, whose algorithm is `key_alg`, under
/// the signature algorithm `signature_alg` (both AlgorithmIdentifier contents).
fn verifies(
    key_alg: &[u8],
    key: &[u8],
    signature_alg: &[u8],
    message: &[u8],
    signature: &[u8],
) -> bool {
    rustls::crypto::ring::default_provider()
        .signature_verification_algorithms
        .all
        .iter()
        .filter(|algorithm| {
            algorithm.public_key_alg_id().as_ref() == key_alg
                && algorithm.signature_alg_id().as_ref() == signature_alg
        })
        .any(|algorithm| algorithm.verify_signature(key, message, signature).is_ok())
}

/// The signature algorithm Sigstore signs with a key: ECDSA with the curve's hash, or
/// Ed25519.
fn signature_algorithm(key_alg: &[u8]) -> Option<&'static [u8]> {
    match key_alg {
        EC_P256 => Some(ECDSA_SHA256),
        EC_P384 => Some(ECDSA_SHA384),
        ED25519 => Some(ED25519),
        _ => None,
    }
}

/// A DER SubjectPublicKeyInfo's algorithm (its identifier's contents) and key.
fn public_key(der: &[u8]) -> Result<(&[u8], &[u8])> {
    let mut fields = Reader(single(der, SEQUENCE)?.contents);
    let algorithm = fields.expect(SEQUENCE)?.contents;
    let key = bit_string(fields.expect(BIT_STRING)?)?;
    fields.finish()?;
    Ok((algorithm, key))
}

/// The DER certificate in PEM text.
fn pem_certificate(pem: &[u8]) -> Option<Vec<u8>> {
    let pem = std::str::from_utf8(pem).ok()?;
    let (_, rest) = pem.split_once("-----BEGIN CERTIFICATE-----")?;
    let (encoded, _) = rest.split_once("-----END CERTIFICATE-----")?;
    let encoded: String = encoded.split_ascii_whitespace().collect();
    BASE64.decode(encoded.as_bytes()).ok()
}

/// Bytes as protobuf's JSON writes them: base64, standard or URL-safe, padded or not.
fn base64(text: &str) -> Option<Vec<u8>> {
    [BASE64, BASE64_NOPAD, BASE64URL, BASE64URL_NOPAD]
        .iter()
        .find_map(|encoding| encoding.decode(text.as_bytes()).ok())
}

fn decoded(value: &Value, what: &str) -> Result<Vec<u8>> {
    let text = value
        .as_str()
        .with_context(|| format!("it has no {what}"))?;
    base64(text).with_context(|| format!("its {what} isn't base64"))
}

/// A number, which protobuf's JSON may write as a string.
fn integer(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.parse().ok())
}

fn log_time(time: i64) -> String {
    chrono::DateTime::from_timestamp(time, 0).map_or_else(
        || time.to_string(),
        |time| time.format("%Y-%m-%d %H:%M:%S UTC").to_string(),
    )
}

/// Text from a bundle as an error shows it: printable ASCII, at most 200 characters.
fn shown(text: &str) -> String {
    text.chars()
        .take(200)
        .map(|c| if c.is_ascii_graphic() { c } else { '?' })
        .collect()
}

/// The parts of an X.509 certificate these checks read.
struct Certificate<'a> {
    /// The signed part, TBSCertificate.
    tbs: &'a [u8],
    signature_alg: &'a [u8],
    signature: &'a [u8],
    issuer: &'a [u8],
    subject: &'a [u8],
    not_before: i64,
    not_after: i64,
    key_alg: &'a [u8],
    key: &'a [u8],
    extensions: Vec<Extension<'a>>,
}

struct Extension<'a> {
    oid: &'a [u8],
    critical: bool,
    value: &'a [u8],
}

impl<'a> Certificate<'a> {
    fn parse(der: &'a [u8]) -> Result<Self> {
        let mut parts = Reader(single(der, SEQUENCE)?.contents);
        let tbs = parts.expect(SEQUENCE)?;
        let signature_alg = parts.expect(SEQUENCE)?.contents;
        let signature = bit_string(parts.expect(BIT_STRING)?)?;
        parts.finish()?;

        let mut fields = Reader(tbs.contents);
        fields.optional(CERTIFICATE_VERSION)?;
        fields.expect(INTEGER)?;
        ensure!(
            fields.expect(SEQUENCE)?.contents == signature_alg,
            "its two signature algorithms differ"
        );
        let issuer = fields.expect(SEQUENCE)?.raw;
        let mut validity = Reader(fields.expect(SEQUENCE)?.contents);
        let not_before = time(validity.element()?)?;
        let not_after = time(validity.element()?)?;
        validity.finish()?;
        let subject = fields.expect(SEQUENCE)?.raw;
        let (key_alg, key) = public_key(fields.expect(SEQUENCE)?.raw)?;
        for unique_id in UNIQUE_IDS {
            fields.optional(unique_id)?;
        }
        let mut extensions: Vec<Extension<'a>> = Vec::new();
        if let Some(list) = fields.optional(EXTENSIONS)? {
            let mut list = Reader(single(list.contents, SEQUENCE)?.contents);
            while !list.is_empty() {
                let mut parts = Reader(list.expect(SEQUENCE)?.contents);
                let oid = parts.expect(OID)?.contents;
                let critical = parts
                    .optional(BOOLEAN)?
                    .is_some_and(|flag| flag.contents.iter().any(|&byte| byte != 0));
                let value = parts.expect(OCTET_STRING)?.contents;
                parts.finish()?;
                ensure!(
                    extensions.iter().all(|other| other.oid != oid),
                    "it repeats an extension"
                );
                extensions.push(Extension {
                    oid,
                    critical,
                    value,
                });
            }
        }
        fields.finish()?;
        Ok(Self {
            tbs: tbs.raw,
            signature_alg,
            signature,
            issuer,
            subject,
            not_before,
            not_after,
            key_alg,
            key,
            extensions,
        })
    }

    /// The value of the extension `oid`.
    fn extension(&self, oid: &[u8]) -> Option<&'a [u8]> {
        self.extensions
            .iter()
            .find(|extension| extension.oid == oid)
            .map(|extension| extension.value)
    }
}

/// A certificate's UTCTime or GeneralizedTime, in seconds since the Unix epoch.
fn time(element: Der<'_>) -> Result<i64> {
    let invalid = || anyhow!("a certificate time isn't valid");
    let digits = match element.contents.split_last() {
        Some((b'Z', digits)) if digits.iter().all(u8::is_ascii_digit) => digits,
        _ => return Err(invalid()),
    };
    let number = |at: usize, width: usize| -> Result<u32> {
        let digits = digits.get(at..at + width).ok_or_else(invalid)?;
        Ok(digits
            .iter()
            .fold(0, |number, digit| number * 10 + u32::from(digit - b'0')))
    };
    let (year, at) = match (element.tag, digits.len()) {
        (UTC_TIME, 12) => {
            let year = number(0, 2)?;
            (if year < 50 { 2000 + year } else { 1900 + year }, 2)
        }
        (GENERALIZED_TIME, 14) => (number(0, 4)?, 4),
        _ => return Err(invalid()),
    };
    let field = |n: usize| number(at + 2 * n, 2);
    let date = chrono::NaiveDate::from_ymd_opt(i32::try_from(year)?, field(0)?, field(1)?)
        .ok_or_else(invalid)?;
    let time = date
        .and_hms_opt(field(2)?, field(3)?, field(4)?)
        .ok_or_else(invalid)?;
    Ok(time.and_utc().timestamp())
}

/// A BIT STRING's bits, which must fill whole bytes.
fn bit_string(element: Der<'_>) -> Result<&[u8]> {
    match element.contents.split_first() {
        Some((0, bits)) => Ok(bits),
        _ => bail!("a DER bit string doesn't fill whole bytes"),
    }
}

/// One DER element.
struct Der<'a> {
    tag: u8,
    /// Its whole encoding.
    raw: &'a [u8],
    contents: &'a [u8],
}

/// The single element of `bytes`, with `tag`.
fn single(bytes: &[u8], tag: u8) -> Result<Der<'_>> {
    let mut reader = Reader(bytes);
    let element = reader.expect(tag)?;
    reader.finish()?;
    Ok(element)
}

/// DER elements one after another, as certificates use them: one-byte tags, and lengths of up
/// to four bytes.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn element(&mut self) -> Result<Der<'a>> {
        let input = self.0;
        let truncated = || anyhow!("truncated DER");
        let (&tag, rest) = input.split_first().ok_or_else(truncated)?;
        ensure!((tag & 0x1f) != 0x1f, "unsupported DER tag");
        let (&first, rest) = rest.split_first().ok_or_else(truncated)?;
        let (length, rest) = match first {
            0..=0x7f => (usize::from(first), rest),
            0x81..=0x84 => {
                let (bytes, rest) = rest
                    .split_at_checked(usize::from(first & 0x7f))
                    .ok_or_else(truncated)?;
                let length = bytes
                    .iter()
                    .fold(0, |length, &byte| (length << 8) | usize::from(byte));
                ensure!(
                    bytes[0] != 0 && length >= 0x80,
                    "a DER length isn't minimal"
                );
                (length, rest)
            }
            _ => bail!("unsupported DER length"),
        };
        let (contents, rest) = rest.split_at_checked(length).ok_or_else(truncated)?;
        self.0 = rest;
        Ok(Der {
            tag,
            raw: &input[..input.len() - rest.len()],
            contents,
        })
    }

    fn expect(&mut self, tag: u8) -> Result<Der<'a>> {
        let element = self.element()?;
        ensure!(
            element.tag == tag,
            "expected DER tag {tag:#04x}, found {:#04x}",
            element.tag
        );
        Ok(element)
    }

    fn optional(&mut self, tag: u8) -> Result<Option<Der<'a>>> {
        if self.0.first() == Some(&tag) {
            self.element().map(Some)
        } else {
            Ok(None)
        }
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn finish(&self) -> Result<()> {
        ensure!(self.is_empty(), "unexpected data after a DER element");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pinned_sigstore_keys_are_fulcios_certificate_chain_and_rekors_log() {
        let trust = TrustRoot::sigstore();
        let intermediate = Certificate::parse(&trust.authorities[0]).unwrap();
        let root = Certificate::parse(&trust.authorities[1]).unwrap();
        assert_eq!(intermediate.issuer, root.subject);
        assert_eq!(root.issuer, root.subject);
        for certificate in [&intermediate, &root] {
            assert!(verifies(
                root.key_alg,
                root.key,
                certificate.signature_alg,
                certificate.tbs,
                certificate.signature,
            ));
        }
        assert!(!verifies(
            intermediate.key_alg,
            intermediate.key,
            intermediate.signature_alg,
            intermediate.tbs,
            intermediate.signature,
        ));
        assert_eq!(log_time(intermediate.not_before), "2022-04-13 20:06:15 UTC");
        assert_eq!(log_time(root.not_after), "2031-10-05 13:56:58 UTC");
        assert_eq!(intermediate.not_after, root.not_after);

        assert_eq!(
            sha256_hex(&trust.logs[0]),
            "c0d23d6ad406973f9559f3ba2d1ca01f84147d8ffc5b8445c224f98b9591801d"
        );
        let (key_alg, _) = public_key(&trust.logs[0]).unwrap();
        assert_eq!(signature_algorithm(key_alg), Some(ECDSA_SHA256));
    }
}
