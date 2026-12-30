//! The production wiring, without the test setters: `PTQ_URL` read when the state is built, and
//! `license.json` looked up on every call in `PTQ_HOME`, then `~/.ptq`, then `~/.trading-os`
//! (`HOME`). One test in its own file (its own process), so setting the environment can't race.

mod support;

use qt_engine::ptq;
use serde_json::json;
use support::Reply;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ptq_url_and_licence_folders_come_from_the_environment() {
    let fake = support::fake(|_| Reply::json(200, r#"{"version":"env"}"#)).await;
    let (ptq_home, home, scratch) = (support::Temp::new("env-ptqhome"), support::Temp::new("env-home"), support::Temp::new("env-data"));
    std::env::set_var("PTQ_URL", format!("{}/", fake.url()));
    std::env::set_var("PTQ_HOME", &ptq_home.0);
    std::env::set_var("HOME", &home.0);
    let st = qt_engine::state(qt_engine::Config::isolated(support::reference(), &scratch.0)).await.unwrap();
    assert_eq!(st.ptq.url(), fake.url(), "PTQ_URL, trailing slash dropped: the fake, never a real PTQ");

    let lic = |lease: &str| qt_engine::jsjson::stringify(&json!({ "lease": lease }));
    for d in [home.0.join(".ptq"), home.0.join(".trading-os")] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(ptq_home.0.join("license.json"), lic("from-ptq-home")).unwrap();
    std::fs::write(home.0.join(".ptq/license.json"), lic("from-dot-ptq")).unwrap();
    std::fs::write(home.0.join(".trading-os/license.json"), lic("from-trading-os")).unwrap();

    let auth = |n: usize| fake.requests()[n].header("authorization").map(str::to_string);
    assert_eq!(ptq::status(&st).await.unwrap()["version"], "env");
    assert_eq!(auth(0).as_deref(), Some("Bearer from-ptq-home"));
    std::fs::remove_file(ptq_home.0.join("license.json")).unwrap();
    ptq::status(&st).await.unwrap();
    assert_eq!(auth(1).as_deref(), Some("Bearer from-dot-ptq"));
    std::fs::remove_file(home.0.join(".ptq/license.json")).unwrap();
    ptq::status(&st).await.unwrap();
    assert_eq!(auth(2).as_deref(), Some("Bearer from-trading-os"));
    std::fs::remove_file(home.0.join(".trading-os/license.json")).unwrap();
    ptq::status(&st).await.unwrap();
    assert_eq!(auth(3), None);
    // An empty PTQ_HOME is skipped, as `filter(Boolean)` skips it.
    std::env::set_var("PTQ_HOME", "");
    std::fs::write(home.0.join(".ptq/license.json"), lic("after-empty-home")).unwrap();
    ptq::status(&st).await.unwrap();
    assert_eq!(auth(4).as_deref(), Some("Bearer after-empty-home"));
}
