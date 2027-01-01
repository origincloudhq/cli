//! `origin network render-vpn-connection-config`: the far end's side of a
//! VPN connection, written from what the API can read.
//!
//! No method of the API stands behind it (`commands.toml`'s
//! `extra_command`): it reads the connection, its floating IP, its customer
//! gateway and the VPC its gateway serves, and renders what the device at the
//! far end is set up with. What the API never shows again, the preshared key,
//! and what it never knew, the device's own WireGuard private key, are
//! placeholders.

use anyhow::bail;
use clap::ValueEnum;
use origincloud_network::v1beta1::{
    vpn_connection::{IpsecProfile, Type},
    CustomerGateway, CustomerGatewayClient, FloatingIpClient, GetCustomerGatewayRequest,
    GetFloatingIpRequest, GetVpcRequest, GetVpnConnectionRequest, GetVpnGatewayRequest, VpcClient,
    VpnConnection, VpnConnectionClient, VpnGatewayClient,
};
use serde_json::json;

use crate::output::{SerializableOutput, SerializationError};
use crate::sdk::runtime::{api_error, Context};

/// Stands for the connection's preshared key, which the API shows once, when
/// the connection is created or its key rotated.
pub const PRESHARED_KEY: &str = "<PRESHARED_KEY>";
/// Stands for the private key of the far end's WireGuard, which never leaves
/// the device.
pub const WIREGUARD_PRIVATE_KEY: &str = "<WIREGUARD_PRIVATE_KEY>";

/// The kinds of device configuration the command writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Device {
    /// The parameters of an IKEv2 tunnel, for any IPsec device.
    #[value(name = "generic-ipsec")]
    GenericIpsec,
    /// A `wg-quick` file.
    #[value(name = "wireguard")]
    Wireguard,
}

impl Device {
    fn name(self) -> &'static str {
        match self {
            Device::GenericIpsec => "generic-ipsec",
            Device::Wireguard => "wireguard",
        }
    }

    /// The connection type the device is configured for.
    fn connection_type(self) -> Type {
        match self {
            Device::GenericIpsec => Type::Ipsec,
            Device::Wireguard => Type::Wireguard,
        }
    }
}

/// The flags of `render-vpn-connection-config`.
#[derive(clap::Args, Debug)]
pub struct RenderVpnConnectionConfigArgs {
    /// The project, such as `my-project-123`. Its id, or its full name, `//resourcemanager.origincloudapis.eu/projects/{project}`, or its relative name, `projects/{project}`. `ORIGINCLOUD_PROJECT`, else the profile's `default-project`, when not given.
    #[arg(long = "project", value_name = "PROJECT")]
    pub project: Option<String>,
    /// The zone, such as `eu-central1-az1`. `ORIGINCLOUD_ZONE`, else the profile's `default-zone`, when not given.
    #[arg(long = "zone", value_name = "ZONE")]
    pub zone: Option<String>,
    /// The VPN connection to write the far end's configuration of.
    ///
    /// Its id, completed with `--project` and `--zone`, or its full name, `//network.origincloudapis.eu/projects/{project}/zones/{zone}/vpnConnections/{vpn_connection}`, or its relative name, `projects/{project}/zones/{zone}/vpnConnections/{vpn_connection}`.
    #[arg(long = "vpn-connection", value_name = "VPN_CONNECTION")]
    pub vpn_connection: String,
    /// The kind of device to configure, which must match the connection's `type`: `generic-ipsec` for `IPSEC`, `wireguard` for `WIREGUARD`.
    #[arg(long = "device", value_name = "DEVICE")]
    pub device: Device,
}

/// What the configuration is made of, as the API has it.
pub struct Inputs {
    pub connection: VpnConnection,
    /// The address of the connection's floating IP.
    pub address: String,
    pub customer_gateway: CustomerGateway,
    /// The IPv4 range of the VPC the connection's gateway serves.
    pub vpc_range: String,
}

