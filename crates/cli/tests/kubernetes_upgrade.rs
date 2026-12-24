//! `origin kubernetes update-cluster --kubernetes-version`: the version is
//! needs `--yes`, the version is named in the update mask and sent only when
//! the flag is given, and a refused upgrade prints the API's message.

mod common;

use common::{failure, recording, success};
use fake_server::{Received, Response};
use serde_json::{json, Value};

const CLUSTER: &str = "projects/p/regions/r/clusters/c";

fn update<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["update-cluster", "--project", "p", "--region", "r"];
    args.extend(["--cluster", "c"]);
    args.extend(extra);
    args
}

#[tokio::test(flavor = "multi_thread")]
async fn the_version_is_sent_only_when_given() {
    let server = recording(|_: &Received| {
        Response::json(json!({ "name": CLUSTER, "state": "UPDATING" }).to_string())
    })
    .await;

    for extra in [
        vec!["--kubernetes-version", "1.32", "--yes"],
        vec!["--endpoint-allow-list", "203.0.113.0/24"],
    ] {
        let printed = success(&server.run("kubernetes", &update(&extra)).await);
        assert_eq!(printed["state"], "UPDATING", "{extra:?}");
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
async fn a_refused_upgrade_prints_the_apis_message() {
    const MESSAGE: &str = "node pool workers runs 1.30, too far behind for 1.32";
    let server = recording(|_: &Received| {
        let refused = json!({ "error": {
            "code": 409,
            "status": "FAILED_PRECONDITION",
            "message": MESSAGE,
            "details": [{
                "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                "reason": "CONFLICT",
                "domain": "origincloudapis.eu",
            }],
        }});
        Response::json(refused.to_string()).with_status(409)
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
    assert!(said.contains("CONFLICT"), "{said}");
}
