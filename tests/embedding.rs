//! Run a host application against the same scripted provider as the desktop CLI.

#[path = "../examples/mock_provider.rs"]
#[allow(dead_code)]
mod mock;

use mage_core::{Event, HostTool, Mage, Provider, WorkspaceTool};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

async fn provider() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(mock::serve(listener, Default::default()));
    url
}

#[tokio::test]
async fn configured_turn_streams_one_tool_free_image_request() {
    use mage_core::settings::{Agent, Defaults, Effort};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    tokio::spawn(mock::serve(listener, Some(tx)));
    let cwd = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&cwd).unwrap();
    std::fs::write(
        cwd.join("mage.toml"),
        format!(
            "[provider.testhost]\nkind='openai'\nauth='none'\nbase_url='http://{addr}/v1'\nresponses=true\nmodels=['mock']\n"
        ),
    )
    .unwrap();
    image::RgbImage::new(1, 1)
        .save(cwd.join("ref.png"))
        .unwrap();
    let defaults = Defaults {
        model: Some("testhost/mock".into()),
        agent: Agent::Plan,
        effort: Effort::High,
    };
    let mut streamed = String::new();
    let reply = mage_core::configured_turn(
        &cwd,
        &defaults,
        r#"steps: ["hello host"]"#,
        &["ref.png".into()],
        |delta| streamed.push_str(delta),
    )
    .await;
    std::fs::remove_dir_all(cwd).unwrap();
    assert_eq!(reply.unwrap(), "hello host");
    assert_eq!(streamed, "hello host");
    let body = rx.try_recv().unwrap().body;
    assert!(rx.try_recv().is_err());
    assert!(body["tools"].is_null() || body["tools"] == json!([]));
    assert_eq!(body["reasoning"]["effort"], "high");
    assert!(body.to_string().contains("Plan only"));
    assert!(body.to_string().contains("data:image/png;base64,"));
}

#[tokio::test]
async fn embedded_turns_are_isolated_and_restorable() {
    let mage = Mage::builder()
        .workspace(".")
        .base_url(provider().await)
        .model("mock")
        .build()
        .unwrap();
    let mut session = mage.new_session();
    let initial = session.snapshot().unwrap();
    let mut turn = session.send("say: hello host").unwrap();
    let mut text = String::new();
    let mut done = false;
    while let Some(event) = turn.recv().await {
        match event {
            Event::Text(delta) => text.push_str(&delta),
            Event::Done { interrupted } => done = !interrupted,
            Event::Error(message) => panic!("{message}"),
            _ => {}
        }
    }
    drop(turn);
    assert!(done);
    assert_eq!(text, "hello host");
    let snapshot = session.snapshot().unwrap();
    assert_ne!(initial, snapshot);
    assert_eq!(mage.new_session().snapshot().unwrap(), initial);
    let mut restored = mage.restore_session(&snapshot).unwrap();
    assert_eq!(restored.snapshot().unwrap(), snapshot);
    let mut turn = restored.send("say: do not save").unwrap();
    turn.cancel();
    while let Some(event) = turn.recv().await {
        if let Event::Done { interrupted } = event {
            assert!(interrupted);
        }
    }
    drop(turn);
    assert_eq!(restored.snapshot().unwrap(), snapshot);
}

#[tokio::test]
async fn anthropic_streams_to_a_second_session_in_parallel() {
    let url = provider().await;
    let chat = |provider, prompt: &'static str| {
        let url = url.clone();
        async move {
            let engine = Mage::builder()
                .workspace(".")
                .base_url(url)
                .provider(provider)
                .model("mock")
                .build()
                .unwrap();
            let mut session = engine.new_session();
            let mut turn = session.send(format!("say: {prompt}")).unwrap();
            let mut text = String::new();
            while let Some(event) = turn.recv().await {
                match event {
                    Event::Text(delta) => text.push_str(&delta),
                    Event::Error(message) => panic!("{message}"),
                    _ => {}
                }
            }
            assert_eq!(text, prompt);
        }
    };
    tokio::join!(
        chat(Provider::Anthropic, "first"),
        chat(Provider::OpenAiCompatible, "second")
    );
}

#[tokio::test]
async fn embedded_tools_require_registration_and_one_time_host_consent() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let tool = HostTool::new(
        "zoom",
        "Change zoom",
        json!({"type":"object"}),
        move |args| {
            count.fetch_add(1, Ordering::SeqCst);
            async move {
                assert_eq!(args["factor"], 2);
                Ok("zoomed".to_owned())
            }
        },
    );
    let mage = Mage::builder()
        .workspace(".")
        .base_url(provider().await)
        .model("mock")
        .register_tool(tool)
        .workspace_tool(WorkspaceTool::Read)
        .build()
        .unwrap();
    for (prompt, approval, success) in [
        (r#"call: zoom {"factor":2}"#, Some(true), true),
        (r#"call: zoom {"factor":2}"#, Some(false), false),
        (
            r#"call: read {"path":"Cargo.toml","limit":2}"#,
            Some(true),
            true,
        ),
        (r#"call: read {"path":"/etc/hosts"}"#, Some(true), false),
        (r#"call: list {"path":"."}"#, None, false),
        (r#"call: bash {"command":"echo blocked"}"#, None, false),
    ] {
        let mut session = mage.new_session();
        let mut turn = session.send(prompt).unwrap();
        let mut asked = false;
        let mut result = None;
        while let Some(event) = turn.recv().await {
            match event {
                Event::Approval(request) => {
                    assert!(!asked);
                    assert!(prompt.contains(request.tool()));
                    assert!(request.respond(approval.expect("unknown tool requested access")));
                    asked = true;
                }
                Event::ToolResult { is_error, .. } => result = Some(!is_error),
                Event::Error(message) => panic!("{prompt}: {message}"),
                _ => {}
            }
        }
        assert_eq!(asked, approval.is_some(), "{prompt}");
        assert_eq!(result, Some(success), "{prompt}");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
