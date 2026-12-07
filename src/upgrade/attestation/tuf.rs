//! Takes up a newer Sigstore trusted root through a TUF repository (The Update Framework), as
//! Sigstore publishes its `trusted_root.json`: only when a chain of root metadata, each version
//! signed by the keys of the version before it and by its own, leads to timestamp, snapshot
//! and targets metadata, signed by the keys the newest root names for them, that list it.

use std::collections::HashSet;

use anyhow::{Context, Result, ensure};
use data_encoding::{HEXLOWER, HEXLOWER_PERMISSIVE};
use serde_json::Value;
use sha2::{Digest, Sha256, Sha512};

use super::{EC_P256, ECDSA_SHA256, ED25519, TrustRoot, pem, public_key, verifies};

/// The target that holds Sigstore's trusted root.
pub const TRUSTED_ROOT: &str = "trusted_root.json";
const MAX_METADATA: usize = 1024 * 1024;
/// The most root versions one update follows.
const MAX_ROOTS: u64 = 1024;

/// Where TUF metadata and targets come from.
#[async_trait::async_trait]
pub trait Repository: Send + Sync {
    /// The file at `path` (such as `2.root.json` or `targets/<hash>.trusted_root.json`), at
    /// most `max` bytes, or `None` if the repository has none.
    async fn fetch(&self, path: &str, max: usize) -> Result<Option<Vec<u8>>>;
}

/// What an update found: the newest root metadata, to start from next time, and the trusted
/// root its targets list.
#[derive(Debug)]
pub struct Update {
    pub root: Vec<u8>,
    pub trust: TrustRoot,
}

/// Updates from `root`, root metadata this binary trusts, through `repository` at `now`
/// (seconds since the Unix epoch), as TUF's client workflow does. On any error, the caller
/// keeps the trusted root it has.
pub async fn update(root: &[u8], repository: &dyn Repository, now: i64) -> Result<Update> {
    let mut trusted = Metadata::parse(root, "root").context("the trusted TUF root isn't valid")?;
    let mut trusted_bytes = root.to_vec();
    for _ in 0..MAX_ROOTS {
        let version = trusted.version + 1;
        let name = format!("{version}.root.json");
        let Some(bytes) = repository.fetch(&name, MAX_METADATA).await? else {
            break;
        };
        let next = Metadata::parse(&bytes, "root")
            .with_context(|| format!("{name} isn't valid TUF root metadata"))?;
        trusted
            .check_signed(&next, "root")
            .with_context(|| format!("{name} isn't signed by the current root's keys"))?;
        next.check_signed(&next, "root")
            .with_context(|| format!("{name} isn't signed by its own root keys"))?;
        ensure!(
            next.version == version,
            "{name} is version {}",
            next.version
        );
        trusted = next;
        trusted_bytes = bytes;
    }
    ensure!(
        trusted.expires > now,
        "the TUF root (version {}) expired",
        trusted.version
    );

    let timestamp = role(repository, &trusted, "timestamp", None, now).await?;
    let snapshot_meta = &timestamp.signed["meta"]["snapshot.json"];
    let snapshot = role(repository, &trusted, "snapshot", Some(snapshot_meta), now).await?;
    let targets_meta = &snapshot.signed["meta"]["targets.json"];
    let targets = role(repository, &trusted, "targets", Some(targets_meta), now).await?;

    let target = &targets.signed["targets"][TRUSTED_ROOT];
    let length = target["length"]
        .as_u64()
        .and_then(|length| usize::try_from(length).ok())
        .context("the TUF targets don't list trusted_root.json's length")?;
    let sha256 = target["hashes"]["sha256"]
        .as_str()
        .filter(|hash| hash.len() == 64 && HEXLOWER_PERMISSIVE.decode(hash.as_bytes()).is_ok())
        .context("the TUF targets don't list trusted_root.json's SHA-256")?;
    let path = if trusted.signed["consistent_snapshot"] == true {
        format!("targets/{sha256}.{TRUSTED_ROOT}")
    } else {
        format!("targets/{TRUSTED_ROOT}")
    };
    let bytes = repository
        .fetch(&path, length)
        .await?
        .context("the TUF repository has no trusted_root.json")?;
    check_file(target, &bytes).context("trusted_root.json isn't the one the TUF targets list")?;
    let trust =
        TrustRoot::from_json(&bytes).context("trusted_root.json isn't a valid trusted root")?;
    Ok(Update {
        root: trusted_bytes,
        trust,
    })
}

