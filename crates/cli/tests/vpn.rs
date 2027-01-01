//! `origin network` for VPN connections: the preshared key the API shows once
//! is printed once, with what that means, and never from a read; and
//! `render-vpn-connection-config` writes the far end's configuration without
//! a key.

mod common;

use common::{failure, recording, success, Recording};
use fake_server::{Received, Response};
use serde_json::{json, Value};

const KEY: &str = "q0lJYm9ndXNQcmVzaGFyZWRLZXlGb3JUZXN0cyEhISEhISE=";
const CONNECTION: &str = "projects/p/zones/z/vpnConnections/c";
const FLOATING_IP: &str = "//network.origincloudapis.eu/projects/p/zones/z/floatingIps/f";
const GATEWAY: &str = "//network.origincloudapis.eu/projects/p/zones/z/vpnGateways/gw";
const CUSTOMER_GATEWAY: &str =
    "//network.origincloudapis.eu/projects/p/regions/r/customerGateways/g";

fn connection(ty: &str, key: &str) -> Value {
    let mut connection = json!({
        "name": CONNECTION,
        "vpnGateway": GATEWAY,
        "customerGateway": CUSTOMER_GATEWAY,
        "floatingIp": FLOATING_IP,
        "type": ty,
        "remotePrefixes": ["198.51.100.0/24"],
        "tunnelState": "DOWN",
    });
    if ty == "IPSEC" {
        connection["ipsecProfile"] = json!("MODERN");
    } else {
        connection["wireguardPublicKey"] = json!("GATEWAYPUBLICKEY=");
        connection["wireguardEndpoint"] = json!("203.0.113.7:51820");
    }
    if !key.is_empty() {
        connection["preSharedKey"] = json!(key);
    }
    connection
}

/// A finished operation whose result is `connection`.
fn done(connection: Value) -> Response {
    let mut result = connection;
    result["@type"] = json!("type.googleapis.com/origincloud.network.v1beta1.VpnConnection");
    Response::json(
        json!({
            "name": "projects/p/zones/z/operations/op-1",
            "done": true,
            "response": result,
        })
        .to_string(),
    )
}

fn create<'a>() -> Vec<&'a str> {
    vec![
        "create-vpn-connection",
        "--project",
        "p",
        "--zone",
        "z",
        "--vpn-gateway",
        GATEWAY,
        "--customer-gateway",
        CUSTOMER_GATEWAY,
        "--floating-ip",
        FLOATING_IP,
        "--type",
        "IPSEC",
        "--remote-prefix",
        "198.51.100.0/24",
    ]
}

