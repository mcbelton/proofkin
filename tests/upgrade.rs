use std::convert::Infallible;
use std::ffi::OsString;
use std::fs;
use std::io::Write as _;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, bail};
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Json, Router};
use chrono::{DateTime, Local};
use data_encoding::{BASE64, HEXLOWER};
use iroh::SecretKey;
use iroh::endpoint::presets;
use proofkin::plan::{
    Journal, Plan, RunContext, SentStep, SquadStore, StepState, run_plan, run_plan_with,
};
use proofkin::protocol::{ALPN, Message, UpgradeStatus, write_message};
use proofkin::upgrade::attestation::{TrustRoot, WORKFLOW};
use proofkin::upgrade::{
    GitHubCli, Installed, PeerUpdater, ReleaseSource, RestartCommand, Upgrade, Version, try_binary,
};
use proofkin::{Access, Agent, AgentConfig, Network, Profile, TrustedPeer};
use reqwest::Url;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, BufReader, Lines};
use tokio::sync::{Notify, Semaphore};

const EXE: &str = env!("CARGO_BIN_EXE_proofkin");
const TARGET: &str = env!("PROOFKIN_TARGET");
const BINARY: &str = if cfg!(windows) {
    "proofkin.exe"
} else {
    "proofkin"
};
const REPO: &str = "test/proofkin";
const LATEST: &str = "/repos/test/proofkin/releases/latest";
const NAMED: &str = "/repos/test/proofkin/releases/tags/v0.0.2";
const TOKEN: &str = "fake-token";
const BEARER: &str = "Bearer fake-token";
const RESET_AT: &str = "1800000000";
/// The GitHub CLI's token in these tests; never the machine's own gh.
const GH_CLI_TOKEN: &str = "gh-cli-token";
const GH_BEARER: &str = "Bearer gh-cli-token";
const USED_GH: &str = "GitHub's limit on requests without a token from this network was used up, so this used the GitHub CLI's sign-in";
const OLD: &[u8] = b"the previously installed binary";
const NEW: &[u8] = b"proofkin 0.0.2";
const PEER_CURRENT: &str = "0.39.0";
const PEER_UPGRADE: &str = "0.40.0";
const PEER_NAMED: &str = "/repos/test/proofkin/releases/tags/v0.40.0";
const PEER_NEW: &[u8] = b"proofkin 0.40.0";
/// The latest release of a GitHub repository that mirrors REPO's releases.
const MIRROR_LATEST: &str = "/repos/mirror/proofkin/releases/latest";
/// The keys of the certificate authority and the transparency log these tests trust, and of
/// one they don't.
const AUTHORITY: [u8; 32] = [7; 32];
const LOG: [u8; 32] = [8; 32];
const UNTRUSTED: [u8; 32] = [9; 32];
const AUTHORITY_NAME: &str = "test certificate authority";
/// The key of the timestamp authority these tests trust, which timestamps Rekor v2 entries.
const TIMESTAMP_AUTHORITY: [u8; 32] = [11; 32];
const TIMESTAMP_AUTHORITY_NAME: &str = "test timestamp authority";
const BUNDLE_V3: &str = "application/vnd.dev.sigstore.bundle.v0.3+json";
const IN_TOTO: &str = "application/vnd.in-toto+json";
/// AlgorithmIdentifier for Ed25519, the key type of every key in these tests.
const ED25519: &[u8] = b"\x30\x05\x06\x03\x2b\x65\x70";

fn archive_name() -> String {
    let extension = if cfg!(windows) { "zip" } else { "tar.gz" };
    format!("proofkin-{TARGET}.{extension}")
}

/// The symbols archive a release publishes beside a Windows build's archive.
fn symbols_name() -> String {
    format!("proofkin-{TARGET}-symbols.zip")
}

fn pack_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in entries {
        zip.start_file(*name, options).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[cfg(windows)]
fn pack(entries: &[(&str, &[u8])]) -> Vec<u8> {
    pack_zip(entries)
}

#[cfg(unix)]
fn pack(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gzip);
    for (name, data) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(data.len() as u64);
        tar.append_data(&mut header, name, *data).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

struct Release {
    status: StatusCode,
    headers: HeaderMap,
    /// The answer to a release lookup that carries a token, if not the same.
    signed: Option<(StatusCode, HeaderMap)>,
    /// Puts a lookup's Authorization header in its answer, where a token must not show.
    echo_token: bool,
    tag: &'static str,
    download_status: StatusCode,
    archive: Option<Vec<u8>>,
    /// The build's symbols archive, listed before `archive`.
    symbols: Option<Vec<u8>>,
    sums: Option<Vec<u8>>,
    /// What its ATTESTATIONS.jsonl attests, if it has one.
    provenance: Option<Provenance>,
}

/// Who an archive's attestation says built it, and the keys that sign it: by default REPO's
/// release workflow, for the release's tag and archive, with the keys `test_trust` trusts.
struct Provenance {
    repo: &'static str,
    workflow: &'static str,
    /// The tag it was built for, if not the release's.
    tag: Option<&'static str>,
    /// The file it attests, if not the release's archive.
    file: Option<Vec<u8>>,
    authority: [u8; 32],
    log: [u8; 32],
    /// Its statement is signed with another key than its certificate's.
    forged: bool,
    /// Its bundle's media type.
    media_type: &'static str,
    /// It is logged as Rekor v2 logs, as GitHub logs public repositories' attestations since
    /// Sigstore moved to it: an inclusion proof and a signed checkpoint instead of a signed
    /// entry timestamp, with its time from an RFC 3161 timestamp.
    rekor_v2: bool,
    /// The key of the timestamp authority that timestamps it, when `rekor_v2`.
    timestamp_authority: [u8; 32],
    /// What is wrong with its Rekor v2 log entry or timestamp, if anything.
    flaw: Option<Flaw>,
}

/// Ways a Rekor v2 attestation can be wrong.
#[derive(Clone, Copy, PartialEq)]
enum Flaw {
    /// Its inclusion proof doesn't lead to the tree its checkpoint signs.
    InclusionProof,
    /// Another key than its log's signed its checkpoint.
    Checkpoint,
    /// Its timestamp names the trusted timestamp authority, but another key signed it.
    TimestampSignature,
    /// Its timestamp is for another signature.
    TimestampImprint,
    /// It has no timestamp, so nothing says when it was signed.
    NoTimestamp,
}

impl Default for Provenance {
    fn default() -> Self {
        Self {
            repo: REPO,
            workflow: WORKFLOW,
            tag: None,
            file: None,
            authority: AUTHORITY,
            log: LOG,
            forged: false,
            media_type: BUNDLE_V3,
            rekor_v2: false,
            timestamp_authority: TIMESTAMP_AUTHORITY,
            flaw: None,
        }
    }
}

impl Provenance {
    /// The Sigstore bundle a GitHub artifact attestation of `release`'s archive is, as a
    /// line of ATTESTATIONS.jsonl.
    fn bundle(&self, release: &Release) -> Vec<u8> {
        let tag = self.tag.unwrap_or(release.tag);
        let file = self.file.as_deref().or(release.archive.as_deref());
        let repository = format!("https://github.com/{}", self.repo);
        let reference = format!("refs/tags/{tag}");
        let signer = format!("{repository}/{}@{reference}", self.workflow);
        let fulcio = |n: u8, text: &str| {
            let mut oid = b"\x2b\x06\x01\x04\x01\x83\xbf\x30\x01".to_vec();
            oid.push(n);
            extension(&oid, false, &der(0x0c, text.as_bytes()))
        };
        let leaf_key = SecretKey::from_bytes(&[10; 32]);
        let leaf = certificate(
            &SecretKey::from_bytes(&self.authority),
            &distinguished_name(AUTHORITY_NAME),
            &leaf_key,
            &sequence(&[]),
            &[
                extension(b"\x55\x1d\x0f", true, &der(0x03, &[0x07, 0x80])),
                extension(
                    b"\x55\x1d\x25",
                    false,
                    &sequence(&[&der(0x06, b"\x2b\x06\x01\x05\x05\x07\x03\x03")]),
                ),
                extension(
                    b"\x55\x1d\x11",
                    true,
                    &sequence(&[&der(0x86, signer.as_bytes())]),
                ),
                fulcio(8, "https://token.actions.githubusercontent.com"),
                fulcio(12, &repository),
                fulcio(14, &reference),
            ],
        );
        // One statement for every archive the workflow built, as release.yml attests them.
        let statement = json!({
            "_type": "https://in-toto.io/Statement/v1",
            "subject": [{
                "name": "proofkin-another-target.tar.gz",
                "digest": {"sha256": "ab".repeat(32)},
            }, {
                "name": archive_name(),
                "digest": {"sha256": HEXLOWER.encode(&Sha256::digest(file.unwrap_or_default()))},
            }],
            "predicateType": "https://slsa.dev/provenance/v1",
            "predicate": {},
        });
        let payload = serde_json::to_vec(&statement).unwrap();
        let mut signed =
            format!("DSSEv1 {} {IN_TOTO} {} ", IN_TOTO.len(), payload.len()).into_bytes();
        signed.extend_from_slice(&payload);
        let statement_key = if self.forged {
            SecretKey::from_bytes(&UNTRUSTED)
        } else {
            leaf_key
        };
        let signature = statement_key.sign(&signed).to_bytes();

        let log_key = SecretKey::from_bytes(&self.log);
        let mut material = json!({"certificate": {"rawBytes": BASE64.encode(&leaf)}});
        if self.rekor_v2 {
            material["tlogEntries"] = json!([self.rekor_v2_entry(&leaf, &payload, &signature)]);
            if self.flaw != Some(Flaw::NoTimestamp) {
                let timestamp = self.timestamp(&signature);
                material["timestampVerificationData"] =
                    json!({"rfc3161Timestamps": [{"signedTimestamp": BASE64.encode(&timestamp)}]});
            }
        } else {
            material["tlogEntries"] =
                json!([rekor_v1_entry(&log_key, &leaf, &payload, &signature)]);
        }
        let bundle = json!({
            "mediaType": self.media_type,
            "verificationMaterial": material,
            "dsseEnvelope": {
                "payload": BASE64.encode(&payload),
                "payloadType": IN_TOTO,
                "signatures": [{"sig": BASE64.encode(&signature)}],
            },
        });
        let mut line = serde_json::to_vec(&bundle).unwrap();
        line.push(b'\n');
        line
    }

    /// A Rekor v2 log entry for the statement `payload` that `leaf`'s key signed with
    /// `signature`: the last of three entries in a tree whose checkpoint the log's key signs,
    /// with no time of its own.
    fn rekor_v2_entry(&self, leaf: &[u8], payload: &[u8], signature: &[u8]) -> serde_json::Value {
        let log_key = SecretKey::from_bytes(&self.log);
        let body = serde_json::to_vec(&json!({
            "apiVersion": "0.0.2",
            "kind": "dsse",
            "spec": {"dsseV002": {
                "payloadHash": {
                    "algorithm": "SHA2_256",
                    "digest": BASE64.encode(&Sha256::digest(payload)),
                },
                "signatures": [{
                    "content": BASE64.encode(signature),
                    "verifier": {
                        "keyDetails": "PKIX_ED25519",
                        "x509Certificate": {"rawBytes": BASE64.encode(leaf)},
                    },
                }],
            }},
        }))
        .unwrap();
        let first = tree_hash(0, &[b"entry 0"]);
        let second = tree_hash(0, &[b"entry 1"]);
        let others = tree_hash(1, &[&first, &second]);
        let root = tree_hash(1, &[&others, &tree_hash(0, &[&body])]);
        let sibling = if self.flaw == Some(Flaw::InclusionProof) {
            second
        } else {
            others
        };
        let checkpoint = format!("rekor.test\n3\n{}\n", BASE64.encode(&root));
        let signer = if self.flaw == Some(Flaw::Checkpoint) {
            SecretKey::from_bytes(&UNTRUSTED)
        } else {
            SecretKey::from_bytes(&self.log)
        };
        // A signed note's signature: a 4-byte key hint, then the signature.
        let mut note_signature = b"hint".to_vec();
        note_signature.extend(signer.sign(checkpoint.as_bytes()).to_bytes());
        let note = format!(
            "{checkpoint}\n\u{2014} rekor.test {}\n",
            BASE64.encode(&note_signature)
        );
        json!({
            "logIndex": "2",
            "logId": {"keyId": BASE64.encode(&Sha256::digest(spki(&log_key)))},
            "kindVersion": {"kind": "dsse", "version": "0.0.2"},
            "inclusionProof": {
                "logIndex": "2",
                "rootHash": BASE64.encode(&root),
                "treeSize": "3",
                "hashes": [BASE64.encode(&sibling)],
                "checkpoint": {"envelope": note},
            },
            "canonicalizedBody": BASE64.encode(&body),
        })
    }

    /// An RFC 3161 timestamp response for `signature`, timestamped now by the timestamp
    /// authority with the key `timestamp_authority`, as a CMS signer with Ed25519.
    fn timestamp(&self, signature: &[u8]) -> Vec<u8> {
        const SHA256: &[u8] = b"\x60\x86\x48\x01\x65\x03\x04\x02\x01";
        const TST_INFO: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x09\x10\x01\x04";
        const CONTENT_TYPE: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x09\x03";
        const MESSAGE_DIGEST: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x09\x04";
        const SIGNED_DATA: &[u8] = b"\x2a\x86\x48\x86\xf7\x0d\x01\x07\x02";
        let sha256 = sequence(&[&der(0x06, SHA256)]);
        let stamped = if self.flaw == Some(Flaw::TimestampImprint) {
            b"another signature".as_slice()
        } else {
            signature
        };
        let time = chrono::Utc::now().format("%Y%m%d%H%M%S.25Z").to_string();
        let tst_info = sequence(&[
            &der(0x02, &[1]),
            &der(0x06, b"\x2a\x03"),
            &sequence(&[&sha256, &der(0x04, &Sha256::digest(stamped))]),
            &der(0x02, &[7]),
            &der(0x18, time.as_bytes()),
        ]);
        let attributes = [
            sequence(&[&der(0x06, CONTENT_TYPE), &der(0x31, &der(0x06, TST_INFO))]),
            sequence(&[
                &der(0x06, MESSAGE_DIGEST),
                &der(0x31, &der(0x04, &Sha256::digest(&tst_info))),
            ]),
        ]
        .concat();
        let name = if self.timestamp_authority == TIMESTAMP_AUTHORITY {
            TIMESTAMP_AUTHORITY_NAME
        } else {
            "another timestamp authority"
        };
        let signer = if self.flaw == Some(Flaw::TimestampSignature) {
            SecretKey::from_bytes(&UNTRUSTED)
        } else {
            SecretKey::from_bytes(&self.timestamp_authority)
        };
        // The signature signs the signed attributes as a SET.
        let signed = signer.sign(&der(0x31, &attributes)).to_bytes();
        let signer_info = sequence(&[
            &der(0x02, &[1]),
            &sequence(&[&distinguished_name(name), &der(0x02, &[1])]),
            &sha256,
            &der(0xa0, &attributes),
            ED25519,
            &der(0x04, &signed),
        ]);
        let signed_data = sequence(&[
            &der(0x02, &[3]),
            &der(0x31, &sha256),
            &sequence(&[&der(0x06, TST_INFO), &der(0xa0, &der(0x04, &tst_info))]),
            &der(0x31, &signer_info),
        ]);
        let token = sequence(&[&der(0x06, SIGNED_DATA), &der(0xa0, &signed_data)]);
        sequence(&[&sequence(&[&der(0x02, &[0])]), &token])
    }
}

/// A Rekor v1 log entry for the statement `payload` that `leaf`'s key signed with
/// `signature`, with the log's signed entry timestamp.
fn rekor_v1_entry(
    log_key: &SecretKey,
    leaf: &[u8],
    payload: &[u8],
    signature: &[u8],
) -> serde_json::Value {
    let pem = format!(
        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
        BASE64.encode(leaf)
    );
    let body = serde_json::to_vec(&json!({
        "apiVersion": "0.0.1",
        "kind": "dsse",
        "spec": {
            "payloadHash": {
                "algorithm": "sha256",
                "value": HEXLOWER.encode(&Sha256::digest(payload)),
            },
            "signatures": [{
                "signature": BASE64.encode(signature),
                "verifier": BASE64.encode(pem.as_bytes()),
            }],
        },
    }))
    .unwrap();
    let log_id = Sha256::digest(spki(log_key));
    let logged = chrono::Utc::now().timestamp();
    let entry = format!(
        r#"{{"body":"{}","integratedTime":{logged},"logID":"{}","logIndex":1}}"#,
        BASE64.encode(&body),
        HEXLOWER.encode(&log_id),
    );
    let promise = log_key.sign(entry.as_bytes()).to_bytes();
    json!({
        "logIndex": "1",
        "logId": {"keyId": BASE64.encode(&log_id)},
        "kindVersion": {"kind": "dsse", "version": "0.0.1"},
        "integratedTime": logged.to_string(),
        "inclusionPromise": {"signedEntryTimestamp": BASE64.encode(&promise)},
        "canonicalizedBody": BASE64.encode(&body),
    })
}

/// A Merkle tree hash (RFC 9162): of a leaf with `prefix` 0, of a node with 1.
fn tree_hash(prefix: u8, parts: &[&[u8]]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update([prefix]);
    for part in parts {
        hasher.update(part);
    }
    hasher.finalize().to_vec()
}

/// The certificate authority, transparency log and timestamp authority the attestations in
/// these tests chain to, as a Sigstore trusted root.
fn test_trust() -> TrustRoot {
    let valid = json!({"start": "2020-01-01T00:00:00Z"});
    let authority = |key: [u8; 32], name: &str| {
        let key = SecretKey::from_bytes(&key);
        let name = distinguished_name(name);
        let certificate = certificate(&key, &name, &key, &name, &[]);
        json!({
            "certChain": {"certificates": [{"rawBytes": BASE64.encode(&certificate)}]},
            "validFor": valid,
        })
    };
    let log = spki(&SecretKey::from_bytes(&LOG));
    let root = json!({
        "mediaType": "application/vnd.dev.sigstore.trustedroot+json;version=0.1",
        "certificateAuthorities": [authority(AUTHORITY, AUTHORITY_NAME)],
        "tlogs": [{
            "baseUrl": "https://rekor.test",
            "hashAlgorithm": "SHA2_256",
            "publicKey": {
                "rawBytes": BASE64.encode(&log),
                "keyDetails": "PKIX_ED25519",
                "validFor": valid,
            },
        }],
        "timestampAuthorities": [authority(TIMESTAMP_AUTHORITY, TIMESTAMP_AUTHORITY_NAME)],
    });
    TrustRoot::from_json(&serde_json::to_vec(&root).unwrap()).unwrap()
}

/// One DER element.
fn der(tag: u8, contents: &[u8]) -> Vec<u8> {
    let mut element = vec![tag];
    if contents.len() < 0x80 {
        element.push(contents.len() as u8);
    } else {
        let length: Vec<u8> = contents
            .len()
            .to_be_bytes()
            .into_iter()
            .skip_while(|&byte| byte == 0)
            .collect();
        element.push(0x80 | length.len() as u8);
        element.extend(length);
    }
    element.extend_from_slice(contents);
    element
}

fn sequence(parts: &[&[u8]]) -> Vec<u8> {
    der(0x30, &parts.concat())
}

/// `key`'s DER SubjectPublicKeyInfo.
fn spki(key: &SecretKey) -> Vec<u8> {
    let mut bits = vec![0];
    bits.extend_from_slice(key.public().as_bytes());
    sequence(&[ED25519, &der(0x03, &bits)])
}

/// A certificate's name with just a common name.
fn distinguished_name(common_name: &str) -> Vec<u8> {
    let attribute = sequence(&[
        &der(0x06, b"\x55\x04\x03"),
        &der(0x0c, common_name.as_bytes()),
    ]);
    sequence(&[&der(0x31, &attribute)])
}

fn extension(oid: &[u8], critical: bool, value: &[u8]) -> Vec<u8> {
    let flag = if critical {
        der(0x01, &[0xff])
    } else {
        Vec::new()
    };
    sequence(&[&der(0x06, oid), &flag, &der(0x04, value)])
}

/// A DER certificate for `subject`'s key, valid for an hour either side of now, signed by
/// `issuer`'s key.
fn certificate(
    issuer: &SecretKey,
    issuer_name: &[u8],
    subject: &SecretKey,
    subject_name: &[u8],
    extensions: &[Vec<u8>],
) -> Vec<u8> {
    let now = chrono::Utc::now().timestamp();
    let time = |seconds| {
        let time = DateTime::from_timestamp(seconds, 0).unwrap();
        der(0x18, time.format("%Y%m%d%H%M%SZ").to_string().as_bytes())
    };
    let validity = sequence(&[&time(now - 3600), &time(now + 3600)]);
    let extensions = if extensions.is_empty() {
        Vec::new()
    } else {
        let list: Vec<&[u8]> = extensions.iter().map(Vec::as_slice).collect();
        der(0xa3, &sequence(&list))
    };
    let tbs = sequence(&[
        b"\xa0\x03\x02\x01\x02",
        &der(0x02, &[1]),
        ED25519,
        issuer_name,
        &validity,
        subject_name,
        &spki(subject),
        &extensions,
    ]);
    let mut signature = vec![0];
    signature.extend(issuer.sign(&tbs).to_bytes());
    sequence(&[&tbs, ED25519, &der(0x03, &signature)])
}

fn rate_limit_headers(reset: Option<&'static str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-ratelimit-remaining", HeaderValue::from_static("0"));
    if let Some(reset) = reset {
        headers.insert("x-ratelimit-reset", HeaderValue::from_static(reset));
    }
    headers
}

impl Release {
    fn new(binary_path: &str, binary: &[u8]) -> Self {
        let archive = pack(&[
            ("README.md", b"readme"),
            ("LICENSE-MIT", b"MIT"),
            ("LICENSE-APACHE", b"Apache"),
            (binary_path, binary),
        ]);
        let mut sums = Vec::new();
        writeln!(sums, "{}  install.sh", "ab".repeat(32)).unwrap();
        let hash = data_encoding::HEXLOWER.encode(&Sha256::digest(&archive));
        writeln!(sums, "{hash}  {}", archive_name()).unwrap();
        Self {
            status: StatusCode::OK,
            headers: HeaderMap::new(),
            signed: None,
            echo_token: false,
            tag: "v0.0.2",
            download_status: StatusCode::OK,
            archive: Some(archive),
            symbols: None,
            sums: Some(sums),
            provenance: Some(Provenance::default()),
        }
    }

    /// The same release with an attestation of `provenance`, or none.
    fn attested(self, provenance: Option<Provenance>) -> Self {
        Self { provenance, ..self }
    }

    /// The same release with the build's symbols archive (its `proofkin.pdb`) too, as
    /// releases publish for Windows builds: first in the assets and in SHA256SUMS.
    fn with_symbols(self) -> Self {
        let symbols = pack_zip(&[("proofkin.pdb", b"the new binary's symbols")]);
        let hash = data_encoding::HEXLOWER.encode(&Sha256::digest(&symbols));
        let mut sums = format!("{hash}  {}\n", symbols_name()).into_bytes();
        sums.extend_from_slice(self.sums.as_deref().unwrap_or_default());
        Self {
            symbols: Some(symbols),
            sums: Some(sums),
            ..self
        }
    }

    fn rate_limited(status: StatusCode, reset: Option<&'static str>) -> Self {
        Self {
            status,
            headers: rate_limit_headers(reset),
            ..Self::default()
        }
    }

    /// GitHub's limit without a token is used up until RESET_AT; a lookup with a token gets
    /// `status` and `headers`.
    fn used_up_without_a_token(self, status: StatusCode, headers: HeaderMap) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            headers: rate_limit_headers(Some(RESET_AT)),
            signed: Some((status, headers)),
            ..self
        }
    }

    fn for_peer() -> Self {
        let path = if cfg!(windows) { BINARY } else { "./proofkin" };
        let mut release = Self::new(path, PEER_NEW);
        release.tag = "v0.40.0";
        release
    }
}

impl Default for Release {
    fn default() -> Self {
        let path = if cfg!(windows) { BINARY } else { "./proofkin" };
        Self::new(path, NEW)
    }
}

struct Request {
    path: String,
    agent: String,
    authorization: Option<String>,
}

/// The GitHub CLI's sign-in for the upgrade, so no test runs the machine's own gh. Without
/// a token it is not signed in.
#[derive(Default)]
struct FakeGh {
    token: Option<&'static str>,
    asked: AtomicUsize,
}

impl FakeGh {
    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl GitHubCli for FakeGh {
    async fn token(&self) -> Option<String> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.token.map(str::to_owned)
    }
}

struct GitHub {
    api: Url,
    requests: Arc<Mutex<Vec<Request>>>,
    latest_finished: Notify,
    gh: FakeGh,
    trust: TrustRoot,
    task: tokio::task::JoinHandle<()>,
}

struct Server {
    api: Url,
    release: Release,
    latest_gate: Option<Arc<Semaphore>>,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl GitHub {
    async fn start(release: Release) -> Self {
        Self::start_with_latest_gate(release, None).await
    }

    async fn start_with_latest_gate(release: Release, latest_gate: Option<Arc<Semaphore>>) -> Self {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let api = Url::parse(&format!("http:{}", listener.local_addr().unwrap())).unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let router = Router::new().fallback(answer).with_state(Arc::new(Server {
            api: api.clone(),
            release,
            latest_gate,
            requests: Arc::clone(&requests),
        }));
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            api,
            requests,
            latest_finished: Notify::new(),
            gh: FakeGh::default(),
            trust: test_trust(),
            task,
        }
    }

    /// The same GitHub, for an upgrade whose GitHub CLI is signed in.
    fn signed_in(mut self) -> Self {
        self.gh.token = Some(GH_CLI_TOKEN);
        self
    }