/// Fetches and checks a top-level role's metadata: signed by the root's keys for the role,
/// not expired, and with the version, length and hashes that `meta` lists, if any.
async fn role(
    repository: &dyn Repository,
    root: &Metadata,
    role: &str,
    meta: Option<&Value>,
    now: i64,
) -> Result<Metadata> {
    let version = meta
        .map(|meta| {
            meta["version"]
                .as_u64()
                .with_context(|| format!("the TUF metadata lists no version of {role}.json"))
        })
        .transpose()?;
    let name = match version {
        Some(version) if root.signed["consistent_snapshot"] == true => {
            format!("{version}.{role}.json")
        }
        _ => format!("{role}.json"),
    };
    let bytes = repository
        .fetch(&name, MAX_METADATA)
        .await?
        .with_context(|| format!("the TUF repository has no {name}"))?;
    if let Some(meta) = meta {
        check_file(meta, &bytes)
            .with_context(|| format!("{name} isn't the one the TUF metadata lists"))?;
    }
    let metadata = Metadata::parse(&bytes, role)
        .with_context(|| format!("{name} isn't valid TUF metadata"))?;
    root.check_signed(&metadata, role)
        .with_context(|| format!("{name} isn't signed by the root's {role} keys"))?;
    if let Some(version) = version {
        ensure!(
            metadata.version == version,
            "{name} is version {}, not {version}",
            metadata.version
        );
    }
    ensure!(metadata.expires > now, "{name} expired");
    Ok(metadata)
}

/// `bytes` has the length and hashes that `meta` lists, if it lists them.
fn check_file(meta: &Value, bytes: &[u8]) -> Result<()> {
    if let Some(length) = meta["length"].as_u64() {
        ensure!(
            usize::try_from(length).is_ok_and(|length| length == bytes.len()),
            "its length differs"
        );
    }
    for (algorithm, listed) in meta["hashes"].as_object().into_iter().flatten() {
        let hash = match algorithm.as_str() {
            "sha256" => HEXLOWER.encode(&Sha256::digest(bytes)),
            "sha512" => HEXLOWER.encode(&Sha512::digest(bytes)),
            _ => continue,
        };
        ensure!(
            listed
                .as_str()
                .is_some_and(|listed| listed.eq_ignore_ascii_case(&hash)),
            "its {algorithm} hash differs"
        );
    }
    Ok(())
}

/// One TUF metadata file.
struct Metadata {
    signed: Value,
    /// What its signatures sign: `signed` as canonical JSON.
    canonical: Vec<u8>,
    /// Its signatures, by key ID.
    signatures: Vec<(String, Vec<u8>)>,
    version: u64,
    /// When it expires, in seconds since the Unix epoch.
    expires: i64,
}

impl Metadata {
    fn parse(bytes: &[u8], kind: &str) -> Result<Self> {
        let document: Value = serde_json::from_slice(bytes).context("it isn't JSON")?;
        let signed = document["signed"].clone();
        ensure!(signed["_type"] == kind, "it isn't {kind} metadata");
        let version = signed["version"].as_u64().context("it has no version")?;
        let expires = signed["expires"]
            .as_str()
            .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
            .context("it has no expiry")?
            .timestamp();
        let mut canonical = Vec::new();
        canonical_json(&signed, &mut canonical)?;
        let signatures = document["signatures"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|signature| {
                let id = signature["keyid"].as_str()?.to_owned();
                let signature = signature["sig"].as_str()?;
                Some((id, HEXLOWER_PERMISSIVE.decode(signature.as_bytes()).ok()?))
            })
            .collect();
        Ok(Self {
            signed,
            canonical,
            signatures,
            version,
            expires,
        })
    }