pub async fn run(
    ctx: &Context<'_>,
    args: RenderVpnConnectionConfigArgs,
) -> anyhow::Result<Box<dyn SerializableOutput>> {
    let mut names = ctx.names(&[
        ("project", args.project.as_deref()),
        ("zone", args.zone.as_deref()),
    ]);
    names.learn_part("projects/{project}", &["resourcemanager"], "project")?;
    let pattern = ["projects/{project}/zones/{zone}/vpnConnections/{vpn_connection}"];
    names.learn(
        &pattern,
        &["network"],
        "vpn-connection",
        Some(&args.vpn_connection),
    )?;
    let name = names.target(
        &pattern,
        &["network"],
        "vpn-connection",
        &args.vpn_connection,
    )?;

    let client = ctx.client()?;
    let sdk = client.sdk();
    let connection = VpnConnectionClient::new(sdk)
        .get_vpn_connection(GetVpnConnectionRequest { name })
        .await
        .map_err(api_error)?;
    // Refused before anything else is read: there is nothing to render.
    check_device(&connection, args.device)?;

    let floating_ip = FloatingIpClient::new(sdk)
        .get_floating_ip(GetFloatingIpRequest {
            name: relative(&connection.floating_ip).to_owned(),
        })
        .await
        .map_err(api_error)?;
    let customer_gateway = CustomerGatewayClient::new(sdk)
        .get_customer_gateway(GetCustomerGatewayRequest {
            name: relative(&connection.customer_gateway).to_owned(),
        })
        .await
        .map_err(api_error)?;
    let gateway = VpnGatewayClient::new(sdk)
        .get_vpn_gateway(GetVpnGatewayRequest {
            name: relative(&connection.vpn_gateway).to_owned(),
        })
        .await
        .map_err(api_error)?;
    let vpc = VpcClient::new(sdk)
        .get_vpc(GetVpcRequest {
            name: relative(&gateway.vpc).to_owned(),
        })
        .await
        .map_err(api_error)?;

    let text = render(
        &Inputs {
            connection,
            address: floating_ip.address,
            customer_gateway,
            vpc_range: vpc.ipv4_cidr_block,
        },
        args.device,
    )?;
    Ok(Box::new(Config {
        device: args.device,
        text,
    }))
}

/// The relative name of a resource given by its full name,
/// `//network.origincloudapis.eu/projects/p/...`.
fn relative(name: &str) -> &str {
    name.strip_prefix("//")
        .and_then(|rest| rest.split_once('/'))
        .map_or(name, |(_, relative)| relative)
}

