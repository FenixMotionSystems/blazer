//! The model's own vocabulary, from the file the person points at.
//!
//! `/status` publishes how much of the context window is spent, and a figure
//! the provider did not report has always been an estimate: two bytes of prose
//! per token, four of code, then averaged. Measured live on 2026-11-30 against
//! the provider's own count, that estimate was **1.7× low** — 17.2k promised,
//! 29.4k really spent (lote 99, §1). The estimator is not wrong because it is
//! badly written; it is wrong because no arithmetic over Latin characters can
//! know how a particular vocabulary cuts them.
//!
//! So the ladder, most trustworthy first:
//!
//! 1. the provider's `usage` — what was really spent, and the authority;
//! 2. a llama.cpp `/tokenize`, which is the same model answering;
//! 3. **this**: the `tokenizer.json` the model was trained with, handed to
//!    Blazer by the person, for that model and no other;
//! 4. a correction learned from the times a provider did report `usage`;
//! 5. today's estimate.
//!
//! Nothing is downloaded here. A vocabulary that arrived by itself would be a
//! surprise (a few megabytes, fetched from a repository nobody named), and
//! `client.toml` already has a place to say which file is which model's:
//! `[connection.model_tokenizers]`.
//!
//! Loaded lazily and once per process: a Qwen-class vocabulary is ~7 MB of
//! JSON, GLM's is ~20 MB, and parsing one costs around a second. `/status`
//! opens often and must not pay that twice.
//!
//! GGUF is deliberately not read. A GGUF carries its vocabulary in a binary
//! blob whose pre-tokenizer is named (`tokenizer.ggml.pre`), not described;
//! counting with it means re-implementing llama.cpp's own table of splitting
//! rules and being silently wrong whenever it drifts. Anyone serving a GGUF
//! already has rung 2 — llama.cpp will answer `/tokenize` with the model
//! loaded. See the lote 116 report for the measurement behind that choice.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// One `tokenizer.json`, ready to count, or the reason it could not be read.
///
/// `Arc` because every `/status` and every turn asks for the same file, and the
/// parsed vocabulary is tens of megabytes that nobody should copy.
type Loaded = std::result::Result<Arc<tokenizers::Tokenizer>, String>;

fn cache() -> &'static Mutex<HashMap<PathBuf, Loaded>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Loaded>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The tokenizer at `path`, parsed once per process.
///
/// The failure is cached with the success: a path that points at nothing is a
/// typo in a config file, not something that heals between two `/status`
/// opens, and reading a 20 MB file per keystroke to learn the same error again
/// is the one thing this cache exists to prevent. A new process reads it again,
/// which is when an edited config takes effect.
pub(crate) fn load(path: &Path) -> Loaded {
    let key = path.to_path_buf();
    if let Ok(cache) = cache().lock() {
        if let Some(loaded) = cache.get(&key) {
            return loaded.clone();
        }
    }
    let loaded = read(path).map(Arc::new);
    if let Ok(mut cache) = cache().lock() {
        cache.insert(key, loaded.clone());
    }
    loaded
}

fn read(path: &Path) -> std::result::Result<tokenizers::Tokenizer, String> {
    let name = path.display();
    if path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("gguf"))
    {
        return Err(format!(
            "{name}: a GGUF keeps its vocabulary in a form only llama.cpp reads; serve that model \
             with llama.cpp and its /tokenize counts the prompt (the rung just above)"
        ));
    }
    if !path.is_file() {
        return Err(format!("{name}: no such file"));
    }
    tokenizers::Tokenizer::from_file(path).map_err(|error| format!("{name}: {error}"))
}