    /// `metadata` is signed by at least the threshold of this root's keys for `role`.
    fn check_signed(&self, metadata: &Metadata, role: &str) -> Result<()> {
        let keys = &self.signed["roles"][role];
        let threshold = keys["threshold"]
            .as_u64()
            .filter(|&threshold| threshold >= 1)
            .with_context(|| format!("the root gives the {role} role no threshold"))?;
        // A key listed twice, or under two IDs, counts once.
        let mut signers = HashSet::new();
        for id in keys["keyids"].as_array().into_iter().flatten() {
            let Some(id) = id.as_str() else { continue };
            let key = &self.signed["keys"][id];
            let signed = metadata.signatures.iter().any(|(signer, signature)| {
                signer == id && key_verifies(key, &metadata.canonical, signature)
            });
            if signed {
                signers.insert(key.to_string());
            }
        }
        ensure!(
            u64::try_from(signers.len()).is_ok_and(|signed| signed >= threshold),
            "it has {} of the {threshold} signatures it needs",
            signers.len()
        );
        Ok(())
    }
}

/// Whether `signature` of `message` verifies with the TUF `key`: Ed25519 (its key in hex) or
/// ECDSA on P-256 (its key in PEM), as Sigstore's TUF repository uses.
fn key_verifies(key: &Value, message: &[u8], signature: &[u8]) -> bool {
    let Some(public) = key["keyval"]["public"].as_str() else {
        return false;
    };
    match (key["keytype"].as_str(), key["scheme"].as_str()) {
        (Some("ed25519"), Some("ed25519")) => HEXLOWER_PERMISSIVE
            .decode(public.as_bytes())
            .is_ok_and(|key| verifies(ED25519, &key, ED25519, message, signature)),
        (Some("ecdsa" | "ecdsa-sha2-nistp256"), Some("ecdsa-sha2-nistp256")) => {
            pem(public.as_bytes(), "PUBLIC KEY").is_some_and(|der| {
                public_key(&der).is_ok_and(|(algorithm, key)| {
                    algorithm == EC_P256
                        && verifies(algorithm, key, ECDSA_SHA256, message, signature)
                })
            })
        }
        _ => false,
    }
}

/// `value` as the canonical JSON that TUF signs (OLPC's): keys sorted, no whitespace, integers
/// only, and only `"` and `\` escaped in strings.
fn canonical_json(value: &Value, out: &mut Vec<u8>) -> Result<()> {
    match value {
        Value::Null | Value::Bool(_) => out.extend_from_slice(value.to_string().as_bytes()),
        Value::Number(number) => {
            ensure!(
                number.is_i64() || number.is_u64(),
                "it holds a number that isn't an integer"
            );
            out.extend_from_slice(number.to_string().as_bytes());
        }
        Value::String(text) => quote(text, out),
        Value::Array(items) => {
            out.push(b'[');
            for (n, item) in items.iter().enumerate() {
                if n > 0 {
                    out.push(b',');
                }
                canonical_json(item, out)?;
            }
            out.push(b']');
        }
        Value::Object(fields) => {
            let mut fields: Vec<_> = fields.iter().collect();
            fields.sort_by_key(|(name, _)| *name);
            out.push(b'{');
            for (n, (name, field)) in fields.into_iter().enumerate() {
                if n > 0 {
                    out.push(b',');
                }
                quote(name, out);
                out.push(b':');
                canonical_json(field, out)?;
            }
            out.push(b'}');
        }
    }
    Ok(())
}

