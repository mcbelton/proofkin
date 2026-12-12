//! Optional embeddings for recall (#2066, phase 4 of #2062, section 6): off unless the owner
//! names a local embedding model in the chat settings ([`super::Settings::embedding_model`]).
//! With one, the chats' search index keeps a vector of each chunk beside it, computed after
//! the save that added it, never holding it up, and recall fuses their ranking with bm25's by
//! Reciprocal Rank Fusion (see [`super::index::Index::recall`]). Without one, recall reads bm25
//! alone.
//!
//! The model is reached through [`Embedder`]: the owner's is an OpenAI-compatible embeddings
//! endpoint on this machine ([`Local`]), as Ollama, llama.cpp's server or LM Studio offer; a
//! test gives its own.

use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// How long a call to the local model may take.
const TIMEOUT: Duration = Duration::from_secs(30);

/// A model that turns texts into vectors whose closeness says how alike they mean.
pub trait Embedder: Send + Sync {
    /// The model's name: the index compares only vectors of the same model.
    fn model(&self) -> &str;
    /// One vector for each of `texts`, in their order.
    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>>;
}

/// A local embedding model the owner names in the chat settings (`embedding_model`): an
/// OpenAI-compatible embeddings endpoint on this machine, such as
/// `{"url": "http://127.0.0.1:11434/v1/embeddings", "model": "nomic-embed-text"}`. Its URL
/// must name this machine (`localhost`, or a loopback address), so the conversations' text
/// never leaves it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Local {
    pub url: String,
    pub model: String,
}

impl Local {
    /// Refused when its URL isn't an http(s) URL on this machine, or its model isn't a
    /// model's name.
    pub fn check(&self) -> Result<()> {
        let url = reqwest::Url::parse(&self.url)
            .with_context(|| format!("{:?} isn't the embedding model's URL", self.url))?;
        ensure!(
            matches!(url.scheme(), "http" | "https"),
            "the embedding model's URL must be http or https, not {}",
            url.scheme()
        );
        let host = url.host_str().unwrap_or_default();
        let local = host.eq_ignore_ascii_case("localhost")
            || host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        if !local {
            bail!(
                "the embedding model must run on this machine (localhost or a loopback address), \
                 so the conversations never leave it; {} doesn't",
                self.url
            );
        }
        crate::models::check_name(&self.model)
    }
}

/// The owner's [`Local`] model, called over HTTP.
pub struct Http {
    local: Local,
    client: OnceLock<reqwest::Client>,
}

impl Http {
    pub fn of(local: Local) -> Self {
        Self {
            local,
            client: OnceLock::new(),
        }
    }

    fn client(&self) -> Result<&reqwest::Client> {
        if let Some(client) = self.client.get() {
            return Ok(client);
        }
        // Straight to this machine: no proxy, no redirect elsewhere, and no connection kept
        // between calls, each made on a runtime of its own.
        let client = crate::workiq::client::http_client_builder(TIMEOUT)?
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .pool_max_idle_per_host(0)
            .build()
            .context("could not build the embedding model's HTTP client")?;
        Ok(self.client.get_or_init(|| client))
    }

    async fn call(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        let body = serde_json::to_vec(&json!({ "model": self.local.model, "input": texts }))?;
        let response = self
            .client()?
            .post(&self.local.url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .body(body)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("{}", e.without_url()))
            .with_context(|| format!("calling the embedding model at {}", self.local.url))?;
        let status = response.status();
        let bytes = response
            .bytes()
            .await
            .map_err(|e| anyhow::anyhow!("{}", e.without_url()))
            .with_context(|| {
                format!("reading the embedding model's answer at {}", self.local.url)
            })?;
        ensure!(
            status.is_success(),
            "the embedding model at {} answered {status}: {}",
            self.local.url,
            String::from_utf8_lossy(&bytes[..bytes.len().min(300)])
        );
        let answer: Value = serde_json::from_slice(&bytes).with_context(|| {
            format!("the embedding model at {} answered no JSON", self.local.url)
        })?;
        vectors_of(&answer, texts.len())
    }
}

impl Embedder for Http {
    fn model(&self) -> &str {
        &self.local.model
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        // On a thread and runtime of its own, so it may be called from anywhere, even a task
        // of the agent's runtime.
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .context("starting the embedding model's runtime")?
                        .block_on(self.call(texts))
                })
                .join()
                .unwrap_or_else(|_| bail!("the call to the embedding model panicked"))
        })
    }
}

