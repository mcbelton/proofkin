//! Checks who built a release archive: the Sigstore bundle that GitHub's artifact attestations
//! write for it (`actions/attest-build-provenance` in `release.yml`), verified offline against
//! Sigstore's trusted root, as `gh attestation verify` does.
//!
//! A bundle passes when:
//! - its signing certificate comes from a trusted certificate authority (Fulcio), may sign
//!   code, and names GitHub Actions running the repository's release workflow for a version
//!   tag;
//! - its DSSE envelope, an in-toto statement of SLSA build provenance, verifies with that
//!   certificate;
//! - a trusted transparency log (Rekor) recorded that envelope and certificate: a Rekor v1
//!   log signed a promise to include it, which says when it was logged, or a Rekor v2 log
//!   signed a checkpoint of a tree that the entry's inclusion proof shows holds it;
//! - the time it was logged (Rekor v1), or the time a trusted timestamp authority signed for
//!   its signature (RFC 3161), falls inside its certificates' validity and the periods the
//!   trusted root gives its certificate authority and its log.
//!
//! The trusted root is data in Sigstore's `trusted_root.json` format: the built-in one
//! (`attestation/trusted_root.json`), or a newer one taken up through a TUF repository such as
//! Sigstore's ([`tuf`]). An attestation that fails only because its log, authority or format
//! is unknown to this binary fails with [`Unknown`], so the caller can say how to recover.

mod timestamp;
pub mod tuf;

use std::fmt;

use anyhow::{Context, Result, anyhow, bail, ensure};
use data_encoding::{BASE64, BASE64_NOPAD, BASE64URL, BASE64URL_NOPAD, HEXLOWER};
use serde_json::Value;
use sha2::{Digest, Sha256};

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
/// The Sigstore bundle formats these checks understand.
const BUNDLES: [&str; 4] = [
    "application/vnd.dev.sigstore.bundle+json;version=0.1",
    "application/vnd.dev.sigstore.bundle+json;version=0.2",
    "application/vnd.dev.sigstore.bundle+json;version=0.3",
    "application/vnd.dev.sigstore.bundle.v0.3+json",
];
/// The media type of Sigstore's trusted root, before its version.
const TRUSTED_ROOT: &str = "application/vnd.dev.sigstore.trustedroot+json;version=0.";
/// Sigstore's public-good trusted root as this binary was built with it: Fulcio's certificate
/// chain and Rekor's key, with the periods they are trusted for.
const SIGSTORE: &str = include_str!("attestation/trusted_root.json");

const BOOLEAN: u8 = 0x01;
const INTEGER: u8 = 0x02;
const BIT_STRING: u8 = 0x03;
const OCTET_STRING: u8 = 0x04;
const OID: u8 = 0x06;
const UTF8_STRING: u8 = 0x0c;
const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;
const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;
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
const SUBJECT_KEY_ID: &[u8] = b"\x55\x1d\x0e";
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

/// What an attestation must chain to, as Sigstore's trusted root lists it: the certificate
/// authorities that may issue its signing certificate, the transparency logs that may record
/// it and the timestamp authorities that may say when, each with the period it is trusted for.
#[derive(Debug, Clone)]
pub struct TrustRoot {
    authorities: Vec<Authority>,
    logs: Vec<Log>,
    timestamp_authorities: Vec<Authority>,
}

/// A certificate authority or a timestamp authority: its DER certificate chain, the
/// certificate that issues or signs first.
#[derive(Debug, Clone)]
struct Authority {
    chain: Vec<Vec<u8>>,
    valid: Validity,
}

/// A transparency log.
#[derive(Debug, Clone)]
struct Log {
    /// Its DER public key.
    key: Vec<u8>,
    /// The ID its entries name it by.
    id: Vec<u8>,
    valid: Validity,
}

/// When a key is trusted, in seconds since the Unix epoch: from `start`, until `end` if it
/// has one.
#[derive(Debug, Clone, Copy)]
struct Validity {
    start: i64,
    end: Option<i64>,
}

