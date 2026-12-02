//! `--shutdown-behavior` of the instance and launch-template commands: the
//! flag, its two values, and what each command sends for it.

mod common;

use common::{recording, success};
use fake_server::Response;
use serde_json::Value;

const OPERATION: &str = r#"{"name":"projects/p/zones/z/operations/op-1"}"#;
const TYPE: &str = "//compute.origincloudapis.eu/instanceTypes/gp1.core.2";
const FAMILY: &str = "//compute.origincloudapis.eu/imageFamilies/debian-12";
const KEY_PAIR: &str = "//compute.origincloudapis.eu/projects/p/keyPairs/k";

fn sent(request: &fake_server::Received) -> Value {
    serde_json::from_slice(&request.body).unwrap()
}

/// `update-instance` takes `--shutdown-behavior`, and `launch-instance` and
/// `create-launch-template` the `shutdown_behavior` key of their recipe,
/// with `STOP` or `TERMINATE`; each sends the enum's name (an update also
/// in its mask), and another value is refused before any request.
#[tokio::test(flavor = "multi_thread")]
async fn instance_commands_take_the_two_values() {
    let server = recording(|_| Response::json(OPERATION)).await;
    for value in ["STOP", "TERMINATE"] {
        let data = format!("instance_type={TYPE},image_family={FAMILY},key_pair={KEY_PAIR},shutdown_behavior={value}");
        let args = [
            "launch-instance",
            "--project",
            "p",
            "--zone",
            "z",
            "--no-wait",
            "--launch-template-data",
            &data,
        ];
        success(&server.run("compute", &args).await);
        let body = sent(server.requests().last().unwrap());
        assert_eq!(
            body["launchTemplateData"]["shutdownBehavior"], value,
            "{body}"
        );

        success(
            &server
                .run(
                    "compute",
                    &[
                        "update-instance",
                        "--project",
                        "p",
                        "--zone",
                        "z",
                        "--instance",
                        "i-1",
                        "--shutdown-behavior",
                        value,
                        "--no-wait",
                    ],
                )
                .await,
        );
        let requests = server.requests();
        let update = requests.last().unwrap();
        assert_eq!(update.method, "PATCH", "{value}");
        let body = sent(update);
        assert_eq!(body["shutdownBehavior"], value, "{body}");
        assert!(
            update.query.contains("updateMask=shutdownBehavior"),
            "{}",
            update.query
        );
    }

    // The key of a recipe takes the same two values.
    for value in ["STOP", "TERMINATE"] {
        let data = format!("instance_type={TYPE},image_family={FAMILY},key_pair={KEY_PAIR},shutdown_behavior={value}");
        success(
            &server
                .run(
                    "compute",
                    &[
                        "create-launch-template",
                        "--project",
                        "p",
                        "--launch-template-data",
                        &data,
                    ],
                )
                .await,
        );
        let body = sent(server.requests().last().unwrap());
        assert_eq!(
            body["launchTemplateData"]["shutdownBehavior"], value,
            "{body}"
        );
    }

    let before = server.requests().len();
    let refused = server
        .run(
            "compute",
            &[
                "update-instance",
                "--project",
                "p",
                "--zone",
                "z",
                "--instance",
                "i-1",
                "--shutdown-behavior",
                "RESTART",
            ],
        )
        .await;
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    let data = format!(
        "instance_type={TYPE},image_family={FAMILY},key_pair={KEY_PAIR},shutdown_behavior=RESTART"
    );
    let refused = server
        .run(
            "compute",
            &[
                "create-launch-template",
                "--project",
                "p",
                "--launch-template-data",
                &data,
            ],
        )
        .await;
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert_eq!(
        server.requests().len(),
        before,
        "a refused value sent a request"
    );
}
