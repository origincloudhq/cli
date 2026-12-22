//! The consistency token outlives the process: what one `origin` command's
//! answer carried, the next one presents, from `consistency-token.json`
//! beside the session, as long as it is the same principal's.

mod common;

use common::{origin, recording, success, Recording};
use fake_server::{FakeServer, Received, Response};

const HEADER: &str = "origin-consistency-token";
const ZONES: &str = r#"{"zones":[]}"#;

/// A server answering every call with the zones and the token `v1.written`.
async fn api() -> Recording {
    recording(|_: &Received| Response::json(ZONES).with_header(HEADER, "v1.written")).await
}

/// The token each call presented.
fn presented(server: &Recording) -> Vec<Option<String>> {
    server
        .requests()
        .iter()
        .map(|r| r.header(HEADER).map(str::to_owned))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_next_command_presents_the_token_of_the_one_before() {
    let server = api().await;
    let file = server
        .home
        .path()
        .join("origincloud/consistency-token.json");

    success(&server.run("location", &["list-zones"]).await);
    success(&server.run("location", &["list-zones"]).await);
    // Another principal: here, another access token of the environment's.
    let env = [("ORIGINCLOUD_ACCESS_TOKEN", "someone-else")];
    success(&server.run_with("location", &["list-zones"], &env).await);
    success(&server.run_with("location", &["list-zones"], &env).await);
    // A file that can't be read is no token, never a failure.
    std::fs::write(&file, "{").unwrap();
    success(&server.run("location", &["list-zones"]).await);

    let token = Some("v1.written".to_owned());
    assert_eq!(presented(&server), [None, token.clone(), None, token, None]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_login_removes_the_token() {
    let sts = FakeServer::start(|_: Received| async {
        Response::json(
            r#"{"accessToken":"assumed","expireTime":"2099-01-01T00:00:00Z","serviceAccount":"//iam.origincloudapis.eu/organizations/o/serviceAccounts/s"}"#,
        )
    })
    .await;
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("origincloud/consistency-token.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, r#"{"principal":"p","token":"v1.a"}"#).unwrap();
    let identity = home.path().join("idp-token");
    std::fs::write(&identity, "identity-token").unwrap();
    let url = sts.url();

    let output = origin(
        home.path(),
        &[
            "id",
            "login",
            "--oidc-token-file",
            identity.to_str().unwrap(),
        ],
        &[("ORIGINCLOUD_STS_ENDPOINT", url.as_str())],
    )
    .await;

    success(&output);
    assert!(!file.exists());
}
