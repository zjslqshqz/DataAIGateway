//! BE-14 regression: a plaintext (`inline`) credential must never appear in
//! `Debug` output or in resolver error messages (spec §BE-14: "日志中不出现明文
//! 凭证").

use platform_datasource::{parse_credential_ref, CredentialRef, CredentialResolver, EnvResolver};

const PLAINTEXT: &str = "s3cr3t-plaintext-value";

#[test]
fn inline_value_is_redacted_in_debug() {
    let reference = CredentialRef::Inline {
        value: PLAINTEXT.into(),
    };
    let rendered = format!("{reference:?}");
    assert!(
        !rendered.contains(PLAINTEXT),
        "Debug leaked the inline secret: {rendered}"
    );
    assert!(rendered.contains("redacted"));
}

#[test]
fn inline_value_is_redacted_when_nested() {
    // `other` references are formatted with `{other:?}` in resolver errors.
    let reference = CredentialRef::Inline {
        value: PLAINTEXT.into(),
    };
    let message = format!("cannot resolve {reference:?}");
    assert!(!message.contains(PLAINTEXT));
}

#[tokio::test]
async fn env_resolver_error_does_not_leak_inline_value() {
    let err = EnvResolver
        .resolve(&CredentialRef::Inline {
            value: PLAINTEXT.into(),
        })
        .await
        .unwrap_err();
    assert!(!err.to_string().contains(PLAINTEXT));
}

#[test]
fn inline_reference_still_round_trips_through_json() {
    let value = serde_json::json!({ "type": "inline", "value": PLAINTEXT });
    assert_eq!(
        parse_credential_ref(&value).unwrap(),
        CredentialRef::Inline {
            value: PLAINTEXT.into()
        }
    );
}