/// How many tokens `text` is, in the model whose vocabulary lives at `path`.
///
/// `add_special_tokens: false` on purpose: the text handed here is already the
/// prompt as the model is asked it (chat template included where the surface
/// knows it), and a BOS added on top would be one token of lie inside a figure
/// that exists to be exact.
pub(crate) fn count(path: &Path, text: &str) -> std::result::Result<u64, String> {
    let tokenizer = load(path)?;
    let encoding = tokenizer
        .encode(text, false)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(encoding.get_ids().len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::App;

    /// Badge: the vocabularies of two real models, run by hand — they are
    /// megabytes and live outside the repo (see the lote 116 report):
    ///
    /// ```text
    /// BLAZER_TEST_TOKENIZER=/models/qwen4/tokenizer.json \
    ///   cargo test -p blazer-client --bin blazer a_real_vocabulary_counts -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore]
    fn a_real_vocabulary_counts() {
        let path = std::env::var("BLAZER_TEST_TOKENIZER").expect("BLAZER_TEST_TOKENIZER");
        let tokens = count(Path::new(&path), "Hola, mundo. ¿Cuánto pesa esto?").expect("it counts");
        assert!(tokens > 0, "a real tokenizer counts something: {tokens}");
        println!("{path}: {tokens} tokens");
    }

    /// Two real vocabularies on one prompt, and the estimator beside them.
    /// Run by hand, because the files are megabytes and do not live here
    /// (lote 116, task 4 — the numbers are in the report):
    ///
    /// ```text
    /// BLAZER_TEST_TOKENIZERS=/models/deepseek/tokenizer.json,/models/glm/tokenizer.json \
    ///   cargo test -p blazer-client --bin blazer two_vocabularies_on_one_prompt \
    ///   -- --ignored --nocapture
    /// ```
    ///
    /// The prompt is the real system prompt this build would send, not a toy:
    /// the same 30-40 kB that `/status` weighs and that the estimator read 1.7×
    /// low on 2026-11-30.
    #[test]
    #[ignore]
    fn two_vocabularies_on_one_prompt() {
        let paths = std::env::var("BLAZER_TEST_TOKENIZERS").expect("BLAZER_TEST_TOKENIZERS");
        let prompt = App::default()
            .current_system_prompt_for_metrics()
            .expect("this build has a system prompt");
        let estimate = blazer_core::estimate_tokens(&prompt);
        println!(
            "prompt: {} bytes · estimate {} tokens",
            prompt.len(),
            estimate
        );
        for path in paths.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let path = std::path::Path::new(path);
            let counted = count(path, &prompt).expect("a real vocabulary counts");
            println!(
                "{}: {counted} tokens · x{:.2} the estimate · {:.2} tokens per byte",
                path.display(),
                counted as f64 / estimate as f64,
                counted as f64 / prompt.len() as f64,
            );
        }
    }

    /// The two models this machine runs through the Mistral API, counted with
    /// their own vocabularies and against the `usage` the provider returns for
    /// the same prompt (lote 116, task 4). Ignored: it needs a key and spends
    /// money. The key comes from the environment, never from a file:
    ///
    /// ```text
    /// MISTRAL_API_KEY=... BLAZER_TEST_TOKENIZERS=/a/tokenizer.json,/b/tokenizer.json \
    /// BLAZER_TEST_MISTRAL_MODELS=deepseek-v4.1-flash,glm-5.3-flash \
    ///   cargo test -p blazer-client --bin blazer the_providers_own_usage \
    ///   -- --ignored --nocapture
    /// ```
    #[tokio::test]
    #[ignore]
    async fn the_providers_own_usage_decides_which_method_is_close() {
        let Ok(key) = std::env::var("MISTRAL_API_KEY") else {
            println!("MISTRAL_API_KEY is not set: nothing to compare against, nothing spent");
            return;
        };
        let paths = std::env::var("BLAZER_TEST_TOKENIZERS").expect("BLAZER_TEST_TOKENIZERS");
        let models = std::env::var("BLAZER_TEST_MISTRAL_MODELS")
            .unwrap_or_else(|_| "deepseek-v4.1-flash,glm-5.3-flash".to_string());
        let prompt = "Explica en dos frases qué mide un tokenizador y por qué dos modelos                       parten el mismo texto de forma distinta. Usa alguna cifra."
            .to_string();
        let client = reqwest::Client::new();
        for model in models.split(',').map(str::trim).filter(|m| !m.is_empty()) {
            let body = serde_json::json!({
                "model": model,
                "messages": [{ "role": "user", "content": prompt }],
                "max_tokens": 1,
                "temperature": 0.0,
            });
            let response = client
                .post("https://api.mistral.ai/v1/chat/completions")
                .bearer_auth(&key)
                .json(&body)
                .send()
                .await
                .expect("the provider answers");
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            if !status.is_success() {
                println!("{model}: HTTP {status}: {text}");
                continue;
            }
            let parsed: serde_json::Value = serde_json::from_str(&text).expect("a JSON body");
            let usage = parsed
                .get("usage")
                .and_then(|usage| usage.get("prompt_tokens"))
                .and_then(serde_json::Value::as_u64);
            println!("{model}: usage.prompt_tokens = {usage:?}");
            for path in paths.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                let counted = count(std::path::Path::new(path), &prompt).expect("it counts");
                let error = usage.map(|usage| counted as i64 - usage as i64);
                println!("  {path}: {counted} tokens ({error:+?} vs the provider)");
            }
        }
    }

    /// GPT-2's byte-level alphabet: the characters a byte becomes so that any
    /// byte — a broken UTF-8 sequence included — has a token of its own.
    fn byte_level_alphabet() -> Vec<(u8, String)> {
        let mut bytes: Vec<u8> = (b'!'..=b'~').chain(0xA1..=0xAC).chain(0xAE..=0xFF).collect();
        let mut chars: Vec<u32> = bytes.iter().map(|byte| *byte as u32).collect();
        let mut extra = 0u32;
        for byte in 0..=255u8 {
            if !bytes.contains(&byte) {
                bytes.push(byte);
                chars.push(256 + extra);
                extra += 1;
            }
        }
        bytes
            .into_iter()
            .zip(
                chars
                    .into_iter()
                    .map(|code| char::from_u32(code).expect("a scalar").to_string()),
            )
            .collect()
    }

    /// A `tokenizer.json` small enough to read and real enough to be the same
    /// shape as the ones Hugging Face publishes: byte-level BPE with the
    /// vocabulary of a few merges on top of the 256 bytes.
    fn tiny_tokenizer_json() -> String {
        let alphabet = byte_level_alphabet();
        let mut vocab = serde_json::Map::new();
        for (id, (_, character)) in alphabet.iter().enumerate() {
            vocab.insert(character.clone(), serde_json::json!(id));
        }
        // "hello" as one token, built from four merges over "h" "e" "l" "l"
        // "o": the tokenizer has to use the merges, not the letters, or the
        // count would be 5 and this test would not notice a broken cascade.
        let merged = ["he", "hel", "hell", "hello"];
        for (offset, token) in merged.iter().enumerate() {
            vocab.insert(
                (*token).to_string(),
                serde_json::json!(alphabet.len() + offset),
            );
        }
        let merges = serde_json::json!([
            ["h", "e"],
            ["he", "l"],
            ["hel", "l"],
            ["hell", "o"],
        ]);
        serde_json::json!({
            "version": "1.0",
            "truncation": null,
            "padding": null,
            "added_tokens": [],
            "normalizer": null,
            "pre_tokenizer": {
                "type": "ByteLevel",
                "add_prefix_space": false,
                "trim_offsets": true,
                "use_regex": true,
            },
            "post_processor": null,
            "decoder": {
                "type": "ByteLevel",
                "add_prefix_space": false,
                "trim_offsets": true,
                "use_regex": true,
            },
            "model": {
                "type": "BPE",
                "dropout": null,
                "unk_token": null,
                "continuing_subword_prefix": null,
                "end_of_word_suffix": null,
                "fuse_unk": false,
                "byte_fallback": false,
                "ignore_merges": false,
                "vocab": vocab,
                "merges": merges,
            },
        })
        .to_string()
    }

    fn write_tiny(dir: &tempfile::TempDir) -> PathBuf {
        let path = dir.path().join("tokenizer.json");
        std::fs::write(&path, tiny_tokenizer_json()).expect("the fixture is written");
        path
    }

    /// The whole point: a file on disk, the merges applied, the model's count
    /// rather than the estimate. The estimator reads "hello" as one token by
    /// luck here, so the test that can tell them apart uses the vocabulary:
    /// five letters, one token.
    #[test]
    fn the_vocabulary_on_disk_decides_the_count() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_tiny(&dir);

        assert_eq!(count(&path, "hello").unwrap(), 1);
        // Three, not two: byte-level vocabularies keep the space as a token of
        // its own (`Ġ`), which is exactly the kind of detail a file knows and
        // an estimate cannot.
        assert_eq!(count(&path, "hello hello").unwrap(), 3);
        assert_eq!(count(&path, "").unwrap(), 0);
        // Two bytes with no merge above them stay two tokens: this is what the
        // estimator cannot know, and why the file exists.
        assert_eq!(count(&path, "ñ").unwrap(), 2);
    }

    /// Parsed once. Two counts of the same file share the same parsed
    /// vocabulary instead of reading 20 MB twice.
    #[test]
    fn one_file_is_parsed_once_per_process() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_tiny(&dir);
        let first = load(&path).expect("it loads");
        let second = load(&path).expect("it loads again");
        assert!(Arc::ptr_eq(&first, &second), "the cache hands the same one");
    }

    /// A path that points at nothing says so once and keeps saying so, and it
    /// is an error, never a zero: a zero would be printed as a measured count.
    #[test]
    fn a_missing_file_is_an_error_and_not_a_zero() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope.json");
        let first = count(&missing, "hola");
        let second = count(&missing, "hola");
        assert!(first.is_err(), "a missing file is not a count: {first:?}");
        assert!(second.is_err());
        assert!(first.unwrap_err().contains("no such file"));
    }

    /// A GGUF is refused with the reason, because the alternative is counting
    /// with a vocabulary we cannot split the way llama.cpp splits it.
    #[test]
    fn a_gguf_says_why_it_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model.gguf");
        std::fs::write(&path, b"GGUF").unwrap();
        let error = count(&path, "hola").unwrap_err();
        assert!(error.contains("llama.cpp"), "{error}");
        assert!(error.contains("/tokenize"), "{error}");
    }
}