fn stderr(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The server's answer to the calls `render-vpn-connection-config` makes.
async fn network(connection: Value, customer_gateway: Value) -> Recording {
    recording(move |request: &Received| {
        let path = request.path.as_str();
        let answer = if path.ends_with("/vpnConnections/c") {
            connection.clone()
        } else if path.ends_with("/floatingIps/f") {
            json!({"name": "projects/p/zones/z/floatingIps/f", "address": "203.0.113.7"})
        } else if path.ends_with("/customerGateways/g") {
            customer_gateway.clone()
        } else if path.ends_with("/vpnGateways/gw") {
            json!({
                "name": "projects/p/zones/z/vpnGateways/gw",
                "vpc": "//network.origincloudapis.eu/projects/p/regions/r/vpcs/v",
            })
        } else if path.ends_with("/vpcs/v") {
            json!({"name": "projects/p/regions/r/vpcs/v", "ipv4CidrBlock": "10.0.0.0/16"})
        } else {
            return Response::json(json!({"error": {"code": 404, "message": path}}).to_string())
                .with_status(404);
        };
        Response::json(answer.to_string())
    })
    .await
}

fn config(device: &str) -> Vec<&str> {
    vec![
        "render-vpn-connection-config",
        "--project",
        "p",
        "--zone",
        "z",
        "--vpn-connection",
        "c",
        "--device",
        device,
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn create_prints_the_key_once_and_says_so() {
    let server = recording(|_: &Received| done(connection("IPSEC", KEY))).await;
    let output = server.run("network", &create()).await;

    // `--format json` carries it too.
    let printed = success(&output);
    assert_eq!(printed["preSharedKey"], KEY, "{printed}");
    let note = stderr(&output);
    for part in [
        "`preSharedKey`",
        "this once",
        "can't be read again",
        "rotate-vpn-connection-key",
    ] {
        assert!(note.contains(part), "{part}: {note}");
    }
    assert!(!note.contains(KEY), "the note repeats the key: {note}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_human_format_prints_the_key_too() {
    let server = recording(|_: &Received| done(connection("IPSEC", KEY))).await;
    let output = server
        .run_with(
            "network",
            &create(),
            &[("ORIGINCLOUD_OUTPUT_FORMAT", "table")],
        )
        .await;
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let out = String::from_utf8_lossy(&output.stdout);
    assert!(out.contains(KEY), "{out}");
    assert!(stderr(&output).contains("this once"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retry_with_no_key_says_why_instead() {
    // The API answers a repeat of the request, with the same request id,
    // without the key.
    let server = recording(|_: &Received| done(connection("IPSEC", ""))).await;
    let mut args = create();
    args.extend(["--request-id", "6f1c2b9a-8e4d-4f30-a2b4-5cd0e9f1a2b3"]);
    let output = server.run("network", &args).await;

    let printed = success(&output);
    assert!(printed.get("preSharedKey").is_none(), "{printed}");
    let note = stderr(&output);
    for part in [
        "isn't shown",
        "repeat of that request",
        "rotate-vpn-connection-key",
    ] {
        assert!(note.contains(part), "{part}: {note}");
    }
    assert!(!note.contains("this once"), "{note}");
}

#[tokio::test(flavor = "multi_thread")]
async fn rotate_key_prints_the_new_key_once_and_says_so() {
    let server = recording(|_: &Received| done(connection("IPSEC", KEY))).await;
    let args = [
        "rotate-vpn-connection-key",
        "--project",
        "p",
        "--zone",
        "z",
        "--vpn-connection",
        "c",
        "--yes",
    ];
    let output = server.run("network", &args).await;

    let printed = success(&output);
    assert_eq!(printed["preSharedKey"], KEY, "{printed}");
    let note = stderr(&output);
    for part in ["new preshared key", "this once", "stops working"] {
        assert!(note.contains(part), "{part}: {note}");
    }
    let requests = server.requests();
    assert!(
        requests[0]
            .path
            .ends_with(&format!("/{CONNECTION}:rotateKey")),
        "{}",
        requests[0].path
    );

    // A repeat of the rotation, whose answer has no key.
    let server = recording(|_: &Received| done(connection("IPSEC", ""))).await;
    let output = server.run("network", &args).await;
    let printed = success(&output);
    assert!(printed.get("preSharedKey").is_none(), "{printed}");
    assert!(
        stderr(&output).contains("isn't shown"),
        "{}",
        stderr(&output)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn get_and_list_show_the_tunnel_and_never_a_key() {
    let mut up = connection("IPSEC", "");
    up["tunnelState"] = json!("UP");
    up["lastHandshakeTime"] = json!("2026-12-01T10:00:00Z");
    let listed = json!({ "vpnConnections": [up.clone()] });
    let server = recording(move |request: &Received| {
        if request.path.ends_with("/vpnConnections") {
            Response::json(listed.to_string())
        } else {
            Response::json(up.to_string())
        }
    })
    .await;

    let output = server
        .run(
            "network",
            &[
                "get-vpn-connection",
                "--project",
                "p",
                "--zone",
                "z",
                "--vpn-connection",
                "c",
            ],
        )
        .await;
    let printed = success(&output);
    assert_eq!(printed["tunnelState"], "UP");
    assert_eq!(printed["lastHandshakeTime"], "2026-12-01T10:00:00Z");
    assert!(printed.get("preSharedKey").is_none(), "{printed}");
    assert!(!stderr(&output).contains("once"), "{}", stderr(&output));

    let table = server
        .run_with(
            "network",
            &[
                "get-vpn-connection",
                "--project",
                "p",
                "--zone",
                "z",
                "--vpn-connection",
                "c",
            ],
            &[("ORIGINCLOUD_OUTPUT_FORMAT", "table")],
        )
        .await;
    let out = String::from_utf8_lossy(&table.stdout);
    assert!(out.contains("UP"), "{out}");
    assert!(out.contains("2026-12-01"), "{out}");
    assert!(!out.contains("reSharedKey"), "{out}");

    let output = server
        .run(
            "network",
            &["list-vpn-connections", "--project", "p", "--zone", "z"],
        )
        .await;
    let printed = success(&output);
    assert_eq!(
        printed["vpnConnections"][0]["tunnelState"], "UP",
        "{printed}"
    );
    assert!(printed["vpnConnections"][0].get("preSharedKey").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn config_for_ipsec_has_the_profile_and_a_placeholder() {
    let mut ipsec = connection("IPSEC", "");
    ipsec["ipsecProfile"] = json!("COMPATIBLE");
    let server = network(
        ipsec,
        json!({"name": "projects/p/regions/r/customerGateways/g", "ipAddress": "192.0.2.10"}),
    )
    .await;
    let output = server.run("network", &config("generic-ipsec")).await;
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let out = String::from_utf8_lossy(&output.stdout);
    for part in [
        "IKEv2",
        "Preshared key:            <PRESHARED_KEY>",
        "Your device's address:    192.0.2.10",
        "Gateway address:          203.0.113.7",
        "IKE proposal:             aes256-sha256-modp2048",
        "198.51.100.0/24",
        "10.0.0.0/16",
    ] {
        assert!(out.contains(part), "{part}: {out}");
    }
    assert!(!out.contains(KEY));
}

#[tokio::test(flavor = "multi_thread")]
async fn config_for_wireguard_is_a_wg_quick_file() {
    let server = network(
        connection("WIREGUARD", ""),
        json!({
            "name": "projects/p/regions/r/customerGateways/g",
            "wireguardPublicKey": "DEVICEPUBLICKEY=",
            "wireguardPort": 51821,
        }),
    )
    .await;
    let output = server.run("network", &config("wireguard")).await;
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let out = String::from_utf8_lossy(&output.stdout);
    assert!(
        out.contains(
            "[Interface]\nPrivateKey = <WIREGUARD_PRIVATE_KEY>\nListenPort = 51821\nMTU = 1400\n\n[Peer]\n"
        ),
        "{out}"
    );
    for part in [
        "[Peer]",
        "PublicKey = GATEWAYPUBLICKEY=",
        "PresharedKey = <PRESHARED_KEY>",
        "Endpoint = 203.0.113.7:51820",
        "AllowedIPs = 10.0.0.0/16\nPersistentKeepalive = 25",
    ] {
        assert!(out.contains(part), "{part}: {out}");
    }

    // Whatever the format, it is the file.
    let table = server
        .run_with(
            "network",
            &config("wireguard"),
            &[("ORIGINCLOUD_OUTPUT_FORMAT", "table")],
        )
        .await;
    assert_eq!(table.stdout, output.stdout);

    // A device without a port of its own gets both settings too.
    let server = network(
        connection("WIREGUARD", ""),
        json!({
            "name": "projects/p/regions/r/customerGateways/g",
            "wireguardPublicKey": "DEVICEPUBLICKEY=",
        }),
    )
    .await;
    let output = server.run("network", &config("wireguard")).await;
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let out = String::from_utf8_lossy(&output.stdout);
    assert!(!out.contains("ListenPort"), "{out}");
    assert!(
        out.contains("PrivateKey = <WIREGUARD_PRIVATE_KEY>\nMTU = 1400\n\n[Peer]\n"),
        "{out}"
    );
    assert!(out.contains("\nPersistentKeepalive = 25\n"), "{out}");
}

#[tokio::test(flavor = "multi_thread")]
async fn config_for_the_wrong_device_is_refused_before_anything_else_is_read() {
    let server = network(connection("IPSEC", ""), json!({"ipAddress": "192.0.2.10"})).await;
    let output = server.run("network", &config("wireguard")).await;
    let why = failure(&output);
    assert!(
        why.contains("--device wireguard doesn't match")
            && why.contains("whose type is IPSEC")
            && why.contains("use --device generic-ipsec"),
        "{why}"
    );
    assert_eq!(server.requests().len(), 1, "only the connection is read");
}