fn quote(text: &str, out: &mut Vec<u8>) {
    out.push(b'"');
    for byte in text.bytes() {
        if matches!(byte, b'"' | b'\\') {
            out.push(b'\\');
        }
        out.push(byte);
    }
    out.push(b'"');
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use data_encoding::BASE64;
    use iroh::SecretKey;
    use serde_json::{Map, json};

    use super::*;

    const EXPIRES: &str = "2100-01-01T00:00:00Z";
    /// The keys of the repository's first root: its root key and its online key, which signs
    /// its timestamp, snapshot and targets.
    const ROOT_1: u8 = 1;
    const ONLINE_1: u8 = 2;
    /// The keys its second root rotates to.
    const ROOT_2: u8 = 3;
    const ONLINE_2: u8 = 4;
    /// The key of the transparency log only the newer trusted root lists.
    const NEW_LOG: u8 = 5;

    /// Files at their paths.
    struct Files(HashMap<String, Vec<u8>>);

    #[async_trait::async_trait]
    impl Repository for Files {
        async fn fetch(&self, path: &str, max: usize) -> Result<Option<Vec<u8>>> {
            let file = self.0.get(path).cloned();
            ensure!(
                file.as_ref().is_none_or(|file| file.len() <= max),
                "too big"
            );
            Ok(file)
        }
    }

    /// The TUF Ed25519 key from `seed`: its ID, its description and its secret key.
    fn key(seed: u8) -> (String, Value, SecretKey) {
        let secret = SecretKey::from_bytes(&[seed; 32]);
        let public = HEXLOWER.encode(secret.public().as_bytes());
        let key = json!({"keytype": "ed25519", "scheme": "ed25519", "keyval": {"public": public}});
        let mut canonical = Vec::new();
        canonical_json(&key, &mut canonical).unwrap();
        (HEXLOWER.encode(&Sha256::digest(&canonical)), key, secret)
    }

    /// `signed` as TUF metadata, signed by the keys from `seeds`.
    fn sign(signed: Value, seeds: &[u8]) -> Vec<u8> {
        let mut canonical = Vec::new();
        canonical_json(&signed, &mut canonical).unwrap();
        let signatures: Vec<Value> = seeds
            .iter()
            .map(|&seed| {
                let (id, _, secret) = key(seed);
                let signature = secret.sign(&canonical).to_bytes();
                json!({"keyid": id, "sig": HEXLOWER.encode(&signature)})
            })
            .collect();
        serde_json::to_vec(&json!({"signatures": signatures, "signed": signed})).unwrap()
    }

    /// Root metadata `version`, whose root role is the key from `root` and whose other roles
    /// are the key from `online`.
    fn root(version: u64, root: u8, online: u8) -> Value {
        let mut keys = Map::new();
        let mut role = |seed: u8| {
            let (id, key, _) = key(seed);
            keys.insert(id.clone(), key);
            json!({"keyids": [id], "threshold": 1})
        };
        let roles = json!({
            "root": role(root),
            "timestamp": role(online),
            "snapshot": role(online),
            "targets": role(online),
        });
        json!({
            "_type": "root",
            "spec_version": "1.0",
            "version": version,
            "expires": EXPIRES,
            "consistent_snapshot": true,
            "keys": keys,
            "roles": roles,
        })
    }

    /// A TUF repository whose first root (returned, as this binary would trust it) names
    /// ROOT_1 and ONLINE_1, and whose second root, signed by the keys from `rotation`, moves to
    /// ROOT_2 and ONLINE_2. Its targets, signed by the key from `online`, list `listed` as the
    /// trusted root; it serves `served` for it.
    fn repository(rotation: &[u8], online: u8, served: &[u8], listed: &[u8]) -> (Vec<u8>, Files) {
        let sha256 = HEXLOWER.encode(&Sha256::digest(listed));
        let metadata = |kind: &str, field: &str, value: Value| {
            let mut signed = json!({
                "_type": kind,
                "spec_version": "1.0",
                "version": 1,
                "expires": EXPIRES,
            });
            signed[field] = value;
            sign(signed, &[online])
        };
        let targets = metadata(
            "targets",
            "targets",
            json!({"trusted_root.json": {"length": listed.len(), "hashes": {"sha256": sha256}}}),
        );
        let snapshot = metadata("snapshot", "meta", json!({"targets.json": {"version": 1}}));
        let snapshot_hash = HEXLOWER.encode(&Sha256::digest(&snapshot));
        let timestamp = metadata(
            "timestamp",
            "meta",
            json!({"snapshot.json": {
                "version": 1,
                "length": snapshot.len(),
                "hashes": {"sha256": snapshot_hash},
            }}),
        );
        let files = HashMap::from([
            (
                "2.root.json".to_owned(),
                sign(root(2, ROOT_2, ONLINE_2), rotation),
            ),
            ("timestamp.json".to_owned(), timestamp),
            ("1.snapshot.json".to_owned(), snapshot),
            ("1.targets.json".to_owned(), targets),
            (
                format!("targets/{sha256}.trusted_root.json"),
                served.to_vec(),
            ),
        ]);
        (sign(root(1, ROOT_1, ONLINE_1), &[ROOT_1]), Files(files))
    }

    /// The built-in trusted root with one more transparency log, and that log's DER key.
    fn newer_trusted_root() -> (Vec<u8>, Vec<u8>) {
        let mut root: Value = serde_json::from_str(super::super::SIGSTORE).unwrap();
        let log = SecretKey::from_bytes(&[NEW_LOG; 32]);
        let key = [
            b"\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00".as_slice(),
            log.public().as_bytes(),
        ]
        .concat();
        root["tlogs"].as_array_mut().unwrap().push(json!({
            "baseUrl": "https://log2099.rekor.example",
            "hashAlgorithm": "SHA2_256",
            "publicKey": {
                "rawBytes": BASE64.encode(&key),
                "keyDetails": "PKIX_ED25519",
                "validFor": {"start": "2026-01-01T00:00:00Z"},
            },
            "logId": {"keyId": BASE64.encode(&Sha256::digest(&key))},
        }));
        (serde_json::to_vec(&root).unwrap(), key)
    }

    fn now() -> i64 {
        chrono::Utc::now().timestamp()
    }

    #[tokio::test]
    async fn a_newer_trusted_root_through_tuf_signed_by_the_current_roots_keys_is_used() {
        let (newer, log) = newer_trusted_root();
        assert!(
            TrustRoot::sigstore()
                .logs
                .iter()
                .all(|known| known.key != log)
        );
        let (anchor, files) = repository(&[ROOT_1, ROOT_2], ONLINE_2, &newer, &newer);
        let update = update(&anchor, &files, now()).await.unwrap();
        assert!(update.trust.logs.iter().any(|known| known.key == log));
        assert_eq!(update.trust.authorities.len(), 1);
        // The next update starts from the newer root metadata.
        assert_eq!(Metadata::parse(&update.root, "root").unwrap().version, 2);
    }

    #[tokio::test]
    async fn an_unsigned_or_wrongly_signed_trusted_root_is_ignored() {
        let (newer, _) = newer_trusted_root();
        let mut tampered = newer.clone();
        let last = tampered.len() - 2;
        tampered[last] = b' ';
        let cases: [(&[u8], u8, &[u8], &str); 5] = [
            (
                &[],
                ONLINE_2,
                &newer,
                "2.root.json isn't signed by the current root's keys",
            ),
            (
                &[ROOT_2],
                ONLINE_2,
                &newer,
                "2.root.json isn't signed by the current root's keys",
            ),
            (
                &[ROOT_1],
                ONLINE_2,
                &newer,
                "2.root.json isn't signed by its own root keys",
            ),
            (
                &[ROOT_1, ROOT_2],
                ONLINE_1,
                &newer,
                "timestamp.json isn't signed by the root's timestamp keys",
            ),
            (
                &[ROOT_1, ROOT_2],
                ONLINE_2,
                &tampered,
                "trusted_root.json isn't the one the TUF targets list",
            ),
        ];
        for (rotation, online, served, expected) in cases {
            let (anchor, files) = repository(rotation, online, served, &newer);
            let error = update(&anchor, &files, now()).await.unwrap_err();
            assert_eq!(error.to_string(), expected, "{error:#}");
        }
    }
}
