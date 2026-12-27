//! Private fallback for connectors that predate host discovery, remote MCP
//! sources, and opt-in embeddings. Only the Rust server contacts the provider.
use super::*;
use bore_agent::catalog::{Catalog, Search};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    sync::{LazyLock, Mutex},
};

#[derive(Deserialize)]
pub(crate) struct RequestBody {
    catalog: Catalog,
    args: Value,
    #[serde(default)]
    loaded: bool,
}

pub(crate) async fn search(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<RequestBody>,
) -> Result<Json<Value>, Error> {
    crate::internal_user(&state, &headers).await?;
    let answer = match body.catalog.search(&body.args, body.loaded) {
        Search::Ready(answer) => answer,
        Search::Remote(id) => json!({"loadSource":id}),
        Search::Ranked(ranking) => {
            let mut matches = Vec::new();
            if ranking.requires_embeddings() {
                // A single deadline covers every batch. Any provider failure
                // leaves a usable lexical result, including malformed vectors.
                let run = semantic(
                    &CACHE,
                    ranking.query,
                    ranking.documents(),
                    models::embeddings,
                );
                if let Ok(Ok(result)) = tokio::time::timeout(Duration::from_secs(3), run).await {
                    matches = result;
                }
            }
            ranking.finish(&matches)
        }
    };
    Ok(Json(answer))
}

type Vector = Arc<[f32]>;
type Key = [u8; 32];

#[derive(Default)]
struct Cache {
    entries: HashMap<Key, Vector>,
    order: VecDeque<Key>,
    floats: usize,
}
static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);

impl Cache {
    fn insert(&mut self, key: Key, vector: Vector) {
        if self.entries.contains_key(&key) {
            return;
        }
        // Bound retained data by count and bytes, including wide embeddings.
        while self.entries.len() >= 4096 || self.floats + vector.len() > 4 * 1024 * 1024 {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if let Some(v) = self.entries.remove(&old) {
                self.floats -= v.len();
            }
        }
        self.floats += vector.len();
        self.order.push_back(key);
        self.entries.insert(key, vector);
    }
}

fn invalid() -> Error {
    Error::bad("工具向量无效")
}

fn vectors(response: &Value, count: usize) -> Result<Vec<Vector>, Error> {
    let rows = response["data"]
        .as_array()
        .filter(|rows| rows.len() == count)
        .ok_or_else(invalid)?;
    let mut parsed = vec![None; count];
    for row in rows {
        let index = row["index"]
            .as_u64()
            .filter(|&v| v < count as u64)
            .ok_or_else(invalid)? as usize;
        if parsed[index].is_some() {
            return Err(invalid());
        }
        let fields = row["embedding"]
            .as_array()
            .filter(|v| (1..=8192).contains(&v.len()))
            .ok_or_else(invalid)?;
        let values = fields
            .iter()
            .map(|v| v.as_f64().ok_or_else(invalid))
            .collect::<Result<Vec<_>, _>>()?;
        let norm = values.iter().map(|v| v * v).sum::<f64>().sqrt();
        if !norm.is_finite() || norm == 0.0 {
            return Err(invalid());
        }
        parsed[index] = Some(values.iter().map(|v| (v / norm) as f32).collect::<Vector>());
    }
    parsed.into_iter().map(|v| v.ok_or_else(invalid)).collect()
}

