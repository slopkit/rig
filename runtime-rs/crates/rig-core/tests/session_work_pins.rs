//! Characterization pins for the `SessionWork` wire JSON: prompt and context
//! omit when absent, and an unknown key inside the object is ignored. They
//! live beside the shared declaration in `rig_core::session_wire`.

use rig_core::session_wire::SessionWork;
use serde_json::json;

#[test]
fn session_work_serializes_prompt_and_context_with_todays_omissions() {
    assert_eq!(
        serde_json::to_value(SessionWork::default()).unwrap(),
        json!({})
    );
    assert_eq!(
        serde_json::to_value(SessionWork {
            prompt: Some("hi".into()),
            context: None,
            author: None,
        })
        .unwrap(),
        json!({"prompt": "hi"})
    );
    assert_eq!(
        serde_json::to_value(SessionWork {
            prompt: None,
            context: Some(json!({"a": 1})),
            author: None,
        })
        .unwrap(),
        json!({"context": {"a": 1}})
    );
    assert_eq!(
        serde_json::to_value(SessionWork {
            prompt: Some("hi".into()),
            context: Some(json!({"a": 1})),
            author: None,
        })
        .unwrap(),
        json!({"prompt": "hi", "context": {"a": 1}})
    );
}

#[test]
fn session_work_ignores_an_unknown_key_inside_the_object() {
    let work: SessionWork = serde_json::from_value(json!({
        "prompt": "hi",
        "context": {"a": 1},
        "futureField": true,
    }))
    .unwrap();
    assert_eq!(work.prompt.as_deref(), Some("hi"));
    assert_eq!(work.context, Some(json!({"a": 1})));
}
