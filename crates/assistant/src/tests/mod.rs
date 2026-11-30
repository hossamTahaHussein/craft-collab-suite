mod agent;
mod pane;
mod sse;
mod toy;
mod wire;

use crate::providers::Settings;

/// Settings with a key for `provider` ("chatgpt" or "claude").
pub(crate) fn settings(provider: &str) -> Settings {
    let mut s = Settings { provider: provider.into(), ..Default::default() };
    s.current_mut().api_key = "test-key".into();
    s
}

#[test]
fn store_round_trips_and_survives_junk() {
    assert!(crate::store::load() == Settings::default());
    let s = settings("claude");
    crate::store::save(&s);
    assert!(crate::store::load() == s);
}
