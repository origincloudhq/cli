//! The configuration block (`--image-config-file`, `--image-config`) and a
//! family's configuration schemas, against a local server that records every
//! request.

mod common;

use common::{failure, recording, success, Recording};
use fake_server::{Received, Response};
use serde_json::{json, Value};

const TYPE: &str = "//compute.origincloudapis.eu/instanceTypes/gp1.core.2";
const FAMILY: &str = "//compute.origincloudapis.eu/imageFamilies/container";
const INTERFACE: &str = "//network.origincloudapis.eu/projects/p/zones/z/networkInterfaces/nic-1";
const OPERATION: &str = r#"{"name":"projects/p/zones/z/operations/op-1"}"#;
const TEMPLATE: &str = "//compute.origincloudapis.eu/projects/p/launchTemplates/web";

/// What `args` print in the default format.
async fn table(server: &Recording, args: &[&str]) -> String {
    let output = server.run_without_format("compute", args).await;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// A file in the test's temporary directory holding `content`.
fn file(name: &str, content: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&path, content).unwrap();
    path.to_str().unwrap().to_owned()
}

fn sent(request: &Received) -> Value {
    serde_json::from_slice(&request.body).unwrap()
}

/// The four commands, each with the arguments it needs, and where its
/// request holds the block.
fn commands() -> [(Vec<String>, &'static str); 4] {
    let recipe = format!("instance_type={TYPE},image_family={FAMILY}");
    let owned = |args: &[&str]| args.iter().map(|a| (*a).to_owned()).collect();
    [
        (
            owned(&[
                "launch-instance",
                "--project",
                "p",
                "--zone",
                "z",
                "--instance-type",
                TYPE,
                "--image-family",
                FAMILY,
                "--no-wait",
            ]),
            "/launchTemplateData/imageConfig",
        ),
        (
            owned(&[
                "create-instance",
                "--project",
                "p",
                "--zone",
                "z",
                "--instance-type",
                TYPE,
                "--image-family",
                FAMILY,
                "--network-interface",
                INTERFACE,
                "--no-wait",
            ]),
            "/imageConfig",
        ),
        (
            owned(&[
                "create-launch-template",
                "--project",
                "p",
                "--launch-template-data",
                &recipe,
            ]),
            "/launchTemplateData/imageConfig",
        ),
        (
            owned(&[
                "create-launch-template-version",
                "--launch-template",
                TEMPLATE,
                "--launch-template-data",
                &recipe,
            ]),
            "/launchTemplateData/imageConfig",
        ),
    ]
}

/// The file, YAML or JSON, with the settings over it, is sent as it is:
/// empty values, `null`s and nesting included, beside the shortcut flags.
#[tokio::test(flavor = "multi_thread")]
async fn the_block_is_the_file_with_the_settings_over_it() {
    let yaml = file(
        "block.yaml",
        "image: nginx\nargs: []\nenv:\n  EMPTY: ''\n  NONE: null\n  LEVEL: info\nport: 80\n",
    );
    let json_file = file(
        "block.json",
        r#"{"image":"nginx","args":[],"env":{"EMPTY":"","NONE":null,"LEVEL":"info"},"port":80}"#,
    );
    let expected = json!({
        "image": "nginx",
        "args": [],
        "env": {"EMPTY": "", "NONE": null, "LEVEL": "debug"},
        "port": 8080,
        "label": "8080",
        "nested": {"on": true, "text": "a=b c"},
    });
    for path in [yaml, json_file] {
        for (command, at) in commands() {
            let server = recording(|_| Response::json(OPERATION)).await;
            let mut args: Vec<&str> = command.iter().map(String::as_str).collect();
            args.extend([
                "--image-config-file",
                &path,
                "--image-config",
                "env.LEVEL=debug",
                "--image-config",
                "port=8080",
                "--image-config",
                r#"label="8080""#,
                "--image-config",
                "nested.on=true",
                "--image-config",
                "nested.text=a=b c",
            ]);
            server.run("compute", &args).await;
            let requests = server.requests();
            assert_eq!(requests.len(), 1, "{args:?}");
            let body = sent(&requests[0]);
            let block = body.pointer(at).unwrap_or_else(|| panic!("{body}"));
            // The API's numbers are doubles, however they are written.
            assert_eq!(block["port"].as_f64(), Some(8080.0), "{body}");
            let mut block = block.clone();
            block["port"] = json!(8080);
            assert_eq!(block, expected, "{args:?}");
        }
    }
}

/// A malformed file, or a path through something that isn't an object, is
/// refused by every command before anything is sent, naming the flag.
#[tokio::test(flavor = "multi_thread")]
async fn a_bad_block_is_refused_before_anything_is_sent() {
    let broken = file("broken.yaml", "a: [1\n");
    let list = file("list.yaml", "- a\n");
    let empty = file("empty.yaml", "");
    let twice = file("twice.json", r#"{"a":{"b":1,"b":2}}"#);
    let twice_yaml = file("twice.yaml", "a: 1\na: 2\n");
    let scalar = file("scalar.yaml", "a: text\n");
    let cases: [(Vec<&str>, &str); 9] = [
        (vec!["--image-config-file", &broken], "--image-config-file"),
        (vec!["--image-config-file", &list], "holds no object"),
        (vec!["--image-config-file", &empty], "holds no object"),
        (vec!["--image-config-file", &twice], "a.b is given twice"),
        (vec!["--image-config-file", &twice_yaml], "given twice"),
        (
            vec!["--image-config-file", "no-such-file"],
            "--image-config-file",
        ),
        (
            vec!["--image-config-file", &scalar, "--image-config", "a.b=1"],
            "--image-config a.b=1: a isn't an object",
        ),
        (vec!["--image-config", "a"], "isn't KEY.PATH=VALUE"),
        (vec!["--image-config", "a..b=1"], "empty key"),
    ];
    let server = recording(|_| Response::json(OPERATION)).await;
    for (command, _) in commands() {
        for (flags, why) in &cases {
            let mut args: Vec<&str> = command.iter().map(String::as_str).collect();
            args.extend(flags);
            let description = failure(&server.run("compute", &args).await);
            assert!(description.contains(why), "{args:?}: {description}");
            assert!(description.contains("--image-config"), "{description}");
        }
    }
    assert_eq!(server.requests().len(), 0);
}

/// The block given in the recipe as well is refused, and a recipe's own
/// block survives the shortcut flags as it is.
#[tokio::test(flavor = "multi_thread")]
async fn the_recipe_s_block_is_given_one_way() {
    let server = recording(|_| Response::json(OPERATION)).await;
    let recipe = r#"{"imageConfig":{"args":[],"name":""}}"#;
    let base = [
        "launch-instance",
        "--project",
        "p",
        "--zone",
        "z",
        "--instance-type",
        TYPE,
        "--launch-template-data-json",
        recipe,
        "--no-wait",
    ];
    let mut args = base.to_vec();
    args.extend(["--image-config", "a=1"]);
    let description = failure(&server.run("compute", &args).await);
    assert!(
        description.contains("give the block one way"),
        "{description}"
    );
    assert_eq!(server.requests().len(), 0);

    server.run("compute", &base).await;
    let requests = server.requests();
    assert_eq!(
        sent(&requests[0])["launchTemplateData"]["imageConfig"],
        json!({"args": [], "name": ""})
    );
}

/// The human formats show a family's fields and launch rules, and an
/// instance's block as it is; `json` also has the `jsonSchema`.
#[tokio::test(flavor = "multi_thread")]
async fn a_family_s_schema_and_an_instance_s_block_are_shown() {
    let family = json!({
        "name": "imageFamilies/container",
        "configSchemas": [{
            "version": 1,
            "launchRules": {"imageConfig": "REQUIRED", "userData": "REFUSED"},
            "fields": [
                {"name": "image", "required": true, "description": "What to run.",
                 "type": {"stringType": {"format": "OCI_REFERENCE"}}},
                {"name": "tty", "type": {"booleanType": {}}, "defaultValue": false},
                {"name": "mounts", "type": {"listType": {"uniqueField": "path", "element":
                    {"objectType": {"fields": [{"name": "path", "required": true,
                        "type": {"stringType": {}}}],
                        "exclusiveGroups": [{"name": "source", "fields": ["a", "b"]}]}}}}},
            ],
            "jsonSchema": {"title": "marker"},
        }],
    })
    .to_string();
    let server = recording(move |_| Response::json(&family)).await;
    let args = [
        "get-image-family",
        "--image-family",
        "//compute.origincloudapis.eu/imageFamilies/container",
    ];
    let shown = table(&server, &args).await;
    for line in [
        "userData     REFUSED",
        "image  string (OCI_REFERENCE), required",
        "What to run.",
        "tty  boolean, default false",
        "mounts  list of (object), unique by path",
        "path  string, required",
        "exactly one of source: a, b",
    ] {
        assert!(shown.contains(line), "{line}: {shown}");
    }
    assert!(!shown.contains("marker"), "{shown}");
    let json = success(&server.run("compute", &args).await);
    assert_eq!(json["configSchemas"][0]["jsonSchema"]["title"], "marker");

    let instance = r#"{"name":"projects/p/zones/z/instances/i-1",
        "imageConfig":{"args":[],"name":"web","port":80,"ratio":0.5,"since":"2026-01-01T00:00:00Z"},
        "imageConfigSchemaVersion":1}"#;
    let server = recording(move |_| Response::json(instance)).await;
    let args = [
        "get-instance",
        "--project",
        "p",
        "--zone",
        "z",
        "--instance",
        "i-1",
    ];
    let shown = table(&server, &args).await;
    for line in [
        "imageConfigSchemaVersion  1",
        "imageConfig\n  args: []\n  name: web\n  port: 80\n  ratio: 0.5\n  since: 2026-01-01T00:00:00Z\n",
    ] {
        assert!(shown.contains(line), "{line}: {shown}");
    }
    let json = success(&server.run("compute", &args).await);
    assert_eq!(json["imageConfig"]["port"].to_string(), "80", "{json}");
}
