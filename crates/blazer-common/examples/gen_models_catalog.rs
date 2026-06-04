//! Regenerate the baked models.dev snapshot.
//! Run from the repo root: `cargo run -p blazer-common --example gen_models_catalog`
//! Writes crates/blazer-common/data/models_dev_catalog.json.

use blazer_common::models_dev::map_models_dev;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let body = reqwest::Client::new()
        .get("https://models.dev/api.json")
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;

    let entries = map_models_dev(&body)?;
    let count = entries.len(); // capture before `entries` is moved into json!
    let wrapped = serde_json::json!({ "providers": entries });
    let out = "crates/blazer-common/data/models_dev_catalog.json";
    std::fs::write(out, serde_json::to_vec_pretty(&wrapped)?)?;
    eprintln!("wrote {} providers to {}", count, out);
    Ok(())
}
