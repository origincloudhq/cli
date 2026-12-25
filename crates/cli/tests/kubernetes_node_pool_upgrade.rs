//! `origin kubernetes update-node-pool --kubernetes-version`: it needs
//! `--yes`, the version is named in the update mask and sent only when the
//! flag is given, and a paused upgrade prints the API's message.

mod common;

use common::{failure, recording, success};
use fake_server::{Received, Response};
use serde_json::{json, Value};

const OPERATION: &str = "projects/p/regions/r/operations/op-1";

fn update<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["update-node-pool", "--project", "p", "--region", "r"];
    args.extend(["--cluster", "c", "--node-pool", "n"]);
    args.extend(extra);
    args
}

#[tokio::test(flavor = "multi_thread")]
async fn the_version_is_sent_only_when_given() {
    let server =
        recording(|_: &Received| Response::json(json!({ "name": OPERATION }).to_string())).await;

    for extra in [
        vec!["--kubernetes-version", "1.32", "--yes"],
        vec!["--node-count", "3"],
    ] {
        let mut args = update(&extra);
        args.push("--no-wait");
        success(&server.run("kubernetes", &args).await);
    }

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let bodies: Vec<Value> = requests
        .iter()
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect();
    let [upgrade, other] = [&requests[0].query, &requests[1].query];
    assert!(upgrade.contains("kubernetesVersion"), "{upgrade}");
    assert_eq!(bodies[0]["kubernetesVersion"], "1.32");
    assert!(!other.contains("kubernetesVersion"), "{other}");
    assert!(
        bodies[1].get("kubernetesVersion").is_none(),
        "{}",
        bodies[1]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upgrade_without_yes_is_refused_before_any_request() {
    let server = recording(|_: &Received| Response::json("{}".to_owned())).await;

    let output = server
        .run("kubernetes", &update(&["--kubernetes-version", "1.32"]))
        .await;

    let said = failure(&output);
    assert!(said.contains("can't go back"), "{said}");
    assert!(said.contains("--yes"), "{said}");
    assert!(server.requests().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paused_upgrade_prints_the_apis_message() {
    const MESSAGE: &str = "the upgrade paused: node n-abc12 didn't drain within 15 minutes; \
                           it goes on by itself once the node's pods can be evicted";
    let server = recording(|r: &Received| {
        let mut operation = json!({ "name": OPERATION });
        if r.path.ends_with(":wait") {
            operation["done"] = json!(true);
            // `google.rpc.Code` 9 is `FAILED_PRECONDITION`.
            operation["error"] = json!({ "code": 9, "message": MESSAGE });
        }
        Response::json(operation.to_string())
    })
    .await;

    let output = server
        .run(
            "kubernetes",
            &update(&["--kubernetes-version", "1.32", "--yes"]),
        )
        .await;

    let said = failure(&output);
    assert!(said.contains(MESSAGE), "{said}");
    assert!(said.contains("FAILED_PRECONDITION"), "{said}");
}