impl Validity {
    fn parse(value: &Value) -> Result<Self> {
        let time = |field: &str| {
            value[field]
                .as_str()
                .map(|text| {
                    chrono::DateTime::parse_from_rfc3339(text)
                        .map(|time| time.timestamp())
                        .with_context(|| format!("{} isn't a time", shown(text)))
                })
                .transpose()
        };
        Ok(Self {
            start: time("start")?.context("a key has no start of its validity")?,
            end: time("end")?,
        })
    }

    fn contains(self, time: i64) -> bool {
        self.start <= time && self.end.is_none_or(|end| time <= end)
    }
}

impl TrustRoot {
    /// Sigstore's public-good instance, which signs the attestations of public GitHub
    /// repositories, as this binary was built with it.
    pub fn sigstore() -> Self {
        Self::from_json(SIGSTORE.as_bytes()).expect("the built-in Sigstore trusted root is valid")
    }

    /// A trusted root in Sigstore's `trusted_root.json` format: its certificate authorities,
    /// transparency logs (`tlogs`) and timestamp authorities, with their validity.
    pub fn from_json(json: &[u8]) -> Result<Self> {
        let root: Value = serde_json::from_slice(json).context("it isn't JSON")?;
        ensure!(
            root["mediaType"]
                .as_str()
                .is_some_and(|kind| kind.starts_with(TRUSTED_ROOT)),
            "it isn't a Sigstore trusted root"
        );
        let list = |field: &str| {
            root[field]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
        };
        let authority = |authority: &Value| -> Result<Authority> {
            let chain = authority["certChain"]["certificates"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|certificate| decoded(&certificate["rawBytes"], "authority's certificate"))
                .collect::<Result<Vec<_>>>()?;
            ensure!(!chain.is_empty(), "an authority has no certificate");
            for der in &chain {
                Certificate::parse(der).context("an authority's certificate isn't valid")?;
            }
            Ok(Authority {
                chain,
                valid: Validity::parse(&authority["validFor"])?,
            })
        };
        let log = |log: &Value| -> Result<Log> {
            let key = decoded(&log["publicKey"]["rawBytes"], "log's key")?;
            public_key(&key).context("a log's key isn't valid")?;
            let id = match &log["logId"]["keyId"] {
                Value::Null => Sha256::digest(&key).to_vec(),
                id => decoded(id, "log's ID")?,
            };
            Ok(Log {
                key,
                id,
                valid: Validity::parse(&log["publicKey"]["validFor"])?,
            })
        };
        Ok(Self {
            authorities: list("certificateAuthorities")
                .iter()
                .map(authority)
                .collect::<Result<_>>()?,
            logs: list("tlogs").iter().map(log).collect::<Result<_>>()?,
            timestamp_authorities: list("timestampAuthorities")
                .iter()
                .map(authority)
                .collect::<Result<_>>()?,
        })
    }
}

/// Why an attestation can't be checked though nothing else is wrong with it: its transparency
/// log, certificate or timestamp authority, or its format isn't one this binary's trusted root
/// knows, as after a change at Sigstore that is newer than this binary.
#[derive(Debug)]
pub struct Unknown(String);

impl fmt::Display for Unknown {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for Unknown {}

fn unknown(what: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Unknown(what.into()))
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
    #[cfg(test)]
    pub(crate) fn for_test(version: Version, digests: Vec<String>) -> Self {
        Self { version, digests }
    }

    /// Whether `file` is one the workflow built.
    pub fn covers(&self, file: &[u8]) -> bool {
        self.digests.contains(&sha256_hex(file))
    }
}