    fn upgrade<'a>(&'a self, exe: &'a Path, current_version: &'a str) -> Upgrade<'a> {
        Upgrade {
            repo: REPO,
            target: TARGET,
            current_version,
            exe,
            api_base: &self.api,
            token: None,
            token_env: "GH_TOKEN",
            github_cli: &self.gh,
            profiles_root: None,
            source: None,
            trust: &self.trust,
            allow_unattested: false,
        }
    }

    fn paths(&self) -> Vec<String> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .map(|request| request.path.clone())
            .collect()
    }

    async fn wait_for_latest_lookup(&self) {
        tokio::time::timeout(PEER_WAIT, async {
            while !self.paths().iter().any(|path| path == LATEST) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the agent looked up the latest release");
    }

    fn assert_requests(&self, expected: &[(&str, Option<&str>)]) {
        let requests = self.requests.lock().unwrap();
        let actual: Vec<_> = requests
            .iter()
            .map(|request| (request.path.as_str(), request.authorization.as_deref()))
            .collect();
        assert_eq!(actual.as_slice(), expected);
    }
}

impl Drop for GitHub {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn answer(State(server): State<Arc<Server>>, uri: Uri, headers: HeaderMap) -> Response {
    server.requests.lock().unwrap().push(Request {
        path: uri.path().to_owned(),
        agent: headers[header::USER_AGENT].to_str().unwrap().to_owned(),
        authorization: headers
            .get(header::AUTHORIZATION)
            .map(|value| value.to_str().unwrap().to_owned()),
    });
    match uri.path() {
        LATEST | NAMED | PEER_NAMED | MIRROR_LATEST => {
            if uri.path() == LATEST
                && let Some(gate) = &server.latest_gate
            {
                gate.acquire().await.unwrap().forget();
            }
            let release = &server.release;
            let authorization = headers.get(header::AUTHORIZATION);
            let (status, reply_headers) = match (&release.signed, authorization) {
                (Some((status, signed_headers)), Some(_)) => (*status, signed_headers.clone()),
                _ => (release.status, release.headers.clone()),
            };
            if !status.is_success() {
                return (status, reply_headers).into_response();
            }
            if release.echo_token
                && let Some(authorization) = authorization
            {
                // Not a list of assets: the lookup's error quotes it.
                let echoed = authorization.to_str().unwrap();
                return Json(json!({"tag_name": release.tag, "assets": echoed})).into_response();
            }
            let mut assets = Vec::new();
            let mut asset = |name: &str, path| {
                assets.push(json!({
                    "name": name,
                    "browser_download_url": server.api.join(path).unwrap().as_str(),
                }));
            };
            if release.symbols.is_some() {
                asset(&symbols_name(), "symbols");
            }
            if release.archive.is_some() {
                asset(&archive_name(), "archive");
            }
            if release.sums.is_some() {
                asset("SHA256SUMS", "SHA256SUMS");
            }
            if release.provenance.is_some() {
                asset("ATTESTATIONS.jsonl", "ATTESTATIONS.jsonl");
            }
            (
                reply_headers,
                Json(json!({"tag_name": release.tag, "assets": assets})),
            )
                .into_response()
        }
        "/archive" => {
            // Same test listener, but a different host in the redirect URL.
            let mut download = server.api.join("download").unwrap();
            download.set_host(Some("localhost")).unwrap();
            Redirect::temporary(download.as_str()).into_response()
        }
        "/download" => (
            server.release.download_status,
            server.release.archive.clone().unwrap(),
        )
            .into_response(),
        "/symbols" => server.release.symbols.clone().unwrap().into_response(),
        "/SHA256SUMS" => {
            // A transfer without a Content-Length must still respect the body limit.
            let chunk = Ok::<_, Infallible>(server.release.sums.clone().unwrap());
            Body::from_stream(futures_util::stream::iter([chunk])).into_response()
        }
        "/ATTESTATIONS.jsonl" => {
            let release = &server.release;
            release
                .provenance
                .as_ref()
                .unwrap()
                .bundle(release)
                .into_response()
        }
        path => match path.strip_prefix("/mirror/") {
            Some(path) => mirrored(&server.release, path),
            None => StatusCode::NOT_FOUND.into_response(),
        },
    }
}

/// A mirror's address: `latest` holds the latest release's tag, and `<tag>/<file>` its files.
fn mirrored(release: &Release, path: &str) -> Response {
    if path == "latest" {
        return format!("{}\n", release.tag).into_response();
    }
    let file = path
        .strip_prefix(release.tag)
        .and_then(|file| file.strip_prefix('/'));
    let body = match file {
        Some(name) if name == archive_name() => release.archive.clone(),
        Some("SHA256SUMS") => release.sums.clone(),
        Some("ATTESTATIONS.jsonl") => release.provenance.as_ref().map(|p| p.bundle(release)),
        _ => None,
    };
    match body {
        Some(body) => body.into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn installed() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join(BINARY);
    fs::write(&exe, OLD).unwrap();
    (dir, exe)
}

fn assert_only_binary(exe: &Path, contents: &[u8]) {
    assert_eq!(fs::read(exe).unwrap(), contents);
    let lease = format!("{BINARY}.upgrade.lock");
    let files: Vec<_> = fs::read_dir(exe.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name != &lease)
        .collect();
    assert_eq!(files, [BINARY]);
}

async fn read_fake_version(path: &Path) -> Result<String> {
    assert_eq!(path.file_name().unwrap(), format!("{BINARY}.new").as_str());
    Ok(fs::read_to_string(path)?)
}

async fn unexpected_try(_: &Path) -> Result<String> {
    panic!("the candidate should not be run")
}

fn local_reset_time() -> String {
    DateTime::from_timestamp(RESET_AT.parse().unwrap(), 0)
        .unwrap()
        .with_timezone(&Local)
        .format("%H:%M")
        .to_string()
}

#[tokio::test]
async fn cli_lists_and_changes_upgrade_consent_and_can_ask_a_headless_boss() {
    let home = tempfile::tempdir().unwrap();
    let profiles = home.path().join("profiles");
    let worker_profile = Profile::open_in(&profiles, "worker").unwrap();
    let boss_profile = Profile::open_in(&profiles, "boss").unwrap();
    let _running = boss_profile.lock_instance().unwrap();
    let mut worker = peer_config("worker", PEER_CURRENT);
    let mut boss = peer_config("boss", PEER_UPGRADE);
    worker
        .trust
        .allow(allow("boss", boss.secret_key.public(), false));
    boss.trust
        .allow(allow("worker", worker.secret_key.public(), false));
    worker.trust.save(&worker_profile.trust_path()).unwrap();
    boss.trust.save(&boss_profile.trust_path()).unwrap();
    worker.upgrade_profile = Some(worker_profile.clone());
    boss.upgrade_profile = Some(boss_profile.clone());
    let (worker, _worker_events) = Agent::bind(worker).await.unwrap();
    let (boss, _boss_events) = Agent::bind(boss).await.unwrap();
    boss.connect(worker.addr()).await.unwrap();
    tokio::time::timeout(PEER_WAIT, async {
        while boss.peers().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    let cli = |args: &[&str]| {
        let mut command = tokio::process::Command::new(EXE);
        command.env("PROOFKIN_HOME", home.path());
        command.args(args).kill_on_drop(true);
        command
    };
    let stdout = |output: std::process::Output| {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let wait_for_consent = async |allowed| {
        tokio::time::timeout(PEER_WAIT, async {
            while boss.peer_can_upgrade(worker.id()) != allowed {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    };
    let assert_denied = |output: std::process::Output| {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success());
        assert!(
            stderr.contains(
                "To let this boss upgrade it, run `proofkin peers upgrades boss on` on it."
            ),
            "{stderr}"
        );
    };
    let list = ["peers", "list", "--profile", "worker"];
    assert!(stdout(cli(&list).output().await.unwrap()).contains("upgrades off"));
    let ask = ["peers", "upgrade", "worker", "--profile", "boss"];
    assert_denied(cli(&ask).output().await.unwrap());
    assert!(boss.upgrade_activity().is_empty());
    stdout(
        cli(&["peers", "upgrades", "boss", "on", "--profile", "worker"])
            .output()
            .await
            .unwrap(),
    );
    assert!(stdout(cli(&list).output().await.unwrap()).contains("upgrades on"));
    wait_for_consent(true).await;
    assert!(stdout(cli(&ask).output().await.unwrap()).contains("Asked worker"));
    peer_report(&boss, "no release updater").await;
    stdout(
        cli(&["peers", "upgrades", "boss", "off", "--profile", "worker"])
            .output()
            .await
            .unwrap(),
    );
    assert!(stdout(cli(&list).output().await.unwrap()).contains("upgrades off"));
    wait_for_consent(false).await;
    assert_denied(cli(&ask).output().await.unwrap());
    assert_eq!(
        boss.upgrade_activity()
            .iter()
            .filter(|note| note.text == "Asked worker to upgrade to v0.40.0")
            .count(),
        1
    );

    assert!(!boss_profile.reload().unwrap().config.upgrade_peers);
    stdout(
        cli(&["plans", "upgrade-peers", "on", "--profile", "boss"])
            .output()
            .await
            .unwrap(),
    );
    assert!(boss_profile.reload().unwrap().config.upgrade_peers);
    assert!(!boss_profile.reload().unwrap().config.install_releases);
    for (setting, enabled) in [("on", true), ("off", false)] {
        stdout(
            cli(&["plans", "install-releases", setting, "--profile", "boss"])
                .output()
                .await
                .unwrap(),
        );
        let saved = boss_profile.reload().unwrap().config;
        assert_eq!(saved.install_releases, enabled);
        assert!(saved.upgrade_peers, "these settings are independent");
        assert!(!worker_profile.reload().unwrap().config.install_releases);
    }
    let hour = Duration::from_secs(3600);
    assert_eq!(
        boss_profile.reload().unwrap().config.upgrade_drain(),
        Some(hour)
    );
    for (setting, drain) in [
        ("90", Some(hour + hour / 2)),
        ("off", None),
        ("1", Some(Duration::from_secs(60))),
    ] {
        stdout(
            cli(&["plans", "upgrade-drain", setting, "--profile", "boss"])
                .output()
                .await
                .unwrap(),
        );
        assert_eq!(boss_profile.reload().unwrap().config.upgrade_drain(), drain);
    }
    for wrong in ["0", "soon"] {
        let output = cli(&["plans", "upgrade-drain", wrong, "--profile", "boss"])
            .output()
            .await
            .unwrap();
        assert!(!output.status.success(), "{wrong}");
    }
    assert_eq!(
        boss_profile.reload().unwrap().config.upgrade_drain(),
        Some(Duration::from_secs(60))
    );
    worker.shutdown().await;
    boss.shutdown().await;
}

const PEER_WAIT: Duration = Duration::from_secs(15);

fn peer_config(name: &str, version: &str) -> AgentConfig {
    let mut config = AgentConfig::new(name, SecretKey::generate());
    config.version = version.into();
    config.network = Network::Local;
    config.bind = Some("127.0.0.1:0".parse().unwrap());
    config
}

fn allow(name: &str, id: iroh::EndpointId, can_upgrade: bool) -> TrustedPeer {
    TrustedPeer {
        name: name.into(),
        id,
        addrs: Default::default(),
        can_delegate: true,
        can_upgrade,
        can_control: false,
        paused: false,
        tasks_per_hour: 10,
        access: Access::ReadOnly,
        shares: Vec::new(),
        m365: None,
        own: false,
        github: None,
        agents: Vec::new(),
    }
}

async fn peer_report(agent: &Agent, text: &str) {
    tokio::time::timeout(PEER_WAIT, async {
        while !agent
            .upgrade_activity()
            .iter()
            .any(|note| note.text.contains(text))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing {text:?} in {:?}", agent.upgrade_activity()));
}

#[tokio::test]
async fn peer_upgrade_refuses_without_consent_a_newer_version_or_a_release_updater() {
    let key = SecretKey::generate();
    let mut config = peer_config("worker", "0.0.1");
    config.trust.allow(allow("boss", key.public(), false));
    let (worker, _events) = Agent::bind(config).await.unwrap();
    let endpoint = iroh::Endpoint::builder(presets::Minimal)
        .secret_key(key.clone())
        .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
        .unwrap()
        .bind()
        .await
        .unwrap();
    let conn = tokio::time::timeout(PEER_WAIT, endpoint.connect(worker.addr(), ALPN))
        .await
        .unwrap()
        .unwrap();
    let (mut send, recv) = conn.open_bi().await.unwrap();
    let hello = serde_json::from_value(json!({
        "type": "hello", "name": "boss", "addr": endpoint.addr(), "version": "0.0.2",
    }))
    .unwrap();
    write_message(&mut send, &hello).await.unwrap();
    let mut lines = BufReader::new(recv).lines();
    for (request_id, (version, reason)) in [
        ("0.0.2", "does not allow upgrade requests from boss"),
        ("0.0.0", "not newer than v0.0.1"),
        ("v0.0.1", "not newer than v0.0.1"),
        ("0.0.2", "no release updater"),
    ]
    .into_iter()
    .enumerate()
    {
        let request_id = request_id as u64;
        if request_id == 1 {
            worker.allow(allow("boss", key.public(), true));
        }
        write_message(
            &mut send,
            &Message::UpgradeRequest {
                request_id,
                version: version.into(),
            },
        )
        .await
        .unwrap();
        tokio::time::timeout(PEER_WAIT, async {
            loop {
                let line = lines.next_line().await.unwrap().unwrap();
                if let Message::UpgradeStatus {
                    request_id: got,
                    status,
                } = serde_json::from_str(&line).unwrap()
                {
                    assert_eq!(got, request_id);
                    let UpgradeStatus::Refused { reason: text } = status else {
                        panic!("unexpected status: {status:?}");
                    };
                    assert!(text.contains(reason), "{text}");
                    break;
                }
            }
        })
        .await
        .unwrap();
        peer_report(&worker, reason).await;
    }
    worker.shutdown().await;
    endpoint.close().await;
}

type Spawned = (PathBuf, Vec<OsString>);

/// Holds the agents of one install once one of them stages its candidate, until the test
/// lets it go on, and counts the candidates staged.
struct Staging {
    tried: AtomicUsize,
    go: Semaphore,
}

struct FakePeerUpdater {
    github: GitHub,
    command: RestartCommand,
    spawned: Arc<Mutex<Vec<Spawned>>>,
    staging: Option<Arc<Staging>>,
}

/// The version the fake binary at `path` "prints": its contents.
async fn read_installed_version(path: &Path) -> Result<String> {
    Ok(String::from_utf8_lossy(&fs::read(path)?).into_owned())
}

#[async_trait::async_trait]
impl PeerUpdater for FakePeerUpdater {
    async fn latest_release(&self) -> Result<Version> {
        let version = self
            .github
            .upgrade(&self.command.exe, PEER_CURRENT)
            .latest_release()
            .await;
        self.github.latest_finished.notify_one();
        version
    }

    async fn install(&self, version: Version) -> Result<Installed> {
        let staging = self.staging.clone();
        let try_new = async move |path: &Path| {
            if let Some(staging) = &staging {
                staging.tried.fetch_add(1, Ordering::SeqCst);
                staging.go.acquire().await.unwrap().forget();
            }
            read_fake_version(path).await
        };
        let (note, _lock) = self
            .github
            .upgrade(&self.command.exe, PEER_CURRENT)
            .install(version, try_new, read_installed_version)
            .await?;
        let restart = self.command.clone();
        let spawned = self.spawned.clone();
        Ok(Installed {
            restart: Box::new(move || {
                restart.spawn_with(|command| {
                    assert_eq!(fs::read(&restart.exe)?, PEER_NEW);
                    spawned.lock().unwrap().push((
                        PathBuf::from(command.get_program()),
                        command.get_args().map(ToOwned::to_owned).collect(),
                    ));
                    Ok(())
                })
            }),
            note,
        })
    }
}

async fn start_upgrade_pair(updater: Arc<FakePeerUpdater>, profile: &Profile) -> (Agent, Agent) {
    let mut worker = peer_config("worker", PEER_CURRENT);
    worker.secret_key = profile.identity().unwrap();
    let mut boss = peer_config("boss", PEER_UPGRADE);
    worker
        .trust
        .allow(allow("boss", boss.secret_key.public(), true));
    boss.trust
        .allow(allow("worker", worker.secret_key.public(), false));
    worker.trust.save(&profile.trust_path()).unwrap();
    worker.upgrade_profile = Some(profile.clone());
    worker.updater = Some(updater);
    let (worker, _worker_events) = Agent::bind(worker).await.unwrap();
    let (boss, _boss_events) = Agent::bind(boss).await.unwrap();
    boss.connect(worker.addr()).await.unwrap();
    tokio::time::timeout(PEER_WAIT, async {
        while boss.peers().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    (boss, worker)
}

#[tokio::test]
async fn peer_checksum_mismatch_leaves_the_binary_and_reports_the_refusal() {
    let (_dir, exe) = installed();
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "worker").unwrap();
    let mut release = Release::for_peer();
    release.sums = Some(format!("{}  {}", "00".repeat(32), archive_name()).into_bytes());
    let github = GitHub::start(release).await;
    let updater = Arc::new(FakePeerUpdater {
        github,
        command: RestartCommand {
            exe: exe.clone(),
            args: Vec::new(),
            profile: profile.name.clone(),
        },
        spawned: Arc::default(),
        staging: None,
    });
    let (boss, worker) = start_upgrade_pair(updater.clone(), &profile).await;
    boss.request_peer_upgrade("worker").unwrap();
    let why = "doesn't match v0.40.0's SHA256SUMS; nothing was changed";
    peer_report(&boss, why).await;
    peer_report(&worker, why).await;
    assert_only_binary(&exe, OLD);
    assert!(
        !exe.with_file_name(format!("{BINARY}.upgrade.lock"))
            .exists()
    );
    assert!(updater.spawned.lock().unwrap().is_empty());
    assert_eq!(
        updater.github.paths(),
        [PEER_NAMED, "/archive", "/download", "/SHA256SUMS"]
    );
    worker.shutdown().await;
    boss.shutdown().await;
}

#[tokio::test]
async fn peer_rate_limit_is_reported_in_the_boss_feed() {
    let (_dir, exe) = installed();
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "worker").unwrap();
    let release = Release::rate_limited(StatusCode::FORBIDDEN, Some(RESET_AT));
    let updater = Arc::new(FakePeerUpdater {
        github: GitHub::start(release).await,
        command: RestartCommand {
            exe: exe.clone(),
            args: Vec::new(),
            profile: profile.name.clone(),
        },
        spawned: Arc::default(),
        staging: None,
    });
    let (boss, worker) = start_upgrade_pair(updater.clone(), &profile).await;
    boss.request_peer_upgrade("worker").unwrap();
    let until = local_reset_time();
    let why = format!(
        "GitHub's limit on requests without a token from this network is used up until {until}; sign in the GitHub CLI (gh auth login) or set GH_TOKEN to use your account's limit, or try again then; nothing was changed"
    );
    peer_report(&boss, &why).await;
    updater.github.assert_requests(&[(PEER_NAMED, None)]);
    assert_eq!(updater.github.gh.asked(), 1);
    assert_only_binary(&exe, OLD);
    assert!(updater.spawned.lock().unwrap().is_empty());
    worker.shutdown().await;
    boss.shutdown().await;
}

#[tokio::test]
async fn a_peer_upgrade_uses_the_github_cli_sign_in_and_both_feeds_say_so() {
    let (_dir, exe) = installed();
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "worker").unwrap();
    let release = Release::for_peer().used_up_without_a_token(StatusCode::OK, HeaderMap::new());
    let github = GitHub::start(release).await.signed_in();
    let updater = release_updater(github, &profile, &exe, Vec::new());
    let (boss, worker) = start_upgrade_pair(updater.clone(), &profile).await;
    boss.request_peer_upgrade("worker").unwrap();
    peer_report(
        &worker,
        &format!("This agent upgraded to v0.40.0; {USED_GH}"),
    )
    .await;
    peer_report(&boss, &format!("worker upgraded to v0.40.0; {USED_GH}")).await;
    tokio::time::timeout(PEER_WAIT, worker.wait_restarting())
        .await
        .unwrap();
    assert_only_binary(&exe, PEER_NEW);
    assert_eq!(updater.spawned.lock().unwrap().len(), 1);
    updater.github.assert_requests(&[
        (PEER_NAMED, None),
        (PEER_NAMED, Some(GH_BEARER)),
        ("/archive", None),
        ("/download", None),
        ("/SHA256SUMS", None),
        ("/ATTESTATIONS.jsonl", None),
    ]);
    assert_eq!(updater.github.gh.asked(), 1);
    worker.shutdown().await;
    boss.shutdown().await;
}

#[tokio::test]
async fn a_boss_cant_move_an_agent_past_its_pinned_version() {
    let (_dir, exe) = installed();
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&home.path().join("profiles"), "worker").unwrap();
    let cli = |args: &[&str]| {
        let mut command = tokio::process::Command::new(EXE);
        command.env("PROOFKIN_HOME", home.path());
        command.args(args).kill_on_drop(true);
        command
    };
    let pin = async |setting: &str| {
        let output = cli(&["plans", "upgrade-pin", setting, "--profile", "worker"])
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    assert_eq!(
        pin("0.39.5").await.trim(),
        "A boss can ask 'worker' to install releases up to v0.39.5, none newer."
    );
    assert_eq!(
        pin("off").await.trim(),
        "A boss can ask 'worker' to install any newer release."
    );
    assert_eq!(profile.reload().unwrap().config.upgrade_pin, None);
    let output = cli(&["plans", "upgrade-pin", "latest", "--profile", "worker"])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    pin("v0.39.5").await;
    assert_eq!(
        profile.reload().unwrap().config.upgrade_pin,
        Some("0.39.5".parse::<Version>().unwrap())
    );

    let github = GitHub::start(Release::for_peer()).await;
    let updater = release_updater(github, &profile, &exe, Vec::new());
    let (boss, worker) = start_upgrade_pair(updater.clone(), &profile).await;
    boss.request_peer_upgrade("worker").unwrap();
    let why = "this agent's owner pinned it to v0.39.5 or older, so it doesn't install v0.40.0";
    peer_report(&boss, why).await;
    peer_report(&worker, why).await;
    assert!(updater.github.paths().is_empty());
    assert_only_binary(&exe, OLD);
    assert!(updater.spawned.lock().unwrap().is_empty());

    // Up to the pin, and no further.
    pin(PEER_UPGRADE).await;
    boss.request_peer_upgrade("worker").unwrap();
    peer_report(&boss, "worker upgraded to v0.40.0").await;
    tokio::time::timeout(PEER_WAIT, worker.wait_restarting())
        .await
        .unwrap();
    assert_only_binary(&exe, PEER_NEW);
    worker.shutdown().await;
    boss.shutdown().await;
}

#[tokio::test]
async fn a_peer_reports_a_limited_or_refused_github_cli_token_in_the_boss_feed() {
    let until = local_reset_time();
    let cases = [
        (
            StatusCode::TOO_MANY_REQUESTS,
            rate_limit_headers(Some(RESET_AT)),
            format!(
                "GitHub's limit for the GitHub CLI's sign-in is used up until {until}; try again then; nothing was changed"
            ),
        ),
        (
            StatusCode::UNAUTHORIZED,
            HeaderMap::new(),
            "GitHub refused the GitHub CLI's token (HTTP 401): run gh auth login again, or set GH_TOKEN; nothing was changed".to_owned(),
        ),
    ];
    for (status, headers, why) in cases {
        let (_dir, exe) = installed();
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "worker").unwrap();
        let release = Release::for_peer().used_up_without_a_token(status, headers);
        let github = GitHub::start(release).await.signed_in();
        let updater = release_updater(github, &profile, &exe, Vec::new());
        let (boss, worker) = start_upgrade_pair(updater.clone(), &profile).await;
        boss.request_peer_upgrade("worker").unwrap();
        peer_report(
            &boss,
            &format!("worker refused the upgrade to v0.40.0: {why}"),
        )
        .await;
        peer_report(&worker, &why).await;
        for agent in [&boss, &worker] {
            assert!(
                agent
                    .upgrade_activity()
                    .iter()
                    .all(|note| !note.text.contains(GH_CLI_TOKEN))
            );
        }
        updater
            .github
            .assert_requests(&[(PEER_NAMED, None), (PEER_NAMED, Some(GH_BEARER))]);
        assert_eq!(updater.github.gh.asked(), 1);
        assert_only_binary(&exe, OLD);
        assert!(updater.spawned.lock().unwrap().is_empty());
        worker.shutdown().await;
        boss.shutdown().await;
    }
}

#[tokio::test]
async fn peer_upgrade_spawns_the_same_executable_and_arguments_after_the_swap() {
    let (_dir, exe) = installed();
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "worker").unwrap();
    let args: Vec<OsString> = ["--name", "worker", "--workspace", "some folder", "--serve"]
        .into_iter()
        .map(OsString::from)
        .collect();
    let updater = Arc::new(FakePeerUpdater {
        github: GitHub::start(Release::for_peer()).await,
        command: RestartCommand {
            exe: exe.clone(),
            args: args.clone(),
            profile: profile.name.clone(),
        },
        spawned: Arc::default(),
        staging: None,
    });
    let (boss, worker) = start_upgrade_pair(updater.clone(), &profile).await;
    let active = worker.try_work_in_progress().unwrap();
    boss.request_peer_upgrade("worker").unwrap();
    peer_report(&boss, "worker will upgrade to v0.40.0 when idle").await;
    assert!(boss.disconnect(worker.id()));
    tokio::time::timeout(PEER_WAIT, async {
        while !worker.peers().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    drop(active);
    tokio::time::timeout(PEER_WAIT, worker.wait_restarting())
        .await
        .unwrap();
    assert_eq!(*updater.spawned.lock().unwrap(), [(exe.clone(), args)]);
    assert_only_binary(&exe, PEER_NEW);
    peer_report(&worker, "This agent upgraded to v0.40.0").await;
    worker.shutdown().await;
    let mut replacement = peer_config("worker", PEER_UPGRADE);
    replacement.secret_key = profile.identity().unwrap();
    replacement.trust = profile.trust().unwrap();
    replacement.upgrade_profile = Some(profile);
    let (replacement, _events) = Agent::bind(replacement).await.unwrap();
    // Both allowlists had just the endpoint ID. The local port changed at restart.
    replacement.keep_connected(Duration::from_secs(30));
    tokio::time::timeout(PEER_WAIT, async {
        while !boss.peers().iter().any(|peer| {
            peer.id == replacement.id() && peer.version.as_deref() == Some(PEER_UPGRADE)
        }) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    for text in [
        "Asked worker to upgrade to v0.40.0",
        "worker upgraded to v0.40.0",
        "worker is restarting on v0.40.0",
    ] {
        peer_report(&boss, text).await;
    }
    peer_report(&replacement, "This agent is restarting on v0.40.0").await;
    replacement.shutdown().await;
    boss.shutdown().await;
}

/// What an agent's upgrade adds to the feeds when its install already had the release.
const ALREADY_HAD: &str =
    "its install already had this release, so it restarts onto it without downloading it again";

/// Two agents run from one install, and their boss asks both to upgrade at once: one installs
/// the release while the other waits for it, then restarts onto it without staging it again.
/// Neither refuses.
#[tokio::test]
async fn two_agents_of_one_install_asked_together_both_end_on_the_new_version() {
    let (_dir, exe) = installed();
    let home = tempfile::tempdir().unwrap();
    let staging = Arc::new(Staging {
        tried: AtomicUsize::new(0),
        go: Semaphore::new(0),
    });
    let names = ["worker", "worker2"];
    let mut boss = peer_config("boss", PEER_UPGRADE);
    let mut workers = Vec::new();
    let mut updaters = Vec::new();
    for name in names {
        let profile = Profile::open_in(home.path(), name).unwrap();
        let github = GitHub::start(Release::for_peer()).await;
        let mut updater = release_updater(github, &profile, &exe, Vec::new());
        Arc::get_mut(&mut updater).unwrap().staging = Some(staging.clone());
        let mut config = peer_config(name, PEER_CURRENT);
        config.secret_key = profile.identity().unwrap();
        config
            .trust
            .allow(allow("boss", boss.secret_key.public(), true));
        config.trust.save(&profile.trust_path()).unwrap();
        config.upgrade_profile = Some(profile);
        config.updater = Some(updater.clone());
        boss.trust
            .allow(allow(name, config.secret_key.public(), false));
        workers.push(Agent::bind(config).await.unwrap().0);
        updaters.push(updater);
    }
    let (boss, _boss_events) = Agent::bind(boss).await.unwrap();
    for worker in &workers {
        boss.connect(worker.addr()).await.unwrap();
    }
    tokio::time::timeout(PEER_WAIT, async {
        while !workers
            .iter()
            .all(|worker| boss.peer_can_upgrade(worker.id()))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    for name in names {
        boss.request_peer_upgrade(name).unwrap();
    }
    // One stages the release while it holds the install, and both are installing.
    tokio::time::timeout(PEER_WAIT, async {
        while staging.tried.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    for name in names {
        peer_report(&boss, &format!("{name} is installing v0.40.0")).await;
    }
    staging.go.add_permits(1);
    for worker in &workers {
        tokio::time::timeout(PEER_WAIT, worker.wait_restarting())
            .await
            .unwrap();
    }
    for name in names {
        peer_report(&boss, &format!("{name} is restarting on v0.40.0")).await;
    }
    assert_eq!(staging.tried.load(Ordering::SeqCst), 1, "staged once");
    assert_only_binary(&exe, PEER_NEW);
    for updater in &updaters {
        assert_eq!(updater.spawned.lock().unwrap().len(), 1);
    }
    let feed = boss.upgrade_activity();
    assert!(
        feed.iter().all(|note| !note.text.contains("try again")),
        "{feed:?}"
    );
    let already = feed.iter().filter(|note| note.text.contains(ALREADY_HAD));
    assert_eq!(already.count(), 1, "{feed:?}");
    for worker in workers {
        worker.shutdown().await;
    }
    boss.shutdown().await;
}

/// Its owner installed the release where an agent runs from (`proofkin --upgrade`), and its
/// boss asks it for that release: it restarts onto it without looking the release up or
/// downloading it.
#[tokio::test]
async fn an_agent_asked_for_the_version_its_install_has_restarts_without_downloading() {
    let (_dir, exe) = installed();
    fs::write(&exe, PEER_NEW).unwrap();
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "worker").unwrap();
    let github = GitHub::start(Release::for_peer()).await;
    let updater = release_updater(github, &profile, &exe, Vec::new());
    let (boss, worker) = start_upgrade_pair(updater.clone(), &profile).await;
    boss.request_peer_upgrade("worker").unwrap();
    tokio::time::timeout(PEER_WAIT, worker.wait_restarting())
        .await
        .unwrap();
    peer_report(&boss, &format!("worker upgraded to v0.40.0; {ALREADY_HAD}")).await;
    peer_report(&boss, "worker is restarting on v0.40.0").await;
    assert!(updater.github.paths().is_empty(), "nothing was downloaded");
    assert_eq!(updater.spawned.lock().unwrap().len(), 1);
    assert_only_binary(&exe, PEER_NEW);
    worker.shutdown().await;
    boss.shutdown().await;
}

/// A busy worker waits on a request for v0.39.5 when a boss on v0.40.0 asks it to upgrade:
/// the newer request replaces the pending one (the first boss hears so), both feeds say
/// which release it now waits for, and once idle it installs v0.40.0.
#[tokio::test]
async fn a_newer_upgrade_request_replaces_a_pending_one_and_installs_the_newer_release() {
    let (_dir, exe) = installed();
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "worker").unwrap();
    let updater = release_updater(
        GitHub::start(Release::for_peer()).await,
        &profile,
        &exe,
        Vec::new(),
    );
    let mut worker = peer_config("worker", PEER_CURRENT);
    worker.secret_key = profile.identity().unwrap();
    let mut older = peer_config("older-boss", "0.39.5");
    let mut newer = peer_config("newer-boss", PEER_UPGRADE);
    for boss in [&mut older, &mut newer] {
        worker
            .trust
            .allow(allow(&boss.name, boss.secret_key.public(), true));
        boss.trust
            .allow(allow("worker", worker.secret_key.public(), false));
    }
    worker.trust.save(&profile.trust_path()).unwrap();
    worker.upgrade_profile = Some(profile.clone());
    worker.updater = Some(updater.clone());
    let (worker, _worker_events) = Agent::bind(worker).await.unwrap();
    let (older, _older_events) = Agent::bind(older).await.unwrap();
    let (newer, _newer_events) = Agent::bind(newer).await.unwrap();
    for boss in [&older, &newer] {
        boss.connect(worker.addr()).await.unwrap();
        tokio::time::timeout(PEER_WAIT, async {
            while boss.peers().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    }

    let busy = worker.try_work_in_progress().unwrap();
    older.request_peer_upgrade("worker").unwrap();
    peer_report(&older, "worker will upgrade to v0.39.5 when idle").await;
    let refused = "this agent already has an upgrade request";
    newer.request_peer_upgrade("worker").unwrap();
    peer_report(
        &newer,
        "worker will upgrade to v0.40.0 when idle (instead of v0.39.5)",
    )
    .await;
    peer_report(
        &older,
        "worker refused the upgrade to v0.39.5: newer-boss asked for v0.40.0, which replaced this request",
    )
    .await;
    peer_report(
        &worker,
        "This agent will upgrade to v0.40.0 when idle (instead of v0.39.5)",
    )
    .await;
    assert!(
        newer
            .upgrade_activity()
            .iter()
            .all(|note| !note.text.contains(refused)),
        "{:?}",
        newer.upgrade_activity()
    );
    let waits = newer.upgrade_waits();
    assert_eq!(waits[&worker.id()].version, PEER_UPGRADE);
    assert!(!waits[&worker.id()].draining);
    // The same or an older release does not replace it.
    older.request_peer_upgrade("worker").unwrap();
    peer_report(
        &older,
        &format!("worker refused the upgrade to v0.39.5: {refused}"),
    )
    .await;
    assert_eq!(newer.upgrade_waits()[&worker.id()].version, PEER_UPGRADE);

    drop(busy);
    tokio::time::timeout(PEER_WAIT, worker.wait_restarting())
        .await
        .unwrap();
    assert_only_binary(&exe, PEER_NEW);
    assert_eq!(updater.spawned.lock().unwrap().len(), 1);
    peer_report(&worker, "This agent upgraded to v0.40.0").await;
    peer_report(&newer, "worker upgraded to v0.40.0").await;
    assert!(
        updater
            .github
            .paths()
            .iter()
            .all(|path| !path.contains("v0.39.5")),
        "{:?}",
        updater.github.paths()
    );
    worker.shutdown().await;
    older.shutdown().await;
    newer.shutdown().await;
}

/// A worker whose upgrade request waited past the boss's drain time drains: the boss names
/// it in the drains that keep new squad, `#any` and fallback steps off it, and its feed says
/// so once; the drain ends when the worker upgrades.
#[tokio::test]
async fn a_peer_drains_after_its_upgrade_request_waited_and_stops_draining_when_it_upgrades() {
    let (_dir, exe) = installed();
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "worker").unwrap();
    let updater = release_updater(
        GitHub::start(Release::for_peer()).await,
        &profile,
        &exe,
        Vec::new(),
    );
    let (boss, worker) = start_upgrade_pair(updater.clone(), &profile).await;
    let busy = worker.try_work_in_progress().unwrap();
    boss.request_peer_upgrade("worker").unwrap();
    peer_report(&boss, "worker will upgrade to v0.40.0 when idle").await;
    // An hour by default: it has not waited that long.
    assert!(boss.upgrade_drains().is_empty());
    let wait = boss.upgrade_waits()[&worker.id()].clone();
    assert!(!wait.draining && !wait.installing && !wait.now);
    assert!(wait.since <= proofkin::runs::unix_now());

    boss.set_upgrade_drain(Some(Duration::ZERO));
    let drain = boss.upgrade_drains().remove("worker").unwrap();
    assert_eq!(drain.version, PEER_UPGRADE);
    assert!(!drain.failed && !drain.overdue, "{drain:?}");
    assert!(boss.upgrade_waits()[&worker.id()].draining);
    let drains = "worker has waited less than a minute to upgrade to v0.40.0 when idle, so it drains: no new squad, #any or fallback steps go to it until it upgrades, and steps pinned to it wait for the upgrade";
    peer_report(&boss, drains).await;
    boss.upgrade_drains();
    assert_eq!(
        boss.upgrade_activity()
            .iter()
            .filter(|note| note.text == drains)
            .count(),
        1,
        "the feed says it once"
    );
    // With drains off, it takes new steps again.
    boss.set_upgrade_drain(None);
    assert!(boss.upgrade_drains().is_empty());
    boss.set_upgrade_drain(Some(Duration::ZERO));

    drop(busy);
    tokio::time::timeout(PEER_WAIT, worker.wait_restarting())
        .await
        .unwrap();
    assert_only_binary(&exe, PEER_NEW);
    peer_report(&boss, "worker is restarting on v0.40.0").await;
    // Until it is gone to restart, the steps pinned to it wait on (#4163).
    assert!(
        boss.upgrade_drains()
            .values()
            .all(|drain| !drain.failed && !drain.overdue)
    );
    assert!(boss.upgrade_waits().is_empty());
    worker.shutdown().await;
    peer_listed(&boss, "worker", None).await;
    assert!(
        boss.upgrade_drains().is_empty(),
        "the drain ends with the upgrade"
    );
    boss.shutdown().await;
}

/// Upgrade now: a worker that lets the boss control it stops waiting for an idle moment
/// only at that boss's request; one that doesn't refuses, and the boss can't ask without
/// control permission.
#[tokio::test]
async fn upgrade_now_needs_control_permission_and_installs_at_once() {
    let (_dir, exe) = installed();
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "worker").unwrap();
    let updater = release_updater(
        GitHub::start(Release::for_peer()).await,
        &profile,
        &exe,
        Vec::new(),
    );
    let (boss, worker) = start_upgrade_pair(updater.clone(), &profile).await;
    let error = boss.request_peer_upgrade_now("worker").unwrap_err();
    assert!(
        error
            .to_string()
            .contains("does not let this boss control it"),
        "{error:#}"
    );
    let mut controlled = allow("boss", boss.id(), true);
    controlled.can_control = true;
    worker.allow(controlled.clone());
    let mut saved = profile.trust().unwrap();
    saved.allow(controlled);
    saved.save(&profile.trust_path()).unwrap();
    tokio::time::timeout(PEER_WAIT, async {
        while !boss.peers().iter().any(|p| p.can_control) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    boss.request_peer_upgrade_now("worker").unwrap();
    peer_report(
        &boss,
        "Asked worker to stop its tasks and upgrade to v0.40.0 now",
    )
    .await;
    tokio::time::timeout(PEER_WAIT, worker.wait_restarting())
        .await
        .unwrap();
    assert_only_binary(&exe, PEER_NEW);
    peer_report(&worker, "boss asked this agent to upgrade to v0.40.0 now").await;
    peer_report(&boss, "worker upgraded to v0.40.0").await;
    worker.shutdown().await;
    boss.shutdown().await;
}

/// A worker on the peer protocol that answers plan steps as its test says.
struct StepPeer {
    /// The name the boss knows it by.
    name: String,
    endpoint: iroh::Endpoint,
    _connection: iroh::endpoint::Connection,
    writer: iroh::endpoint::SendStream,
    reader: Lines<BufReader<iroh::endpoint::RecvStream>>,
}

impl StepPeer {
    async fn connect(boss: &Agent, key: &SecretKey, version: &str) -> Self {
        // The plan's step runs in the worker's data folder, as a real worker shares it.
        let shares = json!([{"name": "data", "access": "read-only"}]);
        Self::connect_with(boss, key, "worker", version, shares, false).await
    }

    /// A worker the boss knows as `name`, on `version`, sharing `shares` with it, that lets it
    /// ask it to upgrade if `can_upgrade`.
    fn connect_with(
        boss: &Agent,
        key: &SecretKey,
        name: &str,
        version: &str,
        shares: serde_json::Value,
        can_upgrade: bool,
    ) -> impl Future<Output = Self> {
        let says = json!({"version": version, "shares": shares, "can_upgrade": can_upgrade});
        Self::connect_saying(boss, key, name, says)
    }

    /// A worker the boss knows as `name`, whose hello says `says` too.
    async fn connect_saying(
        boss: &Agent,
        key: &SecretKey,
        name: &str,
        says: serde_json::Value,
    ) -> Self {
        let endpoint = iroh::Endpoint::builder(presets::Minimal)
            .secret_key(key.clone())
            .alpns(vec![ALPN.to_vec()])
            .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
            .unwrap()
            .bind()
            .await
            .unwrap();
        let addr = endpoint.addr();
        let (connection, writer, reader) = tokio::time::timeout(PEER_WAIT, async {
            let (dial, connection) = tokio::join!(boss.connect(addr.clone()), async {
                endpoint.accept().await.unwrap().await.unwrap()
            });
            dial.unwrap();
            let (mut writer, recv) = connection.accept_bi().await.unwrap();
            let mut reader = BufReader::new(recv).lines();
            let hello = reader.next_line().await.unwrap().expect("the boss's hello");
            assert!(hello.contains(r#""type":"hello""#), "{hello}");
            let mut hello = json!({
                "type": "hello", "name": name, "addr": addr, "capabilities": ["copilot"],
            });
            for (key, value) in says.as_object().unwrap() {
                hello[key] = value.clone();
            }
            let hello: Message = serde_json::from_value(hello).unwrap();
            write_message(&mut writer, &hello).await.unwrap();
            (connection, writer, reader)
        })
        .await
        .expect("the boss connected to the worker");
        peer_listed(boss, name, says["version"].as_str()).await;
        Self {
            name: name.to_owned(),
            endpoint,
            _connection: connection,
            writer,
            reader,
        }
    }

    /// The id of the next task the boss sends.
    async fn task(&mut self) -> u64 {
        match self
            .next(|message| matches!(message, Message::TaskRequest { .. }))
            .await
        {
            Message::TaskRequest { task_id, .. } => task_id,
            _ => unreachable!("a task"),
        }
    }

    /// The next message the boss sends that `wanted` takes.
    async fn next(&mut self, wanted: impl Fn(&Message) -> bool) -> Message {
        tokio::time::timeout(PEER_WAIT, async {
            loop {
                let line = self.reader.next_line().await.unwrap().expect("boss left");
                if let Ok(message) = serde_json::from_str::<Message>(&line)
                    && wanted(&message)
                {
                    return message;
                }
            }
        })
        .await
        .expect("the boss sent it")
    }

    /// Tells the boss `message`.
    async fn say(&mut self, message: serde_json::Value) {
        let message: Message = serde_json::from_value(message).unwrap();
        write_message(&mut self.writer, &message).await.unwrap();
    }

    async fn answer(&mut self, task_id: u64, ok: bool, output: &str, stopped: Option<&str>) {
        let result = Message::TaskResult {
            task_id,
            ok,
            output: output.into(),
            evidence: None,
            patch: None,
            refused: !ok,
            stopped: stopped.map(Into::into),
            model: None,
            usage: None,
            round: None,
            model_refused: None,
            failed_sign_ins: None,
            quota: None,
            timing: None,
            answer: None,
        };
        write_message(&mut self.writer, &result).await.unwrap();
    }

    /// Answers task `task_id` as done, saying `output`, with its signed `record`.
    async fn done(&mut self, task_id: u64, output: &str, record: proofkin::evidence::Evidence) {
        let result = Message::TaskResult {
            task_id,
            ok: true,
            output: output.into(),
            evidence: Some(Box::new(record)),
            patch: None,
            refused: false,
            stopped: None,
            model: None,
            usage: None,
            round: None,
            model_refused: None,
            failed_sign_ins: None,
            quota: None,
            timing: None,
            answer: None,
        };
        write_message(&mut self.writer, &result).await.unwrap();
    }

    /// Goes away, as a worker does when it restarts on its new binary.
    async fn leave(self, boss: &Agent) {
        self.endpoint.close().await;
        peer_listed(boss, &self.name, None).await;
    }
}

/// Waits until the boss lists peer `name` on `version`, or (None) doesn't list it.
async fn peer_listed(boss: &Agent, name: &str, version: Option<&str>) {
    tokio::time::timeout(PEER_WAIT, async {
        loop {
            let peers = boss.peers();
            let worker = peers.iter().find(|peer| peer.name == name);
            match (worker, version) {
                (None, None) => return,
                (Some(worker), Some(version)) if worker.version.as_deref() == Some(version) => {
                    return;
                }
                _ => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the boss's peers: {:?}", boss.peers()));
}

const UPGRADING: &str = "This agent is installing a Proofkin upgrade; try again shortly";

/// Runs a plan whose step only the worker may take, and sends each card that waits for a
/// peer to the receiver.
fn run_worker_step(
    boss: &Agent,
) -> (
    tokio::task::JoinHandle<std::collections::BTreeMap<String, StepState>>,
    tokio::sync::mpsc::UnboundedReceiver<String>,
) {
    let (cards, waiting) = tokio::sync::mpsc::unbounded_channel();
    let boss = boss.clone();
    let run = tokio::spawn(async move {
        let plan = Plan::parse(UPGRADE_PLAN).unwrap();
        run_plan(&boss, &SquadStore::default(), &plan, move |_, state| {
            if let StepState::WaitingForPeer { progress } = state {
                let _ = cards.send(progress.text.clone());
            }
        })
        .await
    });
    (run, waiting)
}

const UPGRADE_PLAN: &str = "ship @worker Open the pull request";

#[tokio::test]
async fn a_plan_step_refused_by_a_peer_installing_an_upgrade_waits_and_goes_once_it_is_back() {
    let key = SecretKey::generate();
    let mut config = peer_config("boss", PEER_UPGRADE);
    config.trust.allow(allow("worker", key.public(), false));
    let (boss, _events) = Agent::bind(config).await.unwrap();
    let mut worker = StepPeer::connect(&boss, &key, PEER_CURRENT).await;
    let (run, mut waiting) = run_worker_step(&boss);
    let task = worker.task().await;
    worker.answer(task, false, UPGRADING, Some(UPGRADING)).await;
    let card = tokio::time::timeout(PEER_WAIT, waiting.recv())
        .await
        .expect("the step waits")
        .unwrap();
    assert_eq!(
        card,
        format!(
            "waiting for worker to finish installing a Proofkin upgrade; waiting up to {} s \
             for it to come back",
            boss.step_task_grace().as_secs()
        )
    );
    // The worker restarts on its new release; the step waits meanwhile, then goes again.
    worker.leave(&boss).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        !run.is_finished(),
        "the step waits while the worker is away"
    );
    let mut worker = StepPeer::connect(&boss, &key, PEER_UPGRADE).await;
    let again = worker.task().await;
    worker
        .answer(again, true, "pull request #7 opened", None)
        .await;
    let states = tokio::time::timeout(PEER_WAIT, run)
        .await
        .expect("the plan finished")
        .unwrap();
    assert!(
        matches!(&states["ship"], StepState::Done { peer, output, .. }
            if peer == "worker" && output == "pull request #7 opened"),
        "{states:?}"
    );
    boss.shutdown().await;
}

#[tokio::test]
async fn a_plan_step_whose_peer_stays_away_after_its_upgrade_fails_as_a_machine_stop() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let key = SecretKey::generate();
    let mut config = peer_config("boss", PEER_UPGRADE);
    config.trust.allow(allow("worker", key.public(), false));
    config.step_task_grace = Duration::from_secs(2);
    let (boss, _events) = Agent::bind(config).await.unwrap();
    let mut worker = StepPeer::connect(&boss, &key, PEER_CURRENT).await;
    let (run, mut waiting) = run_worker_step(&boss);
    let task = worker.task().await;
    worker.answer(task, false, UPGRADING, Some(UPGRADING)).await;
    tokio::time::timeout(PEER_WAIT, waiting.recv())
        .await
        .expect("the step waits")
        .unwrap();
    worker.leave(&boss).await;
    let states = tokio::time::timeout(PEER_WAIT, run)
        .await
        .expect("the step gave up waiting")
        .unwrap();
    let why = "worker was installing a Proofkin upgrade and didn't come back within 2 s";
    let StepState::Failed {
        peer, machine_stop, ..
    } = &states["ship"]
    else {
        panic!("{states:?}")
    };
    assert_eq!(peer.as_deref(), Some("worker"));
    assert_eq!(machine_stop.as_deref(), Some(why));
    // The boss resumes the run by itself.
    let plan = Plan::parse(UPGRADE_PLAN).unwrap();
    let run = proofkin::runs::RunRecord::new(
        "boss",
        &boss.id().to_string(),
        UPGRADE_PLAN,
        &plan,
        &states,
        0,
    );
    run.save(&profile.runs_dir()).unwrap();
    proofkin::resume::automatic::Retrier::new(
        boss.clone(),
        profile.clone(),
        |_, _| Ok(()),
        |why| panic!("{why}"),
    )
    .saved(&run);
    let pending = proofkin::resume::automatic::waiting(&profile, &[]);
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0].run, run.id);
    assert_eq!(pending[0].reason, format!("ship stopped on worker: {why}"));
    boss.shutdown().await;
}

/// A boss whose worker (`key`), on the release before, was asked to upgrade and waits to be
/// idle, running step first of a plan whose run is returned: the worker, the ids of the upgrade
/// request and of first's task. The boss drains it from now on.
async fn draining_worker(
    boss: &Agent,
    key: &SecretKey,
) -> (
    StepPeer,
    u64,
    u64,
    tokio::task::JoinHandle<std::collections::BTreeMap<String, StepState>>,
) {
    let shares = json!([{"name": "data", "access": "read-only"}]);
    let mut worker = StepPeer::connect_with(boss, key, "worker", PEER_CURRENT, shares, true).await;
    boss.request_peer_upgrade("worker").unwrap();
    let Message::UpgradeRequest { request_id, .. } = worker
        .next(|message| matches!(message, Message::UpgradeRequest { .. }))
        .await
    else {
        unreachable!("an upgrade request");
    };
    worker.say(upgrade_status(request_id, "waiting")).await;
    peer_report(boss, "worker will upgrade to v0.40.0 when idle").await;
    // It doesn't drain yet: a step pinned to it starts there, as before.
    let (first, _) = run_pinned_step(boss, "first @worker Read the docs");
    let task = worker.task().await;
    boss.set_upgrade_drain(Some(Duration::ZERO));
    (worker, request_id, task, first)
}

/// Runs `plan` with an immediate fallback clock (the PinWaits test checks the exact boundary)
/// and sends each card that waits for a peer to the receiver.
fn run_pinned_step(
    boss: &Agent,
    plan: &str,
) -> (
    tokio::task::JoinHandle<std::collections::BTreeMap<String, StepState>>,
    tokio::sync::mpsc::UnboundedReceiver<String>,
) {
    let (cards, waiting) = tokio::sync::mpsc::unbounded_channel();
    let boss = boss.clone();
    let plan = Plan::parse(plan).unwrap();
    let run = tokio::spawn(async move {
        let ctx = RunContext {
            fallback_minute: Some(Duration::ZERO),
            ..RunContext::default()
        };
        let mut squads = SquadStore::default();
        squads
            .set("devboxes", vec!["worker".into(), "other".into()])
            .unwrap();
        run_plan_with(&boss, &squads, &plan, &ctx, move |_, state| {
            if let StepState::WaitingForPeer { progress } = state {
                let _ = cards.send(progress.text.clone());
            }
        })
        .await
    });
    (run, waiting)
}

/// Lets `time` pass on tokio's clock in jumps, short enough to count as awake time. Between them
/// the clock is real for a moment: paused, it would go on only while the connections are quiet.
async fn time_passes(time: Duration) {
    const JUMP: Duration = Duration::from_secs(5);
    let end = tokio::time::Instant::now() + time;
    while tokio::time::Instant::now() < end {
        tokio::time::pause();
        tokio::time::advance(JUMP).await;
        tokio::time::resume();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The peer that did step `step` of `run`, once it ends.
async fn done_on(
    run: tokio::task::JoinHandle<std::collections::BTreeMap<String, StepState>>,
    step: &str,
) -> String {
    let states = tokio::time::timeout(PEER_WAIT, run)
        .await
        .expect("the plan finished")
        .unwrap();
    match &states[step] {
        StepState::Done { peer, .. } => peer.clone(),
        _ => panic!("{states:?}"),
    }
}

const ONE_STEP_LEFT: &str = "waits for worker to upgrade to v0.40.0 (1 step still runs there)";

/// Issue #4163: a step pinned to a worker that drains to upgrade isn't sent to it, neither while
/// another step runs there nor once that step ended: its card says it waits for the upgrade, and
/// the peer names it. The worker upgrades and comes back, and the step starts there on the new
/// release.
#[tokio::test]
async fn a_step_pinned_to_a_draining_peer_starts_there_once_it_has_upgraded() {
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let (boss, _events) = holder_boss(&key, &other_key, None).await;
    let (mut worker, request_id, first_task, first) = draining_worker(&boss, &key).await;
    let (run, mut waiting) = run_pinned_step(&boss, "build @worker Build it");
    assert_eq!(next_card(&mut waiting).await, ONE_STEP_LEFT);
    tokio::time::timeout(PEER_WAIT, async {
        while boss.steps_waiting_for_upgrade("worker").is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the peer names the step that waits for it");
    worker.answer(first_task, true, "read", None).await;
    assert_eq!(done_on(first, "first").await, "worker");
    assert_eq!(
        next_card(&mut waiting).await,
        "waits for worker to upgrade to v0.40.0 (no step runs there now; this one starts there \
         anyway if no upgrade comes within 30 minutes)"
    );
    assert_eq!(boss.pending_steps_to(key.public()), 0);
    for state in ["installing", "restarting"] {
        worker.say(upgrade_status(request_id, state)).await;
    }
    peer_report(&boss, "worker is restarting on v0.40.0").await;
    assert!(
        boss.upgrade_drains()["worker"]
            .pinned_wait("worker")
            .is_some()
    );
    assert_eq!(boss.pending_steps_to(key.public()), 0);
    worker.leave(&boss).await;
    let mut worker = StepPeer::connect(&boss, &key, PEER_UPGRADE).await;
    let task = worker.task().await;
    worker.answer(task, true, "built", None).await;
    assert_eq!(done_on(run, "build").await, "worker");
    assert!(boss.steps_waiting_for_upgrade("worker").is_empty());
    boss.shutdown().await;
}

/// Issue #4163: the upgrade a pinned step waits for fails after the worker went idle: the step
/// starts there anyway, on the old release.
#[tokio::test]
async fn a_step_pinned_to_a_draining_peer_starts_there_once_its_upgrade_failed() {
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let (boss, _events) = holder_boss(&key, &other_key, None).await;
    let (mut worker, request_id, first_task, first) = draining_worker(&boss, &key).await;
    let (run, mut waiting) = run_pinned_step(&boss, "build @worker Build it");
    assert_eq!(next_card(&mut waiting).await, ONE_STEP_LEFT);
    worker.answer(first_task, true, "read", None).await;
    assert_eq!(done_on(first, "first").await, "worker");
    worker.say(upgrade_status(request_id, "installing")).await;
    worker
        .say(json!({"type": "upgrade_status", "request_id": request_id,
            "status": {"state": "refused", "reason": "the download failed"}}))
        .await;
    let task = worker.task().await;
    worker.answer(task, true, "built", None).await;
    assert_eq!(done_on(run, "build").await, "worker");
    boss.shutdown().await;
}

/// Issue #4163: a pinned step with a fallback squad that waits for its worker's upgrade moves to
/// the squad after its `move-after=` minutes, as one that waits for a free slot does.
#[tokio::test]
async fn a_step_waiting_for_its_peers_upgrade_moves_to_its_squad_after_move_after_minutes() {
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let (boss, _events) = holder_boss(&key, &other_key, None).await;
    let shares = json!([{"name": "data", "access": "read-only"}]);
    let mut other =
        StepPeer::connect_with(&boss, &other_key, "other", PEER_UPGRADE, shares, false).await;
    let (mut worker, _, first_task, first) = draining_worker(&boss, &key).await;
    let (run, mut waiting) =
        run_pinned_step(&boss, "build @worker or #devboxes move-after=1 Build it");
    assert_eq!(next_card(&mut waiting).await, ONE_STEP_LEFT);
    let task = other.task().await;
    assert_eq!(boss.pending_steps_to(key.public()), 1, "only first");
    other.answer(task, true, "built", None).await;
    assert_eq!(done_on(run, "build").await, "other");
    worker.answer(first_task, true, "read", None).await;
    assert_eq!(done_on(first, "first").await, "worker");
    boss.shutdown().await;
}

/// Issue #4163: a step pinned to a worker with no fallback of its own waits on for the upgrade
/// while the worker restarts onto it, though another member of its folder's squad could take it
/// and its `move-after=` minutes are over at once: it runs on the worker, back on the release.
#[tokio::test]
async fn a_pinned_step_waits_through_its_peers_restart_rather_than_follow_its_squad() {
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let (boss, _events) = holder_boss(&key, &other_key, None).await;
    let shares = json!([{"name": "data", "access": "read-only"}]);
    let _other =
        StepPeer::connect_with(&boss, &other_key, "other", PEER_UPGRADE, shares, false).await;
    let (mut worker, request_id, first_task, first) = draining_worker(&boss, &key).await;
    let (run, mut waiting) = run_pinned_step(&boss, "build @worker Build it");
    assert_eq!(next_card(&mut waiting).await, ONE_STEP_LEFT);
    worker.answer(first_task, true, "read", None).await;
    assert_eq!(done_on(first, "first").await, "worker");
    for state in ["installing", "restarting"] {
        worker.say(upgrade_status(request_id, state)).await;
    }
    peer_report(&boss, "worker is restarting on v0.40.0").await;
    worker.leave(&boss).await;
    time_passes(Duration::from_secs(30)).await;
    assert_eq!(boss.pending_steps_to(other_key.public()), 0);
    assert!(!run.is_finished());
    let mut worker = StepPeer::connect(&boss, &key, PEER_UPGRADE).await;
    let task = worker.task().await;
    worker.answer(task, true, "built", None).await;
    assert_eq!(done_on(run, "build").await, "worker");
    boss.shutdown().await;
}

/// Issue #4163: the worker a pinned step waits for goes away to restart and never comes back.
/// Once it had the grace a lost connection gets, counted from when it went away, a `pin=strict`
/// step stops as a machine stop, which the boss resumes, and a plain one goes to its squad.
#[tokio::test]
async fn a_step_whose_upgrading_peer_never_returns_stops_or_follows_its_squad_after_the_grace() {
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let (grace, margin) = (Duration::from_secs(60), Duration::from_secs(20));
    let (boss, _events) = holder_boss(&key, &other_key, Some(grace)).await;
    let shares = json!([{"name": "data", "access": "read-only"}]);
    let mut other =
        StepPeer::connect_with(&boss, &other_key, "other", PEER_UPGRADE, shares, false).await;
    let (mut worker, request_id, first_task, first) = draining_worker(&boss, &key).await;
    let (strict, mut strict_waits) = run_pinned_step(&boss, "build @worker pin=strict Build it");
    let (plain, mut plain_waits) = run_pinned_step(&boss, "build @worker Build it");
    assert_eq!(next_card(&mut strict_waits).await, ONE_STEP_LEFT);
    assert_eq!(next_card(&mut plain_waits).await, ONE_STEP_LEFT);
    // While it is connected, waiting longer than the grace ends nothing.
    time_passes(grace + margin).await;
    assert!(!strict.is_finished() && !plain.is_finished());
    worker.answer(first_task, true, "read", None).await;
    assert_eq!(done_on(first, "first").await, "worker");
    for state in ["installing", "restarting"] {
        worker.say(upgrade_status(request_id, state)).await;
    }
    peer_report(&boss, "worker is restarting on v0.40.0").await;
    worker.leave(&boss).await;
    time_passes(grace - margin).await;
    assert!(!strict.is_finished(), "it had its grace to come back");
    assert_eq!(boss.pending_steps_to(other_key.public()), 0);
    time_passes(margin * 2).await;

    let states = tokio::time::timeout(PEER_WAIT, strict)
        .await
        .expect("the strict step gave up waiting")
        .unwrap();
    let StepState::Failed { machine_stop, .. } = &states["build"] else {
        panic!("{states:?}")
    };
    assert_eq!(
        machine_stop.as_deref(),
        Some(
            "worker went away while this step waited for its upgrade and didn't come back \
             within 60 s"
        )
    );
    let task = other.task().await;
    other.answer(task, true, "built", None).await;
    assert_eq!(done_on(plain, "build").await, "other");
    boss.shutdown().await;
}

/// The step whose branch the pull request steps below open, made on worker.
const REVIEW: &str = "review @worker:app Review the change";
/// The pull request step on #devboxes that opens review's branch.
const SHIP_ON_SQUAD: &str = "ship after review pr #devboxes:app";

/// What the workers of these plans share with the boss: folder app, which takes pull request
/// steps.
fn app_share() -> serde_json::Value {
    json!([{"name": "app", "access": "workspace-write", "pull_requests": true}])
}

/// A boss on the newer release that allows worker (`worker`) and other (`other`), the plan
/// step's grace for its peer `grace` if given, with its events.
async fn holder_boss(
    worker: &SecretKey,
    other: &SecretKey,
    grace: Option<Duration>,
) -> (
    Agent,
    tokio::sync::mpsc::UnboundedReceiver<proofkin::agent::Event>,
) {
    Agent::bind(holder_config(worker, other, grace))
        .await
        .unwrap()
}

/// The settings of [`holder_boss`]'s boss.
fn holder_config(worker: &SecretKey, other: &SecretKey, grace: Option<Duration>) -> AgentConfig {
    let mut config = peer_config("boss", PEER_UPGRADE);
    config.trust.allow(allow("worker", worker.public(), false));
    config.trust.allow(allow("other", other.public(), false));
    if let Some(grace) = grace {
        config.step_task_grace = grace;
    }
    config
}

/// Runs step `REVIEW` and pull request step `ship` with #devboxes of worker and other, resumed
/// with review done on worker (`key`): its work committed to branch p2p/boss/1-1, as its signed
/// record says. Each card of ship's that waits for a peer goes to the receiver.
fn run_holder_plan(
    boss: &Agent,
    key: &SecretKey,
    ship: &str,
) -> (
    tokio::task::JoinHandle<std::collections::BTreeMap<String, StepState>>,
    tokio::sync::mpsc::UnboundedReceiver<String>,
) {
    run_holder_steps(boss, ship, Some(reviewed(boss, key, false)))
}

/// Step review, done on worker (`key`): its work committed to branch p2p/boss/1-1, as its
/// signed record says, and kept by the run as a patch if `kept`.
fn reviewed(boss: &Agent, key: &SecretKey, kept: bool) -> StepState {
    StepState::Done {
        peer: "worker".into(),
        output: REVIEWED.into(),
        evidence: Some(review_record(boss, key)),
        verified: true,
        patch: kept.then(|| KEPT_WORK.to_owned()),
        model: None,
        note: None,
        pull: None,
        built_on: None,
    }
}

/// `review`, step review as [`reviewed`] on worker (`key`), with worker's own knowledge, labeled
/// Confidential, in front of its model.
fn confidential(mut review: StepState, key: &SecretKey) -> StepState {
    if let StepState::Done {
        evidence: Some(record),
        ..
    } = &mut review
    {
        record.context = vec![proofkin::evidence::ContextUse {
            source: "knowledge".into(),
            sha256: "0".repeat(64),
            results: 1,
            labels: vec!["Confidential".into()],
        }];
        *record = record.clone().sign(REVIEWED, key);
    }
    review
}

/// What worker says it did in step review.
const REVIEWED: &str = "Reviewed the change and fixed what it found";

/// The patch of worker's commit in step review.
const KEPT_WORK: &str = "diff --git a/parser.rs b/parser.rs\n\
                         --- a/parser.rs\n\
                         +++ b/parser.rs\n\
                         @@ -1 +1 @@\n\
                         -fn parse() {}\n\
                         +fn parse() -> bool { true }\n";

/// Worker's (`key`) signed record of step review for `boss`: its work committed to branch
/// p2p/boss/1-1 of folder app.
fn review_record(boss: &Agent, key: &SecretKey) -> proofkin::evidence::Evidence {
    use proofkin::evidence::{Evidence, EvidenceKind, GitCommit};
    let mut evidence = Evidence::new(EvidenceKind::Task, "worker", key.public(), boss.id(), 1);
    evidence.share = Some("app".into());
    evidence.git = Some(GitCommit {
        branch: "p2p/boss/1-1".into(),
        base: "base".into(),
        commit: Some("c1".into()),
        files: vec!["parser.rs".into()],
        patch_sha256: Some(proofkin::evidence::sha256_hex(KEPT_WORK.as_bytes())),
        merged: None,
        left_out: Vec::new(),
    });
    evidence.sign(REVIEWED, key)
}

/// Runs step `REVIEW` and pull request step `ship` with #devboxes of worker and other, resumed
/// with review ended as `reviewed` says, else running review too. Each card of ship's that waits
/// for a peer goes to the receiver.
fn run_holder_steps(
    boss: &Agent,
    ship: &str,
    reviewed: Option<StepState>,
) -> (
    tokio::task::JoinHandle<std::collections::BTreeMap<String, StepState>>,
    tokio::sync::mpsc::UnboundedReceiver<String>,
) {
    let (cards, waiting) = tokio::sync::mpsc::unbounded_channel();
    let boss = boss.clone();
    let plan = Plan::parse(&format!("{REVIEW}\n{ship}")).unwrap();
    let run = tokio::spawn(async move {
        let mut squads = SquadStore::default();
        squads
            .set("devboxes", vec!["worker".into(), "other".into()])
            .unwrap();
        let mut ctx = RunContext::default();
        if let Some(reviewed) = reviewed {
            ctx.resume.finished.insert("review".into(), reviewed);
        }
        run_plan_with(&boss, &squads, &plan, &ctx, move |id, state| {
            if let StepState::WaitingForPeer { progress } = state
                && id == "ship"
            {
                let _ = cards.send(progress.text.clone());
            }
        })
        .await
    });
    (run, waiting)
}

/// The next card of a step that waits for a peer.
async fn next_card(waiting: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> String {
    tokio::time::timeout(PEER_WAIT, waiting.recv())
        .await
        .expect("the step waits")
        .unwrap()
}

/// What a worker says of its upgrade `request_id`: that it is in `state`.
fn upgrade_status(request_id: u64, state: &str) -> serde_json::Value {
    json!({"type": "upgrade_status", "request_id": request_id, "status": {"state": state}})
}

/// What an idle worker says of its load, paused by its owner or not.
fn idle_load(paused: bool) -> serde_json::Value {
    json!({"type": "load", "running": 0, "queued": 0, "slots": 2, "paused": paused})
}

/// The pull request task the boss sends `worker`, by its id, once it asks it to open its pull
/// request from the branch step review made.
async fn pull_request_task(worker: &mut StepPeer) -> u64 {
    let Message::TaskRequest { task_id, task, .. } = worker
        .next(|message| matches!(message, Message::TaskRequest { .. }))
        .await
    else {
        unreachable!("a task");
    };
    let branch = task.pull_request.as_ref().map(|ask| ask.branch.as_str());
    assert_eq!(branch, Some("p2p/boss/1-1"), "{task:?}");
    task_id
}

/// Waits for `ship` to end as the pull request the worker opened.
async fn opened_by_worker(
    run: tokio::task::JoinHandle<std::collections::BTreeMap<String, StepState>>,
) {
    let states = tokio::time::timeout(PEER_WAIT, run)
        .await
        .expect("the plan finished")
        .unwrap();
    assert!(
        matches!(&states["ship"], StepState::Done { peer, output, .. }
            if peer == "worker" && output == "pull request #7 opened"),
        "{states:?}"
    );
}

/// Issue #2111: a pull request step whose branch's member isn't connected (it went away to
/// restart, say) waits for it rather than fail at once, as a running step waits for its peer,
/// its card saying what it waits for, though another member of its squad is connected. Once
/// the member is back, the step opens its pull request there, from that branch.
#[tokio::test]
async fn a_pull_request_step_waits_for_the_member_holding_its_branch_and_opens_it_there_once_back()
{
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let (boss, _events) = holder_boss(&key, &other_key, None).await;
    let _other =
        StepPeer::connect_with(&boss, &other_key, "other", PEER_CURRENT, app_share(), false).await;
    let worker =
        StepPeer::connect_with(&boss, &key, "worker", PEER_CURRENT, app_share(), false).await;
    worker.leave(&boss).await;
    let (run, mut waiting) = run_holder_plan(&boss, &key, SHIP_ON_SQUAD);
    assert_eq!(
        next_card(&mut waiting).await,
        "waiting for worker to reconnect: it holds the branch from step review"
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        !run.is_finished(),
        "the step waits while the worker is away"
    );
    let mut worker =
        StepPeer::connect_with(&boss, &key, "worker", PEER_CURRENT, app_share(), false).await;
    let task = pull_request_task(&mut worker).await;
    worker
        .answer(task, true, "pull request #7 opened", None)
        .await;
    opened_by_worker(run).await;
    boss.shutdown().await;
}

/// Issues #2111 and #2176: a pull request step whose branch's member stays away past the grace a
/// running step's peer has to come back (here 2 s) fails. On a squad, where the other member
/// doesn't hold the branch, it says how a resume ships it from the work the run kept of the step
/// that made the branch, on another member, or, with none kept, that only that member can ship
/// it. Pinned to that member: it isn't connected, a machine stop, as before, and the step
/// doesn't wait on for good.
#[tokio::test]
async fn a_pull_request_step_whose_branchs_member_stays_away_fails_saying_how_to_ship_it() {
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let grace = Duration::from_secs(2);
    let (boss, _events) = holder_boss(&key, &other_key, Some(grace)).await;
    let _other =
        StepPeer::connect_with(&boss, &other_key, "other", PEER_CURRENT, app_share(), false).await;
    let kept = "worker holds the branch from step review and is offline: resume with \
                `ship: again` to ship it from the kept work on another member";
    let unkept = "worker holds the branch from step review and is offline, and the run kept no \
                  patch of that step's work for another member to ship it from: resume once \
                  worker is back";
    let pinned = "worker is not connected";
    for (ship, kept_work, failed, machine) in [
        (SHIP_ON_SQUAD, true, kept, None),
        (SHIP_ON_SQUAD, false, unkept, None),
        (
            "ship after review pr @worker:app",
            true,
            pinned,
            Some(pinned),
        ),
    ] {
        let started = std::time::Instant::now();
        let review = reviewed(&boss, &key, kept_work);
        let (run, mut waiting) = run_holder_steps(&boss, ship, Some(review));
        assert_eq!(
            next_card(&mut waiting).await,
            "waiting for worker to reconnect: it holds the branch from step review",
            "{ship}"
        );
        let states = tokio::time::timeout(PEER_WAIT, run)
            .await
            .expect("the step gave up waiting")
            .unwrap();
        assert!(started.elapsed() >= grace, "{ship}: it waited its grace");
        let StepState::Failed {
            peer,
            error,
            machine_stop,
            ..
        } = &states["ship"]
        else {
            panic!("{ship}: {states:?}")
        };
        assert_eq!(peer, &None, "{ship}");
        assert_eq!(error, failed, "{ship}");
        assert_eq!(machine_stop.as_deref(), machine, "{ship}");
    }
    boss.shutdown().await;
}

/// Issue #2111: a pull request step whose branch's member installs an upgrade the boss asked
/// for isn't sent to it meanwhile: it waits for the upgrade to end, its card saying so, as the
/// member restarts onto it and goes away. Once the member is back on the new release, the step
/// opens its pull request there.
#[tokio::test]
async fn a_pull_request_step_waits_for_the_member_holding_its_branch_to_restart_onto_its_upgrade() {
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let (boss, _events) = holder_boss(&key, &other_key, None).await;
    let _other =
        StepPeer::connect_with(&boss, &other_key, "other", PEER_CURRENT, app_share(), false).await;
    let mut worker =
        StepPeer::connect_with(&boss, &key, "worker", PEER_CURRENT, app_share(), true).await;
    boss.request_peer_upgrade("worker").unwrap();
    let Message::UpgradeRequest { request_id, .. } = worker
        .next(|message| matches!(message, Message::UpgradeRequest { .. }))
        .await
    else {
        unreachable!("an upgrade request");
    };
    worker.say(upgrade_status(request_id, "installing")).await;
    peer_report(&boss, "worker is installing v0.40.0").await;
    let (run, mut waiting) = run_holder_plan(&boss, &key, SHIP_ON_SQUAD);
    let upgrading = "waiting for worker, which has the branch from step review, to finish its \
                     upgrade and come back";
    assert_eq!(next_card(&mut waiting).await, upgrading);
    let task = worker.next(|message| matches!(message, Message::TaskRequest { .. }));
    let sent = tokio::time::timeout(Duration::from_secs(2), task).await;
    assert!(sent.is_err(), "sent to a member installing an upgrade");
    worker.say(upgrade_status(request_id, "restarting")).await;
    peer_report(&boss, "worker is restarting on v0.40.0").await;
    worker.leave(&boss).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        !run.is_finished(),
        "the step waits while the worker restarts"
    );
    let mut worker =
        StepPeer::connect_with(&boss, &key, "worker", PEER_UPGRADE, app_share(), true).await;
    let task = pull_request_task(&mut worker).await;
    worker
        .answer(task, true, "pull request #7 opened", None)
        .await;
    opened_by_worker(run).await;
    assert!(
        waiting.try_recv().is_err(),
        "its card said the same all along"
    );
    boss.shutdown().await;
}

/// Issue #2111, its race: the member that did the work before a pull request step restarts
/// onto the upgrade the boss asked it for in the same second that work ends. The step, sent to
/// it as it began to install, is refused, and the member goes away to restart: the step waits
/// for it rather than fail as it goes, for want of a member with its branch, its card saying
/// so, and opens its pull request there once the member is back.
#[tokio::test]
async fn a_pull_request_step_waits_for_the_member_that_restarts_onto_its_upgrade_as_its_review_ends()
 {
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let (boss, _events) = holder_boss(&key, &other_key, None).await;
    let _other =
        StepPeer::connect_with(&boss, &other_key, "other", PEER_CURRENT, app_share(), false).await;
    let mut worker =
        StepPeer::connect_with(&boss, &key, "worker", PEER_CURRENT, app_share(), true).await;
    let (run, mut waiting) = run_holder_steps(&boss, SHIP_ON_SQUAD, None);
    let review = worker.task().await;
    // Asked to upgrade while it reviews, it waits to be idle.
    boss.request_peer_upgrade("worker").unwrap();
    let Message::UpgradeRequest { request_id, .. } = worker
        .next(|message| matches!(message, Message::UpgradeRequest { .. }))
        .await
    else {
        unreachable!("an upgrade request");
    };
    worker.say(upgrade_status(request_id, "waiting")).await;
    // Its review done, it is idle: it installs the upgrade at once, refuses the pull request
    // step the boss sends it meanwhile, and restarts.
    worker
        .done(review, REVIEWED, review_record(&boss, &key))
        .await;
    let ship = pull_request_task(&mut worker).await;
    worker.say(upgrade_status(request_id, "installing")).await;
    worker.answer(ship, false, UPGRADING, Some(UPGRADING)).await;
    worker.say(upgrade_status(request_id, "restarting")).await;
    assert_eq!(
        next_card(&mut waiting).await,
        format!(
            "waiting for worker to finish installing a Proofkin upgrade; waiting up to {} s \
             for it to come back",
            boss.step_task_grace().as_secs()
        )
    );
    worker.leave(&boss).await;
    assert_eq!(
        next_card(&mut waiting).await,
        "waiting for worker, which has the branch from step review, to finish its upgrade and \
         come back"
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        !run.is_finished(),
        "the step waits while the worker restarts"
    );
    let mut worker =
        StepPeer::connect_with(&boss, &key, "worker", PEER_UPGRADE, app_share(), true).await;
    let task = pull_request_task(&mut worker).await;
    worker
        .answer(task, true, "pull request #7 opened", None)
        .await;
    opened_by_worker(run).await;
    boss.shutdown().await;
}

/// Issue #2111: the boss doesn't ask a member to upgrade when idle while a pull request step of
/// a running plan is about to take the branch the member holds (here the step waits for the
/// member, paused, to resume): idle, the member would restart before the step took it. Its feed
/// says what the request waits for, and the member is asked once the step has taken the branch,
/// after the step's task, which keeps it busy until it is done.
#[tokio::test]
async fn the_boss_asks_the_member_holding_a_branch_to_upgrade_once_its_step_has_taken_it() {
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let (boss, _events) = holder_boss(&key, &other_key, None).await;
    let mut worker =
        StepPeer::connect_with(&boss, &key, "worker", PEER_CURRENT, app_share(), true).await;
    worker.say(idle_load(true)).await;
    let paused = |boss: &Agent| {
        boss.peers()
            .iter()
            .any(|peer| peer.name == "worker" && peer.pause().is_some())
    };
    tokio::time::timeout(PEER_WAIT, async {
        while !paused(&boss) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the boss sees the worker paused");
    let (run, mut waiting) = run_holder_plan(&boss, &key, SHIP_ON_SQUAD);
    let card = next_card(&mut waiting).await;
    assert!(card.contains("worker is paused by its owner"), "{card}");
    boss.request_peer_upgrade("worker").unwrap();
    peer_report(
        &boss,
        "Will ask worker to upgrade to v0.40.0 once step ship has taken the branch it holds \
         from step review",
    )
    .await;
    assert_eq!(boss.peer_upgrade_status(key.public()), Some("waiting"));
    worker.say(idle_load(false)).await;
    let first = worker
        .next(|message| {
            matches!(
                message,
                Message::TaskRequest { .. } | Message::UpgradeRequest { .. }
            )
        })
        .await;
    let Message::TaskRequest { task_id, .. } = first else {
        panic!("asked to upgrade before its step took its branch: {first:?}");
    };
    let asked = worker
        .next(|message| matches!(message, Message::UpgradeRequest { .. }))
        .await;
    assert!(
        matches!(&asked, Message::UpgradeRequest { version, .. } if version == PEER_UPGRADE),
        "{asked:?}"
    );
    peer_report(&boss, "Asked worker to upgrade to v0.40.0").await;
    worker
        .answer(task_id, true, "pull request #7 opened", None)
        .await;
    opened_by_worker(run).await;
    boss.shutdown().await;
}

/// What other shares with the boss in these plans: folder app, with worktrees, which takes
/// pull request steps.
fn worktree_share() -> serde_json::Value {
    json!([{"name": "app", "access": "workspace-write", "worktrees": true, "pull_requests": true}])
}

/// Other, a member of #devboxes on a release that commits kept work without its model (#2176),
/// as `boss` knows it by `key`.
async fn kept_work_member(boss: &Agent, key: &SecretKey) -> StepPeer {
    let version = proofkin::llm::KEPT_WORK_SINCE;
    StepPeer::connect_with(boss, key, "other", version, worktree_share(), false).await
}

/// The squads of these plans: #devboxes of worker and other.
fn devboxes() -> SquadStore {
    let mut squads = SquadStore::default();
    squads
        .set("devboxes", vec!["worker".into(), "other".into()])
        .unwrap();
    squads
}

/// The record of a run of `boss` (on `profile`) of steps `REVIEW` and `SHIP_ON_SQUAD` that
/// ended as `states` says, saved.
fn saved_holder_run(
    boss: &Agent,
    profile: &Profile,
    states: &std::collections::BTreeMap<String, StepState>,
) -> proofkin::runs::RunRecord {
    saved_run_of(boss, profile, &format!("{REVIEW}\n{SHIP_ON_SQUAD}"), states)
}

/// The record of a run of `boss` (on `profile`) of plan `text` that ended as `states` says,
/// saved.
fn saved_run_of(
    boss: &Agent,
    profile: &Profile,
    text: &str,
    states: &std::collections::BTreeMap<String, StepState>,
) -> proofkin::runs::RunRecord {
    let plan = Plan::parse(text).unwrap();
    let boss_id = boss.id().to_string();
    let run = proofkin::runs::RunRecord::new("boss", &boss_id, text, &plan, states, 0);
    run.save(&profile.runs_dir()).unwrap();
    run
}

/// Run `id` of `boss`'s `profile` resumed with `ship: again` while `peers` does what the boss
/// asks of them: the new run's record, and the cards ship showed while it waited.
async fn resume_ship(
    boss: &Agent,
    profile: &Profile,
    id: &str,
    peers: impl std::future::Future<Output = ()>,
) -> (proofkin::runs::RunRecord, Vec<String>) {
    run_ready(boss, ready_to_ship(boss, profile, id), peers).await
}

/// Run `id` of `boss`'s `profile`, checked and ready to resume with `ship: again`.
fn ready_to_ship(boss: &Agent, profile: &Profile, id: &str) -> proofkin::resume::ReadyResume {
    ready_to_ship_on(devboxes(), boss, profile, id)
}

/// [`ready_to_ship`] with the squads `squads`.
fn ready_to_ship_on(
    squads: SquadStore,
    boss: &Agent,
    profile: &Profile,
    id: &str,
) -> proofkin::resume::ReadyResume {
    use proofkin::resume::{Ask, GoOn};
    let again = GoOn::Again {
        on: None,
        timeout: None,
        model: None,
        effort: None,
    };
    let ask = Ask {
        steps: [("ship".to_owned(), again)].into(),
        note: None,
    };
    proofkin::resume::start_with(boss, profile, squads, id, &ask).expect("it resumes")
}

/// Runs `ready` while `peers` does what `boss` asks of them: the new run's record, and the cards
/// ship showed while it waited.
async fn run_ready(
    boss: &Agent,
    ready: proofkin::resume::ReadyResume,
    peers: impl std::future::Future<Output = ()>,
) -> (proofkin::runs::RunRecord, Vec<String>) {
    let mut cards = Vec::new();
    // Boxed: moved into the wait below, the run's future would take its size on the stack each time.
    let resumed = Box::pin(ready.run(boss, |step, state| {
        if let StepState::WaitingForPeer { progress } = state
            && step == "ship"
        {
            cards.push(progress.text.clone());
        }
    }));
    let (run, ()) = tokio::time::timeout(PEER_WAIT, async { tokio::join!(resumed, peers) })
        .await
        .expect("the resumed run ended");
    (run.expect("its saved work checks out"), cards)
}

/// Other's (`key`) signed record of step review for `boss` in its task `task_id`, made again
/// from the work the run kept: that work committed as it was to branch p2p/boss/2-2.
fn remade_record(boss: &Agent, key: &SecretKey, task_id: u64) -> proofkin::evidence::Evidence {
    use proofkin::evidence::{Evidence, EvidenceKind, GitCommit};
    let mut evidence = Evidence::new(
        EvidenceKind::Task,
        "other",
        key.public(),
        boss.id(),
        task_id,
    );
    evidence.share = Some("app".into());
    evidence.git = Some(GitCommit {
        branch: "p2p/boss/2-2".into(),
        base: "base".into(),
        commit: Some("c2".into()),
        files: vec!["parser.rs".into()],
        patch_sha256: Some(proofkin::evidence::sha256_hex(KEPT_WORK.as_bytes())),
        merged: None,
        left_out: Vec::new(),
    });
    evidence.sign(proofkin::evidence::KEPT_WORK_COMMITTED, key)
}

/// Other (`key`) does what `boss` asks of it to ship step review's work from what the run kept:
/// it is asked to make review's branch again from that work, committing it as it was without
/// its model, then to open ship's pull request from the branch it made.
async fn ship_from_kept_work(other: &mut StepPeer, boss: &Agent, key: &SecretKey) {
    let Message::TaskRequest {
        task_id,
        task,
        origin,
        ..
    } = other
        .next(|message| matches!(message, Message::TaskRequest { .. }))
        .await
    else {
        unreachable!("a task");
    };
    assert_eq!(origin.and_then(|o| o.step).as_deref(), Some("review"));
    assert!(task.kept_work && task.pull_request.is_none(), "{task:?}");
    assert_eq!(task.patch.as_deref(), Some(KEPT_WORK));
    let output = proofkin::evidence::KEPT_WORK_COMMITTED;
    other
        .done(task_id, output, remade_record(boss, key, task_id))
        .await;
    let Message::TaskRequest { task_id, task, .. } = other
        .next(|message| matches!(message, Message::TaskRequest { .. }))
        .await
    else {
        unreachable!("a task");
    };
    let ask = task.pull_request.as_deref().expect("a pull request step");
    assert_eq!(
        (ask.branch.as_str(), ask.commit.as_str()),
        ("p2p/boss/2-2", "c2")
    );
    other
        .answer(task_id, true, "pull request #7 opened", None)
        .await;
}

/// Asserts that the resumed `run` made review again on other from its kept work, saying why,
/// and opened ship's pull request there.
fn shipped_from_kept_work(run: &proofkin::runs::RunRecord, away: &str) {
    let state = |id: &str| &run.steps.iter().find(|s| s.step.id == id).unwrap().state;
    let made =
        format!("made again from its kept work for step ship: worker holds its branch and {away}");
    assert!(
        matches!(state("review"), StepState::Done { peer, verified: true, note: Some(note), .. }
            if peer == "other" && *note == made),
        "{:?}",
        state("review")
    );
    assert!(
        matches!(state("ship"), StepState::Done { peer, output, .. }
            if peer == "other" && output == "pull request #7 opened"),
        "{:?}",
        state("ship")
    );
}

/// Issue #2176: a pull request step on a squad whose branch's member stays offline fails saying
/// how to ship it. Resumed with `ship: again`, it doesn't wait for that member again: the step
/// that made the branch is made again from the work the run kept, on another member of the
/// squad, which is asked to commit that work as it was, without its model; the pull request
/// step's card says so meanwhile. Then the pull request opens there, from that member's branch,
/// with that work, signed by that member.
#[tokio::test]
async fn a_resumed_pull_request_step_ships_from_the_kept_work_on_another_member_while_its_branchs_member_is_offline()
 {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let (boss, _events) = holder_boss(&key, &other_key, Some(Duration::from_secs(2))).await;
    let mut other = kept_work_member(&boss, &other_key).await;
    let (run, _waiting) = run_holder_steps(&boss, SHIP_ON_SQUAD, Some(reviewed(&boss, &key, true)));
    let states = tokio::time::timeout(PEER_WAIT, run)
        .await
        .expect("the step gave up waiting")
        .unwrap();
    let offline = "worker holds the branch from step review and is offline: resume with \
                   `ship: again` to ship it from the kept work on another member";
    assert!(
        matches!(&states["ship"], StepState::Failed { error, .. } if error == offline),
        "{states:?}"
    );
    let first = saved_holder_run(&boss, &profile, &states);

    let shipping = ship_from_kept_work(&mut other, &boss, &other_key);
    let (second, cards) = resume_ship(&boss, &profile, &first.id, shipping).await;
    shipped_from_kept_work(&second, "is offline");
    assert_eq!(
        cards,
        [
            "waiting for step review to be made again from its kept work: worker holds its branch \
          and is offline"
        ]
    );
    // The ledger says review's task went on from its earlier work, and ship's started (#4402).
    let ledger = proofkin::run_ledger::RunLedger::load(&profile.runs_dir(), &second.id).unwrap();
    let went_on = |id: &str| -> Vec<_> {
        (ledger.steps[id].executions.iter())
            .map(|task| (task.member.as_str(), task.continues))
            .collect()
    };
    assert_eq!(went_on("review"), [("other", true)]);
    assert_eq!(went_on("ship"), [("other", false)]);
    boss.shutdown().await;
}

/// Issue #2176: a pull request step on a squad whose branch's member is no longer on the
/// allowlist doesn't wait for it: it fails at once, saying so and how to ship it. Resumed, the
/// step that made the branch is made again from the work the run kept on another member, and
/// the pull request opens there.
#[tokio::test]
async fn a_pull_request_step_whose_branchs_member_is_gone_fails_at_once_and_ships_from_the_kept_work_once_resumed()
 {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let (boss, _events) = holder_boss(&key, &other_key, None).await;
    let mut other = kept_work_member(&boss, &other_key).await;
    assert!(boss.remove_trusted("worker"));
    let (run, mut waiting) =
        run_holder_steps(&boss, SHIP_ON_SQUAD, Some(reviewed(&boss, &key, true)));
    let states = tokio::time::timeout(PEER_WAIT, run)
        .await
        .expect("it doesn't wait for the member")
        .unwrap();
    let gone = "worker holds the branch from step review and is no longer on the allowlist: \
                resume with `ship: again` to ship it from the kept work on another member";
    assert!(
        matches!(&states["ship"], StepState::Failed { error, .. } if error == gone),
        "{states:?}"
    );
    assert!(waiting.try_recv().is_err(), "it waited");
    let first = saved_holder_run(&boss, &profile, &states);

    let shipping = ship_from_kept_work(&mut other, &boss, &other_key);
    let (second, _) = resume_ship(&boss, &profile, &first.id, shipping).await;
    shipped_from_kept_work(&second, "is no longer on the allowlist");
    boss.shutdown().await;
}

/// Issue #2176: resumed while the member holding its branch is online, a pull request step
/// opens its pull request there from that branch, as before: no branch is made again, and the
/// other member gets no task.
#[tokio::test]
async fn a_resumed_pull_request_step_opens_its_pull_request_on_its_branchs_member_while_that_is_online()
 {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let (boss, _events) = holder_boss(&key, &other_key, None).await;
    let mut other = kept_work_member(&boss, &other_key).await;
    let mut worker =
        StepPeer::connect_with(&boss, &key, "worker", PEER_CURRENT, app_share(), false).await;
    let offline = "worker holds the branch from step review and is offline: resume with \
                   `ship: again` to ship it from the kept work on another member";
    let states = std::collections::BTreeMap::from([
        ("review".to_owned(), reviewed(&boss, &key, true)),
        ("ship".to_owned(), StepState::failed(None, offline.into())),
    ]);
    let first = saved_holder_run(&boss, &profile, &states);

    let opening = async {
        let task = pull_request_task(&mut worker).await;
        worker
            .answer(task, true, "pull request #7 opened", None)
            .await;
    };
    let (second, cards) = resume_ship(&boss, &profile, &first.id, opening).await;
    let state = |id: &str| &second.steps.iter().find(|s| s.step.id == id).unwrap().state;
    assert_eq!(state("review"), &states["review"]);
    assert!(
        matches!(state("ship"), StepState::Done { peer, output, .. }
            if peer == "worker" && output == "pull request #7 opened"),
        "{:?}",
        state("ship")
    );
    assert!(cards.is_empty(), "{cards:?}");
    let asked = other.next(|message| matches!(message, Message::TaskRequest { .. }));
    let asked = tokio::time::timeout(Duration::from_secs(1), asked).await;
    assert!(asked.is_err(), "the other member was asked: {asked:?}");
    boss.shutdown().await;
}

/// Issue #2176: kept work goes with the Microsoft 365 labels of the result it was kept from, as
/// earlier work does. Resumed while the member holding the branch is offline, the step that made
/// it is made again on the other member, which may not receive them: it isn't sent the work.
/// The pull request step fails saying why, rather than being skipped, and the step that made
/// the branch ends as it did, its kept work there for another resume.
#[tokio::test]
async fn kept_work_isnt_sent_where_its_labels_may_not_go_and_its_pull_request_step_says_why() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let (boss, _events) = holder_boss(&key, &other_key, None).await;
    let mut other = kept_work_member(&boss, &other_key).await;
    let review = confidential(reviewed(&boss, &key, true), &key);
    let offline = "worker holds the branch from step review and is offline: resume with \
                   `ship: again` to ship it from the kept work on another member";
    let states = std::collections::BTreeMap::from([
        ("review".to_owned(), review),
        ("ship".to_owned(), StepState::failed(None, offline.into())),
    ]);
    let first = saved_holder_run(&boss, &profile, &states);

    let (second, cards) = resume_ship(&boss, &profile, &first.id, async {}).await;
    assert_eq!(
        cards,
        [
            "waiting for step review to be made again from its kept work: worker holds its branch \
          and is offline"
        ]
    );
    let state = |id: &str| &second.steps.iter().find(|s| s.step.id == id).unwrap().state;
    assert_eq!(state("review"), &states["review"]);
    let refused = "worker holds the branch from step review and is offline, and making it again \
                   from the kept work on other failed: step 'review' gets Microsoft 365 content \
                   (labels: Confidential) that other may not receive: it has no Microsoft 365 \
                   grant";
    assert!(
        matches!(state("ship"), StepState::Failed { error, .. } if error.starts_with(refused)),
        "{:?}",
        state("ship")
    );
    let asked = other.next(|message| matches!(message, Message::TaskRequest { .. }));
    let asked = tokio::time::timeout(Duration::from_secs(1), asked).await;
    assert!(
        asked.is_err(),
        "the other member was sent the kept work: {asked:?}"
    );
    boss.shutdown().await;
}

/// Step review as [`REVIEW`], but only worker may ever make its branch.
const STRICT_REVIEW: &str = "review @worker:app pin=strict Review the change";

/// Issue #4013: a resumed pull request step whose branch no connected member can make, as none is
/// connected, isn't kept from its kept work for good: while it waits for the member holding its
/// branch, another member of the squad connects that can make the branch, and the step ships from
/// the kept work there.
#[tokio::test]
async fn a_resumed_pull_request_step_waiting_for_its_branchs_member_ships_on_another_that_connects_later()
 {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let (boss, _events) = holder_boss(&key, &other_key, None).await;
    let states = std::collections::BTreeMap::from([
        ("review".to_owned(), reviewed(&boss, &key, true)),
        (
            "ship".to_owned(),
            StepState::failed(None, "worker is offline".into()),
        ),
    ]);
    let first = saved_holder_run(&boss, &profile, &states);
    let mut connected = None;
    // Boxed: the run's future and the peers' are too large together for a test's stack.
    let peers = Box::pin(async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let other = connected.insert(kept_work_member(&boss, &other_key).await);
        ship_from_kept_work(other, &boss, &other_key).await;
    });
    let (second, cards) = Box::pin(resume_ship(&boss, &profile, &first.id, peers)).await;
    assert_eq!(
        cards,
        [
            "waiting for worker to reconnect: it holds the branch from step review",
            "waiting for step review to be made again from its kept work: worker holds its branch \
             and is offline"
        ]
    );
    shipped_from_kept_work(&second, "is offline");
    boss.shutdown().await;
}

/// Issue #4013: a member that connects once the resume was checked isn't sent the kept work if it
/// has no grant for the Microsoft 365 content of the step that made the branch, here its labeled
/// knowledge, though the kept result names no label: the pull request step goes on waiting for
/// the member holding its branch, and opens its pull request there.
#[tokio::test]
async fn a_resumed_pull_request_step_isnt_remade_where_its_source_steps_content_may_not_go() {
    use proofkin::device::{DeviceFact, Facts, Management, Source};
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let hr = proofkin::knowledge::with_mark("Pay bands", &["HR".into()]);
    profile.knowledge().write("hr", &hr, "").unwrap();
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let mut config = holder_config(&key, &other_key, None);
    let mut worker = allow("worker", key.public(), false);
    worker.m365 = Some(proofkin::M365Grant {
        labels: vec!["HR".into()],
        tools: false,
    });
    config.trust.allow(worker);
    let facts = Facts {
        device: Some(DeviceFact {
            management: Management::Managed,
            source: Source::Found,
        }),
        devbox: None,
    };
    config.trust.remember_device(&key.public(), facts);
    let (boss, _events) = Agent::bind(config).await.unwrap();
    let states = std::collections::BTreeMap::from([
        ("review".to_owned(), reviewed(&boss, &key, true)),
        (
            "ship".to_owned(),
            StepState::failed(None, "worker is offline".into()),
        ),
    ]);
    let review = "review @worker:app context=hr Review the change";
    let text = format!("{review}\n{SHIP_ON_SQUAD}");
    let first = saved_run_of(&boss, &profile, &text, &states);
    // On a managed machine, so only the grant keeps the content from a member.
    let says = |version: &str| {
        json!({
            "version": version, "shares": worktree_share(),
            "device": {"management": "managed", "source": "found"},
        })
    };
    // Kept past the peers' future: dropped with it, worker would leave before its answer arrives.
    let mut back = None;
    // Boxed: the run's future and the peers' are too large together for a test's stack.
    let peers = Box::pin(async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let current = says(proofkin::llm::KEPT_WORK_SINCE);
        let mut other = StepPeer::connect_saying(&boss, &other_key, "other", current).await;
        let asked = other.next(|message| matches!(message, Message::TaskRequest { .. }));
        let asked = tokio::time::timeout(Duration::from_secs(3), asked).await;
        assert!(asked.is_err(), "other was sent the kept work: {asked:?}");
        let worker = StepPeer::connect_saying(&boss, &key, "worker", says(PEER_CURRENT)).await;
        let worker = back.insert(worker);
        let task = pull_request_task(worker).await;
        worker
            .answer(task, true, "pull request #7 opened", None)
            .await;
    });
    let (second, cards) = Box::pin(resume_ship(&boss, &profile, &first.id, peers)).await;
    let waits = "waiting for worker to reconnect: it holds the branch from step review";
    assert!(
        !cards.is_empty() && cards.iter().all(|card| card == waits),
        "{cards:?}"
    );
    let ship = second.steps.iter().find(|s| s.step.id == "ship").unwrap();
    assert!(
        matches!(&ship.state, StepState::Done { peer, .. } if peer == "worker"),
        "{:?}",
        ship.state
    );
    boss.shutdown().await;
}

/// Issue #4013: whether another member can make a resumed pull request step's branch again goes
/// by the squad as it is then, not as the run started: worker, its only member, left once the
/// resume was checked, and other, added to the squad since, ships the step from the kept work.
#[tokio::test]
async fn a_resumed_pull_request_step_ships_from_the_kept_work_on_a_member_added_to_its_squad_since()
{
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let mut only_worker = SquadStore::default();
    only_worker.set("devboxes", vec!["worker".into()]).unwrap();
    only_worker.save(&profile.squads_path()).unwrap();
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let mut config = holder_config(&key, &other_key, None);
    config.squads_path = Some(profile.squads_path());
    let (boss, _events) = Agent::bind(config).await.unwrap();
    let mut other = kept_work_member(&boss, &other_key).await;
    let worker =
        StepPeer::connect_with(&boss, &key, "worker", PEER_CURRENT, app_share(), false).await;
    let states = std::collections::BTreeMap::from([
        ("review".to_owned(), reviewed(&boss, &key, true)),
        (
            "ship".to_owned(),
            StepState::failed(None, "worker is offline".into()),
        ),
    ]);
    let first = saved_holder_run(&boss, &profile, &states);
    let ready = ready_to_ship_on(only_worker, &boss, &profile, &first.id);
    worker.leave(&boss).await;
    let peers = async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        devboxes().save(&profile.squads_path()).unwrap();
        ship_from_kept_work(&mut other, &boss, &other_key).await;
    };
    let (second, cards) = run_ready(&boss, ready, peers).await;
    assert_eq!(
        cards.first().map(String::as_str),
        Some("waiting for worker to reconnect: it holds the branch from step review")
    );
    shipped_from_kept_work(&second, "is offline");
    boss.shutdown().await;
}

/// Issue #4013: a member that holds a pull request step's branch and went away to restart onto
/// its upgrade is waited for as one that is offline, though the squad's other member is paused:
/// the card names it, not the paused one, and the step fails once its grace (here 2 s) passed.
#[tokio::test]
async fn a_pull_request_step_gives_up_on_its_branchs_member_restarting_though_another_is_paused() {
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let grace = Duration::from_secs(2);
    let (boss, _events) = holder_boss(&key, &other_key, Some(grace)).await;
    let mut other =
        StepPeer::connect_with(&boss, &other_key, "other", PEER_CURRENT, app_share(), false).await;
    let mut worker =
        StepPeer::connect_with(&boss, &key, "worker", PEER_CURRENT, app_share(), true).await;
    other.say(idle_load(true)).await;
    boss.request_peer_upgrade("worker").unwrap();
    let Message::UpgradeRequest { request_id, .. } = worker
        .next(|message| matches!(message, Message::UpgradeRequest { .. }))
        .await
    else {
        unreachable!("an upgrade request");
    };
    worker.say(upgrade_status(request_id, "restarting")).await;
    peer_report(&boss, "worker is restarting on v0.40.0").await;
    worker.leave(&boss).await;
    tokio::time::timeout(PEER_WAIT, async {
        while !boss.peers().iter().any(|peer| peer.pause().is_some()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the boss sees other paused");
    let started = std::time::Instant::now();
    let (run, mut waiting) = run_holder_plan(&boss, &key, SHIP_ON_SQUAD);
    assert_eq!(
        next_card(&mut waiting).await,
        "waiting for worker, which has the branch from step review, to finish its upgrade and \
         come back"
    );
    let states = tokio::time::timeout(PEER_WAIT, run)
        .await
        .expect("the step gave up waiting")
        .unwrap();
    assert!(started.elapsed() >= grace, "it waited its grace");
    assert!(
        matches!(&states["ship"], StepState::Failed { error, .. }
            if error.starts_with("worker holds the branch from step review")),
        "{states:?}"
    );
    boss.shutdown().await;
}

/// The resume the boss makes of `run` by itself, once its first delay (5 minutes) passed on a
/// clock of its own, the owner's alerts going to `alerts`.
async fn resumed_by_itself(
    boss: &Agent,
    profile: &Profile,
    run: &proofkin::runs::RunRecord,
    alerts: Arc<Mutex<Vec<String>>>,
) -> proofkin::resume::ReadyResume {
    let run = run.clone();
    let hears = move |retrier: &proofkin::resume::automatic::Retrier| retrier.saved(&run);
    launched_by_itself(boss, profile, alerts, hears).await.1
}

/// The resume the boss launches by itself of the run it hears of as `hears` says, as in
/// [`resumed_by_itself`], after what launched it.
async fn launched_by_itself(
    boss: &Agent,
    profile: &Profile,
    alerts: Arc<Mutex<Vec<String>>>,
    hears: impl FnOnce(&proofkin::resume::automatic::Retrier) + Send + 'static,
) -> (
    proofkin::resume::automatic::Retrier,
    proofkin::resume::ReadyResume,
) {
    let (launch, mut launched) = tokio::sync::mpsc::unbounded_channel();
    let retrier = proofkin::resume::automatic::Retrier::new(
        boss.clone(),
        profile.clone(),
        move |_, ready| {
            launch
                .send(ready)
                .map_err(|_| anyhow::anyhow!("no receiver"))
        },
        {
            let alerts = alerts.clone();
            move |why| alerts.lock().unwrap().push(why)
        },
    );
    let launcher = retrier.clone();
    let ready = tokio::task::spawn_blocking(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(async {
                hears(&launcher);
                tokio::task::yield_now().await;
                tokio::time::advance(Duration::from_secs(5 * 60)).await;
                tokio::time::timeout(Duration::from_secs(3), launched.recv()).await
            })
    })
    .await
    .unwrap();
    match ready {
        Ok(Some(ready)) => (retrier, ready),
        _ => panic!("the run wasn't resumed: {:?}", alerts.lock().unwrap()),
    }
}

/// Issue #4013: a run whose pull request step stopped on worker is resumed by the boss by
/// itself while worker, which holds the step's branch, is offline and other can't make that
/// branch. The new run starts: the step waits, its card naming worker and the step that made
/// the branch, while another step runs on other. Once worker reconnects, the step opens its pull
/// request there, from that branch, with no alert to the owner. The branch stays on worker: the
/// step that made it isn't run again anywhere, though the run kept its work, and other is asked
/// for nothing but its own step.
#[tokio::test]
async fn an_automatic_resume_waits_for_the_offline_member_holding_a_pull_requests_branch_as_other_steps_run()
 {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    profile.save().unwrap();
    devboxes().save(&profile.squads_path()).unwrap();
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let (boss, _events) = holder_boss(&key, &other_key, None).await;
    let mut other = kept_work_member(&boss, &other_key).await;
    let mut stopped = StepState::failed(Some("worker".into()), "worker went away".into());
    if let StepState::Failed { machine_stop, .. } = &mut stopped {
        *machine_stop = Some("peer disconnected before returning a result".into());
    }
    let skipped = StepState::Skipped {
        reason: "the run stopped".into(),
    };
    let states = std::collections::BTreeMap::from([
        ("review".to_owned(), reviewed(&boss, &key, true)),
        ("ship".to_owned(), stopped),
        ("docs".to_owned(), skipped),
    ]);
    let text = format!("{STRICT_REVIEW}\n{SHIP_ON_SQUAD}\ndocs @other:app Write the docs");
    let first = saved_run_of(&boss, &profile, &text, &states);

    let alerts = Arc::new(Mutex::new(Vec::new()));
    let ready = resumed_by_itself(&boss, &profile, &first, alerts.clone()).await;
    let (seen, mut updates) = tokio::sync::mpsc::unbounded_channel();
    let resumed = ready.run(&boss, move |step, state| {
        let _ = seen.send((step.to_owned(), state.clone()));
    });
    let is_task = |message: &Message| matches!(message, Message::TaskRequest { .. });
    let peers = async {
        let Message::TaskRequest {
            task_id, origin, ..
        } = other.next(is_task).await
        else {
            unreachable!("a task");
        };
        assert_eq!(origin.and_then(|o| o.step).as_deref(), Some("docs"));
        let card = loop {
            let (step, state) = updates.recv().await.expect("ship waits");
            if step == "ship"
                && let StepState::WaitingForPeer { progress } = state
            {
                break progress.text;
            }
        };
        assert_eq!(
            card,
            "waiting for worker to reconnect: it holds the branch from step review"
        );
        other.answer(task_id, true, "Wrote the docs", None).await;
        loop {
            let (step, state) = updates.recv().await.expect("docs ends");
            assert!(step != "review", "{state:?}");
            if step == "docs" && matches!(state, StepState::Done { .. }) {
                break;
            }
        }
        let asked = tokio::time::timeout(Duration::from_secs(1), other.next(is_task)).await;
        assert!(asked.is_err(), "other was asked: {asked:?}");
        let mut worker =
            StepPeer::connect_with(&boss, &key, "worker", PEER_CURRENT, app_share(), false).await;
        let task = pull_request_task(&mut worker).await;
        worker
            .answer(task, true, "pull request #7 opened", None)
            .await;
        worker
    };
    let (second, _worker) = tokio::time::timeout(PEER_WAIT, async { tokio::join!(resumed, peers) })
        .await
        .expect("the resumed run ended");
    let second = second.expect("its saved work checks out");
    let state = |id: &str| &second.steps.iter().find(|s| s.step.id == id).unwrap().state;
    assert_eq!(second.resumes.as_deref(), Some(first.id.as_str()));
    assert_eq!(state("review"), &states["review"]);
    assert!(
        matches!(state("ship"), StepState::Done { peer, output, .. }
            if peer == "worker" && output == "pull request #7 opened"),
        "{:?}",
        state("ship")
    );
    let asked = tokio::time::timeout(Duration::from_millis(500), other.next(is_task)).await;
    assert!(asked.is_err(), "other was asked: {asked:?}");
    assert!(
        alerts.lock().unwrap().is_empty(),
        "the owner was alerted: {alerts:?}"
    );
    boss.shutdown().await;
}

/// Issue #4013: a resumed pull request step whose branch no other online member can make, and
/// whose member stays away past the grace (here 2 s), fails saying so, not that a resume ships
/// it on another member; the step that made the branch isn't run again.
#[tokio::test]
async fn a_resumed_pull_request_step_only_its_offline_member_can_ship_fails_saying_to_resume_once_it_is_back()
 {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let (boss, _events) = holder_boss(&key, &other_key, Some(Duration::from_secs(2))).await;
    let _other = kept_work_member(&boss, &other_key).await;
    let states = std::collections::BTreeMap::from([
        ("review".to_owned(), reviewed(&boss, &key, true)),
        (
            "ship".to_owned(),
            StepState::failed(None, "worker is offline".into()),
        ),
    ]);
    let text = format!("{STRICT_REVIEW}\n{SHIP_ON_SQUAD}");
    let first = saved_run_of(&boss, &profile, &text, &states);

    let (second, cards) = resume_ship(&boss, &profile, &first.id, async {}).await;
    assert_eq!(
        cards,
        ["waiting for worker to reconnect: it holds the branch from step review"]
    );
    let state = |id: &str| &second.steps.iter().find(|s| s.step.id == id).unwrap().state;
    assert_eq!(state("review"), &states["review"]);
    let only = "worker holds the branch from step review and is offline, and no other online \
                member can make that branch: resume once worker is back";
    assert!(
        matches!(state("ship"), StepState::Failed { error, .. } if error == only),
        "{:?}",
        state("ship")
    );
    boss.shutdown().await;
}

/// Issue #4013: the member holding the branch leaves once the resume was checked, before the pull
/// request step's turn. With `pin=strict` on the step that made the branch, the step waits for
/// that member too, rather than have the branch made again on the other member from the kept
/// work, and opens its pull request there once the member is back.
#[tokio::test]
async fn a_resumed_pull_request_step_waits_for_its_strictly_pinned_branchs_member_that_leaves_as_the_run_starts()
 {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "boss").unwrap();
    let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
    let (boss, _events) = holder_boss(&key, &other_key, None).await;
    let mut other = kept_work_member(&boss, &other_key).await;
    let worker =
        StepPeer::connect_with(&boss, &key, "worker", PEER_CURRENT, app_share(), false).await;
    let states = std::collections::BTreeMap::from([
        ("review".to_owned(), reviewed(&boss, &key, true)),
        (
            "ship".to_owned(),
            StepState::failed(None, "worker is offline".into()),
        ),
    ]);
    let text = format!("{STRICT_REVIEW}\n{SHIP_ON_SQUAD}");
    let first = saved_run_of(&boss, &profile, &text, &states);
    let ready = ready_to_ship(&boss, &profile, &first.id);
    worker.leave(&boss).await;

    // Kept until the run ends: dropped before the boss reads its answer, it would be away again.
    let mut back = None;
    // Boxed: the run's future and the peers' are too large together for a test's stack.
    let peers = Box::pin(async {
        let asked = other.next(|message| matches!(message, Message::TaskRequest { .. }));
        let asked = tokio::time::timeout(Duration::from_secs(2), asked).await;
        assert!(asked.is_err(), "the other member was asked: {asked:?}");
        let worker =
            StepPeer::connect_with(&boss, &key, "worker", PEER_CURRENT, app_share(), false).await;
        let worker = back.insert(worker);
        let task = pull_request_task(worker).await;
        worker
            .answer(task, true, "pull request #7 opened", None)
            .await;
    });
    let (second, cards) = Box::pin(run_ready(&boss, ready, peers)).await;
    assert_eq!(
        cards,
        ["waiting for worker to reconnect: it holds the branch from step review"]
    );
    let state = |id: &str| &second.steps.iter().find(|s| s.step.id == id).unwrap().state;
    assert_eq!(state("review"), &states["review"]);
    assert!(
        matches!(state("ship"), StepState::Done { peer, .. } if peer == "worker"),
        "{:?}",
        state("ship")
    );
    boss.shutdown().await;
}

const HOUR: u64 = 60 * 60;

/// A run whose pull request step stopped on worker, resumed by its boss by itself while worker,
/// the only member that can open the pull request, is away.
struct AwayRun {
    profile: Profile,
    boss: Agent,
    /// Worker's key.
    key: SecretKey,
    /// Since when the boss saw worker away (Unix seconds).
    since: u64,
    /// What launched the resumed run.
    retrier: proofkin::resume::automatic::Retrier,
    run: tokio::task::JoinHandle<proofkin::runs::RunRecord>,
    /// What ship's card said each time it waited.
    cards: tokio::sync::mpsc::UnboundedReceiver<proofkin::protocol::Progress>,
    /// The owner's alerts.
    alerts: Arc<Mutex<Vec<String>>>,
    _other: StepPeer,
    _home: tempfile::TempDir,
}

/// How the run an [`AwayRun`] resumes stopped.
enum Stopped {
    /// Just now, the boss hearing of it at once.
    Now,
    /// So, its step review's work labeled as [`confidential`] says.
    Confidential,
    /// This many seconds ago, the boss picking its ticket up as it starts again.
    Before(u64),
}

impl AwayRun {
    /// The run with pull request step `ship`, on a boss that saw worker leave `away` seconds
    /// ago, and stay away for `usually` seconds from this time of day on each of the 10 days
    /// before, if given. Its steps' peers have a grace of 1 s to come back.
    async fn start(ship: &str, away: u64, usually: Option<u64>) -> Self {
        let text = format!("{STRICT_REVIEW}\n{ship}");
        Self::start_beside(&text, away, usually, worktree_share(), false).await
    }

    /// [`Self::start`] of plan `text`, with other sharing `share` and paused by its owner if
    /// `paused`.
    async fn start_beside(
        text: &str,
        away: u64,
        usually: Option<u64>,
        share: serde_json::Value,
        paused: bool,
    ) -> Self {
        Self::start_as(text, away, usually, share, paused, Stopped::Now).await
    }

    /// [`Self::start_beside`] of a run that stopped as `how` says.
    async fn start_as(
        text: &str,
        away: u64,
        usually: Option<u64>,
        share: serde_json::Value,
        paused: bool,
        how: Stopped,
    ) -> Self {
        const DAY: u64 = 24 * HOUR;
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        profile.save().unwrap();
        devboxes().save(&profile.squads_path()).unwrap();
        let (key, other_key) = (SecretKey::generate(), SecretKey::generate());
        let now = u64::try_from(Local::now().timestamp()).unwrap();
        let since = now - away;
        let outages: Vec<_> = usually
            .into_iter()
            .flat_map(|usually| (1..=10).rev().map(move |day| (day, usually)))
            .map(|(day, usually)| (since - day * DAY, usually))
            .map(|(from, usually)| json!({"from": from, "to": from + usually}))
            .collect();
        let seen = json!({
            "peers": {key.public().to_string(): {
                "since": now - 13 * DAY, "outages": outages, "away_since": since,
            }},
            "up": [{"from": now - 13 * DAY, "to": now}],
        });
        fs::write(profile.peer_presence_path(), seen.to_string()).unwrap();
        let mut config = holder_config(&key, &other_key, Some(Duration::from_secs(1)));
        config.key_profile = Some(profile.clone());
        let (boss, _events) = Agent::bind(config).await.unwrap();
        let version = proofkin::llm::KEPT_WORK_SINCE;
        let mut other =
            StepPeer::connect_with(&boss, &other_key, "other", version, share, false).await;
        if paused {
            other.say(idle_load(true)).await;
            tokio::time::timeout(PEER_WAIT, async {
                while !boss.peers().iter().any(|peer| peer.pause().is_some()) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the boss sees other paused");
        }

        let mut stopped = StepState::failed(Some("worker".into()), "worker went away".into());
        if let StepState::Failed { machine_stop, .. } = &mut stopped {
            *machine_stop = Some("peer disconnected before returning a result".into());
        }
        let mut review = reviewed(&boss, &key, true);
        if matches!(how, Stopped::Confidential) {
            review = confidential(review, &key);
        }
        if let Stopped::Before(ago) = how
            && let StepState::Done {
                evidence: Some(record),
                ..
            } = &mut review
        {
            record.finished_unix = now - ago;
            *record = record.clone().sign(REVIEWED, &key);
        }
        let mut states = std::collections::BTreeMap::from([
            ("review".to_owned(), review),
            ("ship".to_owned(), stopped),
        ]);
        for step in Plan::parse(text).unwrap().steps {
            states.entry(step.id).or_insert(StepState::Skipped {
                reason: "the run stopped".into(),
            });
        }
        let mut first = saved_run_of(&boss, &profile, text, &states);
        let alerts = Arc::new(Mutex::new(Vec::new()));
        let (retrier, ready) = if let Stopped::Before(ago) = how {
            first.finished_unix = now - ago;
            first.save(&profile.runs_dir()).unwrap();
            let ticket = profile.runs_dir().join(&first.id);
            fs::write(ticket.join("auto-resume.pending"), "").unwrap();
            launched_by_itself(&boss, &profile, alerts.clone(), |boss| boss.restore()).await
        } else {
            let hears = move |boss: &proofkin::resume::automatic::Retrier| boss.saved(&first);
            launched_by_itself(&boss, &profile, alerts.clone(), hears).await
        };
        let (seen, cards) = tokio::sync::mpsc::unbounded_channel();
        let run = tokio::spawn({
            let boss = boss.clone();
            async move {
                let on_update = move |step: &str, state: &StepState| {
                    if let StepState::WaitingForPeer { progress } = state
                        && step == "ship"
                    {
                        let _ = seen.send(progress.clone());
                    }
                };
                let run = ready.run(&boss, on_update).await;
                run.expect("its saved work checks out")
            }
        });
        Self {
            profile,
            boss,
            key,
            since,
            retrier,
            run,
            cards,
            alerts,
            _other: other,
            _home: home,
        }
    }

    /// Asserts that ship waits for worker well past its peer's grace, its card saying for what
    /// and what the owner can do meanwhile, with no alert to the owner.
    async fn still_waits(&mut self) {
        let card = tokio::time::timeout(PEER_WAIT, self.cards.recv())
            .await
            .expect("ship waits")
            .expect("ship waits");
        assert_eq!(
            card.text,
            "waiting for worker to reconnect: it holds the branch from step review"
        );
        assert_eq!(
            card.hint.as_deref(),
            Some(
                "worker is offline: it holds this step's branch; start its machine, or Resume \
                 later"
            )
        );
        assert_eq!(card.waiting, Some(proofkin::protocol::Waiting::Holder));
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(!self.run.is_finished(), "ship gave up on worker");
        self.no_alert();
    }

    fn no_alert(&self) {
        let alerts = self.alerts.lock().unwrap();
        assert!(alerts.is_empty(), "the owner was alerted: {alerts:?}");
    }

    /// The resumed run once it ended, and what the boss does of it then: the owner's alerts,
    /// and whether it means to resume it again.
    async fn ended(self) -> (proofkin::runs::RunRecord, Vec<String>, bool) {
        let run = tokio::time::timeout(PEER_WAIT, self.run)
            .await
            .expect("the resumed run ended")
            .unwrap();
        self.retrier.saved(&run);
        let again = proofkin::resume::automatic::waiting(&self.profile, &[])
            .iter()
            .any(|pending| pending.run == run.id);
        self.boss.shutdown().await;
        let alerts = self.alerts.lock().unwrap().clone();
        (run, alerts, again)
    }

    /// Asserts that the run ends as its owner's, its automatic resumes not used up: ship failed
    /// saying that worker has been offline for `away`, and since when.
    async fn ends_as_the_owners(self, away: &str) {
        let since = DateTime::from_timestamp(i64::try_from(self.since).unwrap(), 0).unwrap();
        let since = since.with_timezone(&Local).format("%H:%M");
        let why = format!(
            "worker has been offline for {away} (since {since}): it holds the branch from step \
             review; resume once worker is back"
        );
        let (run, alerts, again) = self.ended().await;
        let ship = &run
            .steps
            .iter()
            .find(|s| s.step.id == "ship")
            .unwrap()
            .state;
        assert!(
            matches!(ship, StepState::Failed { error, machine_stop: None, .. } if *error == why),
            "{ship:?}"
        );
        assert_eq!(run.automatic_resume.as_ref().unwrap().try_number, 1);
        assert_eq!(alerts, [format!("run {} needs the owner: {why}", run.id)]);
        assert!(!again, "the boss resumes it again");
    }
}

/// The pull request step pinned to the member that made its branch.
const SHIP_ON_WORKER: &str = "ship after review pr @worker:app";

/// Issue #4013: an automatic resume whose pull request step waits for the offline member that
/// holds its branch isn't given up on once the grace a step's peer has to come back (here 1 s)
/// passed, while that member has been away for under 2 hours (here 1): no other automatic
/// resume is spent, the owner isn't alerted, and the step's card says what they can do
/// meanwhile. Once the member is back, the step opens its pull request there and the run is
/// done. So it is for a step on a squad and one pinned to that member.
#[tokio::test]
async fn an_automatic_resume_waits_for_the_member_holding_its_branch_past_the_grace_and_goes_on_once_it_is_back()
 {
    for ship in [SHIP_ON_SQUAD, SHIP_ON_WORKER] {
        let mut away = AwayRun::start(ship, HOUR, None).await;
        away.still_waits().await;
        let key = away.key.clone();
        let mut worker =
            StepPeer::connect_with(&away.boss, &key, "worker", PEER_CURRENT, app_share(), false)
                .await;
        let task = pull_request_task(&mut worker).await;
        worker
            .answer(task, true, "pull request #7 opened", None)
            .await;
        let (run, alerts, again) = away.ended().await;
        let ship = &run
            .steps
            .iter()
            .find(|s| s.step.id == "ship")
            .unwrap()
            .state;
        assert!(
            matches!(ship, StepState::Done { peer, output, .. }
                if peer == "worker" && output == "pull request #7 opened"),
            "{ship:?}"
        );
        assert_eq!(run.automatic_resume.as_ref().unwrap().try_number, 1);
        assert!(alerts.is_empty(), "the owner was alerted: {alerts:?}");
        assert!(!again, "the boss resumes it again");
    }
}

/// Issue #4013: an automatic resume isn't held back, nor spent, because the only other member of
/// the squad, which may make the branch again, can't take its kept work now: its folder isn't
/// shared with worktrees, or its owner paused it. The run starts and the pull request step waits
/// for the member holding its branch, and opens its pull request there once that is back; if it
/// stays away too long, the run is its owner's, saying to resume it once that member is back.
#[tokio::test]
async fn an_automatic_resume_waits_for_its_branchs_member_while_the_other_member_cant_take_the_kept_work()
 {
    let text = format!("{REVIEW}\n{SHIP_ON_SQUAD}");
    for (share, paused) in [(app_share(), false), (worktree_share(), true)] {
        let mut away = AwayRun::start_beside(&text, HOUR, None, share.clone(), paused).await;
        away.still_waits().await;
        let key = away.key.clone();
        let mut worker =
            StepPeer::connect_with(&away.boss, &key, "worker", PEER_CURRENT, app_share(), false)
                .await;
        let task = pull_request_task(&mut worker).await;
        worker
            .answer(task, true, "pull request #7 opened", None)
            .await;
        let (run, alerts, _) = away.ended().await;
        let ship = run.steps.iter().find(|s| s.step.id == "ship").unwrap();
        assert!(
            matches!(&ship.state, StepState::Done { peer, .. } if peer == "worker"),
            "{:?}",
            ship.state
        );
        assert!(alerts.is_empty(), "the owner was alerted: {alerts:?}");

        let late = AwayRun::start_beside(&text, 2 * HOUR + 5 * 60, None, share, paused).await;
        late.ends_as_the_owners("2 h 5 min").await;
    }
}

/// Issue #4013: an automatic resume doesn't make the branch again on a member that may not have
/// the kept work, here labeled Confidential: rather than fail there and end the run, the pull
/// request step waits for the member holding its branch, and the other member is asked nothing.
#[tokio::test]
async fn an_automatic_resume_waits_for_its_branchs_member_while_the_other_may_not_have_the_kept_work()
 {
    let text = format!("{REVIEW}\n{SHIP_ON_SQUAD}");
    let share = worktree_share();
    let mut away = AwayRun::start_as(&text, HOUR, None, share, false, Stopped::Confidential).await;
    away.still_waits().await;
    let is_task = |message: &Message| matches!(message, Message::TaskRequest { .. });
    let asked = tokio::time::timeout(Duration::from_secs(1), away._other.next(is_task)).await;
    assert!(asked.is_err(), "other was asked: {asked:?}");
    away.boss.shutdown().await;
}

/// Issue #4013: an automatic resume the boss picks up as it starts again, 65 minutes after the
/// run stopped, still waits for the offline member holding its pull request's branch: the hour it
/// gives other peers to come back doesn't end it, and the owner isn't alerted.
#[tokio::test]
async fn an_automatic_resume_picked_up_after_an_hour_still_waits_for_the_member_holding_its_branch()
{
    let text = format!("{STRICT_REVIEW}\n{SHIP_ON_SQUAD}");
    let ago = HOUR + 5 * 60;
    let share = worktree_share();
    let mut away = AwayRun::start_as(&text, ago, None, share, false, Stopped::Before(ago)).await;
    away.still_waits().await;
    away.boss.shutdown().await;
}

/// Issue #4013: once the offline member that holds the branch of an automatic resume's pull
/// request step has been away for over 2 hours, with no usual absence known for it, the run is
/// its owner's: the step fails and the owner is alerted, both naming the member and saying for
/// how long and since when it has been away. The boss doesn't resume the run again by itself.
#[tokio::test]
async fn an_automatic_resume_is_the_owners_once_the_member_holding_its_branch_is_away_for_over_2_hours()
 {
    for ship in [SHIP_ON_SQUAD, SHIP_ON_WORKER] {
        let away = AwayRun::start(ship, 2 * HOUR + 5 * 60, None).await;
        away.ends_as_the_owners("2 h 5 min").await;
    }
}

/// Issue #4013: the owner is alerted as soon as an automatic resume's pull request step gives up
/// on the offline member holding its branch, while another step still runs on other, and that
/// step goes on. They aren't alerted again once the run ends.
#[tokio::test]
async fn an_automatic_resume_alerts_the_owner_as_it_gives_up_on_its_branchs_member_while_other_steps_run()
 {
    let text = format!("{STRICT_REVIEW}\n{SHIP_ON_SQUAD}\ndocs @other:app Write the docs");
    let mut away =
        AwayRun::start_beside(&text, 2 * HOUR + 5 * 60, None, worktree_share(), false).await;
    let is_task = |message: &Message| matches!(message, Message::TaskRequest { .. });
    let Message::TaskRequest {
        task_id, origin, ..
    } = away._other.next(is_task).await
    else {
        unreachable!("a task");
    };
    assert_eq!(origin.and_then(|o| o.step).as_deref(), Some("docs"));
    tokio::time::timeout(PEER_WAIT, async {
        while away.alerts.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the owner is alerted while docs runs");
    assert!(!away.run.is_finished(), "docs was stopped");

    away._other
        .answer(task_id, true, "Wrote the docs", None)
        .await;
    let (run, alerts, again) = away.ended().await;
    let state = |id: &str| &run.steps.iter().find(|s| s.step.id == id).unwrap().state;
    assert!(
        matches!(state("docs"), StepState::Done { .. }),
        "{:?}",
        state("docs")
    );
    let StepState::Failed { error, .. } = state("ship") else {
        panic!("{:?}", state("ship"));
    };
    assert_eq!(alerts, [format!("run {} needs the owner: {error}", run.id)]);
    assert!(!again, "the boss resumes it again");
}

/// Issue #4013: a member the boss learned is usually away for 8 hours from this time of day on
/// (#1943), a night's sleep say, isn't given up on once it has been away for over 2 hours
/// (here 3), only once it has been for longer than usual (here 9).
#[tokio::test]
async fn an_automatic_resume_gives_a_member_usually_away_for_longer_than_2_hours_its_usual_absence()
{
    let mut asleep = AwayRun::start(SHIP_ON_SQUAD, 3 * HOUR, Some(8 * HOUR)).await;
    asleep.still_waits().await;
    asleep.run.abort();
    asleep.boss.shutdown().await;
    let late = AwayRun::start(SHIP_ON_SQUAD, 9 * HOUR, Some(8 * HOUR)).await;
    late.ends_as_the_owners("9 h").await;
}

/// A boss its sign-in service runs, and restarts when asked (#1800), on profile `boss` in
/// `home`, with its events.
async fn service_boss(
    home: &Path,
) -> (
    Agent,
    Profile,
    tokio::sync::mpsc::UnboundedReceiver<proofkin::agent::Event>,
) {
    let profile = Profile::open_in(home, "boss").unwrap();
    profile.save().unwrap();
    let mut config = peer_config("boss", PEER_UPGRADE);
    config.upgrade_profile = Some(profile.clone());
    config.service = true;
    let service = json!({ "args": [], "working_dir": home });
    fs::write(profile.dir.join("service.json"), service.to_string()).unwrap();
    let (boss, events) = Agent::bind(config).await.unwrap();
    (boss, profile, events)
}

/// `proofkin --upgrade` asks `profile`'s agent, which its sign-in service runs, to restart to
/// v999.0.0. The request is written whole, as `--upgrade` writes it: the agent drops one it
/// reads half written, empty say, at once and without restarting (#2087).
fn ask_restart(profile: &Profile) {
    proofkin::store::write_atomic(&profile.dir.join("service-restart"), b"999.0.0").unwrap();
}

/// A plan run of `boss`, kept for a restart with `journal`, whose one step is its owner's
/// sign-off.
fn sign_off_run(
    boss: &Agent,
    journal: Journal,
) -> tokio::task::JoinHandle<std::collections::BTreeMap<String, StepState>> {
    let boss = boss.clone();
    tokio::spawn(async move {
        let plan = Plan::parse("ok approve @me Ship it?").unwrap();
        let ctx = RunContext {
            journal: Some(journal),
            ..RunContext::default()
        };
        run_plan_with(&boss, &SquadStore::default(), &plan, &ctx, |_, _| {}).await
    })
}

/// The id of the sign-off `boss` asks its owner for, once it asks.
async fn asked_sign_off(boss: &Agent) -> u64 {
    tokio::time::timeout(PEER_WAIT, async {
        loop {
            if let Some(asked) = boss.approvals().first() {
                return asked.id;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the run asks for its sign-off")
}

/// Issue #1800: a plan run kept for a restart holds a restart its owner asked for back while
/// it does something the restart would cut short, here saving its record of the sign-off it
/// asks for (which the test holds up), and not while it then waits for that sign-off.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_requested_restart_waits_while_a_run_saves_its_record_not_while_it_waits() {
    let home = tempfile::tempdir().unwrap();
    let (boss, profile, _events) = service_boss(home.path()).await;
    // The run's record of each step it starts is saved once the test lets it.
    let (saving, mut saves) = tokio::sync::mpsc::unbounded_channel();
    let (save, saved) = std::sync::mpsc::channel::<()>();
    let saved = Mutex::new(saved);
    let journal = Journal(Arc::new(move |step: &str, _: &SentStep| {
        saving.send(step.to_owned()).unwrap();
        tokio::task::block_in_place(|| saved.lock().unwrap().recv_timeout(PEER_WAIT * 2))
            .expect("the test lets the record be saved");
    }));
    let run = sign_off_run(&boss, journal);
    let step = tokio::time::timeout(PEER_WAIT, saves.recv()).await.unwrap();
    assert_eq!(step.as_deref(), Some("ok"));

    // `proofkin --upgrade` asks for a restart: it waits while the run saves its record...
    ask_restart(&profile);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        !boss.restarting(),
        "it restarted while the run saved its record"
    );
    assert!(
        profile.dir.join("service-restart").exists(),
        "not taken yet"
    );
    // ...and goes ahead once it is saved, while the run waits for its sign-off.
    save.send(()).unwrap();
    tokio::time::timeout(PEER_WAIT, boss.wait_restarting())
        .await
        .expect("the boss restarts while its run waits for the sign-off");
    assert!(!run.is_finished(), "the run still waits for its sign-off");
    assert!(!profile.dir.join("service-restart").exists(), "taken");
    boss.shutdown().await;
    run.abort();
}

/// Issue #1800: a sign-off its owner answers while a requested restart waits, here for a chat
/// question that ends at once, is taken in by its run before the restart goes ahead: the
/// restart doesn't lose it, to ask for it again after.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_off_answered_while_a_restart_waits_is_taken_in_before_the_restart() {
    let home = tempfile::tempdir().unwrap();
    let (boss, profile, _events) = service_boss(home.path()).await;
    let run = sign_off_run(&boss, Journal(Arc::new(|_: &str, _: &SentStep| {})));
    let id = asked_sign_off(&boss).await;
    // A chat question runs as `proofkin --upgrade` asks for a restart: the restart waits for it.
    let question = boss
        .try_work(proofkin::agent::WorkKind::ChatQuestion)
        .unwrap();
    ask_restart(&profile);
    tokio::time::timeout(PEER_WAIT, async {
        while !boss.restart_waits() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the restart waits for the question");

    // Its owner signs off, and the question ends at once.
    boss.answer_approval(id, true, "").await.unwrap();
    drop(question);
    // The run took the sign-off in: a restart before would have left it waiting for good.
    let states = tokio::time::timeout(PEER_WAIT, run)
        .await
        .expect("the run took the sign-off in before the restart")
        .unwrap();
    match &states["ok"] {
        StepState::Done { output, .. } => assert_eq!(output, "Approved by boss"),
        other => panic!("{other:?}"),
    }
    tokio::time::timeout(PEER_WAIT, boss.wait_restarting())
        .await
        .expect("the boss restarts once idle");
    boss.shutdown().await;
}

/// Issue #1800: once a requested restart holds the boss idle, its owner's answer to its run's
/// sign-off would be lost with it: the answer is refused, saying to answer again once the boss
/// is back, and the sign-off stays open, as the run asks for it again after the restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_once_a_restart_holds_the_boss_idle_is_refused_and_the_sign_off_stays_open() {
    let home = tempfile::tempdir().unwrap();
    let (boss, profile, _events) = service_boss(home.path()).await;
    let run = sign_off_run(&boss, Journal(Arc::new(|_: &str, _: &SentStep| {})));
    let id = asked_sign_off(&boss).await;
    // The run only waits for its sign-off: a requested restart goes ahead at once.
    ask_restart(&profile);
    tokio::time::timeout(PEER_WAIT, boss.wait_restarting())
        .await
        .expect("the boss restarts while its run waits");

    let refused = boss.answer_approval(id, true, "").await.unwrap_err();
    assert!(refused.is::<proofkin::agent::Restarting>(), "{refused:#}");
    assert_eq!(
        refused.to_string(),
        "This agent is restarting in a moment to finish its upgrade. Answer again once it's \
         back: it asks you again then."
    );
    let open: Vec<u64> = boss.approvals().iter().map(|asked| asked.id).collect();
    assert_eq!(open, [id], "the sign-off stays open");
    assert!(!run.is_finished(), "the run took no answer in");
    boss.shutdown().await;
    run.abort();
}

async fn start_idle_release_agent(profile: &Profile, updater: Arc<FakePeerUpdater>) -> Agent {
    profile.set_install_releases(true).unwrap();
    let mut config = peer_config(&profile.name, PEER_CURRENT);
    config.upgrade_profile = Some(profile.clone());
    config.updater = Some(updater);
    Agent::bind(config).await.unwrap().0
}

fn release_updater(
    github: GitHub,
    profile: &Profile,
    exe: &Path,
    args: Vec<OsString>,
) -> Arc<FakePeerUpdater> {
    Arc::new(FakePeerUpdater {
        github,
        command: RestartCommand {
            exe: exe.to_owned(),
            args,
            profile: profile.name.clone(),
        },
        spawned: Arc::default(),
        staging: None,
    })
}

#[tokio::test]
async fn latest_release_check_admits_work_and_installs_and_restarts_only_when_idle() {
    let (_dir, exe) = installed();
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "worker").unwrap();
    let gate = Arc::new(Semaphore::new(0));
    let github = GitHub::start_with_latest_gate(Release::for_peer(), Some(gate.clone())).await;
    let args = vec!["--profile".into(), "worker".into(), "--ui".into()];
    let updater = release_updater(github, &profile, &exe, args.clone());
    let agent = start_idle_release_agent(&profile, updater.clone()).await;
    updater.github.wait_for_latest_lookup().await;
    let work = agent
        .try_work_in_progress()
        .expect("the release lookup is still pending");
    gate.add_permits(1);

    peer_report(&agent, "Proofkin v0.40.0 is available").await;
    peer_report(&agent, "will upgrade to v0.40.0 when idle").await;
    let more_work = agent.try_work_in_progress().unwrap();
    drop(work);
    assert!(
        tokio::time::timeout(Duration::from_millis(600), agent.wait_restarting())
            .await
            .is_err(),
        "the last task is still running"
    );
    assert_eq!(updater.github.paths(), [LATEST]);
    assert_only_binary(&exe, OLD);
    drop(more_work);

    tokio::time::timeout(PEER_WAIT, agent.wait_restarting())
        .await
        .unwrap();
    assert_eq!(*updater.spawned.lock().unwrap(), [(exe.clone(), args)]);
    assert_only_binary(&exe, PEER_NEW);
    assert_eq!(
        updater.github.paths(),
        [
            LATEST,
            PEER_NAMED,
            "/archive",
            "/download",
            "/SHA256SUMS",
            "/ATTESTATIONS.jsonl"
        ]
    );
    peer_report(&agent, "This agent is restarting on v0.40.0").await;
    agent.shutdown().await;
}

#[tokio::test]
async fn idle_release_upgrades_never_download_an_older_or_equal_version() {
    for tag in ["v0.9.0", "v0.39.0"] {
        let (_dir, exe) = installed();
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "worker").unwrap();
        let github = GitHub::start(Release {
            tag,
            ..Release::for_peer()
        })
        .await;
        let updater = release_updater(github, &profile, &exe, Vec::new());
        let agent = start_idle_release_agent(&profile, updater.clone()).await;
        tokio::time::timeout(PEER_WAIT, updater.github.latest_finished.notified())
            .await
            .expect("the latest release lookup completed");
        assert_eq!(updater.github.paths(), [LATEST]);
        assert!(agent.upgrade_activity().is_empty());
        assert!(!agent.restarting());
        assert_only_binary(&exe, OLD);
        agent.shutdown().await;
    }
}

#[tokio::test]
async fn idle_release_upgrade_failures_leave_the_binary_and_explain_why_in_the_feed() {
    let cases: [(Release, &str, &[&str]); 4] = [
        (
            Release {
                status: StatusCode::SERVICE_UNAVAILABLE,
                ..Release::for_peer()
            },
            "could not look up latest in test/proofkin: HTTP 503",
            &[LATEST],
        ),
        (
            Release {
                download_status: StatusCode::BAD_GATEWAY,
                ..Release::for_peer()
            },
            "HTTP 502 Bad Gateway",
            &[LATEST, PEER_NAMED, "/archive", "/download"],
        ),
        (
            Release {
                sums: Some(b"bad checksum".to_vec()),
                ..Release::for_peer()
            },
            "doesn't match v0.40.0's SHA256SUMS; nothing was changed",
            &[LATEST, PEER_NAMED, "/archive", "/download", "/SHA256SUMS"],
        ),
        (
            Release {
                tag: "v0.40.0",
                ..Release::default()
            },
            "the new binary doesn't run here",
            &[
                LATEST,
                PEER_NAMED,
                "/archive",
                "/download",
                "/SHA256SUMS",
                "/ATTESTATIONS.jsonl",
            ],
        ),
    ];
    for (release, reason, paths) in cases {
        let (_dir, exe) = installed();
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "worker").unwrap();
        let updater = release_updater(GitHub::start(release).await, &profile, &exe, Vec::new());
        let agent = start_idle_release_agent(&profile, updater.clone()).await;
        peer_report(&agent, reason).await;
        assert!(
            agent
                .upgrade_activity()
                .iter()
                .any(|note| note.warn && note.text.contains(reason))
        );
        assert_eq!(updater.github.paths(), paths);
        assert!(!agent.restarting());
        assert!(agent.try_work_in_progress().is_ok());
        assert!(updater.spawned.lock().unwrap().is_empty());
        assert_only_binary(&exe, OLD);
        agent.shutdown().await;
    }
}

#[tokio::test]
async fn an_idle_release_install_uses_the_github_cli_sign_in_and_says_so() {
    let (_dir, exe) = installed();
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(home.path(), "worker").unwrap();
    let release = Release::for_peer().used_up_without_a_token(StatusCode::OK, HeaderMap::new());
    let github = GitHub::start(release).await.signed_in();
    let updater = release_updater(github, &profile, &exe, Vec::new());
    let agent = start_idle_release_agent(&profile, updater.clone()).await;
    tokio::time::timeout(PEER_WAIT, agent.wait_restarting())
        .await
        .unwrap();
    peer_report(
        &agent,
        &format!("This agent upgraded to v0.40.0; {USED_GH}"),
    )
    .await;
    assert_only_binary(&exe, PEER_NEW);
    assert_eq!(updater.spawned.lock().unwrap().len(), 1);
    // The check and the install each look the release up once more with the GitHub CLI's
    // sign-in; no download carries its token.
    updater.github.assert_requests(&[
        (LATEST, None),
        (LATEST, Some(GH_BEARER)),
        (PEER_NAMED, None),
        (PEER_NAMED, Some(GH_BEARER)),
        ("/archive", None),
        ("/download", None),
        ("/SHA256SUMS", None),
        ("/ATTESTATIONS.jsonl", None),
    ]);
    assert_eq!(updater.github.gh.asked(), 2);
    agent.shutdown().await;
}

#[tokio::test]
async fn latest_replaces_only_the_binary_after_verification() {
    let (_dir, exe) = installed();
    let github = GitHub::start(Release::default()).await;
    let result = github
        .upgrade(&exe, "0.0.1")
        .run(None, read_fake_version)
        .await
        .unwrap();
    // The path as people write it: on Windows, without the `\\?\` of `canonicalize`.
    let canonical = exe.canonicalize().unwrap().display().to_string();
    let shown = canonical.strip_prefix(r"\\?\").unwrap_or(&canonical);
    assert_eq!(
        result,
        format!("Upgraded proofkin 0.0.1 -> 0.0.2 ({shown}).")
    );
    assert_only_binary(&exe, NEW);
    github.assert_requests(&[
        (LATEST, None),
        ("/archive", None),
        ("/download", None),
        ("/SHA256SUMS", None),
        ("/ATTESTATIONS.jsonl", None),
    ]);
    assert!(
        github
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|request| request.agent == "proofkin/0.0.1")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(exe.metadata().unwrap().permissions().mode() & 0o777, 0o755);
    }
}

#[tokio::test]
async fn only_the_release_lookup_sends_the_token() {
    let (_dir, exe) = installed();
    let github = GitHub::start(Release::default()).await;
    let upgrade = Upgrade {
        token: Some(TOKEN),
        ..github.upgrade(&exe, "0.0.1")
    };
    let result = upgrade.run(None, read_fake_version).await.unwrap();
    assert!(result.starts_with("Upgraded proofkin 0.0.1 -> 0.0.2 ("));
    github.assert_requests(&[
        (LATEST, Some(BEARER)),
        ("/archive", None),
        ("/download", None),
        ("/SHA256SUMS", None),
        ("/ATTESTATIONS.jsonl", None),
    ]);
    assert_only_binary(&exe, NEW);
}

#[tokio::test]
async fn latest_never_downloads_if_installed_or_older() {
    let (_dir, exe) = installed();
    let github = GitHub::start(Release::default()).await;
    for (current, message) in [
        ("0.0.2", "proofkin 0.0.2 is the latest release"),
        (
            "0.0.10",
            "this proofkin (0.0.10) is newer than the latest release (0.0.2); nothing changed",
        ),
    ] {
        let result = github
            .upgrade(&exe, current)
            .run(None, unexpected_try)
            .await
            .unwrap();
        assert_eq!(result, message);
        assert_only_binary(&exe, OLD);
    }
    assert_eq!(github.paths(), [LATEST, LATEST]);
}

#[tokio::test]
async fn named_versions_lookup_the_same_tag_and_allow_a_downgrade() {
    for (requested, current, action) in [
        ("v0.0.2", "0.0.1", "Upgraded"),
        ("0.0.2", "0.0.10", "Downgraded"),
    ] {
        let (_dir, exe) = installed();
        let github = GitHub::start(Release::default()).await;
        let result = github
            .upgrade(&exe, current)
            .run(Some(requested.parse().unwrap()), read_fake_version)
            .await
            .unwrap();
        assert!(result.starts_with(&format!("{action} proofkin {current} -> 0.0.2 (")));
        assert_eq!(github.paths()[0], NAMED);
        assert_only_binary(&exe, NEW);
    }
    let (_dir, exe) = installed();
    let github = GitHub::start(Release::default()).await;
    let result = github
        .upgrade(&exe, "0.0.2")
        .run(Some("0.0.2".parse().unwrap()), unexpected_try)
        .await
        .unwrap();
    assert_eq!(result, "proofkin 0.0.2 is already installed");
    assert_eq!(github.paths(), [NAMED]);
    assert_only_binary(&exe, OLD);
}

#[tokio::test]
async fn checksum_mismatch_leaves_the_binary_untouched() {
    let (_dir, exe) = installed();
    let github = GitHub::start(Release {
        sums: Some(format!("{}  {}", "00".repeat(32), archive_name()).into_bytes()),
        ..Release::default()
    })
    .await;
    let error = github
        .upgrade(&exe, "0.0.1")
        .run(None, unexpected_try)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "the download doesn't match v0.0.2's SHA256SUMS; nothing was changed"
    );
    assert_only_binary(&exe, OLD);
}

#[tokio::test]
async fn checking_a_release_needs_its_verified_files_and_installs_nothing() {
    let sums = HEXLOWER.encode(&Sha256::digest(Release::default().sums.unwrap()));
    let another = "00".repeat(32);
    for (release, manifest, refusal) in [
        (Release::default(), &sums, None),
        (
            Release::default(),
            &another,
            Some("a different SHA256SUMS for v0.0.2"),
        ),
        (
            Release {
                archive: None,
                ..Release::default()
            },
            &sums,
            Some("no build for"),
        ),
    ] {
        let (_dir, exe) = installed();
        let github = GitHub::start(release).await;
        let checked = github
            .upgrade(&exe, "0.0.1")
            .check("0.0.2".parse().unwrap(), manifest)
            .await;
        match refusal {
            None => checked.unwrap(),
            Some(why) => {
                let error = checked.unwrap_err().to_string();
                assert!(error.contains(why), "{error}");
            }
        }
        assert_eq!(github.paths()[0], NAMED);
        assert_only_binary(&exe, OLD);
    }
}

#[tokio::test]
async fn missing_assets_are_reported_before_any_download() {
    for (release, expected) in [
        (Release { archive: None, ..Release::default() }, format!("v0.0.2 has no build for {TARGET}")),
        (Release { sums: None, ..Release::default() }, "v0.0.2 has no SHA256SUMS, so its download can't be checked: install it with the installer".to_owned()),
    ] {
        let (_dir, exe) = installed();
        let github = GitHub::start(release).await;
        let error = github.upgrade(&exe, "0.0.1").run(None, unexpected_try).await.unwrap_err();
        assert_eq!(error.to_string(), expected);
        assert_eq!(github.paths(), [LATEST]);
        assert_only_binary(&exe, OLD);
    }
}

#[tokio::test]
async fn an_archive_with_a_valid_attestation_installs() {
    let (_dir, exe) = installed();
    let github = GitHub::start(Release::default()).await;
    let result = github
        .upgrade(&exe, "0.0.1")
        .run(None, read_fake_version)
        .await
        .unwrap();
    assert!(
        result.starts_with("Upgraded proofkin 0.0.1 -> 0.0.2 ("),
        "{result}"
    );
    assert_only_binary(&exe, NEW);
    github.assert_requests(&[
        (LATEST, None),
        ("/archive", None),
        ("/download", None),
        ("/SHA256SUMS", None),
        ("/ATTESTATIONS.jsonl", None),
    ]);
}

#[tokio::test]
async fn a_missing_or_mismatched_attestation_is_refused() {
    // Without an attestation, nothing is downloaded.
    let (_dir, exe) = installed();
    let github = GitHub::start(Release::default().attested(None)).await;
    let error = github
        .upgrade(&exe, "0.0.1")
        .run(None, unexpected_try)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "v0.0.2 has no attestation of who built it (ATTESTATIONS.jsonl), and only archives that \
         test/proofkin's release workflow attests are installed; nothing was changed"
    );
    assert_eq!(github.paths(), [LATEST]);
    assert_only_binary(&exe, OLD);

    let not_built = "v0.0.2's attestation doesn't show that test/proofkin's release workflow \
                     built it: ";
    let release_workflow = format!("https://github.com/{REPO}/{WORKFLOW}@refs/tags/v0.0.2");
    let cases = [
        (
            Provenance {
                repo: "other/proofkin",
                ..Provenance::default()
            },
            format!(
                "{not_built}it was built from https://github.com/other/proofkin, not \
                 https://github.com/{REPO}"
            ),
        ),
        (
            Provenance {
                workflow: ".github/workflows/other.yml",
                ..Provenance::default()
            },
            format!(
                "{not_built}it was signed by https://github.com/{REPO}/.github/workflows/\
                 other.yml@refs/tags/v0.0.2, not {release_workflow}"
            ),
        ),
        (
            Provenance {
                forged: true,
                ..Provenance::default()
            },
            format!("{not_built}its statement's signature doesn't verify with its certificate"),
        ),
        (
            Provenance {
                tag: Some("v0.0.1"),
                ..Provenance::default()
            },
            "v0.0.2's attestation is for v0.0.1, not v0.0.2".to_owned(),
        ),
        (
            Provenance {
                file: Some(b"another build".to_vec()),
                ..Provenance::default()
            },
            format!(
                "v0.0.2's attestation doesn't cover the {} downloaded",
                archive_name()
            ),
        ),
    ];
    for (provenance, expected) in cases {
        let (_dir, exe) = installed();
        let github = GitHub::start(Release::default().attested(Some(provenance))).await;
        let error = github
            .upgrade(&exe, "0.0.1")
            .run(None, unexpected_try)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("{expected}; nothing was changed")
        );
        assert_eq!(
            github.paths(),
            [
                LATEST,
                "/archive",
                "/download",
                "/SHA256SUMS",
                "/ATTESTATIONS.jsonl"
            ]
        );
        assert_only_binary(&exe, OLD);
    }

    // An owner may install an older release published before releases were attested, when
    // they say so, and nothing else.
    let older: Version = "0.0.2".parse().unwrap();
    let (_dir, exe) = installed();
    let github = GitHub::start(Release::default().attested(None)).await;
    let error = github
        .upgrade(&exe, "0.0.3")
        .run(Some(older), unexpected_try)
        .await
        .unwrap_err();
    assert!(
        error.to_string().ends_with(
            "are installed (to install an older release published before releases were \
             attested, run proofkin --upgrade-unattested 0.0.2); nothing was changed"
        ),
        "{error}"
    );
    let newer = Upgrade {
        allow_unattested: true,
        ..github.upgrade(&exe, "0.0.1")
    };
    let error = newer.run(Some(older), unexpected_try).await.unwrap_err();
    assert!(
        error.to_string().starts_with("v0.0.2 has no attestation"),
        "{error}"
    );
    assert_eq!(github.paths(), [NAMED, NAMED]);
    assert_only_binary(&exe, OLD);
    let allowed = Upgrade {
        allow_unattested: true,
        ..github.upgrade(&exe, "0.0.3")
    };
    let result = allowed.run(Some(older), read_fake_version).await.unwrap();
    assert!(
        result.starts_with("Downgraded proofkin 0.0.3 -> 0.0.2 ("),
        "{result}"
    );
    assert_only_binary(&exe, NEW);

    // An attestation that doesn't verify is refused all the same.
    let (_dir, exe) = installed();
    let github = GitHub::start(Release::default().attested(Some(Provenance {
        forged: true,
        ..Provenance::default()
    })))
    .await;
    let allowed = Upgrade {
        allow_unattested: true,
        ..github.upgrade(&exe, "0.0.3")
    };
    let error = allowed.run(Some(older), unexpected_try).await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("its statement's signature doesn't verify with its certificate"),
        "{error}"
    );
    assert_only_binary(&exe, OLD);
}

/// Why an upgrade to a release with an attestation of `provenance` is refused; it downloads
/// the release's files and installs nothing.
async fn attestation_refusal(provenance: Provenance) -> String {
    let (_dir, exe) = installed();
    let github = GitHub::start(Release::default().attested(Some(provenance))).await;
    let error = github
        .upgrade(&exe, "0.0.1")
        .run(None, unexpected_try)
        .await
        .unwrap_err();
    assert_eq!(
        github.paths(),
        [
            LATEST,
            "/archive",
            "/download",
            "/SHA256SUMS",
            "/ATTESTATIONS.jsonl"
        ]
    );
    assert_only_binary(&exe, OLD);
    error.to_string()
}

#[tokio::test]
async fn a_rekor_v2_attestation_installs() {
    // Logged as Rekor v2 logs: an inclusion proof to a checkpoint its log signed, and the time
    // from a trusted RFC 3161 timestamp authority.
    let (_dir, exe) = installed();
    let github = GitHub::start(Release::default().attested(Some(Provenance {
        rekor_v2: true,
        ..Provenance::default()
    })))
    .await;
    let result = github
        .upgrade(&exe, "0.0.1")
        .run(None, read_fake_version)
        .await
        .unwrap();
    assert!(
        result.starts_with("Upgraded proofkin 0.0.1 -> 0.0.2 ("),
        "{result}"
    );
    assert_only_binary(&exe, NEW);
}

#[tokio::test]
async fn a_rekor_v2_attestation_with_a_bad_inclusion_proof_or_timestamp_is_refused() {
    let not_built = "v0.0.2's attestation doesn't show that test/proofkin's release workflow \
                     built it: ";
    let cases = [
        (
            Flaw::InclusionProof,
            "no transparency log entry verifies: its inclusion proof doesn't lead to the tree \
             its log signed",
        ),
        (
            Flaw::Checkpoint,
            "no transparency log entry verifies: its checkpoint isn't signed by its log's key",
        ),
        (
            Flaw::TimestampSignature,
            "its timestamp doesn't verify: its signature doesn't verify with its timestamp \
             authority's key",
        ),
        (
            Flaw::TimestampImprint,
            "its timestamp doesn't verify: it is for another signature",
        ),
        (
            Flaw::NoTimestamp,
            "it has no trusted time: neither its log's signed promise nor a trusted timestamp",
        ),
    ];
    for (flaw, why) in cases {
        let error = attestation_refusal(Provenance {
            rekor_v2: true,
            flaw: Some(flaw),
            ..Provenance::default()
        })
        .await;
        assert_eq!(error, format!("{not_built}{why}; nothing was changed"));
    }
}

#[tokio::test]
async fn an_attestation_from_an_unknown_log_or_authority_says_how_to_recover() {
    // Nothing else is wrong with these attestations, but they chain to a log, certificate
    // authority or timestamp authority, or come in a format, newer than this binary: the
    // error says how to install the release that knows them.
    let cases = [
        (
            Provenance {
                log: UNTRUSTED,
                ..Provenance::default()
            },
            "its transparency log isn't one this proofkin knows".to_owned(),
        ),
        (
            Provenance {
                authority: UNTRUSTED,
                ..Provenance::default()
            },
            "its certificate authority isn't one this proofkin knows".to_owned(),
        ),
        (
            Provenance {
                rekor_v2: true,
                timestamp_authority: UNTRUSTED,
                ..Provenance::default()
            },
            "its timestamp authority isn't one this proofkin knows".to_owned(),
        ),
        (
            Provenance {
                media_type: "application/vnd.dev.sigstore.bundle.v0.9+json",
                ..Provenance::default()
            },
            "its format (application/vnd.dev.sigstore.bundle.v0.9+json) isn't one this proofkin \
             knows"
                .to_owned(),
        ),
    ];
    for (provenance, why) in cases {
        assert_eq!(
            attestation_refusal(provenance).await,
            format!(
                "v0.0.2's attestation names {REPO}'s release workflow, but this proofkin can't \
                 check it: {why}, as after a change at Sigstore. Install v0.0.2 with the \
                 installer (on Windows .\\install.ps1 -Version v0.0.2, elsewhere \
                 PROOFKIN_VERSION=v0.0.2 sh install.sh; see the README's Install section), and \
                 proofkin --upgrade works again after that; nothing was changed"
            )
        );
    }

    // One that names another repository or workflow is refused as before, whatever log or
    // authority it chains to.
    let not_built = "v0.0.2's attestation doesn't show that test/proofkin's release workflow \
                     built it: ";
    let cases = [
        (
            Provenance {
                repo: "other/proofkin",
                log: UNTRUSTED,
                authority: UNTRUSTED,
                ..Provenance::default()
            },
            format!(
                "it was built from https://github.com/other/proofkin, not https://github.com/{REPO}"
            ),
        ),
        (
            Provenance {
                workflow: ".github/workflows/other.yml",
                rekor_v2: true,
                timestamp_authority: UNTRUSTED,
                ..Provenance::default()
            },
            format!(
                "it was signed by https://github.com/{REPO}/.github/workflows/other.yml@refs/\
                 tags/v0.0.2, not https://github.com/{REPO}/{WORKFLOW}@refs/tags/v0.0.2"
            ),
        ),
    ];
    for (provenance, why) in cases {
        assert_eq!(
            attestation_refusal(provenance).await,
            format!("{not_built}{why}; nothing was changed")
        );
    }
}

#[tokio::test]
async fn the_mirror_is_used_when_set() {
    // A GitHub repository that mirrors the releases.
    let (_dir, exe) = installed();
    let github = GitHub::start(Release::default()).await;
    let mirror = ReleaseSource::GitHub("mirror/proofkin".into());
    let upgrade = Upgrade {
        source: Some(&mirror),
        ..github.upgrade(&exe, "0.0.1")
    };
    let result = upgrade.run(None, read_fake_version).await.unwrap();
    assert!(
        result.starts_with("Upgraded proofkin 0.0.1 -> 0.0.2 ("),
        "{result}"
    );
    assert_only_binary(&exe, NEW);
    assert_eq!(
        github.paths(),
        [
            MIRROR_LATEST,
            "/archive",
            "/download",
            "/SHA256SUMS",
            "/ATTESTATIONS.jsonl"
        ]
    );

    // An address that serves the releases' files gets no token.
    let (_dir, exe) = installed();
    let github = GitHub::start(Release::default()).await;
    let address = ReleaseSource::Address(github.api.join("mirror/").unwrap());
    let upgrade = Upgrade {
        source: Some(&address),
        token: Some(TOKEN),
        ..github.upgrade(&exe, "0.0.1")
    };
    assert_eq!(
        upgrade.latest_release().await.unwrap(),
        "0.0.2".parse::<Version>().unwrap()
    );
    let result = upgrade.run(None, read_fake_version).await.unwrap();
    assert!(
        result.starts_with("Upgraded proofkin 0.0.1 -> 0.0.2 ("),
        "{result}"
    );
    assert_only_binary(&exe, NEW);
    let archive = format!("/mirror/v0.0.2/{}", archive_name());
    github.assert_requests(&[
        ("/mirror/latest", None),
        ("/mirror/latest", None),
        (archive.as_str(), None),
        ("/mirror/v0.0.2/SHA256SUMS", None),
        ("/mirror/v0.0.2/ATTESTATIONS.jsonl", None),
    ]);

    // A mirror's archives must carry the attestation of REPO's release workflow.
    for (release, expected) in [
        (
            Release::default().attested(Some(Provenance {
                repo: "mirror/proofkin",
                ..Provenance::default()
            })),
            "it was built from https://github.com/mirror/proofkin, not \
             https://github.com/test/proofkin",
        ),
        (
            Release::default().attested(None),
            "v0.0.2 has no attestation of who built it",
        ),
    ] {
        let (_dir, exe) = installed();
        let github = GitHub::start(release).await;
        let address = ReleaseSource::Address(github.api.join("mirror/").unwrap());
        let upgrade = Upgrade {
            source: Some(&address),
            ..github.upgrade(&exe, "0.0.1")
        };
        let error = upgrade.run(None, unexpected_try).await.unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
        assert_only_binary(&exe, OLD);
    }

    assert_eq!("mirror/proofkin".parse::<ReleaseSource>().unwrap(), mirror);
    assert_eq!(
        "https://releases.example.com/proofkin"
            .parse::<ReleaseSource>()
            .unwrap(),
        ReleaseSource::Address(Url::parse("https://releases.example.com/proofkin/").unwrap())
    );
    for wrong in [
        "http://releases.example.com/proofkin",
        "https://user:secret@releases.example.com/",
        "proofkin",
        "../proofkin",
        "mirror/proofkin/releases",
    ] {
        assert!(wrong.parse::<ReleaseSource>().is_err(), "{wrong}");
    }

    // An owner names an agent's mirror, and the default again.
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::open_in(&home.path().join("profiles"), "worker").unwrap();
    let cli = |args: &[&str]| {
        let mut command = tokio::process::Command::new(EXE);
        command.env("PROOFKIN_HOME", home.path());
        command.args(args).kill_on_drop(true);
        command
    };
    for (setting, saved) in [
        ("mirror/proofkin", Some("mirror/proofkin")),
        (
            "https://releases.example.com/proofkin",
            Some("https://releases.example.com/proofkin/"),
        ),
        ("default", None),
    ] {
        let output = cli(&["plans", "release-source", setting, "--profile", "worker"])
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let config = profile.reload().unwrap().config;
        assert_eq!(config.release_source.as_deref(), saved);
    }
    let output = cli(&[
        "plans",
        "release-source",
        "http://releases.example.com/",
        "--profile",
        "worker",
    ])
    .output()
    .await
    .unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("a release source's address must start with https://")
    );
    assert_eq!(profile.reload().unwrap().config.release_source, None);
}

#[tokio::test]
async fn upgrade_picks_the_binary_archive_never_the_symbols_one() {
    // The release lists the symbols archive first, in its assets and in SHA256SUMS: the
    // upgrade downloads and checks the binary archive alone.
    let (_dir, exe) = installed();
    let github = GitHub::start(Release::default().with_symbols()).await;
    let result = github
        .upgrade(&exe, "0.0.1")
        .run(None, read_fake_version)
        .await
        .unwrap();
    assert!(
        result.starts_with("Upgraded proofkin 0.0.1 -> 0.0.2 ("),
        "{result}"
    );
    assert_only_binary(&exe, NEW);
    github.assert_requests(&[
        (LATEST, None),
        ("/archive", None),
        ("/download", None),
        ("/SHA256SUMS", None),
        ("/ATTESTATIONS.jsonl", None),
    ]);

    // Nor does the symbols archive stand in for a missing binary archive.
    let (_dir, exe) = installed();
    let github = GitHub::start(Release {
        archive: None,
        ..Release::default().with_symbols()
    })
    .await;
    let error = github
        .upgrade(&exe, "0.0.1")
        .run(None, unexpected_try)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("v0.0.2 has no build for {TARGET}")
    );
    assert_eq!(github.paths(), [LATEST]);
    assert_only_binary(&exe, OLD);
}

#[tokio::test]
async fn bad_release_statuses_and_tags_do_not_start_downloads() {
    for (status, tag, expected) in [
        (
            StatusCode::NOT_FOUND,
            "v0.0.2",
            "no release v0.0.2 in test/proofkin",
        ),
        (
            StatusCode::TOO_MANY_REQUESTS,
            "v0.0.2",
            "HTTP 429 Too Many Requests; nothing was changed",
        ),
        (StatusCode::OK, "v0.0.2-preview", "invalid release version"),
    ] {
        let (_dir, exe) = installed();
        let github = GitHub::start(Release {
            status,
            tag,
            ..Release::default()
        })
        .await;
        let error = github
            .upgrade(&exe, "0.0.1")
            .run(Some("v0.0.2".parse().unwrap()), unexpected_try)
            .await
            .unwrap_err();
        assert!(error.to_string().contains(expected), "{error:#}");
        assert_eq!(github.paths(), [NAMED]);
        assert_only_binary(&exe, OLD);
    }
}

#[tokio::test]
async fn rate_limited_lookups_report_the_local_reset_without_downloading() {
    let (_dir, exe) = installed();
    let until = local_reset_time();
    for status in [StatusCode::FORBIDDEN, StatusCode::TOO_MANY_REQUESTS] {
        let github = GitHub::start(Release::rate_limited(status, Some(RESET_AT))).await;
        let error = github
            .upgrade(&exe, "0.0.1")
            .run(None, unexpected_try)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "GitHub's limit on requests without a token from this network is used up until {until}; sign in the GitHub CLI (gh auth login) or set GH_TOKEN to use your account's limit, or try again then; nothing was changed"
            )
        );
        github.assert_requests(&[(LATEST, None)]);
        assert_eq!(github.gh.asked(), 1, "the GitHub CLI isn't signed in");
        assert_only_binary(&exe, OLD);
    }
}

#[tokio::test]
async fn rate_limited_tokens_name_the_variable_and_handle_unusable_resets() {
    let (_dir, exe) = installed();
    let until = format!("until {}", local_reset_time());
    for (token_env, reset, when) in [
        ("GH_TOKEN", Some(RESET_AT), until.as_str()),
        ("GITHUB_TOKEN", None, "for now"),
        ("GITHUB_TOKEN", Some("not a timestamp"), "for now"),
        ("GITHUB_TOKEN", Some("9223372036854775807"), "for now"),
    ] {
        let github = GitHub::start(Release::rate_limited(StatusCode::FORBIDDEN, reset)).await;
        let upgrade = Upgrade {
            token: Some(TOKEN),
            token_env,
            ..github.upgrade(&exe, "0.0.1")
        };
        let error = upgrade.run(None, unexpected_try).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "GitHub's limit for the token in {token_env} is used up {when}; try again then; nothing was changed"
            )
        );
        github.assert_requests(&[(LATEST, Some(BEARER))]);
        assert_only_binary(&exe, OLD);
    }
}

#[tokio::test]
async fn unauthorized_lookups_name_the_token_variable_and_leave_the_binary() {
    let (_dir, exe) = installed();
    let github = GitHub::start(Release {
        status: StatusCode::UNAUTHORIZED,
        ..Release::default()
    })
    .await;
    for token_env in ["GH_TOKEN", "GITHUB_TOKEN"] {
        let upgrade = Upgrade {
            token: Some(TOKEN),
            token_env,
            ..github.upgrade(&exe, "0.0.1")
        };
        let error = upgrade.run(None, unexpected_try).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            format!(
                "GitHub refused the token in {token_env} (HTTP 401 Unauthorized): check it or unset it; nothing was changed"
            )
        );
        assert_only_binary(&exe, OLD);
    }
    github.assert_requests(&[(LATEST, Some(BEARER)), (LATEST, Some(BEARER))]);
}

#[tokio::test]
async fn a_used_up_limit_without_a_token_retries_once_with_the_github_cli_sign_in() {
    let (_dir, exe) = installed();
    let used_up = || Release::default().used_up_without_a_token(StatusCode::OK, HeaderMap::new());
    let github = GitHub::start(used_up()).await.signed_in();
    let result = github
        .upgrade(&exe, "0.0.1")
        .run(None, read_fake_version)
        .await
        .unwrap();
    let mut lines = result.lines();
    assert!(
        lines
            .next()
            .unwrap()
            .starts_with("Upgraded proofkin 0.0.1 -> 0.0.2 ("),
        "{result}"
    );
    assert_eq!(lines.next(), Some(USED_GH));
    assert_eq!(lines.next(), None);
    // Only the second lookup carries the GitHub CLI's token, and no download carries any.
    github.assert_requests(&[
        (LATEST, None),
        (LATEST, Some(GH_BEARER)),
        ("/archive", None),
        ("/download", None),
        ("/SHA256SUMS", None),
        ("/ATTESTATIONS.jsonl", None),
    ]);
    assert_eq!(github.gh.asked(), 1);
    assert_only_binary(&exe, NEW);

    // With nothing to install it still says how it found the release.
    for (requested, path, status) in [
        (None, LATEST, "the latest release"),
        (Some("0.0.2"), NAMED, "already installed"),
    ] {
        let github = GitHub::start(used_up()).await.signed_in();
        let requested = requested.map(|version: &str| version.parse::<Version>().unwrap());
        let result = github
            .upgrade(&exe, "0.0.2")
            .run(requested, unexpected_try)
            .await
            .unwrap();
        assert_eq!(result, format!("proofkin 0.0.2 is {status}\n{USED_GH}"));
        github.assert_requests(&[(path, None), (path, Some(GH_BEARER))]);
        assert_eq!(github.gh.asked(), 1);
    }
    assert_only_binary(&exe, NEW);
}

#[tokio::test]
async fn the_github_cli_is_never_asked_with_a_token_or_a_lookup_that_works() {
    let (_dir, exe) = installed();
    let until = local_reset_time();
    for token_env in ["GH_TOKEN", "GITHUB_TOKEN"] {
        let releases = [
            (
                Release::rate_limited(StatusCode::FORBIDDEN, Some(RESET_AT)),
                format!(
                    "GitHub's limit for the token in {token_env} is used up until {until}; try again then; nothing was changed"
                ),
            ),
            (
                Release {
                    status: StatusCode::UNAUTHORIZED,
                    ..Release::default()
                },
                format!(
                    "GitHub refused the token in {token_env} (HTTP 401 Unauthorized): check it or unset it; nothing was changed"
                ),
            ),
        ];
        for (release, expected) in releases {
            let github = GitHub::start(release).await.signed_in();
            let upgrade = Upgrade {
                token: Some(TOKEN),
                token_env,
                ..github.upgrade(&exe, "0.0.1")
            };
            let error = upgrade.run(None, unexpected_try).await.unwrap_err();
            assert_eq!(error.to_string(), expected);
            github.assert_requests(&[(LATEST, Some(BEARER))]);
            assert_eq!(github.gh.asked(), 0);
        }
    }
    assert_only_binary(&exe, OLD);

    let github = GitHub::start(Release::default()).await.signed_in();
    let result = github
        .upgrade(&exe, "0.0.1")
        .run(None, read_fake_version)
        .await
        .unwrap();
    assert!(!result.contains("GitHub CLI"), "{result}");
    github.assert_requests(&[
        (LATEST, None),
        ("/archive", None),
        ("/download", None),
        ("/SHA256SUMS", None),
        ("/ATTESTATIONS.jsonl", None),
    ]);
    assert_eq!(github.gh.asked(), 0);
    assert_only_binary(&exe, NEW);
}

#[tokio::test]
async fn a_rate_limited_or_refused_github_cli_token_explains_why_without_downloading() {
    let (_dir, exe) = installed();
    let until = local_reset_time();
    let cases = [
        (
            StatusCode::FORBIDDEN,
            rate_limit_headers(Some(RESET_AT)),
            format!(
                "GitHub's limit for the GitHub CLI's sign-in is used up until {until}; try again then; nothing was changed"
            ),
        ),
        (
            StatusCode::TOO_MANY_REQUESTS,
            rate_limit_headers(None),
            "GitHub's limit for the GitHub CLI's sign-in is used up for now; try again then; nothing was changed".to_owned(),
        ),
        (
            StatusCode::UNAUTHORIZED,
            HeaderMap::new(),
            "GitHub refused the GitHub CLI's token (HTTP 401): run gh auth login again, or set GH_TOKEN; nothing was changed".to_owned(),
        ),
    ];
    for (status, headers, expected) in cases {
        let release = Release::default().used_up_without_a_token(status, headers);
        let github = GitHub::start(release).await.signed_in();
        let error = github
            .upgrade(&exe, "0.0.1")
            .run(None, unexpected_try)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), expected);
        assert!(!format!("{error:#} {error:?}").contains(GH_CLI_TOKEN));
        github.assert_requests(&[(LATEST, None), (LATEST, Some(GH_BEARER))]);
        assert_eq!(github.gh.asked(), 1);
        assert_only_binary(&exe, OLD);
    }
}

#[tokio::test]
async fn a_release_token_never_shows_in_an_error_even_when_github_echoes_it() {
    let (_dir, exe) = installed();
    let mut release = Release::default().used_up_without_a_token(StatusCode::OK, HeaderMap::new());
    release.echo_token = true;
    let github = GitHub::start(release).await.signed_in();
    let error = github
        .upgrade(&exe, "0.0.1")
        .run(None, unexpected_try)
        .await
        .unwrap_err();
    let shown = format!("{error:#} {error:?}");
    assert!(
        shown.contains("could not read latest in test/proofkin"),
        "{shown}"
    );
    assert!(shown.contains("Bearer [REDACTED:github-token]"), "{shown}");
    assert!(!shown.contains(GH_CLI_TOKEN), "{shown}");
    github.assert_requests(&[(LATEST, None), (LATEST, Some(GH_BEARER))]);

    // GH_TOKEN's the same way.
    let github = GitHub::start(Release {
        echo_token: true,
        ..Release::default()
    })
    .await;
    let upgrade = Upgrade {
        token: Some(TOKEN),
        ..github.upgrade(&exe, "0.0.1")
    };
    let error = upgrade.run(None, unexpected_try).await.unwrap_err();
    let shown = format!("{error:#} {error:?}");
    assert!(shown.contains("Bearer [REDACTED:github-token]"), "{shown}");
    assert!(!shown.contains(TOKEN), "{shown}");
    github.assert_requests(&[(LATEST, Some(BEARER))]);
    assert_eq!(github.gh.asked(), 0);
    assert_only_binary(&exe, OLD);
}

#[tokio::test]
async fn checksum_download_stops_at_64_kib_even_without_a_length_header() {
    let (_dir, exe) = installed();
    let github = GitHub::start(Release {
        sums: Some(vec![b'a'; 64 * 1024 + 1]),
        ..Release::default()
    })
    .await;
    let error = github
        .upgrade(&exe, "0.0.1")
        .run(None, unexpected_try)
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("download is larger than 65536 bytes"));
    assert_only_binary(&exe, OLD);
}

#[tokio::test]
async fn an_archive_with_only_a_nested_binary_is_refused() {
    let (_dir, exe) = installed();
    let github = GitHub::start(Release::new(&format!("nested/{BINARY}"), NEW)).await;
    let error = github
        .upgrade(&exe, "0.0.1")
        .run(None, unexpected_try)
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("at its root"));
    assert_only_binary(&exe, OLD);
}

#[tokio::test]
async fn a_failed_try_or_wrong_version_removes_the_candidate() {
    let (_dir, exe) = installed();
    let github = GitHub::start(Release::default()).await;
    let error = github
        .upgrade(&exe, "0.0.1")
        .run(None, async |path| {
            assert_eq!(fs::read(path)?, NEW);
            bail!("cannot run on this machine")
        })
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "the new binary doesn't run here (cannot run on this machine); nothing was changed"
    );
    assert_only_binary(&exe, OLD);

    let github = GitHub::start(Release::new(BINARY, b"proofkin 0.0.3")).await;
    let error = github
        .upgrade(&exe, "0.0.1")
        .run(None, read_fake_version)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("expected"));
    assert_only_binary(&exe, OLD);
}

#[tokio::test]
async fn a_failed_swap_keeps_the_old_executable_at_its_path() {
    let (_dir, exe) = installed();
    let github = GitHub::start(Release::default()).await;
    let error = github
        .upgrade(&exe, "0.0.1")
        .run(None, async |path| {
            let version = read_fake_version(path).await?;
            fs::remove_file(path)?;
            Ok(version)
        })
        .await
        .unwrap_err();
    assert!(error.to_string().starts_with("can't replace "));
    assert!(
        error
            .to_string()
            .contains("or install with the installer into a folder you own")
    );
    assert_only_binary(&exe, OLD);
}

#[tokio::test]
async fn simultaneous_upgrades_cannot_replace_each_others_verified_candidate() {
    let (_dir, exe) = installed();
    let first = GitHub::start(Release::default()).await;
    let second = GitHub::start(Release::default()).await;
    let (trying, candidate_ready) = tokio::sync::oneshot::channel();
    let (release, can_install) = tokio::sync::oneshot::channel();
    let first = first.upgrade(&exe, "0.0.1").run(None, async move |path| {
        trying.send(()).unwrap();
        can_install.await.unwrap();
        read_fake_version(path).await
    });
    let second = async {
        candidate_ready.await.unwrap();
        let error = second
            .upgrade(&exe, "0.0.1")
            .run(None, unexpected_try)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("being upgraded by another proofkin process")
        );
        assert_eq!(fs::read(&exe).unwrap(), OLD);
        release.send(()).unwrap();
    };
    let (installed, ()) = tokio::time::timeout(PEER_WAIT, async { tokio::join!(first, second) })
        .await
        .unwrap();
    installed.unwrap();
    assert_only_binary(&exe, NEW);
}

#[tokio::test]
async fn a_staged_binary_left_by_an_interrupted_upgrade_is_replaced() {
    let (_dir, exe) = installed();
    fs::write(
        exe.with_file_name(format!("{BINARY}.new")),
        b"left by an interrupted upgrade",
    )
    .unwrap();
    let github = GitHub::start(Release::default()).await;
    github
        .upgrade(&exe, "0.0.1")
        .run(None, read_fake_version)
        .await
        .unwrap();
    assert_only_binary(&exe, NEW);
}

#[cfg(windows)]
#[tokio::test]
async fn a_windows_binary_in_use_is_replaced_and_cleaned_up_next_time() {
    use std::os::windows::fs::OpenOptionsExt;

    let (dir, exe) = installed();
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(1 | 4)
        .open(&exe)
        .unwrap();
    let github = GitHub::start(Release::default()).await;
    github
        .upgrade(&exe, "0.0.1")
        .run(None, read_fake_version)
        .await
        .unwrap();
    assert_eq!(fs::read(&exe).unwrap(), NEW);
    let prefix = format!("{BINARY}.old-");
    let entries: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap())
        .collect();
    assert_eq!(entries.len(), 3); // the executable, backup and install lock
    let backup = entries
        .into_iter()
        .find(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .unwrap();
    assert_eq!(fs::read(backup.path()).unwrap(), OLD);
    drop(held);
    github
        .upgrade(&exe, "0.0.2")
        .run(None, unexpected_try)
        .await
        .unwrap();
    assert_only_binary(&exe, NEW);
}

#[cfg(unix)]
#[tokio::test]
async fn upgrading_through_a_symlink_replaces_its_target_not_the_link() {
    let (_dir, exe) = installed();
    let links = tempfile::tempdir().unwrap();
    let link = links.path().join("linked-proofkin");
    std::os::unix::fs::symlink(&exe, &link).unwrap();
    let github = GitHub::start(Release::default()).await;
    github
        .upgrade(&link, "0.0.1")
        .run(None, read_fake_version)
        .await
        .unwrap();
    assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    assert_only_binary(&exe, NEW);
}

#[tokio::test]
async fn running_profiles_are_named_in_the_restart_notice() {
    let (_dir, exe) = installed();
    let profiles = tempfile::tempdir().unwrap();
    let active = Profile::open_in(profiles.path(), "belton-devbox").unwrap();
    active.save().unwrap();
    let _lock = active.lock_instance().unwrap();
    Profile::open_in(profiles.path(), "stopped")
        .unwrap()
        .save()
        .unwrap();

    let github = GitHub::start(Release::default()).await;
    let upgrade = Upgrade {
        profiles_root: Some(profiles.path()),
        ..github.upgrade(&exe, "0.0.1")
    };
    let result = upgrade.run(None, read_fake_version).await.unwrap();
    assert_eq!(
        result.lines().nth(1).unwrap(),
        "Agents running now keep 0.0.1 until you restart them (Ctrl+C or /quit, then start them as before): belton-devbox."
    );
}

#[tokio::test]
async fn upgrade_requests_a_service_restart_only_for_supervised_running_profiles() {
    let (_dir, exe) = installed();
    let profiles = tempfile::tempdir().unwrap();
    let open = |name| Profile::open_in(profiles.path(), name).unwrap();
    let active = open("service-agent");
    let stopped = open("stopped-service-agent");
    let manual = open("manual-agent");
    let manual_configured = open("manual-configured-agent");
    manual.save().unwrap();
    for profile in [&active, &stopped, &manual_configured] {
        profile.save().unwrap();
        fs::write(
            profile.dir.join("service.json"),
            serde_json::to_vec(&serde_json::json!({"args": [], "working_dir": profiles.path()}))
                .unwrap(),
        )
        .unwrap();
    }
    let hold_supervisor = |profile: &Profile| {
        let lock = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(profile.dir.join("service-run.lock"))
            .unwrap();
        lock.try_lock().unwrap();
        lock
    };
    let _active_supervisor = hold_supervisor(&active);
    let _stopped_supervisor = hold_supervisor(&stopped);
    // The file can outlive a supervisor; only a held lock means it is running.
    fs::write(manual_configured.dir.join("service-run.lock"), b"").unwrap();

    let _active_lock = active.lock_instance().unwrap();
    let _manual_lock = manual.lock_instance().unwrap();
    let _manual_configured_lock = manual_configured.lock_instance().unwrap();

    let github = GitHub::start(Release::default()).await;
    let upgrade = Upgrade {
        profiles_root: Some(profiles.path()),
        ..github.upgrade(&exe, "0.0.1")
    };
    let result = upgrade.run(None, read_fake_version).await.unwrap();
    assert!(result.contains("restart through their sign-in service when idle: service-agent."));
    assert!(result.contains("start them as before): manual-agent, manual-configured-agent."));
    assert_eq!(
        fs::read_to_string(active.dir.join("service-restart")).unwrap(),
        "0.0.2"
    );
    assert!(!manual.dir.join("service-restart").exists());
    assert!(!manual_configured.dir.join("service-restart").exists());
    assert!(!stopped.dir.join("service-restart").exists());
}

#[tokio::test]
async fn default_try_reads_the_real_version_and_rejects_non_programs() {
    let exe = Path::new(EXE);
    let expected = concat!("proofkin ", env!("CARGO_PKG_VERSION"));
    assert_eq!(try_binary(exe).await.unwrap(), expected);
    #[cfg(windows)]
    {
        // Check the staging extension without making a copy of the large debug executable.
        let dir = tempfile::tempdir_in(exe.parent().unwrap()).unwrap();
        let staged = dir.path().join("proofkin.exe.new");
        fs::hard_link(exe, &staged).unwrap();
        assert_eq!(
            try_binary(&staged.canonicalize().unwrap()).await.unwrap(),
            expected
        );
    }
    let (_dir, not_a_program) = installed();
    assert!(try_binary(&not_a_program).await.is_err());
}

#[test]
fn cli_source_build_refuses_upgrade_and_alias_even_with_release_env_at_runtime() {
    if option_env!("PROOFKIN_RELEASE_REPO").is_some() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    for args in [
        &["--upgrade"][..],
        &["--update"],
        &["--upgrade-unattested", "0.0.1"],
    ] {
        let mut command = std::process::Command::new(EXE);
        command.args(args);
        command.env("PROOFKIN_HOME", dir.path());
        command.envs([
            ("PROOFKIN_BRIDGE", "unused.js"),
            ("PROOFKIN_RELEASE_REPO", "test/proofkin"),
        ]);
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("this proofkin was built from source, so --upgrade doesn't replace it")
        );
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn cli_upgrade_in_the_container_image_says_to_pull_the_next_tag() {
    let dir = tempfile::tempdir().unwrap();
    let mut command = std::process::Command::new(EXE);
    command.arg("--upgrade");
    command.env("PROOFKIN_HOME", dir.path());
    command.envs([
        ("PROOFKIN_BRIDGE", "unused.js"),
        ("PROOFKIN_IMAGE", "ghcr.io/mcbelton/proofkin"),
    ]);
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(
            "this proofkin runs from the container image ghcr.io/mcbelton/proofkin, so \
             --upgrade doesn't replace it: pull the image's next tag instead"
        ),
        "{stderr}"
    );
    assert!(stderr.contains("docker compose pull"), "{stderr}");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}