async fn semantic<F, Fut>(
    cache: &Mutex<Cache>,
    query: &str,
    documents: Vec<String>,
    embed: F,
) -> Result<Vec<usize>, Error>
where
    F: Fn(Vec<String>) -> Fut,
    Fut: Future<Output = Result<Value, Error>>,
{
    // Do not cache queries or credentials. Documents are identified by a hash
    // of the exact metadata supplied to this process's fixed provider.
    let query = vectors(&embed(vec![query.chars().take(2000).collect()]).await?, 1)?.remove(0);
    let mut scores = Vec::new();
    for (batch, docs) in documents.chunks(64).enumerate() {
        let keys: Vec<Key> = docs.iter().map(|d| Sha256::digest(d).into()).collect();
        let mut rows: Vec<_> = {
            let store = cache.lock().unwrap();
            keys.iter()
                .map(|key| store.entries.get(key).cloned())
                .collect()
        };
        let missing: Vec<_> = (0..docs.len()).filter(|&i| rows[i].is_none()).collect();
        if !missing.is_empty() {
            let input = missing.iter().map(|&i| docs[i].clone()).collect();
            let fresh = vectors(&embed(input).await?, missing.len())?;
            if fresh.iter().any(|v| v.len() != query.len()) {
                return Err(invalid());
            }
            let mut store = cache.lock().unwrap();
            for (index, vector) in missing.into_iter().zip(fresh) {
                store.insert(keys[index], vector.clone());
                rows[index] = Some(vector);
            }
        }
        for (i, values) in rows.into_iter().enumerate() {
            let values = values
                .filter(|v| v.len() == query.len())
                .ok_or_else(invalid)?;
            let score: f32 = values.iter().zip(query.iter()).map(|(a, b)| a * b).sum();
            if score > 0.0 {
                scores.push((64 * batch + i, score))
            }
        }
    }
    scores.sort_by(|a, b| b.1.total_cmp(&a.1));
    Ok(scores.into_iter().take(50).map(|(i, _)| i).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[tokio::test]
    async fn provider_batches_are_sorted_and_cached_without_caching_queries() {
        let cache = Mutex::new(Cache::default());
        let calls = Cell::new(0);
        let catalog=Catalog::from_value(&json!({
            "tools":(0..70).map(|n|json!({"name":format!("tool_{n}"),"toolset":"store",
                "description":if n==68 {"ledger"} else {"inventory"},
                "parameters":{"properties":{"key":{"description":"never in provider text"}}}})).collect::<Vec<_>>(),
            "semantic":true,
        })).unwrap();
        let args = json!({"query":"财务账本"});
        let embed = |input: Vec<String>| {
            calls.set(calls.get() + 1);
            assert!(input.len() <= 64);
            std::future::ready(Ok(
                json!({"data":input.iter().enumerate().rev().map(|(i,text)|{
                assert!(!text.contains("never in provider text"));
                let embedding=if text.contains("ledger") || text.contains("财务") {[2,0]} else {[0,3]};
                json!({"index":i,"embedding":embedding})
            }).collect::<Vec<_>>()}),
            ))
        };
        for count in [3, 4] {
            let Search::Ranked(ranking) = catalog.search(&args, true) else {
                panic!()
            };
            let order = semantic(&cache, ranking.query, ranking.documents(), embed)
                .await
                .unwrap();
            assert_eq!(order, [68]);
            assert_eq!(calls.get(), count);
            let result = ranking.finish(&order);
            let data: Value = serde_json::from_str(result["content"].as_str().unwrap()).unwrap();
            assert_eq!(data["matches"][0]["name"], "tool_68");
        }
        let args = json!({"query":"inventory"});
        let Search::Ranked(ranking) = catalog.search(&args, true) else {
            panic!()
        };
        let failed = semantic(&cache, ranking.query, ranking.documents(), |_| async {
            Err(invalid())
        })
        .await;
        assert!(failed.is_err());
        let fallback = ranking.finish(&[]);
        assert!(fallback["content"].as_str().unwrap().contains("inventory"));
    }

    #[test]
    fn invalid_and_incomplete_vectors_are_rejected() {
        for rows in [
            json!([]),
            json!([{"index":1,"embedding":[1]}]),
            json!([{"index":0,"embedding":[0]}]),
            json!([{"index":0,"embedding":["x"]}]),
            json!([{"index":0,"embedding":[]}]),
        ] {
            assert!(vectors(&json!({"data":rows}), 1).is_err());
        }
        assert!(
            vectors(
                &json!({"data":[{"index":0,"embedding":[1]},{"index":0,"embedding":[2]}]}),
                2
            )
            .is_err()
        );
    }
}
