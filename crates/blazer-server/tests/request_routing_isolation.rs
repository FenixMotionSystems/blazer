use blazer_server::backend::BackendManager;
use blazer_server::config::{Config, LlmConfig};
use std::collections::BTreeMap;
use std::sync::Arc;

fn provider(base_url: &str, default_model: &str, models: &[(&str, &str)]) -> LlmConfig {
    let mut config = LlmConfig {
        provider: "openai_compat".into(),
        base_url: base_url.into(),
        model_name: Some(default_model.into()),
        models: models
            .iter()
            .map(|(model, _)| (*model).to_string())
            .collect(),
        ..Default::default()
    };
    config.model_reasoning_efforts = models
        .iter()
        .map(|(model, effort)| ((*model).to_string(), (*effort).to_string()))
        .collect::<BTreeMap<_, _>>();
    config
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_web_tui_and_children_keep_request_local_routes() {
    let temp = tempfile::TempDir::new().unwrap();
    std::env::set_var("BLAZER_PROVIDERS_FILE", temp.path().join("providers.json"));

    let mut config = Config::default();
    config.backend.active_provider = Some("openai".into());
    config.providers.insert(
        "openai".into(),
        provider(
            "http://127.0.0.1:1/v1",
            "gpt-5.6-sol",
            &[("gpt-5.6-sol", "xhigh"), ("gpt-5.6-luna", "max")],
        ),
    );
    config.providers.insert(
        "openrouter".into(),
        provider(
            "http://127.0.0.1:2/v1",
            "deepseek/deepseek-v3.2",
            &[("deepseek/deepseek-v3.2", "high")],
        ),
    );
    config.providers.insert(
        "local".into(),
        provider(
            "http://127.0.0.1:3/v1",
            "qwen3-coder",
            &[("qwen3-coder", "low")],
        ),
    );

    let manager = Arc::new(BackendManager::new(&config).unwrap());
    let routes = [
        ("web-local", "local", "qwen3-coder", "low"),
        ("tui-parent", "openai", "gpt-5.6-sol", "xhigh"),
        ("child-luna", "openai", "gpt-5.6-luna", "max"),
        (
            "child-deepseek",
            "openrouter",
            "deepseek/deepseek-v3.2",
            "high",
        ),
    ];
    let barrier = Arc::new(tokio::sync::Barrier::new(routes.len()));
    let mut tasks = Vec::new();

    for (session, provider_id, model, effort) in routes {
        let manager = Arc::clone(&manager);
        let barrier = Arc::clone(&barrier);
        tasks.push(tokio::spawn(async move {
            barrier.wait().await;
            let mut first_client = None;
            for _ in 0..50 {
                let handle = manager
                    .provider_handle_for(provider_id, Some(model))
                    .await
                    .unwrap();
                assert_eq!(handle.id, provider_id, "{session}: provider bleed");
                assert_eq!(
                    handle.config.model_name.as_deref(),
                    Some(model),
                    "{session}: model bleed"
                );
                assert_eq!(
                    handle.config.reasoning_effort_for_active_model().as_deref(),
                    Some(effort),
                    "{session}: effort bleed"
                );
                if let Some(first) = first_client.as_ref() {
                    assert!(Arc::ptr_eq(first, &handle.client));
                } else {
                    first_client = Some(handle.client);
                }
            }
            (session, provider_id, model, first_client.unwrap())
        }));
    }

    let mut resolved = Vec::new();
    for task in tasks {
        resolved.push(task.await.unwrap());
    }
    for (index, (session_a, provider_a, model_a, client_a)) in resolved.iter().enumerate() {
        for (session_b, provider_b, model_b, client_b) in resolved.iter().skip(index + 1) {
            assert!(
                !Arc::ptr_eq(client_a, client_b),
                "{session_a} ({provider_a}/{model_a}) shared a client with {session_b} ({provider_b}/{model_b})"
            );
        }
    }

    std::env::remove_var("BLAZER_PROVIDERS_FILE");
}
