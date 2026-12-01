use super::{public_settings, update_settings};
use serde_json::json;

#[test]
fn legacy_redirect_grants_do_not_affect_settings_or_get_rewritten() {
    for legacy in [
        json!("malformed"),
        json!([{"mirror":"http://old.test","destination":"http://files.test"}]),
    ] {
        let mut doc = json!({"repo_use":"team", "httpRedirectGrants":legacy});
        assert_eq!(
            public_settings(&doc).unwrap(),
            json!({"config":{"repo_use":"team"}})
        );
        update_settings(&mut doc, &[("silentMode".into(), "true".into())]).unwrap();
        assert_eq!(doc["httpRedirectGrants"], legacy);
    }
}