/// Refuses a device that isn't the connection's type.
fn check_device(connection: &VpnConnection, device: Device) -> anyhow::Result<()> {
    let ty = Type::try_from(connection.r#type).unwrap_or(Type::Unspecified);
    if ty == device.connection_type() {
        return Ok(());
    }
    match ty {
        Type::Ipsec | Type::Wireguard => {
            let (have, instead) = if ty == Type::Ipsec {
                ("IPSEC", Device::GenericIpsec)
            } else {
                ("WIREGUARD", Device::Wireguard)
            };
            bail!(
                "--device {} doesn't match {}, whose type is {have}: use --device {}",
                device.name(),
                connection.name,
                instead.name()
            )
        }
        Type::Unspecified => bail!(
            "--device {} doesn't match {}, whose type isn't set",
            device.name(),
            connection.name
        ),
    }
}

/// The far end's configuration for `device`. The connection must be of the
/// device's type.
pub fn render(inputs: &Inputs, device: Device) -> anyhow::Result<String> {
    check_device(&inputs.connection, device)?;
    match device {
        Device::GenericIpsec => ipsec(inputs),
        Device::Wireguard => wireguard(inputs),
    }
}

/// The algorithms of an IPsec profile: IKE, then ESP.
fn proposals(profile: i32) -> (&'static str, &'static str) {
    match IpsecProfile::try_from(profile).unwrap_or(IpsecProfile::Unspecified) {
        IpsecProfile::Compatible => ("aes256-sha256-modp2048", "aes256-sha256-modp2048"),
        // Not set is the modern profile, as the API has it.
        IpsecProfile::Modern | IpsecProfile::Unspecified => {
            ("aes256gcm16-prfsha384-ecp384", "aes256gcm16-ecp384")
        }
    }
}

fn ipsec(inputs: &Inputs) -> anyhow::Result<String> {
    let connection = &inputs.connection;
    let gateway = &inputs.customer_gateway;
    if gateway.ip_address.is_empty() {
        bail!(
            "{} has no IP address, which an IPsec tunnel needs to name your device",
            gateway.name
        );
    }
    let (ike, esp) = proposals(connection.ipsec_profile);
    let profile = match IpsecProfile::try_from(connection.ipsec_profile) {
        Ok(IpsecProfile::Compatible) => "COMPATIBLE",
        _ => "MODERN",
    };
    Ok(format!(
        "\
# IPsec configuration for your device, the far end of {name}.
# IKEv2, authenticated with a preshared key, with the algorithms of the {profile} profile.
# Replace what is in angle brackets: the API shows the preshared key once, when
# the connection is created or its key rotated.

IKE version:              IKEv2
Authentication:           preshared key
Preshared key:            {PRESHARED_KEY}

Your device's address:    {local}
Your device's IKE ID:     {local}
Gateway address:          {remote}
Gateway IKE ID:           {remote}
IKE ports:                500 and 4500 (UDP)

IKE proposal:             {ike}
ESP proposal:             {esp}
ESP encapsulation:        always in UDP (NAT-T), on port 4500

Your networks (local traffic selectors):    {prefixes}
VPC range (remote traffic selector):        {vpc}
",
        name = connection.name,
        local = gateway.ip_address,
        remote = inputs.address,
        prefixes = connection.remote_prefixes.join(", "),
        vpc = inputs.vpc_range,
    ))
}

fn wireguard(inputs: &Inputs) -> anyhow::Result<String> {
    let connection = &inputs.connection;
    if connection.wireguard_public_key.is_empty() || connection.wireguard_endpoint.is_empty() {
        bail!(
            "{} has no WireGuard public key or endpoint yet: the gateway hasn't set the tunnel up",
            connection.name
        );
    }
    let port = match inputs.customer_gateway.wireguard_port {
        0 => String::new(),
        port => format!("ListenPort = {port}\n"),
    };
    Ok(format!(
        "\
# WireGuard configuration for your device, the far end of {name}.
# Replace what is in angle brackets: the private key is your device's own, and
# the API shows the preshared key once, when the connection is created or its
# key rotated. Add an `Address` for the tunnel's interface if your setup needs one.
[Interface]
PrivateKey = {WIREGUARD_PRIVATE_KEY}
{port}MTU = 1400

[Peer]
PublicKey = {public}
PresharedKey = {PRESHARED_KEY}
Endpoint = {endpoint}
AllowedIPs = {vpc}
PersistentKeepalive = 25
",
        name = connection.name,
        public = connection.wireguard_public_key,
        endpoint = connection.wireguard_endpoint,
        vpc = inputs.vpc_range,
    ))
}

/// The configuration, printed as it is, whatever the output format: it is a
/// file for a device.
struct Config {
    device: Device,
    text: String,
}

impl SerializableOutput for Config {
    fn to_json(&self) -> Result<serde_json::Value, SerializationError> {
        Ok(json!({ "device": self.device.name(), "config": self.text }))
    }

    fn to_raw(&self) -> Option<String> {
        Some(self.text.trim_end().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(ty: Type) -> Inputs {
        let wireguard = ty == Type::Wireguard;
        Inputs {
            connection: VpnConnection {
                name: "projects/p/zones/z/vpnConnections/c".to_owned(),
                r#type: ty as i32,
                remote_prefixes: vec!["198.51.100.0/24".to_owned(), "192.0.2.0/25".to_owned()],
                ipsec_profile: if wireguard {
                    0
                } else {
                    IpsecProfile::Compatible as i32
                },
                wireguard_public_key: if wireguard {
                    "GATEWAYPUBLICKEY=".to_owned()
                } else {
                    String::new()
                },
                wireguard_endpoint: if wireguard {
                    "203.0.113.7:51820".to_owned()
                } else {
                    String::new()
                },
                // What the API never shows again.
                pre_shared_key: String::new(),
                ..Default::default()
            },
            address: "203.0.113.7".to_owned(),
            customer_gateway: CustomerGateway {
                name: "projects/p/regions/r/customerGateways/g".to_owned(),
                ip_address: "192.0.2.10".to_owned(),
                ..Default::default()
            },
            vpc_range: "10.0.0.0/16".to_owned(),
        }
    }

    #[test]
    fn ipsec_names_the_algorithms_of_the_profile() {
        let text = render(&inputs(Type::Ipsec), Device::GenericIpsec).unwrap();
        assert!(text.contains("IKE proposal:             aes256-sha256-modp2048"));
        assert!(text.contains("Gateway address:          203.0.113.7"));
        assert!(text.contains("198.51.100.0/24, 192.0.2.0/25"));
        assert!(text.contains(&format!("Preshared key:            {PRESHARED_KEY}")));

        let mut modern = inputs(Type::Ipsec);
        modern.connection.ipsec_profile = IpsecProfile::Modern as i32;
        let text = render(&modern, Device::GenericIpsec).unwrap();
        assert!(text.contains("aes256gcm16-prfsha384-ecp384"));
    }

    #[test]
    fn wireguard_is_a_wg_quick_file_with_placeholders() {
        let text = render(&inputs(Type::Wireguard), Device::Wireguard).unwrap();
        assert!(text.contains("PrivateKey = <WIREGUARD_PRIVATE_KEY>"));
        assert!(text.contains("PresharedKey = <PRESHARED_KEY>"));
        assert!(text.contains("PublicKey = GATEWAYPUBLICKEY="));
        assert!(text.contains("Endpoint = 203.0.113.7:51820"));
        assert!(text.contains("AllowedIPs = 10.0.0.0/16"));
        assert!(!text.contains("ListenPort"));
        assert!(text
            .contains("[Interface]\nPrivateKey = <WIREGUARD_PRIVATE_KEY>\nMTU = 1400\n\n[Peer]\n"));
        assert!(text.ends_with("AllowedIPs = 10.0.0.0/16\nPersistentKeepalive = 25\n"));

        let mut port = inputs(Type::Wireguard);
        port.customer_gateway.wireguard_port = 51821;
        let text = render(&port, Device::Wireguard).unwrap();
        assert!(text.contains(
            "[Interface]\nPrivateKey = <WIREGUARD_PRIVATE_KEY>\nListenPort = 51821\nMTU = 1400\n\n[Peer]\n"
        ));
        assert!(text.ends_with("PersistentKeepalive = 25\n"));
    }

    #[test]
    fn a_device_that_isnt_the_connections_type_is_refused() {
        let error = render(&inputs(Type::Ipsec), Device::Wireguard).unwrap_err();
        assert_eq!(
            error.to_string(),
            "--device wireguard doesn't match projects/p/zones/z/vpnConnections/c, whose type is IPSEC: use --device generic-ipsec"
        );
        assert!(render(&inputs(Type::Wireguard), Device::GenericIpsec).is_err());
    }

    #[test]
    fn a_full_name_is_read_as_its_relative_name() {
        assert_eq!(
            relative("//network.origincloudapis.eu/projects/p/zones/z/floatingIps/f"),
            "projects/p/zones/z/floatingIps/f"
        );
        assert_eq!(
            relative("projects/p/zones/z/floatingIps/f"),
            "projects/p/zones/z/floatingIps/f"
        );
    }
}