/// Verifies `bundles` (a Sigstore bundle, or several as JSON lines) with `trust`: each must
/// attest that `repo`'s release workflow built files for the same version tag. Fails with
/// [`Unknown`] when nothing is wrong with them but something `trust` doesn't know.
pub fn verify(bundles: &[u8], trust: &TrustRoot, repo: &str) -> Result<Attested> {
    let mut attested: Option<Attested> = None;
    let mut unknown = None;
    for bundle in serde_json::Deserializer::from_slice(bundles).into_iter::<Value>() {
        let bundle = bundle.context("it isn't JSON")?;
        let next = match verify_bundle(&bundle, trust, repo) {
            Ok(next) => next,
            Err(error) if error.is::<Unknown>() => {
                unknown.get_or_insert(error);
                continue;
            }
            Err(error) => return Err(error),
        };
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
    if let Some(error) = unknown {
        return Err(error);
    }
    attested.context("it holds no bundle")
}

fn verify_bundle(bundle: &Value, trust: &TrustRoot, repo: &str) -> Result<Attested> {
    let media_type = bundle["mediaType"].as_str().unwrap_or_default();
    let known_format = BUNDLES.contains(&media_type);
    let unknown_format = || {
        unknown(format!(
            "its format ({}) isn't one this proofkin knows",
            shown(media_type)
        ))
    };
    let material = &bundle["verificationMaterial"];
    let certificate = match &material["certificate"] {
        Value::Null => &material["x509CertificateChain"]["certificates"][0],
        certificate => certificate,
    };
    let leaf_der = match decoded(&certificate["rawBytes"], "signing certificate") {
        Err(_) if !known_format => return Err(unknown_format()),
        result => result?,
    };
    let leaf = match Certificate::parse(&leaf_der) {
        Err(_) if !known_format => return Err(unknown_format()),
        result => result.context("its signing certificate isn't valid")?,
    };
    check_usage(&leaf)?;
    let version = check_identity(&leaf, repo)?;
    if !known_format {
        return Err(unknown_format());
    }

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

    // What the trusted root may not know comes last, so that anything else wrong is said
    // first: the certificate's authority, the log, the timestamp authority.
    let mut unknowns = Vec::new();
    let authority = trust.authorities.iter().find_map(|authority| {
        let issuer = Certificate::parse(&authority.chain[0]).ok()?;
        (issuer.subject == leaf.issuer
            && verifies(
                issuer.key_alg,
                issuer.key,
                leaf.signature_alg,
                leaf.tbs,
                leaf.signature,
            ))
        .then_some((authority, issuer))
    });
    if authority.is_none() {
        unknowns.push("its certificate authority isn't one this proofkin knows".to_owned());
    }

    let entries = material["tlogEntries"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    ensure!(!entries.is_empty(), "it has no transparency log entry");
    let mut problems = Vec::new();
    let mut unknown_logs = Vec::new();
    let mut logged = None;
    for entry in entries {
        match check_entry(entry, trust, &leaf_der, &payload, &signature) {
            Ok(entry) => {
                logged = Some(entry);
                break;
            }
            Err(error) if error.is::<Unknown>() => unknown_logs.push(error.to_string()),
            Err(error) => problems.push(format!("{error:#}")),
        }
    }
    if logged.is_none() {
        ensure!(
            problems.is_empty(),
            "no transparency log entry verifies: {}",
            problems.join("; ")
        );
        unknowns.extend(unknown_logs);
    }

    let mut times = Vec::new();
    if let Some((_, Some(time))) = logged {
        times.push(("logged", time));
    }
    let mut unknown_stamps = Vec::new();
    let stamps = &material["timestampVerificationData"]["rfc3161Timestamps"];
    for stamp in stamps.as_array().into_iter().flatten() {
        let token = decoded(&stamp["signedTimestamp"], "signed timestamp")?;
        match timestamp::verify(&token, &signature, trust) {
            Ok(time) => times.push(("timestamped", time)),
            Err(error) if error.is::<Unknown>() => unknown_stamps.push(error.to_string()),
            Err(error) => return Err(error.context("its timestamp doesn't verify")),
        }
    }
    // A timestamp from an authority this binary doesn't know matters only without another
    // trusted time.
    if times.is_empty() {
        unknowns.extend(unknown_stamps);
    }
    if !unknowns.is_empty() {
        unknowns.dedup();
        return Err(unknown(unknowns.join("; ")));
    }

    let (authority, issuer) = authority.context("its certificate authority isn't trusted")?;
    let (log, _) = logged.context("no transparency log entry verifies")?;
    ensure!(
        !times.is_empty(),
        "it has no trusted time: neither its log's signed promise nor a trusted timestamp"
    );
    let certificate = |from, until| Validity {
        start: from,
        end: Some(until),
    };
    for (how, time) in times {
        for (whose, valid) in [
            (
                "its certificate's validity",
                certificate(leaf.not_before, leaf.not_after),
            ),
            (
                "its certificate authority's validity",
                certificate(issuer.not_before, issuer.not_after),
            ),
            (
                "the period this proofkin trusts its certificate authority for",
                authority.valid,
            ),
            (
                "the period this proofkin trusts its transparency log for",
                log.valid,
            ),
        ] {
            ensure!(
                valid.contains(time),
                "it was {how} at {}, outside {whose}",
                log_time(time)
            );
        }
    }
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

/// Checks one transparency log entry: a trusted log recorded this statement, signed with this
/// certificate. Returns the log, and when it was logged if the log signed that (Rekor v1).
fn check_entry<'t>(
    entry: &Value,
    trust: &'t TrustRoot,
    leaf: &[u8],
    payload: &[u8],
    signature: &[u8],
) -> Result<(&'t Log, Option<i64>)> {
    let log_id = decoded(&entry["logId"]["keyId"], "log ID")?;
    let log = trust
        .logs
        .iter()
        .find(|log| log.id == log_id)
        .ok_or_else(|| unknown("its transparency log isn't one this proofkin knows"))?;
    let body = decoded(&entry["canonicalizedBody"], "log entry")?;
    check_body(&body, leaf, payload, signature)?;
    if entry["inclusionPromise"].is_null() {
        check_inclusion(&entry["inclusionProof"], log, &body)?;
        return Ok((log, None));
    }
    let logged = integer(&entry["integratedTime"]).context("it has no log time")?;
    let index = integer(&entry["logIndex"]).context("it has no log index")?;
    let promise = decoded(
        &entry["inclusionPromise"]["signedEntryTimestamp"],
        "signed entry timestamp",
    )?;
    // The log signs the entry's canonical JSON (RFC 8785).
    let signed = format!(
        r#"{{"body":"{}","integratedTime":{logged},"logID":"{}","logIndex":{index}}}"#,
        BASE64.encode(&body),
        HEXLOWER.encode(&log_id),
    );
    let (key_alg, key) = public_key(&log.key)?;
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
    Ok((log, Some(logged)))
}

/// The log entry's body is for this statement, its signature and its certificate.
fn check_body(body: &[u8], leaf: &[u8], payload: &[u8], signature: &[u8]) -> Result<()> {
    let body: Value = serde_json::from_slice(body).context("its log entry isn't JSON")?;
    let spec = &body["spec"];
    let digest = Sha256::digest(payload);
    let kind = body["kind"].as_str().unwrap_or_default();
    let version = body["apiVersion"].as_str().unwrap_or_default();
    let bytes = |value: &Value| value.as_str().and_then(base64);
    let (hashed, logged) = match (kind, version) {
        // Rekor v2.
        ("dsse", "0.0.2") => {
            let spec = &spec["dsseV002"];
            let hash = &spec["payloadHash"];
            let hashed = hash["algorithm"] == "SHA2_256"
                && bytes(&hash["digest"]).is_some_and(|logged| logged == digest.as_slice());
            let logged = spec["signatures"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|entry| {
                    bytes(&entry["content"]).is_some_and(|logged| logged == signature)
                        && bytes(&entry["verifier"]["x509Certificate"]["rawBytes"])
                            .is_some_and(|der| der == leaf)
                });
            (hashed, logged)
        }
        ("dsse", "0.0.1") | ("intoto", "0.0.2") => {
            let (content, signatures, sig, key) = if kind == "dsse" {
                (spec, &spec["signatures"], "signature", "verifier")
            } else {
                (
                    &spec["content"],
                    &spec["content"]["envelope"]["signatures"],
                    "sig",
                    "publicKey",
                )
            };
            let hash = &content["payloadHash"];
            let hashed = hash["algorithm"] == "sha256"
                && hash["value"]
                    .as_str()
                    .is_some_and(|value| value.eq_ignore_ascii_case(&HEXLOWER.encode(&digest)));
            let logged = signatures.as_array().into_iter().flatten().any(|entry| {
                // An intoto entry encodes the signature's base64 once more.
                let signed = bytes(&entry[sig]).is_some_and(|once| {
                    once == signature
                        || std::str::from_utf8(&once)
                            .ok()
                            .and_then(base64)
                            .is_some_and(|twice| twice == signature)
                });
                signed
                    && bytes(&entry[key])
                        .and_then(|text| pem(&text, "CERTIFICATE"))
                        .is_some_and(|der| der == leaf)
            });
            (hashed, logged)
        }
        _ => {
            return Err(unknown(format!(
                "its log entry's kind ({} {}) isn't one this proofkin knows",
                shown(kind),
                shown(version)
            )));
        }
    };
    ensure!(hashed, "its log entry is for another statement");
    ensure!(
        logged,
        "its log entry is for another signature or certificate"
    );
    Ok(())
}

/// Checks a Rekor v2 entry's inclusion proof: it leads from the entry to the root of a tree
/// whose checkpoint the log signed.
fn check_inclusion(proof: &Value, log: &Log, body: &[u8]) -> Result<()> {
    ensure!(
        !proof.is_null(),
        "its log entry has neither a signed entry timestamp nor an inclusion proof"
    );
    let number = |field: &str, what: &str| {
        integer(&proof[field])
            .and_then(|number| u64::try_from(number).ok())
            .with_context(|| format!("its inclusion proof has no {what}"))
    };
    let index = number("logIndex", "log index")?;
    let size = number("treeSize", "tree size")?;
    let root = decoded(&proof["rootHash"], "inclusion proof's root hash")?;
    let hashes = proof["hashes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|hash| decoded(hash, "inclusion proof's hash"))
        .collect::<Result<Vec<_>>>()?;
    let checkpoint = proof["checkpoint"]["envelope"]
        .as_str()
        .context("its inclusion proof has no checkpoint")?;
    let (signed_size, signed_root) = check_checkpoint(checkpoint, log)?;
    ensure!(
        signed_size == size && signed_root == root,
        "its inclusion proof isn't for the tree its log's checkpoint signed"
    );
    ensure!(
        merkle_root(index, size, leaf_hash(body), &hashes).is_some_and(|computed| computed == root),
        "its inclusion proof doesn't lead to the tree its log signed"
    );
    Ok(())
}

/// A checkpoint, a signed note (its origin, tree size and root hash, a blank line, then
/// signature lines), that the log's key signed. Returns its tree size and root hash.
fn check_checkpoint(note: &str, log: &Log) -> Result<(u64, Vec<u8>)> {
    let (text, signatures) = note
        .split_once("\n\n")
        .context("its checkpoint isn't a signed note")?;
    let mut lines = text.split('\n');
    let _origin = lines.next();
    let size = lines
        .next()
        .and_then(|size| size.parse().ok())
        .context("its checkpoint has no tree size")?;
    let root = lines
        .next()
        .and_then(base64)
        .context("its checkpoint has no root hash")?;
    let signed = format!("{text}\n");
    let (key_alg, key) = public_key(&log.key)?;
    let algorithm = signature_algorithm(key_alg).context("its log's key type isn't supported")?;
    // Each signature line is an em dash, the signer's name and the base64 of a 4-byte key hint
    // and the signature.
    let verified = signatures
        .lines()
        .filter_map(|line| base64(line.strip_prefix("\u{2014} ")?.rsplit_once(' ')?.1))
        .any(|signature| {
            signature.len() > 4
                && verifies(key_alg, key, algorithm, signed.as_bytes(), &signature[4..])
        });
    ensure!(verified, "its checkpoint isn't signed by its log's key");
    Ok((size, root))
}

/// A Merkle tree leaf's hash (RFC 9162).
fn leaf_hash(entry: &[u8]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update([0_u8]);
    hasher.update(entry);
    hasher.finalize().to_vec()
}

/// A Merkle tree node's hash (RFC 9162).
fn node_hash(left: &[u8], right: &[u8]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update([1_u8]);
    hasher.update(left);
    hasher.update(right);
    hasher.finalize().to_vec()
}

/// The root that an inclusion proof's `path` leads to from the leaf `hash` at `index` in a
/// tree of `size` leaves (RFC 9162, section 2.1.3.2), if it is a proof for that tree.
fn merkle_root(index: u64, size: u64, hash: Vec<u8>, path: &[Vec<u8>]) -> Option<Vec<u8>> {
    if index >= size {
        return None;
    }
    let (mut index, mut last, mut root) = (index, size - 1, hash);
    for sibling in path {
        if last == 0 || sibling.len() != 32 {
            return None;
        }
        if index & 1 == 1 || index == last {
            root = node_hash(sibling, &root);
            while index & 1 == 0 && index != 0 {
                index >>= 1;
                last >>= 1;
            }
        } else {
            root = node_hash(&root, sibling);
        }
        index >>= 1;
        last >>= 1;
    }
    (last == 0).then_some(root)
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

/// The DER contents of the PEM block `label` (such as `CERTIFICATE`) in `pem`.
fn pem(pem: &[u8], label: &str) -> Option<Vec<u8>> {
    let pem = std::str::from_utf8(pem).ok()?;
    let (_, rest) = pem.split_once(&format!("-----BEGIN {label}-----"))?;
    let (encoded, _) = rest.split_once(&format!("-----END {label}-----"))?;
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
    /// Its serial number's INTEGER contents.
    serial: &'a [u8],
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
        let serial = fields.expect(INTEGER)?.contents;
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
            serial,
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
    parse_time(element.tag, element.contents)
}

/// A UTCTime or GeneralizedTime (with `tag`) from its contents, in seconds since the Unix
/// epoch.
fn parse_time(tag: u8, contents: &[u8]) -> Result<i64> {
    let invalid = || anyhow!("a certificate time isn't valid");
    let digits = match contents.split_last() {
        Some((b'Z', digits)) if digits.iter().all(u8::is_ascii_digit) => digits,
        _ => return Err(invalid()),
    };
    let number = |at: usize, width: usize| -> Result<u32> {
        let digits = digits.get(at..at + width).ok_or_else(invalid)?;
        Ok(digits
            .iter()
            .fold(0, |number, digit| number * 10 + u32::from(digit - b'0')))
    };
    let (year, at) = match (tag, digits.len()) {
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
        let [fulcio] = trust.authorities.as_slice() else {
            panic!("one certificate authority");
        };
        let intermediate = Certificate::parse(&fulcio.chain[0]).unwrap();
        let root = Certificate::parse(&fulcio.chain[1]).unwrap();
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
        // The trusted root's own periods: Fulcio's from its intermediate, without an end.
        assert_eq!(fulcio.valid.start, intermediate.not_before);
        assert_eq!(fulcio.valid.end, None);

        let [rekor] = trust.logs.as_slice() else {
            panic!("one transparency log");
        };
        assert_eq!(
            sha256_hex(&rekor.key),
            "c0d23d6ad406973f9559f3ba2d1ca01f84147d8ffc5b8445c224f98b9591801d"
        );
        assert_eq!(HEXLOWER.encode(&rekor.id), sha256_hex(&rekor.key));
        assert_eq!(log_time(rekor.valid.start), "2021-01-12 11:53:27 UTC");
        let (key_alg, _) = public_key(&rekor.key).unwrap();
        assert_eq!(signature_algorithm(key_alg), Some(ECDSA_SHA256));
        assert!(trust.timestamp_authorities.is_empty());
    }

    #[test]
    fn an_inclusion_proof_leads_to_its_trees_root_only_from_its_own_leaf() {
        // A tree of five leaves (RFC 9162): ((0 1) (2 3)) 4.
        let leaves: Vec<Vec<u8>> = (0..5_u8).map(|n| leaf_hash(&[n])).collect();
        let left = node_hash(
            &node_hash(&leaves[0], &leaves[1]),
            &node_hash(&leaves[2], &leaves[3]),
        );
        let root = node_hash(&left, &leaves[4]);
        let proof_for_2 = [
            leaves[3].clone(),
            node_hash(&leaves[0], &leaves[1]),
            leaves[4].clone(),
        ];
        assert_eq!(
            merkle_root(2, 5, leaves[2].clone(), &proof_for_2),
            Some(root.clone())
        );
        assert_eq!(
            merkle_root(4, 5, leaves[4].clone(), &[left]),
            Some(root.clone())
        );
        assert_ne!(
            merkle_root(2, 5, leaves[1].clone(), &proof_for_2),
            Some(root.clone())
        );
        assert_ne!(
            merkle_root(3, 5, leaves[2].clone(), &proof_for_2),
            Some(root)
        );
        assert_eq!(merkle_root(5, 5, leaves[4].clone(), &[]), None);
        assert_eq!(
            merkle_root(2, 5, leaves[2].clone(), &proof_for_2[..2]),
            None
        );
    }
}