/// The `count` vectors of an embeddings answer: OpenAI's (`data[].embedding`, by `index`) or
/// Ollama's (`embeddings`).
fn vectors_of(answer: &Value, count: usize) -> Result<Vec<Vec<f32>>> {
    let vector = |value: &Value| -> Option<Vec<f32>> {
        value
            .as_array()?
            .iter()
            .map(|n| n.as_f64().map(|n| n as f32))
            .collect()
    };
    let vectors: Option<Vec<Vec<f32>>> = if let Some(data) = answer["data"].as_array() {
        let mut data: Vec<&Value> = data.iter().collect();
        data.sort_by_key(|item| item["index"].as_u64());
        data.iter().map(|item| vector(&item["embedding"])).collect()
    } else {
        answer["embeddings"]
            .as_array()
            .and_then(|all| all.iter().map(vector).collect())
    };
    let Some(vectors) = vectors else {
        bail!("the embedding model's answer has no vectors");
    };
    ensure!(
        vectors.len() == count && vectors.iter().all(|v| !v.is_empty()),
        "the embedding model gave {} vectors for {count} texts",
        vectors.len()
    );
    Ok(vectors)
}

/// `vector` made of length 1, so a dot product says how alike two are; a zero one stays zero.
pub fn normalized(mut vector: Vec<f32>) -> Vec<f32> {
    let length = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
    if length > 0.0 && length.is_finite() {
        for x in &mut vector {
            *x /= length;
        }
    }
    vector
}

/// `vector` as the index keeps it: each number in 4 little-endian bytes.
pub fn to_bytes(vector: &[f32]) -> Vec<u8> {
    vector.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// A vector the index keeps, from its bytes (see [`to_bytes`]).
pub fn from_bytes(bytes: &[u8]) -> Vec<f32> {
    let (numbers, _) = bytes.as_chunks::<4>();
    numbers.iter().map(|b| f32::from_le_bytes(*b)).collect()
}

/// How alike two vectors of length 1 are: their dot product; none when their sizes differ.
pub fn alike(a: &[f32], b: &[f32]) -> Option<f32> {
    (a.len() == b.len()).then(|| a.iter().zip(b).map(|(x, y)| x * y).sum())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #2066: the embedding model the owner names must run on this machine, so the
    /// conversations' text never leaves it.
    #[test]
    fn the_embedding_model_must_be_on_this_machine() {
        let local = |url: &str| Local {
            url: url.to_owned(),
            model: "nomic-embed-text".to_owned(),
        };
        for url in [
            "http://127.0.0.1:11434/v1/embeddings",
            "http://localhost:8080/v1/embeddings",
            "https://[::1]:1234/api/embed",
            "http://127.8.0.1/v1/embeddings",
        ] {
            local(url)
                .check()
                .unwrap_or_else(|e| panic!("{url}: {e:#}"));
        }
        for url in [
            "http://example.com/v1/embeddings",
            "https://api.openai.com/v1/embeddings",
            "http://10.0.0.5:11434/v1/embeddings",
            "http://localhost.example.com/v1/embeddings",
            "file:///etc/passwd",
            "not a url",
        ] {
            assert!(local(url).check().is_err(), "{url}");
        }
        let unnamed = Local {
            model: "has spaces".to_owned(),
            ..local("http://127.0.0.1:11434/v1/embeddings")
        };
        assert!(unnamed.check().is_err());
    }

    /// #2066: the local model's answer is read in OpenAI's shape, by each vector's index, or in
    /// Ollama's; one with too few vectors is refused.
    #[test]
    fn an_embeddings_answer_is_read_in_openais_or_ollamas_shape() {
        let openai = json!({ "data": [
            { "index": 1, "embedding": [0.0, 1.0] },
            { "index": 0, "embedding": [1.0, 0.0] },
        ] });
        assert_eq!(
            vectors_of(&openai, 2).unwrap(),
            [vec![1.0, 0.0], vec![0.0, 1.0]]
        );
        let ollama = json!({ "embeddings": [[0.5, 0.5]] });
        assert_eq!(vectors_of(&ollama, 1).unwrap(), [vec![0.5, 0.5]]);
        assert!(vectors_of(&ollama, 2).is_err());
        assert!(vectors_of(&json!({ "error": "no model" }), 1).is_err());
    }
}
